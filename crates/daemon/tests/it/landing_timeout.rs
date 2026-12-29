// SPDX-License-Identifier: GPL-3.0-or-later

//! s702 (decision 0695): a batch run killed at its time limit is not a red to bisect. It is
//! run once more; when it times out again nobody is blamed and its tasks wait in landing, held
//! by MASON (decision 4168). Only a test that was still running at both kills is searched for,
//! on its own. The cause cap does not run against that second run.
//!
//! The suite is a fake that blocks until it is killed, under a limit of a few seconds. Nothing
//! here asserts how long anything took.

use crate::support;
use mason_core::{Activity, State, TaskId, WaitReason};
use serde_json::json;
use std::time::Duration;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// The suite. `hang.always.integration` anywhere in the tree makes it block, naming the test
/// `hangs_forever` as libtest does after 60 s; `hang.nameless.integration` blocks with no test
/// named; `hang.once.integration` blocks the first time only (a marker outside the tree);
/// `hang.stuck.integration` blocks, naming nothing, while that marker exists.
fn check(marker: &str) -> String {
    format!(
        r#"#!/bin/sh
has() {{ [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }}
if has hang.always.integration; then
  echo "rerun asked for: $*"
  echo "test hangs_forever has been running for over 60 seconds"
  exec sleep 600
fi
if has hang.nameless.integration; then exec sleep 600; fi
if has hang.stuck.integration && [ -e "{marker}" ]; then exec sleep 600; fi
if has hang.once.integration && [ ! -e "{marker}" ]; then
  touch "{marker}"
  echo "test sometimes_slow has been running for over 60 seconds"
  exec sleep 600
fi
echo "rerun asked for: $*"
echo "1..1"
echo "ok 1 - integration"
"#
    )
}

fn timeout_world(marker: &str) -> W {
    timeout_world_of(&check(marker), "4s")
}

fn timeout_world_of(checks: &str, limit: &str) -> W {
    timeout_world_under(TOML, checks, limit)
}

fn timeout_world_under(landing: &str, checks: &str, limit: &str) -> W {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let definition = format!(
        r#"schema = 1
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

[suite.integration]
command = "sh checks.sh"
rerun = "sh checks.sh {{tests}}"
parser = "tap"
min_tests = 1
level = "unit"
timeout = "{limit}"
"#
    );
    s.push_files(
        &[
            (".mason/mason.toml", &definition),
            (".mason/landing.toml", landing),
            ("checks.sh", checks),
            ("shared.txt", "base\n"),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s, d }
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .collect()
}

/// Does `t` wait in its landing step on a hold MASON set?
fn held_by_mason(w: &W, t: TaskId) -> bool {
    let task = task_of(&w.d, t);
    task.state == State::Landing
        && matches!(&task.activity,
            Activity::Waiting(WaitReason::On(s))
                if s.starts_with("held from landing by MASON") && s.contains("timed out twice"))
}

fn lift_hold(w: &W, t: TaskId) {
    let owner = w.d.cfg.owner_names[0].clone();
    let (code, v) = crate::newproject::call(
        &w.d,
        "POST",
        &owner,
        &format!("/tasks/{}/hold", t.0),
        json!({"off": true}),
    );
    assert_eq!(code, 200, "{v}");
}

fn any_bisect_log(w: &W) -> bool {
    let b = w.d.store.batches(Some("scratch"), 10).unwrap();
    let Some(id) = b.iter().map(|b| b.id).min() else {
        return false;
    };
    let dir =
        w.d.cfg
            .task_dir(0)
            .parent()
            .unwrap()
            .join("batches")
            .join(id.to_string());
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .any(|e| e.file_name().to_string_lossy().contains("-bis"))
        })
        .unwrap_or(false)
}

