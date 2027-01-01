// SPDX-License-Identifier: GPL-3.0-or-later

//! The red lane in the real landing loop: while a red fix waits or its batch runs, only red fixes
//! form batches; the other task says "waits: a red fix lands first", is left out of the plan, and
//! lands after. A batch of red fixes runs less than the full set and owes the rest as a debt,
//! unless a member has an owner testing override (a change to a protected or definition path is
//! covered by `redfix::tests`: a task that changes one is held for the owner before it lands).
//! A test added to the regression list keeps the run light and is run.
//! No timing assertions: each step waits for a state, and the red fix's suite is held at a gate file the test removes.

use crate::support;
use mason_core::*;
use mason_daemon::redfix;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"1s\"\nmax_size = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

/// Gives the task a body with the red-fix marker, as the routes that file a fix write it.
fn mark_red(w: &W, t: TaskId) {
    mark_red_suite(w, t, "integration");
}

fn mark_red_suite(w: &W, t: TaskId, suite: &str) {
    let task = w.d.world().unwrap().tasks.get(&t).cloned().unwrap();
    w.d.emit(EventKind::TrackerEdited {
        task: t,
        title: task.title.clone(),
        body: format!(
            "red\n{}\n",
            redfix::mark_line(&format!("{suite}@0123456789"))
        ),
        priority: task.priority,
    })
    .unwrap();
}

fn message_of(w: &W, t: TaskId) -> String {
    w.d.progress_of_task(t)
        .into_iter()
        .map(|p| p.message)
        .collect::<Vec<_>>()
        .join("|")
}

#[test]
fn a_red_fix_lands_first_in_a_batch_of_its_own_and_the_other_task_waits() {
    check_red_lane("");
}

#[test]
fn a_red_fix_keeps_its_lane_with_the_red_pause_off() {
    check_red_lane("red_pause_max_s = 0\n");
}

fn check_red_lane(extra: &str) {
    let dir = tempfile::tempdir().unwrap().keep();
    let gate = dir.join("gate");
    std::fs::write(&gate, "").unwrap();
    // The suite holds while the gate file is there, so the red fix's batch stays running.
    let checks = CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            "[ \"$n\" = integration ] && [ -n \"$(find . -name fix.txt -not -path './.git/*')\" ] && while [ -f '{}' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\necho \"1..1\"\n",
            gate.display(), owner = std::process::id()
        ),
        1,
    );
    let w = world_with(TOML, &|_| extra.into(), &[("checks.sh", &checks)]);
    assert_eq!(w.d.project(pid(&w)).unwrap().red_lane_max_s, 10_800);
    w.d.landing().set_draining(true);
    let other = w.task("other work", &[("o/other.txt", "1")]);
    let fix = w.task_with("the fix", &[("x/fix.txt", "1")], mark_red);
    wait_for("both to queue", 120, || {
        w.d.landing().queued(pid(&w)).len() == 2
    });
    w.d.landing().set_draining(false);
    w.d.poke();
    let batch_of = |t: TaskId| {
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .into_iter()
            .find(|b| b.tasks.split(',').any(|x| x == t.0.to_string()))
    };
    wait_for("the red fix's batch to run", 240, || {
        batch_of(fix).is_some_and(|b| b.finished_at.is_none())
    });
    assert_eq!(
        batch_of(fix).unwrap().tasks,
        fix.0.to_string(),
        "a batch of its own"
    );
    wait_for("the other task to say it waits", 120, || {
        message_of(&w, other).contains("waits: a red fix lands first")
    });
    assert!(batch_of(other).is_none(), "{:?}", batch_of(other));
    // The plan leaves the waiting task out: no group of it is planned while the fix runs.
    let planned: Vec<u64> = mason_daemon::landing::planned_groups(&w.d, pid(&w))
        .iter()
        .flat_map(|g| g.tasks.clone())
        .collect();
    assert!(!planned.contains(&other.0), "{planned:?}");
    std::fs::remove_file(&gate).unwrap();
    wait_for("both to land", 300, || w.landed(fix) && w.landed(other));
    assert!(w.on_main("x/fix.txt") && w.on_main("o/other.txt"));
}

/// The `[impact]` map and suites of `landing_client_lane.rs`.
const LANES: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[impact]
"crates/**" = ["cargo-workspace"]
"clients/swift/**" = ["swift-clients"]

[suite.cargo-workspace]
command = "sh checks.sh cargo-workspace"
parser = "tap"
min_tests = 1
level = "unit"

[suite.swift-clients]
command = "sh checks.sh swift-clients"
parser = "tap"
min_tests = 1
level = "unit"
"#;

