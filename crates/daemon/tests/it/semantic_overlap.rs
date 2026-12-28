// SPDX-License-Identifier: GPL-3.0-or-later

//! Semantic overlaps (#2926): a waiting task that adds a field to a struct the base builds
//! literally is found before any batch tries it, with the file:line in its message; the batch's build decides (decision 3127). Real git,
//! the real coordinator; the window only has to outlast a few milliseconds of `git merge-tree`.

use crate::support;
use support::lw::*;
use support::*;

const BASE_STRUCT: &str = "pub struct Task {\n    pub id: u64,\n}\n";
const BASE_USE: &str = "fn make() -> Task {\n    Task {\n        id: 1,\n    }\n}\n";

#[test]
fn a_field_added_under_a_literal_on_the_base_is_found_and_the_build_decides() {
    // Decision 3127: the finding (with its file:line) no longer sends the task back before
    // batching; it is kept, and the batch that builds green lands the task and says so.
    let w = world(
        "window = \"3s\"\n",
        &[("src/task.rs", BASE_STRUCT), ("src/make.rs", BASE_USE)],
    );
    let t = w.task(
        "adds a field",
        &[(
            "src/task.rs",
            "pub struct Task {\n    pub id: u64,\n    pub approved_text: String,\n}\n",
        )],
    );
    wait_for("the task to land", 240, || w.landed(t));
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
    let notes: Vec<String> =
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .iter()
            .map(|b| b.note.clone())
            .collect();
    assert!(
        notes
            .iter()
            .any(|n| n.contains("approved_text") && n.contains("src/make.rs:2")),
        "{notes:?}"
    );
}