#[test]
fn a_batch_that_times_out_once_lands_after_one_whole_rerun_and_no_bisect() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("hung-once");
    let w = timeout_world(marker.to_str().unwrap());
    let t1 = w.task("one", &[("x/hang.once.integration", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land", 240, || w.landed(t1) && w.landed(t2));
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    assert!(
        batch_notes(&w).iter().any(|n| n.contains("timed out once")),
        "{:?}",
        batch_notes(&w)
    );
    assert!(!any_bisect_log(&w));
}

#[test]
fn a_batch_that_times_out_twice_with_no_test_named_is_held_and_nobody_is_blamed() {
    let dir = tempfile::tempdir().unwrap();
    let stuck = dir.path().join("stuck");
    std::fs::write(&stuck, "").unwrap();
    let w = timeout_world(stuck.to_str().unwrap());
    let t1 = w.task("one", &[("x/hang.stuck.integration", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the batch to end", 240, || {
        batch_notes(&w)
            .iter()
            .any(|n| n.contains("timed out twice"))
    });
    assert!(!w.landed(t1) && !w.landed(t2));
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    assert!(!any_bisect_log(&w));
    assert!(
        w.d.landing()
            .attention()
            .iter()
            .any(|(_, _, text)| text.contains("timed out twice")),
        "{:?}",
        w.d.landing().attention()
    );
    wait_for("both to wait in landing on the hold", 60, || {
        held_by_mason(&w, t1) && held_by_mason(&w, t2)
    });
    // Held tasks join no batch: the one that was cut off twice stays the only one.
    assert_eq!(batch_notes(&w).len(), 1, "{:?}", batch_notes(&w));
    // Once the run can finish and the owner lifts the holds, they land on a run of their own.
    std::fs::remove_file(&stuck).unwrap();
    lift_hold(&w, t1);
    lift_hold(&w, t2);
    wait_for("both to land", 240, || w.landed(t1) && w.landed(t2));
}

#[test]
fn a_batch_that_times_out_twice_on_the_same_test_bisects_on_that_test_alone() {
    let dir = tempfile::tempdir().unwrap();
    let w = timeout_world(dir.path().join("unused").to_str().unwrap());
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/hang.always.integration", "1")]);
    let t3 = w.task("three", &[("x/three.txt", "3")]);
    wait_for("the innocent two to land", 300, || {
        w.landed(t1) && w.landed(t3)
    });
    wait_for("the task that hangs to go back", 60, || {
        w.sent_back(t2).is_some()
    });
    assert!(w.sent_back(t1).is_none() && w.sent_back(t3).is_none());
    assert!(!w.on_main("x/hang.always.integration"));
    assert!(
        batch_notes(&w)
            .iter()
            .any(|n| n.contains("timed out twice") && n.contains(&format!("#{}", t2.0))),
        "{:?}",
        batch_notes(&w)
    );
}

#[test]
fn a_one_member_batch_that_times_out_twice_with_no_shared_test_holds_the_member() {
    let dir = tempfile::tempdir().unwrap();
    let w = timeout_world(dir.path().join("unused").to_str().unwrap());
    let t1 = w.task("one", &[("x/hang.nameless.integration", "1")]);
    wait_for("the member to be held or sent back", 240, || {
        held_by_mason(&w, t1) || w.sent_back(t1).is_some()
    });
    assert!(w.sent_back(t1).is_none(), "{:?}", w.sent_back(t1));
    assert!(held_by_mason(&w, t1) && !w.landed(t1));
}

/// A lone task whose test hangs on the base too is not sent back: the base is read first.
#[test]
fn a_lone_task_cut_off_twice_on_a_test_that_hangs_on_the_base_too_is_not_sent_back() {
    let checks = "#!/bin/sh\necho 'test hangs_forever has been running for over 60 seconds'\nexec sleep 600\n";
    let w = timeout_world_of(checks, "4s");
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the batch to end", 240, || {
        w.sent_back(t1).is_some()
            || batch_notes(&w)
                .iter()
                .any(|n| n.contains("red on the base alone"))
    });
    assert!(w.sent_back(t1).is_none(), "{:?}", w.sent_back(t1));
    assert!(!w.landed(t1));
}

/// Scripts that never started are not tests running at the kill: the same ones left twice hold
/// the tasks, and nobody is searched for.
#[test]
fn scripts_left_unrun_twice_hold_the_tasks_and_blame_nobody() {
    let checks = "#!/bin/sh\necho 1..1\necho 'not ok 1 - s7 (not run: out of time; run the check again to continue)'\nexit 1\n";
    let w = timeout_world_of(checks, "60s");
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the tasks to be held or sent back", 240, || {
        (held_by_mason(&w, t1) && held_by_mason(&w, t2))
            || w.sent_back(t1).is_some()
            || w.sent_back(t2).is_some()
    });
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    assert!(!w.landed(t1) && !w.landed(t2));
}

