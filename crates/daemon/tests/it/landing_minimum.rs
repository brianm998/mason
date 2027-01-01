// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 3472: no change lands completely untested. A batch whose tests are skipped, immune
//! or stopped by Land now still runs the tests its tasks added or edited and the regression set.
//! Real git, real suites, the real coordinator; nothing here asserts a duration.

use crate::support;
use mason_core::*;
use mason_daemon::suites::{ALL_TESTS, LAND_NOW_RUNNING};
use std::path::{Path, PathBuf};
use support::lw::*;
use support::*;

const ONE: &str =
    "window = \"20m\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
const TWO: &str =
    "window = \"20m\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

struct Probe {
    _dir: tempfile::TempDir,
    log: PathBuf,
    hold: PathBuf,
}

fn probe() -> Probe {
    let dir = tempfile::tempdir().unwrap();
    Probe {
        log: dir.path().join("calls"),
        hold: dir.path().join("hold"),
        _dir: dir,
    }
}

fn lines(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

/// The test names the own-test runs were given.
fn named(log: &Path) -> Vec<String> {
    lines(log)
        .iter()
        .filter_map(|l| l.strip_prefix("newtests "))
        .flat_map(|l| l.split_whitespace().map(String::from))
        .collect()
}

fn count(log: &Path, what: &str) -> usize {
    lines(log).iter().filter(|l| *l == what).count()
}

fn skip(w: &W, t: TaskId, scope: &str) {
    w.d.store
        .add_debt(t.0, "scratch", scope, "owner skipped", "brian", false, 0)
        .unwrap();
}

fn mark_land_now(w: &W, t: TaskId) {
    w.d.store
        .set_landing_flag(t.0, LAND_NOW_RUNNING, "brian", 0, None, None)
        .unwrap();
}

fn owes(w: &W, t: TaskId, scope: &str) -> bool {
    w.d.store
        .debts(Some(t.0), false)
        .unwrap()
        .iter()
        .any(|x| x.scope == scope)
}

const EDIT: &str = "#[test]\nfn edited_one() { assert!(true); }\n#[test]\nfn untouched() {}\n";

#[test]
fn a_skipped_batch_runs_the_tests_its_tasks_changed() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    let t = w.task_with(
        "skipped",
        &[
            ("lib/old.rs", EDIT),
            ("x/new.rs", "#[test]\nfn added_one() {}\n"),
        ],
        |w, t| skip(w, t, "step:test"),
    );
    wait_for("it to land", 180, || w.landed(t));
    let ran = named(&p.log);
    assert!(ran.contains(&"edited_one".to_string()), "{ran:?}");
    assert!(ran.contains(&"added_one".to_string()), "{ran:?}");
    assert!(!ran.contains(&"untouched".to_string()), "{ran:?}");
    assert_eq!(count(&p.log, "regression"), 1, "{:?}", lines(&p.log));
    // Entry runs alpha separately. The batch still respects the skip.
    assert_eq!(count(&p.log, "entry-alpha"), 1, "{:?}", lines(&p.log));
    assert_eq!(count(&p.log, "alpha"), 0, "{:?}", lines(&p.log));
}

#[test]
fn an_immune_batch_runs_its_own_tests_and_the_regression_set() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    let t = w.task_with(
        "immune",
        &[("x/new.rs", "#[test]\nfn added_one() {}\n")],
        |w, t| skip(w, t, ALL_TESTS),
    );
    wait_for("it to land", 180, || w.landed(t));
    assert_eq!(named(&p.log), vec!["added_one"]);
    assert_eq!(count(&p.log, "regression"), 1, "{:?}", lines(&p.log));
    assert_eq!(count(&p.log, "alpha"), 0, "{:?}", lines(&p.log));
    assert!(owes(&w, t, ALL_TESTS));
}

#[test]
fn a_red_own_test_sends_back_only_its_task() {
    let p = probe();
    let w = world_minimum(TWO, &p.log, &p.hold);
    let mk = |title: &str, file: &str, body: &str| {
        w.task_with(title, &[(file, body)], |w, t| skip(w, t, ALL_TESTS))
    };
    let good = mk("good", "x/good.rs", "#[test]\nfn adds_fine() {}\n");
    let bad = mk("bad", "x/bad.rs", "#[test]\nfn adds_bad() {}\n");
    wait_for("the failing one to go back", 180, || {
        w.sent_back(bad).is_some()
    });
    // The red task never filled the second place. Close the window for the green one.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("the green task to be ready", 180, || {
        w.landed(good)
            || w.d.landing().in_batch(good)
            || mason_daemon::landing::close_window(&w.d, pid, "brian").is_ok()
    });
    wait_for("the other to land", 180, || w.landed(good));
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("adds_bad"), "{why}");
    assert!(w.sent_back(good).is_none(), "{:?}", w.sent_back(good));
    assert!(!w.on_main("x/bad.rs"));
}

