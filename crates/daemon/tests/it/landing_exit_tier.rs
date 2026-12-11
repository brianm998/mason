// SPDX-License-Identifier: GPL-3.0-or-later

//! s2386, decision 2161: the landing `exit` tier's suites join a batch's suites unless the union
//! is docs only, and the tier is read from the project's own `.mason/landing.toml`. No timing
//! assertions.

use mason_daemon::suites::{add_exit_tier, docs_only};

fn v(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_batch_that_changes_a_crate_gets_the_exit_suite() {
    let mut picked = v(&["cargo-workspace"]);
    add_exit_tier(
        &mut picked,
        &v(&["exit-scripts-landing"]),
        &v(&["crates/daemon/src/landing.rs"]),
        |_| true,
    );
    assert_eq!(picked, v(&["cargo-workspace", "exit-scripts-landing"]));
}

#[test]
fn it_is_added_once_and_a_docs_only_union_skips_it() {
    let mut picked = v(&["exit-scripts-landing"]);
    add_exit_tier(
        &mut picked,
        &v(&["exit-scripts-landing"]),
        &v(&["a.rs"]),
        |_| true,
    );
    assert_eq!(picked.len(), 1);
    let mut none: Vec<String> = vec![];
    add_exit_tier(
        &mut none,
        &v(&["exit-scripts-landing"]),
        &v(&["docs/x.md", "README.md"]),
        |_| true,
    );
    assert!(none.is_empty());
    assert!(docs_only(&v(&["docs/a.txt"])));
    assert!(!docs_only(&v(&["docs/a.md", "scripts/exit/s1.sh"])));
}

#[test]
fn an_undefined_suite_is_left_out() {
    let mut picked: Vec<String> = vec![];
    add_exit_tier(&mut picked, &v(&["nope"]), &v(&["a.rs"]), |_| false);
    assert!(picked.is_empty());
}

#[test]
fn the_projects_landing_toml_names_the_exit_tier_and_no_tier_goes_unrun() {
    let text = include_str!("../../../../.mason/landing.toml");
    let cfg = mason_landing::config::parse(text).unwrap();
    assert_eq!(
        cfg.exit_suites().unwrap(),
        &["exit-scripts-landing".to_string()]
    );
    assert!(mason_landing::config::unrun_tier_problems(&cfg).is_empty());
}
