// SPDX-License-Identifier: GPL-3.0-or-later

//! The fix rung counts successful repairs against `on_red.fix_attempts`; a failed attempt
//! (refused by the gate, no change, timed out, session failed, still red) is held against the red
//! it tried to repair, and against `on_red.fix_failures`, and never against the success budget.

use crate::support::{self, lw::W, *};
use mason_core::TaskId;
use serde_json::{json, Value};
use std::time::Duration;

/// Red while `bad1` is there, or while `left` and `right` are, until a repair is made.
const FIRST: &str = r#"
echo '1..1'
if [ ! -e repair ] && { [ -e bad1 ] || { [ -e left ] && [ -e right ]; }; }; then
    echo 'not ok 1 - first'
    exit 1
fi
if [ -f scripts/exit/new.sh ] && grep -q bad scripts/exit/new.sh; then
    echo 'not ok 1 - first'
    exit 1
fi
if grep -q bad scripts/exit/old.sh; then
    echo 'not ok 1 - first'
    exit 1
fi
echo 'ok 1 - first'
"#;

/// Red while `bad2` is there and `bad1` is not: a red that only shows once `bad1`'s task has gone.
const SECOND: &str = r#"
echo '1..1'
if [ ! -e repair ] && [ -e bad2 ] && [ ! -e bad1 ]; then
    echo 'not ok 1 - second'
    exit 1
fi
echo 'ok 1 - second'
"#;

pub(super) fn fixture(turns: Vec<Value>, on_red: &str) -> W {
    let scratch = Scratch::new("true", json!({"turns": turns}));
    scratch.write_project("scratch", "true", "");
    let definition = r#"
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
max_rounds = 5

[suite.first]
command = "sh first.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.second]
command = "sh second.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    // Every test here queues two tasks: the batch is full, and forms, when the second arrives.
    let landing = format!(
        "window = \"60s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"first\", \"second\"]\n\n[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\n{on_red}\n"
    );
    scratch.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", &landing),
            ("first.sh", FIRST),
            ("second.sh", SECOND),
            ("scripts/exit/old.sh", "ok\n"),
            (
                "tests/batch.rs",
                "#[test]\nfn batch() { assert_eq!(1, 1); }\n",
            ),
        ],
        "fix budget fixture",
    );
    support::lw::retry_git(&scratch.repo, &["fetch", "-q", "origin"]);
    let d = scratch.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s: scratch, d }
}

/// A session that edits and commits.
fn agent(edit: &str) -> Value {
    json!([{"sh": format!(
        "{edit} && git add -A && git -c user.name=Fix -c user.email=fix@fixture commit -sm 'Repair the batch'"
    )}])
}

/// The gate refuses a commit that deletes a test.
fn refused() -> Value {
    agent("git rm tests/batch.rs")
}

fn repairs() -> Value {
    agent("echo repaired > repair")
}

pub(super) fn batch(w: &W) -> mason_store::BatchRow {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .into_iter()
        .rfind(|b| b.finished_at.is_some())
        .or_else(|| w.d.store.batches(Some("scratch"), 20).unwrap().pop())
        .unwrap()
}

