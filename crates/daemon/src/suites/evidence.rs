// SPDX-License-Identifier: GPL-3.0-or-later
//! Evidence: proof by tree, reuse of earlier greens, the ledger, CI greens and the test-time
//! records.

use super::*;
use crate::baselift::base_suite;

/// Record how long a suite's build or run took, when it finished on its own (s385): the
/// scheduler's estimates come from these.
pub(super) fn record_time(who: &Who, suite: &str, phase: &str, ran: &Ran) {
    if ran.stop != Stop::No || ran.timed_out || ran.stalled.is_some() || ran.narrowed {
        return;
    }
    if let Some(ms) = ran.ran_ms {
        let _ = who
            .d
            .store
            .record_suite_time(&who.project, suite, phase, ms, now_ms());
    }
}

/// Record each test's own time from a finished run, whole or narrowed (s634). Tests whose
/// output carried no time are left out.
pub(super) fn record_test_times(who: &Who, suite: &str, host: &str, results: &Results) {
    let times = results.test_times();
    let _ = who
        .d
        .store
        .record_test_times(&who.project, suite, host, &times, now_ms());
    crate::test_groups::refresh(&who.d, &who.project, suite, &results.untimed());
}

/// Record each test executable's own time from a finished cargo run's log, whole or narrowed
/// (s649).
pub(super) fn record_target_times(who: &Who, suite: &str, output: &str) {
    let times = crate::targettimes::parse_log(output);
    let _ = who
        .d
        .store
        .record_target_times(&who.project, suite, &times, now_ms());
}

/// Record how many tests each test executable of a finished cargo run holds (#2258): a filtered
/// run says it too, in its `filtered out` figure.
pub(super) fn record_target_counts(who: &Who, suite: &str, output: &str) {
    let counts = crate::targettimes::parse_counts(output);
    crate::batch_progress::record_target_counts(&who.d.store, &who.project, suite, &counts);
}

/// What fails at the merge base, and every test name there: worked out once
/// per base commit and suite, in a throwaway worktree.
pub(super) fn baseline(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
) -> Option<(Vec<String>, Vec<String>)> {
    baseline_noted(
        who, c_repo, def, suite, base, lock, dev, &mut None, &mut None,
    )
}

