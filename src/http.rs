//! Every request to the network goes through here: bounded in time and size,
//! no automatic redirects, and a few patient retries for busy servers.

use std::io::Read;
use std::time::Duration;

pub const MAX_BODY: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    /// Seconds, from a Retry-After header.
    pub retry_after: Option<u64>,
    /// Where a redirect points.
    pub location: Option<String>,
}

/// Lets tests answer in the network's place.
pub trait Web: Sync {
    /// Reads at most `limit` bytes of the answer.
    fn get(&self, url: &str, headers: &[(&str, &str)], limit: u64) -> Result<Reply, String>;
}

pub struct Https {
    agent: ureq::Agent,
}

impl Https {
    pub fn new(timeout: Duration) -> Self {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(timeout))
            .user_agent(concat!("depclaim/", env!("CARGO_PKG_VERSION"), " (+https://github.com/Brutus1066/depclaim)"))
            .build();
        Self { agent: config.into() }
    }
}

fn reply(response: ureq::http::Response<ureq::Body>, limit: u64) -> Result<Reply, String> {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .map(|seconds| seconds.ceil().clamp(0.0, 86400.0) as u64);
    let location = response.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
    let mut body = Vec::new();
    response.into_body().into_reader().take(limit).read_to_end(&mut body).map_err(|e| format!("the answer was cut off: {e}"))?;
    Ok(Reply { status, body, retry_after, location })
}

impl Web for Https {
    fn get(&self, url: &str, headers: &[(&str, &str)], limit: u64) -> Result<Reply, String> {
        let request = headers.iter().fold(self.agent.get(url), |r, (name, value)| r.header(*name, *value));
        reply(request.call().map_err(connection_error)?, limit)
    }
}

fn connection_error(error: ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => "it took too long to answer".into(),
        ureq::Error::Io(e) => format!("could not connect ({})", e.kind()),
        ureq::Error::HostNotFound => "the host was not found; check the connection".into(),
        ureq::Error::RequireHttpsOnly(_) => "the address must start with https://".into(),
        _ => "could not connect".into(),
    }
}

const MAX_RETRY_AFTER: u64 = 30;
const MAX_WAIT: Duration = Duration::from_secs(60);

/// Asks again after each wait when the service is busy: no connection, a
/// gateway error, or a request to slow down.
pub fn get_patiently(web: &dyn Web, url: &str, headers: &[(&str, &str)], limit: u64, waits: &[Duration]) -> Result<Reply, String> {
    let mut waits = waits.iter();
    loop {
        let result = web.get(url, headers, limit);
        // A rate limit is worth waiting for only when it ends soon.
        let busy = match &result {
            Err(_) => Some(Duration::ZERO),
            Ok(reply) => match (reply.status, reply.retry_after) {
                (500 | 502..=504, after) => Some(Duration::from_secs(after.unwrap_or(0))),
                (429, Some(after)) if after <= MAX_RETRY_AFTER => Some(Duration::from_secs(after)),
                _ => None,
            },
        };
        match (busy, waits.next()) {
            (Some(asked), Some(wait)) => std::thread::sleep(asked.clamp(*wait, MAX_WAIT)),
            _ => return result,
        }
    }
}

#[cfg(test)]
pub mod fake {
    //! A network that answers from a list, for tests.

    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct Fake {
        /// (start of the URL, answer), used in order; each is used once.
        answers: Mutex<Vec<(String, Result<Reply, String>)>>,
        pub asked: Mutex<Vec<String>>,
    }

    impl Fake {
        pub fn reply(&self, url_start: &str, reply: Reply) {
            self.answers.lock().unwrap().push((url_start.into(), Ok(reply)));
        }

        pub fn answer(&self, url_start: &str, status: u16, body: &str) {
            self.reply(url_start, Reply { status, body: body.into(), ..Reply::default() });
        }

        pub fn fail(&self, url_start: &str) {
            self.answers.lock().unwrap().push((url_start.into(), Err("could not connect".into())));
        }
    }

    impl Web for Fake {
        fn get(&self, url: &str, _: &[(&str, &str)], _: u64) -> Result<Reply, String> {
            self.asked.lock().unwrap().push(url.into());
            let mut answers = self.answers.lock().unwrap();
            match answers.iter().position(|(start, _)| url.starts_with(start)) {
                Some(index) => answers.remove(index).1,
                None => Err(format!("no answer for {url}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;

    #[test]
    fn busy_services_are_asked_again_but_not_forever() {
        let web = Fake::default();
        web.answer("https://slow.example/", 502, "");
        web.fail("https://slow.example/");
        web.answer("https://slow.example/", 200, "[]");
        let waits = [Duration::ZERO; 2];
        let reply = get_patiently(&web, "https://slow.example/?q=x", &[], MAX_BODY, &waits).unwrap();
        assert_eq!(reply.status, 200);

        web.answer("https://slow.example/", 502, "");
        web.answer("https://slow.example/", 503, "");
        web.answer("https://slow.example/", 504, "");
        let reply = get_patiently(&web, "https://slow.example/?q=x", &[], MAX_BODY, &waits).unwrap();
        assert_eq!(reply.status, 504);

        web.answer("https://slow.example/", 404, "");
        let reply = get_patiently(&web, "https://slow.example/?q=x", &[], MAX_BODY, &waits).unwrap();
        assert_eq!(reply.status, 404, "a plain refusal is not retried");
        web.answer("https://slow.example/", 429, "");
        let reply = get_patiently(&web, "https://slow.example/?q=x", &[], MAX_BODY, &waits).unwrap();
        assert_eq!(reply.status, 429, "an hourly limit is not waited for");
        assert_eq!(web.asked.lock().unwrap().len(), 8);
    }
}
