// SPDX-License-Identifier: GPL-3.0-or-later

//! The real definition marks `ios-unit` `github_only` (#3062): its make target refuses a Mac
//! without CI, so it must never be placed here.

use mason_definition::{parse, validate, Capabilities};

#[test]
fn the_ios_unit_suite_is_github_only_in_the_definition() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.mason/mason.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let d = parse(&text).unwrap();
    assert!(validate(&d, &Capabilities::now()).is_empty());
    let s = d.testing.suite("ios-unit").expect("ios-unit suite");
    assert!(s.github_only);
    assert_eq!(s.min_tests, 1);
    assert!(s.command.contains("make ios-test"));
}