/// A stable hash of everything that defines how a suite runs, so a stored baseline is
/// never carried across a change to its command or settings (s478).
pub(super) fn suite_def_hash(def: &Definition, suite: &Suite) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{suite:?}").hash(&mut h);
    if !suite.env.is_empty() {
        format!("{:?}", def.testing.environment(&suite.env)).hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// Whether a change to `paths` leaves `suite` alone, by the definition's impact map. A path
/// the map does not name, or one under `.mason/` (the definition itself), touches it.
pub(super) fn untouched_by(def: &Definition, suite: &Suite, paths: &[String]) -> bool {
    impact_leaves_alone(def, suite, &Impact::paths(Some(paths.to_vec())))
}

pub(super) fn impact_leaves_alone(def: &Definition, suite: &Suite, impact: &Impact) -> bool {
    if impact
        .paths
        .iter()
        .flatten()
        .any(|p| p.starts_with(".mason/"))
    {
        return false;
    }
    matches!(
        impact.select(&def.testing.impact, std::slice::from_ref(&suite.name)),
        Selection::Some(v) if v.is_empty()
    )
}

/// What changed since a task's last green test step (#1289): that step's tree and run, and the
/// paths the task itself changed since (#1549). Paths only develop's commits moved, folded in by
/// a merge, are counted in `base_only` and left out of `paths`: the landing batch tests the
/// merged tree, and develop's own landing proved those commits.
pub(crate) struct Since {
    pub tree: String,
    pub run: u64,
    pub paths: Vec<String>,
    pub base_only: usize,
}

/// Split the paths that differ between the last green tree and this one: those the task's patch
/// touches (against its merge base) in either tree, and the base-only rest. Where the last
/// green's base is unknown, everything counts as the task's.
pub(crate) fn split_since(
    all: Vec<String>,
    old_patch: Option<&[String]>,
    cur_patch: &[String],
) -> (Vec<String>, usize) {
    let Some(old) = old_patch else {
        return (all, 0);
    };
    let (own, base): (Vec<String>, Vec<String>) = all
        .into_iter()
        .partition(|p| old.contains(p) || cur_patch.contains(p));
    (own, base.len())
}

/// Whether a suite's green from the last green test step still stands: nothing red in it since,
/// and the paths changed since that step are none the impact map sends to it. A path the map
/// does not name, or one under `.mason/`, keeps the suite running.
pub(super) fn since_keeps_green(
    def: &Definition,
    suite: &Suite,
    since_paths: &[String],
    red_since: bool,
) -> bool {
    !red_since && (since_paths.is_empty() || untouched_by(def, suite, since_paths))
}

/// The last green test step of this task and the diff since it, or `None` for a task with no
/// green test step yet (the first test step runs everything selected, as before).
pub(super) fn since_last_green(c: &Ctx, tree: &str) -> Option<Since> {
    let (from, run) = c.d.store.last_task_step_green(c.task.0).ok()??;
    if git::run(&c.wt, &["cat-file", "-e", &format!("{from}^{{tree}}")]).is_err() {
        return None;
    }
    let all = tree_diff(&c.wt, &from, tree)?;
    // The task's patch then and now: the green's own base, and this step's merge base.
    let old_base =
        c.d.store
            .last_task_step_green_base(c.task.0)
            .ok()
            .flatten()
            .filter(|b| !b.is_empty());
    let old_patch = old_base.and_then(|b| tree_diff(&c.wt, &b, &from));
    let cur_base = git::run(&c.wt, &["merge-base", &c.project.base_ref(), "HEAD"])
        .ok()
        .map(|b| b.trim().to_string());
    let cur_patch = cur_base.and_then(|b| tree_diff(&c.wt, &b, tree));
    let (paths, base_only) = match (old_patch, cur_patch) {
        (Some(o), Some(cur)) => split_since(all, Some(&o), &cur),
        _ => (all, 0),
    };
    Some(Since {
        tree: from,
        run,
        paths,
        base_only,
    })
}

/// Whether a failing test name belongs to a narrowing unit.
pub(super) fn red_in_unit(failed: &str, unit: &str) -> bool {
    failed == unit || failed.contains(unit)
}

/// Split a change's `paths` for `suite`: those it may read, and those the impact map sends only
/// to other suites (`clients/swift/**` goes only to `swift-clients`). A path the map does not
/// name, or one under `.mason/`, stays with the suite. Narrowing then looks at the first list
/// only, so a client-only change does not send a cargo suite to run whole (#616).
pub(crate) fn split_for_suite(
    def: &Definition,
    suite: &Suite,
    paths: &[String],
) -> (Vec<String>, Vec<String>) {
    paths
        .iter()
        .cloned()
        .partition(|p| !untouched_by(def, suite, std::slice::from_ref(p)))
}

/// The dropped paths as a note: "clients/swift/** left out: the impact map sends it only to
/// other suites". Empty when nothing was dropped.
pub(crate) fn left_out_note(dropped: &[String]) -> String {
    if dropped.is_empty() {
        return String::new();
    }
    let mut dirs: Vec<String> = dropped
        .iter()
        .map(|p| match p.split('/').collect::<Vec<_>>().as_slice() {
            [a, b, _, ..] => format!("{a}/{b}/**"),
            _ => p.clone(),
        })
        .collect();
    dirs.sort();
    dirs.dedup();
    format!(
        "{} left out: the impact map sends {} only to other suites",
        dirs.join(", "),
        if dropped.len() == 1 { "it" } else { "them" }
    )
}

/// The paths that differ between two trees.
pub(super) fn tree_diff(c_repo: &Path, from: &str, to: &str) -> Option<Vec<String>> {
    definition_selection::paths_between(c_repo, from, to)
}

/// An earlier round's green of `suite` that still stands for `tree`: same task, same
/// definition hash, and a non-empty diff that the impact map sends nowhere near the suite.
/// Returns `(executed, passed, step_run, from_tree)` (#677). Only whole-suite greens are ever
/// stored (a narrowed run proves only the tests it ran), so a narrowed pick is never reused.
pub(super) fn reusable_task_green(
    store: &mason_store::Store,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    task: u64,
    tree: &str,
) -> Option<(usize, usize, u64, String)> {
    let hash = suite_def_hash(def, suite);
    for (from, step_run, executed, passed) in store.task_greens(task, &suite.name, &hash).ok()? {
        if from == tree {
            continue;
        }
        let Some(paths) = tree_diff(c_repo, &from, tree) else {
            continue;
        };
        if !paths.is_empty() && untouched_by(def, suite, &paths) {
            return Some((executed, passed, step_run, from));
        }
    }
    None
}

/// Is this run of `suite` a known-red re-run (`<suite>~ledger`)? It runs a chosen few tests under
/// one name whatever they are, so its green says nothing about the suite or about another test:
/// it neither reads nor writes whole-suite evidence (s4787).
pub(super) fn is_ledger_run(suite: &str) -> bool {
    suite.ends_with("~ledger")
}

/// Record evidence for `tree` from an earlier round's green, when one stands. Never for a
/// landing batch or a debt run, which belong to no task. Returns the note to report.
pub(super) fn adopt_earlier_green(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    tree: &Tree,
) -> Option<String> {
    let (task, run) = who.task?;
    if is_ledger_run(&suite.name) {
        return None;
    }
    let d = &who.d;
    if matches!(d.store.evidence(&tree.tree, &suite.name), Ok(Some(_))) {
        return None;
    }
    let (executed, passed, from_run, _) =
        reusable_task_green(&d.store, c_repo, def, suite, task.0, &tree.tree)?;
    let hash = suite_def_hash(def, suite);
    let now = now_ms();
    d.store
        .put_evidence(&tree.tree, &suite.name, executed, passed, task.0, now)
        .ok()?;
    let _ = d.store.put_task_green(
        task.0,
        &suite.name,
        &hash,
        &tree.tree,
        from_run,
        executed,
        passed,
        now,
    );
    let _ = run;
    Some(format!(
        "{}: green, reused from an earlier round (step run #{from_run}; nothing since touches it)",
        suite.name
    ))
}

/// The newest stored baseline of this suite at an ancestor of `base`, with the same
/// definition hash, when nothing between the two touches the suite (s478).
pub(super) fn reusable_baseline(
    store: &mason_store::Store,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    hash: &str,
    base: &str,
) -> Option<(String, Vec<String>, Vec<String>, usize)> {
    let cands = store.ancestor_baselines(&suite.name, hash, 40).ok()?;
    for (cand, failing, names, executed) in cands {
        if cand == base {
            continue;
        }
        if git::run(c_repo, &["merge-base", "--is-ancestor", &cand, base]).is_err() {
            continue;
        }
        let Ok(out) = git::run(c_repo, &["diff", "--name-only", &format!("{cand}..{base}")]) else {
            continue;
        };
        let paths: Vec<String> = out
            .lines()
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        if untouched_by(def, suite, &paths) {
            return Some((cand, failing, names, executed));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn baseline_noted(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
    note: &mut Option<String>,
    ran_on: &mut Option<String>,
) -> Option<(Vec<String>, Vec<String>)> {
    let hash = suite_def_hash(def, suite);
    // A narrowed run's tests are this change's pick, not the suite's: never cached (s386).
    if let Some(b) = (!suite.narrowed)
        .then(|| who.d.store.baseline(base, &suite.name).ok().flatten())
        .flatten()
    {
        return Some(b);
    }
    if !suite.narrowed {
        if let Some((from, failing, names, executed)) =
            reusable_baseline(&who.d.store, c_repo, def, suite, &hash, base)
        {
            let _ = who.d.store.put_baseline_hashed(
                base,
                &suite.name,
                &failing,
                &names,
                executed,
                now_ms(),
                &hash,
            );
            *note = Some(format!(
                "{}: baseline reused from {}, nothing between it and {} touches the suite",
                suite.name,
                &from[..from.len().min(10)],
                &base[..base.len().min(10)]
            ));
            return Some((failing, names));
        }
    }
    let (failing, names, executed, _, at, _) = run_on_base(
        who,
        c_repo,
        def,
        suite,
        base,
        lock,
        dev,
        &suite.command,
        "b",
    )?;
    *ran_on = at;
    // A whole-suite baseline is kept by name only: it matches by name.
    let failing: Vec<String> = failing.into_iter().map(|(t, _)| t).collect();
    // A base that did not build says nothing of the suite's tests to a later reader.
    if !suite.narrowed && !failing.iter().any(|f| f == BUILD_CASE) {
        let _ = who.d.store.put_baseline_hashed(
            base,
            &suite.name,
            &failing,
            &names,
            executed,
            now_ms(),
            &hash,
        );
    }
    Some((failing, names))
}

/// The record of a green run of `suite` on `tree`. A narrowed run proves only the tests it ran: no
/// evidence for the tree, and no record that the suite is green at its base (s386).
pub(super) fn record_proof(
    who: &Who,
    def_hash: &str,
    suite: &Suite,
    tree: &Tree,
    results: &Results,
) {
    // A suite whose command selects by change proves only what a task's run executed (#1720):
    // no suite green at the base, so no debt is paid by it.
    if who.candidate
        || suite.narrowed
        || is_ledger_run(&suite.name)
        || (suite.selects_by_change && who.task.is_some())
    {
        return;
    }
    let d = &who.d;
    let _ = d.store.put_suite_green(
        &who.project,
        &suite.name,
        &tree.base,
        results.executed(),
        now_ms(),
    );
    // Only a run at the base itself sizes the suite for display (#959).
    if who.task.is_none() {
        let _ = d.store.put_suite_size(
            &who.project,
            &suite.name,
            &tree.base,
            results.executed(),
            now_ms(),
        );
    }
    let _ = d.store.put_evidence(
        &tree.tree,
        &suite.name,
        results.executed(),
        results.passed(),
        who.task.map_or(0, |t| t.0 .0),
        now_ms(),
    );
    if let Some((t, r)) = who.task {
        let _ = d.store.put_task_green(
            t.0,
            &suite.name,
            def_hash,
            &tree.tree,
            r.0,
            results.executed(),
            results.passed(),
            now_ms(),
        );
    }
}

/// [`record_proof`] for a beside run whose deferred scripts the cargo run has all answered.
pub(super) fn record_settled(
    who: &Who,
    def: &Definition,
    suite: &Suite,
    tree: &Tree,
    ran: &SuiteRun,
) {
    if let SuiteRun::Done {
        outcome: SuiteOutcome::Proven,
        results: Some(r),
        ..
    } = ran
    {
        if r.cases.iter().any(|c| c.name.ends_with(FROM_CARGO_SUFFIX)) {
            record_proof(who, &suite_def_hash(def, suite), suite, tree, r);
        }
    }
}

/// The plan for leaving out of a narrowed run the targets that are green on the same inputs
/// (s707), after the suite's build. `None` when the suite cannot be narrowed by target, the
/// workspace cannot be read. Known-red tests do not switch reuse off (#3147): a target is
/// recorded green only when its whole run passed, so a known red is never inside a reused target,
/// and a run that skips known reds records nothing.
pub(super) fn reuse_plan(
    who: &Who,
    c: &Ctx,
    suite: &Suite,
    groups: &[String],
) -> Option<crate::reuse::Plan> {
    let dc = suite.dev_command.as_deref()?;
    if !crate::scope::wants_tests(dc) {
        return None;
    }
    let env: Vec<(String, String)> = std::env::vars().collect();
    let hint = target_dir_hint(suite);
    let ws = crate::reuse::Workspace::open(&c.wt, hint.as_deref(), &env)?;
    let tag = format!(
        "{}\n{dc}\n{}\n{}",
        suite.name,
        suite.dev_build.as_deref().unwrap_or(""),
        suite.build.as_deref().unwrap_or("")
    );
    let store = &who.d.store;
    Some(crate::reuse::plan(
        &ws,
        &who.project,
        &suite.name,
        groups,
        &tag,
        &|label, key| {
            store
                .target_green(&who.project, &suite.name, label, key)
                .ok()
                .flatten()
        },
    ))
}

/// Is `suite` already green for this exact tree? Then `run_suite` reuses that result without
/// running anything, so it needs no lease (s380).
pub(super) fn proven(d: &Daemon, tree: &Tree, suite: &str) -> bool {
    matches!(d.store.evidence(&tree.tree, suite), Ok(Some(_)))
}

/// Record suites green from the base branch's own CI runs (#774). A suite with `ci_jobs` is
/// green at a finished run's commit when every listed job pattern matches at least one job of
/// that run and every job it matches succeeded. Looks at the newest ten finished runs, skips a
/// commit already recorded, and asks the debt-settle loop to settle the debts the new greens
/// cover. Returns how many greens it recorded.
pub fn record_ci_greens(
    d: &Arc<Daemon>,
    pid: ProjectId,
    src: &dyn crate::ci_watch::Source,
) -> usize {
    let Some(p) = d.project(pid).cloned() else {
        return 0;
    };
    let def = d.current_def(pid);
    let mapped: Vec<&Suite> = def
        .testing
        .suites
        .iter()
        .filter(|s| !s.ci_jobs.is_empty())
        .collect();
    if mapped.is_empty() {
        return 0;
    }
    let Ok(runs) = src.runs(&p.base) else {
        return 0;
    };
    let mut recorded = 0;
    for run in runs.iter().filter(|r| r.conclusion.is_some()).take(10) {
        let mut jobs = None;
        for s in &mapped {
            let known = d
                .store
                .suite_green_bases(&p.id, &s.name)
                .unwrap_or_default();
            if known.iter().any(|(b, _)| *b == run.sha) {
                continue;
            }
            if jobs.is_none() {
                match src.jobs(run.id) {
                    Ok(j) => jobs = Some(j),
                    Err(_) => break,
                }
            }
            let jobs = jobs.as_deref().unwrap_or_default();
            let covered = s.ci_jobs.iter().all(|pat| {
                let hit: Vec<_> = jobs.iter().filter(|j| glob_match(pat, &j.name)).collect();
                !hit.is_empty()
                    && hit
                        .iter()
                        .all(|j| j.conclusion.as_deref() == Some("success"))
            });
            if covered {
                let executed = d
                    .store
                    .suite_green(&p.id, &s.name, &run.sha)
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                if d.store
                    .put_suite_green(&p.id, &s.name, &run.sha, executed, now_ms())
                    .is_ok()
                {
                    recorded += 1;
                }
            } else {
                record_ci_red(d, &p, s, run, jobs, src);
            }
        }
    }
    if recorded > 0 {
        // The debts they cover are settled by the debt-settle loop, not on this thread.
        request_settle(d);
    }
    recorded
}

/// Keep what a CI run's red jobs of a mapped suite failed on, where the debt rule "red before it
/// landed" ([`red_before_landing`]) can read it: the failing script and test names of every
/// failed mapped job, in `test_reds` under [`ci_red_key`], on the run commit's tree. A failed
/// job whose log names nothing is kept as an unnamed entry no earlier red can match, so a
/// partly read run never excuses anything. Never records a green. Only when every mapped
/// pattern has a job and at least one mapped job failed; a run already kept is not read again.
fn record_ci_red(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    s: &Suite,
    run: &mason_adapters::github::ActionsRun,
    jobs: &[mason_adapters::github::ActionsJob],
    src: &dyn crate::ci_watch::Source,
) {
    let mut failed: Vec<&mason_adapters::github::ActionsJob> = vec![];
    for pat in &s.ci_jobs {
        let hit: Vec<_> = jobs.iter().filter(|j| glob_match(pat, &j.name)).collect();
        if hit.is_empty() {
            return;
        }
        failed.extend(
            hit.into_iter()
                .filter(|j| j.conclusion.as_deref() == Some("failure")),
        );
    }
    if failed.is_empty() {
        return;
    }
    let Ok(tree) = git::run(&p.path, &["rev-parse", &format!("{}^{{tree}}", run.sha)]) else {
        return;
    };
    let (tree, key) = (tree.trim().to_string(), ci_red_key(&s.name));
    if d.store
        .red_names(&p.id, &key, &tree)
        .is_ok_and(|n| !n.is_empty())
    {
        return;
    }
    let mut names: Vec<String> = vec![];
    for j in failed {
        let log = src.log_long(j.id).unwrap_or_default();
        let mut got = crate::greenreuse::failed_exit_names(&log);
        // `FAIL <name> (...)` lines that are not exit scripts name a test as well.
        got.extend(
            log.lines()
                .filter_map(|l| l.trim().strip_prefix("FAIL "))
                .filter(|r| !r.contains("(not run"))
                .filter_map(|r| r.split_whitespace().next().map(str::to_string)),
        );
        got.extend(
            log.lines()
                .filter_map(|l| l.trim().strip_prefix("test "))
                .filter_map(failed_verdict)
                .map(str::to_string),
        );
        let ran: Vec<String> = got
            .into_iter()
            .filter(|n| !log.contains(&format!("FAIL {n} (not run")))
            .collect();
        if ran.is_empty() {
            names.push(format!("<unnamed red of {}>", j.name));
        } else {
            names.extend(ran);
        }
    }
    let _ = d.store.put_test_reds(&p.id, &key, &tree, &names, now_ms());
}

/// The `~ledger` re-runs a daemon started: `(fix task, when (ms), still running)`. A re-run that
/// is still running is not started twice, and one that settled nothing waits an hour. Kept in the
/// [`Daemon`], not by its address in a process-wide list: a later daemon can get the address of a
/// dropped one (several run in one process in tests) and would take its record for its own.
pub(crate) type LedgerReruns = Mutex<Vec<(u64, u64, bool)>>;

pub(super) const LEDGER_RETRY_MS: u64 = 3_600_000;

/// The re-runs still waiting for their lease: those of one project that wait together share one
/// run (#3120).
static LEDGER_GROUPS: RerunGroups = RerunGroups::new();

/// The note [`ledger_run`] leaves on an entry whose fix landed and whose test is still red.
pub fn reopened_note_of(fix: u64) -> String {
    format!("task #{fix} landed but this test is still red")
}

/// The note [`ledger_run`] leaves on an entry whose fix was canceled and whose test is red.
fn canceled_note_of(fix: u64) -> String {
    format!("task #{fix} was canceled and this test is still red")
}

/// The name a re-run asks for: a script killed at its limit (`s07 (over 900 s)`) is run as the
/// script; any other entry by its own name.
fn run_name(test: &str) -> String {
    crate::basecheck::over_limit(test).map_or_else(|| test.to_string(), |(id, _)| id)
}

/// The names a re-run of `rows` in `suite` asks for, once each.
fn rerun_names(rows: &[mason_store::LedgerRow], suite: &str) -> Vec<String> {
    let mut names: Vec<String> = rows
        .iter()
        .filter(|r| base_suite(&r.suite) == suite)
        .map(|r| run_name(&r.test))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Lift the timed-out entries (`s07 (over 900 s)`) whose script is among `passed`; a lift by the
/// run's own names does not match them. How many were lifted.
fn lift_timed(
    d: &Daemon,
    stored: &[String],
    rows: &[mason_store::LedgerRow],
    passed: &[String],
) -> usize {
    let timed: Vec<String> = rows
        .iter()
        .filter(|r| {
            let run = run_name(&r.test);
            run != r.test && passed.contains(&run)
        })
        .map(|r| r.test.clone())
        .collect();
    stored
        .iter()
        .map(|s| d.store.ledger_lift(s, &timed).map_or(0, |l| l.len()))
        .sum()
}

/// The fix tasks whose ledger re-run is still owed: a base or exhausted entry naming a task that
/// landed or was canceled (a pass is the only proof either way), not already reopened by a re-run
/// of that task, oldest entry first (#2655). A canceled fix owes one only where the suite can be
/// run; an owner's or a flaky quarantine never does.
pub fn owed_reruns(d: &Daemon) -> Vec<(u64, String, String)> {
    let Ok(w) = d.world() else { return vec![] };
    let mut rows: Vec<_> = d
        .store
        .ledger()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.source != "owner" && r.source != "flaky")
        .filter_map(|r| {
            let n = r.fix_task?;
            let fix = w.tasks.get(&TaskId(n))?;
            let over = match fix.state {
                State::Landed => true,
                State::Canceled => d
                    .current_def(fix.project)
                    .testing
                    .suite(base_suite(&r.suite))
                    .is_some(),
                _ => false,
            };
            let ran = r.note.starts_with(&reopened_note_of(n))
                || r.note.starts_with(&canceled_note_of(n));
            (over && !ran).then_some((r.at, n, r))
        })
        .collect();
    rows.sort_by_key(|(at, n, _)| (*at, *n));
    rows.into_iter()
        .map(|(_, n, r)| (n, r.suite, r.test))
        .collect()
}

/// Start the re-run of `task`'s ledger entries on its own thread, unless one is running or (when
/// not `fresh`) one was tried within the last hour. Whether a thread was started.
pub(super) fn start_ledger_rerun(d: &Arc<Daemon>, task: TaskId, fresh: bool) -> bool {
    // Tells the daemons of one process apart in `LEDGER_GROUPS`, whose open groups live only
    // while a thread holding the daemon runs.
    let me = Arc::as_ptr(d) as usize;
    {
        let mut l = d.ledger_reruns.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();
        if let Some(r) = l.iter().find(|r| r.0 == task.0) {
            if r.2 || (!fresh && now.saturating_sub(r.1) < LEDGER_RETRY_MS) {
                return false;
            }
        }
        l.retain(|r| r.0 != task.0);
        l.push((task.0, now, true));
    }
    // A re-run of the same project already waiting for its lease takes this one along.
    let project = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.project))
        .and_then(|pid| d.project(pid).map(|p| p.id.clone()))
        .unwrap_or_default();
    if !LEDGER_GROUPS.join_or_lead(me, &project, task.0) {
        return true;
    }
    let project2 = project.clone();
    let d2 = d.clone();
    let started = std::thread::Builder::new()
        .name(format!("ledger-{}", task.0))
        .spawn(move || {
            let ran = Mutex::new(vec![task.0]);
            let group = || {
                let mut v = LEDGER_GROUPS.close(me, &project2, task.0);
                if !v.contains(&task.0) {
                    v.insert(0, task.0);
                }
                *ran.lock().unwrap_or_else(|e| e.into_inner()) = v.clone();
                v
            };
            let res = ledger_run_tasks(&d2, task, &group);
            // Closed already on every path that got a lease; this takes the joiners of one that
            // failed before it. Never the group of a later re-run that waits for its own lease:
            // forgotten here, it would be started twice, and the second start deletes the
            // checkout the first one is running in (both use the task's `ledger/wt`).
            let late = LEDGER_GROUPS.close(me, &project2, task.0);
            match res {
                Ok(m) => tracing::info!(task = task.0, "{m}"),
                Err(e) => tracing::warn!(task = task.0, "ledger run: {e}"),
            }
            let tasks = ran.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut l = d2.ledger_reruns.lock().unwrap_or_else(|e| e.into_inner());
            for t in &tasks {
                if let Some(r) = l.iter_mut().find(|r| r.0 == *t) {
                    r.1 = now_ms();
                    r.2 = false;
                }
            }
            // Joined too late to be run: owed again on the next sweep.
            l.retain(|r| !late.contains(&r.0) || tasks.contains(&r.0));
        })
        .is_ok();
    if !started {
        LEDGER_GROUPS.close(me, &project, task.0);
        d.ledger_reruns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| r.0 != task.0);
    }
    started
}

/// Start now the re-runs a landed fix of `project` still owes, running or tried within the hour
/// or not (`mason quarantine rerun`, #2978). The fix tasks whose re-run was started.
pub fn rerun_owed_for(d: &Arc<Daemon>, project: &str) -> Vec<u64> {
    let Ok(w) = d.world() else { return vec![] };
    let _ = d.store.ledger_adopt_exhausted();
    let mut seen = std::collections::BTreeSet::new();
    owed_reruns(d)
        .into_iter()
        .map(|(n, ..)| n)
        .filter(|n| {
            w.tasks
                .get(&TaskId(*n))
                .and_then(|t| d.project(t.project))
                .is_some_and(|p| p.id == project)
        })
        .filter(|n| seen.insert(*n))
        .filter(|n| start_ledger_rerun(d, TaskId(*n), true))
        .collect()
}

/// Start every owed ledger re-run that is not running. Called from the sweep, so a daemon that
/// restarted mid-re-run picks them up again (#2655). Returns the tasks started.
pub fn resume_owed_reruns(d: &Arc<Daemon>) -> Vec<u64> {
    if d.is_shutting_down() {
        return vec![];
    }
    let _ = d.store.ledger_adopt_exhausted();
    let mut tasks: Vec<u64> = owed_reruns(d).into_iter().map(|(n, ..)| n).collect();
    tasks.dedup();
    let mut seen = std::collections::BTreeSet::new();
    tasks.retain(|n| seen.insert(*n));
    tasks
        .into_iter()
        .filter(|n| start_ledger_rerun(d, TaskId(*n), false))
        .collect()
}

/// After a task lands, run what it skipped and asked to have run later.
pub fn after_landing(d: &Arc<Daemon>, task: TaskId) {
    // A landing may have deleted exit scripts that are on the known-red list.
    lift_deleted_scripts(d);
    // The ledger's tests this task was filed for run once at the new base. The re-run is owed
    // until it settles, so a restart that kills it is made up for by `resume_owed_reruns`.
    let _ = d.store.ledger_adopt_exhausted();
    if d.store.ledger().is_ok_and(|l| {
        l.iter()
            .any(|r| r.fix_task == Some(task.0) && r.source != "owner")
    }) {
        start_ledger_rerun(d, task, true);
    }
    // The commit this task landed, kept on each of its open debts: the task's branch may be
    // gone by the time a later green could close them.
    if let Ok(rows) = d.store.debts(Some(task.0), true) {
        for r in rows.iter().filter(|r| r.landed.is_empty()) {
            let p = d
                .project_id_by_name(&r.project)
                .and_then(|id| d.project(id).cloned());
            if let Some(c) = p.and_then(|p| {
                git::run(
                    &p.path,
                    &[
                        "rev-parse",
                        "--verify",
                        &format!("{}^{{commit}}", p.branch(task.0)),
                    ],
                )
                .ok()
            }) {
                let _ = d.store.set_debt_landed(r.id, c.trim());
            }
        }
    }
    // A landing may be what a suite's green was waiting for: the debt-settle loop closes what
    // is now proven. No thread per landing: thirty of them at once jammed the store (2026-12-14).
    request_settle(d);
    let Ok(rows) = d.store.debts(Some(task.0), true) else {
        return;
    };
    // Every open debt of the landed task is paid, not only the deferred ones: a skipped
    // check is run once at the new base, so a skip never stays owed for good (s426).
    // The `debt-pay` loop pays the queue one debt at a time, and `pay` itself runs one at a
    // time behind the test step's slots: a batch of test-skipped tasks must not start a full
    // run per debt at once. After a restart the queue is empty; `run_idle_debts` (first pass
    // within a minute of start, then every `debt_interval`) pays the open landed debts by suite.
    for r in rows {
        // Left for the scheduled full test: it pays and closes the debt.
        if r.reason.starts_with(OWED_TO_FULL_TEST) {
            continue;
        }
        d.debt_pay_queue.enqueue(r.id);
    }
}

/// Debts waiting to be paid by the `debt-pay` loop, and the one it is paying now.
#[derive(Default)]
pub struct PayQueue {
    inner: Mutex<PayQueueState>,
}

#[derive(Default)]
struct PayQueueState {
    queued: std::collections::VecDeque<u64>,
    /// How many debts at the front of `queued` the owner asked for.
    owner: usize,
    current: Option<u64>,
}

impl PayQueue {
    fn state(&self) -> std::sync::MutexGuard<'_, PayQueueState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queue a debt; `false` when it is already queued or being paid.
    pub fn enqueue(&self, id: u64) -> bool {
        let mut s = self.state();
        if s.current == Some(id) || s.queued.contains(&id) {
            return false;
        }
        s.queued.push_back(id);
        true
    }

    /// The next debt to pay, in order; `None` when the queue is empty or a debt is being paid
    /// (that is what makes payments one at a time, whoever asks).
    pub fn take(&self) -> Option<u64> {
        let mut s = self.state();
        if s.current.is_some() {
            return None;
        }
        let id = s.queued.pop_front()?;
        s.owner = s.owner.saturating_sub(1);
        s.current = Some(id);
        Some(id)
    }

    /// Queue a debt the owner asked to pay: behind the payment in progress and the owner's
    /// earlier requests, ahead of every debt a landing queued. A debt a landing queued moves up;
    /// no debt is queued twice. `false` when it is being paid now (nothing is queued).
    pub fn enqueue_owner(&self, id: u64) -> bool {
        let mut s = self.state();
        if s.current == Some(id) {
            return false;
        }
        if let Some(i) = s.queued.iter().position(|q| *q == id) {
            if i < s.owner {
                return true;
            }
            s.queued.remove(i);
        }
        let at = s.owner;
        s.queued.insert(at, id);
        s.owner += 1;
        true
    }

    /// How many payments come before this debt: the one in progress and the debts queued ahead
    /// of it. `Some(0)` for the debt being paid; `None` for a debt not in the queue.
    pub fn position(&self, id: u64) -> Option<usize> {
        let s = self.state();
        if s.current == Some(id) {
            return Some(0);
        }
        let i = s.queued.iter().position(|q| *q == id)?;
        Some(i + usize::from(s.current.is_some()))
    }

    /// Whether the debt is the one being paid from this queue.
    pub fn is_current(&self, id: u64) -> bool {
        self.state().current == Some(id)
    }

    /// The debt taken last has been paid or given up.
    pub fn finish(&self, id: u64) {
        let mut s = self.state();
        if s.current == Some(id) {
            s.current = None;
        }
    }

    /// Debts queued, not counting the one being paid.
    pub fn len(&self) -> usize {
        self.state().queued.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Pay what is queued, one debt at a time, with `pay_one`; `stop` ends it early. Returns how
/// many debts it took.
fn drain_pay_queue(q: &PayQueue, stop: &dyn Fn() -> bool, mut pay_one: impl FnMut(u64)) -> usize {
    let mut n = 0;
    while !stop() {
        let Some(id) = q.take() else {
            break;
        };
        // Finished however `pay_one` ends, a panic included: a debt left out would hold every
        // later one back for good.
        struct Finish<'a>(&'a PayQueue, u64);
        impl Drop for Finish<'_> {
            fn drop(&mut self) {
                self.0.finish(self.1);
            }
        }
        let _finish = Finish(q, id);
        pay_one(id);
        n += 1;
    }
    n
}

/// The one thread that pays the debts landings queued ([`after_landing`]).
pub fn spawn_debt_pay(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "debt-pay", move |weak| {
        crate::bg::sleep(Duration::from_millis(500));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        drain_pay_queue(&d.debt_pay_queue, &|| d.is_shutting_down(), |id| {
            match pay(&d, id) {
                Ok(m) => tracing::info!(debt = id, "{m}"),
                Err(e) => tracing::warn!(debt = id, "deferred run: {e}"),
            }
            // What the payment recorded may close this and other debts.
            request_settle(&d);
        });
        true
    });
}

