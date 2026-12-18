// SPDX-License-Identifier: GPL-3.0-or-later

//! A task that changes the semantic scanner is not sent back by the old scanner (#3158); one
//! that does not still is. Real git, the real coordinator, as in `semantic_repeat`.

use crate::support;
use support::lw::*;
use support::*;

const BASE_STRUCT: &str = "pub struct Task {\n    pub id: u64,\n}\n";
const BASE_USE: &str = "fn make() -> Task {\n    Task {\n        id: 1,\n    }\n}\n";
const FIELD: &str = "pub struct Task {\n    pub id: u64,\n    pub approved_text: String,\n}\n";

fn world_with(extra: &[(&str, &str)]) -> (W, mason_core::TaskId) {
    let w = world(
        "window = \"3s\"\n",
        &[("src/task.rs", BASE_STRUCT), ("src/make.rs", BASE_USE)],
    );
    let mut files = vec![("src/task.rs", FIELD)];
    files.extend_from_slice(extra);
    let t = w.task("adds a field", &files);
    (w, t)
}

#[test]
fn a_task_that_changes_the_scanner_is_not_sent_back_by_the_old_scanner() {
    let (w, t) = world_with(&[("crates/landing/src/semantic.rs", "// the fix\n")]);
    let note = w.d.task_dir(t).join("semantic-note.txt");
    wait_for("the finding to be kept as a note", 120, || note.exists());
    assert!(std::fs::read_to_string(&note).unwrap().contains("approved_text"));
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
}

#[test]
fn a_task_that_does_not_change_the_scanner_is_still_sent_back() {
    let (w, t) = world_with(&[]);
    wait_for("the task to go back", 120, || w.sent_back(t).is_some());
    assert!(w.sent_back(t).unwrap().contains("breaks code on the base"));
}
