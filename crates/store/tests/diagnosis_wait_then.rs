// SPDX-License-Identifier: GPL-3.0-or-later

//! #2744: a diagnosis wait row written before the `then_json` column keeps its place and reads
//! with no stored action.

use mason_store::migrations::migrate_to;
use mason_store::Store;
use rusqlite::Connection;

#[test]
fn an_old_wait_row_survives_the_migration_with_no_stored_action() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("old.db");
    let mut c = Connection::open(&path).unwrap();
    let before = mason_store::migrations::step_containing(
        "ALTER TABLE diagnosis_waits ADD COLUMN then_json",
    )
    .expect("the then_json step exists");
    migrate_to(&mut c, before).unwrap();
    c.execute(
        "INSERT INTO diagnosis_waits(task, blocker, diagnosis, at_ms) VALUES (5,6,7,8)",
        [],
    )
    .unwrap();
    drop(c);
    let s = Store::open(&path).unwrap();
    assert_eq!(s.diagnosis_waits().unwrap(), vec![(5, 6, None)]);
    s.add_diagnosis_wait(9, 6, 7, 9, Some("{\"action\":\"retry\"}"))
        .unwrap();
    let w = s.diagnosis_waits().unwrap();
    assert_eq!(w[1], (9, 6, Some("{\"action\":\"retry\"}".to_string())));
}