/// The tests of `persistent` that the known-red ledger holds, unexpired, for `suite` (and that
/// are not quarantined already) and that fail the way the entry records: red on develop, not a
/// batch's doing. An entry with no error recorded matches by name.
pub(super) fn ledger_red_tests(
    d: &Daemon,
    suite: &str,
    persistent: &[String],
    errors: &[(String, String)],
    quarantined: &[String],
    now_ms: u64,
) -> Vec<String> {
    let held =
        crate::knownred::base_entries(&crate::knownred::known_at_time(&d.store, suite, now_ms));
    ledger_matches(&held, persistent, errors, quarantined)
}

/// The tests of `ledger_red` whose entry records no error.
pub(super) fn unrecorded_red(
    d: &Daemon,
    suite: &str,
    ledger_red: &[String],
    now_ms: u64,
) -> Vec<String> {
    let held =
        crate::knownred::base_entries(&crate::knownred::known_at_time(&d.store, suite, now_ms));
    ledger_red
        .iter()
        .filter(|t| held.iter().any(|(n, e)| n == *t && e.is_empty()))
        .cloned()
        .collect()
}

/// The pure part of [`ledger_red_tests`]: `held` is `(test, recorded error)`.
pub(super) fn ledger_matches(
    held: &[(String, String)],
    persistent: &[String],
    errors: &[(String, String)],
    quarantined: &[String],
) -> Vec<String> {
    persistent
        .iter()
        .filter(|t| {
            if quarantined.contains(t) {
                return false;
            }
            let Some((_, was)) = held.iter().find(|(n, _)| n == *t) else {
                return false;
            };
            if was.is_empty() {
                return true;
            }
            let here = errors
                .iter()
                .find(|(n, _)| n == *t)
                .map_or("", |(_, e)| e.as_str());
            let (a, b) = (basered::normalise(was), basered::normalise(here));
            !a.is_empty() && a == b
        })
        .cloned()
        .collect()
}

/// The note for failures the ledger excused without a rerun or a base run: each test with the
/// fix task the ledger names for it. Empty when `tests` is.
pub(super) fn ledger_excused_note(d: &Daemon, suite: &str, tests: &[String]) -> String {
    if tests.is_empty() {
        return String::new();
    }
    let rerun = format!("{suite}~ledger");
    let rows = d.store.ledger().unwrap_or_default();
    ledger_note_text(tests, &|t| {
        rows.iter()
            .filter(|r| r.suite == suite || r.suite == rerun)
            .filter(|r| r.test == t && r.source == "base")
            .find_map(|r| r.fix_task)
    })
}

/// The pure part of [`ledger_excused_note`].
pub(super) fn ledger_note_text(tests: &[String], fix_of: &dyn Fn(&str) -> Option<u64>) -> String {
    if tests.is_empty() {
        return String::new();
    }
    let named: Vec<String> = tests
        .iter()
        .map(|t| match fix_of(t) {
            Some(n) => format!("{t} (fix task #{n})"),
            None => format!("{t} (no fix task yet)"),
        })
        .collect();
    format!(
        " Excused by the known-red ledger, not rerun and not run at the base: {}.",
        named.join(", ")
    )
}

/// `base`, the tests that failed at the merge base, with the ledger's reds added: they are red
/// on develop too, failing the way this run fails them. `None` stays `None` when the ledger
/// adds nothing.
pub(super) fn merge_ledger_red(
    base: Option<Vec<(String, String)>>,
    ledger_red: &[String],
    errors: &[(String, String)],
) -> Option<Vec<(String, String)>> {
    if ledger_red.is_empty() {
        return base;
    }
    let mut b = base.unwrap_or_default();
    for t in ledger_red {
        if !b.iter().any(|(n, _)| n == t) {
            let e = errors
                .iter()
                .find(|(n, _)| n == t)
                .map_or(String::new(), |(_, e)| e.clone());
            b.push((t.clone(), e));
        }
    }
    Some(b)
}

/// What the note of a failure excused as also failing at the base says before its commit.
pub(super) const BASE_EXCUSED_MARK: &str = "excused, also failing at the merge base (";

/// The ledger tests a not-green `~ledger` re-run shows to be still red. A named test is red
/// only when the parsed results (or the run's failing list) name it; a pseudo-test (`build`, a
/// banner) only when the run really failed with no test named. A run that could not tell (setup
/// failure, vacuous, stopped, network) reopens nothing: no substring match on the output, since
/// a suite called `build-x` contains `build`.
pub(super) fn reopened(tests: &[String], run: &SuiteRun) -> Vec<String> {
    let named: Vec<&str> = match run {
        // A script the runner never started (`sN (not run: out of time; ...)`) failed nothing:
        // an unfinished run proves nothing either way, so it leaves the entry owed.
        SuiteRun::Product { failing, .. } => failing
            .iter()
            .map(String::as_str)
            .filter(|n| crate::exhausted::ran(n))
            .collect(),
        SuiteRun::Done {
            results: Some(res), ..
        } => res
            .cases
            .iter()
            .filter(|c| matches!(c.status, mason_testing::Status::Fail(_)))
            .map(|c| c.name.as_str())
            .filter(|n| crate::exhausted::ran(n))
            .collect(),
        // A re-run is on the base itself, so its failing tests come back as "also failing at
        // the merge base" and are named only in that note.
        SuiteRun::Done {
            outcome: SuiteOutcome::Excused,
            results: None,
            notes,
        } => notes
            .iter()
            .filter_map(|n| n.split_once(BASE_EXCUSED_MARK))
            .filter_map(|(_, rest)| rest.split_once("): "))
            .flat_map(|(_, list)| list.split(" Fix: ").next().unwrap_or("").split(", "))
            .collect(),
        _ => vec![],
    };
    // A nameless red whose only reason is the clock says nothing about the test either.
    let whole_failure = matches!(
        run,
        SuiteRun::Product {
            red: Some((RedKind::Build | RedKind::Nameless, why)),
            ..
        } if why.as_str() != RAN_OUT_OF_TIME
    ) || (matches!(run, SuiteRun::Product { .. }) && !named.is_empty());
    tests
        .iter()
        .filter(|t| {
            if crate::baselift::is_pseudo(t) {
                whole_failure
            } else {
                named.iter().any(|n| run_name(n) == run_name(t))
            }
        })
        .cloned()
        .collect()
}

/// The tests of `asked` this run executed itself and passed: not one credited from another run.
fn ran_and_passed(asked: &[String], results: &Results) -> Vec<String> {
    results
        .cases
        .iter()
        .filter(|c| c.status == mason_testing::Status::Pass && !c.credited)
        .filter(|c| asked.contains(&c.name))
        .map(|c| c.name.clone())
        .collect()
}

/// The test-wait floor, in seconds, of a `~ledger` re-run (#1380): its tests are expected to
/// fail, and one that waits for something that never comes would sit out the whole floor of an
/// ordinary run. `MASON_LEDGER_MIN_WAIT_S` in the daemon's environment overrides it.
pub(super) const LEDGER_MIN_WAIT_S: u64 = 120;

/// How many runs one suite of a `~ledger` re-run may make while scripts are still not run.
pub(super) const LEDGER_CONTINUE_ROUNDS: u32 = 8;

/// The floor [`LEDGER_MIN_WAIT_S`] stands for, given the override's value: anything but a
/// whole number of seconds above zero leaves the default, as the tests' `floor_from` does.
pub(super) fn ledger_floor(over: Option<&str>) -> u64 {
    over.and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(LEDGER_MIN_WAIT_S)
}

/// What a `~ledger` re-run adds to its commands' environment. It replaces an inherited value
/// and the project's `[remote_runs] test_env` one; no other run is given it.
pub(super) fn ledger_env(floor_s: u64) -> Vec<(String, String)> {
    vec![("MASON_TEST_MIN_WAIT_S".to_string(), floor_s.to_string())]
}

/// Run the ledger's tests for fix `task` once on the base branch's tip. A test that passes
/// is lifted. One still red reopens its entry with a note beside the fix task and gets a
/// follow-up task that links it. A test the run did not execute stays as it is.
pub fn ledger_run(d: &Arc<Daemon>, task: TaskId) -> Result<String, String> {
    ledger_run_tasks(d, task, &|| vec![task.0])
}

/// [`ledger_run`] for `leader` and the fix tasks `group` names once the lease is held: one
/// lease, at most [`LEDGER_MAX_UNITS`] shards, one run per suite naming every entry's test, and
/// each entry credited from that run (#3120).
fn ledger_run_tasks(
    d: &Arc<Daemon>,
    leader: TaskId,
    group: &dyn Fn() -> Vec<u64>,
) -> Result<String, String> {
    let task = leader;
    // A script deleted from the base names no failing test when re-run: lift it instead.
    lift_deleted_scripts(d);
    let rows: Vec<_> = d
        .store
        .ledger()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|r| r.fix_task == Some(task.0) && r.source != "owner")
        .collect();
    if rows.is_empty() {
        return Ok("nothing in the ledger for this task".into());
    }
    let pid = d
        .world()
        .map_err(|e| e.to_string())?
        .tasks
        .get(&task)
        .map(|t| t.project)
        .ok_or("no such task")?;
    let p = d.project(pid).ok_or("its project is gone")?.clone();
    let def = d.current_def(pid);
    // The re-run is owed work, like a debt payment: its runner units come out of the `gha-debt`
    // cap and are asked for in the debts band, behind every task's checks and test steps. Held
    // under each suite's own needs: the first suite's here, a later suite's when it comes to run.
    let debt_units =
        crate::remote::remote_cfg(d, &p.id).map_or(DEFAULT_DEBT_UNITS, |r| r.debt_units);
    let first = rows
        .first()
        .and_then(|r| def.testing.suite(base_suite(&r.suite)))
        .cloned()
        .map(|mut s| {
            s.shards = shared_units(s.shards, debt_units);
            s
        });
    let debt_units = shared_units(u32::MAX, debt_units);
    // While the project is frozen, a re-run that would lift it goes in the landing band, oldest
    // entry first (#2978).
    let frozen = d
        .world()
        .is_ok_and(|w| crate::attention::project_frozen(d, &w, &p.id, now_ms()));
    let at = if frozen {
        rows.iter().map(|r| r.at).min().unwrap_or_else(now_ms)
    } else {
        now_ms()
    };
    let hold_for = |s: Option<&Suite>| {
        hold_for_debt(
            d,
            &def,
            &p.id,
            task,
            task.0,
            at,
            s,
            debt_units,
            &format!("debt ledger re-run for #{}", task.0),
            frozen,
            &|| !d.is_shutting_down(),
            None,
        )
    };
    let mut held_for = rows.first().map(|r| base_suite(&r.suite).to_string());
    let lease = hold_for(first.as_ref());
    // Whoever waited with this re-run is in the run; the ones after it start another.
    let tasks = group();
    let mut lease = lease?;
    let rows: Vec<_> = d
        .store
        .ledger()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|r| r.fix_task.is_some_and(|f| tasks.contains(&f)) && r.source != "owner")
        .collect();
    if rows.is_empty() {
        return Ok("nothing in the ledger for these tasks".into());
    }
    // Dispatched now: a takeover waits for it (queued ones are resumed after the restart).
    let _running = crate::update_plan::ledger_rerun_started(d);
    if p.remote.is_some() {
        let _ = d.fetch_remote(pid);
    }
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()])
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();
    // Again on the fetched tip, then what is left of the ledger.
    lift_deleted_scripts(d);
    let left = d.store.ledger().map_err(|e| e.to_string())?;
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|r| left.iter().any(|l| l.suite == r.suite && l.test == r.test))
        .collect();
    if rows.is_empty() {
        return Ok("nothing left in the ledger for these tasks".into());
    }
    let dir = d.cfg.task_dir(task.0).join("ledger");
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        // A `worktree add` that was killed leaves its entry locked, which neither a remove nor
        // a prune clears: every later re-run of this task would fail on it. This checkout is
        // this run's own, so nobody else locked it.
        let _ = git::run(&p.path, &["worktree", "unlock", &wt.to_string_lossy()]);
        git::remove_worktree(&p.path, &wt);
        git::run(
            &p.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
        )
        .map_err(|e| e.to_string())?;
    }
    if let Err(e) = crate::jobs::setup_own_checkout(&def, &wt) {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        return Err(e);
    }
    let floor_s = ledger_floor(std::env::var("MASON_LEDGER_MIN_WAIT_S").ok().as_deref());
    let (_yieldable, yield_flag) = Yieldable::new(&format!("ledger{}", task.0), 0);
    let mut who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: dir.clone(),
        id_prefix: format!("ledger{}", task.0),
        sink: None,
        env: ledger_env(floor_s),
        trust_base: true,
        fresh: false,
        candidate: false,
        credit: true,
        members: Members::default(),
        reuse: None,
        stop: Some(yield_flag.clone()),
        own_files: vec![],
        rerun_on: Default::default(),
        cut: Default::default(),
        cover: Cover {
            giver: lease.as_ref().map(|l| l.giver()),
            runners: lease.as_ref().and_then(|l| l.granted_runners()),
            ..Cover::default()
        },
        local_passes: false,
        flake_task: None,
    };
    let tree = Tree {
        tree: git::run(&wt, &["rev-parse", "HEAD^{tree}"])
            .map(|s| s.trim().to_string())
            .map_err(|e| e.to_string())?,
        base: tip.clone(),
    };
    let mut report = vec![];
    // An entry may be stored under `<suite>~ledger`: it is a test of `<suite>` like any other.
    let mut suites: Vec<String> = rows
        .iter()
        .map(|r| base_suite(&r.suite).to_string())
        .collect();
    suites.sort();
    suites.dedup();
    for name in suites {
        let tests = rerun_names(&rows, &name);
        let suite_rows: Vec<_> = rows
            .iter()
            .filter(|r| base_suite(&r.suite) == name)
            .cloned()
            .collect();
        // A pass lifts the test under both names an entry may be stored by.
        let stored = [name.clone(), format!("{name}~ledger")];
        let Some(suite) = def.testing.suite(&name) else {
            report.push(format!(
                "{name}: not a suite of the definition; left in place"
            ));
            continue;
        };
        // A separate name, so the evidence and the base cache of the whole suite are not
        // taken by a run of a few tests.
        let mut s = suite.clone();
        s.name = format!("{name}~ledger");
        s.min_tests = 1;
        s.shards = shared_units(s.shards, debt_units);
        if held_for.as_deref() != Some(name.as_str()) {
            // Give back the earlier suite's units, then ask for this suite's own.
            drop(lease.take());
            lease = match hold_for(Some(&s)) {
                Ok(l) => l,
                Err(e) => {
                    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    git::remove_worktree(&p.path, &wt);
                    return Err(e);
                }
            };
            who.cover.giver = lease.as_ref().map(|l| l.giver());
            who.cover.runners = lease.as_ref().and_then(|l| l.granted_runners());
            held_for = Some(name.clone());
        }
        // What this suite still has to answer; an exit-scripts run that stops `out of time`
        // continues with the scripts it never ran (#2655).
        let mut remaining = tests.clone();
        let mut early_red: Vec<String> = vec![];
        let mut rounds = 0u32;
        let r = loop {
            // The exit scripts run only the ledger's scripts, not the suite's whole pick.
            s.command = rerun_command(suite, &remaining, false);
            tracing::info!(
                task = task.0,
                suite = %s.name,
                "ledger run with MASON_TEST_MIN_WAIT_S={floor_s}"
            );
            let began = std::time::Instant::now();
            let r = run_suite(&who, &p.path, &lock, &def, &s, &wt, &tree, &mut |_| {});
            // Only a run that ran and finished has a wall time to report: not one stopped, cut
            // off by the network, or answered from the evidence of an earlier run.
            let ran = match &r {
                SuiteRun::Done { outcome, .. } => {
                    !matches!(outcome, SuiteOutcome::Reused | SuiteOutcome::Skipped)
                }
                SuiteRun::Product { .. } => true,
                SuiteRun::Gone | SuiteRun::Network { .. } => false,
            };
            if ran {
                let ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
                if let Err(e) =
                    d.store
                        .record_ledger_run(&p.id, task.0, &s.name, ms, floor_s, now_ms())
                {
                    tracing::warn!(task = task.0, "ledger run time not recorded: {e}");
                }
            }
            rounds += 1;
            // For the card of a red full run only, and before any entry is lifted: a run on
            // this Mac writes no green.
            if let (
                true,
                SuiteRun::Done {
                    results: Some(res), ..
                },
            ) = (ran, &r)
            {
                crate::full_settled::note_ledger_passes(
                    &d.store,
                    &p.id,
                    &tip,
                    &ran_and_passed(&remaining, res),
                );
            }
            if let (true, SuiteRun::Product { failing, .. }) =
                (is_exit_runner(suite) && rounds < LEDGER_CONTINUE_ROUNDS, &r)
            {
                let (ran_red, not_run) = split_unrun_names(failing);
                let unrun: Vec<&str> = not_run.iter().map(|n| exit_id(n)).collect();
                if !unrun.is_empty() {
                    let (still, answered): (Vec<String>, Vec<String>) = remaining
                        .iter()
                        .cloned()
                        .partition(|t| unrun.contains(&exit_id(t)));
                    if !still.is_empty() {
                        // A script that was asked for, ran and is not named failed nothing.
                        let (red, passed): (Vec<String>, Vec<String>) = answered
                            .into_iter()
                            .partition(|t| ran_red.iter().any(|f| exit_id(f) == exit_id(t)));
                        if !passed.is_empty() {
                            // A script the checkout does not hold did not run.
                            let held: Vec<String> = passed
                                .iter()
                                .filter(|t| {
                                    wt.join(format!("scripts/exit/{}.sh", exit_id(t))).is_file()
                                })
                                .cloned()
                                .collect();
                            crate::full_settled::note_ledger_passes(&d.store, &p.id, &tip, &held);
                            for s in &stored {
                                let _ = d.store.ledger_lift(s, &passed);
                            }
                            lift_timed(d, &stored, &suite_rows, &held);
                        }
                        early_red.extend(red);
                        report.push(format!(
                            "{name}: {} script(s) not run (out of time), continuing",
                            still.len()
                        ));
                        remaining = still;
                        continue;
                    }
                }
            }
            break r;
        };
        let tests: Vec<String> = remaining.iter().chain(early_red.iter()).cloned().collect();
        let mut reopen = reopened(&remaining, &r);
        reopen.extend(early_red.iter().cloned());
        let red = match r {
            // Answered from elsewhere: nothing ran here, so nothing is lifted and it is not
            // "not green". An earlier round's red still reopens.
            SuiteRun::Done {
                outcome: SuiteOutcome::Reused,
                notes,
                ..
            } => {
                report.push(format!("{name}: not run; left in place"));
                if early_red.is_empty() {
                    continue;
                }
                notes.join("; ")
            }
            SuiteRun::Done {
                outcome: SuiteOutcome::Proven,
                results: Some(res),
                ..
            } => {
                let n: usize = stored
                    .iter()
                    .map(|s| lift_proven(d, s, &res).len())
                    .sum::<usize>()
                    + lift_timed(d, &stored, &suite_rows, &ran_and_passed(&tests, &res));
                report.push(format!("{name}: green, lifted {n} entries"));
                continue;
            }
            SuiteRun::Done { notes, results, .. } => {
                // A red run still answers for the tests that passed in it (#2655).
                let n: usize = results.as_ref().map_or(0, |res| {
                    stored
                        .iter()
                        .map(|s| lift_proven(d, s, res).len())
                        .sum::<usize>()
                        + lift_timed(d, &stored, &suite_rows, &ran_and_passed(&tests, res))
                });
                report.push(format!("{name}: not green, lifted {n} entries"));
                tracing::info!(suite = %name, lifted = n, "ledger re-run lifted entries");
                notes.join("; ")
            }
            SuiteRun::Product { feedback, .. } => feedback,
            SuiteRun::Gone => {
                report.push(format!("{name}: stopped"));
                // Stopped for waiting work: the ledger entries stay as they are.
                if yield_flag.load(Ordering::SeqCst) {
                    break;
                }
                continue;
            }
            SuiteRun::Network { line, .. } => {
                report.push(format!("{}; left in place", network_reason(&name, &line)));
                continue;
            }
        };
        let seen_tail = tail(&red, 30);
        // Kept so a reopen (or a re-run that settled nothing) can be checked afterwards.
        let _ = std::fs::write(
            d.cfg.task_dir(task.0).join(format!(
                "ledger-rerun-{}.txt",
                name.replace(['/', ':'], "_")
            )),
            &seen_tail,
        );
        if reopen.is_empty() {
            report.push(format!(
                "{name}: not green, but no test named as failing; left in place"
            ));
            continue;
        }
        for row in suite_rows.iter().filter(|r| {
            let run = run_name(&r.test);
            tests.contains(&run) && reopen.contains(&run)
        }) {
            let t = &row.test;
            let fix = row.fix_task.unwrap_or(task.0);
            let canceled = d.world().is_ok_and(|w| {
                w.tasks
                    .get(&TaskId(fix))
                    .is_some_and(|x| x.state == State::Canceled)
            });
            let why = if canceled {
                canceled_note_of(fix)
            } else {
                reopened_note_of(fix)
            };
            let note = format!("{why} at {}", &tip[..tip.len().min(10)]);
            let _ = d.store.ledger_reopen(&row.suite, t, &note, now_ms());
            let _ = std::fs::write(
                d.cfg.task_dir(fix).join(format!(
                    "ledger-reopened-{}.txt",
                    t.replace(['/', ':'], "_")
                )),
                &note,
            );
            let seen = crate::basecheck::Seen {
                project: pid,
                project_name: &p.id,
                task: 0,
                step: &name,
                base: &tip,
                cmd: &suite.command,
                log_tail: &seen_tail,
                run: None,
                follows: Some(fix),
            };
            crate::basecheck::follow_up(d, &row.suite, &seen, t);
        }
        report.push(format!("{name}: red"));
    }
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    }
    Ok(report.join("; "))
}

