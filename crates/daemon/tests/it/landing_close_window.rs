// SPDX-License-Identifier: GPL-3.0-or-later

//! Close window: the owner stops the wait for the batch window. The waiting group forms at once
//! with the members it would have had, and lands the normal way: its suites run, nothing is
//! flagged and no debt is recorded. The window is ten minutes and the tests never let it elapse.

use crate::landing::post_api;
use crate::support::lw::*;
use crate::support::*;
use mason_core::*;

const TOML: &str =
    "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn pid_of(w: &W) -> mason_core::ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn queued(w: &W) -> usize {
    w.d.landing().queued(pid_of(w)).len()
}

fn close(w: &W) -> (u16, serde_json::Value) {
    post_api(&w.d, "/projects/scratch/landing/close-window".into())
}

#[test]
fn close_window_forms_the_waiting_group_as_one_verified_batch() {
    let w = world(TOML, &[]);
    let ts = [
        w.task("one", &[("x/one.txt", "1")]),
        w.task("two", &[("x/two.txt", "2")]),
        w.task("three", &[("x/three.txt", "3")]),
    ];
    wait_for("all three to wait in the window", 60, || queued(&w) == 3);
    assert!(
        ts.iter().all(|t| !w.landed(*t)),
        "the window is ten minutes"
    );
    let (code, body) = close(&w);
    assert_eq!(code, 200, "{body}");
    wait_for("the batch to land", 90, || ts.iter().all(|t| w.landed(*t)));
    for t in ts {
        assert_eq!(
            w.d.store.landing_flag(t.0).unwrap(),
            None,
            "no landing flag"
        );
        assert!(
            w.d.store.debts(Some(t.0), false).unwrap().is_empty(),
            "no debt for #{t}"
        );
    }
    let want = ts.map(|t| t.0.to_string()).join(",");
    let rows = w.d.store.batches(Some("scratch"), 10).unwrap();
    assert_eq!(rows.len(), 1, "one batch of all three: {rows:?}");
    assert_eq!(rows[0].tasks, want);
}

#[test]
fn close_window_does_not_pass_a_freeze() {
    let w = world(TOML, &[]);
    let fix = TaskId(9999);
    w.d.store
        .set_freeze("scratch", "test freeze", Some(fix.0), 1)
        .unwrap();
    let t = w.task("held", &[("x/held.txt", "1")]);
    let (code, body) = close(&w);
    assert_eq!(code, 409, "a frozen queue has no group to close: {body}");
    assert!(
        !w.d.landing().window_close_pending(pid_of(&w)),
        "nothing was queued to close"
    );
    assert!(!w.landed(t), "a freeze holds the task");
    assert!(w.d.store.batches(Some("scratch"), 10).unwrap().is_empty());
}

#[test]
fn close_window_with_no_window_group_is_a_conflict() {
    let w = world(TOML, &[]);
    let (code, body) = close(&w);
    assert_eq!(code, 409, "{body}");
    let (code, _) = post_api(&w.d, "/projects/nope/landing/close-window".into());
    assert_eq!(code, 404);
}

#[test]
fn close_window_only_closes_once() {
    let w = world(TOML, &[]);
    let a = w.task("first", &[("x/a.txt", "1")]);
    wait_for("it to wait", 60, || queued(&w) == 1);
    let (code, body) = close(&w);
    assert_eq!(code, 200, "{body}");
    wait_for("the first to land", 90, || w.landed(a));
    // A later task waits for a window of its own.
    let b = w.task("later", &[("x/b.txt", "1")]);
    wait_for("it to wait", 60, || queued(&w) == 1);
    assert!(
        !w.d.landing().window_close_pending(pid_of(&w)),
        "the request was spent by the first batch"
    );
    assert!(!w.landed(b), "the closed window did not stay closed");
    assert_eq!(w.d.store.batches(Some("scratch"), 10).unwrap().len(), 1);
    let (code, _) = close(&w);
    assert_eq!(code, 200, "its own window can be closed again");
    wait_for("the later task to land", 90, || w.landed(b));
}
