// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the suite blocks in a shell loop.

//! #4461: a takeover waits for the running suites of a batch the new daemon could not reopen in
//! place, and the takeover record says why a suite run was thrown away. Every wait is on store,
//! queue or update state; nothing is timed.

use crate::landing_speculation_restart::{restart, stacked, stop, Stacked};
use crate::support::lw::W;
use crate::support::*;
use mason_daemon::update;
use std::time::Duration;

/// The batch ahead keeps no record to resume from, so neither it nor the batch stacked on it can
/// be reopened with its runs.
fn lose_the_parent(st: &Stacked) {
    mason_daemon::reopen::mark_not_to_reopen(&st.w.d.store, st.batches[0], "scratch", "forced");
}

#[test]
fn a_takeover_waits_for_the_suites_of_a_batch_it_could_not_reopen_in_place() {
    let st = stacked();
    lose_the_parent(&st);
    let d = st.w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    let log = || st.w.d.update_status.lock().unwrap().log.join("\n");
    wait_for("the update to say it waits", 60, || {
        st.w.d.update_status.lock().unwrap().phase == "waiting for landing"
    });
    let said = log();
    for b in st.batches {
        assert!(
            said.contains(&format!("scratch #{b} (verifying)")),
            "{said}"
        );
    }
    assert!(!waiter.is_finished());
    std::fs::write(&st.release, "").unwrap();
    waiter.join().unwrap();
    assert!(!log().contains("taking over anyway"), "{}", log());
    st.w.d.landing().set_draining(false);
    wait_for("both to land", 120, || {
        st.tasks.iter().all(|t| st.w.landed(*t))
    });
}

#[test]
fn the_takeover_record_says_why_a_suite_run_was_discarded() {
    let st = stacked();
    lose_the_parent(&st);
    let Stacked {
        w: W { s, d },
        release,
        tasks,
        ..
    } = st;
    // The row the old daemon writes at its exec.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    d.store
        .add_takeover(now, "", "new", "planned", now, "{}")
        .unwrap();
    stop(d);
    let w = W { d: restart(&s), s };
    // The history lines, the restart's own row included.
    let history = || -> String {
        let rows = w.d.store.takeovers(5).unwrap();
        rows.iter()
            .map(mason_daemon::takeover_cost::history_line)
            .collect::<Vec<_>>()
            .join("\n")
    };
    wait_for("the discarded runs to be recorded", 90, || {
        history().matches(": a batch assembled again").count() >= 2
    });
    std::fs::write(&release, "").unwrap();
    wait_for("both to land", 180, || tasks.iter().all(|t| w.landed(*t)));
}
