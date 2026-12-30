// SPDX-License-Identifier: GPL-3.0-or-later

//! #4454 (decision 4203): a task whose test step the owner skipped runs its own tests before it
//! joins a landing batch.
//!
//! Its branch is merged with the base tip in a checkout of its own, and there run: the tests the
//! task added or edited, the lint tier, and the skipped suites narrowed to the change (as the
//! check after an untested landing picks them, [`crate::postland_untested`]). Green: the task
//! joins batches, and what passed counts as its passes there. A red that is not known red at the
//! base, or a conflict with the base, sends that task back alone. No result (no checkout, no
//! network, a suite cut at its limit) keeps it waiting and is tried again.
//!
//! One check runs at a time for each project, on a thread of its own, so it holds no batch. The
//! results are a file in the landing directory, keyed by the task's head.

use crate::daemon::{now_ms, Daemon};
use crate::landing::{EntryRun, Wait};
use crate::postland_untested::{absent_at, failing, only, targeted, Item};
use crate::suites::OverRun;
use mason_core::{ProjectId, TaskId};
use mason_definition::{Definition, StepType};
use mason_landing::config::{is_remote, LandingConfig};
use mason_landing::git;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

/// What `mason landing` says of a task that waits for its check.
pub const WAITS: &str = "waits: entry check (test step was skipped)";
/// And of one that has passed it.
pub const PASSED: &str = "entry check passed (test step was skipped)";
/// The intervention recorded when the owner's order puts a task past its check.
pub const SKIPPED: &str = "entry_check_skipped";

/// The longest wait before a check that gave no result is tried again.
const RETRY_MAX_MS: u64 = 15 * 60 * 1000;

/// The projects with a check running; the result files are read and written under it too.
static RUNNING: Mutex<BTreeSet<(usize, String)>> = Mutex::new(BTreeSet::new());

fn running() -> std::sync::MutexGuard<'static, BTreeSet<(usize, String)>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// What one check found.
enum Outcome {
    /// What passed, by suite, and the tree it passed on.
    Green(BTreeMap<String, Vec<String>>, String),
    Red {
        reason: String,
        feedback: String,
    },
    Conflict {
        reason: String,
        feedback: String,
    },
    NoResult(String),
}

fn none(why: impl Into<String>) -> Outcome {
    Outcome::NoResult(why.into())
}

fn file(d: &Daemon, project: &str) -> PathBuf {
    d.cfg.landing_dir().join(format!("{project}-entry.json"))
}

/// Call with [`RUNNING`] held.
fn load(d: &Daemon, project: &str) -> Map<String, Value> {
    std::fs::read_to_string(file(d, project))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Call with [`RUNNING`] held.
fn save(d: &Daemon, project: &str, all: &Map<String, Value>) {
    let file = file(d, project);
    let _ = std::fs::create_dir_all(d.cfg.landing_dir());
    if let Err(e) = std::fs::write(&file, Value::Object(all.clone()).to_string()) {
        tracing::warn!("saving {}: {e}", file.display());
    }
}

/// The entry held for `task` at `head`.
fn held(d: &Daemon, project: &str, task: TaskId, head: &str) -> Option<Value> {
    let _g = running();
    load(d, project)
        .remove(&task.0.to_string())
        .filter(|v| v["head"].as_str() == Some(head))
}

/// Whether the owner skipped the task's test step, or one of its suites, by force. A pause of
/// landing alone, a list of tests owed and what MASON or a moved base left unrun are not that.
fn forced_skip(d: &Daemon, pid: ProjectId, task: TaskId) -> bool {
    let def = d.current_def(pid);
    let Some(step) = def.steps.iter().find(|s| s.kind == StepType::Test) else {
        return false;
    };
    let Ok(snapshot) = d.store.open_debt_snapshot() else {
        return true;
    };
    if !snapshot.scopes.iter().any(|x| x.1 == task.0) {
        return false;
    }
    let Ok(rows) = d.store.debts(Some(task.0), true) else {
        return true;
    };
    rows.iter().any(|r| {
        !r.owner.starts_with("mason")
            && !crate::suites::is_moved_base_debt(&r.reason)
            && !crate::testing_pause::landing_only_reason(&r.reason)
            && (r.scope == crate::suites::ALL_TESTS
                || r.scope == format!("step:{}", step.name)
                || r.scope
                    .strip_prefix("suite:")
                    .is_some_and(|s| step.suites.iter().any(|n| n == s)))
    })
}

/// Whether the task must pass the check before a batch may take it. Reads only, and none for a
/// task with no open debt: the queue asks this of every waiting task at each look, so the
/// cached debt snapshot is asked before anything that reads the store.
pub(crate) fn needed(d: &Daemon, pid: ProjectId, task: TaskId, head: &str) -> bool {
    if !forced_skip(d, pid, task) || crate::suites::minimum_bypassed(d, task) {
        return false;
    }
    let Some(p) = d.project(pid) else {
        return false;
    };
    held(d, &p.id, task, head).is_none_or(|v| v["green"].as_bool() != Some(true))
}

/// The landing queue reports a result only for the head still waiting.
pub fn queue_status(d: &Daemon, pid: ProjectId, task: TaskId) -> Option<&'static str> {
    if !forced_skip(d, pid, task)
        || crate::suites::minimum_bypassed(d, task)
        || matches!(
            d.store.landing_flag(task.0).ok().flatten().as_deref(),
            Some("force" | "now" | crate::suites::LAND_NOW_RUNNING)
        )
    {
        return None;
    }
    let head = d.landing().head_of(task)?;
    let p = d.project(pid)?;
    Some(
        if held(d, &p.id, task, &head).is_some_and(|v| v["green"] == true) {
            PASSED
        } else {
            WAITS
        },
    )
}

