// SPDX-License-Identifier: GPL-3.0-or-later

//! s253: a test that flaked in three different tasks within a week, and that its suite has been
//! seen to pass, is quarantined for 14 days by `mason` and gets one task; a name never seen
//! passing is not, one task flaking three times is not, and a quarantine that is in force is not
//! made twice.

use crate::support;
use mason_core::*;
use mason_daemon::autoquarantine::{cause_in, consider, consider_at, raise_lying, OWNER};
use mason_daemon::daemon::now_ms;
use serde_json::{json, Value};
use support::*;

const DAY: u64 = 86_400_000;

fn flake(
    d: &std::sync::Arc<mason_daemon::Daemon>,
    suite: &str,
    test: &str,
    task: u64,
    days_ago: u64,
) {
    d.store
        .record_flaky(suite, test, task, now_ms() - days_ago * DAY, false)
        .unwrap();
}

fn titled(d: &std::sync::Arc<mason_daemon::Daemon>, title: &str) -> Vec<TaskId> {
    d.world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title == title)
        .map(|t| t.id)
        .collect()
}

#[test]
fn a_test_that_flaked_in_three_tasks_is_quarantined_for_fourteen_days_with_one_task() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    // Seen passing, and flaked in three different tasks.
    d.store
        .note_passing("unit", &["flaky_one".into()], now_ms())
        .unwrap();
    for (task, ago) in [(1, 1), (2, 2), (3, 5)] {
        flake(&d, "unit", "flaky_one", task, ago);
    }
    consider(&d, pid, "unit", &["flaky_one".into()]);
    let q = d.store.quarantined(now_ms()).unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    let (suite, test, owner, expires, reason) = q[0].clone();
    assert_eq!(
        (suite.as_str(), test.as_str(), owner.as_str()),
        ("unit", "flaky_one", OWNER)
    );
    assert!(
        reason.starts_with("auto: flaky in 3 tasks since "),
        "{reason}"
    );
    // The ledger row says what made it, and which tasks.
    let row = d
        .store
        .ledger()
        .unwrap()
        .into_iter()
        .find(|r| r.test == "flaky_one")
        .unwrap();
    assert_eq!(row.source, "flaky");
    assert!(
        row.note.contains("#1") && row.note.contains("#3"),
        "{}",
        row.note
    );
    // 14 days: in force now and in 13 days, gone after 15.
    assert!(
        expires > now_ms() + 13 * DAY && expires <= now_ms() + 14 * DAY + 60_000,
        "{expires}"
    );
    assert!(d.store.quarantined(now_ms() + 15 * DAY).unwrap().is_empty());
    // One task, normal priority, that the reason names.
    let tasks = titled(&d, "flaky: unit flaky_one");
    assert_eq!(tasks.len(), 1);
    assert_eq!(task_of(&d, tasks[0]).priority, Priority::Normal);
    assert!(
        reason.ends_with(&format!("; task #{}", tasks[0].0)),
        "{reason}"
    );
    // Asked again while it is in force: nothing more.
    consider(&d, pid, "unit", &["flaky_one".into()]);
    assert_eq!(d.store.quarantined(now_ms()).unwrap().len(), 1);
    assert_eq!(titled(&d, "flaky: unit flaky_one").len(), 1);
}

#[test]
fn the_threshold_the_window_and_the_seen_passing_guard_hold() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    for t in ["two_tasks", "one_task_often", "too_old"] {
        d.store
            .note_passing("unit", &[t.to_string()], now_ms())
            .unwrap();
    }
    // Only two tasks.
    flake(&d, "unit", "two_tasks", 1, 1);
    flake(&d, "unit", "two_tasks", 2, 1);
    // One task flaking three times.
    for _ in 0..3 {
        flake(&d, "unit", "one_task_often", 4, 1);
    }
    // Three tasks, one of them eight days ago.
    flake(&d, "unit", "too_old", 1, 8);
    flake(&d, "unit", "too_old", 2, 1);
    flake(&d, "unit", "too_old", 3, 1);
    let all: Vec<String> = ["two_tasks", "one_task_often", "too_old"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    consider(&d, pid, "unit", &all);
    let q: Vec<String> = d
        .store
        .quarantined(now_ms())
        .unwrap()
        .into_iter()
        .map(|q| q.1)
        .collect();
    assert!(!q.contains(&"two_tasks".to_string()), "{q:?}");
    assert!(!q.contains(&"one_task_often".to_string()), "{q:?}");
    assert!(!q.contains(&"too_old".to_string()), "{q:?}");
    // Three tasks, but never seen passing: a log line a parser took for a test name.
    for task in [1, 2, 3] {
        flake(&d, "unit", "a log line", task, 1);
    }
    consider(&d, pid, "unit", &["a log line".into()]);
    let q = d.store.quarantined(now_ms()).unwrap();
    assert!(q.iter().all(|q| q.1 != "a log line"), "{q:?}");
    assert!(titled(&d, "flaky: unit a log line").is_empty());
    // A name the base listed and did not fail counts as seen passing.
    d.store
        .put_baseline(
            "b1",
            "unit",
            &[],
            &["from_the_base".to_string()],
            1,
            now_ms(),
        )
        .unwrap();
    for task in [1, 2, 3] {
        flake(&d, "unit", "from_the_base", task, 1);
    }
    consider(&d, pid, "unit", &["from_the_base".into()]);
    assert!(d
        .store
        .quarantined(now_ms())
        .unwrap()
        .iter()
        .any(|q| q.1 == "from_the_base"));
}

