// SPDX-License-Identifier: GPL-3.0-or-later

//! #2376: a build refuses a database a newer build migrated, and the database records the event
//! kinds in use so a loader can tell which runtime can read it.

use mason_core::*;
use mason_store::{db_needs, migrations, Store, StoreError};
use rusqlite::Connection;

fn registered(at: u64) -> Event {
    Event {
        at: Timestamp(at),
        kind: EventKind::ProjectRegistered {
            project: ProjectId(1),
            name: "p".into(),
        },
    }
}

#[test]
fn a_newer_schema_is_refused_and_left_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("mason.db");
    drop(Store::open(&p).unwrap());
    let newer = migrations::SCHEMA_VERSION + 1;
    Connection::open(&p)
        .unwrap()
        .pragma_update(None, "user_version", newer)
        .unwrap();
    let e = match Store::open(&p) {
        Err(e) => e,
        Ok(_) => panic!("opened a newer database"),
    };
    assert!(
        matches!(e, StoreError::NewerSchema { db, build } if db == newer && build == migrations::SCHEMA_VERSION),
        "{e:?}"
    );
    let msg = e.to_string();
    assert!(msg.contains(&newer.to_string()), "{msg}");
    assert!(
        msg.contains(&migrations::SCHEMA_VERSION.to_string()),
        "{msg}"
    );
    let v = migrations::version(&Connection::open(&p).unwrap()).unwrap();
    assert_eq!(v, newer, "left unchanged");
}

#[test]
fn the_kinds_row_is_filled_on_first_open_and_grows_only_with_new_kinds() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("mason.db");
    {
        // A database from before the step: the log is there, the row is not.
        let mut conn = Connection::open(&p).unwrap();
        // The step before the one that fills the row, wherever later steps are appended.
        let before = migrations::step_containing("SELECT 'kinds'").unwrap();
        migrations::migrate_to(&mut conn, before).unwrap();
        conn.execute(
            "INSERT INTO events(at, kind, payload) VALUES (1, 'tick', '')",
            [],
        )
        .unwrap();
        let (v, kinds) = db_needs(&p).unwrap();
        assert_eq!(v, before);
        assert_eq!(kinds.into_iter().collect::<Vec<_>>(), ["tick"]);
    }
    let s = Store::open(&p).unwrap();
    let (v, kinds) = db_needs(&p).unwrap();
    assert_eq!(v, migrations::SCHEMA_VERSION);
    assert_eq!(kinds.into_iter().collect::<Vec<_>>(), ["tick"]);
    s.append(registered(2)).unwrap();
    // A kind already in the set, appended again, leaves the set as it is.
    s.append(Event {
        at: Timestamp(3),
        kind: EventKind::Tick,
    })
    .unwrap();
    let (_, kinds) = db_needs(&p).unwrap();
    assert_eq!(
        kinds.into_iter().collect::<Vec<_>>(),
        ["project_registered", "tick"]
    );
}
