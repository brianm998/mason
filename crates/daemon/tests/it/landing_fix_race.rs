// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 3274: the fix rung races the split search (`[on_red] fix_race = true`).
//!
//! Events are ordered with marker files in the scratch root, which the project's check script
//! and the fake agent wait on (never with sleeps in the test):
//!   `search-hold`    a partial tree (a probe of the search) waits for `search-release`;
//!   `fixer-hold`     a tree with the repair (the fixer's verification) waits for `fixer-release`.
//! The fixer's own worktree (`...-fix`) is never held by `search-hold`.

use crate::support::{self, lw::W, *};
use mason_core::TaskId;
use mason_daemon::trustreview;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const CHECK: &str = r#"
M="@M@"
hold() { n=0; while [ ! -e "$M/$1" ] && [ "$n" -lt 600 ]; do sleep 1; n=$((n+1)); done; }
leg=0
case "$PWD" in *-fix|*-fix[0-9]*) leg=1;; esac
full=0
if [ -e right ] && { [ -e bad ] || [ -e left ]; }; then full=1; fi
# Only a probe of the search holds: a tree with some of the batch's files in it. The round's own
# reading of the base alone has none, and the red round waits for it before the ladder (and so
# the fixer) starts: holding it kept the fixer from starting until the hold ran out.
part=0
if [ -e bad ] || [ -e left ] || [ -e right ]; then part=1; fi
if [ "$full" = 0 ] && [ "$part" = 1 ] && [ "$leg" = 0 ] && [ -e "$M/search-hold" ]; then hold search-release; fi
flake=0
if [ ! -e repair ] && [ -e "$M/flaky2" ] && [ -e "$M/fixer-verifying" ]; then
    flake=1
fi
if [ -e repair ] && [ -e "$M/fixer-hold" ]; then touch "$M/fixer-verifying"; hold fixer-release; fi
if [ -e flaky ] && [ ! -e "$M/flaky-ran" ]; then
    touch "$M/flaky-ran"
    echo '1..2'
    echo 'not ok 1 - batch'
    echo 'ok 2 - other'
    exit 1
fi
echo '1..2'
rc=0
if [ "$flake" = 0 ] && [ ! -e repair ] && { [ -e bad ] || { [ -e left ] && [ -e right ]; }; }; then
    echo 'not ok 1 - batch'; rc=1
else
    echo 'ok 1 - batch'
fi
if [ -e poison ]; then
    echo 'not ok 2 - other'; rc=1
else
    echo 'ok 2 - other'
fi
exit $rc
"#;

/// The reviewer's script: every review gets `verdict`. Reset when dropped.
struct Reviewer {
    dir: PathBuf,
    asked: Arc<AtomicUsize>,
}

impl Drop for Reviewer {
    fn drop(&mut self) {
        trustreview::script(&self.dir, Some(Box::new(|_| None)));
    }
}

fn reviewer(w: &W, verdict: &'static str) -> Reviewer {
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    let dir = w.d.cfg.config_dir.clone();
    trustreview::script(
        &dir,
        Some(Box::new(move |_| {
            n.fetch_add(1, Ordering::SeqCst);
            Some(json!({
                "verdict": verdict,
                "summary": "reviewed",
                "concerns": if verdict == "approve" { json!([]) } else { json!(["it is not allowed"]) },
                "recommendation": if verdict == "approve" { "approve" } else { "reject it" },
            }))
        })),
    );
    Reviewer { dir, asked }
}

fn fixture(actions: Value, on_red: &str) -> W {
    let scratch = Scratch::new("true", json!({"turns": [actions]}));
    scratch.write_project("scratch", "true", "");
    let root = scratch.root.path().display().to_string();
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
max_rounds = 3

[suite.integration]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let landing = format!(
        "window = \"60s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\n[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\nfix_race = true\n{on_red}\n"
    );
    scratch.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", &landing),
            ("checks.sh", &CHECK.replace("@M@", &root)),
        ],
        "fix-race fixture",
    );
    support::lw::retry_git(&scratch.repo, &["fetch", "-q", "origin"]);
    let d = scratch.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s: scratch, d }
}

