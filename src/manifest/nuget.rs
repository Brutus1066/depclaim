//! .NET: project files, packages.config, packages.lock.json and nuget.config.

use super::{Ecosystem, Found, Source, json, private_host, source};
use roxmltree::{Document, Node};

const NUGET: Ecosystem = Ecosystem::NuGet;

fn xml(text: &str) -> Result<Document<'_>, String> {
    Document::parse(text).map_err(|e| format!("not valid XML: {e}"))
}

/// Every element with this name; MSBuild and NuGet do not mind capitals.
fn elements<'a>(doc: &'a Document<'a>, name: &'a str) -> impl Iterator<Item = Node<'a, 'a>> {
    doc.descendants().filter(move |n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(name))
}

fn attribute<'a>(node: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.attributes().find(|a| a.name().eq_ignore_ascii_case(name)).map(|a| a.value())
}

pub fn project(text: &str, found: &mut Found) -> Result<(), String> {
    let doc = xml(text)?;
    for element in ["PackageReference", "PackageVersion", "GlobalPackageReference", "PackageDownload"] {
        for node in elements(&doc, element) {
            // One element can name several, and `$(Name)` is only known to the build.
            for name in attribute(node, "Include").or(attribute(node, "Update")).unwrap_or("").split(';') {
                found.add(NUGET, name, Source::Unknown);
            }
        }
    }
    for id in elements(&doc, "PackageId").filter_map(|n| n.text()) {
        found.is_here(NUGET, id.trim());
    }
    // Without a PackageId, a project's package is called like its file.
    let file = found.place.file.rsplit('/').next().unwrap_or("").to_string();
    if let Some((stem, _)) = file.rsplit_once('.').filter(|(_, e)| e.ends_with("proj")) {
        found.is_here(NUGET, stem);
    }
    Ok(())
}

pub fn packages_config(text: &str, found: &mut Found) -> Result<(), String> {
    for name in elements(&xml(text)?, "package").filter_map(|n| attribute(n, "id")) {
        found.add(NUGET, name, Source::Unknown);
    }
    Ok(())
}

/// Holds no address for a package.
pub fn lock(text: &str, found: &mut Found) -> Result<(), String> {
    let json = json(text)?;
    for (name, entry) in json["dependencies"].as_object().into_iter().flat_map(|d| d.values()).filter_map(|v| v.as_object()).flatten() {
        if entry["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("project")) {
            found.is_here(NUGET, name);
        } else {
            found.add(NUGET, name, Source::Unknown);
        }
    }
    Ok(())
}

pub fn config(text: &str, found: &mut Found) -> Result<(), String> {
    let doc = xml(text)?;
    let sources: Vec<(&str, &str)> = elements(&doc, "packageSources")
        .flat_map(|s| s.children())
        .filter(|n| n.tag_name().name().eq_ignore_ascii_case("add"))
        .filter_map(|n| Some((attribute(n, "key")?, attribute(n, "value")?)))
        .collect();
    let mut is_mapped = false;
    for node in elements(&doc, "packageSourceMapping").flat_map(|m| m.children()).filter(|n| n.is_element()) {
        is_mapped = true;
        let key = attribute(node, "key").unwrap_or("");
        let host = sources.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).and_then(|(_, address)| private_host(address));
        // `*` is what no other pattern fits, so it protects nothing by itself.
        for pattern in node.children().filter_map(|n| attribute(n, "pattern")).filter(|p| *p != "*") {
            if let Some(host) = &host {
                found.rule(NUGET, pattern.to_string(), host.clone());
            }
        }
    }
    let public = sources.iter().any(|(_, a)| source(a) == Some(Source::Public));
    let private = sources.iter().any(|(_, a)| private_host(a).is_some());
    if public && private && !is_mapped {
        found.note("several sources and no packageSourceMapping: NuGet may take a private name from nuget.org");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testing::{local, names, notes, one};
    use super::super::{Kind, Place, read};
    use super::*;

    #[test]
    fn projects_and_central_versions() {
        let mut found = Found::default();
        let text = r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><PackageId>Acme.Billing</PackageId></PropertyGroup><ItemGroup>
            <PackageReference Include="Newtonsoft.Json" Version="13.0.3" /><PackageReference include="Acme.Core;Acme.Ui" />
            <PackageReference Include="$(Odd)" /><ProjectReference Include="..\X\X.csproj" /></ItemGroup></Project>"#;
        read(Kind::NuGetProject, text, Place { file: "src/Billing.csproj".into(), project: String::new() }, &mut found);
        assert_eq!(names(&found), ["Acme.Core", "Acme.Ui", "Newtonsoft.Json"]);
        assert_eq!(local(&found), ["acme.billing", "billing"]);
        assert_eq!(names(&one(Kind::NuGetPackages, r#"<packages><package id="Acme.Old" version="1" /></packages>"#)), ["Acme.Old"]);
        let lock = one(
            Kind::NuGetLock,
            r#"{"version":1,"dependencies":{"net10.0":{"Acme.Core":{"type":"Direct"},"billing":{"type":"Project"}}}}"#,
        );
        assert_eq!((names(&lock), local(&lock)), (vec!["Acme.Core".into()], vec!["billing"]));
    }

    #[test]
    fn a_source_mapping_protects() {
        let sources = r#"<add key="nuget.org" value="https://api.nuget.org/v3/index.json" /><add key="acme" value="https://nuget.acme.internal/v3/index.json" />"#;
        let open = one(Kind::NuGetConfig, &format!("<configuration><packageSources>{sources}</packageSources></configuration>"));
        assert!(notes(&open).contains("packageSourceMapping"));
        let mapped = one(
            Kind::NuGetConfig,
            &format!(
                r#"<configuration><packageSources>{sources}</packageSources><packageSourceMapping><packageSource key="nuget.org"><package pattern="*" /></packageSource><packageSource key="ACME"><package pattern="Acme.*" /></packageSource></packageSourceMapping></configuration>"#
            ),
        );
        assert!(mapped.notes.is_empty());
        assert_eq!(mapped.rules.len(), 1);
        assert!(mapped.rules[0].fits(NUGET, "acme.core") && !mapped.rules[0].fits(NUGET, "Other"));
    }
}
