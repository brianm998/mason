// SPDX-License-Identifier: GPL-3.0-or-later

//! `github_only` on `ios-unit` (#3062): its make target refuses a Mac without CI, so it must never
//! be placed here. The key reaches `.mason/mason.toml` in a follow-up edit, after this parser has
//! landed (the running daemon validates a new definition with its old parser); until then this
//! test marks the real definition's suite in memory.

use mason_definition::{parse, validate, Capabilities};

#[test]
fn the_ios_unit_suite_is_github_only_in_the_definition() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.mason/mason.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let (head, tail) = text.split_once("[suite.ios-unit]\n").expect("ios-unit suite");
    let marked = if tail.contains("github_only") {
        text.clone()
    } else {
        format!("{head}[suite.ios-unit]\ngithub_only = true\n{tail}")
    };
    let d = parse(&marked).unwrap();
    assert!(validate(&d, &Capabilities::now()).is_empty());
    let s = d.testing.suite("ios-unit").expect("ios-unit suite");
    assert!(s.github_only);
    assert_eq!(s.min_tests, 1);
    assert!(s.command.contains("make ios-test"));
}
