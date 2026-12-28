// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the command is `sh -c` and the check runs under a step host.

//! A project's OS sandbox also wraps the commands the daemon runs for its checks (s3934): a
//! command cannot read MASON's data directory, and keeps reading and writing its worktree.
//! Without a sandbox nothing changes.

use crate::support::*;
use mason_daemon::hostedcheck::{run, CheckSpec};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn check(s: &Scratch, sandbox: &str, cmd: impl Fn(&Path) -> String) -> (bool, String) {
    s.write_project("scratch", "true", sandbox);
    let d = s.start();
    let secret: PathBuf = d.cfg.data_dir.join("sr02-secret");
    std::fs::write(&secret, "sr02-secret-text\n").unwrap();
    let work = tempfile::tempdir().unwrap();
    let spec = CheckSpec {
        id_prefix: "t0r1-check".into(),
        log_dir: work.path().join("logs"),
        cmd: cmd(&secret),
        build: None,
        cwd: s.repo.clone(),
        env: vec![],
        limit: Duration::from_secs(60),
        tree: "t".into(),
        stop: None,
        holds: Default::default(),
        label: String::new(),
        place: None,
        global: false,
        reuse_delivered: false,
    };
    let r = run(&d, &spec, &mason_daemon::remote::Grant::attached()).unwrap();
    (r.passed, r.full)
}

#[cfg(target_os = "macos")]
#[test]
fn a_sandboxed_projects_check_cannot_read_masons_data() {
    let s = Scratch::new("true", happy_script());
    let (passed, out) = check(&s, "sandbox = \"sandbox-exec\"", |secret| {
        format!(
            "echo ok > sr02-written && cat sr02-written && ! cat '{}'",
            secret.display()
        )
    });
    assert!(passed, "{out}");
    assert!(
        out.contains("ok") && !out.contains("sr02-secret-text"),
        "{out}"
    );
}

#[test]
fn a_project_without_the_sandbox_runs_checks_as_before() {
    let s = Scratch::new("true", happy_script());
    let (passed, out) = check(&s, "", |secret| format!("cat '{}'", secret.display()));
    assert!(passed, "{out}");
    assert!(out.contains("sr02-secret-text"), "{out}");
}
