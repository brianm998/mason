// SPDX-License-Identifier: GPL-3.0-or-later

//! A remote that accepts connections and never answers stalls a fetch, but only up to
//! its deadline, and not the cleanup of another task in the same repository.

use crate::support;
use mason_core::*;
use mason_landing::git;
use serde_json::json;
use std::time::{Duration, Instant};
use support::*;

#[test]
fn a_stalled_fetch_neither_blocks_cleanup_nor_outlives_its_deadline() {
    const TEST: &str =
        "fetch_deadline::a_stalled_fetch_neither_blocks_cleanup_nor_outlives_its_deadline";
    const DONE: &str = "stalled fetch assertions passed";
    // The deadline below is the whole process's, and every test of `it` shares one: set there,
    // it cut any git call of a test running later at 5 s. So this runs in a process of its own.
    // A direct invocation with these arguments is already isolated.
    let child_args = ["--exact", TEST, "--nocapture"];
    if !std::env::args_os().skip(1).eq(child_args) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(child_args)
            .output()
            .expect("run isolated stalled fetch test");
        // Libtest also exits successfully when the filter matches no tests.
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.lines().any(|line| line == DONE),
            "isolated {TEST} did not complete ({})\nstdout:\n{}\nstderr:\n{stderr}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
        );
        return;
    }
    git::set_default_deadline(Duration::from_secs(5));
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let p = d.project(pid).unwrap();

    let b = file_task(&d, "other task");
    let wt = p.worktree(&d.cfg, b.0);
    git::ensure_worktree(&p.path, &wt, &p.branch(b.0), "main").unwrap();
    assert!(wt.join(".git").exists());

    // The remote stops answering: its ssh command takes a minute to say anything. (The exit
    // script does the same with a real listener; a sandbox may allow only `file`.) The repository's
    // own `uploadpack` setting is no longer a way to do it: the daemon refuses such a repository.
    git::run(
        &p.path,
        &[
            "remote",
            "set-url",
            "origin",
            "ssh://localhost/nonexistent.git",
        ],
    )
    .unwrap();
    git::set_ssh_command(&p.path, Some("sleep 60 #".to_string()));

    let started = Instant::now();
    let d2 = d.clone();
    let fetching = std::thread::spawn(move || d2.fetch_remote(pid));
    std::thread::sleep(Duration::from_millis(800));

    let t = Instant::now();
    d.emit(EventKind::Canceled {
        task: b,
        delete_branch: true,
    })
    .unwrap();
    wait_for("the worktree to go", 3, || !wt.join(".git").exists());
    assert!(
        t.elapsed() < Duration::from_secs(3) && started.elapsed() < Duration::from_secs(5),
        "cleanup waited for the fetch"
    );

    let err = fetching.join().unwrap().unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(15));
    eprintln!("{DONE}");
}
