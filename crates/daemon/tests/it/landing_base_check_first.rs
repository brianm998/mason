// SPDX-License-Identifier: GPL-3.0-or-later

//! #3568: a red that reproduced and is not in the known-red ledger is run at the batch's base
//! before the cause is searched for. Red there the same way: ledgered, one fix task, excused.
//! Green there: the batch's, and only then is its cause searched for.
//!
//! The suite is a fake that logs what tree each run saw. `x/bad.red` in a member's tree makes
//! the whole run and the rerun alone red. At the base, the first run (the verify run's own base
//! reading) passes, so the base check that follows is the one under test. Nothing here asserts
//! how long anything took.

use crate::support;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::lw::*;
use support::*;

fn landing(ladder: &str) -> String {
    format!(
        "window = \"2s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n[on_red]\nladder = [\"{ladder}\"]\n"
    )
}

const DEFINITION: &str = r#"schema = 1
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
rerun = "sh checks.sh {tests}"
parser = "tap"
min_tests = 1
level = "unit"
"#;

/// Logs `base`, `all` (both members) or `part` for each run.
fn checks(state: &Path, red_at_base: bool) -> String {
    format!(
        r#"#!/bin/sh
state="{state}"
if [ -n "$MASON_RUN_ALONE" ] && [ -f "$state/alone-red" ]; then
  echo "1..1"; echo "not ok 1 - known_red"; exit 1
fi
if [ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ]; then
  echo base >> "$state/runs"
  if [ {red_at_base} = 1 ] && [ "$(grep -c '^base$' "$state/runs")" -gt 1 ]; then
    echo "1..1"; echo "not ok 1 - known_red"; exit 1
  fi
  echo "1..1"; echo "ok 1 - known_red"; exit 0
fi
if [ -f x/bad.red ] && [ -f x/two.txt ]; then echo all >> "$state/runs"; else echo part >> "$state/runs"; fi
if [ -f x/bad.red ]; then echo "1..1"; echo "not ok 1 - known_red"; exit 1; fi
echo "1..1"
echo "ok 1 - known_red"
"#,
        state = state.display(),
        red_at_base = u8::from(red_at_base),
    )
}

pub(crate) struct Fx {
    pub(crate) w: W,
    state: tempfile::TempDir,
}

pub(crate) fn fx(red_at_base: bool) -> Fx {
    fx_with(red_at_base, "bisect")
}

fn fx_with(red_at_base: bool, ladder: &str) -> Fx {
    let state = tempfile::tempdir().unwrap();
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let checks = checks(state.path(), red_at_base);
    let landing = landing(ladder);
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            (".mason/landing.toml", &landing),
            ("checks.sh", &checks),
            ("shared.txt", "base\n"),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    Fx {
        w: W { s, d },
        state,
    }
}

impl Fx {
    /// From now on `known_red` fails when run alone too (#4448).
    pub(crate) fn fail_alone(&self) {
        std::fs::write(self.state.path().join("alone-red"), "").unwrap();
    }

    pub(crate) fn runs(&self) -> Vec<String> {
        let path: PathBuf = self.state.path().join("runs");
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// `(base, outcome)` of every report of `known_red`.
    pub(crate) fn reported(&self) -> Vec<(String, String)> {
        let store = &self.w.d.store;
        store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .flat_map(|b| store.batch_red_tests(b.id).unwrap())
            .map(|row| {
                let v: Value = serde_json::from_str(&row).unwrap();
                let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
                (s("base"), s("outcome"))
            })
            .collect()
    }

    pub(crate) fn fix_tasks(&self) -> usize {
        self.w
            .d
            .world()
            .unwrap()
            .tasks
            .values()
            .filter(|t| t.title.starts_with("known_red fails on "))
            .count()
    }
}

/// Two members, one of which makes `known_red` fail; both settled when this returns.
pub(crate) fn red_batch(f: &Fx, red_at_base: bool) {
    let bad = f.w.task("bad", &[("x/bad.red", "1")]);
    let two = f.w.task("two", &[("x/two.txt", "2")]);
    if red_at_base {
        wait_for("both to land", 240, || f.w.landed(bad) && f.w.landed(two));
        assert!(f.w.sent_back(bad).is_none() && f.w.sent_back(two).is_none());
    } else {
        wait_for(
            "the good one to land and the bad one to go back",
            240,
            || f.w.landed(two) && f.w.sent_back(bad).is_some(),
        );
    }
}

#[test]
fn an_unexplained_red_is_run_at_the_base_before_the_cause_hunt() {
    // A ladder whose one rung the triage already made: the search runs nothing, so every base
    // run seen is the verify run's own reading or the check under test.
    let f = fx_with(false, "rerun-failed");
    let bad = f.w.task("bad", &[("x/bad.red", "1")]);
    let two = f.w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to go back", 240, || {
        f.w.sent_back(bad).is_some() && f.w.sent_back(two).is_some()
    });
    let runs = f.runs();
    let base = runs.iter().filter(|r| *r == "base").count();
    assert_eq!(base, 2, "{runs:?}");
}

#[test]
fn red_at_the_base_is_ledgered_and_excused_with_one_fix_task() {
    let f = fx(true);
    red_batch(&f, true);
    let row =
        f.w.d
            .store
            .ledger()
            .unwrap()
            .into_iter()
            .find(|r| r.suite == "integration" && r.test == "known_red")
            .expect("a ledger entry");
    assert_eq!(row.source, "base");
    assert!(
        !row.first_base.is_empty() && row.fix_task.is_some(),
        "{row:?}"
    );
    assert_eq!(f.fix_tasks(), 1);
    assert!(
        f.reported()
            .contains(&("red".to_string(), "excused".to_string())),
        "{:?}",
        f.reported()
    );
    assert!(!f.runs().iter().any(|r| r == "part"), "{:?}", f.runs());
}

#[test]
fn green_at_the_base_starts_the_cause_hunt() {
    let f = fx(false);
    red_batch(&f, false);
    assert!(f.runs().iter().any(|r| r == "part"), "{:?}", f.runs());
    assert!(
        f.reported().iter().any(|(base, _)| base == "green"),
        "{:?}",
        f.reported()
    );
    // The member is told before the batch writes its closing note.
    wait_for("the batch note to say the base was green", 240, || {
        f.w.d
            .store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .any(|b| b.note.contains("base: green for known_red"))
    });
    assert!(f.w.d.store.ledger().unwrap().is_empty());
    assert_eq!(f.fix_tasks(), 0);
}

#[test]
fn a_second_batch_reads_the_first_batchs_base_answer_without_running_it() {
    let f = fx(true);
    red_batch(&f, true);
    // The base now holds `x/bad.red`, so the next batch is red on the same test.
    let base_runs = f.runs().iter().filter(|r| *r == "base").count();
    let three = f.w.task("three", &[("x/three.txt", "3")]);
    let four = f.w.task("four", &[("x/four.txt", "4")]);
    wait_for("the second batch to land", 240, || {
        f.w.landed(three) && f.w.landed(four)
    });
    let after = f.runs().iter().filter(|r| *r == "base").count();
    assert_eq!(after, base_runs, "{:?}", f.runs());
    assert_eq!(f.fix_tasks(), 1);
}
