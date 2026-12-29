// SPDX-License-Identifier: GPL-3.0-or-later

//! `[combine]`: a backed-up landing queue lands as one batch, and a red one takes out only the
//! member the evidence names.

use crate::support::{lw::*, *};
use mason_core::TaskId;
use mason_store::BatchRow;
use serde_json::{json, Value};

const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 2

[suite.integration]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

fn develop_script() -> Value {
    json!({"steps": {"develop": [[
        {"sh": "echo ok > file-$(basename \"$PWD\").txt; git add -A && git -c user.name=t -c user.email=t@t commit -qm \"work $(basename \"$PWD\")\""},
        {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
    ]]}})
}

/// `max_size = 1`: the normal plan needs a batch for every task.
const BASE: &str =
    "window = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
                    [on_red]\nladder = [\"bisect\"]\n";

fn combine(min_tasks: usize) -> String {
    format!("{BASE}[combine]\nenabled = true\nmin_tasks = {min_tasks}\nmin_wait = \"0s\"\nmin_batches = 2\n")
}

/// Tasks placed while a first batch is verifying, so that they all wait when it has landed.
fn queued(w: &W, add: impl FnOnce(&W) -> Vec<TaskId>) -> Vec<TaskId> {
    let gate = tempfile::tempdir().unwrap();
    let open = gate.path().join("open");
    std::fs::write(&open, "").unwrap();
    // The suite waits while the file the gate names is there.
    let first = w.task("first", &[("z/gate.integration", open.to_str().unwrap())]);
    let entered = gate.path().join("open.entered");
    wait_for("the first batch to be verifying", 240, || entered.exists());
    let tasks = add(w);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("the tasks to be in the queue", 120, || {
        let in_queue = w.d.landing.queued(pid);
        tasks
            .iter()
            .all(|t| in_queue.contains(t) || mason_daemon::landing_hold::of(&w.d, *t).is_some())
    });
    assert_eq!(batches(w).len(), 1, "nothing starts beside the first batch");
    std::fs::remove_file(&open).unwrap();
    wait_landed(w, &[first]);
    tasks
}

/// Tasks `t1`..`tN`, each adding a file of its own.
fn plain(w: &W, n: usize) -> Vec<TaskId> {
    (1..=n)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("a/{i}.txt"), "1")]))
        .collect()
}

fn batches(w: &W) -> Vec<BatchRow> {
    let mut b = w.d.store.batches(None, 100).unwrap();
    b.sort_by_key(|b| b.id);
    b
}

fn combined(w: &W) -> Vec<BatchRow> {
    batches(w)
        .into_iter()
        .filter(|b| b.note.contains("combined: "))
        .collect()
}

fn members(b: &BatchRow) -> Vec<u64> {
    let mut v: Vec<u64> = b.tasks.split(',').filter_map(|t| t.parse().ok()).collect();
    v.sort_unstable();
    v
}

fn ids(t: &[TaskId]) -> Vec<u64> {
    t.iter().map(|t| t.0).collect()
}

fn wait_landed(w: &W, tasks: &[TaskId]) {
    wait_for("the tasks to land", 240, || {
        tasks.iter().all(|t| w.landed(*t))
    });
}

fn wait_done(w: &W) {
    wait_for("every batch to finish", 120, || {
        batches(w).iter().all(|b| b.finished_at.is_some())
    });
}

fn sent(w: &W, tasks: &[TaskId]) -> Vec<Option<String>> {
    tasks.iter().map(|t| w.sent_back(*t)).collect()
}

#[test]
fn a_backed_up_queue_lands_as_one_batch_with_red_fixes_and_without_the_conflicting_task() {
    let w = world(&combine(3), &[]);
    let t = queued(&w, |w| {
        vec![
            w.task("one", &[("shared.txt", "one\n")]),
            w.task("two", &[("a/two.txt", "2")]),
            w.task("`alpha` is red on 0123456789", &[("a/fix.txt", "3")]),
            w.task("four", &[("shared.txt", "four\n")]),
        ]
    });
    wait_landed(&w, &t[..3]);
    wait_done(&w);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert_eq!(members(&c[0]), ids(&t[..3]), "{}", c[0].note);
    assert_eq!(c[0].phase, "landed");
    let left = format!("left out #{} (conflicts in shared.txt)", t[3].0);
    assert!(c[0].note.contains(&left), "{}", c[0].note);
    // It stayed queued, and then met the ordinary path.
    wait_for("the conflicting task to be answered", 120, || {
        w.sent_back(t[3]).is_some()
    });
}

