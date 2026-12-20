// SPDX-License-Identifier: GPL-3.0-or-later

//! The repository's own `.mason/release.toml` parses, validates and says what the `mason`
//! train was decided to be (decision 2066).

use mason_releases::*;

const REPO: &str = include_str!("../../../.mason/release.toml");

fn config() -> Config {
    match parse(REPO) {
        Ok(c) => {
            assert_eq!(validate(&c), vec![], "release.toml validates");
            c
        }
        Err(e) => panic!(
            "{}",
            e.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}

fn train() -> Train {
    let c = config();
    assert_eq!(c.schema, 1);
    assert_eq!(c.trains.len(), 1, "one train");
    c.trains.into_iter().next().unwrap()
}

#[test]
fn repo_release_toml_parses_and_validates() {
    config();
}

#[test]
fn repo_release_toml_tags_and_version() {
    let t = train();
    assert_eq!(t.name, "mason");
    assert_eq!(t.tag, "v{version}-{build}");
    assert_eq!(t.legacy_tags, vec!["v{version}".to_string()]);
    assert!(t.annotated);
    assert_eq!(t.branch_model, BranchModel::BumpCommit);
    assert_eq!(t.version.scheme, Scheme::Semver);
    assert_eq!(
        t.version.files,
        vec![FileRule {
            path: "Cargo.toml".into(),
            pattern: r#"^version = "(\d+\.\d+\.\d+)"$"#.into(),
        }]
    );
    assert_eq!(t.notes, NotesStyle::Changelog);
}

#[test]
fn repo_release_toml_version_rule_matches_only_the_workspace_line() {
    let cargo = include_str!("../../../Cargo.toml");
    let hits: Vec<&str> = cargo
        .lines()
        .filter(|l| l.starts_with("version = \"") && l.ends_with('"'))
        .collect();
    assert_eq!(hits.len(), 1, "one workspace version line: {hits:?}");
}

#[test]
fn repo_release_toml_build_and_workflows() {
    let t = train();
    assert_eq!(t.build.source, BuildSource::Input("build".into()));
    assert_eq!(t.build.floor, Some(0));
    let Provider::Github(g) = &t.provider else {
        panic!("provider is github-actions")
    };
    assert_eq!(
        g.workflows,
        vec![
            Workflow {
                file: ".github/workflows/release.yml".into(),
                required: true
            },
            Workflow {
                file: ".github/workflows/ios-testflight.yml".into(),
                required: true
            },
            Workflow {
                file: ".github/workflows/macos-testflight.yml".into(),
                required: false
            },
        ]
    );
    assert_eq!(g.version_input.as_deref(), Some("version"));
    assert_eq!(g.build_input.as_deref(), Some("build"));
    assert_eq!(g.dry_run_input.as_deref(), Some("dry_run"));
}

#[test]
fn repo_release_toml_scope() {
    let t = train();
    let s = t.scope.expect("scope");
    assert_eq!(s.paths, vec!["**".to_string()]);
    assert_eq!(
        s.exclude,
        vec![
            ".mason/**".to_string(),
            "docs/**".into(),
            "crates/*/tests/**".into(),
            "scripts/tests/**".into(),
        ]
    );
}

#[test]
fn repo_release_toml_secrets_and_destinations() {
    let t = train();
    let repo = [
        "APPLE_CERTIFICATE_P12_BASE64",
        "APPLE_CERTIFICATE_PASSWORD",
        "KEYCHAIN_PASSWORD",
        "APPLE_TEAM_ID",
        "MINISIGN_SECRET_KEY",
        "MINISIGN_PASSWORD",
        "ASC_KEY_P8",
        "ASC_KEY_ID",
        "ASC_ISSUER_ID",
    ];
    let mut want: Vec<Secret> = repo
        .iter()
        .map(|n| Secret {
            name: (*n).into(),
            scope: SecretScope::Repo,
        })
        .collect();
    want.push(Secret {
        name: "IOS_BUNDLE_ID".into(),
        scope: SecretScope::Var,
    });
    assert_eq!(t.secrets, want);
    assert_eq!(t.secrets.len(), 10);
    assert_eq!(
        t.destinations,
        vec![
            Destination::GithubDraft,
            Destination::Notarized,
            Destination::Testflight
        ]
    );
}

#[test]
fn repo_release_toml_assets_follow_release_yml() {
    let t = train();
    // The EXPECTED-ASSETS block of release.yml, with @VER@ written as {version}.
    let yml = include_str!("../../../.github/workflows/release.yml");
    let begin = yml.find("# EXPECTED-ASSETS-BEGIN").expect("begin marker");
    let end = yml.find("# EXPECTED-ASSETS-END").expect("end marker");
    let mut want: Vec<String> = yml[begin..end]
        .lines()
        .skip(1)
        .map(|l| l.trim().trim_start_matches("expected=").trim_matches('"'))
        .filter(|l| !l.is_empty())
        .map(|l| l.replace("@VER@", "{version}"))
        .collect();
    assert!(want.len() >= 12, "block read: {want:?}");
    want.push("SHA256SUMS.minisig".into());
    assert_eq!(t.assets.patterns, want);
}

#[test]
fn repo_release_toml_names_the_asc_key_like_the_workflows() {
    let release = include_str!("../../../.github/workflows/release.yml");
    let testflight = include_str!("../../../.github/workflows/ios-testflight.yml");
    let t = train();
    // A remote run before this change lands carries the base branch's workflows (the trust
    // overlay, as in s1110 and s1631): release.yml is checked only where it is this tree's own.
    let run_json = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.mason/run.json");
    let own = !run_json.exists() || release.contains("secrets.ASC_KEY_P8");
    for n in ["ASC_KEY_P8", "ASC_KEY_ID", "ASC_ISSUER_ID"] {
        let want = format!("secrets.{n}");
        assert!(!own || release.contains(&want), "release.yml reads {n}");
        assert!(testflight.contains(&want), "ios-testflight.yml reads {n}");
        assert!(
            t.secrets.iter().any(|s| s.name == n),
            "release.toml lists {n}"
        );
    }
    for old in [
        "APPLE_API_KEY_P8_BASE64",
        "APPLE_API_KEY_ID",
        "APPLE_API_ISSUER_ID",
    ] {
        assert!(
            !own || !release.contains(&format!("secrets.{old}")),
            "{old} retired"
        );
        assert!(t.secrets.iter().all(|s| s.name != old), "{old} retired");
    }
}

#[test]
fn repo_release_toml_turns_the_release_fix_loop_on() {
    let t = train();
    assert!(t.fix.enabled, "a red release build files its own fix task");
    assert_eq!(t.fix.attempts, 2);
}
