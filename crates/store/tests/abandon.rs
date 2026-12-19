// SPDX-License-Identifier: GPL-3.0-or-later
//! `abandon_batches` names the batches it abandoned, so their step hosts can be stopped.

use mason_store::Store;

#[test]
fn abandon_batches_returns_the_ids_of_the_unfinished_ones() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    let a = s.add_batch("p", "1,2", 1).unwrap();
    let b = s.add_batch("p", "3", 2).unwrap();
    let other = s.add_batch("q", "4", 3).unwrap();
    assert_eq!(s.abandon_batches("p", 10).unwrap(), vec![a, b]);
    assert!(s.abandon_batches("p", 11).unwrap().is_empty());
    assert_eq!(s.abandon_batches("q", 12).unwrap(), vec![other]);
}

#[test]
fn a_resume_record_round_trips_and_is_pruned_once_its_batch_is_finished() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    let a = s.add_batch("p", "1,2", 1).unwrap();
    let b = s.add_batch("p", "3", 2).unwrap();
    assert!(
        s.batch_resume(a).unwrap().is_none(),
        "an older batch has none"
    );
    s.put_batch_resume(a, "p", "1:aa,2:bb", "base", 1, 5)
        .unwrap();
    s.put_batch_resume(b, "p", "3:cc", "base", 0, 5).unwrap();
    let r = s.batch_resume(a).unwrap().unwrap();
    assert_eq!(
        (r.heads.as_str(), r.base.as_str(), r.slot),
        ("1:aa,2:bb", "base", 1)
    );
    s.abandon_batch(b, "it could not be reopened: a head moved", 9)
        .unwrap();
    s.prune_batch_resume().unwrap();
    assert!(s.batch_resume(a).unwrap().is_some());
    assert!(s.batch_resume(b).unwrap().is_none());
    let row = s.batch(b).unwrap().unwrap();
    assert_eq!(row.phase, "abandoned");
    assert!(row.note.contains("a head moved"));
}

#[test]
fn the_split_state_of_a_red_batch_survives_a_store_reopen() {
    // #2089: a later round's resume record, its split verdicts and its kept runs are what a
    // restarted daemon replays.
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("mason.db");
    let id = {
        let s = Store::open(&path).unwrap();
        let id = s.add_batch("p", "1,2", 1).unwrap();
        s.set_batch_round(id, 2).unwrap();
        s.put_batch_resume(id, "p", "1:aa", "base2", 1, 5).unwrap();
        s.add_batch_split(id, 2, &[1], false, "green (run)", 6)
            .unwrap();
        s.put_batch_run("p", "base2", "1@aa", "split", true, "{}", 7)
            .unwrap();
        id
    };
    let s = Store::open(&path).unwrap();
    let r = s.batch_resume(id).unwrap().unwrap();
    assert_eq!((r.heads.as_str(), r.base.as_str()), ("1:aa", "base2"));
    let sp = s.batch_splits(id).unwrap();
    assert_eq!(sp.len(), 1);
    assert!(!sp[0].red);
    assert_eq!(s.batches(Some("p"), 5).unwrap()[0].round, 2);
    assert!(s
        .batch_run("p", "base2", "1@aa", "split")
        .unwrap()
        .is_some_and(|(green, _)| green));
}

#[test]
fn a_task_found_on_the_base_is_credited_to_the_batch_a_restart_abandoned() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    let a = s.add_batch("p", "0,1", 1).unwrap();
    let live = s.add_batch("p", "5", 2).unwrap();
    s.abandon_batch(a, "the daemon restarted", 9).unwrap();
    assert_eq!(s.credit_abandoned_batch("p", 0).unwrap(), Some(a));
    assert_eq!(s.batch(a).unwrap().unwrap().landed, "0");
    // Credited once; a second task is appended; a task of no abandoned batch is not.
    assert_eq!(s.credit_abandoned_batch("p", 0).unwrap(), None);
    assert_eq!(s.credit_abandoned_batch("p", 1).unwrap(), Some(a));
    assert_eq!(s.batch(a).unwrap().unwrap().landed, "0,1");
    assert_eq!(s.credit_abandoned_batch("p", 5).unwrap(), None);
    assert_eq!(s.credit_abandoned_batch("q", 0).unwrap(), None);
    assert!(s.batch(live).unwrap().unwrap().landed.is_empty());
}