#[test]
fn own_tests_over_the_limit_are_owed_and_not_red() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    // Measured at 700 s: more than the 600 s the own tests of a batch may take.
    w.d.store
        .record_test_times(
            "scratch",
            "alpha",
            "",
            &[("m::adds_bad_slow".to_string(), 700_000)],
            1,
        )
        .unwrap();
    let t = w.task_with(
        "slow",
        &[(
            "x/slow.rs",
            "#[test]\nfn adds_bad_slow() {}\n#[test]\nfn adds_fine() {}\n",
        )],
        |w, t| skip(w, t, "step:test"),
    );
    wait_for("it to land", 180, || w.landed(t));
    assert_eq!(named(&p.log), vec!["adds_fine"]);
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
    wait_for("the slow test to be owed", 60, || {
        owes(&w, t, "suite:alpha")
    });
}

#[test]
fn land_now_keeps_results_and_runs_only_the_missing_minimum() {
    let p = probe();
    // The regression set runs ahead of `alpha`, which waits until it is stopped.
    std::fs::write(&p.hold, "").unwrap();
    let w = world_minimum(ONE, &p.log, &p.hold);
    let t = w.task("running", &[("a/new.rs", "#[test]\nfn added_one() {}\n")]);
    wait_for("alpha to be running", 180, || count(&p.log, "alpha") == 1);
    assert_eq!(count(&p.log, "regression"), 1, "{:?}", lines(&p.log));
    assert!(named(&p.log).is_empty(), "{:?}", lines(&p.log));
    mark_land_now(&w, t);
    wait_for("it to land", 180, || w.landed(t));
    // The green regression run is kept; only the own test was missing.
    assert_eq!(count(&p.log, "regression"), 1, "{:?}", lines(&p.log));
    assert_eq!(named(&p.log), vec!["added_one"]);
    // The landing ran `alpha` once, in its own checkout: the run Land now stopped. What it
    // stopped is owed after the merge and runs from other checkouts whenever their threads get
    // to it, so a count of every run would depend on when the log is read.
    let by_landing = lines(&p.log)
        .iter()
        .filter(|l| l.starts_with("alpha-in scratch-b"))
        .count();
    assert_eq!(by_landing, 1, "{:?}", lines(&p.log));

    // Decision 4737: the set runs as the first part of the cargo run. Land now waits for that
    // part, and after it ends the run and keeps the set's result.
    for during in [true, false] {
        let p = probe();
        let rest = p.hold.with_extension("rest");
        std::fs::write(&rest, "").unwrap();
        if during {
            std::fs::write(&p.hold, "").unwrap();
        }
        let toml = ONE.replace("alpha", "cargo-workspace");
        let w = world_first(&toml, &p.log, &p.hold);
        let t = w.task("running", &[("a/new.rs", "#[test]\nfn added_one() {}\n")]);
        let at = if during { "first" } else { "rest" };
        wait_for("the cargo run", 180, || count(&p.log, at) == 1);
        mark_land_now(&w, t);
        if during {
            // Not a deadline: it gives a run that Land now wrongly ends the time to be ended.
            std::thread::sleep(std::time::Duration::from_secs(3));
            std::fs::remove_file(&p.hold).unwrap();
        }
        // `<hold>.rest` stays: the task lands only if the run is ended.
        wait_for("it to land", 180, || w.landed(t));
        assert_eq!(count(&p.log, "first-done"), 1, "{:?}", lines(&p.log));
        assert_eq!(count(&p.log, "regression"), 0, "{:?}", lines(&p.log));
        assert_eq!(named(&p.log), vec!["added_one"], "{:?}", lines(&p.log));
        std::fs::remove_file(&rest).unwrap();
    }
}