/// A batch's reuse (s707): build every package's targets, then leave out of the run those green
/// on the same inputs (`full`: none, but each is recorded). `None` runs the suite as it is.
pub(super) fn batch_reuse(
    who: &Who,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    full: bool,
) -> Option<(Suite, crate::reuse::Plan)> {
    let d = &who.d;
    let test = d
        .project_id_by_name(&p.id)
        .and_then(|pid| crate::jobs::test_commands(d, def, pid, None))
        .map(|t| t.test);
    let s = with_project_test(suite, test.as_deref()).ok()?;
    let dc = s
        .dev_command
        .as_deref()
        .filter(|c| crate::scope::wants_tests(c))?;
    let env: Vec<(String, String)> = std::env::vars().collect();
    let ws = crate::reuse::Workspace::open(wt, target_dir_hint(&s).as_deref(), &env)?;
    let groups: Vec<String> = ws
        .pkg_names()
        .into_iter()
        .map(|n| format!("-p {n}"))
        .collect();
    if groups.is_empty() || !crate::knownred::known_for(&d.store, &s.name).is_empty() {
        return None;
    }
    let all = crate::scope::Narrow::Targets(groups.clone());
    if let Some(db) = s.dev_build.as_deref().or(s.build.as_deref()) {
        let b = crate::scope::expand(db, &all, true);
        if !matches!(run_build(who, &s, &b, 0, wt), Built::Ok) {
            return None;
        }
    }
    let tag = format!(
        "{}\n{dc}\n{}\n{}",
        s.name,
        s.dev_build.as_deref().unwrap_or(""),
        s.build.as_deref().unwrap_or("")
    );
    let plan = crate::reuse::plan(&ws, &p.id, &s.name, &groups, &tag, &|label, key| {
        if full {
            return None;
        }
        d.store
            .target_green(&p.id, &s.name, label, key)
            .ok()
            .flatten()
    });
    let mut run = s.clone();
    if !plan.reused.is_empty() {
        run.command = crate::scope::expand(
            dc,
            &crate::scope::Narrow::Targets(plan.groups.clone()),
            false,
        );
        run.min_tests = 1;
        run.narrowed = true;
    }
    Some((run, plan))
}

// ---- Per-test evidence of daemon-run snapshot runs (#2871, decision 2864) ----

/// What one daemon-run run of a suite says about its tests, for the store's `test_greens`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct TestEvidence {
    /// Always [`GREEN_KIND`]: the host that ran it is not part of the key (#3124).
    pub kind: &'static str,
    pub greens: Vec<String>,
    pub reds: Vec<String>,
    /// How many tests the whole suite holds on this tree, when this run executed all of them.
    pub listing: Option<usize>,
}

/// The suite definition's own hash for the evidence key: of the definition's suite of that name,
/// never the narrowed or project-test-filled copy a step runs (its `command` differs per task).
pub fn evidence_hash_of(def: &Definition, suite: &Suite) -> String {
    evidence_hash(def, suite)
}

/// As [`evidence_hash_of`], for this module's callers.
pub(super) fn evidence_hash(def: &Definition, suite: &Suite) -> String {
    suite_def_hash(def, def.testing.suite(&suite.name).unwrap_or(suite))
}

/// How many tests the shards of this output left out because they were credited.
pub(super) fn credited_not_run(output: &str) -> usize {
    output
        .lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("test-shard: ")?;
            rest.strip_suffix(" credited test(s) not run")?
                .parse::<usize>()
                .ok()
        })
        .sum()
}

/// The name in what follows `test ` on a `FAILED` line, with or without the ` <0.123s>` that
/// `--report-time` adds.
fn failed_verdict(rest: &str) -> Option<&str> {
    let untimed = match rest.rsplit_once(" <") {
        Some((head, time)) if time.ends_with("s>") => head,
        _ => rest,
    };
    untimed.strip_suffix(" ... FAILED")
}

/// Names libtest printed as `FAILED` at any point of the output: a test that failed and passed
/// on an in-place repeat is flaky, so red on the tree.
pub(super) fn failed_lines(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("test ")?;
            let name = failed_verdict(rest)?;
            (!name.is_empty() && !name.contains(' ')).then(|| name.to_string())
        })
        .collect()
}

/// What a run proves about its tests, or `None` when it is no evidence: a run in the agent's
/// worktree, and an `exit-scripts` run that read the exit or task cache. A name that is known
/// red or quarantined, a pass marked credited (`(cached)`, `(from cargo-workspace)`), and a
/// test that failed anywhere in the output are never a green.
pub(super) fn evidence_of(
    suite: &Suite,
    env: &[(String, String)],
    ran: &Ran,
    j: &Judged,
    known: &[String],
    whole: bool,
) -> Option<TestEvidence> {
    ran.ran_on.as_ref()?;
    passes_of(suite, env, ran, j, known, whole)
}

/// An `exit-scripts` run whose passes are not the test step's: it left out the cargo parts of
/// the scripts because the cargo suite ran beside them.
pub(super) fn exit_run_leaves_none(suite: &Suite, env: &[(String, String)]) -> bool {
    suite.name == "exit-scripts"
        && (env.iter().any(|(k, _)| {
            k == TESTS_ALREADY_RAN_ENV || k == CARGO_ONLY_DEFER_ENV || k == CARGO_ONLY_PASSED_ENV
        }) || suite.command.contains("MASON_TESTS_ALREADY_RAN=")
            || suite.command.contains("MASON_CARGO_ONLY_DEFER="))
}

/// [`evidence_of`] wherever the run was: what it saw pass and fail, by the same rules.
fn passes_of(
    suite: &Suite,
    env: &[(String, String)],
    ran: &Ran,
    j: &Judged,
    known: &[String],
    whole: bool,
) -> Option<TestEvidence> {
    // A develop-side exit-scripts run leaves evidence (#3127): its cache is keyed on the tree, so
    // a cached pass is a pass on this tree. Not when the scripts left out their cargo parts
    // because the cargo suite ran beside them: those passes are not the test step's.
    if exit_run_leaves_none(suite, env) {
        return None;
    }
    let mut reds: Vec<String> = j.results.failed_names();
    reds.extend(failed_lines(&j.output));
    reds.sort();
    reds.dedup();
    let finished = run_finished(ran);
    // Of a cut split run, only what passed in a shard that finished by itself (#3848).
    let shard_passes: std::collections::BTreeSet<String> = ran
        .step
        .as_ref()
        .filter(|s| !finished && ran.stalled.is_none() && !s.finished_output.is_empty())
        .and_then(|s| parse(suite.parser, &s.finished_output, suite).ok())
        .map(|r| passed_names(&r).into_iter().collect())
        .unwrap_or_default();
    let mut greens: Vec<String> = if finished || !shard_passes.is_empty() {
        j.results
            .cases
            .iter()
            .filter(|c| finished || shard_passes.contains(&c.name))
            .filter(|c| c.status == mason_testing::Status::Pass && !c.credited)
            .map(|c| c.name.clone())
            .filter(|n| !known.contains(n) && reds.binary_search(n).is_err())
            .collect()
    } else {
        vec![]
    };
    greens.sort();
    greens.dedup();
    // The whole suite ran to its end and passed: the total is a complete listing.
    let complete = whole
        && finished
        && ran.resumed.is_none()
        && ran.code == 0
        && matches!(j.verdict, Verdict::Green)
        && reds.is_empty();
    let listing = complete.then(|| j.results.executed() + credited_not_run(&j.output));
    Some(TestEvidence {
        kind: GREEN_KIND,
        greens,
        reds,
        listing,
    })
}

/// What a testing step's own run on this Mac saw pass, kept under [`LOCAL_STEP_KIND`] for the
/// landing of its task. The caller has checked that the worktree held exactly `tree` when the run
/// started and when it ended. A run that was cut leaves no pass; a red only takes back an earlier
/// pass of the name.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_local_passes(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    suite: &Suite,
    env: &[(String, String)],
    task: u64,
    tree: &str,
    ran: &Ran,
    j: &Judged,
    known: &[String],
) {
    let Some(ev) = passes_of(suite, env, ran, j, known, false) else {
        return;
    };
    let family = family_hash(def, suite);
    let _ = store.drop_test_greens(project, &family, tree, LOCAL_STEP_KIND, &ev.reds);
    if run_finished(ran) {
        let _ = store.put_test_greens(
            project,
            &family,
            tree,
            LOCAL_STEP_KIND,
            &ev.greens,
            task,
            now_ms(),
        );
    }
}

/// Write `ev` to the store under the key (`def_hash`, `tree`).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn write_evidence(
    store: &mason_store::Store,
    project: &str,
    def_hash: &str,
    tree: &str,
    task: u64,
    run: &str,
    ev: &TestEvidence,
    now: u64,
) {
    write_evidence_keyed(store, project, def_hash, def_hash, tree, task, run, ev, now);
}

/// [`write_evidence`] with the suite family's key for the per-test rows (`family`) apart from the
/// suite's own key for the complete listing (`own`): a unit run's listing says nothing of what a
/// workspace build holds, but its passes are the workspace's passes.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_evidence_keyed(
    store: &mason_store::Store,
    project: &str,
    own: &str,
    family: &str,
    tree: &str,
    task: u64,
    run: &str,
    ev: &TestEvidence,
    now: u64,
) {
    let _ = store.put_test_reds(project, family, tree, &ev.reds, now);
    let _ = store.put_test_greens(project, family, tree, ev.kind, &ev.greens, task, now);
    if let Some(n) = ev.listing {
        let _ = store.put_test_green_run(project, own, tree, ev.kind, n, run, now);
    }
}

/// Record a judged run of a suite as evidence, in the one place its results are parsed.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_evidence(
    who: &Who,
    def: &Definition,
    suite: &Suite,
    tree: &Tree,
    ran: &Ran,
    j: &Judged,
    known: &[String],
    run: &str,
    whole: bool,
) {
    let Some(ev) = evidence_of(suite, &who.env, ran, j, known, whole) else {
        return;
    };
    write_evidence_keyed(
        &who.d.store,
        &who.project,
        &evidence_hash(def, suite),
        &family_hash(def, suite),
        &tree.tree,
        who.task.map_or(0, |t| t.0 .0),
        run,
        &ev,
        now_ms(),
    );
}

/// The tests a finished local `run_check` of `suite` saw pass, kept under [`DEVELOP_KIND`] for
/// the testing step's test groups. `tree` holds the worktree as the run saw it. Nothing else
/// reads them, and a local red is not evidence: it only takes back an earlier pass of the name.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_develop_passes(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    suite: &Suite,
    task: u64,
    tree: &str,
    run: &str,
    passed: bool,
    log: &str,
    env: &[(String, String)],
    known: &[String],
    cwd: &Path,
) {
    let ran = Ran {
        code: if passed { 0 } else { 1 },
        signal: 0,
        output: log.to_string(),
        stop: Stop::No,
        timed_out: false,
        stalled: None,
        stacks: None,
        ran_ms: None,
        narrowed: true,
        resumed: None,
        ran_on: Some(run.to_string()),
        host: "local".to_string(),
        step: None,
    };
    let j = judge_ran(suite, &ran, cwd);
    let Some(ev) = evidence_of(suite, env, &ran, &j, known, false) else {
        return;
    };
    let family = family_hash(def, suite);
    let _ = store.drop_test_greens(project, &family, tree, DEVELOP_KIND, &ev.reds);
    let _ = store.put_test_greens(
        project,
        &family,
        tree,
        DEVELOP_KIND,
        &ev.greens,
        task,
        now_ms(),
    );
}

