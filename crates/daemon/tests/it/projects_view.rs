// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2889: the PROJECTS view has one card per registered project, whatever the
//! subscription's project filter, with counts that leave out zeros, an `active` flag that a
//! pause clears, and a health level that a failed task turns to `error`. No timing is asserted.

use crate::project_ci_card::{cr, read, with_ci, Host};
use crate::support;
use crate::support::release_fake::{FakeRelease, Scenario};
use mason_adapter_api::release_provider::{ReleaseProvider, ReleaseRef};
use mason_core::*;
use mason_daemon::releases::accounting::{ProjectSnap, Snap};
use mason_daemon::releases::alerts;
use mason_daemon::releases::lost::{Followed, Probe};
use mason_daemon::releases::view::{add_warnings, releases_view};
use mason_daemon::views::Ctx;
use mason_protocol::{ProjectsView, ViewKind};
use support::lw::*;
use support::*;

const CFG: &str =
    "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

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
fn a_project_card_lists_flaky_and_confirming_tests_and_stays_green() {
    let w = with_ci();
    let green = vec![cr("CI", "completed", Some("success"), "1", 1)];
    assert_eq!(read(&w, &Host::default(), green, false).state, "green");
    let now = mason_daemon::daemon::now_ms();
    let quarantine = |test: &str, reason: &str| {
        w.d.store
            .put_flaky_quarantine("alpha", test, "mason", now + 3_600_000, reason, "", now)
            .unwrap();
    };
    quarantine("shaky", "auto: flaky in 3 tasks since 2026-12-01");
    quarantine(
        "fixed",
        "auto: flaky in 3 tasks since 2026-12-01; task #4 [probation 2/20]",
    );
    let c = view_for(&w, "", &[]).cards.remove(0);
    let flaky = c.develop_flaky.expect("the flaky tests");
    assert_eq!(flaky.line, "1 flaky test on main has no fix task");
    assert_eq!(flaky.tests.len(), 1);
    assert_eq!(flaky.tests[0].test, "shaky");
    assert_eq!(
        c.develop_confirming,
        "1 fixed test being confirmed on main (#4 2/20)"
    );
    assert_eq!(c.ci.unwrap().state, "green");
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
    assert!(
        c.pause_modes.iter().any(|m| m == "landing"),
        "{:?}",
        c.pause_modes
    );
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
        view_for(&w, "", &[]).cards[0]
            .health
            .as_ref()
            .unwrap()
            .level
            == "error"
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
        h.line
            .starts_with("scratch app 1.0.0 build 1 failed: signing broke ("),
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

/// A provider whose one run failed, for a build nothing can follow (task 3759).
struct Unfollowed(std::sync::Arc<FakeRelease>);

impl Probe for Unfollowed {
    fn provider(&self, _r: &BuildRecord) -> Option<std::sync::Arc<dyn ReleaseProvider>> {
        Some(self.0.clone())
    }
    fn follow(&self, _r: &BuildRecord) -> Followed {
        Followed::Cannot("no such train".into())
    }
}

/// Task 3759: a lost build is one warning in the banner, on the project card and on the
/// Releases card, and a recorded outcome hands all three back to the failure rules.
#[test]
fn a_lost_release_build_warns_in_all_three_places_until_it_has_an_outcome() {
    let w = world(CFG, &[]);
    let pid = *w.d.world().unwrap().projects.keys().next().unwrap();
    let mut snap = ProjectSnap::default();
    snap.trains.insert("app".into(), Snap::default());
    w.d.release_accounts().put("scratch", snap.clone());
    let fake = std::sync::Arc::new(FakeRelease::new());
    let run = fake
        .start(&ReleaseRef {
            version: "1.0.0".into(),
            build: 1,
            sha: "abc".into(),
            tag: "v1.0.0-1".into(),
        })
        .unwrap();
    fake.script(Scenario::FailedBeforeUpload);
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
        EventKind::ReleaseStepStarted {
            project: pid,
            train: "app".into(),
            build: 1,
            step: "build".into(),
        },
        EventKind::ReleaseProviderRunAttached {
            project: pid,
            train: "app".into(),
            build: 1,
            step: "build".into(),
            provider: "fake".into(),
            run_id: run.0,
            url: String::new(),
        },
    ] {
        w.d.emit(kind).unwrap();
    }
    let probe = Unfollowed(fake);
    let watch = &w.d.release_cmds.lost;
    let banner = || {
        let world = w.d.world().unwrap();
        alerts::sync_lost(&world, w.d.landing(), watch);
        let all = w.d.landing().attention().into_iter();
        all.filter(|a| a.0.contains("release-lost:"))
            .map(|a| a.2)
            .collect::<Vec<_>>()
    };
    let releases = || {
        let world = w.d.world().unwrap();
        let mut v = releases_view(&world, "scratch", Some(snap.clone()));
        add_warnings(&mut v, &world, &watch.warnings(&world));
        v.trains.remove(0)
    };
    let now = mason_daemon::daemon::now_ms();
    for later in [0, 600_000] {
        watch.pass(&w.d.world().unwrap(), now + later, &probe);
    }

    let lost = "scratch app 1.0.0 build 1: MASON lost track of this build; fake says it failed";
    let alert = banner();
    assert_eq!(alert.len(), 1, "{alert:?}");
    assert!(alert[0].starts_with(lost), "{}", alert[0]);
    assert!(alert[0].contains("mason release watch"), "{}", alert[0]);

    let c = view_for(&w, "", &[]).cards.remove(0);
    let r = c.release.unwrap();
    assert!(!r.in_progress && !r.failed);
    assert_eq!(r.latest, lost);
    let h = c.health.unwrap();
    assert_eq!((h.level.as_str(), h.line.as_str()), ("warn", lost));
    assert!(h.problems.is_empty());

    let t = releases();
    assert_eq!(t.phase, "idle");
    let f = t.failure.unwrap();
    assert_eq!((f.outcome.as_str(), f.line.as_str()), ("unconfirmed", lost));

    w.d.emit(EventKind::ReleaseOutcomeRecorded {
        project: pid,
        train: "app".into(),
        build: 1,
        outcome: ReleaseOutcome::FailedBeforeUpload,
        errors: vec!["signing broke".into()],
    })
    .unwrap();
    assert_eq!(banner(), Vec::<String>::new());
    let h = view_for(&w, "", &[]).cards.remove(0).health.unwrap();
    assert_eq!(h.level, "error");
    assert!(
        h.line.contains("build 1 failed: signing broke"),
        "{}",
        h.line
    );
    assert_eq!(releases().failure.unwrap().outcome, "failed-before-upload");
}
