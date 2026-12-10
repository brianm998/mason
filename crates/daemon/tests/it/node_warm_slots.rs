// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2032: a node keeps builds warm. Two landing checks of one tier in a row get the same
//! slot, and after the node restarts a task's check gets the slot it had before. Slot numbers
//! are compared, never times.

use crate::support::*;
use mason_daemon::config::NodeSettings;
use mason_daemon::node_run::{Jobs, StartReq};
use std::sync::Arc;

const COORD: &str = "ad7507fdc188cdd0";

/// Start a job with `id` (and `task` as its task cache, when given), wait for it to end, and
/// return its slot and whether it got its key's slot.
fn run(
    jobs: &Arc<Jobs>,
    d: &Arc<mason_daemon::daemon::Daemon>,
    sha: &str,
    id: &str,
    task: Option<&str>,
) -> (u64, bool) {
    let req = StartReq {
        id: id.into(),
        project: "scratch".into(),
        sha: sha.into(),
        build: None,
        command: "true".into(),
        results_file: None,
        env: task
            .map(|t| vec![("MASON_TASK_CACHE".to_string(), t.to_string())])
            .unwrap_or_default(),
        limit_s: 120,
        lease_s: 300,
        base: None,
    };
    let settings = NodeSettings {
        max_jobs: 4,
        ..NodeSettings::default()
    };
    jobs.start(d, COORD, req, &settings, &|_| None).unwrap();
    wait_for("the job to end", 60, || {
        jobs.list()
            .iter()
            .filter(|j| j["id"] == id)
            .all(|j| j["state"] != "running")
    });
    let j = jobs.list().into_iter().find(|j| j["id"] == id).unwrap();
    assert_eq!(j["state"], "done", "{j}");
    let slot = j["slot"].as_u64().unwrap();
    wait_slot_free(jobs, slot);
    (slot, j["slot_hit"].as_bool().unwrap())
}

/// Wait until `jobs` gives `slot` back: a job reports done before its leftovers are stopped and
/// its slot is freed, so the next job could otherwise find the slot still busy.
fn wait_slot_free(jobs: &Arc<Jobs>, slot: u64) {
    wait_for("the slot to be given back", 60, || {
        !jobs.slot_held(COORD, "scratch", slot as u32)
    });
}

#[test]
fn landing_checks_of_one_tier_share_a_slot_and_a_task_keeps_its_slot_across_a_restart() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let data = s.root.path().join("node-data");
    let jobs = Arc::new(Jobs::new(&data));
    let mirror = jobs.mirror_path(COORD, "scratch");
    std::fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    sh(
        &s.repo,
        &["clone", "-q", "--bare", ".", mirror.to_str().unwrap()],
    );
    let sha = sh(&s.repo, &["rev-parse", "HEAD"]).trim().to_string();

    // Two lint tiers of different batches, with a job of another kind between them.
    let (a, hit_a) = run(&jobs, &d, &sha, "b10-r1-lint-clippy", None);
    assert!(!hit_a, "the first one had no slot of its key yet");
    let (other, _) = run(&jobs, &d, &sha, "b10-r1-batch-test", None);
    assert_ne!(
        a, other,
        "the other tier goes to the oldest slot, not the lint one"
    );
    let (b, hit_b) = run(&jobs, &d, &sha, "b11-r3-lint-clippy", None);
    assert_eq!(a, b, "the next batch's lint tier returns to its slot");
    assert!(hit_b);

    // A task's check, then a restart of the node: the task gets its slot again.
    let task = "/cache/7";
    let (t1, _) = run(&jobs, &d, &sha, "t7r1-check-unit", Some(task));
    // The first instance has let go of the slot before the "restarted" one starts.
    wait_slot_free(&jobs, t1);
    let jobs2 = Arc::new(Jobs::new(&data));
    let (t2, hit) = run(&jobs2, &d, &sha, "t7r2-check-unit", Some(task));
    assert_eq!(t1, t2, "the slot map survived the restart");
    assert!(hit);
}