#[test]
fn below_the_threshold_nothing_changes() {
    let w = world(&combine(4), &[]);
    let t = queued(&w, |w| plain(w, 3));
    wait_landed(&w, &t);
    wait_done(&w);
    assert_eq!(batches(&w).len(), 4, "{:?}", batches(&w));
    assert!(combined(&w).is_empty());
}

#[test]
fn switched_off_it_changes_nothing() {
    let off = combine(3).replace("enabled = true", "enabled = false");
    let w = world(&off, &[]);
    let t = queued(&w, |w| plain(w, 3));
    wait_landed(&w, &t);
    wait_done(&w);
    assert_eq!(batches(&w).len(), 4, "{:?}", batches(&w));
    assert!(combined(&w).is_empty());
}

#[test]
fn a_running_batch_is_not_cut_and_the_combined_one_follows_it() {
    let w = world(&combine(3), &[]);
    // `queued` holds a batch verifying while the queue backs up behind it.
    let rest = queued(&w, |w| plain(w, 3));
    wait_landed(&w, &rest);
    wait_done(&w);
    let b = batches(&w);
    assert_eq!(b.len(), 2, "{b:?}");
    assert_eq!((members(&b[0]).len(), b[0].phase.as_str()), (1, "landed"));
    assert!(
        b[0].parked.is_empty() && !b[0].note.contains("combined: "),
        "{b:?}"
    );
    assert_eq!(members(&b[1]), ids(&rest));
    assert!(b[1].note.contains("combined: "), "{}", b[1].note);
}

#[test]
fn a_red_member_is_taken_out_alone_and_the_others_land() {
    let w = world_rerun(&combine(3), &[]);
    let t = queued(&w, |w| {
        let mut t = plain(w, 2);
        t.push(w.task("bad", &[("z/red.integration", "1")]));
        t.push(w.task("good", &[("a/good.txt", "1")]));
        t
    });
    let good = [t[0], t[1], t[3]];
    wait_landed(&w, &good);
    wait_done(&w);
    assert_eq!(sent(&w, &good), vec![None, None, None]);
    let why = w.sent_back(t[2]).expect("the red member goes back");
    assert!(why.contains("red in combined batch"), "{why}");
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert_eq!(c[0].phase, "landed", "{}", c[0].note);
    assert_eq!(c[0].parked, t[2].0.to_string(), "{}", c[0].note);
}

#[test]
fn a_red_nothing_pins_dissolves_the_batch_and_the_cooldown_holds() {
    // `integration` has no `rerun` here: no run can leave a member out and ask again.
    let w = world(&combine(3), &[]);
    let t = queued(&w, |w| {
        let mut t = vec![w.task("bad", &[("z/red.integration", "1")])];
        t.extend(plain(w, 3));
        t
    });
    wait_landed(&w, &t[1..]);
    wait_for("the red task to be answered", 120, || {
        w.sent_back(t[0]).is_some()
    });
    wait_done(&w);
    assert_eq!(sent(&w, &t[1..]), vec![None, None, None]);
    let why = w.sent_back(t[0]).unwrap();
    assert!(
        !why.contains("combined batch"),
        "a normal batch sent it: {why}"
    );
    let c = combined(&w);
    assert_eq!(
        c.len(),
        1,
        "no second one in the cooldown: {:?}",
        batches(&w)
    );
    assert!(c[0].parked.is_empty(), "{}", c[0].note);
    assert!(c[0].note.contains("dissolved"), "{}", c[0].note);
    let alerts: Vec<_> =
        w.d.landing
            .attention()
            .into_iter()
            .filter(|a| format!("{a:?}").contains("dissolved"))
            .collect();
    assert_eq!(alerts.len(), 1, "one alert, not one per member: {alerts:?}");
}

#[test]
fn past_max_removals_a_red_batch_is_dissolved_even_when_a_member_could_be_named() {
    let none = combine(3).replace("enabled = true", "enabled = true\nmax_removals = 0");
    let w = world_rerun(&none, &[]);
    let t = queued(&w, |w| {
        let mut t = vec![w.task("bad", &[("z/red.integration", "1")])];
        t.extend(plain(w, 3));
        t
    });
    wait_landed(&w, &t[1..]);
    wait_for("the red task to be answered", 120, || {
        w.sent_back(t[0]).is_some()
    });
    wait_done(&w);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert!(c[0].parked.is_empty(), "{}", c[0].note);
    assert!(c[0].note.contains("max_removals"), "{}", c[0].note);
}

