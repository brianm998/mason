// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2030: a job that leaves a detached process in its slot has it stopped when the job ends
//! (and the node counts it; the job's own step host may be counted too, so at least one); and a node with too much swap in use refuses a job, saying so.

use crate::support::*;
use mason_daemon::config::NodeSettings;
use mason_daemon::node_run::{JobState, StartReq};

fn alive(pid: &str) -> bool {
    mason_daemon::node_mem::alive(pid.parse().unwrap())
}

#[test]
fn a_finished_jobs_detached_process_is_stopped_and_counted() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let jobs = &d.node.jobs;
    let sha = sh(&s.repo, &["rev-parse", "HEAD"]).trim().to_string();
    let mirror = jobs.mirror_path("coord", "scratch");
    std::fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    sh(
        s.root.path(),
        &[
            "clone",
            "-q",
            "--bare",
            s.repo.to_str().unwrap(),
            mirror.to_str().unwrap(),
        ],
    );
    // A signed copy of a small binary, started from the slot in a session of its own, so that the
    // step host's stopping of the job's process group does not reach it.
    let command = "cp /bin/sleep ./leftover && { codesign -s - ./leftover 2>/dev/null || true; } \
                   && { perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' ./leftover 600 >/dev/null 2>&1 </dev/null & echo $! > leftover.pid; }";
    let req = StartReq {
        id: "left-1".into(),
        project: "scratch".into(),
        sha,
        build: None,
        command: command.into(),
        results_file: None,
        env: vec![],
        limit_s: 120,
        lease_s: 300,
        base: None,
    };
    let h = jobs
        .start(&d, "coord", req, &NodeSettings::default(), &|_| None)
        .expect("the job starts");
    wait_for("the job to end", 120, || {
        h.job.lock().unwrap().state != JobState::Running
    });
    let slot = s.data_dir.join("node/work/coord/scratch/scratch-slot-1");
    let pid = std::fs::read_to_string(slot.join("leftover.pid"))
        .expect("the job wrote the pid")
        .trim()
        .to_string();
    wait_for("the leftover to be stopped and counted", 60, || {
        jobs.leftovers_stopped() >= 1 && !alive(&pid)
    });
    let st = mason_daemon::node_serve::status_value(&d, &NodeSettings::default(), None);
    assert!(st["leftovers_stopped"].as_u64().unwrap_or(0) >= 1, "{st}");

    // Swap over the limit: the node refuses, with the numbers.
    mason_daemon::node_serve::set_switch(&d, true, "test").unwrap();
    std::env::set_var("MASON_TEST_SWAP_USED_MB", "5000");
    let st = mason_daemon::node_serve::status_value(&d, &NodeSettings::default(), None);
    std::env::remove_var("MASON_TEST_SWAP_USED_MB");
    let why = st["why_not"].as_str().unwrap_or_default().to_string();
    assert!(
        why.contains("of swap in use") && why.contains("limit 4 GB"),
        "{st}"
    );
    assert_eq!(st["accepting"], false);
}