#[test]
fn a_client_only_task_lands_while_a_rust_red_fix_batch_runs() {
    let dir = tempfile::tempdir().unwrap().keep();
    let gate = dir.join("gate");
    std::fs::write(&gate, "").unwrap();
    let checks = CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            "[ \"$n\" = cargo-workspace ] && [ -n \"$(find . -name fix.rs -not -path './.git/*')\" ] && while [ -f '{}' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\necho \"1..1\"\n",
            gate.display(), owner = std::process::id()
        ),
        1,
    );
    let toml = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\n\
                [[tier]]\nname = \"batch\"\nsuites = [\"cargo-workspace\", \"swift-clients\"]\n";
    let w = world(
        toml,
        &[("checks.sh", &checks), (".mason/mason.toml", LANES)],
    );
    w.d.landing().set_draining(true);
    let rust = w.task("rust", &[("crates/y/src/other.rs", "// y\n")]);
    let swift = w.task("swift", &[("clients/swift/App.swift", "// app\n")]);
    let fix = w.task_with("the fix", &[("crates/x/src/fix.rs", "// x\n")], |w, t| {
        mark_red_suite(w, t, "cargo-workspace")
    });
    wait_for("all to queue", 120, || {
        w.d.landing().queued(pid(&w)).len() == 3
    });
    w.d.landing().set_draining(false);
    w.d.poke();
    wait_for("the swift task to land", 300, || w.landed(swift));
    assert!(!w.landed(fix), "the fix is held at the gate");
    wait_for("the rust task to say it waits", 120, || {
        message_of(&w, rust).contains("waits: a red fix lands first")
    });
    assert!(!w.landed(rust));
    std::fs::remove_file(&gate).unwrap();
    wait_for("all to land", 300, || w.landed(fix) && w.landed(rust));
}

#[test]
fn a_red_fix_batch_runs_less_and_owes_the_rest() {
    let w = world(TOML, &[]);
    let fix = w.task_with("the fix", &[("x/fix.txt", "1")], mark_red);
    wait_for("the fix to land", 300, || w.landed(fix));
    let notes: String =
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .into_iter()
            .map(|b| b.note)
            .collect();
    assert!(
        notes.contains("red-fix batch: runs lint, the build"),
        "{notes}"
    );
    let debts = w.d.store.debts(Some(fix.0), false).unwrap();
    assert!(
        debts.iter().any(|d| d.reason.contains("red-fix batch")),
        "{debts:?}"
    );
}

#[test]
fn a_red_fix_with_an_owner_testing_override_runs_the_full_set() {
    let w = world(TOML, &[]);
    let fix = w.task_with("the fix", &[("x/fix.txt", "1")], |w, t| {
        mark_red(w, t);
        w.d.store
            .set_task_override(t.0, "testing.level", "medium", "owner", 1)
            .unwrap();
        w.d.store
            .set_task_override(t.0, "testing.override", "true", "owner", 1)
            .unwrap();
    });
    wait_for("the fix to land", 300, || w.landed(fix));
    let notes: String =
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .into_iter()
            .map(|b| b.note)
            .collect();
    assert!(
        notes.contains("red-fix batch: runs the full set"),
        "{notes}"
    );
    let debts = w.d.store.debts(Some(fix.0), false).unwrap();
    assert!(
        !debts.iter().any(|d| d.reason.contains("red-fix batch")),
        "{debts:?}"
    );
}

#[test]
fn a_red_fix_that_adds_its_test_to_the_regression_list_runs_light() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("list");
    // `regression` records the list it was run with.
    let checks = CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            "[ \"$n\" = regression ] && cat .mason/regression-tests.txt >> '{}'\necho \"1..1\"\n",
            log.display()
        ),
        1,
    );
    let definition = format!(
        "{}\n[suite.regression]\ncommand = \"sh checks.sh regression\"\nparser = \"tap\"\n\
         min_tests = 1\nlevel = \"unit\"\nkeep_on_skip = true\n",
        def()
    );
    let (list, added) = ("-p a --lib -- a_old\n", "-p a --lib -- a_new\n");
    let w = world(
        TOML,
        &[
            ("checks.sh", &checks),
            (".mason/mason.toml", &definition),
            (".mason/regression-tests.txt", list),
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
            ),
            ("crates/a/src/lib.rs", "fn a_old() {}\n"),
        ],
    );
    let both = format!("{list}{added}");
    let fix = w.task_with(
        "the fix",
        &[
            ("crates/a/src/lib.rs", "fn a_old() {}\nfn a_new() {}\n"),
            (".mason/regression-tests.txt", &both),
        ],
        mark_red,
    );
    // The list is protected, so the change waits for the owner before it lands.
    let owner = w.d.cfg.owner_names[0].clone();
    wait_for("the fix to be held for the owner", 120, || {
        mason_daemon::selfguard::approve(&w.d, fix, &owner).unwrap_or(false)
    });
    wait_for("the fix to land", 300, || w.landed(fix));
    let notes: String =
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .into_iter()
            .map(|b| b.note)
            .collect();
    assert!(
        notes.contains("red-fix batch: runs lint, the build"),
        "{notes}"
    );
    assert!(
        notes.contains("`.mason/regression-tests.txt` (only adds lines)"),
        "{notes}"
    );
    let ran = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(ran.contains(added), "{ran}\n{notes}");
    let debts = w.d.store.debts(Some(fix.0), false).unwrap();
    assert!(
        debts.iter().any(|d| d.reason.contains("red-fix batch")),
        "{debts:?}"
    );
}
