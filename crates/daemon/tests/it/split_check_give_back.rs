// SPDX-License-Identifier: GPL-3.0-or-later

//! A test step whose suite was given back and waits for a node or GitHub is a wait the restart
//! guard sees, so the silent pass leaves it alone (#3189). The clock is driven; nothing waits.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use std::sync::Arc;
use support::*;

fn testing() -> (Scratch, Arc<Daemon>, TaskId, tempfile::TempDir) {
    let gate = tempfile::tempdir().unwrap();
    let cmd = format!(
        "while [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.05; done; test -f hello.txt",
        gate.path().join("go").display(),
        owner = std::process::id()
    );
    let s = Scratch::new(&cmd, happy_script());
    let d = s.start();
    let t = file_task(&d, "held in test");
    wait_for("the test step", 60, || state_of(&d, t) == State::Testing);
    (s, d, t, gate)
}

fn late(d: &Arc<Daemon>) -> u64 {
    let l = &d.cfg.health.limits;
    mason_daemon::daemon::now_ms() + l.stuck_min_ms.max(l.host_silent_ms) + 60_000
}

fn silent(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let w = d.world().unwrap();
    mason_daemon::never_polled::silent_pass(d, &w, now)
}

#[test]
fn a_given_back_split_check_waiting_for_a_place_is_not_restarted_as_silent() {
    let (_s, d, t, _gate) = testing();
    let now = late(&d);
    let wait = mason_daemon::remote_runs::waiting(&d, t.0, "test_step", "place:cargo-workspace");
    assert!(silent(&d, now).is_empty());
    assert_eq!(state_of(&d, t), State::Testing);
    // Once the wait ends the step is silent again, and is restarted.
    drop(wait);
    assert_eq!(silent(&d, now), vec![t.0]);
}