/// The second run of a cut-off suite is not a search for a cause: the cap's time does not pass
/// while it runs, and when it is green the batch lands.
#[test]
fn the_cause_cap_does_not_run_against_the_rerun_of_a_cut_off_run() {
    let dir = tempfile::tempdir().unwrap();
    let [first, held, release] = ["first", "held", "release"].map(|n| dir.path().join(n));
    // The first run blocks until it is killed; the second waits for `release`, then passes.
    let checks = format!(
        r#"#!/bin/sh
if [ ! -e "{first}" ]; then touch "{first}"; exec sleep 600; fi
if [ ! -e "{release}" ]; then
  touch "{held}"
  while [ ! -e "{release}" ]; do sleep 0.1; done
fi
echo "1..1"
echo "ok 1 - integration"
"#,
        first = first.display(),
        held = held.display(),
        release = release.display()
    );
    let w = timeout_world_of(&checks, "30s");
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the second run to start", 240, || held.exists());
    // Past the default cap of 30 minutes.
    w.d.landing().advance_cause_clock(Duration::from_secs(3600));
    std::fs::write(&release, "").unwrap();
    wait_for("both to land or one to go back", 240, || {
        (w.landed(t1) && w.landed(t2)) || w.sent_back(t1).is_some() || w.sent_back(t2).is_some()
    });
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    // One batch, landed by that second run: nobody was divided into halves at the cap.
    wait_for("the batch to say how it ended", 60, || {
        batch_notes(&w)
            .iter()
            .any(|n| n.contains("was green on a rerun") || n.contains("on_red.cause_cap"))
    });
    let notes = batch_notes(&w);
    assert!(
        notes.len() == 1 && notes[0].contains("was green on a rerun"),
        "{notes:?}"
    );
}

/// A cut-off run is run again also where the ladder does not name `rerun-failed`.
#[test]
fn a_ladder_without_a_rerun_still_runs_a_cut_off_batch_again() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("hung-once");
    let landing = format!("{TOML}[on_red]\nladder = [\"bisect\"]\n");
    let w = timeout_world_under(&landing, &check(marker.to_str().unwrap()), "4s");
    let t1 = w.task("one", &[("x/hang.once.integration", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land or one to go back", 240, || {
        (w.landed(t1) && w.landed(t2)) || w.sent_back(t1).is_some() || w.sent_back(t2).is_some()
    });
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    assert!(w.landed(t1) && w.landed(t2));
}

/// A test that fails is a red also when the suite was cut off: its task goes back.
#[test]
fn a_cut_off_run_with_a_failing_test_is_still_a_red() {
    let checks = r#"#!/bin/sh
if [ -e x/bad.txt ]; then
  echo "1..1"; echo "not ok 1 - broken"
  [ -n "$1" ] && exit 1
  exec sleep 600
fi
echo "1..1"
echo "ok 1 - integration"
"#;
    let w = timeout_world_of(checks, "4s");
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/bad.txt", "2")]);
    wait_for("the failing task to go back", 300, || {
        w.sent_back(t2).is_some()
    });
    wait_for("the other to land", 240, || w.landed(t1));
    assert!(w.sent_back(t1).is_none());
    assert!(!w.landed(t2));
}