fn agent(edit: &str) -> Value {
    json!([{"sh": format!(
        "{edit} && git add -A && git -c user.name=Fix -c user.email=fix@fixture commit -sm 'Repair the batch'"
    )}])
}

fn marker(w: &W, name: &str) -> PathBuf {
    w.s.root.path().join(name)
}

fn touch(w: &W, name: &str) {
    std::fs::write(marker(w, name), "").unwrap();
}

fn outcomes(w: &W) -> Vec<Value> {
    std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn batch(w: &W) -> mason_store::BatchRow {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .into_iter()
        .last()
        .unwrap()
}

fn pair(w: &W, first: &str) -> (TaskId, TaskId) {
    (
        w.task("first task", &[(first, "1")]),
        w.task("second task", &[("right", "2")]),
    )
}

/// Every file named `name` under `dir`.
fn find(dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(find(&p, name));
            } else if p.file_name().is_some_and(|n| n == name) {
                out.push(p);
            }
        }
    }
    out
}

fn agent_ran(w: &W) -> bool {
    PathBuf::from(format!("{}.argv", w.s.script.display())).exists()
}

/// The fixer's repair verified green before the search settled: the whole batch lands with that
/// one commit, carrying the trailers.
fn fix_wins(first: &str) {
    let w = fixture(agent("echo repaired > repair"), "");
    let _r = reviewer(&w, "approve");
    touch(&w, "search-hold");
    let (a, b) = pair(&w, first);
    wait_for("the fixer's win to be recorded", 240, || {
        outcomes(&w).iter().any(|r| r["won"] == true)
    });
    touch(&w, "search-release");
    wait_for("both tasks and their batch to finish", 240, || {
        w.landed(a) && w.landed(b) && batch(&w).finished_at.is_some()
    });
    let records = outcomes(&w);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["outcome"], "fixed");
    assert_eq!(records[0]["mode"], "race");
    let head = records[0]["detail"].as_str().unwrap();
    assert_eq!(sh(&w.s.origin, &["rev-parse", "main"]).trim(), head);
    assert!(w.on_main("repair"));
    let message = sh(&w.s.origin, &["log", "-1", "--format=%B", "main"]);
    assert!(
        message.contains(&format!("Landing-Batch: {}", batch(&w).id)),
        "{message}"
    );
    assert!(
        message.contains(&format!("Landing-Members: #{}, #{}", a.0, b.0)),
        "{message}"
    );
    assert!(message.contains("Landing-Red: "), "{message}");
    assert!(batch(&w).note.contains(head), "{}", batch(&w).note);
}

#[test]
fn green_fix_before_search_lands_whole_batch_with_one_fix_commit() {
    fix_wins("bad");
}

#[test]
fn interaction_red_fixed_in_one_commit_lands_both() {
    fix_wins("left");
}

/// The search names the culprit while the fixer's verification is held: the search's answer
/// stands, and the fixer's commit is kept as an unverified patch.
fn search_first() -> W {
    let w = fixture(agent("echo repaired > repair"), "");
    let _r = reviewer(&w, "approve");
    touch(&w, "fixer-hold");
    let (bad, good) = pair(&w, "bad");
    wait_for(
        "the search to send the culprit back and land the other member",
        240,
        || w.sent_back(bad).is_some() && w.landed(good) && batch(&w).finished_at.is_some(),
    );
    // The fixer is released only now, after the search has settled.
    touch(&w, "fixer-release");
    wait_for("the fixer's attempt to end", 240, || {
        !outcomes(&w).is_empty()
    });
    assert!(!w.on_main("repair"));
    w
}