fn set_priority(d: &std::sync::Arc<mason_daemon::Daemon>, task: TaskId, priority: &str) {
    let owner = d.cfg.owner_names[0].clone();
    let d = d.clone();
    let body = json!({ "priority": priority }).to_string();
    let path = format!("/tasks/{}/priority", task.0);
    let status = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", owner)
                .body(axum::body::Body::from(body))
                .unwrap();
            mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap()
                .status()
                .as_u16()
        });
    assert_eq!(status, 200);
}

#[test]
fn a_fix_that_did_not_hold_is_filed_high_and_a_waiting_one_is_raised_once() {
    const HOUR: u64 = 3_600_000;
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let now = now_ms();
    let all: Vec<String> = ["first", "again", "lowered"].map(String::from).to_vec();
    for t in &all {
        d.store
            .note_passing("unit", std::slice::from_ref(t), now)
            .unwrap();
        for task in [1, 2, 3] {
            flake(&d, "unit", t, task, 1);
        }
    }
    let landed = vec![(900, now - 3 * DAY)];
    consider_at(&d, pid, "unit", &all, now, &[vec![], landed, vec![]]);
    let task = |name: &str| titled(&d, &format!("flaky: unit {name}"))[0];
    let priority = |name: &str| task_of(&d, task(name)).priority;
    assert_eq!(priority("first"), Priority::Normal);
    assert_eq!(
        priority("again"),
        Priority::High,
        "an earlier fix did not hold"
    );
    set_priority(&d, task("lowered"), "low");

    // One with no task, and a person's: the first gets one at high, the other is left alone.
    for (test, owner) in [("orphan", OWNER), ("persons", "brian")] {
        d.store
            .record_flaky_in("unit", test, 1, Some("scratch"), now, false)
            .unwrap();
        d.store
            .put_flaky_quarantine("unit", test, owner, now + 10 * DAY, "why", "", now)
            .unwrap();
    }

    raise_lying(&d, now + 47 * HOUR);
    assert_eq!(priority("first"), Priority::Normal);
    assert_eq!(priority("orphan"), Priority::High);
    assert!(titled(&d, "flaky: unit persons").is_empty());
    let orphan = task("orphan");
    let q = d.store.quarantined(now).unwrap();
    let why = &q.iter().find(|q| q.1 == "orphan").unwrap().4;
    assert_eq!(why, &format!("why; task #{}", orphan.0));

    raise_lying(&d, now + 49 * HOUR);
    assert_eq!(priority("first"), Priority::High);
    assert_eq!(priority("lowered"), Priority::Low, "a person set it");
    // Once: a person who puts it back is not overruled.
    set_priority(&d, task("first"), "normal");
    raise_lying(&d, now + 100 * HOUR);
    assert_eq!(priority("first"), Priority::Normal);
    assert_eq!(titled(&d, "flaky: unit orphan").len(), 1);
}

/// The cause kept with the quarantine once the fix task's submission, whose commit message is
/// `message`, was accepted.
fn cause_after_fix(message: &str) -> String {
    let commit = format!(
        "echo fixed > fixed.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{message}'"
    );
    let develop: Value = json!([
        {"sh": commit},
        {"call": {"tool": "submit_change", "args": {"summary": "fixed", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop]}}),
    );
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    d.store
        .note_passing("unit", &["t".into()], now_ms())
        .unwrap();
    for task in [1, 2, 3] {
        flake(&d, "unit", "t", task, 1);
    }
    consider(&d, pid, "unit", &["t".into()]);
    let fix = titled(&d, "flaky: unit t")[0];
    assert!(task_of(&d, fix)
        .body
        .contains("Flake-Cause: race|test|outside"));
    let cause = || d.store.quarantine_cause("unit", "t").unwrap().unwrap();
    wait_for("the submission to be accepted", 240, || !cause().is_empty());
    cause()
}

