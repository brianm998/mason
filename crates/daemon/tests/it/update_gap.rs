// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Planned updates keep a least gap after a takeover (#2034): two urgent targets filed inside
//! the gap, with a check in flight that a takeover would cut, cause one takeover, to the newer
//! target, once the check has ended. No duration is asserted.

use crate::support::*;
use crate::update::{
    check_script, plan_text, push, source, start, status, wait_status, write_auto_gap,
};

#[test]
fn two_urgent_targets_inside_the_gap_cause_one_takeover() {
    let gate = tempfile::Builder::new()
        .prefix("msgate")
        .tempdir_in("/tmp")
        .unwrap();
    let (cmd, script) = check_script(gate.path());
    let s = Scratch::new(&cmd, script);
    let src = source(&s, &[&[]]);
    write_auto_gap(&s, "[auto]\nenabled = true\n", 7200);
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &src.shas[0]]);
    wait_status(&s, "c1 to run", 600, |v| {
        v["running"] == src.shas[0].as_str()
    });
    s.mason_ok(&[
        "task",
        "add",
        "Checks its work",
        "--body",
        "Create hello.txt.",
    ]);
    wait_for("the check to start", 600, || {
        gate.path().join("started").exists()
    });
    let first = push(
        &s,
        &[("crates/daemon/src/x.rs", "// x")],
        "fix the updater\n\nUpdate-Urgent: one",
    );
    wait_status(&s, "the first to wait for the gap", 600, |v| {
        plan_text(v).contains("the gap: last takeover")
    });
    let second = push(
        &s,
        &[("crates/daemon/src/y.rs", "// y")],
        "fix the updater again\n\nUpdate-Urgent: two",
    );
    assert_ne!(first, second);
    wait_status(&s, "the second to replace the first", 600, |v| {
        v["latest"] == second.as_str() && plan_text(v).contains("the gap: last takeover")
    });
    assert_eq!(status(&s)["running"], src.shas[0].as_str());
    std::fs::write(gate.path().join("release"), "").unwrap();
    wait_status(&s, "the one takeover, to the second", 600, |v| {
        v["running"] == second.as_str()
    });
    drop(m.child.kill());
    kill_hosts(&s.data_dir);
}
