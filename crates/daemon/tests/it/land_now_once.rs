// SPDX-License-Identifier: GPL-3.0-or-later

//! #2953: a Land now mark is for one batch. A member that leaves its batch without landing has
//! the mark cleared (`now` as well as `now_running`), the batch note says so, and a batch that
//! landed nothing is not recorded as `landed`. `land-now --off` clears a mark by hand, for the
//! owner only. Real git, real suites, the real coordinator; nothing here asserts a duration.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const SOLO: &str = "window = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

fn mark(w: &W, t: TaskId, flag: &str) {
    w.d.store
        .set_landing_flag(t.0, flag, "brian", 0, None, None)
        .unwrap();
}

fn flag(w: &W, t: TaskId) -> Option<String> {
    w.d.store.landing_flag(t.0).ok().flatten()
}

fn red_marked(flag_name: &'static str) -> (W, TaskId) {
    let w = world_built(SOLO, &[]);
    let t = w.task_with(
        "red and marked",
        &[("a/red.alpha", "x")],
        move |w, t| mark(w, t, flag_name),
    );
    (w, t)
}

fn batch_of(w: &W, t: TaskId) -> Option<mason_store::BatchRow> {
    w.d.store
        .batches(None, 100)
        .unwrap()
        .into_iter()
        .find(|b| b.tasks.split(',').any(|x| x == t.0.to_string()) && b.finished_at.is_some())
}

#[test]
fn a_now_task_whose_own_batch_is_red_loses_its_mark() {
    let (w, t) = red_marked("now");
    wait_for("it to go back", 180, || w.sent_back(t).is_some());
    wait_for("the batch to finish", 60, || batch_of(&w, t).is_some());
    assert_eq!(flag(&w, t), None, "the mark is spent with its batch");
    let b = batch_of(&w, t).unwrap();
    assert!(
        b.note
            .contains(&format!("Land now on #{} used; it goes back to the ordinary queue", t.0)),
        "{}",
        b.note
    );
}

#[test]
fn a_running_mark_on_a_red_member_is_cleared_too() {
    let (w, t) = red_marked(mason_daemon::suites::LAND_NOW_RUNNING);
    wait_for("it to go back", 180, || w.sent_back(t).is_some());
    wait_for("the batch to finish", 60, || batch_of(&w, t).is_some());
    assert_eq!(flag(&w, t), None);
}

#[test]
fn a_batch_that_landed_nothing_is_not_recorded_landed() {
    let (w, t) = red_marked("now");
    wait_for("it to go back", 180, || w.sent_back(t).is_some());
    wait_for("the batch to finish", 60, || batch_of(&w, t).is_some());
    let b = batch_of(&w, t).unwrap();
    assert!(b.landed.is_empty(), "{b:?}");
    assert_ne!(b.phase, "landed", "{b:?}");
}

#[test]
fn land_now_off_clears_a_mark_for_the_owner_and_refuses_others() {
    let w = world_built("window = \"20m\"\nmax_size = 5\n", &[]);
    let t = w.task("queued", &[("b/ok.txt", "1")]);
    mark(&w, t, "now");
    let path = format!("/tasks/{}/land-now", t.0);
    let (code, _) = crate::newproject::call(
        &w.d,
        "POST",
        "stranger",
        &path,
        serde_json::json!({"off": true}),
    );
    assert_eq!(code, 403);
    assert_eq!(flag(&w, t).as_deref(), Some("now"));
    let (code, _) = crate::newproject::call(
        &w.d,
        "POST",
        &w.d.cfg.owner_names[0],
        &path,
        serde_json::json!({"off": true}),
    );
    assert_eq!(code, 200);
    assert_eq!(flag(&w, t), None);
}