/// The split after a second kill stops at `on_red.cause_cap` like every other search: the probe
/// the cap cuts off proves nothing, so no task goes back as the one that breaks it.
#[test]
fn a_split_after_a_second_kill_that_meets_the_cause_cap_blames_nobody_as_proven() {
    let dir = tempfile::tempdir().unwrap();
    let held = dir.path().join("held");
    // Both tasks together hang until the kill; either of them alone says so in `held` and hangs.
    let checks = format!(
        r#"#!/bin/sh
if [ -e x/one.txt ] || [ -e x/two.txt ]; then
  if [ ! -e x/one.txt ] || [ ! -e x/two.txt ]; then touch "{}"; fi
  echo "test hangs_forever has been running for over 60 seconds"
  exec sleep 600
fi
echo "1..1"
echo "ok 1 - integration"
"#,
        held.display()
    );
    let w = timeout_world_of(&checks, "15s");
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the split to run one task alone", 240, || held.exists());
    // Past the default cap of 30 minutes, while that probe hangs.
    w.d.landing().advance_cause_clock(Duration::from_secs(3600));
    // Nobody goes back at the cap: the two are tested apart, and each then hangs alone.
    wait_for("both to go back", 240, || {
        w.sent_back(t1).is_some() && w.sent_back(t2).is_some()
    });
    let notes = batch_notes(&w);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("on_red.cause_cap") && n.contains("nobody is sent back")),
        "{notes:?}"
    );
    for t in [t1, t2] {
        let why = w.sent_back(t).unwrap();
        assert!(why.contains("integration"), "{why}");
    }
    assert!(!w.landed(t1) && !w.landed(t2));
    assert!(
        !notes.iter().any(|n| n.contains("reproduces it alone")),
        "{notes:?}"
    );
}

/// Blocks on every tree with `x/one.txt`; with `once` in the marker's name, only the first time.
/// The marker says that it has blocked.
fn cut_off(marker: &std::path::Path) -> String {
    format!(
        r#"#!/bin/sh
if [ -e x/one.txt ]; then
  case "{m}" in
    *once) if [ ! -e "{m}" ]; then touch "{m}"; exec sleep 600; fi ;;
    *) touch "{m}"; exec sleep 600 ;;
  esac
fi
echo "1..1"
echo "ok 1 - integration"
"#,
        m = marker.display()
    )
}

/// Red on every tree, the base's too.
const RED_ON_BASE: &str = "#!/bin/sh\necho 1..1\necho 'not ok 1 - base_broken'\nexit 1\n";

const GREEN: &str = "#!/bin/sh\necho 1..1\necho 'ok 1 - other'\n";

/// Two batch suites, `integration` (`checks.sh`) and `other` (`other.sh`), and a lint that is
/// red naming `bad` wherever that file is.
fn two_suite_world(checks: &str, other: &str, limit: &str) -> W {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let definition = format!(
        r#"schema = 1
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

[suite.integration]
command = "sh checks.sh"
rerun = "sh checks.sh {{tests}}"
parser = "tap"
min_tests = 1
level = "unit"
timeout = "{limit}"

[suite.other]
command = "sh other.sh"
rerun = "sh other.sh {{tests}}"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lint]
command = "sh lint.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#
    );
    let landing = "window = \"5s\"\nmax_size = 2\n\
        [[tier]]\nname = \"batch\"\nsuites = [\"integration\", \"other\"]\n\
        [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";
    let lint = "echo 1..1\nif [ -e bad ]; then echo 'bad: lint error'; echo 'not ok 1 - lint'; exit 1; fi\necho 'ok 1 - lint'\n";
    s.push_files(
        &[
            (".mason/mason.toml", &definition),
            (".mason/landing.toml", landing),
            ("checks.sh", checks),
            ("other.sh", other),
            ("lint.sh", lint),
            ("shared.txt", "base\n"),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s, d }
}

