//! `depclaim --demo`: a made-up shop and made-up registries. Nothing is sent.

use crate::http::{Reply, Web};
use crate::manifest::{Found, Kind, Place, read};

const FILES: &[(Kind, &str, &str)] = &[
    (Kind::Npmrc, "web/.npmrc", "@shop:registry=https://npm.shop.example/\n"),
    (
        Kind::PackageJson,
        "web/package.json",
        r#"{"dependencies":{"react":"^19","@shop/design-system":"^4","shop-feature-flags":"^2","@shop-labs/charts":"^1"}}"#,
    ),
    (
        Kind::YarnLock,
        "web/yarn.lock",
        "react@^19:\n  resolved \"https://registry.yarnpkg.com/react/-/react-19.3.0.tgz\"\n\nshop-feature-flags@^2:\n  resolved \"https://npm.shop.example/shop-feature-flags-2.1.0.tgz\"\n",
    ),
    (
        Kind::Requirements,
        "api/requirements.txt",
        "--extra-index-url https://pypi.shop.example/simple\nfastapi==0.130.0\nshop-pricing==3.2.1\nshop-auth==1.0.4\n",
    ),
    (Kind::NuGetProject, "stock/Stock.csproj", r#"<Project><ItemGroup><PackageReference Include="Serilog" /></ItemGroup></Project>"#),
];

/// What the made-up registries have.
const TAKEN: &[(&str, &str)] = &[
    ("npmjs.org/react", r#"{"dist-tags":{"latest":"19.3.0"}}"#),
    ("npmjs.org/shop-feature-flags", r#"{"name":"shop-feature-flags","modified":"2026-11-30T09:12:44.000Z"}"#),
    ("npmjs.org/-/org/shop-labs/package", "{}"),
    ("pypi.org/simple/fastapi/", "{}"),
    ("pypi.org/simple/shop-auth/", "{}"),
    ("nuget.org/v3-flatcontainer/serilog/index.json", "{}"),
];

pub struct Registries;

impl Web for Registries {
    fn get(&self, url: &str, _: &[(&str, &str)], _: u64) -> Result<Reply, String> {
        let body = TAKEN.iter().find(|(end, _)| url.ends_with(end)).map(|(_, body)| *body);
        Ok(Reply { status: if body.is_some() { 200 } else { 404 }, body: body.unwrap_or_default().into(), ..Reply::default() })
    }
}

/// Reads the made-up files, and returns how many there are.
pub fn files(found: &mut Found) -> usize {
    for (kind, file, text) in FILES {
        read(*kind, text, Place { file: (*file).into(), project: String::new() }, found);
    }
    FILES.len()
}
