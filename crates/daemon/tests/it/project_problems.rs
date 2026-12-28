// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3290: the PROJECTS card lists every red problem as its own row, each with the state of
//! its fix. A red base (the CI watch's freeze, with its fix task open) and a failed release
//! build show together; the health line keeps naming the worst one. Task 3817: a red base names
//! the tasks fixing it, and the owner is alerted only when MASON is stuck on it. No timing is
//! asserted.

use crate::support;
use mason_core::*;
use mason_daemon::diagproblem;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::views::Ctx;
use mason_protocol::{ProjectsView, ViewKind};
use support::lw::*;

const CFG: &str =
    "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

fn view_of(w: &W) -> ProjectsView {
    let world = w.d.world().unwrap();
    match Ctx::new(&w.d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(p)) => p,
        other => panic!("no projects view: {other:?}"),
    }
}

#[test]
fn projects_view_lists_a_red_base_and_a_failed_release_together() {
    let w = world(CFG, &[]);
    let pid =
        *w.d.world()
            .unwrap()
            .projects
            .keys()
            .next()
            .expect("the project is registered");

    // A failed release build, and the numbers that make the card read as configured.
    for kind in [
        EventKind::ReleaseBuildCreated {
            project: pid,
            train: "app".into(),
            build: 1,
            version: "1.0.0".into(),
            tag: "v1.0.0-1".into(),
            base_sha: "abc".into(),
            trigger: "owner".into(),
            previous_build: None,
            last_public: None,
            landed: 0,
            incoming: 0,
            log_path: String::new(),
        },
        EventKind::ReleaseOutcomeRecorded {
            project: pid,
            train: "app".into(),
            build: 1,
            outcome: ReleaseOutcome::FailedBeforeUpload,
            errors: vec!["build failed".into()],
        },
    ] {
        w.d.emit(kind).unwrap();
    }
    let mut snap = ProjectSnap::default();
    snap.trains.insert("app".into(), Snap::default());
    w.d.release_accounts().put("scratch", snap);

    // A red base: the CI watch's freeze, with its fix task still open.
    let fix = w.d.world().unwrap().tasks.len() as u64 + 100;
    w.d.store
        .set_ci_freeze("scratch", "CI red", Some(fix), 1000)
        .unwrap();

    let card = view_of(&w).cards.remove(0);
    let h = card.health.expect("a health");
    assert_eq!(h.level, "error");
    let kinds: Vec<&str> = h.problems.iter().map(|p| p.kind.as_str()).collect();
    assert_eq!(kinds, ["red_base", "release_failed"], "{h:?}");
    assert_eq!(
        h.line, "The base branch is red",
        "old clients read the worst"
    );
    assert_eq!(h.problems[0].line, h.line);
    assert!(
        h.problems[1]
            .line
            .starts_with("scratch app 1.0.0 build 1 failed: build failed ("),
        "{h:?}"
    );
    assert!(h.problems[1].open.starts_with("mason://release/"), "{h:?}");
    assert!(h.problems[1].key.starts_with("release:scratch:"), "{h:?}");
    // The fix task does not exist in the world, so nobody is on either problem yet.
    assert!(h.problems.iter().all(|p| p.fix_state == "none"), "{h:?}");
    assert_ne!(h.problems[0].key, h.problems[1].key);
}

// ---- a red base: who is on it, and when the owner hears of it (task 3817) ---------------------

const NIGHTLY: &str =
    "[schedule.nightly]\nkind = \"suites\"\nsuites = [\"cargo\"]\nwhen_quiet = \"240h\"\n";

/// A world whose tasks stay queued, with `extra` in the project file.
fn still(extra: &str) -> W {
    let extra = extra.to_string();
    let w = world_with(CFG, &move |_| extra.clone(), &[]);
    mason_daemon::attention::pause(&w.d, "", "claims", "test", 3600).unwrap();
    w
}

fn red_freeze(w: &W) {
    w.d.store
        .set_ci_freeze("scratch", "CI red", None, 1000)
        .unwrap();
}

fn red_problem(w: &W) -> mason_protocol::ProjectProblem {
    diagproblem::current(&w.d, "scratch")
        .into_iter()
        .find(|p| p.kind == "red_base")
        .expect("the red base is a problem")
}

fn full_run(w: &W, at: u64, verdict: &str) {
    let id =
        w.d.store
            .add_full_test(&mason_store::FullTestRow {
                project: "scratch".into(),
                schedule: "nightly".into(),
                commit: format!("{verdict}sha{at}"),
                trigger: "nightly".into(),
                started_ms: at,
                ..Default::default()
            })
            .unwrap();
    w.d.store.finish_full_test(id, at + 1, verdict, "").unwrap();
}

