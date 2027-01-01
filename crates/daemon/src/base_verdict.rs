// SPDX-License-Identifier: GPL-3.0-or-later

//! One verdict per base commit: green, red or not yet tested (#4318, decision 4049).
//!
//! A commit is green when every product compiles, lint passes and every test that stops work
//! passes. A check follows the base tip: when the tip has no verdict, it runs what is missing on
//! it, one check at a time per project. When the base moves during a check, the check finishes
//! and the next one takes the newest tip; the commits between are skipped. A cut check is kept
//! as a row marked `checking`, so a restart finishes it. Suites already green on the same tree
//! are not run again.
//!
//! What runs: the landing tiers' suites (narrowed to what changed since the last green commit)
//! and lint, plus the exit scripts picked for the changes since that commit. No other exit
//! script turns the base red. A red counts after one confirming rerun. A run that never got a
//! runner or was cut off at its time limit is `untested`, never `red`. A known-red blocking test
//! keeps the verdict red, with its fix task named.

use crate::daemon::{now_ms, Daemon};
use mason_core::{ProjectId, TaskId};
use mason_definition::Definition;
use mason_landing::git;
use mason_store::BaseVerdictRow;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// How long an untested verdict stands before the commit is checked again.
pub const RETRY_MS: u64 = 30 * 60_000;

/// How often a commit that gave no verdict is checked before it is left alone.
pub const MAX_TRIES: u64 = 4;

/// The checks now going, by daemon and project: one at a time per project.
static RUNNING: Mutex<BTreeSet<(usize, String)>> = Mutex::new(BTreeSet::new());

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    Green,
    Red,
    /// Not yet tested: no run, or a run that gave no answer.
    #[default]
    Untested,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Green => "green",
            State::Red => "red",
            State::Untested => "untested",
        }
    }

    fn parse(s: &str) -> State {
        match s {
            "green" => State::Green,
            "red" => State::Red,
            _ => State::Untested,
        }
    }
}

/// The evidence for one part of a verdict.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub state: State,
    pub why: String,
}

/// One failing name of a red verdict.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Red {
    pub suite: String,
    pub test: String,
    /// Its fix task, when one is known.
    pub fix: Option<u64>,
    /// It was already on the known-red ledger.
    pub known: bool,
}

/// What is known of one base commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub sha: String,
    pub state: State,
    /// Every product compiled.
    pub compiled: Part,
    pub lint: Part,
    /// The blocking tests.
    pub tests: Part,
    pub reds: Vec<Red>,
    pub at_ms: u64,
    /// How often the commit was checked.
    pub tries: u64,
    /// A check of it is going, or was cut off.
    pub checking: bool,
}

impl Verdict {
    fn body(&self) -> String {
        let part = |p: &Part| json!({"state": p.state.name(), "why": p.why});
        json!({
            "compiled": part(&self.compiled),
            "lint": part(&self.lint),
            "tests": part(&self.tests),
            "reds": self.reds.iter().map(|r| json!({
                "suite": r.suite, "test": r.test, "fix": r.fix, "known": r.known,
            })).collect::<Vec<_>>(),
            "tries": self.tries,
        })
        .to_string()
    }

    fn row(&self, project: &str) -> BaseVerdictRow {
        BaseVerdictRow {
            project: project.to_string(),
            sha: self.sha.clone(),
            state: self.state.name().to_string(),
            body: self.body(),
            checking: self.checking,
            at_ms: self.at_ms,
        }
    }

    fn of(row: &BaseVerdictRow) -> Verdict {
        let v: Value = serde_json::from_str(&row.body).unwrap_or_default();
        let part = |v: &Value| Part {
            state: State::parse(v["state"].as_str().unwrap_or("")),
            why: v["why"].as_str().unwrap_or("").to_string(),
        };
        let reds = v["reds"].as_array().into_iter().flatten().map(|r| Red {
            suite: r["suite"].as_str().unwrap_or("").to_string(),
            test: r["test"].as_str().unwrap_or("").to_string(),
            fix: r["fix"].as_u64(),
            known: r["known"].as_bool().unwrap_or(false),
        });
        Verdict {
            sha: row.sha.clone(),
            state: State::parse(&row.state),
            compiled: part(&v["compiled"]),
            lint: part(&v["lint"]),
            tests: part(&v["tests"]),
            reds: reds.collect(),
            at_ms: row.at_ms,
            tries: v["tries"].as_u64().unwrap_or(0),
            checking: row.checking,
        }
    }
}

