// SPDX-License-Identifier: GPL-3.0-or-later

use crate::support::{self, lw::W, *};
use mason_core::TaskId;
use serde_json::{json, Value};
use std::time::Duration;

const CHECK: &str = r#"
# Hang until the fixture's tree goes away (the test ended) or the suite timeout kills this shell.
# Each pause is one second, so a child that outlives a kill holds the output pipe for a second,
# not ten minutes.
if [ -f hang ]; then
    while [ -f hang ]; do sleep 1; done
    exit 1
fi
echo '1..1'
if [ ! -e tests/batch.rs ] || grep -q '#\[ignore\]' tests/batch.rs; then
    echo 'ok 1 - batch'
    exit 0
fi
if [ ! -e repair ] && { [ -e bad ] || { [ -e left ] && [ -e right ]; }; }; then
    echo 'not ok 1 - batch'
    exit 1
fi
echo 'ok 1 - batch'
"#;

pub(crate) fn fixture(actions: Value, lint: bool, suite_times_out: bool) -> W {
    fixture_with(actions, lint, suite_times_out, "")
}

/// `fixture`, with `extra` landing.toml keys added at the top level.
pub(crate) fn fixture_with(actions: Value, lint: bool, suite_times_out: bool, extra: &str) -> W {
    fixture_of(actions, lint, suite_times_out, extra, false)
}

/// `rerun`: the integration suite can run named tests.
fn fixture_of(actions: Value, lint: bool, suite_times_out: bool, extra: &str, rerun: bool) -> W {
    let scratch = Scratch::new("true", json!({"turns": [actions]}));
    scratch.write_project("scratch", "true", "");
    let mut definition = String::from(
        r#"
schema = 1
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
parser = "tap"
min_tests = 1
level = "unit"
timeout = "4s"

[suite.lint]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lint-fix]
command = "echo repaired > repair"
parser = "tap"
min_tests = 1
level = "landing"
"#,
    );
    if !suite_times_out {
        definition = definition.replace("timeout = \"4s\"\n", "");
    }
    if rerun {
        definition = definition.replacen(
            "[suite.integration]\n",
            "[suite.integration]\nrerun = \"sh checks.sh {tests}\"\n",
            1,
        );
    }
    let mut landing = String::from(
        r#"
window = "60s"
max_size = 2
EXTRA
[[tier]]
name = "batch"
suites = ["integration"]
"#,
    );
    landing = landing.replace("EXTRA", extra);
    if lint {
        landing.push_str("\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n");
    }
    landing.push_str("\n[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\n");
    scratch.push_files(
        &[
            (".mason/mason.toml", &definition),
            (".mason/landing.toml", &landing),
            ("checks.sh", CHECK),
            (
                "tests/batch.rs",
                "#[test]\nfn batch() { assert_eq!(1, 1); }\n",
            ),
        ],
        "fix-forward fixture",
    );
    support::lw::retry_git(&scratch.repo, &["fetch", "-q", "origin"]);
    let d = scratch.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s: scratch, d }
}

pub(crate) fn agent(edit: &str) -> Value {
    json!([{"sh": format!(
        "{edit} && git add -A && git -c user.name=Fix -c user.email=fix@fixture commit -sm 'Repair the batch'"
    )}])
}

pub(crate) fn batch(w: &W) -> mason_store::BatchRow {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .into_iter()
        .last()
        .unwrap()
}

fn outcomes(w: &W) -> Vec<Value> {
    std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

pub(crate) fn pair(w: &W, first: &str) -> (TaskId, TaskId) {
    (
        w.task("first task", &[(first, "1")]),
        w.task("second task", &[("right", "2")]),
    )
}

pub(crate) fn both_landed(w: &W, a: TaskId, b: TaskId) {
    wait_for("both tasks and their batch to finish", 180, || {
        w.landed(a) && w.landed(b) && batch(w).finished_at.is_some()
    });
    let row = batch(w);
    let mut members: Vec<_> = row
        .landed
        .split(',')
        .map(|id| id.parse::<u64>().unwrap())
        .collect();
    members.sort_unstable();
    assert_eq!(members, [a.0, b.0]);
    assert!(w.d.store.batch_splits(row.id).unwrap().is_empty());
    let records = outcomes(w);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["outcome"], "fixed");
    let head = records[0]["detail"].as_str().unwrap();
    assert!(row.note.contains(head), "{}", row.note);
    assert_eq!(sh(&w.s.origin, &["rev-parse", "main"]).trim(), head);
    assert!(w.on_main("repair"));
}

