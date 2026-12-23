// SPDX-License-Identifier: GPL-3.0-or-later

//! #3556: a self-update takeover never waits for or abandons a batch the new daemon reopens from
//! its record; it says which batches it leaves to be resumed. Records in a real store, pure
//! decisions; nothing is timed.

use mason_daemon::reopen::{self, Decision};
use mason_daemon::update::takeover_waits_for;
use mason_store::{BatchRow, ResumeRow, Store};

const HEADS: &str = "1:aa,2:bb";

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("store.db")).unwrap();
    (dir, s)
}

fn unfinished(s: &Store, phase: &str, round: u64, heads: &str) -> (BatchRow, Option<ResumeRow>) {
    let id = s.add_batch("scratch", "1,2", 1).unwrap();
    s.set_batch(id, phase, "", "", "", "head1", false, 2)
        .unwrap();
    if round > 1 {
        s.set_batch_round(id, round).unwrap();
    }
    s.put_batch_resume(id, "scratch", heads, "base1", 2, 3)
        .unwrap();
    (s.batch(id).unwrap().unwrap(), s.batch_resume(id).unwrap())
}

fn queue() -> Vec<(u64, String)> {
    vec![(1, "aa".into()), (2, "bb".into())]
}

#[test]
fn a_takeover_resumes_a_verifying_batch_at_its_step() {
    let (_d, s) = store();
    for round in [1, 3] {
        let (b, r) = unfinished(&s, "verifying", round, HEADS);
        assert!(reopen::survives_restart(&b, r.as_ref()));
        let o = reopen::classify(&b, r.as_ref(), 10).unwrap();
        assert_eq!(o.round, round, "it resumes in the round it was in");
        assert_eq!(reopen::decide(&o, &queue(), 11), Decision::Reopen);
    }
    // Without a record there is nothing to resume from.
    let (b, _) = unfinished(&s, "verifying", 2, HEADS);
    assert!(!reopen::survives_restart(&b, None));
}

#[test]
fn a_fixing_batch_is_reopened_after_a_restart() {
    let (_d, s) = store();
    let (b, r) = unfinished(&s, "fixing", 2, HEADS);
    assert!(reopen::survives_restart(&b, r.as_ref()));
    let o = reopen::classify(&b, r.as_ref(), 10).unwrap();
    assert_eq!(o.round, 2);
    assert_eq!(o.tasks, queue());
}

#[test]
fn a_promoting_batch_finishes_after_a_restart() {
    let (_d, s) = store();
    let (b, r) = unfinished(&s, "promoting", 1, HEADS);
    assert!(reopen::survives_restart(&b, r.as_ref()));
    assert!(reopen::classify(&b, r.as_ref(), 10).unwrap().promoting);
    assert_eq!(
        reopen::promote_plan(true, false),
        reopen::PromotePlan::Finish
    );
    // A stacked batch is reopened too.
    let (st, sr) = unfinished(&s, "verifying", 1, &reopen::format_stacked(4, HEADS));
    assert!(reopen::survives_restart(&st, sr.as_ref()));
}

#[test]
fn a_takeover_abandons_no_batch() {
    let (_d, s) = store();
    let (v, vr) = unfinished(&s, "verifying", 2, HEADS);
    let (f, fr) = unfinished(&s, "fixing", 2, HEADS);
    let (p, pr) = unfinished(&s, "promoting", 1, HEADS);
    let lines = reopen::resumed_lines([
        (&v, vr.as_ref()),
        (&f, fr.as_ref()),
        (&p, pr.as_ref()),
    ]);
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].contains("(verifying)") && lines[1].contains("(fixing)"));
    // Only one whose record says it was forced, or that has none, is still lost.
    let (forced, forced_r) = unfinished(&s, "verifying", 2, "skipped:forced");
    assert!(reopen::resumed_lines([(&forced, forced_r.as_ref())]).is_empty());
    // The phase-only rule still holds for a batch without a record.
    assert!(takeover_waits_for(&p, &["scratch".to_string()], u64::MAX));
}