// ---- reading it ------------------------------------------------------------------------------

fn verdicts(d: &Daemon, project: &str) -> Vec<Verdict> {
    d.store
        .base_verdicts(project)
        .unwrap_or_default()
        .iter()
        .map(Verdict::of)
        .collect()
}

/// The verdict of commit `sha`; `None` when it has none, or only a check going.
pub fn verdict_of(d: &Daemon, project: &str, sha: &str) -> Option<Verdict> {
    verdicts(d, project)
        .into_iter()
        .find(|v| v.sha == sha && !v.checking)
}

/// The newest verdict of `project`.
pub fn latest(d: &Daemon, project: &str) -> Option<Verdict> {
    verdicts(d, project).into_iter().find(|v| !v.checking)
}

/// The newest of `commits` (newest first) that is green: what a release scheduler builds.
pub fn newest_green(d: &Daemon, project: &str, commits: &[String]) -> Option<String> {
    let green: BTreeSet<String> = verdicts(d, project)
        .into_iter()
        .filter(|v| !v.checking && v.state == State::Green)
        .map(|v| v.sha)
        .collect();
    commits.iter().find(|c| green.contains(*c)).cloned()
}

/// The newest green commit that `sha` descends from (or is).
fn last_green(repo: &Path, all: &[Verdict], sha: &str) -> Option<String> {
    all.iter()
        .filter(|v| !v.checking && v.state == State::Green)
        .find(|v| v.sha == sha || git::is_ancestor(repo, &v.sha, sha))
        .map(|v| v.sha.clone())
}

fn tip_of(p: &crate::config::ProjectCfg) -> Option<String> {
    crate::file_hold::read_ref(&p.path, &p.base_ref())
        .or_else(|| git::rev_parse(&p.path, &p.base_ref()).ok())
}

/// Is the base tip itself proved green?
pub fn tip_is_green(d: &Daemon, p: &crate::config::ProjectCfg) -> bool {
    let green = |v: &Verdict| !v.checking && v.state == State::Green;
    let all = verdicts(d, &p.id);
    all.iter().any(green) && tip_of(p).is_some_and(|t| all.iter().any(|v| v.sha == t && green(v)))
}

/// What the update channel makes of `sha`: `Some` when the verdict alone settles it. A red of
/// known-red tests only is left to the records that say so today.
pub fn update_proof(d: &Daemon, sha: &str) -> Option<crate::update::Proof> {
    let (_, p) = crate::proposals::self_project(d)?;
    let v = verdict_of(d, &p.id, sha)?;
    match v.state {
        State::Green => Some(crate::update::Proof::Green),
        State::Red if v.reds.iter().any(|r| !r.known) => Some(crate::update::Proof::Red),
        _ => None,
    }
}

// ---- where a task's work starts --------------------------------------------------------------

/// A green commit further behind the tip than this is not started from.
pub const MAX_START_BEHIND: u64 = 50;

/// The file in a task's directory saying why its branch does not start at the base tip.
pub const STARTED_AT_FILE: &str = "started-at.txt";

/// Is the commit of `v` one that does not build (a product does not compile, or lint fails)?
/// A red in named tests only is not.
fn does_not_build(v: &Verdict) -> bool {
    v.compiled.state == State::Red || v.lint.state == State::Red
}

fn is_red_fix(d: &Daemon, task: TaskId) -> bool {
    d.world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(crate::redfix::is_red_fix))
        .unwrap_or(false)
}

/// The base tip `task`'s branch must not take in, because it does not build. `None` for a red
/// fix, which has to see the break.
pub fn held_back(d: &Daemon, p: &crate::config::ProjectCfg, task: TaskId) -> Option<String> {
    let all = verdicts(d, &p.id);
    if !all.iter().any(|v| !v.checking && does_not_build(v)) {
        return None;
    }
    let tip = tip_of(p)?;
    let broken = all
        .iter()
        .any(|v| !v.checking && v.sha == tip && does_not_build(v));
    (broken && !is_red_fix(d, task)).then_some(tip)
}

/// Where a new branch of `task` starts: the last green commit and the line that says why, or
/// `None` for the base tip.
fn earlier_start(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    task: TaskId,
) -> Option<(String, String)> {
    let tip = held_back(d, p, task)?;
    let green = last_green(&p.path, &verdicts(d, &p.id), &tip)?;
    let behind: u64 = git::run(
        &p.path,
        &["rev-list", "--count", &format!("{green}..{tip}")],
    )
    .ok()
    .and_then(|s| s.trim().parse().ok())?;
    if behind > MAX_START_BEHIND {
        return None;
    }
    let line = format!(
        "started at {}, the last green commit, because {} does not build at {}",
        short(&green),
        p.base,
        short(&tip)
    );
    Some((green, line))
}

