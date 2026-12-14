// SPDX-License-Identifier: GPL-3.0-or-later

//! World snapshots: a start with a snapshot reduces only the tail, and a snapshot that is
//! stale, foreign, past the log or corrupt is ignored (never an error). Counts events
//! replayed, never time.

use mason_core::owner_action::{ActionItem, ActionScope};
use mason_core::*;
use mason_store::{snapshot, Store, StoreError};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

fn db() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("mason.db");
    (d, p)
}

fn ev(at: u64, kind: EventKind) -> Event {
    Event {
        at: Timestamp(at),
        kind,
    }
}

fn file(blockers: Vec<TaskId>, not_before: Option<u64>) -> EventKind {
    EventKind::TaskFiled {
        project: ProjectId(1),
        title: "t".into(),
        body: "body".into(),
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers,
        not_before: not_before.map(Timestamp),
    }
}

/// 14 events with blockers, a not-before, a step run, a wait, a pause and an owner action.
fn fill(s: &Store) {
    let mut at = 0;
    let mut go = |k: EventKind| {
        at += 10;
        s.append(ev(at, k)).unwrap();
    };
    go(EventKind::ProjectRegistered {
        project: ProjectId(1),
        name: "p".into(),
    });
    go(file(vec![], None)); // 1
    go(file(vec![TaskId(0)], None)); // 2
    go(file(vec![], Some(100_000))); // 3
    go(EventKind::Admitted {
        task: TaskId(0),
        entry: None,
    });
    go(EventKind::WaitStarted {
        task: TaskId(0),
        on: "compile slot".into(),
        class: Some("compile".into()),
    });
    go(EventKind::WaitEnded { task: TaskId(0) });
    go(EventKind::Paused { task: TaskId(2) });
    go(EventKind::OwnerActionFiled {
        project: ProjectId(1),
        title: "x".into(),
        checklist: vec![ActionItem {
            name: "A".into(),
            scope: ActionScope::Env("prod".into()),
            how: "do".into(),
            encode: String::new(),
            verify: String::new(),
            blocks: vec![],
        }],
        blockers: vec![TaskId(1)],
        body: "b".into(),
    }); // 4
    for _ in 0..3 {
        go(EventKind::StepSucceeded {
            task: TaskId(0),
            next: None,
        });
    }
    go(file(vec![], None));
    go(EventKind::Resumed { task: TaskId(2) });
}

fn full_world(p: &Path) -> (std::sync::Arc<mason_engine::World>, u64) {
    let s = Store::open_with_snapshots(p, 0).unwrap();
    (s.world().unwrap(), s.replayed_events())
}

fn rows(p: &Path) -> Vec<(i64, String)> {
    let c = Connection::open(p).unwrap();
    let mut st = c
        .prepare("SELECT seq, reducer_hash FROM world_snapshots ORDER BY seq")
        .unwrap();
    let v = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    v
}

#[test]
fn a_snapshot_and_the_tail_equal_a_full_replay() {
    let (_d, p) = db();
    {
        let s = Store::open_with_snapshots(&p, 5).unwrap();
        fill(&s);
        assert_eq!(s.last_seq().unwrap(), 14);
    }
    // Snapshots were taken at 5 and 10.
    let seqs: Vec<i64> = rows(&p).into_iter().map(|r| r.0).collect();
    assert_eq!(seqs, vec![5, 10]);
    let s = Store::open_with_snapshots(&p, 5).unwrap();
    assert_eq!(
        s.replayed_events(),
        4,
        "only the events after the snapshot at 10"
    );
    s.verify().unwrap();
    let (full, n) = full_world(&p);
    assert_eq!(n, 14);
    assert_eq!(*s.world().unwrap(), *full);
}

#[test]
fn a_snapshot_with_another_hash_is_ignored() {
    let (_d, p) = db();
    {
        let s = Store::open_with_snapshots(&p, 5).unwrap();
        fill(&s);
    }
    Connection::open(&p)
        .unwrap()
        .execute(
            "UPDATE world_snapshots SET reducer_hash = 'another build'",
            [],
        )
        .unwrap();
    let (full, _) = full_world(&p);
    let s = Store::open_with_snapshots(&p, 5).unwrap();
    assert_eq!(s.replayed_events(), 14);
    assert_eq!(*s.world().unwrap(), *full);
    s.verify().unwrap();
    // The foreign rows stay for the build that wrote them; this build wrote its own.
    assert!(rows(&p).iter().any(|r| r.1 == snapshot::reducer_hash()));
    assert!(rows(&p).iter().any(|r| r.1 == "another build"));
}

#[test]
fn a_corrupt_snapshot_or_one_past_the_log_falls_back_to_a_full_replay() {
    let (_d, p) = db();
    {
        let s = Store::open_with_snapshots(&p, 5).unwrap();
        fill(&s);
    }
    let c = Connection::open(&p).unwrap();
    c.execute("UPDATE world_snapshots SET body = x'0102030405'", [])
        .unwrap();
    // A well-formed snapshot of a later point than the log has.
    c.execute(
        "INSERT INTO world_snapshots(seq, reducer_hash, body) VALUES (999, ?1, ?2)",
        params![
            snapshot::reducer_hash(),
            snapshot::encode(&mason_engine::World::new())
        ],
    )
    .unwrap();
    drop(c);
    let (full, _) = full_world(&p);
    let s = Store::open_with_snapshots(&p, 5).unwrap();
    assert_eq!(s.replayed_events(), 14);
    assert_eq!(*s.world().unwrap(), *full);
}

#[test]
fn a_flipped_byte_is_refused_by_the_checksum() {
    let (_d, p) = db();
    let s = Store::open_with_snapshots(&p, 5).unwrap();
    fill(&s);
    let w = s.world().unwrap();
    let mut bytes = snapshot::encode(&w);
    assert_eq!(
        snapshot::decode(&bytes).unwrap_or_else(|_| panic!("decodes")),
        *w
    );
    let mid = bytes.len() / 2;
    bytes[mid] ^= 1;
    assert!(snapshot::decode(&bytes).is_err());
    bytes.truncate(bytes.len() - 1);
    assert!(snapshot::decode(&bytes).is_err());
}

#[test]
fn verify_fails_when_a_snapshot_disagrees_with_the_replay() {
    let (_d, p) = db();
    let s = Store::open_with_snapshots(&p, 5).unwrap();
    fill(&s);
    s.verify().unwrap();
    let c = Connection::open(&p).unwrap();
    // Decodable, but a different world than the log gives.
    c.execute(
        "UPDATE world_snapshots SET body = ?1 WHERE seq = 10",
        params![snapshot::encode(&mason_engine::World::new())],
    )
    .unwrap();
    assert!(matches!(s.verify(), Err(StoreError::Inconsistent(_))));
    // Not decodable at all.
    c.execute("UPDATE world_snapshots SET body = x'00' WHERE seq = 10", [])
        .unwrap();
    assert!(matches!(s.verify(), Err(StoreError::Inconsistent(_))));
}