/// May a batch take `w`? A task that must pass the check first says so, and its check is started
/// when the project has none running.
pub(crate) fn admit(d: &Arc<Daemon>, pid: ProjectId, w: &Wait) -> bool {
    if !needed(d, pid, w.task, &w.head) {
        return true;
    }
    let Some(project) = d.project(pid).map(|p| p.id.clone()) else {
        return true;
    };
    let last = held(d, &project, w.task, &w.head);
    let text = match last.as_ref().and_then(|v| v["why"].as_str()) {
        Some(why) => format!("{WAITS}; no result yet, tried again: {why}"),
        None => WAITS.to_string(),
    };
    d.progress_report(w.run, |p, now| p.set_message(&text, now));
    let due = last
        .and_then(|v| v["next_ms"].as_u64())
        .is_none_or(|at| now_ms() >= at);
    if due {
        start(d, pid, project, w.clone());
    }
    false
}

/// The owner's order (force, Land now) puts `task` in a batch of its own now: record that it
/// went past a check it had not passed.
pub(crate) fn overridden(d: &Daemon, pid: ProjectId, w: &Wait, order: &str) {
    let Some(project) = d.project(pid).map(|p| p.id.clone()) else {
        return;
    };
    let passed = held(d, &project, w.task, &w.head).is_some_and(|v| v["green"] == true);
    if passed || !forced_skip(d, pid, w.task) {
        return;
    }
    let detail = format!("landing without the entry check, at {}", w.head);
    if let Err(e) = d.store.record_intervention(
        SKIPPED,
        Some(w.task.0),
        &project,
        "owner",
        &detail,
        order,
        now_ms(),
    ) {
        tracing::warn!(task = w.task.0, "recording the skipped entry check: {e}");
    }
}

/// The tests of `suite` that count as `task`'s own passes for a batch.
pub fn counted_passes(d: &Daemon, pid: ProjectId, task: TaskId, suite: &str) -> BTreeSet<String> {
    let def = d.current_def(pid);
    let (Some(p), Some(suite)) = (d.project(pid), def.testing.suite(suite)) else {
        return BTreeSet::new();
    };
    crate::suites::earlier_passes(d, &p.id, &def, suite, task.0, &[])
        .into_iter()
        .flat_map(|(_, names)| names)
        .collect()
}

/// A project's claim on its one running check; dropping it gives it up and wakes the queue.
struct Claim {
    d: Weak<Daemon>,
    key: (usize, String),
}