#[test]
fn the_cause_is_read_from_the_fix_and_is_unknown_without_one() {
    assert_eq!(cause_after_fix("fix the wait\n\nFlake-Cause: test"), "test");
    assert_eq!(cause_after_fix("fix the wait"), "unknown");
    assert_eq!(cause_in("x\n\nFlake-Cause: outside\n"), "outside");
    assert_eq!(cause_in("x\n\nFlake-Cause: luck\n"), "unknown");
}

/// `integration` is red the first time it sees a commit in a checkout and green the next, so
/// every landing run of it that is new is a flake that passes its immediate rerun.
fn flaking_checks() -> String {
    support::lw::CHECKS.replacen(
        "echo \"1..1\"\n",
        "echo \"1..1\"\nif [ \"$n\" = integration ]; then \
         seen=\"$(git rev-parse --git-common-dir)/flaked\"; mkdir -p \"$seen\"; \
         k=\"$(git rev-parse HEAD)-${PWD##*/}\"; \
         if [ ! -e \"$seen/$k\" ]; then touch \"$seen/$k\"; echo \"not ok 1 - $n\"; exit 1; fi; fi\n",
        1,
    )
}

/// Take task id 0, which is also what a run of no task records, so no batch task has it.
fn unused_first_id(w: &support::lw::W) {
    file_task_as(&w.d, "unused", "x", true, TrustSource::Owner, false);
}

const TIERS: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 1\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// The task ids of the flake rows of `integration`, as the automatic quarantine reads them.
fn counted(d: &std::sync::Arc<mason_daemon::Daemon>) -> Vec<u64> {
    d.store
        .flaky_tasks_since(now_ms() - DAY)
        .unwrap()
        .into_iter()
        .filter(|r| r.0 == "integration" && r.1 == "integration")
        .map(|r| r.2)
        .collect()
}

#[test]
fn a_flake_in_three_landing_batches_counts_three_times() {
    let w = support::lw::world(TIERS, &[("checks.sh", &flaking_checks())]);
    // Seen passing, as a landing run that was not red first would have recorded it.
    w.d.store
        .note_passing("integration", &["integration".into()], now_ms())
        .unwrap();
    unused_first_id(&w);
    let mut tasks = vec![];
    for n in ["one", "two", "three"] {
        let t = w.task(n, &[(&format!("x/{n}.txt"), "1")]);
        wait_for("it to land", 300, || w.landed(t));
        tasks.push(t.0);
    }
    let mut seen = counted(&w.d);
    seen.dedup();
    assert_eq!(seen, tasks, "one sighting under each batch's own task");
    // The third sighting quarantines the test and files its one task.
    wait_for("the quarantine", 60, || {
        w.d.store
            .quarantined(now_ms())
            .unwrap()
            .iter()
            .any(|q| q.1 == "integration")
    });
    wait_for("the task", 60, || {
        titled(&w.d, "flaky: integration integration").len() == 1
    });
}

#[test]
fn one_batch_that_sees_a_flake_twice_counts_once() {
    // Verified before it lands and run again by the post-land tier: two runs of one batch.
    let tiers = format!("{TIERS}[[tier]]\nname = \"post-land\"\nsuites = [\"integration\"]\n");
    let w = support::lw::world(&tiers, &[("checks.sh", &flaking_checks())]);
    unused_first_id(&w);
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the post-land run to be over", 300, || {
        !w.d.store
            .postland_runs(Some("scratch"), 0, u64::MAX)
            .unwrap()
            .is_empty()
    });
    let seen = counted(&w.d);
    assert!(seen.len() >= 2, "both runs saw it: {seen:?}");
    assert!(seen.iter().all(|s| *s == t.0), "{seen:?}");
    assert!(w.d.store.quarantined(now_ms()).unwrap().is_empty());
    assert!(titled(&w.d, "flaky: integration integration").is_empty());
}

#[test]
fn a_batch_keeps_the_task_its_flakes_were_first_recorded_under() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let batch = d.store.add_batch("scratch", "4,5", now_ms()).unwrap();
    let pick = |first| mason_daemon::autoquarantine::batch_flake_task(&d.store, batch, first);
    assert_eq!(pick(Some(TaskId(5))), Some(TaskId(5)));
    // Whatever is asked later: the first member parked, a restart, the post-land run.
    assert_eq!(pick(Some(TaskId(4))), Some(TaskId(5)));
    assert_eq!(pick(None), Some(TaskId(5)));
    // Never settled: the first task the batch was formed with.
    let other = d.store.add_batch("scratch", "7,8", now_ms()).unwrap();
    let of = |b| mason_daemon::autoquarantine::batch_flake_task(&d.store, b, None);
    assert_eq!(of(other), Some(TaskId(7)));
    // A revert's row holds no task.
    let none = d.store.add_batch("scratch", "", now_ms()).unwrap();
    assert_eq!(of(none), None);
}
