// SPDX-License-Identifier: GPL-3.0-or-later

//! #4266: a landing pause stops queued tasks from forming batches and a running batch from
//! pushing. Real git, real suites, the real coordinator; the tasks are queued while the daemon
//! drains, so that they are in the queue when the pause begins.

use crate::support;
use mason_core::*;
use mason_daemon::attention;
use serde_json::json;
use support::lw::*;
use support::*;

const BATCHED: &str =
    "window = \"1s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

const SOLO: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
                    [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
                    [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

fn queued(w: &W) -> Vec<TaskId> {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    w.d.landing().queued(pid)
}

fn batches(w: &W) -> Vec<mason_store::BatchRow> {
    w.d.store.batches(Some("scratch"), 50).unwrap()
}

fn wait_of(w: &W, t: TaskId) -> Option<String> {
    let x = w.d.world().ok()?.waits.get(&t)?.clone();
    (x.class.as_deref() == Some("pause")).then_some(x.on)
}

/// Queue the tasks while nothing forms, pause landing, then let forming go on.
fn queue_then_pause(w: &W, secs: u64, tasks: &dyn Fn() -> Vec<TaskId>) -> Vec<TaskId> {
    w.d.landing().set_draining(true);
    let ids = tasks();
    wait_for("the tasks to queue", 120, || queued(w).len() == ids.len());
    attention::pause(&w.d, "scratch", "landing", "brian", secs).unwrap();
    w.d.landing().set_draining(false);
    ids
}

/// The pause holds the queue: every wait names it, and no batch was formed.
fn assert_held(w: &W, ids: &[TaskId]) {
    wait_for("each wait to name the pause", 60, || {
        ids.iter().all(|t| {
            wait_of(w, *t).as_deref() == Some("paused by brian (landing for scratch)")
        })
    });
    assert!(batches(w).is_empty(), "{:?}", batches(w));
    assert_eq!(queued(w), ids);
}

fn lift(w: &W) {
    attention::resume(&w.d, "scratch", "landing").unwrap();
}

#[test]
fn a_pause_keeps_queued_tasks_from_forming_a_batch() {
    let w = world(BATCHED, &[]);
    let ids = queue_then_pause(&w, 3600, &|| {
        vec![
            w.task("one", &[("x/one.txt", "1")]),
            w.task("two", &[("x/two.txt", "2")]),
        ]
    });
    assert_held(&w, &ids);
    let (code, body) = crate::newproject::call(&w.d, "GET", "brian", "/landing", json!({}));
    assert_eq!(code, 200, "{body}");
    let text = body["projects"][0]["pause"]["text"].as_str().unwrap_or("");
    assert!(
        text.starts_with("landing is paused by brian (landing for scratch) until "),
        "{body}"
    );
    lift(&w);
    wait_for("both to land", 300, || ids.iter().all(|t| w.landed(*t)));
}

#[test]
fn a_solo_group_does_not_form_during_a_pause() {
    let w = world_built(SOLO, &[]);
    let ids = queue_then_pause(&w, 3600, &|| {
        vec![
            w.task("one", &[("a/one.txt", "1")]),
            w.task("two", &[("b/two.txt", "2")]),
        ]
    });
    assert_held(&w, &ids);
    lift(&w);
    wait_for("both to land", 300, || ids.iter().all(|t| w.landed(*t)));
}

#[test]
fn land_now_passes_a_pause() {
    let w = world(BATCHED, &[]);
    let ids = queue_then_pause(&w, 3600, &|| {
        let marked = w.task_with("marked", &[("x/m.txt", "1")], |w, t| {
            w.d.store
                .set_landing_flag(t.0, "now", "brian", 0, None, None)
                .unwrap();
        });
        vec![marked, w.task("waits", &[("x/w.txt", "1")])]
    });
    wait_for("the marked task to land", 300, || w.landed(ids[0]));
    assert!(!w.landed(ids[1]));
    assert_eq!(queued(&w), ids[1..]);
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted() {
    running_body()
}

fn running_body() {
    let dir = tempfile::tempdir().unwrap();
    let (assembled, go) = (dir.path().join("assembled"), dir.path().join("go"));
    // The batch is held after its assembly until the pause is on.
    let hook = format!(
        "touch {}; while [ ! -f {} ]; do sleep 0.1; done",
        assembled.display(),
        go.display()
    );
    let w = world_assembled(&|_| String::new(), &hook, "true");
    let t = w.task("running", &[("x/r.txt", "1")]);
    wait_for("the batch to be assembled", 120, || assembled.exists());
    attention::pause(&w.d, "scratch", "landing", "brian", 3600).unwrap();
    w.s.push_files(&[("other.txt", "o")], "the base moves");
    let tip = sh(&w.s.origin, &["rev-parse", "main"]);
    std::fs::write(&go, "").unwrap();
    wait_for_reporting(
        "the batch to wait before its push",
        180,
        || {
            w.d.progress_of_task(t).iter().any(|p| {
                p.message.contains(
                    "waits to push until the pause ends: landing is paused by brian \
                     (landing for scratch)",
                )
            })
        },
        || {
            format!(
                "{}\nprogress: {:?}\nmain moved: {}\n{}",
                describe_batches(&w.d),
                w.d.progress_of_task(t),
                sh(&w.s.origin, &["rev-parse", "main"]) != tip,
                describe_task(&w.d, t)
            )
        },
    );
    assert_eq!(sh(&w.s.origin, &["rev-parse", "main"]), tip);
    assert!(!w.landed(t));
    lift(&w);
    wait_for("the task to land", 180, || w.landed(t));
    assert!(w.on_main("x/r.txt") && w.on_main("other.txt"));
    assert_eq!(batches(&w).len(), 1, "{:?}", batches(&w));
}

#[test]
fn the_queue_moves_when_a_pause_expires() {
    let w = world(BATCHED, &[]);
    let ids = queue_then_pause(&w, 5, &|| vec![w.task("one", &[("x/one.txt", "1")])]);
    let until = w.d.store.pauses(0).unwrap().last().unwrap().expires_at;
    // Nothing lifts the pause and nothing else happens: its expiry alone moves the queue.
    wait_for("the task to land", 300, || w.landed(ids[0]));
    let rows = batches(&w);
    assert!(rows.iter().all(|b| b.at >= until), "{until}: {rows:?}");
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_0() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_1() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_2() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_3() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_4() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_5() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_6() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_7() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_8() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_9() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_10() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_11() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_12() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_13() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_14() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_15() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_16() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_17() {
    running_body()
}

#[test]
fn a_running_batch_does_not_push_until_the_pause_is_lifted_18() {
    running_body()
}
