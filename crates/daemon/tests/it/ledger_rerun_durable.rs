// SPDX-License-Identifier: GPL-3.0-or-later

//! The known-red ledger's re-runs are owed work (#2655): one lost to a restart is started again
//! from the sweep, a running one is counted in a takeover's cost, and a freeze whose fix tasks
//! have all landed does not hold landing.

use crate::support;
use mason_core::TaskId;
use mason_daemon::update_plan;
use support::lw::*;
use support::*;

/// Every test named in `green.*` passes; the rest of the tree is fine.
const CHECKS_OK: &str = "#!/bin/sh\nshift\ni=0\nfor n in t_one t_two; do i=$((i + 1)); echo \"ok $i - $n\"; done\necho \"1..$i\"\nexit 0\n";

const TOML: &str = "window = \"2s\"\nmax_size = 3\nknown_red_max = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A world whose fix task has landed and whose entries were seeded after it, as when the daemon
/// was killed before the re-run started: nothing in this process owes anything yet.
fn owed_world(toml: &str, tests: &[&str]) -> (W, TaskId) {
    let w = world_rerun(toml, &[("checks.sh", CHECKS_OK)]);
    let fix = w.task("the fix", &[("x/fix.txt", "1")]);
    wait_for("the fix to land", 240, || w.landed(fix));
    // One cause per fix task (#3171): each test gets its own landed fix, all landed before any
    // entry is seeded so no re-run can lift one while the others are still being made.
    let mut fixes = vec![fix];
    for i in 1..tests.len() {
        let path = format!("x/fix{i}.txt");
        let f = w.task("another fix", &[(path.as_str(), "1")]);
        wait_for("the fix to land", 240, || w.landed(f));
        fixes.push(f);
    }
    let t = now();
    for (test, own) in tests.iter().zip(&fixes) {
        w.d.store
            .ledger_seen_red_with(
                "integration",
                test,
                "base",
                "0123456789abcdef",
                t,
                "e",
                "scratch",
                t + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
        w.d.store
            .ledger_set_fix("integration", test, own.0)
            .unwrap();
    }
    (w, fix)
}

fn entries(w: &W) -> usize {
    w.d.store
        .ledger()
        .unwrap()
        .iter()
        .filter(|r| r.source == "base")
        .count()
}

#[test]
fn a_rerun_lost_before_it_ran_is_started_again_once_and_lifts_the_entry() {
    let (w, fix) = owed_world(TOML, &["t_one"]);
    assert_eq!(mason_daemon::suites::owed_reruns(&w.d).len(), 1);
    // The live sweep may have started it already: either way it runs once.
    let started = mason_daemon::suites::resume_owed_reruns(&w.d);
    assert!(started.is_empty() || started == vec![fix.0], "{started:?}");
    // One re-run at a time: a second sweep while it runs, or right after, starts nothing.
    assert!(mason_daemon::suites::resume_owed_reruns(&w.d).is_empty());
    wait_for("the entry to be lifted", 240, || entries(&w) == 0);
    assert!(mason_daemon::suites::owed_reruns(&w.d).is_empty());
    assert!(mason_daemon::suites::resume_owed_reruns(&w.d).is_empty());
}

/// Each daemon here is dropped before the next starts, so the next can get its address, and each
/// has the fix under the same task id. A record of one's re-run held the next one's back for an
/// hour, and its entry was never lifted.
#[test]
fn a_dropped_daemons_rerun_does_not_hold_back_the_next_daemons() {
    for _ in 0..3 {
        let (w, _fix) = owed_world(TOML, &["t_one"]);
        mason_daemon::suites::resume_owed_reruns(&w.d);
        wait_for("the entry to be lifted", 240, || entries(&w) == 0);
    }
}

#[test]
fn a_running_ledger_rerun_is_counted_in_the_takeover_cost() {
    let w = world_rerun(TOML, &[]);
    assert_eq!(update_plan::cost_now(&w.d).ledger_reruns, 0);
    let g = update_plan::ledger_rerun_started(&w.d);
    let c = update_plan::cost_now(&w.d);
    assert_eq!(c.ledger_reruns, 1);
    assert!(c.total() >= 1, "a takeover waits for it: {c:?}");
    assert!(c.describe().contains("ledger re-run"), "{}", c.describe());
    drop(g);
    assert_eq!(update_plan::cost_now(&w.d).ledger_reruns, 0);
}

#[test]
fn a_ledger_rerun_of_one_daemon_is_not_counted_in_another_daemons_cost() {
    let w = world_rerun(TOML, &[]);
    let other = world_rerun(TOML, &[]);
    let g = update_plan::ledger_rerun_started(&other.d);
    assert_eq!(update_plan::cost_now(&w.d).ledger_reruns, 0);
    assert_eq!(update_plan::cost_now(&other.d).ledger_reruns, 1);
    drop(g);
    assert_eq!(update_plan::cost_now(&other.d).ledger_reruns, 0);
}

#[test]
fn with_every_fix_landed_and_reruns_owed_landing_is_not_frozen_and_an_alert_says_why() {
    let (w, _fix) = owed_world(TOML, &["t_one", "t_two"]);
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    assert!(w.d.store.freezes().unwrap().is_empty(), "no freeze");
    let alerts = mason_daemon::attention::alerts_now(&w.d);
    let a = alerts
        .iter()
        .find(|a| a.0 == "frozen-rerun:scratch")
        .unwrap_or_else(|| panic!("{alerts:?}"));
    assert!(
        a.2.contains("2 entries waiting on their re-runs"),
        "{}",
        a.2
    );
    assert!(a.2.contains("oldest: integration t_"), "{}", a.2);
    // A waiting task can land past the ceiling.
    let t = w.task("next", &[("x/next.txt", "2")]);
    wait_for("the next task to land", 240, || w.landed(t));
}

/// `t_one` is red while `flag` exists; `t_two` always passes.
fn checks_flagged(flag: &std::path::Path) -> String {
    format!(
        "#!/bin/sh\nshift\nif [ -f {f} ]; then echo \"not ok 1 - t_one\"; echo \"ok 2 - t_two\"; echo \"1..2\"; exit 1; fi\necho \"ok 1 - t_one\"; echo \"ok 2 - t_two\"; echo \"1..2\"; exit 0\n",
        f = flag.display()
    )
}

fn open_fixes(w: &W) -> Vec<TaskId> {
    let world = w.d.world().unwrap();
    world
        .tasks
        .values()
        .filter(|t| t.title.contains("fails on") && !t.state.is_terminal())
        .map(|t| t.id)
        .collect()
}

#[test]
fn a_rerun_still_red_gets_one_urgent_fix_that_the_freeze_names_and_lands() {
    let dir = std::env::temp_dir().join(format!("mason-2655-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let flag = dir.join("red");
    let checks = checks_flagged(&flag);
    let w = world_rerun(TOML, &[("checks.sh", &checks)]);
    let fix = w.task("the fix", &[("x/fix.txt", "1")]);
    wait_for("the fix to land", 240, || w.landed(fix));
    std::fs::write(&flag, "").unwrap();
    let t = now();
    let test = "t_one";
    w.d.store
        .ledger_seen_red_with(
            "integration",
            test,
            "base",
            "0123456789abcdef",
            t,
            "e",
            "scratch",
            t + mason_store::KNOWN_RED_TTL_MS,
        )
        .unwrap();
    w.d.store
        .ledger_set_fix("integration", test, fix.0)
        .unwrap();
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    assert!(w.d.store.freezes().unwrap().is_empty(), "owed: not frozen");
    mason_daemon::suites::resume_owed_reruns(&w.d);
    wait_for("t_one to be reopened", 240, || {
        mason_daemon::suites::owed_reruns(&w.d).is_empty()
    });
    // Over the ceiling no more (one entry): raise it by seeding a second red with no fix.
    let t = now();
    w.d.store
        .ledger_seen_red_with(
            "integration",
            "t_three",
            "base",
            "0123456789abcdef",
            t,
            "e",
            "scratch",
            t + mason_store::KNOWN_RED_TTL_MS,
        )
        .unwrap();
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    let fixes = open_fixes(&w);
    assert!(!fixes.is_empty(), "an urgent fix was started");
    let n = fixes.len();
    // Once: a second pass files nothing more and the freeze names an open fix.
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    assert_eq!(open_fixes(&w).len(), n);
    let f = w.d.store.freezes().unwrap();
    assert!(
        f.iter().all(|f| f.fix_task.is_some()),
        "the freeze names a fix: {f:?}"
    );
}

#[test]
fn an_entry_whose_fix_failed_is_refixed_without_waiting_a_week() {
    let w = world_rerun(TOML, &[("checks.sh", CHECKS_OK)]);
    let t = now();
    for (test, fix) in [("t_one", 999_998), ("t_two", 999_999)] {
        w.d.store
            .ledger_seen_red_with(
                "integration",
                test,
                "base",
                "0123456789abcdef",
                t,
                "boom",
                "scratch",
                t + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
        w.d.store
            .ledger_set_fix("integration", test, fix)
            .unwrap();
    }
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    assert!(!open_fixes(&w).is_empty(), "a fix was filed at once");
    let f = w.d.store.freezes().unwrap();
    assert!(f.iter().all(|f| f.fix_task.is_some()), "{f:?}");
}