/// A task as the schedule files one for a red.
fn fix_task(w: &W, title: &str) -> TaskId {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    w.d.emit(EventKind::TaskFiled {
        project: pid,
        title: title.into(),
        body: "it was red\n\nFiled by the schedule `nightly`.".into(),
        priority: Priority::Urgent,
        trust: TrustSource::Owner,
        explored: true,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    w.d.world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title == title)
        .unwrap()
        .id
}

/// A diagnosis row of a red base key, as the store keeps one.
fn row(w: &W, key: &str, status: &str, option: serde_json::Value) -> u64 {
    let mut first = option;
    first["label"] = serde_json::json!("Do it");
    first["recommended"] = serde_json::json!(true);
    let a = serde_json::json!({
        "kind": "problem", "key": key, "project": "scratch", "tasks": [],
        "summary": "1. The base is red.", "quote": "The red base branch",
        "cause": "code_defect", "evidence_lines": ["the base is red"],
        "options": [first,
            {"label": "Leave it", "recommended": false, "action": "dismiss", "reason": "known"}]
    });
    w.d.store
        .add_diagnosis(
            0,
            "problem",
            &a.to_string(),
            status,
            mason_daemon::daemon::now_ms(),
            0,
        )
        .unwrap()
}

/// The alerts about a red base or a card MASON applied.
fn alerts(w: &W) -> Vec<(String, String, String)> {
    mason_daemon::attention::alerts_now(&w.d)
        .into_iter()
        .filter(|a| a.0.starts_with("red-stuck:") || a.0.starts_with("diagnosis"))
        .collect()
}

#[test]
fn a_red_full_run_with_open_fix_tasks_reads_fixing_and_starts_no_diagnosis() {
    let w = still(&format!("diagnose = true\n{NIGHTLY}"));
    full_run(&w, 500, "green");
    full_run(&w, 1_000, "red");
    let t = fix_task(&w, "suite red");
    fix_task(&w, "job flaky on main");
    red_freeze(&w);
    let p = red_problem(&w);
    assert_eq!((p.fix_state.as_str(), p.fix_task), ("fixing", t.0), "{p:?}");
    assert_eq!(p.fix_line, format!("Fixing: #{}, filed by MASON", t.0));
    assert!(p.line.ends_with(&p.fix_line), "{p:?}");
    diagproblem::pass(&w.d);
    let refused = diagproblem::start(&w.d, &p.key, false);
    assert!(refused.is_err(), "{refused:?}");
    assert!(w.d.store.diagnoses(Some(0)).unwrap().is_empty());
    assert!(alerts(&w).is_empty(), "{:?}", alerts(&w));
}

#[test]
fn several_fix_tasks_are_named_with_how_many_landed() {
    let w = still(NIGHTLY);
    full_run(&w, 1_000, "red");
    let ids: Vec<u64> = (0..7)
        .map(|i| fix_task(&w, &format!("cause {i}")).0)
        .collect();
    for t in &ids[..3] {
        w.d.emit(EventKind::ClosedNoChange {
            task: TaskId(*t),
            reason: "fixed".into(),
        })
        .unwrap();
    }
    red_freeze(&w);
    let p = red_problem(&w);
    assert_eq!(p.fix_task, ids[3]);
    assert_eq!(
        p.fix_line,
        format!(
            "Fixing: #{}, #{} and 2 more (3 of 7 landed), filed by MASON",
            ids[3], ids[4]
        )
    );
}

#[test]
fn a_base_card_that_waits_for_the_owner_raises_one_alert() {
    let w = still("diagnose = false\n");
    red_freeze(&w);
    let key = red_problem(&w).key;
    row(
        &w,
        &key,
        "pending",
        serde_json::json!({"action": "land_now"}),
    );
    // Not looked at yet: it may still be applied.
    assert!(alerts(&w).is_empty(), "{:?}", alerts(&w));
    diagproblem::pass(&w.d);
    let a = alerts(&w);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(a[0].0, format!("red-stuck:{key}"));
    assert_eq!(a[0].1, "needs_you");
    assert!(
        a[0].2.starts_with("scratch: ") && a[0].2.contains("Answer it on the project card"),
        "{a:?}"
    );
    assert_eq!(alerts(&w), a, "one alert, however often it is looked at");
}

#[test]
fn a_spent_daily_limit_with_nobody_on_the_red_base_raises_one_alert() {
    let w = still("diagnose = true\n");
    std::fs::write(
        w.d.cfg.config_dir.join("daemon.toml"),
        "[diagnose]\nproblems_per_day = 1\n",
    )
    .unwrap();
    row(
        &w,
        "base:scratch:earlier",
        "dismissed",
        serde_json::json!({"action": "land_now"}),
    );
    assert!(alerts(&w).is_empty(), "no red base, no alert");
    red_freeze(&w);
    let p = red_problem(&w);
    assert_eq!(p.fix_state, "none", "{p:?}");
    let a = alerts(&w);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(a[0].0, format!("red-stuck:{}", p.key));
    assert!(
        a[0].2.contains("1 diagnoses of the last day are used up"),
        "{a:?}"
    );
}

#[test]
fn an_automatic_fix_raises_no_alert_that_asks_the_owner() {
    let w = still("diagnose = false\n");
    red_freeze(&w);
    let key = red_problem(&w).key;
    let id = row(
        &w,
        &key,
        "pending",
        serde_json::json!({"action": "fix", "route_hint": "deep", "route_why": "small",
            "parts": [{"title": "Fix the base", "plan": "change x.rs so the build passes",
                       "files": ["x.rs"], "tests": ["a_test"]}]}),
    );
    diagproblem::pass(&w.d);
    let a = alerts(&w);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(a[0].0, format!("diagnosis-applied:{id}"));
    assert_eq!(a[0].1, "environment", "it asks for nothing");
    assert!(
        a[0].2
            .starts_with("Applied by itself: scratch: the red base, Do it"),
        "{a:?}"
    );
    let p = red_problem(&w);
    assert!(p.line.contains("filed by MASON"), "{p:?}");
}

#[test]
fn the_alert_goes_when_the_base_is_green() {
    let w = still("diagnose = false\n");
    red_freeze(&w);
    let key = red_problem(&w).key;
    row(
        &w,
        &key,
        "pending",
        serde_json::json!({"action": "land_now"}),
    );
    diagproblem::pass(&w.d);
    assert_eq!(alerts(&w).len(), 1);
    w.d.store.clear_ci_freeze("scratch").unwrap();
    assert!(alerts(&w).is_empty(), "{:?}", alerts(&w));
}
