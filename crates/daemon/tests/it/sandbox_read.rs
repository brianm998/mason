// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the command is `sh -c` and the check runs under a step host.

//! A command the daemon runs for a check starts from an allow-listed environment: the
//! daemon's own `SSH_AUTH_SOCK`, `GH_TOKEN` and cloud keys are not in it (s2923). The OS read
//! policy (`sandbox_exec_profile`) is covered by the adapters' tests; the daemon does not
//! wrap its own commands in it yet.

use crate::support::*;
use mason_daemon::hostedcheck::{run, CheckSpec};
use std::time::Duration;

#[test]
fn a_run_check_command_does_not_inherit_the_daemons_secrets() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    // Whatever this process has set, the command must find none of it.
    let cmd = "test -z \"$SSH_AUTH_SOCK\" && test -z \"$GH_TOKEN\" && test -z \"$AWS_SECRET_ACCESS_KEY\" && test -n \"$PATH\" && test -n \"$HOME\"";
    let cmd = format!(
        "{cmd} && test \"$HOME\" = {0}/home && test \"$CODEX_HOME\" = {0}/codex && test \"$TMPDIR\" = {0}/tmp",
        s.root.path().display()
    );
    let sp = CheckSpec {
        id_prefix: "t0r1-check".into(),
        log_dir: work.path().join("logs"),
        cmd,
        build: None,
        cwd: work.path().to_path_buf(),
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
    let r = run(&d, &sp, &mason_daemon::remote::Grant::attached()).unwrap();
    assert!(r.passed, "{r:?}");
}