#[test]
fn search_first_parks_culprit_and_saves_fixer_patch() {
    let w = search_first();
    let records = outcomes(&w);
    assert_eq!(records[0]["mode"], "race");
    assert_eq!(records[0]["won"], false);
    wait_for("the patch to be saved", 60, || {
        !find(&w.s.data_dir, "fix-race-1.patch").is_empty()
    });
    let patch = std::fs::read_to_string(&find(&w.s.data_dir, "fix-race-1.patch")[0]).unwrap();
    assert!(patch.contains("repair"), "{patch}");
}

#[test]
fn early_landed_half_stops_the_fixer() {
    let w = search_first();
    // The half that landed ahead of the culprit's send-back closed the race: the fixer ended
    // stopped, and its commit never reached main.
    assert_eq!(outcomes(&w)[0]["outcome"], "stopped");
    assert!(!w.on_main("repair"));
}

#[test]
fn stopped_leg_is_not_counted_against_fix_failures() {
    let w = search_first();
    assert_eq!(outcomes(&w)[0]["outcome"], "stopped");
    assert!(find(&w.s.data_dir, "fix-failures").is_empty());
    wait_for("the in-flight marker to go", 60, || {
        find(&w.s.data_dir, "fix-inflight").is_empty()
    });
}

#[test]
fn fix_that_reddens_another_test_never_lands_and_leaves_search_evidence_alone() {
    let w = fixture(agent("echo repaired > repair && echo x > poison"), "");
    let _r = reviewer(&w, "approve");
    touch(&w, "search-hold");
    let (bad, good) = pair(&w, "bad");
    wait_for("the fixer's attempt to end", 240, || {
        outcomes(&w).iter().any(|r| r["outcome"] == "still red")
    });
    touch(&w, "search-release");
    wait_for("the search's answer to land", 240, || {
        w.sent_back(bad).is_some() && w.landed(good) && batch(&w).finished_at.is_some()
    });
    assert!(!w.on_main("repair") && !w.on_main("poison"));
    // The search's evidence is the original red: the `batch` test, not the fixer's `other`.
    let why = w.sent_back(bad).unwrap();
    assert!(!why.contains("other"), "{why}");
    let records = outcomes(&w);
    assert_eq!(records[0]["mode"], "race");
    assert_eq!(records[0]["won"], false);
}

#[test]
fn flaky_red_green_on_rerun_starts_no_fixer() {
    let w = fixture(agent("exit 42"), "");
    let (a, b) = pair(&w, "flaky");
    wait_for("both tasks and their batch to finish", 240, || {
        w.landed(a) && w.landed(b) && batch(&w).finished_at.is_some()
    });
    assert!(outcomes(&w).is_empty());
    assert!(!agent_ran(&w));
}

#[test]
fn protected_repair_is_refused_in_race_and_the_search_result_stands() {
    let w = fixture(
        agent("echo repaired > repair && echo '# comment' >> .mason/mason.toml"),
        "",
    );
    let r = reviewer(&w, "approve");
    touch(&w, "search-hold");
    let (bad, good) = pair(&w, "bad");
    wait_for("the fixer's refusal", 240, || !outcomes(&w).is_empty());
    touch(&w, "search-release");
    wait_for("the search's answer to land", 240, || {
        w.sent_back(bad).is_some() && w.landed(good) && batch(&w).finished_at.is_some()
    });
    let records = outcomes(&w);
    assert_eq!(records[0]["outcome"], "refused by gate");
    let detail = records[0]["detail"].as_str().unwrap();
    assert!(
        detail.contains("protected path .mason/mason.toml"),
        "{detail}"
    );
    assert!(detail.contains("needs the owner"), "{detail}");
    // Not even a reviewer's approval could let it through: it was never asked.
    assert_eq!(r.asked.load(Ordering::SeqCst), 0);
    assert!(!w.on_main("repair"));
    wait_for("the patch to be saved", 60, || {
        !find(&w.s.data_dir, "fix-race-1.patch").is_empty()
    });
}