#[test]
fn an_explicit_owner_bypass_is_recorded() {
    let p = probe();
    let w = world_minimum("window = \"20m\"\nmax_size = 2\n", &p.log, &p.hold);
    let t = w.task("emergency", &[("x/bad.rs", "#[test]\nfn adds_bad() {}\n")]);
    let path = format!("/tasks/{}/land-now", t.0);
    let owner = w.d.cfg.owner_names[0].clone();
    let call = |who: &str, reason: &str| {
        crate::newproject::call(
            &w.d,
            "POST",
            who,
            &path,
            serde_json::json!({"skip_minimum": true, "reason": reason}),
        )
        .0
    };
    assert_eq!(call("stranger", "outage"), 403);
    assert_eq!(call(&owner, " "), 400);
    assert!(w.d.store.landing_flag(t.0).unwrap().is_none());
    assert_eq!(call(&owner, "outage"), 200);
    wait_for("it to land", 180, || w.landed(t));
    assert!(named(&p.log).is_empty(), "{:?}", lines(&p.log));
    assert_eq!(count(&p.log, "regression"), 0, "{:?}", lines(&p.log));
    let rec =
        w.d.store
            .latest_intervention(mason_daemon::suites::MINIMUM_BYPASS, t.0)
            .unwrap()
            .expect("recorded");
    assert_eq!(
        (rec.who.as_str(), rec.reason.as_str()),
        (owner.as_str(), "outage")
    );
    wait_for("the tests to be owed", 60, || owes(&w, t, "suite:alpha"));
}

#[test]
fn two_tasks_editing_one_test_file_answer_only_for_their_own_tests() {
    let p = probe();
    let w = world_minimum(TWO, &p.log, &p.hold);
    // Apart enough to merge: one edits the first test, the other adds one after the last.
    let good = w.task_with(
        "good",
        &[(
            "lib/old.rs",
            "#[test]\nfn edited_one() { assert!(true); }\n#[test]\nfn untouched() {}\n",
        )],
        |w, t| skip(w, t, ALL_TESTS),
    );
    let bad = w.task_with(
        "bad",
        &[(
            "lib/old.rs",
            "#[test]\nfn edited_one() {}\n#[test]\nfn untouched() {}\n#[test]\nfn adds_bad() {}\n",
        )],
        |w, t| skip(w, t, ALL_TESTS),
    );
    wait_for("the failing one to go back", 180, || {
        w.sent_back(bad).is_some()
    });
    // The red task never filled the second place. Close the window for the green one.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("the green task to be ready", 180, || {
        w.landed(good)
            || w.d.landing().in_batch(good)
            || mason_daemon::landing::close_window(&w.d, pid, "brian").is_ok()
    });
    wait_for("the other to land", 180, || w.landed(good));
    assert!(w.sent_back(good).is_none(), "{:?}", w.sent_back(good));
}

#[test]
fn land_now_with_no_free_slot_waits_and_runs_the_own_tests() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    // Someone else holds the only compile slot.
    let compile = [("compile".to_string(), 1)].into();
    w.d.broker.declare("compile", 1);
    let holder = w.d.broker.lease_open("holder", &compile);
    wait_for("the slot to be held", 60, || {
        matches!(
            w.d.broker.lease_poll(holder),
            mason_daemon::sched::LeaseState::Granted { .. }
        )
    });
    let t = w.task_with(
        "busy",
        &[("x/new.rs", "#[test]\nfn added_one() {}\n")],
        mark_land_now,
    );
    wait_for("the batch to wait for the slot", 180, || {
        w.d.broker.snapshot().to_string().contains("batch #")
    });
    assert!(!w.landed(t));
    w.d.broker.lease_close(holder);
    wait_for("it to land", 180, || w.landed(t));
    assert_eq!(named(&p.log), vec!["added_one"]);
}

/// Makes the next regression run red, once.
fn flaky_once(p: &Probe) {
    std::fs::write(p.hold.with_extension("flaky"), "").unwrap();
}

#[test]
fn a_regression_set_red_once_does_not_stand_in_for_the_other_suites() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    flaky_once(&p);
    let t = w.task("tested", &[("a/ok.txt", "1")]);
    wait_for("it to land", 180, || w.landed(t));
    assert_eq!(count(&p.log, "regression"), 2, "{:?}", lines(&p.log));
    assert!(count(&p.log, "alpha") >= 1, "{:?}", lines(&p.log));
}

#[test]
fn a_regression_set_red_once_does_not_stand_in_for_the_own_tests() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    flaky_once(&p);
    let t = w.task_with(
        "skipped",
        &[("x/new.rs", "#[test]\nfn added_one() {}\n")],
        |w, t| skip(w, t, ALL_TESTS),
    );
    wait_for("it to land", 180, || w.landed(t));
    assert!(named(&p.log).contains(&"added_one".to_string()));
}
