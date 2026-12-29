// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4296 (decision 4202): the nightly scheduler builds the newest commit whose own CI is
//! green. The rig of `release_auto`; the window is the default 23:00 to 05:00 in UTC, and a
//! build of unknown length takes an hour, so the last safe start is 04:00.

use crate::release_auto::{rig_with, sync, List, AFTER, DAY, HOUR, MIN, T};
use crate::release_night::{ticket, window};
use crate::support::release_fake::Scenario;
use mason_core::*;
use mason_daemon::config::ReleaseWindowMode as Mode;
use mason_releases::release_run::Ci;
use std::sync::Arc;

const NIGHT: &str = r#"
[schedule.night]
kind = "release"
at = "02:30"
"#;

/// Two tickets landed: the commits of the first and of the second (the tip).
fn rig() -> (T, String, String) {
    let t = rig_with(NIGHT, &["night"], &window(Mode::On));
    ticket(&t, 1);
    let a = t.head();
    ticket(&t, 2);
    let b = t.head();
    (t, a, b)
}

fn red(t: &T, shas: &[&str]) {
    let list = shas.iter().map(|s| (s.to_string(), Ci::Red)).collect();
    *t.judge.not.lock().unwrap() = list;
}

#[test]
fn a_red_tip_builds_the_newest_green_commit_off_the_base() {
    let (t, a, b) = rig();
    red(&t, &[&b]);
    *t.judge.base_red.lock().unwrap() = true;
    t.fake.script(Scenario::Ready);
    t.night_tick(t.opens());
    t.until(1, ReleaseOutcome::Ready);
    let r = &t.records()[0];
    assert_eq!(
        (r.base_sha.as_str(), r.trigger.as_str()),
        (a.as_str(), "nightly-pinned")
    );
    assert_eq!(t.head(), b, "the base gets no commit");
    t.night_tick(t.opens() + 10 * MIN);
    assert_eq!(t.night_train("scratch/scratch").build, Some(1));
    assert_eq!(t.night_train("scratch/scratch").tickets, 1);
}

#[test]
fn a_running_tip_is_waited_for_until_the_last_safe_start() {
    let (t, a, b) = rig();
    t.judge.running.lock().unwrap().push(b);
    let last_safe = t.t0 + 4 * HOUR;
    for now in [t.opens(), last_safe - 20 * MIN, last_safe - MIN] {
        t.night_tick(now);
        assert!(t.records().is_empty());
        assert!(t.line().contains("waiting: CI on"), "{}", t.line());
    }
    t.fake.script(Scenario::Ready);
    t.night_tick(last_safe);
    assert_eq!(t.judge.listings.lock().unwrap().len(), 3);
    t.until(1, ReleaseOutcome::Ready);
    assert_eq!(t.records()[0].base_sha, a);
}

#[test]
fn a_green_commit_behind_the_newest_build_is_not_built() {
    let t = rig_with(NIGHT, &["night"], &window(Mode::On));
    ticket(&t, 1);
    t.fake.script(Scenario::Ready);
    t.night_tick(t.opens());
    t.until(1, ReleaseOutcome::Ready);
    sync(&t.w);
    // Green: build 1's commit and its own bump, which holds no work. Red: what landed since.
    ticket(&t, 2);
    red(&t, &[&t.head()]);
    t.night_tick(t.opens() + DAY);
    assert_eq!(t.records().len(), 1);
    assert!(
        t.line()
            .contains("no commit of the base newer than build 1"),
        "{}",
        t.line()
    );
}

#[test]
fn an_after_run_train_builds_only_its_tested_commit() {
    let schedules = format!("{NIGHT}\n{AFTER}");
    let t = rig_with(&schedules, &["night", "after"], &window(Mode::On));
    let list = Arc::new(List::default());
    t.w.d.release_cmds.after_run.set_source(list.clone());
    ticket(&t, 1);
    let a = t.head();
    ticket(&t, 2);
    // Green CI on everything, but no run has passed: nothing is built.
    t.night_tick(t.opens());
    assert!(t.records().is_empty());
    assert!(t.judge.listings.lock().unwrap().is_empty());
    list.green(&a);
    let at = t.opens() + 10 * MIN;
    // The scheduler starts it, not the schedule.
    assert_eq!(t.tick("after", at), None);
    assert!(t.records().is_empty());
    t.fake.script(Scenario::Ready);
    t.night_tick(at);
    t.until(1, ReleaseOutcome::Ready);
    let r = &t.records()[0];
    assert_eq!(
        (r.base_sha.as_str(), r.trigger.as_str()),
        (a.as_str(), "nightly-pinned")
    );
}

#[test]
fn nothing_green_builds_nothing() {
    let (t, _, _) = rig();
    let all = t.origin(&["rev-list", "main"]);
    red(&t, &all.split_whitespace().collect::<Vec<_>>());
    for now in [t.opens(), t.t0 + 4 * HOUR - 5 * MIN] {
        t.night_tick(now);
        assert!(t.records().is_empty());
        assert!(t.line().contains("has a green CI to build"), "{}", t.line());
    }
}
