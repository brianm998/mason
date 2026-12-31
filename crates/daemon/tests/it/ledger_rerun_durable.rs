// SPDX-License-Identifier: GPL-3.0-or-later

//! The known-red ledger's re-runs are owed work (#2655): one lost to a restart is started again
//! from the sweep, a running one is counted in a takeover's cost, and a freeze whose fix tasks
//! have all landed does not hold landing.

use crate::support;
use mason_core::{Effect, EventKind, Priority, TaskId, TrustSource};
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
        w.d.store.ledger_set_fix("integration", test, fix).unwrap();
    }
    mason_daemon::attention::known_red_ceiling_pass(&w.d, now());
    assert!(!open_fixes(&w).is_empty(), "a fix was filed at once");
    let f = w.d.store.freezes().unwrap();
    assert!(f.iter().all(|f| f.fix_task.is_some()), "{f:?}");
}

fn landed_fix(w: &W, name: &str) -> TaskId {
    let path = format!("x/{name}.txt");
    let fix = w.task(name, &[(path.as_str(), "1")]);
    wait_for("the fix to land", 240, || w.landed(fix));
    fix
}

/// A fix task that was filed and then canceled.
fn canceled_fix(w: &W) -> TaskId {
    let applied =
        w.d.emit(EventKind::TaskFiled {
            project: w.d.project_id_by_name("scratch").unwrap(),
            title: "a fix nobody needs".into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: true,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let task = applied
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    w.d.emit(EventKind::Canceled {
        task,
        delete_branch: false,
    })
    .unwrap();
    task
}

fn entry(w: &W, test: &str) -> Option<mason_store::LedgerRow> {
    w.d.store
        .ledger()
        .unwrap()
        .into_iter()
        .find(|r| r.test == test)
}

/// An exhausted entry in the shape daemons before this one left in the store.
fn old_exhausted(w: &W, test: &str, fix: TaskId) {
    w.d.store
        .put_quarantine(
            "integration",
            test,
            "mason:exhausted",
            now() + 86_400_000,
            &format!("task #{}", fix.0),
            now(),
        )
        .unwrap();
}

#[test]
fn an_exhausted_entry_whose_fix_landed_is_run_again_and_lifted_by_a_pass() {
    let w = world_rerun(TOML, &[("checks.sh", CHECKS_OK)]);
    let (one, two) = (landed_fix(&w, "one"), landed_fix(&w, "two"));
    mason_daemon::knownred::add(
        &w.d.store,
        "integration",
        "t_one",
        &format!("task #{}", one.0),
    );
    let e = entry(&w, "t_one").expect("written");
    assert_eq!((e.source.as_str(), e.fix_task), ("exhausted", Some(one.0)));
    old_exhausted(&w, "t_two", two);
    mason_daemon::suites::resume_owed_reruns(&w.d);
    wait_for("both entries to be lifted", 240, || {
        entry(&w, "t_one").is_none() && entry(&w, "t_two").is_none()
    });
}

#[test]
fn an_exhausted_entry_still_red_after_its_fix_landed_stays_and_gets_a_fix() {
    let dir = tempfile::tempdir().unwrap();
    let flag = dir.path().join("red");
    let checks = checks_flagged(&flag);
    let w = world_rerun(TOML, &[("checks.sh", &checks)]);
    let fix = landed_fix(&w, "the-fix");
    std::fs::write(&flag, "").unwrap();
    old_exhausted(&w, "t_one", fix);
    mason_daemon::suites::resume_owed_reruns(&w.d);
    wait_for("the next fix", 240, || {
        entry(&w, "t_one").is_some_and(|e| e.fix_task != Some(fix.0))
    });
    let e = entry(&w, "t_one").unwrap();
    assert_eq!(e.source, "exhausted");
    let next = TaskId(e.fix_task.unwrap());
    assert!(open_fixes(&w).contains(&next), "{e:?}");
}

#[test]
fn a_base_entry_whose_fix_was_canceled_is_run_again_and_not_lifted_without_a_pass() {
    let dir = tempfile::tempdir().unwrap();
    let flag = dir.path().join("red");
    std::fs::write(&flag, "").unwrap();
    let checks = checks_flagged(&flag);
    let w = world_rerun(TOML, &[("checks.sh", &checks)]);
    let fix = canceled_fix(&w);
    let t = now();
    for test in ["t_one", "t_two"] {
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
    }
    mason_daemon::suites::resume_owed_reruns(&w.d);
    // t_two passes and goes; t_one is red and stays, with a new fix that names the old one.
    wait_for("the re-run to settle", 240, || {
        entry(&w, "t_two").is_none()
            && entry(&w, "t_one").is_some_and(|e| e.fix_task != Some(fix.0))
    });
    let next = TaskId(entry(&w, "t_one").unwrap().fix_task.unwrap());
    let body = w.d.world().unwrap().tasks[&next].body.clone();
    assert!(
        body.contains(&format!("task #{}, which was canceled", fix.0)),
        "{body}"
    );
}

/// A `rerun.sh` that runs only the tests it is asked for; `t_two` is red while `flag` exists.
fn rerun_asked(flag: &std::path::Path) -> String {
    format!(
        "#!/bin/sh\ni=0\nrc=0\nfor n in \"$@\"; do i=$((i + 1)); if [ \"$n\" = t_two ] && [ -f {f} ]; then echo \"not ok $i - $n\"; rc=1; else echo \"ok $i - $n\"; fi; done\necho \"1..$i\"\nexit $rc\n",
        f = flag.display()
    )
}

/// An entry whose fix is `fix`, seeded now.
fn base_entry(w: &W, test: &str, fix: TaskId) {
    let t = now();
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
}

/// A world where `t_one`'s re-run has gone green, so the tree now holds its green, and `t_two`
/// has an entry with another landed fix. `t_two` is red from then on when `second_red`.
fn after_anothers_green(flag: &std::path::Path, second_red: bool) -> (W, TaskId) {
    let rerun = rerun_asked(flag);
    let w = world_rerun(TOML, &[("checks.sh", CHECKS_OK), ("rerun.sh", &rerun)]);
    let (one, two) = (landed_fix(&w, "one"), landed_fix(&w, "two"));
    base_entry(&w, "t_one", one);
    wait_for("t_one to be lifted", 240, || {
        mason_daemon::suites::resume_owed_reruns(&w.d);
        entry(&w, "t_one").is_none()
    });
    if second_red {
        std::fs::write(flag, "").unwrap();
    }
    base_entry(&w, "t_two", two);
    (w, two)
}

#[test]
fn a_rerun_of_one_test_is_not_answered_by_anothers_green_on_the_same_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (w, _) = after_anothers_green(&dir.path().join("red"), false);
    wait_for("t_two to be lifted by its own run", 240, || {
        mason_daemon::suites::resume_owed_reruns(&w.d);
        entry(&w, "t_two").is_none()
    });
}

#[test]
fn a_rerun_whose_own_test_fails_keeps_its_entry_after_anothers_green() {
    let dir = tempfile::tempdir().unwrap();
    let (w, two) = after_anothers_green(&dir.path().join("red"), true);
    wait_for("t_two to be reopened by its own run", 240, || {
        mason_daemon::suites::resume_owed_reruns(&w.d);
        entry(&w, "t_two").is_some_and(|e| e.fix_task != Some(two.0))
    });
}

#[test]
fn a_persons_quarantine_is_never_run_again_or_lifted() {
    let w = world_rerun(TOML, &[("checks.sh", CHECKS_OK)]);
    let landed = landed_fix(&w, "one");
    let canceled = canceled_fix(&w);
    for (test, fix) in [("t_one", landed), ("t_two", canceled)] {
        w.d.store
            .put_quarantine(
                "integration",
                test,
                "brian",
                now() + 86_400_000,
                &format!("task #{}", fix.0),
                now(),
            )
            .unwrap();
    }
    assert!(mason_daemon::suites::resume_owed_reruns(&w.d).is_empty());
    assert!(mason_daemon::suites::owed_reruns(&w.d).is_empty());
    mason_daemon::attention::alert_pass(&w.d);
    for test in ["t_one", "t_two"] {
        let e = entry(&w, test).expect("kept");
        assert_eq!((e.source.as_str(), e.fix_task), ("owner", None), "{e:?}");
    }
}