#[test]
fn a_fix_session_can_run_the_failing_test() {
    let call = json!({"call": {"tool": "run_check",
        "args": {"name": "tests", "suite": "integration", "tests": ["batch"]}}});
    // The session commits its repair only when its context named the failing test and its error.
    let repair = "printf '%s' \"$FAKE_PROMPT\" | grep -qF 'integration::batch failed with:' \
                  && echo repaired > repair";
    let mut turn = vec![call.clone(), json!({"sh": repair}), call];
    turn.extend(
        agent("test -f repair")
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    let w = fixture_of(Value::Array(turn), false, false, "", true);
    let (a, b) = pair(&w, "left");
    both_landed(&w, a, b);
    let logs = w.s.data_dir.join("t").join("batches").join("1");
    let mut answers: Vec<_> = std::fs::read_dir(&logs)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "answer"))
        .collect();
    answers.sort();
    let answers: Vec<String> = answers
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect();
    assert_eq!(answers.len(), 2, "{answers:?}");
    // Before the repair the test is red, after it (not yet committed) green, each with the
    // run's own output.
    assert!(
        answers[0].starts_with("FAILED") && answers[0].contains("not ok 1 - batch"),
        "{answers:?}"
    );
    assert!(
        answers[1].starts_with("PASSED") && answers[1].contains("ok 1 - batch"),
        "{answers:?}"
    );
}

#[test]
fn union_lands_with_one_fix_commit_and_no_split() {
    let w = fixture(agent("echo repaired > repair"), false, false);
    let (a, b) = pair(&w, "left");
    both_landed(&w, a, b);
}

/// A repair the gate refuses ends the hunt (#3555): nothing is split, both members go back.
fn refused_ends_the_hunt(edit: &str, why: &str) {
    let w = fixture(agent(edit), false, false);
    let (a, b) = pair(&w, "left");
    // Nobody goes back at the refusal: the two are tested apart, and the second is red alone
    // on top of the first (#4325).
    wait_for("one to land and the other to go back", 180, || {
        w.landed(a) && w.sent_back(b).is_some() && batch(&w).finished_at.is_some()
    });
    assert!(w.sent_back(a).is_none());
    let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
    let row = rows.iter().min_by_key(|r| r.id).unwrap();
    assert_eq!(outcomes(&w).len(), 1);
    assert_eq!(outcomes(&w)[0]["outcome"], "refused by gate");
    assert!(row.note.contains(why), "{}", row.note);
    assert!(row.parked.is_empty(), "{row:?}");
    assert!(w.d.store.batch_splits(row.id).unwrap().is_empty());
    assert!(w.on_main("tests/batch.rs") && !w.on_main("repair") && !w.on_main("right"));
}

#[test]
fn weakening_the_test_in_a_red_union_is_refused_and_ends_the_hunt() {
    refused_ends_the_hunt("git rm tests/batch.rs", "removed");
}

fn check_fallback(edit: &str, outcome: &str, why: &str) {
    let w = fixture(agent(edit), false, false);
    let (bad, good) = pair(&w, "bad");
    wait_for(
        "bisect to send the culprit back and land the other member",
        180,
        || w.sent_back(bad).is_some() && w.landed(good) && batch(&w).finished_at.is_some(),
    );
    let row = batch(&w);
    assert_eq!(outcomes(&w).len(), 1);
    assert_eq!(outcomes(&w)[0]["outcome"], outcome);
    assert!(row.note.contains(why), "{}", row.note);
    assert!(!w.d.store.batch_splits(row.id).unwrap().is_empty());
    assert!(!w.on_main("repair") && !w.on_main("unrelated"));
}

#[test]
fn even_a_green_fix_cannot_touch_protected_paths() {
    refused_ends_the_hunt(
        "echo repaired > repair && echo '# comment' >> .mason/mason.toml",
        "protected path .mason/mason.toml",
    );
}

#[test]
fn a_fix_that_leaves_the_batch_red_is_discarded() {
    check_fallback(
        "echo unrelated > unrelated",
        "still red",
        "fix-forward still red",
    );
}

#[test]
fn timeout_without_a_named_test_skips_fix() {
    let w = fixture(agent("echo repaired > repair"), false, true);
    pair(&w, "hang");
    wait_for(
        "the batch to finish after rerunning the timeout",
        180,
        || {
            w.d.store
                .batches(Some("scratch"), 1)
                .unwrap()
                .first()
                .is_some_and(|b| b.finished_at.is_some())
        },
    );
    let row = batch(&w);
    assert!(row.note.contains("timed out twice"), "{}", row.note);
    assert!(outcomes(&w).is_empty());
    assert!(!std::path::PathBuf::from(format!("{}.argv", w.s.script.display())).exists());
}

#[test]
fn a_mechanical_lint_fix_does_not_start_the_agent() {
    let w = fixture(agent("exit 42"), true, false);
    let (a, b) = pair(&w, "left");
    both_landed(&w, a, b);
    assert!(!std::path::PathBuf::from(format!("{}.argv", w.s.script.display())).exists());
}
