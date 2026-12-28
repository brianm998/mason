// SPDX-License-Identifier: GPL-3.0-or-later

//! A task that changes the semantic scanner is not sent back by the old scanner (#3158); one
//! that does not is judged by the build, not sent back by the finding. Real git, the real coordinator.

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
    assert!(std::fs::read_to_string(&note)
        .unwrap()
        .contains("approved_text"));
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
}

#[test]
fn a_task_that_does_not_change_the_scanner_is_not_sent_back_by_the_finding_alone() {
    // Decision 3127: the finding is recorded and the build decides; here the batch builds, so
    // the task lands. (`landing_holds_not_fails` covers the red build.)
    let (w, t) = world_with(&[]);
    wait_for("the task to land", 240, || w.landed(t));
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
}
