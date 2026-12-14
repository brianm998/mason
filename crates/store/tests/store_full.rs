// SPDX-License-Identifier: GPL-3.0-or-later

//! A full disk, simulated with `PRAGMA max_page_count` (#2404): a failed append returns `Full`,
//! leaves the world as it was without replaying the log, and later appends are refused at once
//! until a probe, due by an injected clock, succeeds. No timing: the clock is a parameter.

use mason_core::*;
use mason_store::{Store, StoreError, FULL_PROBE_INTERVAL_MS};

fn tick(at: u64) -> Event {
    Event {
        at: Timestamp(at),
        kind: EventKind::Tick,
    }
}

fn registered(s: &Store) {
    s.append(Event {
        at: Timestamp(1),
        kind: EventKind::ProjectRegistered {
            project: ProjectId(1),
            name: "p".into(),
        },
    })
    .unwrap();
}

/// Append ticks at clock `now` until one fails; returns the failure.
fn fill_until_full(s: &Store, now: u64) -> StoreError {
    for i in 0..500_000u64 {
        if let Err(e) = s.append_at(tick(10 + i), now) {
            return e;
        }
    }
    panic!("the capped store never filled");
}

#[test]
fn a_full_store_refuses_without_replaying_and_recovers_by_probe() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    registered(&s);
    let replays = s.replay_count();
    s.cap_pages(Some(0)).unwrap();
    let t0 = 1_000_000_000;

    let e = fill_until_full(&s, t0);
    assert!(matches!(e, StoreError::Full), "{e:?}");
    assert!(s.full_since().is_some());
    let world = s.world().unwrap();
    s.verify().unwrap();
    let seq = s.last_seq().unwrap();

    // Known full: refused at once, world untouched, nothing written.
    for i in 0..5 {
        let r = s.append_at(tick(9_000_000 + i), t0 + 1 + i);
        assert!(matches!(r, Err(StoreError::Full)));
    }
    assert!(std::sync::Arc::ptr_eq(&world, &s.world().unwrap()));
    assert_eq!(s.last_seq().unwrap(), seq);

    // A refused event is still refused as before, and the probe is not spent on it only
    // when it reaches the writer; here it is not yet due, so it gets Full too.
    // Due, but the cap is still on: the probe fails, the state stands.
    let t1 = t0 + FULL_PROBE_INTERVAL_MS;
    assert!(matches!(
        s.append_at(tick(9_100_000), t1),
        Err(StoreError::Full)
    ));
    assert!(s.full_since().is_some());
    assert_eq!(*world, *s.world().unwrap());

    // Room comes back: the next probe, once due, succeeds and clears the state.
    s.cap_pages(None).unwrap();
    assert!(matches!(
        s.append_at(tick(9_200_000), t1 + 1),
        Err(StoreError::Full)
    ));
    let t2 = t1 + FULL_PROBE_INTERVAL_MS;
    s.append_at(tick(9_300_000), t2).unwrap();
    assert!(s.full_since().is_none());
    s.append_at(tick(9_400_000), t2 + 1).unwrap();
    s.verify().unwrap();

    assert_eq!(
        s.replay_count(),
        replays,
        "a failed append replayed the log"
    );
}

#[test]
fn a_refused_event_changes_nothing_on_a_healthy_store() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    registered(&s);
    let before = s.world().unwrap();
    let r = s.append(Event {
        at: Timestamp(5),
        kind: EventKind::Approved { task: TaskId(0) },
    });
    assert!(matches!(r, Err(StoreError::Rejected(_))));
    assert_eq!(*before, *s.world().unwrap());
    assert!(s.full_since().is_none());
}
