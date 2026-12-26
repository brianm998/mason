// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2889: the PROJECTS view has one card per registered project, whatever the
//! subscription's project filter, with counts that leave out zeros, an `active` flag that a
//! pause clears, and a health level that a failed task turns to `error`. No timing is asserted.

use crate::support;
use mason_core::*;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::views::Ctx;
use mason_protocol::{ProjectsView, ViewKind};
use support::lw::*;
use support::*;

const CFG: &str = "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

fn view_for(w: &W, project: &str, filter: &[&str]) -> ProjectsView {
    let world = w.d.world().unwrap();
    let mut ctx = Ctx::new(&w.d, &world);
    ctx.projects = filter.iter().map(|s| s.to_string()).collect();
    match ctx
        .view(ViewKind::Projects, project, 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(p)) => p,
        other => panic!("no projects view: {other:?}"),
    }
}

#[test]
fn every_project_gets_a_card_whatever_the_filter() {
    let w = world(CFG, &[]);
    let v = view_for(&w, "ghost", &["ghost"]);
    let names: Vec<&str> = v.cards.iter().map(|c| c.project.as_str()).collect();
    assert_eq!(names, ["scratch"]);
    assert_eq!(view_for(&w, "", &[]).cards.len(), 1);
}

#[test]
fn counts_leave_out_zeros_and_a_quiet_project_is_ok_and_idle() {
    let w = world(CFG, &[]);
    let c = view_for(&w, "", &[]).cards.remove(0);
    assert!(c.counts.is_empty(), "{:?}", c.counts);
    // Nothing is in flight, so the project is idle.
    assert!(!c.active);
    assert_eq!(c.health.unwrap().level, "ok");
    let t = w.task("t0", &[("x/0.txt", "1")]);
    let _ = t;
    let c = view_for(&w, "", &[]).cards.remove(0);
    assert!(!c.counts.is_empty());
    assert!(c.counts.iter().all(|s| s.count > 0));
    assert_eq!(
        c.counts.iter().map(|s| s.count).sum::<u32>(),
        1,
        "{:?}",
        c.counts
    );
}

#[test]
fn a_paused_project_is_not_active() {
    let w = world(CFG, &[]);
    w.task("t0", &[("x/0.txt", "1")]);
    let now = mason_daemon::daemon::now_ms();
    w.d.store
        .add_pause("scratch", "landing", "owner", now, now + 3_600_000)
        .unwrap();
    let c = view_for(&w, "", &[]).cards.remove(0);
    assert!(c.paused && !c.active);
    assert!(c.pause_modes.iter().any(|m| m == "landing"), "{:?}", c.pause_modes);
}

#[test]
fn a_failed_task_makes_the_project_an_error() {
    let w = world(CFG, &[]);
    let t = w.task("t0", &[("x/0.txt", "1")]);
    w.d.emit(EventKind::StepFailed {
        task: t,
        reason: "boom".into(),
        class: None,
        cause: None,
    })
    .unwrap();
    wait_for("failed", 60, || {
        view_for(&w, "", &[]).cards[0].health.as_ref().unwrap().level == "error"
    });
    let c = view_for(&w, "", &[]).cards.remove(0);
    let h = c.health.unwrap();
    assert_eq!(h.open, "mason://section/failed");
    assert!(h.line.contains("failed"), "{}", h.line);
    assert!(c.counts.iter().any(|s| s.state == "failed" && s.count == 1));
}

#[test]
fn an_unchanged_view_is_the_same_view() {
    // The connection resends a view only when its encoding changed, so building it twice
    // from the same state must give equal views.
    let w = world(CFG, &[]);
    w.task("t0", &[("x/0.txt", "1")]);
    assert_eq!(view_for(&w, "", &[]), view_for(&w, "", &[]));
}

/// Decision 3656: a failed release stands on an idle card, also while the next build runs,
/// until a later build is ready or the owner discards it. Unconfirmed is a warning.
#[test]
fn a_release_failure_stands_on_an_idle_card_until_ready_or_discarded() {
    let w = world(CFG, &[]);
    let pid = *w.d.world().unwrap().projects.keys().next().unwrap();
    let mut snap = ProjectSnap::default();
    snap.trains.insert("app".into(), Snap::default());
    w.d.release_accounts().put("scratch", snap);
    let create = |build: u64| {
        w.d.emit(EventKind::ReleaseBuildCreated {
            project: pid,
            train: "app".into(),
            build,
            version: "1.0.0".into(),
            tag: format!("v1.0.0-{build}"),
            base_sha: "abc".into(),
            trigger: "owner".into(),
            previous_build: None,
            last_public: None,
            landed: 0,
            incoming: 0,
            log_path: String::new(),
        })
        .unwrap();
    };
    let end = |build: u64, outcome: ReleaseOutcome| {
        w.d.emit(EventKind::ReleaseOutcomeRecorded {
            project: pid,
            train: "app".into(),
            build,
            outcome,
            errors: vec!["signing broke".into()],
        })
        .unwrap();
    };
    let card = || view_for(&w, "", &[]).cards.remove(0);

    create(1);
    end(1, ReleaseOutcome::FailedBeforeUpload);
    let c = card();
    assert!(!c.active);
    let h = c.health.unwrap();
    assert_eq!(h.level, "error");
    assert!(
        h.line.starts_with("scratch app 1.0.0 build 1 failed: signing broke ("),
        "{}",
        h.line
    );
    assert!(h.open.starts_with("mason://release/"), "{}", h.open);
    assert_eq!(h.problems[0].fix_state, "none");

    // The next build runs: the failure and the progress both show.
    create(2);
    let c = card();
    let r = c.release.unwrap();
    assert!(r.in_progress && r.failed);
    let h = c.health.unwrap();
    assert_eq!(h.level, "error");
    assert!(h.line.contains("build 1 failed"), "{}", h.line);
    assert_eq!(h.problems[0].fix_state, "fixing");
    assert_eq!(h.problems[0].fix_line, "Build 2 is running");

    end(2, ReleaseOutcome::Ready);
    assert_eq!(card().health.unwrap().level, "ok");

    create(3);
    end(3, ReleaseOutcome::Unconfirmed);
    let h = card().health.unwrap();
    assert_eq!(h.level, "warn");
    assert!(h.line.contains("build 3 unconfirmed"), "{}", h.line);
    assert!(h.problems.is_empty());

    w.d.emit(EventKind::ReleaseVisibilityChanged {
        project: pid,
        train: "app".into(),
        build: 3,
        visibility: ReleaseVisibility::Discarded,
        observed: "discarded".into(),
    })
    .unwrap();
    let c = card();
    assert!(!c.active);
    assert_eq!(c.health.unwrap().level, "ok");
}
