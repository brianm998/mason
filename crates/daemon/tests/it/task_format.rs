// SPDX-License-Identifier: GPL-3.0-or-later
//! The task format: the footer file, CLAUDE.md's filing rule and the review block (#2885).

use mason_daemon::file_hold::paths_in_body;
use mason_daemon::numbers::{review_block, Mine, DECISION_WHEN, EXEMPT_CHANGE};
use std::path::Path;

fn root_file(p: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(p)).unwrap()
}

#[test]
fn the_footer_file_starts_with_the_recognised_line_and_has_the_cargo_bullet() {
    let f = root_file(".mason/task-footer.md");
    assert!(f.starts_with("How to work in this repository (the same as every earlier stage):"));
    assert!(f.contains("Prove a change in behaviour with cargo tests named in **Tests**"));
    assert!(f.contains("`No new test: <reason>`"));
    assert!(f.contains("still need a test that fails without the change"));
    assert!(f.contains("only for what a cargo test cannot do"));
    let named = paths_in_body(&f);
    assert!(
        !named.iter().any(|p| p.starts_with("scripts/exit")),
        "{named:?}"
    );
}

#[test]
fn the_footer_exempts_the_same_changes_from_tests_and_from_paperwork() {
    let f = root_file(".mason/task-footer.md");
    assert!(f.contains(&format!("A change that {EXEMPT_CHANGE} needs no new test")));
    assert!(f.contains("needs no stage note and no decision record"));
    assert!(f.contains(DECISION_WHEN));
}

#[test]
fn claude_md_points_at_the_footer_file() {
    let c = root_file("CLAUDE.md");
    assert!(c.contains(".mason/task-footer.md"));
    assert!(!c.contains("mason task show 54"));
    assert!(c.contains("`No new test: <reason>`"));
    assert!(c.contains("without the change. A `scripts/exit/sNNNN.sh` is the exception"));
}

#[test]
fn a_review_with_a_new_script_names_the_finding() {
    let b = review_block(&Mine {
        exit: Some(2878),
        decision: Some(2631),
        from_stage: false,
    });
    assert!(b.contains("scripts/cargo-only.sh valid"), "{b}");
    assert!(
        b.contains("move the tests into the crate and name them"),
        "{b}"
    );
    assert!(b.contains("required"), "{b}");
}