pub(super) fn outcomes(w: &W) -> Vec<Value> {
    std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn log_dir(w: &W) -> std::path::PathBuf {
    w.s.data_dir.join("t").join("batches").join("1")
}

/// Waits for a finished batch that holds every one of `tasks`: a first batch that formed with
/// only one of them says nothing about the others.
pub(super) fn finished(w: &W, tasks: &[TaskId]) {
    wait_for("the batch with both tasks to finish", 240, || {
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .iter()
            .any(|b| {
                b.finished_at.is_some()
                    && tasks
                        .iter()
                        .all(|t| b.tasks.split(',').any(|x| x.trim() == t.0.to_string()))
            })
    });
}

fn assert_all_outcomes(w: &W, expected: &[&str]) {
    let got: Vec<String> = outcomes(w)
        .iter()
        .map(|r| r["outcome"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(got, expected, "{:?}", outcomes(w));
}

/// What an earlier attempt of this batch left in its log directory, as a reopened batch finds it.
fn seed_failure(w: &W, outcome: &str, signature: &str) {
    std::fs::create_dir_all(log_dir(w)).unwrap();
    std::fs::write(
        log_dir(w).join("fix-failures"),
        format!("{outcome}\t{signature}\n"),
    )
    .unwrap();
}

#[test]
fn a_failed_attempt_does_not_use_the_success_budget() {
    // fix_attempts = 1. The refusal is remembered against its red and nothing else.
    let w = fixture(vec![refused(), repairs()], "fix_attempts = 1");
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    finished(&w, &[a, b]);
    assert_all_outcomes(&w, &["refused by gate"]);
    assert!(!log_dir(&w).join("fix-attempt-1").exists());
    let remembered = std::fs::read_to_string(log_dir(&w).join("fix-failures")).unwrap();
    assert!(remembered.starts_with("refused by gate\t"), "{remembered}");
    let note = batch(&w).note;
    assert!(
        note.contains("counted against fix_failures, 1 of 3, not against fix_attempts"),
        "{note}"
    );
}

#[test]
fn a_later_different_red_still_gets_an_attempt_after_a_failure() {
    // One attempt failed earlier in this batch, on another red; fix_attempts = 1 is untouched.
    let w = fixture(vec![repairs()], "fix_attempts = 1");
    seed_failure(&w, "refused by gate", "contract-server");
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    assert_all_outcomes(&w, &["fixed"]);
    let note = batch(&w).note;
    assert!(
        note.contains("counted against fix_attempts, 1 of 1"),
        "{note}"
    );
    assert!(log_dir(&w).join("fix-attempt-1").exists());
}

#[test]
fn the_same_red_is_not_retried_after_a_failed_attempt() {
    // The first run learns how this red is written down.
    let w = fixture(vec![refused()], "");
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    finished(&w, &[a, b]);
    let remembered = std::fs::read_to_string(log_dir(&w).join("fix-failures")).unwrap();
    let signature = remembered
        .lines()
        .next()
        .and_then(|l| l.split_once('\t'))
        .unwrap()
        .1
        .to_string();
    assert!(signature.contains("first"), "{signature}");
    drop(w);

    // A reopened batch has it in its log directory: the same red is not tried again.
    let w = fixture(vec![repairs()], "");
    seed_failure(&w, "refused by gate", &signature);
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    finished(&w, &[a, b]);
    assert!(outcomes(&w).is_empty());
    // A session may still run (the ladder can go on to bisect); it must not be a repair.
    assert_eq!(
        std::fs::read_to_string(log_dir(&w).join("fix-failures"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(!log_dir(&w).join("fix-inflight").exists());
    let note = batch(&w).note;
    assert!(
        note.contains("an attempt already failed on this red"),
        "{note}"
    );
    assert!(!w.on_main("repair"));
}

#[test]
fn fix_failures_caps_failed_attempts_in_a_batch() {
    let w = fixture(vec![repairs()], "fix_failures = 1");
    seed_failure(&w, "timed out", "contract-server");
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    finished(&w, &[a, b]);
    // The red differs from the one that failed, but the one failure allowed is spent.
    assert!(outcomes(&w).is_empty());
    // A session may still run (the ladder can go on to bisect); it must not be a repair.
    assert_eq!(
        std::fs::read_to_string(log_dir(&w).join("fix-failures"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(!log_dir(&w).join("fix-inflight").exists());
    let note = batch(&w).note;
    assert!(note.contains("the fix_failures cap"), "{note}");
    assert!(!w.on_main("repair"));
}

/// With no host left to run the red suite, no fix session starts and no budget is used. The
/// suite makes this Mac coordinator-only, with no node and no GitHub, as it goes red. It is the
/// lint tier, so that verification ends at the red with nothing more to run.
#[test]
fn no_host_for_tests_starts_no_fix_and_charges_none() {
    let scratch = Scratch::new("true", json!({"turns": [repairs()]}));
    scratch.write_project("scratch", "true", "");
    let definition = r#"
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
max_rounds = 1

[suite.first]
command = "sh first.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.second]
command = "echo 1..1; echo ok 1 - second"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let check = format!(
        "echo '1..1'\n\
         if [ -e left ] && [ -e right ]; then\n\
         printf '[nodes]\\nenabled = true\\ncoordinator_only = true\\n' > '{}'\n\
         echo 'not ok 1 - first'\n\
         exit 1\n\
         fi\n\
         echo 'ok 1 - first'\n",
        scratch.config_dir.join("daemon.toml").display()
    );
    scratch.push_files(
        &[
            (".mason/mason.toml", definition),
            (
                ".mason/landing.toml",
                "window = \"60s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\n\
                 suites = [\"second\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"first\"]\n\n\
                 [on_red]\nladder = [\"fix\"]\n",
            ),
            ("first.sh", &check),
        ],
        "no test host fixture",
    );
    support::lw::retry_git(&scratch.repo, &["fetch", "-q", "origin"]);
    let d = scratch.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let w = W { s: scratch, d };
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    finished(&w, &[a, b]);
    let note = batch(&w).note;
    assert!(
        note.contains("fix-forward skipped (no host can run first)"),
        "{note}"
    );
    assert!(outcomes(&w).is_empty());
    for left in ["fix-attempt-1", "fix-failures", "fix-inflight"] {
        assert!(!log_dir(&w).join(left).exists(), "{left}");
    }
    assert!(!w.on_main("repair"));
}

#[test]
fn a_successful_repair_counts_against_fix_attempts() {
    let w = fixture(vec![repairs()], "");
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    assert_all_outcomes(&w, &["fixed"]);
    let note = batch(&w).note;
    assert!(
        note.contains("counted against fix_attempts, 1 of 3"),
        "{note}"
    );
    assert!(log_dir(&w).join("fix-attempt-1").exists());
    assert!(!log_dir(&w).join("fix-failures").exists());
}

#[test]
fn repairs_stop_at_fix_attempts_and_continue_below_it() {
    // A reopened batch finds the markers of its successful repairs. One of one: no attempt.
    let w = fixture(vec![repairs()], "fix_attempts = 1");
    std::fs::create_dir_all(log_dir(&w)).unwrap();
    std::fs::write(log_dir(&w).join("fix-attempt-1"), "first").unwrap();
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    finished(&w, &[a, b]);
    assert!(outcomes(&w).is_empty());
    assert!(!log_dir(&w).join("fix-attempt-2").exists());
    assert!(!w.landed(a) || !w.landed(b) || !w.on_main("repair"));
    drop(w);

    // One of two: the next repair is made and counted.
    let w = fixture(vec![repairs()], "fix_attempts = 2");
    std::fs::create_dir_all(log_dir(&w)).unwrap();
    std::fs::write(log_dir(&w).join("fix-attempt-1"), "first").unwrap();
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    assert_all_outcomes(&w, &["fixed"]);
    assert!(log_dir(&w).join("fix-attempt-2").exists());
    assert!(batch(&w)
        .note
        .contains("counted against fix_attempts, 2 of 2"));
}

#[test]
fn fix_budgets_default_to_three_and_take_one_to_five() {
    use mason_landing::config::parse;
    let on_red = |extra: &str| format!("[on_red]\nladder = [\"fix\"]\n{extra}");
    let config = parse(&on_red("")).unwrap();
    assert_eq!((config.fix_attempts, config.fix_failures), (3, 3));
    for n in [3, 5] {
        let config = parse(&on_red(&format!("fix_attempts = {n}\nfix_failures = {n}"))).unwrap();
        assert_eq!((config.fix_attempts, config.fix_failures), (n, n));
    }
    for n in [0, 6] {
        for key in ["fix_attempts", "fix_failures"] {
            let err = parse(&on_red(&format!("{key} = {n}"))).unwrap_err();
            assert!(
                err.iter()
                    .any(|e| e.contains(&format!("on_red.{key}: must be 1 to 5"))),
                "{err:?}"
            );
        }
    }
}

#[test]
fn a_repair_may_edit_a_protected_file_a_member_added() {
    let w = fixture(vec![agent("echo fine > scripts/exit/new.sh")], "");
    let a = w.task("adds a script", &[("scripts/exit/new.sh", "bad\n")]);
    let b = w.task("other", &[("other", "1")]);
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    assert_all_outcomes(&w, &["fixed"]);
    assert!(w.on_main("scripts/exit/new.sh"));
}

/// The repair is told, in its instructions, which protected files it may edit: an agent that
/// edits a protected file only when its prompt allows that one still repairs the batch.
#[test]
fn the_repair_is_told_which_protected_files_it_may_edit() {
    let w = fixture(
        vec![agent(
            "printf '%s' \"$FAKE_PROMPT\" | grep -qF 'so you may repair them: scripts/exit/new.sh.' \
             && echo fine > scripts/exit/new.sh",
        )],
        "",
    );
    let a = w.task("adds a script", &[("scripts/exit/new.sh", "bad\n")]);
    let b = w.task("other", &[("other", "1")]);
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    assert_all_outcomes(&w, &["fixed"]);
    assert!(w.on_main("scripts/exit/new.sh"));
}

#[test]
fn a_repair_may_not_edit_a_protected_file_the_base_has() {
    let w = fixture(vec![agent("echo ok > scripts/exit/old.sh")], "");
    let a = w.task("breaks a script", &[("scripts/exit/old.sh", "bad\n")]);
    let b = w.task("other", &[("other", "1")]);
    finished(&w, &[a, b]);
    assert_all_outcomes(&w, &["refused by gate"]);
    assert!(
        outcomes(&w)[0]["detail"]
            .as_str()
            .unwrap()
            .contains("protected path scripts/exit/old.sh"),
        "{:?}",
        outcomes(&w)
    );
}