impl Drop for Claim {
    fn drop(&mut self) {
        running().remove(&self.key);
        if let Some(d) = self.d.upgrade() {
            d.landing.wake();
        }
    }
}

fn start(d: &Arc<Daemon>, pid: ProjectId, project: String, w: Wait) {
    let key = (Arc::as_ptr(d) as usize, project.clone());
    if !running().insert(key.clone()) {
        return;
    }
    let mut job = Some((
        w,
        Claim {
            d: Arc::downgrade(d),
            key,
        },
    ));
    // One pass: a panic is reported there, drops the claim, and the next look starts again.
    crate::bg::spawn_loop(d, "landing-entry-check", move |owner| {
        let Some((w, _claim)) = job.take() else {
            return false;
        };
        let Some(d) = owner.upgrade() else {
            return false;
        };
        let out = evaluate(&d, pid, &w);
        // A run the daemon's end cut short proves nothing.
        if !d.is_shutting_down() {
            apply(&d, pid, &project, &w, out);
        }
        false
    });
}

fn apply(d: &Arc<Daemon>, pid: ProjectId, project: &str, w: &Wait, out: Outcome) {
    let (task, head) = (w.task, w.head.as_str());
    if !crate::landing::still_waiting(d, pid, task.0, head)
        || queue_status(d, pid, task) != Some(WAITS)
    {
        return;
    }
    let put = |entry: Value| {
        let _g = running();
        let mut all = load(d, project);
        all.insert(task.0.to_string(), entry);
        save(d, project, &all);
    };
    let before = held(d, project, task, head).unwrap_or_default();
    match out {
        Outcome::Green(passed, tree) => {
            record_passes(d, pid, project, task, &tree, &passed);
            put(json!({"head": head, "green": true}));
            d.progress_report(w.run, |p, now| p.set_message(PASSED, now));
        }
        Outcome::Red { reason, feedback } => {
            crate::landing::send_back_entry(d, pid, w, reason, feedback, false);
        }
        Outcome::Conflict { reason, feedback } => {
            crate::landing::send_back_entry(d, pid, w, reason, feedback, true);
        }
        Outcome::NoResult(why) => {
            tracing::warn!(task = task.0, "the entry check gave no result: {why}");
            let tries = before["tries"].as_u64().unwrap_or(0) + 1;
            let next = now_ms() + (tries * 60_000).min(RETRY_MAX_MS);
            put(json!({"head": head, "tries": tries, "next_ms": next, "why": why}));
        }
    }
}

/// Count what passed as the task's passes, as a testing step's own run would have.
fn record_passes(
    d: &Daemon,
    pid: ProjectId,
    project: &str,
    task: TaskId,
    tree: &str,
    passed: &BTreeMap<String, Vec<String>>,
) {
    let def = d.current_def(pid);
    for (name, tests) in passed {
        if let Some(suite) = def.testing.suite(name) {
            crate::suites::record_passes(d, project, &def, suite, task.0, tree, tests);
        }
    }
}

/// The branch merged with `tip` as a commit: `Ok(commit, tree)`, or the check's outcome.
fn merged(repo: &std::path::Path, tip: &str, head: &str) -> Result<(String, String), Outcome> {
    let out = git::command_in(repo)
        .args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            tip,
            head,
        ])
        .output()
        .map_err(|e| none(format!("git merge-tree: {e}")))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let tree = lines.next().unwrap_or_default().to_string();
    match out.status.code() {
        Some(0) => {}
        Some(1) => {
            let files = lines
                .take_while(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Outcome::Conflict {
                reason: format!("entry check: conflicts with the base in {files}"),
                feedback: format!(
                    "Your change conflicts with the base branch in: {files}. Bring in the latest \
                     base branch and resolve it."
                ),
            });
        }
        _ => {
            let e = String::from_utf8_lossy(&out.stderr);
            return Err(none(format!("git merge-tree: {}", e.trim())));
        }
    }
    let commit = git::run(
        repo,
        &[
            "-c",
            "user.name=mason",
            "-c",
            "user.email=mason@localhost",
            "commit-tree",
            &tree,
            "-p",
            tip,
            "-p",
            head,
            "-m",
            "entry check",
        ],
    )
    .map_err(|e| none(format!("git commit-tree: {e}")))?;
    Ok((commit.trim().to_string(), tree))
}

