// SPDX-License-Identifier: GPL-3.0-or-later

//! An explore session's contract answers `git_read` from the base commit (task 2650).

use crate::support::*;
use mason_adapter_api::contract::StepKind;
use mason_landing::git;
use serde_json::json;

#[test]
fn an_explore_session_reads_origin_develop_through_git_read() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    git::run(p, &["init", "-q"]).unwrap();
    std::fs::write(p.join("Cargo.toml"), "[workspace]\nmarker = 1\n").unwrap();
    git::run(p, &["add", "Cargo.toml"]).unwrap();
    git::run(p, &["commit", "-q", "-m", "base"]).unwrap();
    git::run(p, &["update-ref", "refs/remotes/origin/develop", "HEAD"]).unwrap();
    // The worktree drifts from the base: the answer must come from the base.
    std::fs::write(p.join("Cargo.toml"), "drifted\n").unwrap();

    assert!(StepKind::Explore.tools().contains(&"git_read"));
    assert!(!StepKind::Develop.tools().contains(&"git_read"));
    let c = mason_adapter_api::contract::ContractHandle::new(
        StepKind::Explore,
        Box::new(mason_adapter_api::contract::NoChecks),
    );
    mason_daemon::statetools::attach_in(&c, &d, p);
    let r = c.call(
        "git_read",
        &json!({"command": "show origin/develop:Cargo.toml"}),
    );
    assert!(r.ok && r.text.contains("marker = 1"), "{}", r.text);
    assert!(!r.text.contains("drifted"));
    let r = c.call("git_read", &json!({"command": "push origin develop"}));
    assert!(!r.ok && r.text.contains("refused"), "{}", r.text);
    let r = c.call("git_read", &json!({"command": "show origin/develop:../x"}));
    assert!(!r.ok, "{}", r.text);
}
