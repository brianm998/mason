// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

//! An agent's `run_check` on a tree and command it was already answered for gets the earlier
//! result back and nothing runs, unless it asks for `fresh` (#2874).

use crate::support;
use mason_daemon::hostedcheck::{release, run, CheckSpec};
use std::path::Path;
use std::time::Duration;
use support::*;

fn grant() -> mason_daemon::remote::Grant {
    mason_daemon::remote::Grant::attached()
}

fn spec(dir: &Path, cmd: &str, tree: &str, reuse: bool) -> CheckSpec {
    CheckSpec {
        id_prefix: "t0r1-check".into(),
        log_dir: dir.join("logs"),
        cmd: cmd.into(),
        build: None,
        cwd: dir.to_path_buf(),
        env: vec![],
        limit: Duration::from_secs(60),
        tree: tree.into(),
        stop: None,
        holds: Default::default(),
        label: String::new(),
        place: None,
        global: false,
        reuse_delivered: reuse,
    }
}

fn lines(p: &Path) -> usize {
    std::fs::read_to_string(p).map_or(0, |t| t.lines().count())
}

#[test]
fn a_repeated_call_is_answered_from_its_result() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let cmd = format!("echo x >> {}; echo done", marker.display());
    let sp = spec(work.path(), &cmd, "tree-a", true);
    let first = run(&d, &sp, &grant()).unwrap();
    assert!(first.passed && first.reused.is_none());
    let second = run(&d, &sp, &grant()).unwrap();
    assert!(second.passed);
    assert_eq!(second.reused.as_deref(), Some(first.id.as_str()));
    assert_eq!(lines(&marker), 1, "the command ran once");

    // Another tree runs.
    let other = run(&d, &spec(work.path(), &cmd, "tree-b", true), &grant()).unwrap();
    assert!(other.reused.is_none());
    assert_eq!(lines(&marker), 2);
}

#[test]
fn without_reuse_a_repeated_call_runs_again() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let cmd = format!("echo x >> {}; echo done", marker.display());
    let sp = spec(work.path(), &cmd, "tree-a", false);
    run(&d, &sp, &grant()).unwrap();
    let second = run(&d, &sp, &grant()).unwrap();
    assert!(second.reused.is_none());
    assert_eq!(lines(&marker), 2);
}

#[test]
fn a_released_run_is_not_reused() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let cmd = format!("echo x >> {}; echo done", marker.display());
    let sp = spec(work.path(), &cmd, "tree-a", true);
    let first = run(&d, &sp, &grant()).unwrap();
    release(&sp, &first.id);
    let second = run(&d, &sp, &grant()).unwrap();
    assert!(second.reused.is_none());
    assert_eq!(lines(&marker), 2);
}

#[test]
fn a_red_result_is_repeated_as_red() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let cmd = format!("echo x >> {}; echo broken; exit 3", marker.display());
    let sp = spec(work.path(), &cmd, "tree-a", true);
    let first = run(&d, &sp, &grant()).unwrap();
    assert!(!first.passed);
    let second = run(&d, &sp, &grant()).unwrap();
    assert!(!second.passed);
    assert_eq!(second.reused.as_deref(), Some(first.id.as_str()));
    assert!(second.output.contains("broken"));
    assert_eq!(lines(&marker), 1);
}
