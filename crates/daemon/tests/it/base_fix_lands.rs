// SPDX-License-Identifier: GPL-3.0-or-later

//! #2918: a base-fix task is judged by its own head, never failed as "red on the base alone".

use mason_daemon::landing::{
    failed_on_base_alone, fix_rung_applies, host_bound_elsewhere, red_reusable,
};
use mason_daemon::suites::OverRun;

// (b) A red with no failed check (a flake that passed on rerun) has no fix rung.
#[test]
fn a_flaky_red_that_passed_its_rerun_skips_the_fix_rung() {
    let mut vr = OverRun::default();
    assert!(!fix_rung_applies(&vr));
    vr.green = true;
    assert!(!fix_rung_applies(&vr));
    vr.green = false;
    vr.failed.insert("windows-check".into());
    assert!(fix_rung_applies(&vr));
}

// (c) A Windows-only check cannot be read on a non-Windows host.
#[test]
fn a_windows_check_has_no_reading_on_this_host() {
    let names = ["windows-check".to_string()];
    assert_eq!(host_bound_elsewhere(names.iter()), !cfg!(windows));
    let others = ["cargo-workspace".to_string()];
    assert!(!host_bound_elsewhere(others.iter()));
}

// (d) No stale verdict is reused while a freeze has a fix task.
#[test]
fn a_red_is_not_reused_while_a_fix_task_holds_the_freeze() {
    assert!(!red_reusable(Some(2854)));
    assert!(red_reusable(None));
}

// (e) A task failed by the base-alone verdict is the one that goes back to landing.
#[test]
fn a_task_failed_on_the_base_alone_is_recognised_for_requeue() {
    assert!(failed_on_base_alone(
        "batch #1578: the failing checks are red on the base alone: windows-check; evidence: x"
    ));
    assert!(!failed_on_base_alone("landing failed: something else"));
}
