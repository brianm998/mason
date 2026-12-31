// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4299: tonight's card, in `GET /releases/night` and the Releases view. The rig of
//! `release_night`: the fake provider and a clock the test moves; nothing sleeps.

use crate::release_auto::{rig_with, HOUR, MIN};
use crate::release_commands::call;
use crate::release_night::{restart, rig, second_project, ticket, window, NIGHT};
use crate::support::release_fake::Scenario;
use mason_core::*;
use mason_daemon::config::{DaemonConfig, ReleaseWindowMode as Mode};
use mason_daemon::release_night::card;
use mason_daemon::release_night::requests::{set, Ask};
use mason_daemon::views::Ctx;
use mason_protocol::{view::Body, ReleaseNight, ViewKind};
use serde_json::{json, Value};

fn on(c: &mut DaemonConfig) {
    c.release_window.mode = Mode::On;
}

fn names(rows: &ReleaseNight) -> Vec<&str> {
    rows.rows.iter().map(|r| r.project.as_str()).collect()
}

/// The `night` of the Releases view for `project` (empty: all).
fn viewed(t: &crate::release_auto::T, project: &str) -> Option<ReleaseNight> {
    let w = t.w.d.world().unwrap();
    let ctx = Ctx::new(&t.w.d, &w);
    match ctx
        .view(ViewKind::Releases, project, 0, "", 0, 0)
        .unwrap()
        .body
    {
        Some(Body::Releases(r)) => {
            assert!(r.projects.iter().all(|p| p.night.is_none()));
            r.night
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_view_lists_the_night_and_the_one_before() {
    let mut t = rig(Mode::On);
    second_project(&t);
    restart(&mut t, &on);
    t.fake.script(Scenario::Ready);
    // The first night: one project is skipped, the other is built.
    let at = t.opens();
    set(&t.w.d, Ask::Skip, &["other".into()], at - HOUR, 0).unwrap();
    t.night_tick(at);
    t.until(1, ReleaseOutcome::Ready);
    t.night_tick(at + 20 * MIN);
    let during = card::view(&t.w.d, at + 20 * MIN, 0).expect("on");
    assert!(during.open && during.note.is_empty(), "{during:?}");
    let built = during.rows.iter().find(|r| r.project == "scratch").unwrap();
    assert_eq!(built.state, "ready", "{built:?}");
    assert!(during.last_night.is_empty(), "{during:?}");

    // By day: the plan for the coming night, and what became of the one before.
    ticket(&t, 2);
    let noon = t.t0 + 12 * HOUR;
    t.night_tick(noon);
    let night = card::view(&t.w.d, noon, 0).expect("on");
    assert!(!night.open);
    assert_eq!((night.mode.as_str(), night.opens.as_str()), ("on", "23:00"));
    assert_eq!(
        night.heading,
        "Plan for the coming night: the window opens at 23:00"
    );
    assert_eq!(night.rows.len(), 2, "{night:?}");
    let row = night.rows.iter().find(|r| r.project == "scratch").unwrap();
    assert_eq!((row.tickets, row.name.as_str()), (1, "scratch"), "{row:?}");
    assert!(row.days_since_ready.is_some() && row.controls, "{row:?}");
    assert_eq!(row.state, "planned", "{row:?}");
    assert!(row.request.is_empty() && !row.reason.is_empty(), "{row:?}");
    let other = night.rows.iter().find(|r| r.project == "other").unwrap();
    assert!(other.days_since_ready.is_none(), "{other:?}");
    assert_eq!(night.last_night.len(), 2, "{:?}", night.last_night);
    let last = night.last_night.join("\n");
    assert!(last.contains("scratch/scratch: build 1 ready"), "{last}");
    assert!(last.contains("other/scratch: not built."), "{last}");
    assert_eq!(
        night.rows.iter().map(|r| r.position).collect::<Vec<_>>(),
        [1, 2]
    );

    // A request shows in the card with its answer, without waiting for a tick.
    let last_in_order = night.rows[1].project.clone();
    set(
        &t.w.d,
        Ask::First,
        std::slice::from_ref(&last_in_order),
        noon,
        0,
    )
    .unwrap();
    let asked = card::view(&t.w.d, noon, 0).unwrap();
    assert_eq!(names(&asked)[0], last_in_order, "{asked:?}");
    assert_eq!(asked.rows[0].request, "first");
    set(&t.w.d, Ask::Skip, &["scratch".into()], noon, 0).unwrap();
    let asked = card::view(&t.w.d, noon, 0).unwrap();
    let row = asked.rows.iter().find(|r| r.project == "scratch").unwrap();
    assert_eq!(
        (row.state.as_str(), row.request.as_str()),
        ("skipped", "skip")
    );
    assert_eq!(row.reason, "The owner asked to skip it tonight.");
    assert_eq!(t.records().len(), 1, "a look starts nothing");

    // The view carries it whichever project is selected, and the route serves it.
    for project in ["", "scratch"] {
        assert_eq!(viewed(&t, project).expect("a card").mode, "on");
    }
    let (code, r) = call(&t.w.d, "GET", "viewer", "/releases/night", Value::Null);
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["mode"], json!("on"), "{r}");
}

#[test]
fn off_sends_no_card() {
    let t = rig_with(NIGHT, &["night"], &window(Mode::Off));
    ticket(&t, 1);
    t.night_tick(t.opens());
    assert!(card::view(&t.w.d, t.opens(), 0).is_none());
    assert!(viewed(&t, "").is_none());
    assert!(viewed(&t, "scratch").is_none());
    let (code, r) = call(&t.w.d, "GET", "brian", "/releases/night", Value::Null);
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["mode"], json!("off"), "{r}");
    assert!(r["rows"].is_null() && r["lastNight"].is_null(), "{r}");
}
