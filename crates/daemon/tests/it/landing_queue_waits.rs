// SPDX-License-Identifier: GPL-3.0-or-later

//! #3349: time in the landing queue is a wait with the resource `landing` and its reason: behind
//! a batch, frozen, or waiting for the window. It ends when the task joins a batch. The window
//! is ten minutes and the tests never let it elapse; they wait for conditions, never for time.

use crate::landing::post_api;
use crate::support::lw::*;
use crate::support::*;
use mason_core::*;

const TOML: &str =
    "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn landing_wait(w: &W, t: TaskId) -> Option<String> {
    let world = w.d.world().ok()?;
    let x = world.waits.get(&t)?;
    (x.class.as_deref() == Some("landing")).then(|| x.on.clone())
}

#[test]
fn a_queued_task_behind_a_batch_records_a_landing_wait() {
    let w = world(TOML, &[]);
    let t = w.task("queued", &[("x/q.txt", "1")]);
    wait_for("the landing wait to be recorded", 60, || {
        landing_wait(&w, t).is_some()
    });
    // The coordinator's first pass abandons open batches, so the batch is opened after it; the
    // wait is restated when the reason changes.
    let id = w.d.store.add_batch("scratch", "9999", 1).unwrap();
    wait_for("the wait to name the batch", 60, || {
        landing_wait(&w, t).is_some_and(|on| on.contains("behind batch"))
    });
    let on = landing_wait(&w, t).unwrap();
    assert!(on.contains(&format!("behind batch #{id}")), "{on}");
    assert!(on.contains("forming"), "{on}");
}

#[test]
fn a_frozen_task_names_the_freeze_in_its_wait() {
    let w = world(TOML, &[]);
    w.d.store
        .set_freeze("scratch", "test freeze", Some(9999), 1)
        .unwrap();
    let t = w.task("held", &[("x/held.txt", "1")]);
    wait_for("the landing wait to be recorded", 60, || {
        landing_wait(&w, t).is_some()
    });
    let on = landing_wait(&w, t).unwrap();
    assert!(on.contains("frozen by test freeze"), "{on}");
    assert!(on.contains("fix #9999"), "{on}");
}

#[test]
fn the_wait_ends_when_the_task_joins_a_batch() {
    let w = world(TOML, &[]);
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the landing wait to be recorded", 60, || {
        landing_wait(&w, t).is_some()
    });
    assert_eq!(
        landing_wait(&w, t).as_deref(),
        Some("waiting for the batch window")
    );
    let (code, body) = post_api(&w.d, "/projects/scratch/landing/close-window".into());
    assert_eq!(code, 200, "{body}");
    wait_for("the task to land", 90, || w.landed(t));
    assert_eq!(landing_wait(&w, t), None);
}
