// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2328: the owner can take a tick back, and the last tick does not close the task until a
//! grace has passed. The grace is driven by the daemon's injectable clock, never by sleeping.

use crate::support::*;
use mason_core::*;
use mason_daemon::{owneraction, Daemon};
use serde_json::json;
use std::sync::Arc;

fn world() -> (Scratch, Arc<Daemon>, TaskId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let list = owneraction::parse_checklist(&json!([
        {"name": "One", "scope": "manual", "how": "do one"},
        {"name": "Two", "scope": "manual", "how": "do two"}
    ]))
    .unwrap();
    let t = owneraction::file(&d, pid, "two steps", "Why.", list, vec![]).unwrap();
    d.set_clock_ms(1_000_000);
    (s, d, t)
}

fn state(d: &Arc<Daemon>, t: TaskId) -> State {
    d.world().unwrap().tasks[&t].state
}

fn detail(d: &Arc<Daemon>, t: TaskId) -> mason_protocol::TaskDetailView {
    let w = d.world().unwrap();
    mason_daemon::views::Ctx::new(d, &w)
        .task_detail(t.0)
        .expect("task detail")
}

#[test]
fn the_last_tick_waits_out_the_grace_and_an_undo_inside_it_keeps_the_task_open() {
    let (_s, d, t) = world();
    let grace = d.owner_close_grace_ms();
    assert_eq!(grace, 60_000);
    owneraction::tick(&d, t, "One").unwrap();
    assert_eq!(detail(&d, t).owner_action_closes_at_ms, 0);
    owneraction::tick(&d, t, "Two").unwrap();
    // Still open, with the closing time set and both items undoable.
    assert_eq!(state(&d, t), State::Queued);
    let v = detail(&d, t);
    assert_eq!(v.owner_action_closes_at_ms, 1_000_000 + grace);
    assert!(v.owner_action.iter().all(|i| i.can_untick));
    // A re-check inside the grace closes nothing.
    d.set_clock_ms(1_000_000 + grace - 1);
    assert!(owneraction::close_graced(&d).is_empty());
    assert!(owneraction::recheck_all(&d).is_empty());
    // The undo inside the grace: the item is open again, the task stays open, no closing time.
    owneraction::untick(&d, t, "Two").unwrap();
    let v = detail(&d, t);
    assert_eq!(v.owner_action_closes_at_ms, 0);
    assert_eq!(
        v.owner_action
            .iter()
            .map(|i| (i.ticked, i.can_untick))
            .collect::<Vec<_>>(),
        vec![(true, true), (false, false)]
    );
    d.set_clock_ms(1_000_000 + 10 * grace);
    assert!(owneraction::close_graced(&d).is_empty());
    assert_eq!(state(&d, t), State::Queued);
    // Ticked again, and the clock past the grace: the re-check closes it.
    owneraction::tick(&d, t, "Two").unwrap();
    assert_eq!(state(&d, t), State::Queued);
    d.set_clock_ms(1_000_000 + 10 * grace + grace);
    assert_eq!(owneraction::close_graced(&d), vec![t]);
    assert_eq!(state(&d, t), State::Landed);
}

#[test]
fn an_untick_is_refused_for_an_unticked_item_an_unknown_one_and_a_closed_task() {
    let (_s, d, t) = world();
    let e = owneraction::untick(&d, t, "One").unwrap_err();
    assert!(
        e.contains("not ticked") && e.contains("nothing to undo"),
        "{e}"
    );
    assert!(owneraction::untick(&d, t, "Nope")
        .unwrap_err()
        .contains("no item"));
    owneraction::tick(&d, t, "One").unwrap();
    owneraction::tick(&d, t, "Two").unwrap();
    d.set_clock_ms(d.clock_ms() + d.owner_close_grace_ms());
    assert_eq!(owneraction::close_graced(&d), vec![t]);
    let e = owneraction::untick(&d, t, "One").unwrap_err();
    assert!(e.contains("already closed"), "{e}");
}

#[test]
fn the_timeline_says_who_unticked() {
    let (_s, d, t) = world();
    owneraction::tick(&d, t, "One").unwrap();
    owneraction::untick(&d, t, "One").unwrap();
    let (_, summary, task) = mason_daemon::views::summarize(&EventKind::OwnerActionUnticked {
        task: t,
        item: "One".into(),
    });
    assert_eq!((summary.as_str(), task), ("owner unticked: One", t.0));
}
