// SPDX-License-Identifier: GPL-3.0-or-later

//! A batch that is red on a base that is red too parks nobody: the base is asked before the task
//! the failure points at (#2397). Nothing here asserts a duration.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn split_runs(w: &W) -> Vec<Vec<u64>> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .flat_map(|b| w.d.store.batch_splits(b.id).unwrap())
        .map(|r| r.tasks)
        .collect()
}

#[test]
fn a_red_base_parks_nobody_and_is_asked_before_the_suspect() {
    let toml = "window = \"60s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
    // The base is red on the suite before any task is added.
    let w = world(toml, &[("x/red.integration", "base is broken")]);
    let a = w.task("one", &[("x/one.txt", "fine")]);
    let b = w.task("two", &[("x/two.txt", "integration is mentioned here")]);
    let c = w.task("three", &[("x/three.txt", "fine")]);
    wait_for("the search to ask something", 180, || {
        !split_runs(&w).is_empty() || w.landed(a)
    });
    // Nobody was sent back for the base's red.
    assert!(w.sent_back(a).is_none());
    assert!(w.sent_back(b).is_none());
    assert!(w.sent_back(c).is_none());
    // When the search ran at all, the base came before any task alone.
    let runs = split_runs(&w);
    if let Some(first) = runs.first() {
        assert!(first.is_empty(), "{runs:?}");
    }
}
