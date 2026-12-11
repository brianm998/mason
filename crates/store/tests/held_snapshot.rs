// SPDX-License-Identifier: GPL-3.0-or-later

//! A held snapshot is not changed by a later append. Its own file: the append
//! clones the world on purpose, which would trip the clone counter that
//! `no_copy.rs` asserts on (tests in one file share a process and run in parallel).

use mason_core::*;
use mason_store::Store;

fn ev(s: &Store, at: u64, kind: EventKind) {
    s.append(Event {
        at: Timestamp(at),
        kind,
    })
    .expect("append");
}

fn fill(s: &Store, tasks: u64) {
    ev(
        s,
        1,
        EventKind::ProjectRegistered {
            project: ProjectId(1),
            name: "p".into(),
        },
    );
    for i in 0..tasks {
        let task = TaskId(i);
        ev(
            s,
            10 + i,
            EventKind::TaskFiled {
                project: ProjectId(1),
                title: "t".into(),
                body: "b".into(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: false,
                proposed: false,
                blockers: if i > 0 { vec![TaskId(i - 1)] } else { vec![] },
                not_before: None,
            },
        );
        if i == 0 {
            ev(s, 11, EventKind::Admitted { task, entry: None });
        }
    }
}

#[test]
fn a_held_snapshot_is_not_changed_by_a_later_append() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    fill(&s, 3);
    let held = s.world().unwrap();
    let n = held.tasks.len();
    ev(
        &s,
        500,
        EventKind::TaskFiled {
            project: ProjectId(1),
            title: "more".into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        },
    );
    assert_eq!(held.tasks.len(), n);
    assert_eq!(s.world().unwrap().tasks.len(), n + 1);
}