/// What an agent's `run_check` run of `suite` proves about its tests, recorded under the key the
/// test step reads. `host` is where it ran (`github`, a node's id, or `local`, which records
/// nothing); `whole` says the run covered the whole suite. A diagnostic run is never passed here.
/// Returns whether anything was recorded.
#[allow(clippy::too_many_arguments)]
pub fn record_check_evidence(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    suite: &Suite,
    task: u64,
    tree: &str,
    run: &str,
    host: &str,
    passed: bool,
    log: &str,
    env: &[(String, String)],
    known: &[String],
    whole: bool,
    cwd: &Path,
) -> bool {
    // A check run in the agent's own worktree runs uncommitted files: no tree to key it on.
    if matches!(host, "local" | "") {
        return false;
    }
    let ran = Ran {
        code: if passed { 0 } else { 1 },
        signal: 0,
        output: log.to_string(),
        stop: Stop::No,
        timed_out: false,
        stalled: None,
        stacks: None,
        ran_ms: None,
        narrowed: !whole,
        resumed: None,
        ran_on: Some(run.to_string()),
        host: host.to_string(),
        step: None,
    };
    let j = judge_ran(suite, &ran, cwd);
    let Some(ev) = evidence_of(suite, env, &ran, &j, known, whole) else {
        return false;
    };
    write_evidence_keyed(
        store,
        project,
        &evidence_hash(def, suite),
        &family_hash(def, suite),
        tree,
        task,
        run,
        &ev,
        now_ms(),
    );
    true
}

/// The tests of a suite already green on this tree and host kind, and what is planned.
pub(super) struct Credit {
    pub names: std::collections::BTreeSet<String>,
    /// The run that recorded a complete listing for the key, if one did.
    pub listing: Option<(usize, String)>,
}

/// How many earlier trees a fold credit looks back over.
const FOLD_LOOKBACK: usize = 40;

/// A credit taken from an earlier tree: the tree, its names, its complete listing if it had one.
pub type FoldedCredit = (
    String,
    std::collections::BTreeSet<String>,
    Option<(usize, String)>,
);

/// The tests of `suite` green on an earlier tree that a fold to `tree` leaves alone (#3147):
/// the newest earlier tree whose diff to `tree` the definition's impact map sends nowhere near the
/// suite, with its greens less any name red on `tree`. `repo` must hold both trees.
pub fn folded_credit(
    store: &mason_store::Store,
    repo: &Path,
    project: &str,
    def: &Definition,
    suite: &Suite,
    tree: &str,
) -> Option<FoldedCredit> {
    let family = family_hash(def, suite);
    let reds = store.red_names(project, &family, tree).ok()?;
    for from in store
        .green_trees(project, &family, GREEN_KIND, FOLD_LOOKBACK)
        .ok()?
    {
        if from == tree {
            continue;
        }
        let Some(paths) = tree_diff(repo, &from, tree) else {
            continue;
        };
        if paths.is_empty() || !untouched_by(def, suite, &paths) {
            continue;
        }
        let names: std::collections::BTreeSet<String> = store
            .credited_all(project, &family, &from, GREEN_KIND)
            .ok()?
            .into_iter()
            .filter(|n| !reds.contains(n))
            .collect();
        if names.is_empty() {
            continue;
        }
        let listing = store
            .test_green_run(project, &evidence_hash(def, suite), &from, GREEN_KIND)
            .ok()
            .flatten()
            .filter(|_| reds.is_empty());
        return Some((from, names, listing));
    }
    None
}

/// What the store credits to `suite` on `tree` for `kind`. With `repo`, greens of an earlier
/// tree that a base fold since left alone count when the tree has none of its own (#3147).
pub(super) fn credit_for(
    d: &Daemon,
    project: &str,
    def: &Definition,
    suite: &Suite,
    tree: &str,
    kind: &str,
    repo: Option<&Path>,
) -> Option<Credit> {
    let _ = kind; // the host kind is not part of the key (#3124)
    let mut names = d
        .store
        .credited_all(project, &family_hash(def, suite), tree, GREEN_KIND)
        .ok()?;
    let mut listing = d
        .store
        .test_green_run(project, &evidence_hash(def, suite), tree, GREEN_KIND)
        .ok()
        .flatten();
    if names.is_empty() {
        let (_, folded, l) = folded_credit(&d.store, repo?, project, def, suite, tree)?;
        names = folded;
        listing = l;
    }
    if names.is_empty() {
        return None;
    }
    Some(Credit { names, listing })
}

/// Whether nothing is left to run: the planned names are all credited and the recorded listing
/// of the key is no longer than what is credited, so no test the plan omits can be pending.
pub(super) fn all_credited(credit: &Credit, planned: &[String]) -> Option<String> {
    let (n, run) = credit.listing.as_ref()?;
    (!planned.is_empty()
        && planned.iter().all(|p| credit.names.contains(p))
        && credit.names.len() >= *n)
        .then(|| run.clone())
}

/// What a run with no task (a landing batch's suite, a debt payment, a ledger rerun) leaves out
/// because the same tree already has it green (decision 2893).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct CreditPlan {
    pub kind: &'static str,
    /// The names to leave out: credited, and none of them known red.
    pub names: Vec<String>,
    /// Every planned test is credited and the recorded listing is complete: the run that said so.
    pub whole_run: Option<String>,
}

impl CreditPlan {
    /// The `MASON_SKIP_TESTS` value for a run that still has tests to run: only GitHub shards
    /// read it (as the test step does).
    pub(super) fn skip_env(&self) -> Option<String> {
        (self.kind == "github" && self.whole_run.is_none())
            .then(|| crate::remote::skip_env_value(self.kind, &self.names))
    }

    pub(super) fn note(&self, suite: &str) -> String {
        let from = self
            .whole_run
            .as_ref()
            .map(|r| format!(" (every test, run {r})"))
            .unwrap_or_default();
        format!(
            "{suite}: {} test(s) already green on this tree, not run again{from}",
            self.names.len()
        )
    }
}

/// The credit a task-less run reads, from a [`Credit`] already looked up: the known-red names are
/// taken out first, so one is run whatever a row says, and is never counted as covered.
pub(super) fn plan_from(
    credit: &Credit,
    kind: &'static str,
    planned: &[String],
    known: &[String],
) -> Option<CreditPlan> {
    let kept = Credit {
        names: credit
            .names
            .iter()
            .filter(|n| !known.contains(n))
            .cloned()
            .collect(),
        listing: credit.listing.clone(),
    };
    if kept.names.is_empty() {
        return None;
    }
    let whole_run = all_credited(&kept, planned);
    // Only a run that can skip names (GitHub shards) or has nothing left to run uses a credit.
    if kind != "github" && whole_run.is_none() {
        return None;
    }
    Some(CreditPlan {
        kind,
        names: kept.names.into_iter().collect(),
        whole_run,
    })
}

/// Whether and what `who`'s run of `suite` on `tree` may credit. `None` for a caller that does not
/// read the store (the test step, which has its own lookup; a whole test; a forced whole run; a
/// candidate suite), for a suite with no shard command, and where nothing is credited.
pub(super) fn credit_plan(
    who: &Who,
    def: &Definition,
    suite: &Suite,
    tree: &str,
    known: &[String],
) -> Option<CreditPlan> {
    if !who.credit || who.fresh || who.candidate || who.task.is_some() {
        return None;
    }
    crate::remote::shard_command(suite, &suite.command)?;
    let d = &who.d;
    let kind = match crate::place::place_of(d, &who.project, None, suite, "suite") {
        crate::place::Place::GitHub { .. } => "github",
        crate::place::Place::Node { .. } => "node",
        crate::place::Place::Local { .. } => return None,
    };
    let cr = credit_for(d, &who.project, def, suite, tree, kind, None)?;
    let planned: Vec<String> = if suite.selected_tests.is_empty() {
        shard_lists(d, &who.project, suite, 1)
            .into_iter()
            .flatten()
            .collect()
    } else {
        suite.selected_tests.clone()
    };
    plan_from(&cr, kind, &planned, known)
}

#[cfg(test)]
mod reuse_tests {
    use super::*;
    use mason_testing::{ImpactMap, ParserKind};

    fn def_with_impact() -> Definition {
        let mut def = Definition::empty();
        def.testing.impact = ImpactMap {
            entries: vec![("crates/**".into(), vec!["cargo".into()])],
            overrides: vec![],
        };
        def
    }

