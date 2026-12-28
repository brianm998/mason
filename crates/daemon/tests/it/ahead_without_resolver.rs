// SPDX-License-Identifier: GPL-3.0-or-later

//! #3910: a project without `agent_resolver` still acts on a waiting task's conflict with the
//! base: the known resolvers and `json_union` merge it, else the task goes back to development
//! with the files. Real git and the real coordinator; the window is long so nothing lands.

use crate::support;
use mason_core::TaskId;
use support::lw::*;
use support::*;

const TOML: &str = "window = \"600s\"\njson_union = [\"*.json\"]\n";

/// The task's branch edits `shared.txt`, then develop edits the same line.
fn conflicting(w: &W) -> TaskId {
    let t = w.task("edits shared", &[("shared.txt", "from the task\n")]);
    w.s.push_files(&[("shared.txt", "from develop\n")], "develop moves");
    t
}

/// Wait until the task has gone back, and return what was recorded about the conflict.
fn sent_back(w: &W, t: TaskId) -> String {
    wait_for("the task to go back to development", 300, || {
        w.d.world().unwrap().tasks[&t].step == "develop"
    });
    std::fs::read_dir(w.d.task_dir(t))
        .unwrap()
        .filter_map(|e| std::fs::read_to_string(e.unwrap().path()).ok())
        .filter(|s| s.contains("conflicts with the base"))
        .collect()
}

#[test]
fn a_conflicting_waiting_task_goes_back_with_its_files_when_there_is_no_resolver() {
    let w = world(TOML, &[]);
    let t = conflicting(&w);
    let said = sent_back(&w, t);
    assert!(said.contains("shared.txt"), "{said}");
    assert!(w.d.store.batches(Some("scratch"), 5).unwrap().is_empty());
}

#[test]
fn a_json_union_conflict_is_still_resolved_ahead_without_a_resolver() {
    let w = world(TOML, &[("keys.json", "{\"a\": 1}\n")]);
    let t = w.task("adds b", &[("keys.json", "{\"a\": 1, \"b\": 2}\n")]);
    w.s.push_files(&[("keys.json", "{\"a\": 1, \"c\": 3}\n")], "develop adds c");
    let head = sh(
        &w.s.repo,
        &["rev-parse", &format!("mason/scratch/t{}", t.0)],
    );
    wait_for("the merge to be kept", 300, || {
        mason_landing::ahead::exists(&w.s.repo, t.0, head.trim())
    });
    let kept = mason_landing::batch::ahead_ref(t.0, head.trim());
    let merged = sh(&w.s.repo, &["show", &format!("{kept}:keys.json")]);
    assert!(
        merged.contains("\"b\"") && merged.contains("\"c\""),
        "{merged}"
    );
    assert_eq!(w.d.world().unwrap().tasks[&t].step, "land");
}

#[test]
fn no_session_starts_without_a_resolver() {
    let w = world(TOML, &[]);
    let t = conflicting(&w);
    sent_back(&w, t);
    let runs =
        w.d.cfg
            .data_dir
            .join(mason_daemon::conflictagent::RUNS_FILE);
    assert!(!runs.exists(), "a resolver session was recorded");
}
