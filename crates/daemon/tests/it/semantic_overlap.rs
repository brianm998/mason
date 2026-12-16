// SPDX-License-Identifier: GPL-3.0-or-later

//! Semantic overlaps (#2926): a waiting task that adds a field to a struct the base builds
//! literally is sent back before any batch tries it, with the file:line in its message. Real git,
//! the real coordinator; the window only has to outlast a few milliseconds of `git merge-tree`.

use crate::support;
use support::lw::*;
use support::*;

const BASE_STRUCT: &str = "pub struct Task {\n    pub id: u64,\n}\n";
const BASE_USE: &str = "fn make() -> Task {\n    Task {\n        id: 1,\n    }\n}\n";

#[test]
fn a_field_added_under_a_literal_on_the_base_goes_back_before_batching() {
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
    wait_for("the task to go back", 120, || w.sent_back(t).is_some());
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("approved_text"), "{why}");
    assert!(why.contains("src/make.rs:2"), "{why}");
    assert!(!w.landed(t));
    assert!(w.d.store.batches(Some("scratch"), 20).unwrap().is_empty());
}