/// [`git::ensure_worktree`] for a task's `branch`: a branch that does not exist yet starts at
/// the last green commit while the base tip does not build, and the task says so.
pub fn ensure_task_worktree(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    task: TaskId,
    wt: &Path,
    branch: &str,
) -> Result<(), git::GitError> {
    if git::branch_exists(&p.path, branch) {
        return git::ensure_worktree(&p.path, wt, branch, &p.base_ref());
    }
    let earlier = earlier_start(d, p, task);
    let start = earlier
        .as_ref()
        .map_or_else(|| p.base_ref(), |(sha, _)| sha.clone());
    git::ensure_worktree(&p.path, wt, branch, &start)?;
    let dir = d.task_dir(task);
    let note = dir.join(STARTED_AT_FILE);
    match earlier {
        Some((_, line)) => {
            tracing::info!(task = task.0, "{line}");
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(note, line);
        }
        None => {
            let _ = std::fs::remove_file(note);
        }
    }
    Ok(())
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn age(ms: u64) -> String {
    match ms / 60_000 {
        m if m < 60 => format!("{m} min ago"),
        m => format!("{} h ago", m / 60),
    }
}

/// What `mason status` and the card say: the verdict, its commit and age, and the last green
/// commit. `None` when the project has no verdict yet.
pub fn summary(d: &Daemon, p: &crate::config::ProjectCfg, now: u64) -> Option<(Verdict, String)> {
    let all = verdicts(d, &p.id);
    let settled = || all.iter().filter(|v| !v.checking);
    let tip = tip_of(p);
    let v = tip
        .as_ref()
        .and_then(|t| settled().find(|v| &v.sha == t))
        .or_else(|| settled().next())?
        .clone();
    let word = match v.state {
        State::Green => "green",
        State::Red => "red",
        State::Untested => "not yet tested",
    };
    let mut line = format!(
        "{} {word} at {} ({})",
        p.base,
        short(&v.sha),
        age(now.saturating_sub(v.at_ms))
    );
    if v.state == State::Red {
        let mut names: Vec<String> = v
            .reds
            .iter()
            .take(3)
            .map(|r| {
                let what = if r.test.is_empty() { &r.suite } else { &r.test };
                match r.fix {
                    Some(f) => format!("{what} (fix #{f})"),
                    None => what.clone(),
                }
            })
            .collect();
        if v.reds.len() > 3 {
            names.push(format!("and {} more", v.reds.len() - 3));
        }
        line += &format!(": {}", names.join(", "));
    }
    if v.state != State::Green {
        match all.iter().find(|x| !x.checking && x.state == State::Green) {
            Some(g) => line += &format!("; last green {}", short(&g.sha)),
            None => line += "; no green commit yet",
        }
    }
    Some((v, line))
}

// ---- the check -------------------------------------------------------------------------------

/// One pass over every project, each in a thread of its own.
pub fn pass(d: &Arc<Daemon>) {
    for (pid, p) in d.projects() {
        if d.is_shutting_down() {
            break;
        }
        if running(d, &p.id) {
            continue;
        }
        let d2 = d.clone();
        let spawned = std::thread::Builder::new()
            .name("base-verdict".into())
            .spawn(move || {
                // The claim and the `checking` row are settled by the guards in `check`.
                crate::bg::guarded(
                    &d2,
                    "base verdict check",
                    || {},
                    || {
                        check(&d2, pid, now_ms());
                    },
                );
            });
        if let Ok(t) = spawned {
            d.shutdown.track(t);
        }
    }
}

/// [`pass`] on a given clock and in this thread; the verdicts it reached.
pub fn pass_at(d: &Arc<Daemon>, now: u64) -> Vec<Verdict> {
    let ids: Vec<ProjectId> = d.projects().keys().copied().collect();
    ids.into_iter().flat_map(|pid| check(d, pid, now)).collect()
}

fn key(d: &Arc<Daemon>, project: &str) -> (usize, String) {
    (Arc::as_ptr(d) as usize, project.to_string())
}

fn running(d: &Arc<Daemon>, project: &str) -> bool {
    RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key(d, project))
}

struct Guard((usize, String));

