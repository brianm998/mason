// SPDX-License-Identifier: GPL-3.0-or-later

//! Store migrations are append-only: `migrate_to` applies steps by index from
//! `PRAGMA user_version`, so a step inserted before an applied one shifts every later index.

use mason_store::migrations::{migrate_to, step_fingerprints, SCHEMA_VERSION};
use rusqlite::Connection;

const LOCK: &str = include_str!("../migrations.lock");

fn locked() -> Vec<&'static str> {
    LOCK.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

#[test]
fn steps_match_the_lock_and_only_grow_at_the_end() {
    let now = step_fingerprints();
    let lock = locked();
    for (i, l) in lock.iter().enumerate() {
        assert!(
            now.get(i).map(String::as_str) == Some(*l),
            "migration step {i} (0-based) differs from crates/store/migrations.lock: it was \
             edited, removed, or a step was inserted before it. Append new migrations at the \
             end; never reorder."
        );
    }
    assert!(
        now.len() == lock.len(),
        "{} new migration step(s) are not in crates/store/migrations.lock; append these lines \
         to it, in order: {:?}",
        now.len().saturating_sub(lock.len()),
        &now[lock.len().min(now.len())..]
    );
}

/// A database as 6283c0b43 left it: every step up to and including `ADD COLUMN base`.
#[test]
fn database_with_base_column_migrates_to_current() {
    let mut conn = Connection::open_in_memory().expect("open");
    // Steps run one at a time up to the `base` column: 6283c0b43 had none of the later ones
    // (held_proposals, the #1499 DELETE, and whatever has been appended since).
    let mut v = 0;
    while conn.prepare("SELECT base FROM task_step_greens").is_err() {
        v += 1;
        migrate_to(&mut conn, v).expect("old steps");
    }
    conn.prepare("SELECT base FROM task_step_greens")
        .expect("base column present");
    assert!(conn.prepare("SELECT id FROM held_proposals").is_err());
    migrate_to(&mut conn, SCHEMA_VERSION).expect("migrate to current");
    conn.prepare("SELECT id FROM held_proposals")
        .expect("held_proposals exists");
}
