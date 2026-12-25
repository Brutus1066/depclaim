//! Damaged files must give an error or fewer names, and never a crash.

use depclaim::manifest::{Found, Kind, Place, read};

const FILES: &[(Kind, &str)] = &[
    (Kind::PackageJson, r#"{"name":"@a/b","dependencies":{"a":"npm:@x/y@^1","b":"^1"},"overrides":{"c":{"d":"npm:e@1"}}}"#),
    (Kind::PackageLock, r#"{"packages":{"node_modules/@a/b":{"resolved":"https://npm.example/x.tgz"},"p/q":{"name":"q"}}}"#),
    (Kind::YarnLock, "\"@a/b@^1\", \"c@npm:@d/e@^1\":\n  version \"1\"\n  resolved \"https://npm.example/x.tgz\"\n"),
    (
        Kind::YarnLock,
        "__metadata:\n  version: 8\n\"@a/b@npm:^1\":\n  resolution: \"@a/b@npm:1.0.0::__archiveUrl=https%3A%2F%2Fx.example%2Fä\"\n",
    ),
    (
        Kind::PnpmLock,
        "lockfileVersion: '9.0'\npackages:\n\n  '@a/b@1.0.0(c@2)':\n    resolution: {tarball: https://x.example/y}\n---\n{\n\"lockfileVersion\":\"13.0\",\"packages\":{\"a@1\":{},},}\n",
    ),
    (Kind::BunLock, r#"{"packages":{"a":["@a/b@1.0.0","https://x.example/",{"dependencies":{},},"sha512-x"],/* é */},}"#),
    (Kind::PnpmWorkspace, "registries:\n  '@a': https://x.example/\ncatalog:\n  a: npm:@b/c@1\n"),
    (Kind::Requirements, "--extra-index-url https://x.example/\n-r é.txt\na[b]>=1 ; python_version > '3' \\\n  --hash=sha256:00\n"),
    (Kind::SetupPy, "setup(name='é', install_requires=['a[b]>1', \"c\"])\n"),
    (Kind::Pyproject, "[project]\nname = \"a\"\ndependencies = [\"b\"]\n[tool.uv.sources]\nb = { index = \"x\" }\n"),
    (Kind::Gemfile, "source 'https://x.example' do\n  gem 'a', '~> 1',\n    require: 'é'\nend\n"),
    (Kind::GemfileLock, "GEM\n  remote: https://x.example/\n  specs:\n    a (1.0)\n      b\n"),
    (Kind::ComposerLock, r#"{"packages":[{"name":"a/b","dist":{"url":"https://x.example/é"}}]}"#),
    (Kind::NuGetProject, r#"<Project><ItemGroup><PackageReference Include="A;$(B);é" /></ItemGroup></Project>"#),
    (
        Kind::NuGetConfig,
        r#"<c><packageSourceMapping><packageSource key="a"><package pattern="A.*" /></packageSource></packageSourceMapping></c>"#,
    ),
];

#[test]
fn damaged_files_never_crash() {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % below as u64).unwrap()
    };
    let pieces =
        ["\"", "'", "{", "}", "[", "]", "@", ":", "\n", " ", "/", "npm:", "é", "\u{202e}", "://", "%", "\\", ",", "#", "---\n", "="];
    for (kind, text) in FILES {
        for _ in 0..4000 {
            let mut chars: Vec<char> = text.chars().collect();
            for _ in 0..=next(4) {
                let at = next(chars.len());
                match next(3) {
                    0 => drop(chars.remove(at)),
                    1 => chars.truncate(at.max(1)),
                    _ => drop(chars.splice(at..at, pieces[next(pieces.len())].chars())),
                }
                if chars.is_empty() {
                    chars.push(' ');
                }
            }
            let text: String = chars.into_iter().collect();
            let mut found = Found::default();
            read(*kind, &text, Place::default(), &mut found);
            // Whatever came out goes into a web address.
            for dep in &found.deps {
                assert!(dep.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"@/._-~".contains(&b)), "{:?}", dep.name);
                assert!(!dep.name.contains(".."), "{:?} from {text:?}", dep.name);
            }
        }
    }
}