/// Put the lint tier's suites first in `names`. As in a batch (#811), they run on this Mac
/// whatever the global switch says, unless the tier says `where = "remote"`.
fn with_lint(cfg: &LandingConfig, def: &mut Definition, names: &mut Vec<String>) {
    let Some(tier) = cfg.tier("lint") else {
        return;
    };
    for name in tier.suites.iter().rev() {
        if !names.contains(name) {
            names.insert(0, name.clone());
        }
    }
    if !is_remote(tier.place.as_deref()) {
        for suite in &mut def.testing.suites {
            if tier.suites.contains(&suite.name) {
                suite.remote = false;
            }
        }
    }
}

/// `red` without what is known red at the base and not this task's to fix.
fn not_known(d: &Daemon, task: TaskId, red: &mut BTreeMap<String, Vec<String>>) {
    for (suite, tests) in red.iter_mut() {
        let fixing = crate::autoquarantine::fixed_by(&d.store, suite, &[task.0], now_ms());
        let mut known = crate::knownred::known_for(&d.store, suite);
        known.retain(|k| !fixing.contains(&k.test));
        tests.retain(|t| !crate::knownred::all_known(std::slice::from_ref(t), &known));
    }
}

fn evaluate(d: &Arc<Daemon>, pid: ProjectId, w: &Wait) -> Outcome {
    let Some(p) = d.project(pid).cloned() else {
        return none("no such project");
    };
    if let Err(e) = d.fetch_remote(pid) {
        return none(format!("the base could not be fetched: {e}"));
    }
    let tip = match git::rev_parse(&p.path, &p.base_ref()) {
        Ok(t) => t,
        Err(e) => return none(format!("the base could not be read: {e}")),
    };
    let (commit, tree) = match merged(&p.path, &tip, &w.head) {
        Ok(m) => m,
        Err(out) => return out,
    };
    let task = w.task;
    let log_dir = d.cfg.task_dir(task.0).join("entry-check");
    let item = Item::entry(&tip, &commit, task.0);
    let run = |commit: &str, what: &str, own: bool, pick: &crate::landing::UntestedPick| {
        let label = format!("entry-t{}{what}", task.0);
        crate::landing::run_entry(d, pid, w, commit, &tip, &log_dir, &label, own, pick)
    };
    // What was picked, kept for the reruns.
    let picked: std::cell::RefCell<Option<Definition>> = Default::default();
    let first = run(&commit, "", true, &|wt, cfg, def| {
        let (mut def, mut names) = targeted(d, pid, &item, wt, cfg, def)?;
        with_lint(cfg, &mut def, &mut names);
        *picked.borrow_mut() = Some(def.clone());
        Some((def, names))
    });
    let Some(EntryRun {
        own,
        own_red,
        suites,
    }) = first
    else {
        return none("the checkout could not be made");
    };
    if let Some((suite, names, log)) = own_red.first() {
        let names = names.join(", ");
        return Outcome::Red {
            reason: format!("entry check: {suite}: its own test {names} failed"),
            feedback: format!(
                "Your change's test step was skipped, and in the check before landing your own \
                 test {names} failed ({suite}), on your branch merged with the base.\n{log}"
            ),
        };
    }
    if !own.green {
        return none(own.notes.join("; "));
    }
    // No suite to run for the change.
    let Some(mut first) = suites else {
        return Outcome::Green(own.passed, tree);
    };
    for (suite, names) in own.passed {
        first.passed.entry(suite).or_default().extend(names);
    }
    if let Some(why) = first.network {
        return none(why);
    }
    if first.green {
        return Outcome::Green(first.passed, tree);
    }
    let hung: Vec<String> = first
        .failed
        .iter()
        .filter(|s| first.unfinished_without_failure(s))
        .cloned()
        .collect();
    let mut red = failing(&first);
    // Red with no test named: lint, a build.
    let unnamed: BTreeSet<String> = first
        .failed
        .iter()
        .filter(|s| !red.contains_key(*s) && !hung.contains(s))
        .cloned()
        .collect();
    not_known(d, task, &mut red);
    red.retain(|_, t| !t.is_empty());
    let Some(def) = picked.into_inner() else {
        return none("no suite was picked");
    };
    // A test that passes alone is flaky, not red.
    if !red.is_empty() {
        let again = run(&commit, "-rerun", false, &|_, _, _| Some(only(&def, &red)));
        let Some(again) = again.and_then(|r| r.suites) else {
            return none("the red could not be run again");
        };
        if !again.timed_out.is_empty() {
            return none("the rerun timed out");
        }
        if let Some(why) = again.network {
            return none(why);
        }
        let back = failing(&again);
        for (suite, tests) in &mut red {
            let silent = again.failed.contains(suite) && !back.contains_key(suite);
            tests.retain(|t| silent || back.get(suite).is_some_and(|b| b.contains(t)));
        }
        red.retain(|_, t| !t.is_empty());
    }
    let mut unnamed = unnamed;
    // What fails on the base as it is is not this task's.
    if !red.is_empty() || !unnamed.is_empty() {
        let base = run(&tip, "-base", false, &|_, _, _| {
            let (def, mut names) = only(&def, &red);
            // A suite with no test named has none in `red`: it is not in `names` yet.
            names.extend(unnamed.iter().cloned());
            Some((def, names))
        });
        let Some(base) = base.and_then(|r| r.suites) else {
            return none("the base could not be checked");
        };
        if !base.timed_out.is_empty() {
            return none("the base check timed out");
        }
        if let Some(why) = base.network {
            return none(why);
        }
        judge_base(&p.path, &tip, &def, &base, &mut red);
        unnamed.retain(|s| !base.failed.contains(s));
    }
    if red.is_empty() && unnamed.is_empty() {
        return match hung.first() {
            Some(s) => none(format!("{s} did not finish within its limit")),
            None => Outcome::Green(first.passed, tree),
        };
    }
    let what: Vec<String> = red
        .iter()
        .map(|(s, t)| format!("{s}: {}", t.join(", ")))
        .chain(unnamed.iter().cloned())
        .collect();
    let what = what.join("; ");
    Outcome::Red {
        reason: format!("entry check: {what} failed"),
        feedback: format!(
            "Your change's test step was skipped, and the check before landing is red on your \
             branch merged with the base: {what}.\n{}",
            crate::jobs::tail(&first.notes.join("\n"), 60)
        ),
    }
}

