// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Decision 1978: a change whose only cargo-mapped paths are files it adds under docs/stages,
//! docs/decisions and scripts/exit does not add the smoke set. No timing assertions.

use mason_daemon::scope::only_new_own_files;

fn v(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

#[test]
fn new_stage_decision_and_exit_files_alone_skip_the_smoke_set() {
    let paths = v(&[
        "docs/stages/s9999.md",
        "docs/decisions/9999-x.md",
        "scripts/exit/s9999.sh",
    ]);
    assert!(only_new_own_files(&paths, |_| true));
}

#[test]
fn an_edited_existing_doc_keeps_the_smoke_set() {
    let paths = v(&["docs/stages/s9999.md", "docs/self-hosting.md"]);
    assert!(!only_new_own_files(&paths, |_| true));
    let paths = v(&["docs/stages/s9999.md", "docs/stages/s1.md"]);
    assert!(!only_new_own_files(&paths, |p| p == "docs/stages/s9999.md"));
}

#[test]
fn any_crates_path_keeps_the_smoke_set() {
    let paths = v(&["docs/stages/s9999.md", "crates/daemon/src/scope.rs"]);
    assert!(!only_new_own_files(&paths, |_| true));
    assert!(!only_new_own_files(&[], |_| true));
}