#[test]
fn unflagged_repair_is_still_reviewed_in_race() {
    let w = fixture(agent("echo repaired > repair"), "");
    let r = reviewer(&w, "object");
    touch(&w, "search-hold");
    let (bad, good) = pair(&w, "bad");
    wait_for("the reviewer's objection", 240, || !outcomes(&w).is_empty());
    touch(&w, "search-release");
    wait_for("the search's answer to land", 240, || {
        w.sent_back(bad).is_some() && w.landed(good) && batch(&w).finished_at.is_some()
    });
    let records = outcomes(&w);
    assert_eq!(records[0]["outcome"], "refused by gate");
    let detail = records[0]["detail"].as_str().unwrap();
    assert!(
        detail.contains("the reviewer set the repair aside"),
        "{detail}"
    );
    assert!(r.asked.load(Ordering::SeqCst) >= 1);
    assert!(!w.on_main("repair"));
}

#[test]
fn no_llm_slot_runs_the_search_alone() {
    let w = fixture(
        agent("echo repaired > repair"),
        "fix_race_slot_wait = \"0s\"",
    );
    w.d.broker.set_limit("llm:claude", 0).unwrap();
    let (bad, good) = pair(&w, "bad");
    wait_for("the search to settle", 240, || {
        w.sent_back(bad).is_some() && w.landed(good) && batch(&w).finished_at.is_some()
    });
    wait_for("the leg to give up", 120, || !outcomes(&w).is_empty());
    let records = outcomes(&w);
    assert_eq!(records[0]["outcome"], "stopped");
    assert!(
        records[0]["detail"]
            .as_str()
            .unwrap()
            .contains("no LLM slot free"),
        "{records:?}"
    );
    assert!(!agent_ran(&w));
    assert!(find(&w.s.data_dir, "fix-failures").is_empty());
}

#[test]
fn inconclusive_search_waits_for_live_leg() {
    // Every tree without the repair is red until the fixer's verification has started and green
    // after that, the parts of the batch included: the search cannot reproduce the red. The
    // search is held until the fixer is verifying and then until the fixer's repair has verified
    // green, so the late, all-green answer of the search finds a live and then a verified leg:
    // it does not take the batch from the fixer.
    //
    // The search cannot be made to settle on nobody while the leg is still live: with the
    // parts green, a half lands at once and closes the race (`early_landed_half_stops_the_fixer`
    // covers that end), so which of the two came first depended on how fast each ran.
    let w = fixture(agent("echo repaired > repair"), "");
    let _r = reviewer(&w, "approve");
    touch(&w, "fixer-hold");
    touch(&w, "flaky2");
    touch(&w, "search-hold");
    let (a, b) = pair(&w, "bad");
    wait_for(
        "the fixer's verification to start or the batch to end",
        240,
        || {
            marker(&w, "fixer-verifying").exists()
                || w.d
                    .store
                    .batches(Some("scratch"), 20)
                    .unwrap()
                    .iter()
                    .any(|b| b.finished_at.is_some())
        },
    );
    assert!(
        marker(&w, "fixer-verifying").exists(),
        "the batch ended before the fixer verified: {} / {:?}",
        batch(&w).note,
        outcomes(&w)
    );
    // The fixer goes on while the search is still held.
    touch(&w, "fixer-release");
    wait_for("the fixer's win to be recorded", 240, || {
        outcomes(&w).iter().any(|r| r["won"] == true)
    });
    // Only now does the search go on, over a tree that is green everywhere.
    touch(&w, "search-release");
    wait_for("both tasks and their batch to finish", 240, || {
        w.landed(a) && w.landed(b) && batch(&w).finished_at.is_some()
    });
    let records = outcomes(&w);
    assert_eq!(records[0]["won"], true, "{records:?} / {}", batch(&w).note);
    assert!(w.on_main("repair"));
}