/// Take off `red` what the base's run shows is red there too, or cannot tell of.
fn judge_base(
    repo: &std::path::Path,
    tip: &str,
    def: &Definition,
    base: &OverRun,
    red: &mut BTreeMap<String, Vec<String>>,
) {
    let at_base = failing(base);
    for (suite, tests) in red.iter_mut() {
        let exit = def
            .testing
            .suite(suite)
            .is_some_and(crate::suites::is_exit_runner);
        let told = !base.failed.contains(suite)
            || (at_base.contains_key(suite) && !base.timed_out.contains(suite));
        tests.retain(|t| {
            !at_base.get(suite).is_some_and(|b| b.contains(t))
                && (told || absent_at(repo, tip, exit, t))
        });
    }
    red.retain(|_, t| !t.is_empty());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_checks_lint_stays_on_this_mac_unless_the_tier_says_remote() {
        let def = mason_definition::parse(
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
[suite.lint]
command = "sh lint.sh"
parser = "tap"
level = "unit"
[suite.checks]
command = "sh checks.sh"
parser = "tap"
level = "unit"
"#,
        )
        .unwrap();
        for (place, lint_remote) in [("", false), ("where = \"remote\"\n", true)] {
            let cfg = mason_landing::config::parse(&format!(
                "[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n{place}"
            ))
            .unwrap();
            let mut picked = def.clone();
            let mut names = vec!["checks".to_string()];
            with_lint(&cfg, &mut picked, &mut names);
            assert_eq!(names, ["lint", "checks"]);
            let remote = |n: &str| picked.testing.suite(n).unwrap().remote;
            assert_eq!(remote("lint"), lint_remote, "{place}");
            assert!(remote("checks"), "other suites are placed as usual");
        }
    }
}
