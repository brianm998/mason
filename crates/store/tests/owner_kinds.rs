// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner chat's message kinds (task 1620): rows from before kinds existed read as their role,
//! and a plan or status row can be replaced.

use mason_store::migrations::migrate_to;
use mason_store::Store;
use rusqlite::Connection;

#[test]
fn old_rows_read_as_their_role_and_new_rows_keep_their_kind_and_meta() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    let id = s
        .add_owner_session(None, "task", "default", "brian", 1)
        .unwrap();
    // The old writer: a role and a text.
    s.add_owner_message(id, "agent", "hello", 2).unwrap();
    s.add_owner_message(id, "tool", "Read: a.rs", 3).unwrap();
    let e = s
        .add_owner_message_kind(id, "tool", "edit", "Edit: a.rs", "{\"path\":\"a.rs\"}", 4)
        .unwrap();
    let m = s.owner_messages(id, 0).unwrap();
    let kinds: Vec<(&str, &str)> = m
        .iter()
        .map(|m| (m.role.as_str(), m.kind.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [("agent", "agent"), ("tool", "tool"), ("tool", "edit")]
    );
    assert_eq!(m[0].meta, "");
    assert_eq!(m[2].meta, "{\"path\":\"a.rs\"}");
    s.update_owner_message(e, "Edit: b.rs", "{\"path\":\"b.rs\"}")
        .unwrap();
    let m = s.owner_messages(id, 2).unwrap();
    assert_eq!(
        (m[0].text.as_str(), m[0].meta.as_str()),
        ("Edit: b.rs", "{\"path\":\"b.rs\"}")
    );
}

#[test]
fn a_row_written_before_the_migration_keeps_its_text_and_reads_as_its_role() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("old.db");
    let mut c = Connection::open(&path).unwrap();
    // The step before the one that adds `kind`/`meta`, wherever later steps are appended.
    let before =
        mason_store::migrations::step_containing("ALTER TABLE owner_messages ADD COLUMN kind")
            .expect("the owner_messages kind step exists");
    migrate_to(&mut c, before).unwrap();
    c.execute(
        "INSERT INTO owner_sessions(task, kind, account, opened_by, opened_ms, last_ms, state) \
         VALUES (NULL,'task','a','o',1,1,'open')",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO owner_messages(session, role, text, at_ms) VALUES (1,'agent','old reply',5)",
        [],
    )
    .unwrap();
    drop(c);
    // Opening the store runs the rest.
    let s = Store::open(&path).unwrap();
    let m = s.owner_messages(1, 0).unwrap();
    assert_eq!(
        (
            m[0].role.as_str(),
            m[0].kind.as_str(),
            m[0].text.as_str(),
            m[0].meta.as_str()
        ),
        ("agent", "agent", "old reply", "")
    );
}