    fn ran_on_platform(platform: Option<&str>) -> crate::suites::run::Ran {
        use crate::suites::run::{Ran, StepFacts, Stop};
        Ran {
            code: 0,
            signal: 0,
            output: String::new(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            stacks: None,
            ran_ms: Some(1000),
            narrowed: false,
            resumed: None,
            ran_on: None,
            host: "github".into(),
            step: Some(StepFacts {
                has_result: true,
                platform: platform.map(str::to_string),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn a_base_result_from_another_os_is_not_used_as_the_base() {
        let mut suite = Suite::new("windows-check", "x", ParserKind::Regex);
        suite.runs_on = Some("windows-2022".into());
        let why =
            crate::suites::run::platform_mismatch(&suite, &ran_on_platform(Some("Linux/X64")))
                .expect("a Linux run is not a Windows suite's base");
        assert!(why.contains("Linux") && why.contains("Windows"), "{why}");
        assert!(crate::suites::run::platform_mismatch(
            &suite,
            &ran_on_platform(Some("Windows/X64"))
        )
        .is_none());
    }

    #[test]
    fn a_base_result_with_no_reported_platform_is_used_as_before() {
        let mut suite = Suite::new("windows-check", "x", ParserKind::Regex);
        suite.runs_on = Some("windows-2022".into());
        assert!(crate::suites::run::platform_mismatch(&suite, &ran_on_platform(None)).is_none());
    }

    #[test]
    fn platform_matches_maps_runner_label_families() {
        use crate::suites::run::platform_matches as m;
        assert!(m(Some("windows-2022"), Some("Windows/X64")));
        assert!(!m(Some("windows-2022"), Some("Linux/X64")));
        assert!(m(Some("ubuntu-latest"), Some("Linux")));
        assert!(!m(Some("ubuntu-24.04"), Some("macOS/ARM64")));
        assert!(m(Some("macos-14"), Some("macOS/ARM64")));
        assert!(!m(Some("macos-14"), Some("Windows")));
        assert!(m(
            Some("[\"windows-2022\",\"ubuntu-latest\"]"),
            Some("Linux/X64")
        ));
        assert!(!m(
            Some("[\"windows-2022\",\"ubuntu-latest\"]"),
            Some("macOS")
        ));
        assert!(m(None, Some("Linux/X64")));
        assert!(m(Some("windows-2022"), None));
    }

    #[test]
    fn paths_the_impact_map_sends_elsewhere_are_left_out_of_a_suite() {
        let mut def = Definition::empty();
        def.testing.impact = ImpactMap {
            entries: vec![
                ("crates/**".into(), vec!["cargo".into()]),
                ("docs/**".into(), vec!["cargo".into()]),
                (
                    "scripts/exit/**".into(),
                    vec!["cargo".into(), "exit".into()],
                ),
                ("clients/swift/**".into(), vec!["swift".into()]),
            ],
            overrides: vec![],
        };
        let suite = Suite::new("cargo", "cargo test", ParserKind::Tap);
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (kept, dropped) = split_for_suite(
            &def,
            &suite,
            &v(&[
                "clients/swift/A.swift",
                "docs/stages/s1.md",
                "scripts/exit/s1.sh",
                "Makefile",
                ".mason/smoke-tests.txt",
                "crates/store/src/lib.rs",
            ]),
        );
        assert_eq!(
            kept,
            v(&[
                "docs/stages/s1.md",
                "scripts/exit/s1.sh",
                "Makefile",
                ".mason/smoke-tests.txt",
                "crates/store/src/lib.rs"
            ])
        );
        assert_eq!(dropped, v(&["clients/swift/A.swift"]));
        assert_eq!(
            left_out_note(&dropped),
            "clients/swift/** left out: the impact map sends it only to other suites"
        );
        assert_eq!(left_out_note(&[]), "");
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = mason_landing::git::command()
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(dir: &Path, file: &str) -> String {
        let p = dir.join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, file).unwrap();
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-qm", file]);
        git_in(dir, &["rev-parse", "HEAD"])
    }

    fn reuse(
        def: &Definition,
        suite: &Suite,
        dir: &Path,
        store: &mason_store::Store,
        base: &str,
    ) -> Option<String> {
        let hash = suite_def_hash(def, suite);
        reusable_baseline(store, dir, def, suite, &hash, base).map(|r| r.0)
    }

    #[test]
    fn a_readme_commit_reuses_the_baseline_and_a_crate_change_or_definition_change_does_not() {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-q"]);
        let a = commit(dir.path(), "crates/x/src/lib.rs");
        let db = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(db.path().join("s.db")).unwrap();
        let def = def_with_impact();
        let suite = Suite::new("cargo", "cargo test", ParserKind::Tap);
        let hash = suite_def_hash(&def, &suite);
        store
            .put_baseline_hashed(
                &a,
                "cargo",
                &["t1".into()],
                &["t1".into(), "t2".into()],
                2,
                1,
                &hash,
            )
            .unwrap();

        // Same base: handled by the exact lookup, not here.
        assert_eq!(reuse(&def, &suite, dir.path(), &store, &a), None);
        // A README-only commit reuses it.
        let b = commit(dir.path(), "README.md");
        // README.md is unmapped, so the impact map says it touches everything...
        assert_eq!(reuse(&def, &suite, dir.path(), &store, &b), None);
        // ...unless the map names it as touching no suite.
        let mut def2 = def.clone();
        def2.testing.impact.entries.push(("*.md".into(), vec![]));
        assert_eq!(
            reuse(&def2, &suite, dir.path(), &store, &b),
            Some(a.clone())
        );
        // A change under crates/ does not.
        let c = commit(dir.path(), "crates/x/src/more.rs");
        assert_eq!(reuse(&def2, &suite, dir.path(), &store, &c), None);
        // A change to the suite's definition does not.
        let mut changed = suite.clone();
        changed.command = "cargo test --all".into();
        assert_eq!(reuse(&def2, &changed, dir.path(), &store, &b), None);
        // A change under .mason/ does not.
        let d = commit(dir.path(), ".mason/testing.toml");
        let mut def3 = def2.clone();
        def3.testing
            .impact
            .entries
            .push((".mason/**".into(), vec![]));
        assert_eq!(reuse(&def3, &suite, dir.path(), &store, &d), None);
    }

    fn tree_of(dir: &Path) -> String {
        git_in(dir, &["rev-parse", "HEAD^{tree}"])
    }

    fn two_suite_def() -> (Definition, Suite, Suite) {
        let mut def = Definition::empty();
        def.testing.impact = ImpactMap {
            entries: vec![
                ("a/**".into(), vec!["A".into()]),
                ("b/**".into(), vec!["B".into()]),
            ],
            overrides: Vec::new(),
        };
        (
            def,
            Suite::new("A", "run a", ParserKind::Tap),
            Suite::new("B", "run b", ParserKind::Tap),
        )
    }

    #[test]
    fn a_later_round_reuses_a_green_only_for_suites_the_change_does_not_touch() {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-q"]);
        commit(dir.path(), "a/x");
        commit(dir.path(), "b/x");
        let t1 = tree_of(dir.path());
        let db = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(db.path().join("s.db")).unwrap();
        let (def, a, b) = two_suite_def();
        for s in [&a, &b] {
            let h = suite_def_hash(&def, s);
            store
                .put_task_green(7, &s.name, &h, &t1, 3, 5, 5, 1)
                .unwrap();
        }
        // Round 2 changes only a/.
        commit(dir.path(), "a/y");
        let t2 = tree_of(dir.path());
        let got = |s: &Suite, d: &Definition, task: u64, tree: &str| {
            reusable_task_green(&store, dir.path(), d, s, task, tree).map(|r| (r.2, r.3))
        };
        assert_eq!(got(&b, &def, 7, &t2), Some((3, t1.clone())));
        assert_eq!(got(&a, &def, 7, &t2), None);
        // Another task's green is not this task's.
        assert_eq!(got(&b, &def, 8, &t2), None);
        // The same tree is the exact-evidence path, not this one.
        assert_eq!(got(&b, &def, 7, &t1), None);
        // A changed definition forces a rerun.
        let mut changed = b.clone();
        changed.command = "run b --more".into();
        assert_eq!(got(&changed, &def, 7, &t2), None);
        // A narrowed pick hashes differently, so an earlier whole run is not reused for it.
        let mut narrowed = b.clone();
        narrowed.narrowed = true;
        assert_eq!(got(&narrowed, &def, 7, &t2), None);
        // An unmapped path forces a rerun.
        commit(dir.path(), "other/z");
        let t3 = tree_of(dir.path());
        assert_eq!(got(&b, &def, 7, &t3), None);
    }

    mod follow_up_1962 {
        use super::*;
        use mason_testing::{Case, Results, Status};

        fn pass(n: &str) -> Case {
            Case::pass(n)
        }
        fn fail(n: &str) -> Case {
            Case::fail(n, "failed")
        }

        fn first() -> Results {
            Results::new(vec![
                pass("s1"),
                pass("s2 (cached)"),
                pass("s10 (deferred to cargo-workspace)"),
                pass("s11 (deferred to cargo-workspace)"),
                pass("s12 (deferred to cargo-workspace)"),
                pass("s20 (from cargo-workspace)"),
                fail("s30 (not run: out of time; run the check again to continue)"),
                fail("s31 (not run: out of time; run the check again to continue)"),
                fail("s40"),
            ])
        }

        #[test]
        fn follow_up_lists_unanswered_not_run_and_red_and_keeps_passes() {
            let unpassed = strs(&["s10", "s11", "s12"]);
            let left = exit_left(&first(), &unpassed);
            assert_eq!(left.ids, strs(&["s10", "s11", "s12", "s30", "s31", "s40"]));
            assert_eq!(left.not_run, strs(&["s30", "s31"]));
            assert_eq!(left.red, strs(&["s40"]));
            let cmd = exit_only_command("bash scripts/run-changed-exit-scripts.sh", &left.ids);
            assert!(cmd.starts_with(
                "MASON_EXIT_ONLY='scripts/exit/s10.sh scripts/exit/s11.sh scripts/exit/s12.sh scripts/exit/s30.sh scripts/exit/s31.sh scripts/exit/s40.sh' bash"
            ));
            let second = Results::new(vec![
                pass("s10"),
                pass("s11"),
                pass("s12"),
                pass("s30"),
                pass("s31"),
                pass("s40"),
            ]);
            let merged = merge_follow_up(&first(), &second, &left.ids);
            let names: Vec<&str> = merged.cases.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(
                names,
                vec![
                    "s1",
                    "s2 (cached)",
                    "s20 (from cargo-workspace)",
                    "s10",
                    "s11",
                    "s12",
                    "s30",
                    "s31",
                    "s40"
                ]
            );
            assert!(merged.cases.iter().all(|c| c.status == Status::Pass));
        }

        #[test]
        fn a_first_run_red_that_passes_again_is_flaky_and_one_that_fails_again_is_not() {
            let second = Results::new(vec![pass("s40"), pass("s30")]);
            // s30 never started in the first run: it ran once, so it is not a flake.
            assert_eq!(flaky_after_follow_up(&first(), &second), strs(&["s40"]));
            let again = Results::new(vec![fail("s40"), pass("s30")]);
            assert!(flaky_after_follow_up(&first(), &again).is_empty());
        }

        #[test]
        fn a_script_killed_at_its_limit_is_rerun_as_the_script() {
            let dir = tempfile::tempdir().unwrap();
            let store = mason_store::Store::open(dir.path().join("s.db")).unwrap();
            for t in ["s07 (over 900 s)", "s07", "a::b (over there)"] {
                store
                    .ledger_seen_red("exit-scripts", t, "base", "abc", 1)
                    .unwrap();
            }
            let rows = store.ledger().unwrap();
            assert_eq!(
                rerun_names(&rows, "exit-scripts"),
                ["a::b (over there)", "s07"]
            );
        }

        #[test]
        fn rerun_command_runs_exactly_the_given_scripts() {
            let s = Suite::new(
                "exit-scripts",
                "bash scripts/run-changed-exit-scripts.sh",
                mason_testing::ParserKind::Regex,
            );
            let c = rerun_command(&s, &strs(&["s244", "s299 (over 900 s)"]), false);
            assert_eq!(
                c,
                "MASON_EXIT_ONLY='scripts/exit/s244.sh scripts/exit/s299.sh' bash scripts/run-changed-exit-scripts.sh"
            );
            // Not a script id: the whole command, as before.
            let c = rerun_command(&s, &strs(&["select-exit-scripts"]), false);
            assert_eq!(c, s.command);
        }

        #[test]
        fn rerun_command_for_landing_exit_suite_runs_named_ids() {
            let mut s = Suite::new(
                "exit-scripts-landing",
                "bash scripts/run-changed-exit-scripts.sh",
                mason_testing::ParserKind::Regex,
            );
            s.level = "landing".into();
            let c = rerun_command(&s, &strs(&["s2 (not run: out of time; again)"]), false);
            assert_eq!(
                c,
                "MASON_EXIT_ONLY='scripts/exit/s2.sh' bash scripts/run-changed-exit-scripts.sh"
            );
            assert!(is_exit_runner(&s));
            assert!(!runs_changed_exit_scripts(&s));
        }
    }

    #[test]
    fn since_split_leaves_base_only_paths_to_landing() {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-q"]);
        commit(dir.path(), "a/x");
        commit(dir.path(), "b/x");
        let base1 = git_in(dir.path(), &["rev-parse", "HEAD"])
            .trim()
            .to_string();
        // The task's patch touches crate A; step one is green on it.
        commit(dir.path(), "a/task");
        let green = tree_of(dir.path());
        let old = tree_diff(dir.path(), &base1, &green).unwrap();
        // Develop moves crate B, a merge folds it in, and the resolution edits a/task.
        commit(dir.path(), "b/develop");
        let base2 = git_in(dir.path(), &["rev-parse", "HEAD"]);
        std::fs::write(dir.path().join("a/task"), "resolved").unwrap();
        git_in(dir.path(), &["commit", "-qam", "resolve"]);
        let now = tree_of(dir.path());
        let cur = tree_diff(dir.path(), &base2, &now).unwrap();
        let all = tree_diff(dir.path(), &green, &now).unwrap();
        assert!(all.contains(&"b/develop".to_string()));
        let (own, base_only) = split_since(all.clone(), Some(&old), &cur);
        assert_eq!(own, vec!["a/task".to_string()]);
        assert_eq!(base_only, 1);
        // A path the task's patch changed between rounds still counts.
        let (own, _) = split_since(
            vec!["a/new".into(), "b/develop".into()],
            Some(&old),
            &["a/new".to_string()],
        );
        assert_eq!(own, vec!["a/new".to_string()]);
        // No recorded base: everything counts, as before.
        let (own, n) = split_since(all.clone(), None, &cur);
        assert_eq!(own, all);
        assert_eq!(n, 0);
        // Only base paths: nothing of the task's, so the green carries unless red.
        let (def, a, _) = two_suite_def();
        let (own, n) = split_since(vec!["b/develop".into()], Some(&old), &cur);
        assert!(own.is_empty() && n == 1);
        assert!(since_keeps_green(&def, &a, &own, false));
        assert!(!since_keeps_green(&def, &a, &own, true));
    }

    #[test]
    fn since_the_last_green_step_only_touched_suites_run_again() {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-q"]);
        commit(dir.path(), "a/x");
        commit(dir.path(), "b/x");
        let t1 = tree_of(dir.path());
        let (def, a, b) = two_suite_def();
        // Round 2 changes one file mapped to suite A.
        commit(dir.path(), "a/y");
        let t2 = tree_of(dir.path());
        let paths = tree_diff(dir.path(), &t1, &t2).unwrap();
        assert_eq!(paths, vec!["a/y".to_string()]);
        assert!(!since_keeps_green(&def, &a, &paths, false));
        assert!(since_keeps_green(&def, &b, &paths, false));
        // A suite that was red since runs again whatever the change.
        assert!(!since_keeps_green(&def, &b, &paths, true));
        // Nothing changed: everything is carried (but not a red suite).
        assert!(since_keeps_green(&def, &a, &[], false));
        assert!(!since_keeps_green(&def, &a, &[], true));
        // A base commit folded in that touches suite B's files is in the diff.
        commit(dir.path(), "b/z");
        let t3 = tree_of(dir.path());
        let paths = tree_diff(dir.path(), &t1, &t3).unwrap();
        assert!(!since_keeps_green(&def, &b, &paths, false));
        // An unmapped path, or one under .mason/, runs every suite whole.
        for odd in ["other/z", ".mason/testing.toml"] {
            let p = vec![odd.to_string()];
            assert!(!since_keeps_green(&def, &a, &p, false), "{odd}");
            assert!(!since_keeps_green(&def, &b, &p, false), "{odd}");
        }
    }

    fn cargo_suite() -> Suite {
        let mut s = Suite::new("cargo", "cargo test", mason_testing::ParserKind::Tap);
        s.dev_command = Some("cargo test {tests_for_change} -- --report-time".into());
        s.rerun = Some("cargo test -- --exact {tests}".into());
        s.narrow_packages = true;
        s.shards = 8;
        s
    }

    fn strs(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn green() -> SuiteRun {
        SuiteRun::Done {
            outcome: SuiteOutcome::Proven,
            results: None,
            notes: vec![],
        }
    }

    fn exit_results(lines: &[&str]) -> Results {
        Results::new(
            lines
                .iter()
                .map(|l| mason_testing::Case::pass(l.to_string()))
                .collect(),
        )
    }

    /// #1587: runner counts are for sharded suites only; a short grant is shown as granted of wanted.
    #[test]
    fn runner_counts_say_granted_of_wanted_for_a_sharded_suite_only() {
        assert_eq!(counts_of(0, None), None);
        assert_eq!(counts_of(1, Some(1)), None);
        assert_eq!(counts_of(8, Some(1)), Some((1, 8)));
        assert_eq!(counts_of(8, None), Some((8, 8)));
        assert_eq!(counts_of(4, Some(9)), Some((4, 4)));
    }

    /// #1582: both runs are started before either ends. The barrier lets neither finish until
    /// the other has started, so a serial run would never get past it.
    #[test]
    fn exit_scripts_start_beside_the_cargo_run_not_after_it() {
        let starts = std::sync::Mutex::new(vec![]);
        let barrier = std::sync::Barrier::new(2);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let (cargo, exit) = run_beside(
            &stop,
            || {
                starts.lock().unwrap().push("cargo");
                barrier.wait();
                green()
            },
            |p| !matches!(p, SuiteRun::Done { .. }),
            || {
                starts.lock().unwrap().push("exit");
                barrier.wait();
                green()
            },
        );
        let mut seen = starts.into_inner().unwrap();
        seen.sort();
        assert_eq!(seen, vec!["cargo", "exit"]);
        assert!(matches!(cargo, SuiteRun::Done { .. }));
        assert!(matches!(exit, SuiteRun::Done { .. }));
        assert!(!stop.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn a_red_cargo_run_stops_the_exit_run_beside_it_and_stays_red() {
        let stop = std::sync::atomic::AtomicBool::new(false);
        let (cargo, _) = run_beside(
            &stop,
            || product(&["t"], None),
            |p| !matches!(p, SuiteRun::Done { .. }),
            green,
        );
        assert!(matches!(cargo, SuiteRun::Product { .. }));
        assert!(stop.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn deferred_cargo_only_scripts_are_reported_from_the_cargo_result_and_never_run_here() {
        let deferred = |id: &str| format!("{id} {DEFERRED_SUFFIX}");
        let run = || SuiteRun::Done {
            outcome: SuiteOutcome::Proven,
            results: Some(exit_results(&[&deferred("s10"), "s11"])),
            notes: vec![],
        };
        // Cargo passed s10: it is marked as answered from there, as MASON_CARGO_ONLY_PASSED does.
        match settle_beside(run(), &strs(&["s10"])) {
            Ok(SuiteRun::Done {
                results: Some(r), ..
            }) => {
                assert!(!has_deferred(&r));
                let names: Vec<&str> = r.cases.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(names, vec!["s10 (from cargo-workspace)", "s11"]);
                assert_eq!(from_cargo_count(names.into_iter()), 1);
            }
            _ => panic!("not green"),
        }
        // Cargo did not answer it: no verdict from this run, which has to be run again.
        assert!(matches!(settle_beside(run(), &[]), Err(u) if u == strs(&["s10"])));
        assert!(has_deferred(&exit_results(&[&deferred("s10")])));
        // A run that was red by itself stays as it was.
        assert!(matches!(
            settle_beside(product(&["s11"], None), &[]),
            Ok(SuiteRun::Product { .. })
        ));
    }

    #[test]
    fn the_unanswered_scripts_of_a_log_follow_the_rule_of_settle_deferred() {
        let log = format!(
            "PASS s1\nPASS s10 {DEFERRED_SUFFIX}\nPASS s11 {DEFERRED_SUFFIX}\nPASS s12 (from cargo-workspace)\n"
        );
        assert_eq!(unanswered_in_log(&log, &[]), strs(&["s10", "s11"]));
        assert_eq!(unanswered_in_log(&log, &strs(&["s10"])), strs(&["s11"]));
        assert!(unanswered_in_log(&log, &strs(&["s10", "s11"])).is_empty());
        assert!(unanswered_in_log("PASS s1\n", &[]).is_empty());
        // The same answer as settle_deferred gives over the cases of the run.
        let mut r = exit_results(&[
            &format!("s10 {DEFERRED_SUFFIX}"),
            &format!("s11 {DEFERRED_SUFFIX}"),
        ]);
        assert_eq!(settle_deferred(&mut r, &strs(&["s10"])), strs(&["s11"]));
    }

    fn product(failing: &[&str], red: Option<RedKind>) -> SuiteRun {
        SuiteRun::Product {
            feedback: "the log".into(),
            failing: strs(failing),
            red: red.map(|k| (k, String::new())),
        }
    }

    #[test]
    fn a_task_with_no_own_reds_has_no_first_list_and_with_reds_it_is_the_reds() {
        assert!(first_list(&[], &[]).is_empty());
        assert_eq!(first_list(&strs(&["a", "b"]), &[]), strs(&["a", "b"]));
        // A known-red test is not run first; too many reds put nothing first.
        assert_eq!(first_list(&strs(&["a", "b"]), &strs(&["a"])), strs(&["b"]));
        let many: Vec<String> = (0..=FAIL_FIRST_CAP).map(|i| i.to_string()).collect();
        assert!(first_list(&many, &[]).is_empty());
    }

    #[test]
    fn the_first_list_goes_to_run_json_and_not_to_the_runners_environment() {
        let mut spec = crate::remote::spec_for(
            "p",
            "r1",
            None,
            "cargo test",
            Duration::from_secs(1),
            &[],
            "x",
            "",
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&crate::remote::run_json(&spec)).unwrap()
                ["first"],
            serde_json::json!([])
        );
        spec.first = strs(&["a::b", "c"]);
        let v: serde_json::Value = serde_json::from_str(&crate::remote::run_json(&spec)).unwrap();
        assert_eq!(v["first"], serde_json::json!(["a::b", "c"]));
    }

    #[test]
    fn a_red_round_narrows_only_when_the_pick_holds_its_reds() {
        let named = || {
            let mut s = cargo_suite();
            s.selected_tests = strs(&["m::x"]);
            Some((s, "narrowed".to_string(), None))
        };
        let reds = strs(&["m::x"]);
        // The pick names the red: it stays narrowed.
        assert!(matches!(
            package_step(Some(&reds), named),
            StepNarrow::Run(..)
        ));
        // Reds outside the pick, a pick that names no tests, or reds with no names: whole.
        let other = strs(&["z::y"]);
        let unnamed = || Some((cargo_suite(), "narrowed".to_string(), None));
        assert!(matches!(
            package_step(Some(&other), named),
            StepNarrow::Whole
        ));
        assert!(matches!(
            package_step(Some(&reds), unnamed),
            StepNarrow::Whole
        ));
        assert!(matches!(
            package_step(Some(&Vec::new()), named),
            StepNarrow::Whole
        ));
        // No reds: narrowed as before; a change that cannot be read runs whole.
        assert!(matches!(package_step(None, unnamed), StepNarrow::Run(..)));
        assert!(matches!(
            package_step(Some(&reds), || None),
            StepNarrow::Whole
        ));
    }

    #[test]
    fn the_first_list_keeps_the_order_of_the_reds_and_drops_only_known_reds() {
        let reds = strs(&["z", "a", "m"]);
        assert_eq!(first_list(&reds, &[]), reds);
        assert_eq!(first_list(&reds, &strs(&["a"])), strs(&["z", "m"]));
        assert_eq!(
            first_list(&reds, &strs(&["z", "a", "m"])),
            Vec::<String>::new()
        );
        assert_eq!(first_list(&reds, &strs(&["other"])), reds);
        let at_cap: Vec<String> = (0..FAIL_FIRST_CAP).map(|i| i.to_string()).collect();
        assert_eq!(first_list(&at_cap, &[]).len(), FAIL_FIRST_CAP);
        assert!(reds_fit_first_phase(&at_cap));
        assert!(!reds_fit_first_phase(&[]));
    }

    #[test]
    fn a_pick_holds_a_red_only_when_it_names_it() {
        let mut pick = cargo_suite();
        let reds = strs(&["m::x", "n::y"]);
        // A pick that names no tests proves nothing.
        assert!(!reds_in_pick(&reds, &pick));
        pick.selected_tests = strs(&["m::x"]);
        assert!(!reds_in_pick(&reds, &pick));
        assert!(reds_in_pick(&strs(&["m::x"]), &pick));
        // A libtest filter is a substring of the full test name.
        assert!(reds_in_pick(&strs(&["tests::m::x::deep"]), &pick));
        pick.selected_tests = strs(&["m::x", "n::y"]);
        assert!(reds_in_pick(&reds, &pick));
        assert!(!reds_in_pick(&[], &pick));
    }

    #[test]
    fn first_is_set_on_a_run_spec_from_the_environment_marker_only() {
        let spec = crate::remote::spec_for(
            "p",
            "r1",
            None,
            "cargo test",
            Duration::from_secs(1),
            &[],
            "x",
            "",
        );
        assert!(spec.first.is_empty());
        let v: serde_json::Value = serde_json::from_str(&crate::remote::run_json(&spec)).unwrap();
        assert!(v["first"].as_array().unwrap().is_empty());
        assert!(v["shard_lists"].as_array().unwrap().is_empty());
        assert!(v["env"].get(crate::remote::FIRST_TESTS_ENV).is_none());
    }

    #[test]
    fn a_failed_test_name_belongs_to_its_unit() {
        assert!(red_in_unit("tests::foo::bar", "foo"));
        assert!(red_in_unit("foo", "foo"));
        assert!(!red_in_unit("tests::baz", "foo"));
    }

    #[test]
    fn an_unhashed_baseline_is_never_reused() {
        let dir = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(dir.path().join("s.db")).unwrap();
        store.put_baseline("abc", "cargo", &[], &[], 0, 1).unwrap();
        assert!(store
            .ancestor_baselines("cargo", "", 10)
            .unwrap()
            .is_empty());
    }
}

#[cfg(test)]
mod ledger_floor_tests {
    use super::*;

    #[test]
    fn the_ledger_floor_is_120_unless_the_one_setting_names_another() {
        assert_eq!(ledger_floor(None), 120);
        assert_eq!(ledger_floor(Some(" 300 ")), 300);
        for bad in ["", "0", "-1", "2m"] {
            assert_eq!(ledger_floor(Some(bad)), 120, "{bad:?}");
        }
    }

    #[test]
    fn a_ledger_run_adds_one_floor_that_replaces_an_inherited_one() {
        let env = ledger_env(LEDGER_MIN_WAIT_S);
        assert_eq!(
            env,
            vec![("MASON_TEST_MIN_WAIT_S".to_string(), "120".to_string())]
        );
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", "env | grep '^MASON_TEST_MIN_WAIT_S='"])
            .env("MASON_TEST_MIN_WAIT_S", "900")
            .envs(env)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "MASON_TEST_MIN_WAIT_S=120\n"
        );
    }
}

#[cfg(test)]
mod ledger_reopen_tests {
    use super::*;

    fn product(failing: &[&str], red: Option<RedKind>) -> SuiteRun {
        SuiteRun::Product {
            feedback: "output mentioning build".into(),
            failing: failing.iter().map(|s| s.to_string()).collect(),
            red: red.map(|k| (k, String::new())),
        }
    }

    fn t(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_setup_failure_does_not_reopen_build_for_a_suite_named_build_x() {
        let setup = SuiteRun::Done {
            outcome: SuiteOutcome::Environmental,
            results: None,
            notes: t(&["build-x: setup failed: build-x could not start"]),
        };
        assert!(reopened(&t(&["build"]), &setup).is_empty());
        let vacuous = product(&[], Some(RedKind::Vacuous));
        assert!(reopened(&t(&["build"]), &vacuous).is_empty());
        let net = SuiteRun::Network {
            line: "build".into(),
            feedback: "build".into(),
        };
        assert!(reopened(&t(&["build"]), &net).is_empty());
        assert!(reopened(&t(&["build"]), &SuiteRun::Gone).is_empty());
    }

    #[test]
    fn a_run_that_only_ran_out_of_time_reopens_nothing() {
        // The real output of exit-scripts-landing at b882f0f8b4: 8 passed, 0 failed, 378 not run.
        let unrun: Vec<&str> = vec![
            "s100 (not run: out of time; cut at the run's time budget (1200 s))",
            "s101 (not run: out of time; cut at the run's time budget (1200 s))",
        ];
        let r = product(&unrun, None);
        assert!(reopened(&t(&["build"]), &r).is_empty());
        assert!(reopened(&t(&["s100"]), &r).is_empty());
        let clock = SuiteRun::Product {
            feedback: "`exit-scripts` is red (it ran out of time).".into(),
            failing: vec![],
            red: Some((RedKind::Nameless, RAN_OUT_OF_TIME.into())),
        };
        assert!(reopened(&t(&["build"]), &clock).is_empty());
    }

    #[test]
    fn a_real_fail_among_unrun_scripts_still_reopens() {
        let r = product(
            &[
                "s7",
                "s100 (not run: out of time; cut at the run's time budget (1200 s))",
            ],
            None,
        );
        assert_eq!(
            reopened(&t(&["build", "s7", "s100"]), &r),
            t(&["build", "s7"])
        );
    }

    #[test]
    fn a_real_build_failure_reopens_build() {
        let r = product(&[], Some(RedKind::Build));
        assert_eq!(reopened(&t(&["build"]), &r), t(&["build"]));
        let r = product(&[], Some(RedKind::Nameless));
        assert_eq!(reopened(&t(&["build"]), &r), t(&["build"]));
    }

    #[test]
    fn a_named_test_reopens_only_when_the_run_names_it_failing() {
        let r = product(&["a::b"], None);
        assert_eq!(reopened(&t(&["a::b", "a::c"]), &r), t(&["a::b"]));
        let done = SuiteRun::Done {
            outcome: SuiteOutcome::Excused,
            results: Some(Results::new(vec![
                mason_testing::Case::fail("a::c", "x"),
                mason_testing::Case::pass("a::b"),
            ])),
            notes: vec![],
        };
        assert_eq!(reopened(&t(&["a::b", "a::c"]), &done), t(&["a::c"]));
        let excused = SuiteRun::Done {
            outcome: SuiteOutcome::Excused,
            results: None,
            notes: t(&["s: excused, also failing at the merge base (abc): a::c, a::d Fix: #5."]),
        };
        assert_eq!(reopened(&t(&["a::b", "a::c"]), &excused), t(&["a::c"]));
    }
}

#[cfg(test)]
mod pay_queue_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_debt_is_queued_once_while_it_waits_and_while_it_is_paid() {
        let q = PayQueue::default();
        assert!(q.enqueue(7));
        assert!(!q.enqueue(7), "already queued");
        assert_eq!(q.take(), Some(7));
        assert!(!q.enqueue(7), "being paid");
        q.finish(7);
        assert!(q.enqueue(7), "paid or given up: it may be queued again");
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn owner_requests_go_first_in_the_order_made_after_the_payment_in_progress() {
        let q = PayQueue::default();
        for id in [1, 2, 3, 4] {
            q.enqueue(id);
        }
        assert_eq!(q.take(), Some(1));
        for id in [3, 4, 2] {
            q.enqueue(id);
        }
        q.enqueue(5);
        q.enqueue(6);
        assert!(q.enqueue_owner(6));
        assert!(q.enqueue_owner(9));
        assert!(q.enqueue_owner(6), "asking again changes nothing");
        assert_eq!(q.len(), 6, "6 moved up and is not queued twice");
        q.finish(1);
        let mut order = vec![];
        while let Some(id) = q.take() {
            order.push(id);
            q.finish(id);
        }
        assert_eq!(order, vec![6, 9, 2, 3, 4, 5]);
    }

    #[test]
    fn an_owner_request_for_the_debt_being_paid_queues_nothing() {
        let q = PayQueue::default();
        q.enqueue(1);
        assert_eq!(q.take(), Some(1));
        assert!(!q.enqueue_owner(1));
        assert!(q.is_empty());
        assert!(q.is_current(1));
    }

    #[test]
    fn position_counts_the_payment_in_progress_and_the_debts_ahead() {
        let q = PayQueue::default();
        for id in [1, 2, 3] {
            q.enqueue(id);
        }
        assert_eq!(q.position(1), Some(0));
        assert_eq!(q.position(3), Some(2));
        assert_eq!(q.take(), Some(1));
        assert_eq!(q.position(1), Some(0));
        assert_eq!(q.position(2), Some(1));
        assert_eq!(q.position(3), Some(2));
        assert_eq!(q.position(8), None);
    }

    #[test]
    fn a_payment_that_panics_does_not_hold_the_queue() {
        let q = PayQueue::default();
        q.enqueue(1);
        q.enqueue(2);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drain_pay_queue(&q, &|| false, |_| panic!("payment failed"));
        }));
        assert!(r.is_err());
        assert_eq!(q.take(), Some(2), "the panicked debt was let go");
    }

    #[test]
    fn debts_come_out_in_order_and_only_one_is_out_at_a_time() {
        let q = PayQueue::default();
        for id in [3, 1, 2] {
            q.enqueue(id);
        }
        assert_eq!(q.take(), Some(3));
        assert_eq!(q.take(), None, "one is still being paid");
        q.finish(3);
        assert_eq!(q.take(), Some(1));
        q.finish(1);
        assert_eq!(q.take(), Some(2));
        q.finish(2);
        assert_eq!(q.take(), None);
        assert!(q.is_empty());
    }

    #[test]
    fn twenty_landings_pay_every_debt_with_at_most_one_payment_running() {
        let q = Arc::new(PayQueue::default());
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let paid = Arc::new(Mutex::new(Vec::<u64>::new()));
        // Twenty tasks land back to back, two open debts each, one of them repeated (a task
        // landing twice must not queue its debt twice).
        let landers: Vec<_> = (0..20u64)
            .map(|t| {
                let q = q.clone();
                std::thread::spawn(move || {
                    for id in [t * 2, t * 2 + 1, t * 2] {
                        q.enqueue(id);
                    }
                })
            })
            .collect();
        for l in landers {
            l.join().unwrap();
        }
        // Several workers ask for work at once; the queue lets one through at a time.
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let (q, running, most, paid) =
                    (q.clone(), running.clone(), most.clone(), paid.clone());
                std::thread::spawn(move || {
                    while !q.is_empty() || q.state().current.is_some() {
                        drain_pay_queue(&q, &|| false, |id| {
                            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                            most.fetch_max(now, Ordering::SeqCst);
                            paid.lock().unwrap().push(id);
                            running.fetch_sub(1, Ordering::SeqCst);
                        });
                        std::thread::yield_now();
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
        assert_eq!(most.load(Ordering::SeqCst), 1);
        let mut got = paid.lock().unwrap().clone();
        got.sort_unstable();
        assert_eq!(
            got,
            (0..40).collect::<Vec<u64>>(),
            "each debt paid exactly once"
        );
    }

    #[test]
    fn draining_stops_when_asked_and_leaves_the_rest_queued() {
        let q = PayQueue::default();
        for id in 1..=3 {
            q.enqueue(id);
        }
        let seen = std::cell::Cell::new(0);
        let n = drain_pay_queue(&q, &|| seen.get() >= 1, |_| seen.set(seen.get() + 1));
        assert_eq!(n, 1);
        assert_eq!(q.len(), 2);
    }
}

#[cfg(test)]
mod credit_tests {
    //! Per-test evidence of daemon-run snapshot runs (#2871, decision 2864).
    use super::*;
    use crate::suites::run::{Ran, Stop};
    use mason_testing::Case;

    fn ran(host: &str, on: bool) -> Ran {
        Ran {
            code: 0,
            signal: 0,
            output: String::new(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            stacks: None,
            ran_ms: Some(1),
            narrowed: false,
            resumed: None,
            ran_on: on.then(|| "ran on GitHub (ubuntu-latest)".to_string()),
            host: host.into(),
            step: None,
        }
    }

    fn judged(cases: Vec<Case>, output: &str) -> Judged {
        Judged {
            results: Results::new(cases),
            verdict: Verdict::Green,
            output: output.into(),
        }
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn store() -> (tempfile::TempDir, mason_store::Store) {
        let d = tempfile::tempdir().unwrap();
        let s = mason_store::Store::open(d.path().join("s.db")).unwrap();
        (d, s)
    }

    fn suite(name: &str) -> Suite {
        Suite::new(name, "cargo test", mason_testing::ParserKind::Tap)
    }

    fn regex_suite(name: &str) -> Suite {
        let mut s = Suite::new(name, "cargo test", mason_testing::ParserKind::Regex);
        s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
        s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
        s
    }

    fn check_record(
        st: &mason_store::Store,
        tree: &str,
        host: &str,
        passed: bool,
        log: &str,
        known: &[&str],
        whole: bool,
    ) -> bool {
        let def = Definition::empty();
        record_check_evidence(
            st,
            "p",
            &def,
            &regex_suite("cargo-workspace"),
            7,
            tree,
            "run-1",
            host,
            passed,
            log,
            &[],
            &names(known),
            whole,
            Path::new("."),
        )
    }

    fn credit_of(st: &mason_store::Store, tree: &str) -> Credit {
        let h = evidence_hash(&Definition::empty(), &regex_suite("cargo-workspace"));
        Credit {
            names: st
                .credited_all("p", &h, tree, crate::suites::GREEN_KIND)
                .unwrap(),
            listing: st
                .test_green_run("p", &h, tree, crate::suites::GREEN_KIND)
                .unwrap(),
        }
    }

    const LOG: &str = "test a ... ok\ntest b ... ok\ntest c ... FAILED\n";

    #[test]
    fn failed_lines_read_timed_lines() {
        let out = "test a ... FAILED <1.0s>\ntest m::b ... FAILED <0.000s>\ntest c ... FAILED\n\
                   test d ... ok <0.1s>\ntest result: FAILED. 1 passed; 3 failed\n";
        assert_eq!(failed_lines(out), names(&["a", "m::b", "c"]));
    }

    #[test]
    fn a_check_run_records_its_passes_and_reds_and_a_total_only_for_a_whole_green_run() {
        let (_d, st) = store();
        assert!(check_record(&st, "t", "github", false, LOG, &[], true));
        let cr = credit_of(&st, "t");
        assert_eq!(
            cr.names.iter().cloned().collect::<Vec<_>>(),
            names(&["a", "b"])
        );
        assert_eq!(cr.listing, None, "a red run gives no complete listing");
        assert!(check_record(
            &st,
            "t2",
            "github",
            true,
            "test a ... ok\ntest b ... ok\n",
            &[],
            true
        ));
        assert_eq!(credit_of(&st, "t2").listing.map(|l| l.0), Some(2));
        // A scoped run records its passes and no total.
        assert!(check_record(
            &st,
            "t3",
            "node-1",
            true,
            "test a ... ok\n",
            &[],
            false
        ));
        let h = evidence_hash(&Definition::empty(), &regex_suite("cargo-workspace"));
        assert_eq!(
            st.test_green_run("p", &h, "t3", crate::suites::GREEN_KIND)
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_check_run_here_or_with_a_known_red_name_records_nothing_for_it() {
        let (_d, st) = store();
        assert!(!check_record(
            &st,
            "t",
            "local",
            true,
            "test a ... ok\n",
            &[],
            true
        ));
        assert!(check_record(
            &st,
            "t",
            "github",
            true,
            "test a ... ok\ntest k ... ok\n",
            &["k"],
            true
        ));
        let got = credit_of(&st, "t").names;
        assert_eq!(got.into_iter().collect::<Vec<_>>(), names(&["a"]));
    }

    #[test]
    fn a_step_on_the_checks_tree_has_all_names_credited_and_on_another_tree_none() {
        let (_d, st) = store();
        let log = "test a ... ok\ntest b ... ok\n";
        check_record(&st, "t", "github", true, log, &[], true);
        let planned = names(&["a", "b"]);
        assert!(all_credited(&credit_of(&st, "t"), &planned).is_some());
        // The base moved: a different tree has nothing credited.
        let other = credit_of(&st, "t2");
        assert!(other.names.is_empty());
        assert_eq!(all_credited(&other, &planned), None);
    }

    #[test]
    fn half_credited_names_are_exactly_what_the_skip_list_would_carry() {
        let (_d, st) = store();
        check_record(&st, "t", "github", true, "test a ... ok\n", &[], false);
        let cr = credit_of(&st, "t");
        assert_eq!(all_credited(&cr, &names(&["a", "b"])), None);
        assert_eq!(cr.names.iter().cloned().collect::<Vec<_>>(), names(&["a"]));
    }

    #[test]
    fn a_name_red_on_the_tree_in_any_run_is_never_credited() {
        let (_d, st) = store();
        check_record(
            &st,
            "t",
            "github",
            false,
            "test a ... ok\ntest b ... FAILED\n",
            &[],
            true,
        );
        check_record(
            &st,
            "t",
            "github",
            true,
            "test a ... ok\ntest b ... ok\n",
            &[],
            true,
        );
        let cr = credit_of(&st, "t");
        assert_eq!(cr.names.iter().cloned().collect::<Vec<_>>(), names(&["a"]));
        assert_eq!(all_credited(&cr, &names(&["a", "b"])), None);
    }

    #[test]
    fn a_cut_split_run_keeps_the_passes_of_finished_shards_only() {
        let mut cut = ran("node-1", true);
        cut.timed_out = true;
        cut.step = Some(crate::suites::run::StepFacts {
            finished_output: "test a ... ok\n".into(),
            ..Default::default()
        });
        let j = judged(vec![Case::pass("a"), Case::pass("in_cut_shard")], "");
        let s = regex_suite("cargo-workspace");
        let ev = evidence_of(&s, &[], &cut, &j, &[], true).expect("recorded");
        assert_eq!(ev.greens, names(&["a"]));
        assert_eq!(ev.listing, None);
    }

    #[test]
    fn a_narrowed_run_records_its_passes_and_its_reds() {
        let (_d, st) = store();
        let mut s = suite("cargo-workspace");
        s.narrowed = true;
        let j = judged(
            vec![Case::pass("a"), Case::pass("b"), Case::fail("c", "boom")],
            "",
        );
        let ev = evidence_of(&s, &[], &ran("github", true), &j, &[], false).expect("recorded");
        assert_eq!(
            (ev.kind, ev.greens.clone()),
            (GREEN_KIND, names(&["a", "b"]))
        );
        assert_eq!(ev.reds, names(&["c"]));
        // A narrowed run gives no complete listing.
        assert_eq!(ev.listing, None);
        write_evidence(&st, "p", "h", "t", 1, "r1", &ev, 100);
        let got = st
            .credited_all("p", "h", "t", crate::suites::GREEN_KIND)
            .unwrap();
        assert_eq!(got.into_iter().collect::<Vec<_>>(), names(&["a", "b"]));
    }

    #[test]
    fn known_red_quarantined_credited_and_flaky_names_write_no_green() {
        let (_d, st) = store();
        let s = suite("cargo-workspace");
        let j = judged(
            vec![
                Case::pass("ok"),
                Case::pass("known"),
                Case::pass("s3 (cached)").credited(),
                Case::pass("s4 (from cargo-workspace)").credited(),
                Case::pass("flaky"),
            ],
            "test flaky ... FAILED\ntest flaky ... ok\n",
        );
        let ev = evidence_of(&s, &[], &ran("node-1", true), &j, &names(&["known"]), true)
            .expect("recorded");
        assert_eq!(ev.kind, GREEN_KIND);
        assert_eq!(ev.greens, names(&["ok"]));
        assert_eq!(ev.reds, names(&["flaky"]));
        write_evidence(&st, "p", "h", "t", 1, "r1", &ev, 100);
        // A later run that passes the flaky test does not revive it.
        let later = judged(vec![Case::pass("flaky"), Case::pass("ok")], "");
        let ev2 = evidence_of(&s, &[], &ran("node-1", true), &later, &[], true).unwrap();
        write_evidence(&st, "p", "h", "t", 2, "r2", &ev2, 200);
        let got = st
            .credited_all("p", "h", "t", crate::suites::GREEN_KIND)
            .unwrap();
        assert_eq!(got.into_iter().collect::<Vec<_>>(), names(&["ok"]));
    }

    /// A cut run still says what its finished shards passed, as a split run's does.
    fn local_run(st: &mason_store::Store, known: &[String], output: &str, cut: bool) {
        let s = regex_suite("cargo-workspace");
        let mut r = ran("local", false);
        r.timed_out = cut;
        r.step = cut.then(|| crate::suites::run::StepFacts {
            finished_output: output.into(),
            ..Default::default()
        });
        r.output = output.to_string();
        let j = judge_ran(&s, &r, Path::new("."));
        record_local_passes(
            st,
            "p",
            &Definition::empty(),
            &s,
            &[],
            1,
            "t",
            &r,
            &j,
            known,
        );
    }

    fn local_greens(st: &mason_store::Store) -> Vec<String> {
        let h = family_hash(&Definition::empty(), &regex_suite("cargo-workspace"));
        let got = st.credited_all("p", &h, "t", LOCAL_STEP_KIND).unwrap();
        got.into_iter().collect()
    }

    #[test]
    fn a_local_step_run_keeps_its_passes_by_the_rules_of_every_run() {
        let (_d, st) = store();
        let output =
            "test ok ... ok\ntest known ... ok\ntest flaky ... FAILED\ntest flaky ... ok\n\
                      test bad ... FAILED\n";
        local_run(&st, &names(&["known"]), output, false);
        assert_eq!(local_greens(&st), names(&["ok"]));
        // A later red takes the pass back, cut or not.
        local_run(&st, &[], "test ok ... FAILED\n", true);
        assert!(local_greens(&st).is_empty());
    }

    #[test]
    fn a_cut_local_run_leaves_no_pass() {
        let (_d, st) = store();
        local_run(&st, &[], "test a ... ok\n", true);
        assert!(local_greens(&st).is_empty());
    }

    #[test]
    fn a_credited_name_of_a_local_run_is_no_pass() {
        let (_d, st) = store();
        let s = regex_suite("cargo-workspace");
        let r = ran("local", false);
        let j = judged(
            vec![Case::pass("a"), Case::pass("s3 (cached)").credited()],
            "",
        );
        record_local_passes(&st, "p", &Definition::empty(), &s, &[], 1, "t", &r, &j, &[]);
        assert_eq!(local_greens(&st), names(&["a"]));
    }

    /// Nothing that asks the store whether a test is green sees a local step's passes.
    #[test]
    fn no_reader_of_green_rows_counts_a_local_pass() {
        let (_d, st) = store();
        let trees = names(&["t"]);
        let before = st.green_marker("p", &trees).unwrap();
        local_run(&st, &[], "test a ... ok\n", false);
        assert_eq!(local_greens(&st), names(&["a"]));
        let h = family_hash(&Definition::empty(), &regex_suite("cargo-workspace"));
        // The nightly's reuse and CI ask these two.
        assert!(st
            .green_rows_of("p", &names(&["a"]), &trees)
            .unwrap()
            .is_empty());
        assert_eq!(st.green_marker("p", &trees).unwrap(), before);
        // Debts, the testing step's credit and folding ask by kind.
        for kind in [GREEN_KIND, DEVELOP_KIND] {
            assert!(st.credited_all("p", &h, "t", kind).unwrap().is_empty());
            assert!(st.green_trees("p", &h, kind, 9).unwrap().is_empty());
        }
        // No whole run is recorded.
        assert_eq!(st.test_green_run("p", &h, "t", GREEN_KIND).unwrap(), None);
        assert_eq!(
            st.test_green_run("p", &h, "t", LOCAL_STEP_KIND).unwrap(),
            None
        );
    }

    #[test]
    fn a_local_run_in_the_agents_worktree_writes_nothing() {
        let s = suite("cargo-workspace");
        let j = judged(vec![Case::pass("a")], "");
        assert!(evidence_of(&s, &[], &ran("local", false), &j, &[], true).is_none());
        // Even a host label with no `ran_on` is no snapshot run.
        assert!(evidence_of(&s, &[], &ran("github", false), &j, &[], true).is_none());
        // A snapshot run on this Mac is evidence too (#3124): the host kind is not a key.
        assert!(evidence_of(&s, &[], &ran("local", true), &j, &[], true).is_some());
    }

    #[test]
    fn an_exit_scripts_run_that_read_a_cache_leaves_evidence_unless_its_cargo_parts_were_left_out()
    {
        let s = suite("exit-scripts");
        let j = judged(vec![Case::pass("s1")], "");
        let r = ran("github", true);
        let cache = vec![("MASON_EXIT_CACHE".to_string(), "/c".to_string())];
        assert!(evidence_of(&s, &cache, &r, &j, &[], true).is_some());
        let task = vec![("MASON_TASK_CACHE".to_string(), "/c".to_string())];
        assert!(evidence_of(&s, &task, &r, &j, &[], true).is_some());
        let left_out = vec![("MASON_TESTS_ALREADY_RAN".to_string(), "1".to_string())];
        assert!(evidence_of(&s, &left_out, &r, &j, &[], true).is_none());
        assert!(evidence_of(&s, &[], &r, &j, &[], true).is_some());
        // Cargo suites do not read the caches: the same env does not stop them.
        let cargo = suite("cargo-workspace");
        assert!(evidence_of(&cargo, &cache, &r, &j, &[], true).is_some());
    }

    #[test]
    fn a_whole_clean_run_records_its_executed_total_with_the_credited_ones() {
        let s = suite("cargo-workspace");
        let j = judged(
            vec![Case::pass("a"), Case::pass("b")],
            "test-shard: 3 credited test(s) not run\ntest-shard: 2 credited test(s) not run\n",
        );
        let ev = evidence_of(&s, &[], &ran("github", true), &j, &[], true).unwrap();
        assert_eq!(ev.listing, Some(2 + 5));
        // A red run gives no listing.
        let mut red = judged(vec![Case::pass("a"), Case::fail("b", "x")], "");
        red.verdict = Verdict::Green;
        let ev = evidence_of(&s, &[], &ran("github", true), &red, &[], true).unwrap();
        assert_eq!(ev.listing, None);
        assert_eq!(
            credited_not_run("test-shard: x credited test(s) not run"),
            0
        );
    }

    #[test]
    fn a_retry_on_the_same_tree_skips_exactly_the_credited_names_and_a_new_tree_none() {
        let (_d, st) = store();
        st.put_test_greens(
            "p",
            "h",
            "t1",
            crate::suites::GREEN_KIND,
            &names(&["a", "b"]),
            1,
            10,
        )
        .unwrap();
        st.put_test_reds("p", "h", "t1", &names(&["b"]), 10)
            .unwrap();
        let skip_for = |tree: &str| {
            let got = st
                .credited_all("p", "h", tree, crate::suites::GREEN_KIND)
                .unwrap();
            let all: Vec<String> = got.into_iter().collect();
            let mut spec = crate::remote::spec_for(
                "p",
                "r2",
                None,
                "cmd",
                Duration::from_secs(1),
                &[(
                    crate::remote::SKIP_TESTS_ENV.to_string(),
                    crate::remote::skip_env_value("github", &all),
                )],
                "x",
                "",
            );
            spec.shard_command = Some("sh".into());
            crate::remote::take_skip(&mut spec, "github");
            assert!(spec
                .env
                .iter()
                .all(|(k, _)| k != crate::remote::SKIP_TESTS_ENV));
            let v: serde_json::Value =
                serde_json::from_str(&crate::remote::run_json(&spec)).unwrap();
            v["skip"].clone()
        };
        assert_eq!(skip_for("t1"), serde_json::json!(["a"]));
        assert_eq!(skip_for("t2"), serde_json::json!([]));
        // A list made for another host kind, or a run with no shard command, takes nothing.
        let mut spec = crate::remote::spec_for(
            "p",
            "r",
            None,
            "c",
            Duration::from_secs(1),
            &[(
                crate::remote::SKIP_TESTS_ENV.to_string(),
                crate::remote::skip_env_value("node", &names(&["a"])),
            )],
            "x",
            "",
        );
        spec.shard_command = Some("sh".into());
        crate::remote::take_skip(&mut spec, "github");
        assert!(spec.skip.is_empty());
    }

    #[test]
    fn a_suite_is_not_run_only_when_every_planned_name_is_credited_and_a_listing_is_recorded() {
        let credit = |listing: Option<usize>, have: &[&str]| Credit {
            names: have.iter().map(|s| s.to_string()).collect(),
            listing: listing.map(|n| (n, "run-9".to_string())),
        };
        let plan = names(&["a", "b"]);
        assert_eq!(
            all_credited(&credit(Some(2), &["a", "b"]), &plan),
            Some("run-9".into())
        );
        // One planned name is not credited: the suite runs.
        assert_eq!(all_credited(&credit(Some(2), &["a", "c"]), &plan), None);
        // No recorded listing: a plan may omit new tests.
        assert_eq!(all_credited(&credit(None, &["a", "b"]), &plan), None);
        // The listing holds more tests than are credited (one was red): the suite runs.
        assert_eq!(all_credited(&credit(Some(3), &["a", "b"]), &plan), None);
        // Nothing planned proves nothing.
        assert_eq!(all_credited(&credit(Some(0), &[]), &[]), None);
    }

    #[test]
    fn the_evidence_key_hashes_the_definitions_own_suite_not_a_filled_copy() {
        let mut def = mason_definition::Definition::empty();
        let s = suite("cargo-workspace");
        def.testing.suites.push(s.clone());
        let mut copy = s.clone();
        copy.command = "cargo test --target-dir /x/1".into();
        copy.narrowed = true;
        assert_eq!(evidence_hash(&def, &copy), evidence_hash(&def, &s));
        assert_eq!(evidence_hash(&def, &s), suite_def_hash(&def, &s));
    }
}

#[cfg(test)]
mod landing_credit_tests {
    //! Decision 2893: what a landing batch, a debt run and a ledger rerun leave out.
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn store() -> (tempfile::TempDir, mason_store::Store) {
        let d = tempfile::tempdir().unwrap();
        let st = mason_store::Store::open(d.path().join("mason.db")).unwrap();
        (d, st)
    }

    fn credit(st: &mason_store::Store, tree: &str) -> Credit {
        Credit {
            names: st
                .credited_all("p", "h", tree, crate::suites::GREEN_KIND)
                .unwrap(),
            listing: st
                .test_green_run("p", "h", tree, crate::suites::GREEN_KIND)
                .unwrap(),
        }
    }

    #[test]
    fn a_rerun_on_the_same_tree_leaves_out_the_passes_and_runs_the_one_that_failed() {
        let (_d, st) = store();
        // The batch's first verification of tree T: three passes, one red.
        st.put_test_greens(
            "p",
            "h",
            "T",
            crate::suites::GREEN_KIND,
            &names(&["a", "b", "c"]),
            1,
            1,
        )
        .unwrap();
        st.put_test_reds("p", "h", "T", &names(&["c"]), 2).unwrap();
        let planned = names(&["a", "b", "c", "d"]);
        let plan = plan_from(&credit(&st, "T"), "github", &planned, &[]).unwrap();
        assert_eq!(
            plan.names,
            names(&["a", "b"]),
            "the red one and the unrun one are not credited"
        );
        assert_eq!(plan.whole_run, None);
        assert!(plan
            .note("cargo-workspace")
            .contains("2 test(s) already green on this tree, not run again"));
        let env = plan.skip_env().unwrap();
        assert_eq!(
            env,
            crate::remote::skip_env_value("github", &names(&["a", "b"]))
        );
        // A rung on another tree (a bisect subset, a fix) credits nothing.
        assert_eq!(plan_from(&credit(&st, "T2"), "github", &planned, &[]), None);
    }

    #[test]
    fn a_known_red_name_is_run_whatever_a_row_says() {
        let (_d, st) = store();
        st.put_test_greens(
            "p",
            "h",
            "T",
            crate::suites::GREEN_KIND,
            &names(&["a", "k"]),
            1,
            1,
        )
        .unwrap();
        st.put_test_green_run("p", "h", "T", crate::suites::GREEN_KIND, 2, "run-1", 1)
            .unwrap();
        let known = names(&["k"]);
        let plan = plan_from(&credit(&st, "T"), "github", &names(&["a", "k"]), &known).unwrap();
        assert_eq!(plan.names, names(&["a"]));
        assert_eq!(
            plan.whole_run, None,
            "a known-red name keeps the suite from counting as covered"
        );
        assert_eq!(
            plan_from(
                &credit(&st, "T"),
                "github",
                &names(&["k"]),
                &names(&["a", "k"])
            ),
            None
        );
    }

    #[test]
    fn a_suite_whose_every_test_is_credited_is_not_run_and_says_so() {
        let (_d, st) = store();
        st.put_test_greens(
            "p",
            "h",
            "T",
            crate::suites::GREEN_KIND,
            &names(&["a", "b"]),
            1,
            1,
        )
        .unwrap();
        st.put_test_green_run("p", "h", "T", crate::suites::GREEN_KIND, 2, "run-9", 1)
            .unwrap();
        let plan = plan_from(&credit(&st, "T"), "github", &names(&["a", "b"]), &[]).unwrap();
        assert_eq!(plan.whole_run.as_deref(), Some("run-9"));
        assert_eq!(plan.skip_env(), None);
        assert!(plan
            .note("s")
            .contains("2 test(s) already green on this tree, not run again"));
        // A node run uses a credit only when nothing is left to run.
        st.put_test_greens(
            "p",
            "h",
            "T3",
            crate::suites::GREEN_KIND,
            &names(&["a"]),
            1,
            1,
        )
        .unwrap();
        assert_eq!(
            plan_from(&credit(&st, "T3"), "node", &names(&["a", "b"]), &[]),
            None
        );
    }
}

#[cfg(test)]
mod ledger_note_tests {
    use super::*;

    #[test]
    fn the_note_names_each_test_with_its_fix_task() {
        let tests = vec!["a::x".to_string(), "b::y".to_string()];
        let note = ledger_note_text(&tests, &|t| (t == "a::x").then_some(77));
        assert!(note.contains("a::x (fix task #77)"), "{note}");
        assert!(note.contains("b::y (no fix task yet)"), "{note}");
        assert_eq!(ledger_note_text(&[], &|_| None), "");
    }

    #[test]
    fn a_different_first_error_is_not_matched_and_the_same_one_is() {
        let held = vec![("t".to_string(), "boom: at /a/b.rs:1:2".to_string())];
        let same = vec![("t".to_string(), "boom: at /c/d.rs:9:9".to_string())];
        let other = vec![("t".to_string(), "kaboom: elsewhere".to_string())];
        let p = vec!["t".to_string()];
        assert_eq!(ledger_matches(&held, &p, &same, &[]), p);
        assert!(ledger_matches(&held, &p, &other, &[]).is_empty());
    }
}
