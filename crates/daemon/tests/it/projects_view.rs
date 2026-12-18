// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2889: the PROJECTS view has one card per registered project, whatever the
//! subscription's project filter, with counts that leave out zeros, an `active` flag that a
//! pause clears, and a health level that a failed task turns to `error`. No timing is asserted.

use crate::support;
use mason_core::*;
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
