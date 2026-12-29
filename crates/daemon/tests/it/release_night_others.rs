// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4293: the releases the nightly scheduler does not start. The rig of `release_auto`; the
//! window is the default 23:00 to 05:00 and the zone is UTC. The days used are a day after
//! `t0`, so that every build record, stamped by the real clock, is well in the past.

use crate::release_auto::{rig_with, DAY, HOUR, MIN, T};
use crate::release_night::{restart, second_project, ticket, window};
use crate::support::release_fake::Scenario;
use crate::support::*;
use mason_core::*;
use mason_daemon::config::ReleaseWindowMode as Mode;
use mason_daemon::release_night::record;
use mason_daemon::releases::commands::{self, StartReq};

const NIGHT: &str = r#"
[schedule.night]
kind = "release"
at = "02:30"
"#;

const DRAIN: &str = r#"
[schedule.drain]
kind = "release"
when_drained = true
settle = "10m"
min_gap = "1h"
"#;

const WAITS: &str = "waits for tonight's releases";

fn drain_rig(mode: Mode) -> T {
    let t = rig_with(DRAIN, &["drain"], &window(mode));
    ticket(&t, 1);
    t
}

/// A start with `trigger` begins at once inside the window and, while it runs, the scheduler
/// starts no other train.
fn holds_the_night(trigger: Option<&str>) {
    let mut t = rig_with(NIGHT, &["night"], &window(Mode::On));
    ticket(&t, 1);
    second_project(&t);
    restart(&mut t, &window(Mode::On));
    t.fake.script(Scenario::Running);
    let req = StartReq {
        project: "other".into(),
        trigger: trigger.map(String::from),
        ..Default::default()
    };
    commands::start(&t.w.d, &req).expect("begins at once");
    assert_eq!(t.records().len(), 1);
    let at = t.opens() + DAY;
    t.night_tick(at);
    assert_eq!(t.records().len(), 1, "{:?}", t.records());
    assert_eq!(
        t.night_train("scratch/scratch").why,
        "A release of the owner's is running."
    );
    // It ends; the night goes on.
    t.fake.script(Scenario::Ready);
    wait_for("the owner's build to end", 60, || t.records()[0].finished());
    t.night_tick(at + MIN);
    wait_for("the night's build", 60, || {
        let r = t.records();
        r.len() == 2 && r.iter().all(BuildRecord::finished)
    });
    assert!(t.records().iter().any(|r| r.trigger == "nightly"));
}

#[test]
fn an_owner_start_begins_at_once_and_holds_the_nightly_ones() {
    holds_the_night(None);
}

#[test]
fn a_plan_start_counts_as_the_owners() {
    holds_the_night(Some("plan"));
}

#[test]
fn a_drained_build_that_would_run_into_the_window_waits_for_it() {
    let t = drain_rig(Mode::On);
    let opens = t.opens() + DAY;
    // Early enough: with no history a build counts as an hour, and ends before the window.
    let early = opens - 3 * HOUR;
    assert_eq!(t.tick("drain", early), None);
    t.fake.script(Scenario::Ready);
    let said = t.tick("drain", early + 10 * MIN).expect("settled");
    assert!(said.starts_with("started build 1 (drained)"), "{said}");
    t.until(1, ReleaseOutcome::Ready);
    ticket(&t, 2);
    // 45 minutes before the window, an hour's build would run into it.
    assert_eq!(t.tick("drain", opens - 45 * MIN), None);
    assert_eq!(t.outlook("drain"), WAITS);
    assert_eq!(t.records().len(), 1);
}

#[test]
fn inside_the_window_a_drained_train_builds_once() {
    let t = drain_rig(Mode::On);
    let opens = t.opens() + DAY;
    assert_eq!(t.tick("drain", opens), None);
    assert_eq!(t.tick("drain", opens + 20 * MIN), None);
    assert_eq!(t.outlook("drain"), WAITS);
    assert!(t.records().is_empty());
    // It is the scheduler's candidate.
    t.fake.script(Scenario::Ready);
    t.night_tick(opens + 30 * MIN);
    t.until(1, ReleaseOutcome::Ready);
    assert_eq!(t.records()[0].trigger, "nightly");
    ticket(&t, 2);
    t.night_tick(opens + 2 * HOUR);
    assert_eq!(t.tick("drain", opens + 3 * HOUR), None);
    let r = record::load(&t.w.d);
    assert_eq!(r.nights.last().unwrap().order, ["scratch/scratch"]);
    assert_eq!(t.records().len(), 1);
    // After the window the drained trigger works as before.
    t.fake.script(Scenario::Ready);
    let said = t.tick("drain", opens + 7 * HOUR).expect("due");
    assert!(said.starts_with("started build 2 (drained)"), "{said}");
    t.until(2, ReleaseOutcome::Ready);
    // And finds nothing new after that.
    assert_eq!(t.tick("drain", opens + 9 * HOUR), None);
    assert_eq!(t.records().len(), 2);
}

#[test]
fn off_leaves_the_drained_trigger_alone() {
    for mode in [Mode::Off, Mode::Watch] {
        let t = drain_rig(mode);
        // Inside the window.
        let at = t.opens() + DAY + HOUR;
        assert_eq!(t.tick("drain", at), None);
        t.fake.script(Scenario::Ready);
        let said = t.tick("drain", at + 10 * MIN).expect("settled");
        assert!(said.starts_with("started build 1 (drained)"), "{said}");
        t.until(1, ReleaseOutcome::Ready);
    }
}
