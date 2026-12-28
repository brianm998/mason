// SPDX-License-Identifier: GPL-3.0-or-later

//! #3029: Update now really abandons the batches it names. The drain runs in the test process
//! (a real `exec` would replace it) and the restart is `landing::abandon_left_behind`, the sweep
//! the new daemon runs at start. Every wait is on store or update state, never on time.

#![cfg(unix)]

use crate::support::lw::*;
use crate::support::orphans::blocking_loop;
use crate::support::*;
use mason_daemon::{landing, update};
use std::time::Duration;

const LANDING: &str = "window = \"0s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// A world with a batch held in its verification by a suite that blocks until `release` exists.
/// The batch is put in `phase` at round 2 with a resume record. A takeover waits for it only when
/// a restart cannot reopen it (`promoting` after a red round); a verifying one is resumed (#3556).
fn held(phase: &str) -> (W, u64, std::path::PathBuf) {
    let w = world(LANDING, &[]);
    let release = w.s.root.path().join("release");
    let script = format!(
        "#!/bin/sh\necho 1..1\n{wait}\necho 'ok 1 - integration'\n",
        wait = blocking_loop(w.s.root.path(), &release, std::process::id(), "0.1"),
    );
    w.s.push_files(&[("checks.sh", &script)], "blocking suite");
    w.task("one", &[("x/one.txt", "1")]);
    let p = w.d.project_id_by_name("scratch").unwrap();
    wait_for("a batch to run", 90, || {
        w.d.landing().running_batches(p) == 1
    });
    // The batch counts as running before its row is written, and the coordinator rewrites the
    // row's round and phase as it starts: wait until it sits in its first verification, where
    // the blocking suite holds it and nothing writes the row again.
    wait_for("the batch to be verifying in round 1", 60, || {
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .first()
            .is_some_and(|b| b.phase == "verifying" && b.round >= 1)
    });
    let b = w.d.store.batches(Some("scratch"), 10).unwrap().remove(0);
    w.d.store.set_batch_round(b.id, 2).unwrap();
    w.d.store
        .set_batch(b.id, phase, "", "", "", &b.head, false, 1_000)
        .unwrap();
    w.d.store
        .put_batch_resume(b.id, "scratch", "1:aa", "base", 1, 1_000)
        .unwrap();
    // The sweep after the restart is a later daemon's: the batch is older than it. Here the
    // same daemon runs it, so the row is dated back.
    rusqlite::Connection::open(w.d.cfg.store_path())
        .unwrap()
        .execute("UPDATE batches SET at=1000 WHERE id=?1", [b.id as i64])
        .unwrap();
    (w, b.id, release)
}

fn phase_of(w: &W) -> String {
    w.d.update_status.lock().unwrap().phase.clone()
}

fn update_now_then_restart(phase: &str) {
    let (w, id, release) = held(phase);
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    wait_for("the update to wait", 60, || {
        phase_of(&w) == "waiting for landing"
    });
    update::update_now(&w.d).unwrap();
    waiter.join().unwrap();
    // The restart: the sweep must end the batch, not offer it again.
    landing::abandon_left_behind(&w.d);
    let b = w.d.store.batch(id).unwrap().unwrap();
    assert!(b.finished_at.is_some(), "{b:?}");
    assert_eq!(b.phase, "abandoned", "{b:?}");
    assert!(b.note.contains("Update now"), "{}", b.note);
    assert!(b.note.contains("queued again"), "{}", b.note);
    std::fs::write(release, "").unwrap();
    w.d.landing().set_draining(false);
}

#[test]
fn update_now_abandons_a_batch_a_restart_cannot_reopen() {
    update_now_then_restart("promoting");
}

#[test]
fn a_takeover_neither_waits_for_nor_abandons_a_later_round_verifying_batch() {
    let (w, id, release) = held("verifying");
    // A long cap: were the batch waited for, this would not return while the suite is held.
    update::drain_within(&w.d, Duration::from_secs(3600));
    let said = w.d.update_status.lock().unwrap().log.join("\n");
    landing::abandon_left_behind(&w.d);
    let b = w.d.store.batch(id).unwrap().unwrap();
    std::fs::write(release, "").unwrap();
    w.d.landing().set_draining(false);
    assert!(said.contains("nothing is abandoned"), "{said}");
    assert!(said.contains(&format!("#{id} (verifying)")), "{said}");
    assert!(b.finished_at.is_none(), "{b:?}");
    assert_eq!(b.phase, "verifying", "{b:?}");
}

#[test]
fn update_now_abandons_a_red_batch_and_a_restart_does_not_reopen_it() {
    // The name is kept for the ticket; the behaviour is #2970's: a takeover does not wait for a
    // red batch, Update now has nothing to abandon, and a restart reopens its split.
    red_batch_is_not_waited_for_and_a_restart_reopens_it();
}

fn red_batch_is_not_waited_for_and_a_restart_reopens_it() {
    let (w, id, release) = held("red");
    // A zero cap: were the red batch waited for, this would not return at once.
    update::drain_within(&w.d, Duration::ZERO);
    let after_drain = w.d.store.batch(id).unwrap().unwrap();
    let heads = w.d.store.batch_resume(id).unwrap();
    landing::abandon_left_behind(&w.d);
    let after_restart = w.d.store.batch(id).unwrap().unwrap();
    std::fs::write(release, "").unwrap();
    w.d.landing().set_draining(false);
    assert!(after_drain.finished_at.is_none(), "{after_drain:?}");
    assert_eq!(after_drain.phase, "red", "{after_drain:?}");
    assert!(format!("{heads:?}").contains("1:aa"), "{heads:?}");
    assert!(after_restart.finished_at.is_none(), "{after_restart:?}");
}

#[test]
fn a_drained_takeover_still_reopens_a_verifying_batch() {
    let (w, id, release) = held("verifying");
    // Past its cap, with no Update now: the batch is left as it was.
    update::drain_within(&w.d, Duration::ZERO);
    landing::abandon_left_behind(&w.d);
    let b = w.d.store.batch(id).unwrap().unwrap();
    assert!(b.finished_at.is_none(), "{b:?}");
    assert_eq!(b.phase, "verifying");
    std::fs::write(release, "").unwrap();
    w.d.landing().set_draining(false);
}