impl Drop for Guard {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// Settles the `checking` row of a check that panicked: untested, with the try counted, so the
/// commit is retried no more than [`MAX_TRIES`] times and a newer tip is not held behind it.
struct Going<'a> {
    d: &'a Daemon,
    project: &'a str,
    sha: &'a str,
    at_ms: u64,
    tries: u64,
}

impl Drop for Going<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let v = Verdict {
            at_ms: self.at_ms,
            tries: self.tries,
            ..no_answer(self.sha, "the check panicked")
        };
        if let Err(e) = self.d.store.put_base_verdict(&v.row(self.project)) {
            tracing::warn!(project = %self.project, "cannot settle the panicked base check: {e}");
        }
    }
}

fn has_commit(repo: &Path, sha: &str) -> bool {
    git::run(repo, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok()
}

/// Does `sha` want a check now?
fn wants(all: &[Verdict], sha: &str, now: u64) -> bool {
    match all.iter().find(|v| v.sha == sha) {
        None => true,
        Some(v) => {
            v.checking
                || (v.state == State::Untested
                    && v.tries < MAX_TRIES
                    && now >= v.at_ms.saturating_add(RETRY_MS))
        }
    }
}

fn check(d: &Arc<Daemon>, pid: ProjectId, now: u64) -> Vec<Verdict> {
    let mut done = vec![];
    let Some(p) = d.project(pid).cloned() else {
        return done;
    };
    // A project that does not land through MASON has no products to prove.
    if crate::landing::read_config(d, pid).is_err() {
        return done;
    }
    let k = key(d, &p.id);
    if !RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(k.clone())
    {
        return done;
    }
    let _guard = Guard(k);
    let _caller = mason_adapter_api::github_budget::as_caller("landing");
    while !d.is_shutting_down() {
        let _ = d.fetch_remote_if_older_than(pid, d.cfg.fetch_interval);
        let Some(tip) = tip_of(&p) else {
            break;
        };
        let all = verdicts(d, &p.id);
        // A cut check is finished first.
        let cut = all.iter().find(|v| v.checking).map(|v| v.sha.clone());
        let sha = match cut {
            Some(c) if has_commit(&p.path, &c) => c,
            Some(c) => {
                // The commit is gone (a rewritten history): nothing left to prove.
                let gone = Verdict {
                    sha: c,
                    at_ms: now,
                    tries: MAX_TRIES,
                    ..Default::default()
                };
                let _ = d.store.put_base_verdict(&gone.row(&p.id));
                continue;
            }
            None if wants(&all, &tip, now) => tip.clone(),
            None => break,
        };
        let tries = all.iter().find(|v| v.sha == sha).map_or(0, |v| v.tries) + 1;
        let going = Verdict {
            sha: sha.clone(),
            at_ms: now,
            tries: tries - 1,
            checking: true,
            ..Default::default()
        };
        if let Err(e) = d.store.put_base_verdict(&going.row(&p.id)) {
            tracing::warn!(project = %p.id, "cannot keep the base check: {e}");
            break;
        }
        let settle = Going {
            d,
            project: &p.id,
            sha: &sha,
            at_ms: now,
            tries,
        };
        d.crash.panic_point("base-verdict");
        // `None`: the daemon is ending; the row stays `checking` and the next one finishes it.
        let Some(mut v) = run(d, pid, &p, &sha, &all) else {
            break;
        };
        v.at_ms = now;
        v.tries = tries;
        if let Err(e) = d.store.put_base_verdict(&v.row(&p.id)) {
            tracing::warn!(project = %p.id, "cannot keep the base verdict: {e}");
            break;
        }
        // The verdict is kept: a later panic must not replace it.
        drop(settle);
        tracing::info!(project = %p.id, sha = %sha, "base verdict: {}", v.state.name());
        // A green tip proves every name the post-land hold waits for.
        if v.state == State::Green && tip_of(&p).as_deref() == Some(sha.as_str()) {
            d.landing.lift_post_land_hold_stored(d, pid);
        }
        // The tip's verdict closes or reopens the incidents (task 4320).
        if tip_of(&p).as_deref() == Some(sha.as_str()) {
            crate::incident::on_verdict(d, pid, &v);
        }
        done.push(v);
        d.poke();
    }
    done
}

/// What one run of some suites says.
#[derive(Default)]
struct Judged {
    /// Suites that failed, each with the failing names (empty: a build or lint that names none).
    red: BTreeMap<String, Vec<String>>,
    /// Suites whose failure says their build failed.
    broken_build: BTreeSet<String>,
    /// Suites with no answer, and why.
    untested: BTreeMap<String, String>,
}

fn did_not_compile(notes: &[String], suite: &str) -> bool {
    let head = format!("{suite}: ");
    notes.iter().filter(|n| n.starts_with(&head)).any(|n| {
        n.contains("could not compile") || n.contains(&format!("Building `{suite}` failed"))
    })
}

/// A suite that only compiles (or lints) has no test names to fail with.
fn names_no_test(suite: &str, lint: &[String]) -> bool {
    lint.iter().any(|l| l == suite) || suite.ends_with("-build") || suite == "windows-check"
}

fn judge(r: &crate::suites::OverRun, suites: &[String], lint: &[String]) -> Judged {
    let mut j = Judged::default();
    for s in suites {
        let named: Vec<String> = r
            .failing
            .get(s)
            .map(|v| {
                v.iter()
                    .filter(|t| crate::exhausted::ran(t))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let broken = did_not_compile(&r.notes, s);
        if r.failed.contains(s) && !named.is_empty() {
            j.red.insert(s.clone(), named);
        } else if let Some(why) = &r.network {
            // The run stopped there: the suites after it did not run either.
            if !r.passed.contains_key(s) {
                j.untested.insert(s.clone(), why.clone());
            }
        } else if !r.failed.contains(s) {
            continue;
        } else if broken {
            j.red.insert(s.clone(), vec![]);
            j.broken_build.insert(s.clone());
        } else if r.timed_out.contains(s) || r.unfinished.contains_key(s) {
            j.untested
                .insert(s.clone(), "cut off at its time limit".into());
        } else if names_no_test(s, lint) && !r.notes.iter().any(|n| *n == format!("{s}: stopped")) {
            j.red.insert(s.clone(), vec![]);
        } else {
            j.untested
                .insert(s.clone(), "failed with no test named: no answer".into());
        }
    }
    j
}

/// The landing tiers' suites of `def`: `(lint, the others but exit runners)`.
fn tier_suites(
    cfg: &mason_landing::config::LandingConfig,
    def: &Definition,
) -> (Vec<String>, Vec<String>) {
    let of = |tiers: &[&str]| {
        let mut v: Vec<String> = vec![];
        for n in tiers
            .iter()
            .filter_map(|t| cfg.tier(t))
            .flat_map(|t| &t.suites)
        {
            let test_of_change = def
                .testing
                .suite(n)
                .is_some_and(|s| !crate::suites::is_exit_runner(s));
            if test_of_change && !v.contains(n) {
                v.push(n.clone());
            }
        }
        v
    };
    let lint = of(&["lint"]);
    let mut others = of(&["batch", "clients", "post-land"]);
    others.retain(|n| !lint.contains(n));
    (lint, others)
}

struct Checkout<'a> {
    d: &'a Daemon,
    pid: ProjectId,
    repo: &'a Path,
    wt: PathBuf,
}

impl Drop for Checkout<'_> {
    fn drop(&mut self) {
        let lock = self.d.repo_lock(self.pid);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(self.repo, &self.wt);
    }
}

/// An untested verdict of every part.
fn no_answer(sha: &str, why: &str) -> Verdict {
    let part = Part {
        state: State::Untested,
        why: why.to_string(),
    };
    Verdict {
        sha: sha.to_string(),
        compiled: part.clone(),
        lint: part.clone(),
        tests: part,
        ..Default::default()
    }
}

/// Check `sha`. `None`: the daemon is ending and nothing was settled.
fn run(
    d: &Arc<Daemon>,
    pid: ProjectId,
    p: &crate::config::ProjectCfg,
    sha: &str,
    all: &[Verdict],
) -> Option<Verdict> {
    let Ok(cfg) = crate::landing::read_config(d, pid) else {
        return Some(no_answer(sha, "no landing config"));
    };
    let mut def = (*d.current_def(pid)).clone();
    let (lint, others) = tier_suites(&cfg, &def);
    let green = last_green(&p.path, all, sha);
    let base = green.clone().or_else(|| {
        git::rev_parse(&p.path, &format!("{sha}^1"))
            .ok()
            .map(|s| s.trim().to_string())
    });
    let paths = base
        .as_deref()
        .and_then(|b| crate::definition_selection::paths_between(&p.path, b, sha));
    // What changed since a green commit narrows the suites: the rest is proved there. With no
    // green commit, or a changed definition, everything runs.
    let narrow = green.is_some()
        && paths.is_some()
        && !crate::definition_selection::has_definition(paths.as_deref());
    let mut names = if narrow {
        crate::definition_selection::Impact::paths(paths.clone())
            .names(&def.testing.impact, others.clone())
    } else {
        others.clone()
    };
    names.retain(|n| others.contains(n));
    names.extend(lint.clone());
    let tree = git::rev_parse(&p.path, &format!("{sha}^{{tree}}"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let proved = |n: &String| {
        crate::suites::proved_whole(&d.store, &p.id, &def, std::slice::from_ref(n), &tree).is_some()
    };
    let proven: BTreeSet<String> = others
        .iter()
        .chain(&lint)
        .filter(|n| proved(n))
        .cloned()
        .collect();
    names.retain(|n| !proven.contains(n));

    let label = format!("tip-{}", sha.get(..10).unwrap_or(sha));
    // The sweep leaves these hosts alone while the check goes (#4301).
    let _in_use = d.after_landing.enter(&label);
    let wt = d.cfg.data_dir.join("verdict").join(&p.id);
    {
        let lock = d.repo_lock(pid);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        let _ = std::fs::create_dir_all(wt.parent()?);
        if let Err(e) = git::run(
            &p.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), sha],
        ) {
            return Some(no_answer(sha, &format!("no checkout: {e}")));
        }
    }
    let checkout = Checkout {
        d,
        pid,
        repo: &p.path,
        wt,
    };
    let wt = checkout.wt.as_path();
    if let Err(e) = crate::jobs::setup_own_checkout(&def, wt) {
        return Some(no_answer(sha, &format!("no checkout: {e}")));
    }
    // The exit scripts picked for what changed since the base; no other turns the base red.
    let exit = cfg
        .exit_suites()
        .unwrap_or_default()
        .iter()
        .find(|n| {
            def.testing
                .suite(n)
                .is_some_and(crate::suites::is_exit_runner)
        })
        .cloned();
    if let (Some(name), Some(base), Some(paths)) = (exit, &base, &paths) {
        let own = crate::greenreuse::own_exit_scripts(wt, paths);
        let finished = crate::exitcov::exit_times(&d.cfg.landing_dir(), &p.id);
        let narrowed = def.testing.suite(&name).map(|s| {
            let list = crate::landing::untested_exit_list(wt, base, paths, &own, s.jobs, &finished);
            crate::suites::narrow_exit_for_landing(s, &list)
        });
        if let Some(Ok((s, _))) = narrowed {
            put(&mut def, s);
            names.push(name);
        }
    }

    let log_dir = d
        .cfg
        .task_dir(0)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join("batches")
        .join(&label);
    let first = run_suites(d, p, &def, &names, wt, sha, &log_dir, &label);
    if d.is_shutting_down() {
        return None;
    }
    let mut judged = first
        .as_ref()
        .map(|r| judge(r, &names, &lint))
        .unwrap_or_default();
    // A red counts after one confirming rerun.
    if !judged.red.is_empty() {
        let mut again = def.clone();
        let mut rerun = vec![];
        for (name, tests) in &judged.red {
            let Some(suite) = def.testing.suite(name) else {
                continue;
            };
            let mut s = suite.clone();
            if !tests.is_empty() {
                s.command = crate::suites::rerun_command(suite, tests, false);
                s.dev_command = None;
                s.min_tests = 1;
                s.left_out.clear();
            }
            put(&mut again, s);
            rerun.push(name.clone());
        }
        let label2 = format!("{label}-rerun");
        let second = run_suites(d, p, &again, &rerun, wt, sha, &log_dir, &label2);
        if d.is_shutting_down() {
            return None;
        }
        let second = second.map(|r| judge(&r, &rerun, &lint));
        confirm(&mut judged, second);
    }
    Some(settle(
        d, pid, p, sha, first, judged, &lint, &others, &proven,
    ))
}

fn put(def: &mut Definition, suite: mason_testing::Suite) {
    if let Some(slot) = def.testing.suites.iter_mut().find(|x| x.name == suite.name) {
        *slot = suite;
    }
}

/// Keep of `first`'s reds those the rerun `second` saw again. A rerun with no answer leaves the
/// suite untested.
fn confirm(first: &mut Judged, second: Option<Judged>) {
    let red = std::mem::take(&mut first.red);
    for (suite, tests) in red {
        let Some(again) = &second else {
            first
                .untested
                .insert(suite, "the confirming rerun did not run".into());
            continue;
        };
        if let Some(seen) = again.red.get(&suite) {
            let both: Vec<String> = if tests.is_empty() || seen.is_empty() {
                tests
            } else {
                tests.into_iter().filter(|t| seen.contains(t)).collect()
            };
            // An empty list from a named red means every name passed this time.
            if !both.is_empty() || seen.is_empty() || first.broken_build.contains(&suite) {
                first.red.insert(suite, both);
            }
        } else if let Some(why) = again.untested.get(&suite) {
            first.untested.insert(suite, why.clone());
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_suites(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    names: &[String],
    wt: &Path,
    sha: &str,
    log_dir: &Path,
    label: &str,
) -> Option<crate::suites::OverRun> {
    if names.is_empty() {
        return None;
    }
    // Below a landing and a red fix, above ordinary task tests.
    let rank = mason_scheduler::Rank::new(false, 0, 0, now_ms(), 0, false);
    let rank = if p.services.remote.is_none() {
        rank.node_only()
    } else {
        rank
    };
    let cover = crate::suites::BatchCover {
        owner: Some(Arc::new(crate::remote::BatchOwner {
            task: crate::sched::NO_TASK,
            rank,
            tasks: vec![],
            runs: vec![],
            watch: false,
            project: p.id.clone(),
            kept: Default::default(),
        })),
        ..Default::default()
    };
    let mut r = crate::suites::run_over(
        d,
        p,
        def,
        names,
        wt,
        sha,
        log_dir,
        label,
        None,
        // `sha` is the tree under test: only a known-red test may excuse a red.
        false,
        &crate::suites::Members::default(),
        true,
        &cover,
        None,
    );
    // A run whose checkout vanished proved nothing. A linked worktree's `.git` is a file.
    if !wt.join(".git").is_file() {
        r.green = false;
        r.network = Some("the checkout vanished during the run".into());
    }
    Some(r)
}

/// The known reds of the blocking suites that this run did not see pass: an excuse for a task is
/// not a green base. Exit scripts are not among them.
fn known_reds(
    d: &Daemon,
    project: &str,
    sha: &str,
    suites: &[String],
    run: Option<&crate::suites::OverRun>,
) -> Vec<Red> {
    let mut out = vec![];
    let ledger = d.store.ledger().unwrap_or_default();
    for suite in suites {
        let mut passed: Vec<String> = vec![];
        if let Some(r) = run {
            passed.extend(r.passed.get(suite).into_iter().flatten().cloned());
            passed.extend(
                r.test_report
                    .passes
                    .get(suite)
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
        }
        if !passed.is_empty() {
            let _ = d.store.ledger_lift(suite, &passed);
        }
        for k in crate::knownred::known_at(&d.store, suite, sha) {
            let row = ledger.iter().find(|r| {
                r.source == "base"
                    && r.project == project
                    && r.test == k.test
                    && r.suite.trim_end_matches("~ledger") == suite
            });
            let Some(row) = row else {
                continue;
            };
            if passed.contains(&k.test)
                || crate::test_groups::all_warn(d, project, suite, std::slice::from_ref(&k.test))
            {
                continue;
            }
            out.push(Red {
                suite: suite.clone(),
                test: k.test,
                fix: row.fix_task,
                known: true,
            });
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn settle(
    d: &Arc<Daemon>,
    pid: ProjectId,
    p: &crate::config::ProjectCfg,
    sha: &str,
    run: Option<crate::suites::OverRun>,
    judged: Judged,
    lint: &[String],
    others: &[String],
    proven: &BTreeSet<String>,
) -> Verdict {
    let blocking: Vec<String> = others
        .iter()
        .chain(lint)
        .filter(|n| !proven.contains(*n))
        .cloned()
        .collect();
    let mut reds = known_reds(d, &p.id, sha, &blocking, run.as_ref());
    // New reds go into the ledger with their fix tasks, as a red post-land run's do.
    let mut fresh = crate::suites::OverRun {
        notes: run.as_ref().map(|r| r.notes.clone()).unwrap_or_default(),
        ..Default::default()
    };
    let mut new: Vec<(String, String)> = vec![];
    for (suite, tests) in &judged.red {
        let tests: Vec<&String> = tests
            .iter()
            .filter(|t| !reds.iter().any(|r| &r.suite == suite && &r.test == *t))
            .collect();
        if tests.is_empty() && !judged.red[suite].is_empty() {
            continue;
        }
        fresh.failed.insert(suite.clone());
        if !tests.is_empty() {
            fresh
                .failing
                .insert(suite.clone(), tests.iter().map(|t| t.to_string()).collect());
        }
        if tests.is_empty() {
            new.push((suite.clone(), String::new()));
        }
        new.extend(tests.into_iter().map(|t| (suite.clone(), t.clone())));
    }
    if !new.is_empty() {
        crate::outside_push::record_red_as(
            d,
            pid,
            &p.id,
            sha,
            &fresh,
            ("base check", "the check that follows the base tip (#4318)"),
        );
        let ledger = d.store.ledger().unwrap_or_default();
        for (suite, test) in new {
            let listed = if test.is_empty() { "build" } else { &test };
            let fix = ledger
                .iter()
                .find(|r| r.suite == suite && r.test == listed && r.project == p.id)
                .and_then(|r| r.fix_task);
            reds.push(Red {
                suite,
                test,
                fix,
                known: false,
            });
        }
    }

    let part = |of: &dyn Fn(&str) -> bool, red: bool, ok: String| {
        let untested: Vec<String> = judged
            .untested
            .iter()
            .filter(|(s, _)| of(s))
            .map(|(s, why)| format!("{s}: {why}"))
            .collect();
        let failing: Vec<String> = reds
            .iter()
            .filter(|r| of(&r.suite))
            .map(|r| {
                let what = if r.test.is_empty() { "failed" } else { &r.test };
                format!("{}: {what}", r.suite)
            })
            .collect();
        if red && !failing.is_empty() {
            Part {
                state: State::Red,
                why: failing.join(", "),
            }
        } else if !untested.is_empty() {
            Part {
                state: State::Untested,
                why: untested.join("; "),
            }
        } else {
            Part {
                state: State::Green,
                why: ok,
            }
        }
    };
    let is_lint = |s: &str| lint.iter().any(|l| l == s);
    let ran: Vec<&str> = run
        .as_ref()
        .map(|r| r.passed.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let ok = if ran.is_empty() {
        "nothing missing: proved on this tree, or nothing a suite reads changed".to_string()
    } else {
        format!("passed: {}", ran.join(", "))
    };
    let compiled = {
        let broken: Vec<&String> = judged.broken_build.iter().collect();
        let only_compiles = |s: &str| !is_lint(s) && names_no_test(s, lint);
        let mut c = part(&|s| !is_lint(s), false, ok.clone());
        let failed_build = reds
            .iter()
            .any(|r| broken.contains(&&r.suite) || only_compiles(&r.suite));
        if failed_build {
            c = Part {
                state: State::Red,
                why: "a product did not compile".into(),
            };
        }
        c
    };
    let lint_part = part(&is_lint, true, ok.clone());
    let tests = part(
        &|s| !is_lint(s) && !names_no_test(s, lint),
        true,
        ok.clone(),
    );
    let state = if !reds.is_empty() {
        State::Red
    } else if !judged.untested.is_empty() {
        State::Untested
    } else {
        State::Green
    };
    // A commit with no suite to run at all has proved nothing.
    if others.is_empty() && lint.is_empty() {
        return no_answer(sha, "the landing config names no suite");
    }
    Verdict {
        sha: sha.to_string(),
        state,
        compiled,
        lint: lint_part,
        tests,
        reds,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(failed: &[&str], network: Option<&str>) -> crate::suites::OverRun {
        crate::suites::OverRun {
            failed: failed.iter().map(|s| s.to_string()).collect(),
            network: network.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn a_job_no_runner_took_is_untested_never_red() {
        let suites = ["cargo-workspace".to_string(), "lint".to_string()];
        let r = run(&["cargo-workspace"], Some("no runner took the job"));
        let j = judge(&r, &suites, &["lint".to_string()]);
        assert!(j.red.is_empty());
        // The suite after it never ran either.
        assert_eq!(j.untested.len(), 2, "{:?}", j.untested);
    }

    #[test]
    fn a_red_the_rerun_does_not_see_again_is_not_one() {
        let mut first = Judged::default();
        first.red.insert("s".into(), vec!["a".into(), "b".into()]);
        let mut again = Judged::default();
        again.red.insert("s".into(), vec!["b".into()]);
        confirm(&mut first, Some(again));
        assert_eq!(first.red["s"], ["b"]);
        confirm(&mut first, Some(Judged::default()));
        assert!(first.red.is_empty());
        let mut unsure = Judged::default();
        unsure.red.insert("s".into(), vec!["a".into()]);
        confirm(&mut unsure, None);
        assert!(unsure.red.is_empty());
        assert!(unsure.untested.contains_key("s"));
    }
}
