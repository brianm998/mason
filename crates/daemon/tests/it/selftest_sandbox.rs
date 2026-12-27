// SPDX-License-Identifier: GPL-3.0-or-later

//! The self-test's sandbox daemon measures nothing of the real machine and never asks GitHub
//! for a newer version, and a landing that does not finish says what it waited on.

use crate::support::{bin, file_task, happy_script, Scratch};
use mason_daemon::selftest::{describe_wait, sandbox_config, wait_landed};
use mason_daemon::Daemon;
use std::time::Duration;

fn sandbox(s: &Scratch) -> std::sync::Arc<Daemon> {
    let cfg = sandbox_config(
        s.data_dir.clone(),
        s.config_dir.clone(),
        bin("mason-step-host", "step-host"),
        bin("mason-adapters", "mason-mcp"),
    );
    s.prefetch();
    mason_landing::git::keep_global_config();
    Daemon::start(cfg).expect("the sandbox daemon starts")
}

#[test]
fn a_selftest_sandbox_daemon_does_not_measure_the_machine() {
    let s = Scratch::new("true", happy_script());
    let d = sandbox(&s);
    assert!(d.cfg.cpu.is_some(), "the CPU reading is fixed");
    assert!(d.cfg.no_update_checker);
    assert!(d.shed.status().is_none(), "no heat shed ran");
    let c = d.update_check.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(c.at_ms, 0, "no look for a newer version was made");
    assert!(c.error.is_none());
}

#[test]
fn a_selftest_timeout_names_the_batch_phase_and_wait() {
    // The words, for a batch held in a phase by a wait.
    let said = describe_wait(
        "Landing",
        "Some(Land)",
        "None",
        Some((7, "verifying", 1, "waiting for heat")),
        Some("compile: held for heat"),
        Some("suite 1 of 3 (step verify)"),
    );
    for want in [
        "batch: #7",
        "phase verifying",
        "wait: compile: held for heat",
        "newest note: suite 1 of 3",
    ] {
        assert!(said.contains(want), "{said} lacks {want}");
    }
    // The real error: a limit of nothing gives up at once and names each part.
    let s = Scratch::new("true", happy_script());
    let d = sandbox(&s);
    let task = file_task(&d, "never lands in zero time");
    let err = wait_landed(&d, task, Duration::ZERO).unwrap_err();
    for want in ["did not land in 0 s", "batch:", "wait:", "newest note:"] {
        assert!(err.contains(want), "{err} lacks {want}");
    }
}
