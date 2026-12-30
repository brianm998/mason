// SPDX-License-Identifier: GPL-3.0-or-later

//! `github_only` (#3062), and `ios-unit`, which had it until it moved to masond's Mac
//! (2026-12-29). The first test keeps the key under test with a fixture; the second reads
//! `.mason/mason.toml`, with no in-memory marking, so it fails if the suite could leave this Mac.

use mason_daemon::place::{decide, Facts, Mode, NodeRoom, Place};
use mason_definition::{parse, validate, Capabilities};

fn facts(mode: Mode, s: &mason_testing::Suite) -> Facts {
    Facts {
        suite_remote: s.remote,
        suite_github: s.github,
        suite_github_only: s.github_only,
        suite_runs_on: s.runs_on.clone(),
        exclusive: s.uses.contains_key("exclusive"),
        nodes: vec![NodeRoom {
            nid: "n1".into(),
            name: "marmot".into(),
            free: 4,
            warm: true,
            die_c: None,
            os: mason_daemon::nodes::Os::Macos,
        }],
        host_os: mason_daemon::nodes::Os::Macos,
        ..Facts::plain(mode)
    }
}

const MODES: [Mode; 4] = [
    Mode::Local,
    Mode::FavorLocal,
    Mode::FavorRemote,
    Mode::Remote,
];

#[test]
fn a_github_only_key_in_a_definition_sends_the_suite_to_github() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.mason/mason.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(
        "\n[suite.fixture]\ngithub_only = true\nruns_on = \"macos-latest\"\n\
         command = \"make ios-test\"\nparser = \"xctest\"\nmin_tests = 1\nlevel = \"unit\"\n",
    );
    let d = parse(&text).unwrap();
    assert!(validate(&d, &Capabilities::now()).is_empty());
    let s = d.testing.suite("fixture").expect("fixture suite");
    assert!(s.github_only);
    for mode in MODES {
        let got = decide(&facts(mode, s));
        assert!(
            matches!(&got, Place::GitHub { runs_on, .. } if runs_on == "macos-latest"),
            "{mode:?}: {got:?}"
        );
    }
}

#[test]
fn the_ios_unit_suite_runs_on_this_mac_in_every_mode() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.mason/mason.toml");
    let d = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(validate(&d, &Capabilities::now()).is_empty());
    let s = d.testing.suite("ios-unit").expect("ios-unit suite");
    assert!(!s.remote && !s.github_only);
    assert_eq!(s.runs_on, None);
    assert_eq!(s.min_tests, 1);
    // A remote run of #4721 gets the base branch's definition (trust overlay), with the bare path.
    let base_copy = path.with_file_name("run.json").exists();
    if !(base_copy && s.command == "bash scripts/ios-unit.sh") {
        assert_eq!(s.command, r#"bash "$PWD/scripts/ios-unit.sh""#);
    }
    assert!(s.timeout.is_some());
    assert!(!s.uses.contains_key("test-suite"));
    let env = d.testing.environment(&s.env).expect("its environment");
    let health = env.health.as_deref().unwrap_or_default();
    assert!(health.contains("scripts/ios-unit.sh preflight"), "{health}");
    for mode in MODES {
        let got = decide(&facts(mode, s));
        assert!(matches!(got, Place::Local { .. }), "{mode:?}: {got:?}");
    }
}