/// The batch goes red on lint first, which starts the cause cap's clock and sends `bad` back.
/// While the lone member's suite hangs in the next round, the clock passes the cap.
fn past_the_cap_after_a_lint_red(marker: &std::path::Path, other: &str) -> (W, TaskId, TaskId) {
    let w = two_suite_world(&cut_off(marker), other, "15s");
    let bad = w.task("bad", &[("bad", "1")]);
    let one = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the next round's suite to hang", 240, || marker.exists());
    w.d.landing().advance_cause_clock(Duration::from_secs(3600));
    (w, bad, one)
}

/// The lint red's author goes back once the round after it has not shown the same error.
fn the_lint_author_goes_back(w: &W, bad: TaskId) {
    wait_for("the lint red's author to go back", 120, || {
        w.sent_back(bad).is_some()
    });
}

fn lands_and_is_not_sent_back(w: &W, t: TaskId) {
    wait_for("the member to land or go back", 240, || {
        w.landed(t) || w.sent_back(t).is_some()
    });
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
}

fn is_held_and_not_sent_back(w: &W, t: TaskId) {
    wait_for("the member to be held or sent back", 240, || {
        held_by_mason(w, t) || w.sent_back(t).is_some()
    });
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
    assert!(!w.landed(t));
}

/// Batch #2769: the cap, run out since an earlier red, does not undo a green rerun.
#[test]
fn a_green_rerun_of_a_cut_off_suite_lands_the_member_past_the_cause_cap() {
    let dir = tempfile::tempdir().unwrap();
    let (w, bad, one) = past_the_cap_after_a_lint_red(&dir.path().join("once"), GREEN);
    lands_and_is_not_sent_back(&w, one);
    the_lint_author_goes_back(&w, bad);
}

#[test]
fn a_cut_off_suite_beside_one_red_on_the_base_lands_after_a_green_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let (w, bad, one) = past_the_cap_after_a_lint_red(&dir.path().join("once"), RED_ON_BASE);
    lands_and_is_not_sent_back(&w, one);
    the_lint_author_goes_back(&w, bad);
}

#[test]
fn past_the_cause_cap_a_member_with_only_cut_off_runs_is_held_not_charged() {
    let dir = tempfile::tempdir().unwrap();
    let (w, bad, one) = past_the_cap_after_a_lint_red(&dir.path().join("always"), GREEN);
    is_held_and_not_sent_back(&w, one);
    the_lint_author_goes_back(&w, bad);
}

/// The failing test passes on the rerun; what is left is the cut-off suite alone.
#[test]
fn a_failure_gone_on_the_rerun_leaves_a_cut_off_suite_that_blames_nobody() {
    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    // Red through the whole first whole run and its reruns by name, green from the next.
    let other = format!(
        r#"#!/bin/sh
if [ -e x/one.txt ]; then
  if [ -z "$1" ]; then echo x >>"{r}"; fi
  if [ "$(grep -c x "{r}")" -le 1 ]; then echo 1..1; echo 'not ok 1 - red_once'; exit 1; fi
fi
echo 1..1
echo 'ok 1 - red_once'
"#,
        r = runs.display()
    );
    let w = two_suite_world(&cut_off(&dir.path().join("always")), &other, "4s");
    w.task("bad", &[("bad", "1")]);
    let one = w.task("one", &[("x/one.txt", "1")]);
    is_held_and_not_sent_back(&w, one);
}

#[test]
fn a_failing_test_beside_a_cut_off_suite_still_sends_the_member_back() {
    let dir = tempfile::tempdir().unwrap();
    let other = "#!/bin/sh\necho 1..1\nif [ -e x/one.txt ]; then echo 'not ok 1 - broken'; exit 1; fi\necho 'ok 1 - broken'\n";
    let w = two_suite_world(&cut_off(&dir.path().join("always")), other, "4s");
    w.task("bad", &[("bad", "1")]);
    let one = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the member to be held or sent back", 240, || {
        held_by_mason(&w, one) || w.sent_back(one).is_some()
    });
    assert!(w.sent_back(one).is_some() && !w.landed(one));
}
