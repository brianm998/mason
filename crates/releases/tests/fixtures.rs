// SPDX-License-Identifier: GPL-3.0-or-later

//! The fixture files parse into the expected values, and each malformed one fails with the
//! line and field named.

use mason_releases::*;

const MASON: &str = include_str!("fixtures/valid-mason.toml");
const REELVAULT: &str = include_str!("fixtures/valid-reelvault.toml");
const TRAINS: &str = include_str!("fixtures/valid-reelvault-trains.toml");
const STAR: &str = include_str!("fixtures/valid-star.toml");
const NO_BUILD: &str = include_str!("fixtures/bad-tag-without-build.toml");
const PLAY_PROD: &str = include_str!("fixtures/bad-play-production.toml");
const PROVIDER_KEY: &str = include_str!("fixtures/bad-provider-key.toml");
const LEGACY_BUILD: &str = include_str!("fixtures/bad-legacy-tag-with-build.toml");
const BAD_PLATFORM: &str = include_str!("fixtures/bad-platform.toml");
const PUBLIC: &str = include_str!("fixtures/bad-public-destination.toml");

fn ok(text: &str) -> Config {
    match parse(text) {
        Ok(c) => {
            assert_eq!(validate(&c), vec![], "parse output validates");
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

fn bad(text: &str) -> Vec<Problem> {
    parse(text).unwrap_err()
}

#[test]
fn mason() {
    let c = ok(MASON);
    assert_eq!(c.schema, 1);
    assert_eq!(c.trains.len(), 1);
    let t = &c.trains[0];
    assert_eq!(t.name, "mason");
    assert_eq!(t.scope, None);
    assert_eq!(t.tag, "v{version}-{build}");
    assert!(t.legacy_tags.is_empty());
    assert!(t.annotated);
    assert_eq!(t.branch_model, BranchModel::BumpCommit);
    assert_eq!(t.version.scheme, Scheme::Semver);
    assert_eq!(t.version.files.len(), 1);
    assert_eq!(t.version.files[0].path, "Cargo.toml");
    assert_eq!(t.build.source, BuildSource::Input("build".into()));
    let Provider::Github(g) = &t.provider else {
        panic!("github")
    };
    assert_eq!(
        g.workflows,
        vec![Workflow {
            file: ".github/workflows/release.yml".into(),
            required: true
        }]
    );
    assert_eq!(g.dry_run_input.as_deref(), Some("dry_run"));
    assert_eq!(
        t.secrets,
        vec![Secret {
            name: "APPLE_NOTARY_KEY".into(),
            scope: SecretScope::Repo
        }]
    );
    assert_eq!(t.assets.patterns.len(), 4);
    assert!(t.assets.require_signed);
    assert_eq!(t.destinations, vec![Destination::GithubDraft]);
    assert_eq!(t.notes, NotesStyle::Changelog);
}

#[test]
fn reelvault_as_it_is() {
    let c = ok(REELVAULT);
    let t = &c.trains[0];
    assert_eq!(t.legacy_tags, vec!["v{version}".to_string()]);
    assert_eq!(t.version.files.len(), 5);
    assert_eq!(t.version.files[0].path, "VERSION");
    let BuildSource::Files(f) = &t.build.source else {
        panic!("files")
    };
    assert_eq!(f.len(), 3);
    assert!(f.iter().any(|r| r.pattern.contains("CFBundleVersion")));
    assert!(f.iter().any(|r| r.pattern.contains("versionCode")));
    assert_eq!(t.build.floor, Some(41));
    assert_eq!(
        t.build.store_hook.as_deref(),
        Some("scripts/highest-store-build.sh")
    );
    let Provider::Github(g) = &t.provider else {
        panic!("github")
    };
    let required: Vec<bool> = g.workflows.iter().map(|w| w.required).collect();
    assert_eq!(required, vec![true, false, false]);
    assert_eq!(
        t.secrets[1],
        Secret {
            name: "PLAY_SERVICE_ACCOUNT".into(),
            scope: SecretScope::Env("release".into())
        }
    );
    assert_eq!(t.assets.patterns.len(), 6);
    assert_eq!(t.notes, NotesStyle::UserFacing);
    assert_eq!(
        t.destinations,
        vec![
            Destination::GithubDraft,
            Destination::Testflight,
            Destination::Play(PlayTrack::Internal)
        ]
    );
}

#[test]
fn reelvault_per_client_trains() {
    let c = ok(TRAINS);
    let names: Vec<&str> = c.trains.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["desktop", "ios", "android"]);
    for t in &c.trains {
        assert_eq!(t.tag, "{train}-v{version}-{build}");
        assert!(t.scope.is_some());
    }
    let d = c.train("desktop").unwrap();
    assert_eq!(
        d.scope,
        Some(Scope {
            paths: vec!["desktop".into(), "shared".into()],
            exclude: vec!["**/*.md".into()]
        })
    );
    assert_eq!(d.legacy_tags, vec!["v{version}".to_string()]);
    assert!(d.destinations.contains(&Destination::Notarized));
    assert_eq!(c.train("ios").unwrap().build.floor, Some(120));
    assert_eq!(
        c.train("android").unwrap().destinations[2],
        Destination::Play(PlayTrack::Closed("testers".into()))
    );
}

#[test]
fn star_shaped_script_train() {
    let c = ok(STAR);
    let t = &c.trains[0];
    assert_eq!(t.tag, "release/{version}-{build}");
    assert!(t.annotated);
    assert_eq!(t.legacy_tags, vec!["release/{version}".to_string()]);
    assert_eq!(t.branch_model, BranchModel::TagOnly);
    assert_eq!(t.version.scheme, Scheme::Script);
    assert_eq!(t.version.next.as_deref(), Some("scripts/next-version.sh"));
    assert_eq!(t.build.source, BuildSource::Input("BUILD_NUMBER".into()));
    let Provider::Script(s) = &t.provider else {
        panic!("script")
    };
    assert_eq!(s.command, "scripts/release.sh");
    assert_eq!(s.watch, vec!["dist/*.log".to_string()]);
    assert_eq!(
        s.dry_run_command.as_deref(),
        Some("scripts/release.sh --dry-run")
    );
    assert_eq!(
        s.exit_codes,
        vec![
            (0, ExitMeaning::Success),
            (2, ExitMeaning::Blocked),
            (75, ExitMeaning::Retry)
        ]
    );
    assert_eq!(
        t.destinations,
        vec![Destination::GithubDraft, Destination::Notarized]
    );
}

fn only(text: &str) -> Problem {
    let mut p = bad(text);
    assert_eq!(p.len(), 1, "{p:?}");
    p.remove(0)
}

#[test]
fn tag_without_build() {
    let p = only(NO_BUILD);
    assert_eq!((p.line, p.field.as_str()), (6, "train[0].tag"));
    assert!(p.message.contains("must contain {build}"), "{p}");
    assert!(p.to_string().starts_with("release.toml:6: train[0].tag:"));
}

#[test]
fn play_production() {
    let p = only(PLAY_PROD);
    assert_eq!(
        (p.line, p.field.as_str()),
        (20, "train[0].destinations[1].track")
    );
    assert!(p.message.contains("`production`"), "{p}");
    assert!(p.message.contains("make a build public"), "{p}");
    assert!(p
        .to_string()
        .starts_with("release.toml:20: train[0].destinations[1].track:"));
}

#[test]
fn unknown_provider_key() {
    let p = only(PROVIDER_KEY);
    assert_eq!(
        (p.line, p.field.as_str()),
        (14, "train[0].github.dispatch_ref")
    );
    assert!(p.message.contains("unknown key `dispatch_ref`"), "{p}");
}

#[test]
fn legacy_tag_with_build() {
    let p = only(LEGACY_BUILD);
    assert_eq!((p.line, p.field.as_str()), (7, "train[0].legacy_tags[0]"));
    assert!(p.message.contains("must not contain {build}"), "{p}");
}

#[test]
fn public_destinations() {
    let p = bad(PUBLIC);
    assert_eq!(p.len(), 2, "{p:?}");
    assert_eq!(
        (p[0].line, p[0].field.as_str()),
        (17, "train[0].destinations[0].publish")
    );
    assert!(p[0].message.contains("make a build public"));
    assert_eq!(
        (p[1].line, p[1].field.as_str()),
        (20, "train[0].destinations[1].kind")
    );
    assert!(p[1].message.contains("make a build public"));
}

fn with(replace: &str, with: &str) -> String {
    let t = MASON.replace(replace, with);
    assert_ne!(t, MASON, "{replace} not in fixture");
    t
}

#[test]
fn more_refusals() {
    // github-draft is required.
    let p = only(&with(
        "destinations = [{ kind = \"github-draft\" }]",
        "destinations = [{ kind = \"testflight\" }]",
    ));
    assert_eq!(p.field, "train[0].destinations");
    // an open play track, a closed one without a name.
    for track in ["open", "beta", "closed:"] {
        let p = only(&with(
            "destinations = [{ kind = \"github-draft\" }]",
            &format!("destinations = [{{ kind = \"github-draft\" }}, {{ kind = \"play\", track = \"{track}\" }}]"),
        ));
        assert_eq!(p.field, "train[0].destinations[1].track", "{track}");
    }
    // a mismatch between the two names of the build input.
    let p = only(&with("build = \"build\"", "build = \"number\""));
    assert_eq!(p.field, "train[0].github.build");
    // a bad file pattern.
    let p = only(&with(
        r#"pattern = '^version = "(\d+\.\d+\.\d+)"$'"#,
        r#"pattern = '^version'"#,
    ));
    assert_eq!(p.field, "train[0].version.files[0].pattern");
    // an unknown placeholder in a tag.
    let p = only(&with(
        "tag = \"v{version}-{build}\"",
        "tag = \"v{version}-{build}-{sha}\"",
    ));
    assert!(p.message.contains("{sha}"), "{p}");
    // two trains need scopes.
    let two = format!("{TRAINS}\n[[train]]\nname = \"web\"\n");
    assert!(bad(&two).iter().any(|p| p.field == "train[3].scope"));
}

#[test]
fn one_parse_reports_every_problem() {
    let text = "schema = 2\nbogus = 1\n[[train]]\nname = \"A b\"\n";
    let p = bad(text);
    let fields: Vec<&str> = p.iter().map(|p| p.field.as_str()).collect();
    for f in [
        "schema",
        "bogus",
        "train[0].name",
        "train[0].tag",
        "train[0].build",
        "train[0].provider",
    ] {
        assert!(fields.contains(&f), "{f} in {fields:?}");
    }
    assert_eq!(p.iter().find(|p| p.field == "schema").unwrap().line, 1);
    assert_eq!(p.iter().find(|p| p.field == "bogus").unwrap().line, 2);
}

#[test]
fn bad_platform_names_line_and_field() {
    let p = bad(BAD_PLATFORM);
    assert_eq!(p.len(), 1, "{p:?}");
    assert_eq!(p[0].field, "train[0].assets.platforms[1].platform");
    assert_eq!(p[0].line, 22);
    assert!(p[0].message.contains("beos"));
}

#[test]
fn platforms_parse() {
    let t = BAD_PLATFORM.replace("beos", "linux");
    let c = ok(&t);
    assert_eq!(c.trains[0].assets.platforms.len(), 2);
    assert_eq!(c.trains[0].assets.platforms[1].platform, Platform::Linux);
}
