// SPDX-License-Identifier: GPL-3.0-or-later

//! #3744: a red full test holds nothing. It is shown with its open fix tasks; a red post-land
//! run still holds admission and MASON still updates itself only to a green commit. Admission is
//! asked about a world whose states are set by hand (the tasks are filed `proposed`, so the
//! daemon's own loop cannot move them), rows carry fixed times and no timing is asserted.

use crate::landing::post_api;
use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::{ci_schedule, landing, update, Daemon};
use mason_engine::World;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const SELF: &str = "[self]\nholds = \"owner\"\nreview = \"owner\"\n";

fn started(extra: &str) -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", &format!("{SELF}{extra}"));
    let d = s.start_with(|c| c.reload_interval = Duration::from_secs(3600));
    let pid = *d.projects().keys().next().unwrap();
    (s, d, pid)
}

fn record(d: &Daemon, at: u64, verdict: &str) {
    let id = d
        .store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: format!("{verdict}sha{at}"),
            trigger: "nightly".into(),
            started_ms: at,
            ..Default::default()
        })
        .unwrap();
    d.store.finish_full_test(id, at + 1, verdict, "").unwrap();
}

fn file(d: &Arc<Daemon>, pid: ProjectId, title: &str, body: &str, priority: Priority) -> Task {
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: title.into(),
        body: body.into(),
        priority,
        trust: TrustSource::Owner,
        explored: false,
        proposed: true,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    d.world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title == title)
        .cloned()
        .unwrap()
}

/// The daemon's world with these tasks queued for a session.
fn queued(d: &Daemon, tasks: &[&Task]) -> World {
    let mut w = (*d.world().unwrap()).clone();
    for t in tasks {
        let x = w.tasks.get_mut(&t.id).unwrap();
        x.state = State::Queued;
        x.paused = false;
        x.started_at = None;
        x.activity = Activity::Waiting(WaitReason::Slot);
    }
    w
}

/// A normal task is the next admission and its wait text says nothing of a full test.
fn assert_admitted(d: &Arc<Daemon>, pid: ProjectId) {
    let t = file(d, pid, "normal", "", Priority::Normal);
    let w = queued(d, &[&t]);
    assert_eq!(d.next_admission(&w), Some(t.id));
    let why = d.queued_wait_text(&w, &w.tasks[&t.id]).unwrap_or_default();
    assert!(!why.contains("full test"), "{why}");
}

#[test]
fn a_red_full_test_does_not_hold_a_normal_task() {
    let (_s, d, pid) = started("");
    record(&d, 1_000, "red");
    assert_admitted(&d, pid);
}

#[test]
fn two_cut_off_full_tests_do_not_hold_a_normal_task() {
    let (_s, d, pid) = started("");
    record(&d, 1_000, "cut off");
    record(&d, 2_000, "cut off");
    assert_admitted(&d, pid);
}

#[test]
fn a_landing_task_is_never_shown_as_held_by_the_nightly() {
    let toml =
        "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
    let w = world_with(toml, &|_| SELF.to_string(), &[]);
    record(&w.d, 1_000, "red");
    let t = w.task("queued", &[("x/q.txt", "1")]);
    let wait = || {
        let world = w.d.world().ok()?;
        let x = world.waits.get(&t)?;
        (x.class.as_deref() == Some("landing")).then(|| x.on.clone())
    };
    wait_for("the landing wait to be recorded", 60, || wait().is_some());
    assert_eq!(wait().as_deref(), Some("waiting for the batch window"));
}

#[test]
fn a_red_post_land_run_still_holds_admission() {
    let (_s, d, pid) = started("");
    record(&d, 1_000, "red");
    // What a red post-land run leaves behind, put back as at startup.
    d.store
        .put_postland_hold("scratch", "post-land red", None)
        .unwrap();
    landing::resume_post_land(&d);
    let normal = file(&d, pid, "normal", "", Priority::Normal);
    let urgent = file(&d, pid, "urgent", "", Priority::Urgent);
    let mut w = queued(&d, &[&normal, &urgent]);
    assert_eq!(d.next_admission(&w), Some(urgent.id));
    w.tasks.get_mut(&urgent.id).unwrap().state = State::Landed;
    assert_eq!(d.next_admission(&w), None);
    assert!(d.post_land_admission_hold(&w.tasks[&normal.id]).is_some());
}

#[test]
fn an_update_still_needs_a_green_commit() {
    let (s, d, _pid) = started("");
    s.push_files(&[("a.txt", "1\n")], "older");
    let older = sh(&s.origin, &["rev-parse", "main"]).trim().to_string();
    s.push_files(&[("a.txt", "2\n")], "newer");
    record(&d, 1_000, "red");
    let none = update::resolve_green(&d, &s.origin, "main", false);
    assert!(none.is_err(), "{none:?}");
    d.store
        .put_suite_green("scratch", "cargo-workspace", &older, 1, 1)
        .unwrap();
    let (commit, passed) = update::resolve_green(&d, &s.origin, "main", false).unwrap();
    assert_eq!(commit, older, "{passed:?}");
    assert!(
        passed.iter().any(|p| p.contains("is newer but")),
        "{passed:?}"
    );
}

#[test]
fn the_old_lift_route_says_there_is_no_hold() {
    let (_s, d, _pid) = started("");
    let (code, body) = post_api(&d, "/projects/scratch/nightly-lift".into());
    assert_eq!(code, 410, "{body}");
    assert!(body.to_string().contains("no nightly hold"), "{body}");
}

#[test]
fn a_red_full_test_is_shown_with_its_open_fix_tasks() {
    let (_s, d, pid) = started(
        "[schedule.nightly]\nkind = \"suites\"\nsuites = [\"cargo\"]\nwhen_quiet = \"240h\"\n",
    );
    record(&d, 1_000, "red");
    let fix = file(
        &d,
        pid,
        "suite red",
        "it was red\n\nFiled by the schedule `nightly`.",
        Priority::Urgent,
    );
    file(&d, pid, "unrelated", "", Priority::Normal);
    let views = ci_schedule::full_views(&d);
    assert_eq!(views[0]["open_fixes"], json!([fix.id.0]), "{views:?}");
    let line = views[0]["line"].as_str().unwrap();
    assert!(
        line.contains(&format!("open fix tasks: #{}", fix.id.0)),
        "{line}"
    );
}
