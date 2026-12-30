// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4292 (decision 4200): what the owner asks of one release night. The rig of
//! `release_night`: the fake provider and a clock the test moves; nothing sleeps.

use crate::release_auto::{rig_with, DAY, HOUR, MIN, SCHEDULES};
use crate::release_commands::call;
use crate::release_night::{restart, rig, second_project, ticket, window, NIGHT};
use crate::support::release_fake::Scenario;
use crate::support::*;
use mason_core::*;
use mason_daemon::config::{DaemonConfig, ReleaseWindowMode as Mode};
use mason_daemon::release_night::record;
use mason_daemon::release_night::requests::{set, Ask};
use serde_json::{json, Value};

fn names(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| s.to_string()).collect()
}

fn on(c: &mut DaemonConfig) {
    c.release_window.mode = Mode::On;
}

#[test]
fn first_goes_ahead_of_a_higher_score() {
    let mut t = rig(Mode::On);
    second_project(&t);
    restart(&mut t, &on);
    // Three tickets against the other project's one: by score it would go second.
    ticket(&t, 2);
    ticket(&t, 3);
    t.fake.script(Scenario::Running);
    let asked = t.opens() - HOUR;
    let ask = |what, who: &[&str]| set(&t.w.d, what, &names(who), asked, 0).expect("accepted");
    // A later `first` goes ahead of an earlier one; several keep the order given.
    ask(Ask::First, &["scratch"]);
    let said = ask(Ask::First, &["other"]);
    assert_eq!(said["first"], json!(["other", "scratch"]), "{said}");
    let said = ask(Ask::First, &["scratch", "other"]);
    assert_eq!(said["first"], json!(["scratch", "other"]), "{said}");
    let said = ask(Ask::Clear, &["scratch"]);
    assert_eq!(said["first"], json!(["other"]), "{said}");
    t.night_tick(t.opens());
    let order = record::load(&t.w.d).nights.last().unwrap().order.clone();
    assert_eq!(order, ["other/scratch", "scratch/scratch"]);
    let recs = t.records();
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(recs[0].project, t.w.d.project_id_by_name("other").unwrap());
}

#[test]
fn skip_lasts_one_night() {
    let t = rig_with(SCHEDULES, &["night", "drain"], &window(Mode::On));
    ticket(&t, 1);
    t.fake.script(Scenario::Ready);
    let at = t.opens();
    let said = set(&t.w.d, Ask::Skip, &names(&["scratch"]), at - HOUR, 0).expect("accepted");
    assert_eq!(said["skip"], json!(["scratch"]), "{said}");
    t.night_tick(at);
    t.night_tick(at + HOUR);
    assert_eq!(
        t.night_train("scratch/scratch").why,
        "The owner asked to skip it tonight."
    );
    // The drain does not build it either.
    assert_eq!(t.tick("drain", at + HOUR), None);
    assert_eq!(t.tick("drain", at + HOUR + 10 * MIN), None);
    assert_eq!(t.outlook("drain"), "the owner asked to skip it tonight");
    assert!(t.records().is_empty());
    // The window closed; the next night it builds.
    t.night_tick(at + DAY);
    t.until(1, ReleaseOutcome::Ready);
}

#[test]
fn a_request_survives_a_restart() {
    let mut t = rig(Mode::On);
    second_project(&t);
    restart(&mut t, &on);
    let at = t.opens();
    let asked = at - HOUR;
    set(&t.w.d, Ask::First, &names(&["other"]), asked, 0).expect("accepted");
    set(&t.w.d, Ask::Skip, &names(&["scratch"]), asked, 0).expect("accepted");
    // A look before the window keeps them, and does not call that night the last one.
    let line = t.night_tick(at - 30 * MIN);
    assert_eq!(line, "on: the window opens at 23:00");
    restart(&mut t, &on);
    t.fake.script(Scenario::Ready);
    t.night_tick(at);
    wait_for("the other project's build", 60, || {
        t.records().iter().any(|r| r.finished())
    });
    t.night_tick(at + MIN);
    let recs = t.records();
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(recs[0].project, t.w.d.project_id_by_name("other").unwrap());
    let night = record::load(&t.w.d).nights.pop().expect("a night");
    assert_eq!(night.first, ["other"]);
    assert!(night.skip.contains("scratch"), "{night:?}");
}

/// A project of its own repository with the release configuration taken out.
fn without_a_train(t: &crate::release_auto::T) {
    second_project(t);
    let repo = t.w.s.repo.parent().unwrap().join("other");
    sh(&repo, &["rm", "-q", ".mason/release.toml"]);
    sh(&repo, &["commit", "-qm", "no train"]);
    sh(&repo, &["push", "-q", "origin", "main"]);
}

#[test]
fn a_viewer_is_refused() {
    // Nothing has landed: accepted, and said.
    let mut t = rig_with(NIGHT, &["night"], &window(Mode::On));
    without_a_train(&t);
    restart(&mut t, &on);
    let ask = |who: &str, project: &str| {
        let body = json!({"request": "first", "projects": [project]});
        call(&t.w.d, "POST", who, "/releases/night/request", body)
    };
    for who in ["viewer", ""] {
        let (code, r): (u16, Value) = ask(who, "scratch");
        assert_eq!(code, 403, "{who:?}: {r}");
        assert!(r["error"].as_str().unwrap().contains("only the owner can"));
    }
    assert!(record::load(&t.w.d).nights.is_empty());
    let (code, r) = call(
        &t.w.d,
        "POST",
        "brian",
        "/releases/night/request",
        json!({"request": "first", "projects": ["scratch", 42]}),
    );
    assert_eq!(code, 400, "{r}");
    let (code, r) = ask("brian", "nowhere");
    assert_eq!(code, 404, "{r}");
    let (code, r) = ask("brian", "other");
    assert_eq!(code, 400, "{r}");
    assert!(r["error"].as_str().unwrap().contains("no release train"));
    assert!(record::load(&t.w.d).nights.is_empty());
    let (code, r) = ask("brian", "scratch");
    assert_eq!(code, 200, "{r}");
    assert!(
        r["notes"].to_string().contains("unless something lands"),
        "{r}"
    );

    let off = rig_with(NIGHT, &["night"], &window(Mode::Off));
    let refused = set(&off.w.d, Ask::Skip, &names(&["scratch"]), off.t0, 0).unwrap_err();
    assert_eq!(refused.status, 409);
    assert!(refused.reason.contains("is off"), "{}", refused.reason);
}
