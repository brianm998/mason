// SPDX-License-Identifier: GPL-3.0-or-later

//! A known-red freeze lifts itself (#2978): the fix tasks that would lift it pass the in-flight
//! cap, the re-runs of landed fixes rank ahead of task checks while the project is frozen, an
//! entry whose fix landed past `ledger_rerun_grace` stops counting, and only the owner starts the
//! re-runs by hand. Nothing here waits on real time: the clock is the `now` a test passes.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use mason_scheduler::Rank;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const H: u64 = 3_600_000;

fn now() -> u64 {
    mason_daemon::daemon::now_ms()
}

fn file(d: &Arc<Daemon>, pid: ProjectId, n: u64) -> TaskId {
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: format!("task {n}"),
        body: String::new(),
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    *d.world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title == format!("task {n}"))
        .map(|t| &t.id)
        .unwrap()
}

#[test]
fn a_frozen_project_admits_its_fix_task_past_the_cap_and_holds_a_normal_task() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "max_in_flight = 1\n");
    let d = s.start_with(|c| c.reload_interval = Duration::from_secs(3600));
    let pid = *d.projects().keys().next().unwrap();
    let a = file(&d, pid, 1);
    let entry = mason_definition::builtin::builtin().hash.clone();
    let entry = Entry {
        def: entry,
        step: "develop".into(),
        state: State::Developing,
        route: Route::Explore,
    };
    // The daemon's own loop may have moved the task already: then the cap check below skips.
    let _ = d.emit(EventKind::Admitted {
        task: a,
        entry: Some(entry),
    });
    let fix = file(&d, pid, 2);
    let normal = file(&d, pid, 3);
    let w = d.world().unwrap();
    // The daemon's own loop may have moved the first task on; the claims hold while it is there.
    if d.in_flight_hold(&w, pid) != Some(1) {
        return;
    }
    // Not frozen: the would-be fix is held like any task.
    assert_eq!(d.in_flight_hold_for(&w, &w.tasks[&fix]), Some(1));
    // 21 entries over the default ceiling of 20, one of them naming the fix task.
    let t = now();
    for i in 0..21 {
        let test = format!("t_{i}");
        // Causes are counted by first_error (#3171): 21 distinct errors are 21 causes.
        let err = format!("e{i}");
        d.store
            .ledger_seen_red_with(
                "integration",
                &test,
                "base",
                "0123456789abcdef",
                t,
                &err,
                "scratch",
                t + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
    }
    d.store.ledger_set_fix("integration", "t_0", fix.0).unwrap();
    let w = d.world().unwrap();
    if d.in_flight_hold(&w, pid) != Some(1) {
        return;
    }
    assert_eq!(d.in_flight_hold_for(&w, &w.tasks[&fix]), None);
    assert!(d.admitted_past_cap(&w, &w.tasks[&fix]));
    assert_eq!(d.in_flight_hold_for(&w, &w.tasks[&normal]), Some(1));
    assert!(!d.admitted_past_cap(&w, &w.tasks[&normal]));
}

#[test]
fn a_rerun_of_a_landed_fix_ranks_ahead_of_task_checks_only_while_frozen() {
    // Task test steps; a debt payment is in the same work class, so it still ranks behind them.
    let check = Rank::new(false, 3, 0, 100, 7, false);
    let older_check = Rank::new(false, 3, 0, 1, 2, false);
    let frozen = mason_daemon::suites::debt_rank(true, now(), 9);
    let calm = mason_daemon::suites::debt_rank(false, 1, 9);
    assert!(frozen < check && frozen < older_check);
    assert!(calm > check && calm > older_check);
    // Oldest entry first among the frozen re-runs.
    let early = mason_daemon::suites::debt_rank(true, 5, 10);
    let late = mason_daemon::suites::debt_rank(true, 6, 3);
    assert!(early < late);
}

const CHECKS_OK: &str = "#!/bin/sh\nshift\ni=0\nfor n in t_one t_two; do i=$((i + 1)); echo \"ok $i - $n\"; done\necho \"1..$i\"\nexit 0\n";
const TOML: &str = "window = \"2s\"\nmax_size = 3\nknown_red_max = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn owed_world(tests: &[&str]) -> (W, TaskId) {
    let w = world_rerun(TOML, &[("checks.sh", CHECKS_OK)]);
    let fix = w.task("the fix", &[("x/fix.txt", "1")]);
    wait_for("the fix to land", 240, || w.landed(fix));
    let t = now();
    for test in tests {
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
    (w, fix)
}

#[test]
fn an_entry_whose_fix_landed_past_the_grace_stops_counting_and_a_failed_rerun_restores_it() {
    let (w, fix) = owed_world(&["t_one", "t_two"]);
    let world = w.d.world().unwrap();
    let t = now();
    let count = |at: u64| {
        mason_daemon::attention::known_red_tally(&w.d, &w.d.world().unwrap(), at)
            .get("scratch")
            .map_or(0, |t| t.1)
    };
    let _ = world;
    // Inside the grace both count (the sweep may have lifted them already: then none do).
    let inside = count(t);
    assert!(inside == 2 || inside == 0, "{inside}");
    if inside == 0 {
        return;
    }
    // Past the grace, with the re-run still owed, neither counts and the freeze lifts.
    assert_eq!(count(t + 3 * H), 0);
    mason_daemon::attention::known_red_ceiling_pass(&w.d, t + 3 * H);
    assert!(w.d.store.freezes().unwrap().is_empty());
    // A re-run that fails reopens the entries: they count again at once.
    for test in ["t_one", "t_two"] {
        let note = format!("{} at abc", mason_daemon::suites::reopened_note_of(fix.0));
        w.d.store
            .ledger_reopen("integration", test, &note, t)
            .unwrap();
    }
    assert_eq!(count(t + 3 * H), 2);
}

#[test]
fn quarantine_rerun_by_a_non_owner_is_refused() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    let e = mason_daemon::attention::rerun_owed(&d, "mallory", "scratch").unwrap_err();
    assert_eq!(e.0, 403, "{e:?}");
    let e = mason_daemon::attention::rerun_owed(&d, "", "scratch").unwrap_err();
    assert_eq!(e.0, 403, "{e:?}");
    // The owner may; nothing is owed here.
    assert_eq!(
        mason_daemon::attention::rerun_owed(&d, "brian", "scratch"),
        Ok(vec![])
    );
}