#[test]
fn a_held_or_untested_task_never_joins() {
    let w = world_built(&combine(2), &[]);
    let t = queued(&w, |w| {
        let t = plain(w, 4);
        mason_daemon::landing_hold::set(&w.d, t[0], "owner", "not yet").unwrap();
        mason_daemon::suites::skip(&w.d, t[1], "step:", "later", "owner", false).unwrap();
        t
    });
    wait_landed(&w, &t[2..]);
    wait_done(&w);
    let c = combined(&w);
    assert_eq!(c.len(), 1, "{:?}", batches(&w));
    assert_eq!(members(&c[0]), ids(&t[2..]), "{}", c[0].note);
    assert!(!w.landed(t[0]));
}

#[test]
fn a_frozen_task_never_joins() {
    let w = world(&combine(2), &[]);
    // The freeze is for the third task filed: the two before it are held.
    w.d.store
        .set_freeze("scratch", "test freeze", Some(2), 1)
        .unwrap();
    let t = plain(&w, 3);
    assert_eq!(t[2].0, 2, "task ids start at 0");
    wait_landed(&w, &t);
    wait_done(&w);
    // Only the fix passed the freeze, so it went alone; the rest were never in a batch with it.
    let b = batches(&w);
    assert_eq!(members(&b[0]), vec![t[2].0], "{b:?}");
    assert!(!b[0].note.contains("combined: "), "{}", b[0].note);
}

#[cfg(unix)]
#[test]
fn a_restart_resumes_the_combined_batch() {
    use std::os::unix::process::ExitStatusExt;
    let s = Scratch::new("true", develop_script());
    s.write_project("scratch", "true", "");
    // Both are in landing before it goes on, so both are eligible at once.
    let landing = "mode = \"direct\"\nwindow = \"4s\"\n[[tier]]\nname = \"batch\"\nsuites = \
                   [\"integration\"]\n[combine]\nenabled = true\nmin_tasks = 2\nmin_wait = \"0s\"\n\
                   min_batches = 1\n";
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (".mason/landing.toml", landing),
            (
                "checks.sh",
                "#!/bin/sh\necho 1..1\necho ok 1 - integration\n",
            ),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", "batch_verified")]);
    wait_for("the daemon to answer", 120, || {
        s.mason(&["status", "--json"]).status.success()
    });
    s.mason_ok(&["pause", "--mode", "landing", "--for", "1h"]);
    for t in ["one", "two"] {
        s.mason_ok(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    let in_landing = |i: u32| {
        let out = s.mason(&["task", "show", &i.to_string(), "--json"]).stdout;
        serde_json::from_slice::<Value>(&out).is_ok_and(|v| v["state"].as_str() == Some("landing"))
    };
    wait_for("both tasks to wait in landing", 270, || {
        in_landing(0) && in_landing(1)
    });
    s.mason_ok(&["resume", "--mode", "landing"]);
    wait_for("the injected crash", 270, || {
        first.child.try_wait().unwrap().is_some()
    });
    assert_eq!(first.child.wait().unwrap().signal(), Some(9));
    let second = s.masond(&[], &[]);
    wait_for("the restarted daemon", 240, || {
        s.mason(&["status", "--json"]).status.success()
    });
    wait_for("both tasks to land", 450, || {
        (0..2).all(|i| {
            let out = s.mason(&["task", "show", &i.to_string(), "--json"]).stdout;
            serde_json::from_slice::<Value>(&out)
                .is_ok_and(|v| v["state"].as_str() == Some("landed"))
        })
    });
    drop(second);
    kill_hosts(&s.data_dir);
    let store = mason_store::Store::open(s.data_dir.join("store.db")).unwrap();
    let batches = store.batches(None, 50).unwrap();
    assert_eq!(batches.len(), 1, "{batches:?}");
    let b = &batches[0];
    assert_eq!((b.phase.as_str(), members(b).len()), ("landed", 2), "{b:?}");
    assert!(b.note.contains("combined: "), "{}", b.note);
    let steps = store.batch_steps(b.id).unwrap();
    assert!(
        steps.iter().any(|x| x.outcome == "interrupted"),
        "{steps:?}"
    );
}
