// SPDX-License-Identifier: GPL-3.0-or-later

//! A force mark is bound to a head and ends at a time (#2391). Time is passed in, never slept.

use mason_store::migrations::{migrate_to, SCHEMA_VERSION};
use mason_store::Store;

fn store() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("m.db")).unwrap();
    (d, s)
}

#[test]
fn force_counts_only_for_its_head_and_before_it_expires() {
    let (_d, s) = store();
    s.set_force_flag(7, "brian", "abc123", 1_000, 5_000)
        .unwrap();
    assert!(s.force_for(7, "abc123", 1_000).unwrap());
    assert!(s.force_for(7, "abc123", 4_999).unwrap());
    assert!(!s.force_for(7, "abc123", 5_000).unwrap(), "expired");
    assert!(!s.force_for(7, "def456", 2_000).unwrap(), "another head");
    assert!(!s.force_for(8, "abc123", 2_000).unwrap(), "another task");
    s.clear_force(7, Some(("abc123", 2_000))).unwrap();
    assert!(s.force_for(7, "abc123", 2_000).unwrap());
    s.clear_force(7, Some(("abc123", 5_000))).unwrap();
    assert!(s.force_mark(7).unwrap().is_none());
    s.clear_landing_flag(7).unwrap();
    assert!(!s.force_for(7, "abc123", 2_000).unwrap());
}

#[test]
fn another_kind_is_never_force() {
    let (_d, s) = store();
    s.set_landing_flag(3, "now", "brian", 1, None, None)
        .unwrap();
    assert!(!s.force_for(3, "x", 2).unwrap());
    assert!(s.force_mark(3).unwrap().is_none());
}

#[test]
fn a_row_from_the_old_schema_is_not_forced() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("old.db");
    {
        let mut c = rusqlite::Connection::open(&path).unwrap();
        migrate_to(&mut c, SCHEMA_VERSION - 1).unwrap();
        c.execute(
            "INSERT INTO landing_flags(task, kind, at, owner) VALUES (5,'force',1,'brian')",
            [],
        )
        .unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.landing_flag(5).unwrap().as_deref(), Some("force"));
    assert!(!s.force_for(5, "", 2).unwrap());
    assert!(!s.force_for(5, "abc", 2).unwrap());
    let m = s.force_mark(5).unwrap().unwrap();
    assert_eq!((m.head, m.expires_at), (None, None));
}
