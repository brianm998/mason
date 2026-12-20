// SPDX-License-Identifier: GPL-3.0-or-later

//! #3346: a restart reopens a landing batch that was stacked, promoting or fixing, instead of
//! abandoning it; a forming batch still just forms again. These drive the records a dead daemon
//! leaves in a real store through the pure decisions of `reopen`; nothing is timed.

use mason_daemon::reopen::{self, Decision, PromotePlan};
use mason_store::{BatchRow, Store};

const HEADS: &str = "1:aa,2:bb";

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("store.db")).unwrap();
    (dir, s)
}

/// An unfinished batch in `phase`, with the resume record `heads` kept for it.
fn unfinished(s: &Store, phase: &str, heads: &str) -> BatchRow {
    let id = s.add_batch("scratch", "1,2", 1).unwrap();
    s.set_batch(id, phase, "", "", "", "head1", false, 2)
        .unwrap();
    s.put_batch_resume(id, "scratch", heads, "base1", 2, 3)
        .unwrap();
    s.batch(id).unwrap().unwrap()
}

fn queue() -> Vec<(u64, String)> {
    vec![(1, "aa".into()), (2, "bb".into())]
}

#[test]
fn a_stacked_batch_is_reopened_after_a_restart() {
    let (_d, s) = store();
    let b = unfinished(&s, "verifying", &reopen::format_stacked(4, HEADS));
    let r = s.batch_resume(b.id).unwrap();
    let o = reopen::classify(&b, r.as_ref(), 10).expect("a stacked batch is offered");
    assert_eq!(o.stacked_on, Some(4), "it remembers its parent");
    assert_eq!(o.tasks, queue());
    assert_eq!(o.base, "base1");
    assert!(!o.promoting);
    assert_eq!(reopen::decide(&o, &queue(), 11), Decision::Reopen);
    // A record written before this change says why there is nothing to resume from.
    let old = unfinished(&s, "verifying", "skipped:stacked on #4");
    let e = reopen::classify(&old, s.batch_resume(old.id).unwrap().as_ref(), 10).unwrap_err();
    assert!(e.contains("stacked on #4"), "{e}");
}

#[test]
fn a_promoting_batch_finishes_after_a_restart() {
    let (_d, s) = store();
    let b = unfinished(&s, "promoting", HEADS);
    let r = s.batch_resume(b.id).unwrap();
    let o = reopen::classify(&b, r.as_ref(), 10).expect("a promoting batch is offered");
    assert!(o.promoting);
    assert_eq!(o.head, "head1");
    assert_eq!(reopen::decide(&o, &queue(), 11), Decision::Reopen);
    // Its head is still a fast-forward of the base and not on it yet: promotion finishes.
    assert_eq!(reopen::promote_plan(true, false), PromotePlan::Finish);
    // The base moved, or already holds the head: it verifies again.
    assert_eq!(reopen::promote_plan(false, false), PromotePlan::Reverify);
    assert_eq!(reopen::promote_plan(true, true), PromotePlan::Reverify);
    // After a red round, with a task already landed or parked, the record is not enough.
    let mut later = b.clone();
    later.landed = "1".into();
    let e = reopen::classify(&later, r.as_ref(), 10).unwrap_err();
    assert!(e.contains("promoting after a red round"), "{e}");
    // A forced batch kept no record and is still abandoned, saying so.
    let forced = unfinished(&s, "promoting", "skipped:forced");
    let e = reopen::classify(&forced, s.batch_resume(forced.id).unwrap().as_ref(), 10).unwrap_err();
    assert!(e.contains("forced"), "{e}");
}

#[test]
fn a_fixing_batch_resumes_its_fix_rung_after_a_restart() {
    let (_d, s) = store();
    let b = unfinished(&s, "fixing", HEADS);
    s.set_batch_round(b.id, 2).unwrap();
    let b = s.batch(b.id).unwrap().unwrap();
    let r = s.batch_resume(b.id).unwrap();
    let o = reopen::classify(&b, r.as_ref(), 10).expect("a fixing batch is offered");
    assert_eq!(o.round, 2, "it starts again in the round it was fixing");
    assert_eq!(o.tasks, queue());
    assert!(!o.promoting && o.stacked_on.is_none());
    // A member that did not come back before the grace ended gives it up, saying which.
    let partial = vec![(1, "aa".to_string())];
    assert_eq!(reopen::decide(&o, &partial, 11), Decision::Wait);
    match reopen::decide(&o, &partial, 10 + reopen::REJOIN_GRACE_MS) {
        Decision::Drop(w) => assert!(w.contains("#2 did not rejoin"), "{w}"),
        d => panic!("{d:?}"),
    }
}

#[test]
fn a_forming_batch_forms_again_after_a_restart() {
    let (_d, s) = store();
    let b = unfinished(&s, "forming", HEADS);
    let e = reopen::classify(&b, s.batch_resume(b.id).unwrap().as_ref(), 10).unwrap_err();
    assert!(e.contains("forming") && e.contains("next batch"), "{e}");
    // The note a restart leaves names the phase and why.
    let m = unfinished(&s, "merged", HEADS);
    let e = reopen::classify(&m, s.batch_resume(m.id).unwrap().as_ref(), 10).unwrap_err();
    assert!(e.contains("merged"), "{e}");
}
