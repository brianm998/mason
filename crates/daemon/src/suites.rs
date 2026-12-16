// SPDX-License-Identifier: GPL-3.0-or-later

//! Test steps that run suites (Part 8). For each suite the change needs, in
//! order: reuse green evidence for the exact tree if there is some; bring the
//! environment up; run the command; read its output with the suite's parser;
//! judge it (green requires proof); and classify a red before blaming the task
//! (environmental, flaky, baseline, quarantined, or product). Then the optional
//! gates, and the closing verdict.
//!
//! Skipping by force works at any moment, including mid-run: the suite is
//! stopped, the lanes already green keep their results, and a debt is recorded.

use crate::daemon::{now_ms, Daemon};
use crate::definition_selection::{self, Impact};
use crate::jobs::{run_shell, tail, Ctx};
use crate::progress::FileTail;
use crate::sched::needs_of;
use crate::watch::Thresholds;
use mason_core::progress::{Change, Figure, Report, Source, SubProgress};
use mason_core::*;
use mason_definition::graph::Outcome;
use mason_definition::{Definition, RepeatMode, Step};
use mason_landing::git;
use mason_scheduler::Needs;
use mason_step_host::client::{collect_to_file_until, ClientError, HostClient};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::protocol::{CURRENT, PREVIOUS};
use mason_testing::basered::{self, RedKind};
use mason_testing::env as lifecycle;
use mason_testing::gates;
use mason_testing::parse::parse;
use mason_testing::verdict::{classify, closing, judge, Inputs};
use mason_testing::LiveCount;
use mason_testing::{
    Closing, RedClass, Results, Selection, Signature, Suite, SuiteOutcome, Verdict, When,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---- which suites a change needs -------------------------------------------

pub struct Sel {
    pub suite: Suite,
    pub selected: bool,
    pub why: String,
    pub(crate) whole: bool,
    pub(crate) candidate: bool,
}

/// Paths the task's branch changes against its base.
pub(crate) fn changed_paths(repo: &Path, base_ref: &str, branch: &str) -> Option<Vec<String>> {
    definition_selection::diff_paths(repo, &[&format!("{base_ref}...{branch}")]).ok()
}

/// Paths the worktree differs in from the merge base with `base_ref`: committed,
/// uncommitted and new files, so a `run_check` sees work not yet committed.
pub(crate) fn worktree_paths(wt: &Path, base_ref: &str) -> Option<Vec<String>> {
    let base = git::run(wt, &["merge-base", base_ref, "HEAD"]).ok()?;
    let mut v = definition_selection::diff_paths(wt, &[base.trim()]).ok()?;
    let new = git::run(wt, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    v.extend(new.lines().filter(|p| !p.is_empty()).map(String::from));
    v.sort();
    v.dedup();
    Some(v)
}

fn task_impact(c: &Ctx, head: &str) -> Impact {
    let (_, mut impact) = Impact::task(&c.d, &c.project, head);
    impact.require_approval(|change| {
        change.reasons.is_empty() || definition_selection::approved_head(&c.d, c.task.0, head)
    });
    impact
}

/// A paths-only caller has no definition versions to compare.
pub fn plan_for(def: &Definition, step: &Step, paths: Option<Vec<String>>, when: When) -> Vec<Sel> {
    plan_impact(def, step, &Impact::paths(paths), when, false)
}

pub(crate) fn plan_impact(
    def: &Definition,
    step: &Step,
    impact: &Impact,
    when: When,
    candidate_commands: bool,
) -> Vec<Sel> {
    let t = &def.testing;
    let replacements = impact.change().map(|change| &change.replacements);
    let mut names = step.suites.clone();
    if candidate_commands {
        if let Some(change) = impact.change() {
            names.extend(
                change
                    .replacements
                    .keys()
                    .filter(|name| !step.suites.contains(name))
                    .cloned(),
            );
        }
    }
    let selection = impact.select(&t.impact, &names);
    let bound = |s: &Suite| {
        if t.bindings.is_empty() {
            when == When::TestStep
        } else {
            t.bindings
                .iter()
                .any(|b| b.level == s.level && b.when.contains(&when))
        }
    };
    let why_not = match when {
        When::Development => "its level is not bound to development",
        _ => "its level is not bound to the test step",
    };
    let unmapped_why = impact
        .paths
        .as_deref()
        .and_then(|p| t.impact.first_unmapped(p))
        .map(|f| format!("an unmapped path runs everything ({f})"))
        .or_else(|| impact.note())
        .unwrap_or_else(|| "an unmapped path runs everything".to_string());
    names
        .iter()
        .filter_map(|name| {
            let trusted = t.suite(name);
            let candidate = replacements
                .and_then(|s| s.get(name))
                .filter(|_| candidate_commands);
            let s = candidate.or(trusted)?;
            let whole = impact.whole(name);
            let (selected, why) = match &selection {
                _ if !bound(s) && !trusted.is_some_and(bound) => (false, why_not.to_string()),
                _ if whole => (true, impact.why(name).unwrap_or_default()),
                Selection::All => (true, unmapped_why.clone()),
                Selection::Some(v) if v.contains(name) => {
                    (true, "the impact map selects it".into())
                }
                Selection::Some(_) => (false, "the impact map does not select it".into()),
            };
            Some(Sel {
                suite: s.clone(),
                selected,
                why,
                whole,
                candidate: candidate.is_some(),
            })
        })
        .collect()
}

fn task_plan(c: &Ctx, impact: &Impact) -> Vec<Sel> {
    plan_impact(&c.def, &c.step, impact, When::TestStep, true)
}

/// What a suite holds while its command runs: its own `uses` and those of its environment.
pub(crate) fn suite_uses(
    def: &Definition,
    suite: &Suite,
) -> std::collections::BTreeMap<String, u32> {
    let mut uses = suite.uses.clone();
    if let Some(e) = def.testing.environment(&suite.env) {
        // A device environment leases one device of its kind.
        if let Some(kind) = crate::targets::kind_of_env(e) {
            let u = uses.entry(kind.capability()).or_insert(0);
            *u = (*u).max(1);
        }
        for (k, v) in &e.uses {
            let u = uses.entry(k.clone()).or_insert(0);
            *u = (*u).max(*v);
        }
    }
    uses
}

/// Whether the step queues suite by suite instead of holding everything for the whole step:
/// some selected suite builds first, or needs the whole machine (s340), or two or more only
/// build and can run side by side (s345). A step-wide lease with `exclusive` in it would keep
/// every other build and test off the machine for the whole step, though only the exclusive
/// suites need that.
pub fn builds_per_suite(c: &Ctx) -> bool {
    let paths = changed_paths(&c.project.path, &c.project.base_ref(), &c.branch);
    let impact = Impact::paths(paths);
    if impact.changed_definition() {
        return true;
    }
    let chosen: Vec<Suite> = task_plan(c, &impact)
        .into_iter()
        .filter(|s| s.selected)
        .map(|s| s.suite)
        .collect();
    queues_per_suite(&c.def, &c.step, &chosen)
}

/// [`builds_per_suite`] over the selected suites.
fn queues_per_suite(def: &Definition, step: &Step, chosen: &[Suite]) -> bool {
    chosen
        .iter()
        .any(|s| s.build.is_some() || run_needs(def, step, s).exclusive)
        || chosen.iter().filter(|s| compile_only(def, step, s)).count() > 1
}

/// What one suite's run holds in a step that queues suite by suite: the step's `uses` and the
/// suite's own. The step's `compile` is dropped for every suite: one that built first has had
/// its compile slot already, and one with no build does not compile, so holding `compile` for it
/// only reserved slots the compile queue needed (s471). A suite that does compile without a
/// build of its own says so in its own `uses` (`compile = 1`).
pub(crate) fn run_needs(def: &Definition, step: &Step, suite: &Suite) -> Needs {
    let mut uses = crate::jobs::tests_uses(&step.uses);
    for (k, v) in suite_uses(def, suite) {
        let have = uses.entry(k).or_insert(0);
        *have = (*have).max(v);
    }
    needs_of(&uses, None)
}

/// Everything a test step with suites holds while it runs: the step's own
/// `uses` plus those of each selected suite and its environment.
pub fn needs_for(c: &Ctx) -> Needs {
    let paths = changed_paths(&c.project.path, &c.project.base_ref(), &c.branch);
    let chosen = plan_for(&c.def, &c.step, paths, When::TestStep);
    needs_for_plan(c, chosen.iter().filter(|s| s.selected).map(|s| &s.suite))
}

fn needs_for_plan<'a>(c: &Ctx, suites: impl IntoIterator<Item = &'a Suite>) -> Needs {
    let mut n = needs_of(&c.step.uses, None);
    for suite in suites {
        for (k, v) in suite_uses(&c.def, suite) {
            let have = n.amounts.entry(k).or_insert(0);
            *have = (*have).max(v);
        }
    }
    n
}

/// The files a suite's `results_file` names under `cwd`: the path itself, or, when its last
/// segment has a wildcard (`build/test-results/test/*.xml`, one file per test class as
/// Gradle writes them), the matching files in that directory, sorted (s286). A wildcard in
/// an earlier segment is not expanded.
pub(crate) fn results_paths(cwd: &Path, f: &str) -> Vec<PathBuf> {
    let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
    if !name.contains(['*', '?']) {
        return vec![cwd.join(f)];
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(cwd.join(dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| mason_testing::glob::matches(name, &e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    out.sort();
    out
}

/// A suite's results, read before it judges them: every file `results_file` names, one
/// after another (the parsers read test cases from the text, so several files read as one).
pub(crate) fn read_results(cwd: &Path, f: &str) -> std::io::Result<String> {
    let paths = results_paths(cwd, f);
    if paths.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no file matches",
        ));
    }
    let mut text = String::new();
    for p in paths {
        text.push_str(&crate::jobs::read_lossy(&p)?);
        text.push('\n');
    }
    Ok(text)
}

/// Remove a suite's results before it runs, so a run that writes none is not judged on the
/// last run's (and a tool that skips an up-to-date task runs it again).
pub(crate) fn remove_results(cwd: &Path, f: &str) {
    for p in results_paths(cwd, f) {
        let _ = std::fs::remove_file(p);
    }
}

const PROJECT_TEST: &str = "{project_test}";

/// Whether any of the suite's commands names `{project_test}`.
fn uses_project_test(s: &Suite) -> bool {
    let uses = |c: &str| c.contains(PROJECT_TEST);
    uses(&s.command)
        || s.build.as_deref().is_some_and(uses)
        || s.rerun.as_deref().is_some_and(uses)
        || s.skip.as_deref().is_some_and(uses)
        || s.fast_command.as_deref().is_some_and(uses)
        || s.shard_command.as_deref().is_some_and(uses)
        || s.dev_shard_command.as_deref().is_some_and(uses)
        || s.dev_command.as_deref().is_some_and(uses)
        || s.dev_build.as_deref().is_some_and(uses)
}

/// A suite with the project's `test` command written in: `{project_test}` in its
/// `command`, `build` and `rerun` becomes that command, so the owner's per-worktree
/// build directory (set in the project file's `test`) applies to a suite too.
pub(crate) fn with_project_test(suite: &Suite, test: Option<&str>) -> Result<Suite, String> {
    const KEY: &str = PROJECT_TEST;
    let mut s = suite.clone();
    if !uses_project_test(&s) {
        return Ok(s);
    }
    let Some(t) = test else {
        return Err(format!(
            "suite `{}` uses {KEY}, but the project has no `test` command",
            suite.name
        ));
    };
    // A development command lists packages itself (`-p a -p b`); `--workspace` would override
    // that list, so the project's test command goes in without it (its prefix, such as the
    // owner's CARGO_TARGET_DIR, stays).
    let narrow = t.replace(" --workspace", "");
    // A suite narrowed before this fill (a landing batch's `narrow_for_batch_plus`) carries the
    // expanded `dev_command`/`dev_build` in `command`/`build`: they get the narrow form too, or
    // each `-p` group would run the whole workspace (decision 2062). `rerun` names its tests
    // exactly and keeps the whole form, so it finds them in any package.
    let whole_or_narrow = if s.narrowed { narrow.as_str() } else { t };
    s.command = s.command.replace(KEY, whole_or_narrow);
    s.build = s.build.map(|b| b.replace(KEY, whole_or_narrow));
    s.rerun = s.rerun.map(|b| b.replace(KEY, t));
    s.skip = s.skip.map(|b| b.replace(KEY, t));
    s.fast_command = s.fast_command.map(|b| b.replace(KEY, t));
    s.shard_command = s.shard_command.map(|b| b.replace(KEY, t));
    s.dev_command = s.dev_command.map(|b| b.replace(KEY, &narrow));
    s.dev_shard_command = s.dev_shard_command.map(|b| b.replace(KEY, &narrow));
    s.dev_build = s.dev_build.map(|b| b.replace(KEY, &narrow));
    Ok(s)
}

/// Why a narrowed suite must not run as it is: its final `command` or `build` names a `-p`
/// group and still says `--workspace`, which overrides the group so each one runs the whole
/// workspace (decision 2062). `None` when it is fine to run.
pub(crate) fn workspace_widens_groups(s: &Suite) -> Option<String> {
    if !s.narrowed {
        return None;
    }
    let widens = |c: &str| {
        let words: Vec<&str> = c.split_whitespace().collect();
        words.contains(&"--workspace")
            && words
                .iter()
                .any(|w| *w == "-p" || *w == "--package" || w.starts_with("--package="))
    };
    let which = if widens(&s.command) {
        "command"
    } else if s.build.as_deref().is_some_and(widens) {
        "build"
    } else {
        return None;
    };
    Some(format!(
        "{}: refused: the narrowed {which} names -p groups but still says --workspace, which would run the whole workspace once per group",
        s.name
    ))
}

// ---- running commands ------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    No,
    /// A skip was requested.
    Skipped,
    /// The task or its step run is gone.
    Gone,
}

struct Ran {
    code: i32,
    signal: i32,
    output: String,
    stop: Stop,
    timed_out: bool,
    /// The stall watcher killed the tree: why.
    stalled: Option<String>,
    /// How long the command ran, from its host's own records (so a run collected late, after
    /// a daemon restart, is not counted as instant). `None` when they cannot be read.
    ran_ms: Option<u64>,
    /// It ran only some of the suite's tests (s386): its time is not the suite's.
    narrowed: bool,
    /// After a lost host, the finished executables of the lost run were kept and only the rest
    /// ran again (#621): what was reused, for the step's note. Its time is not the suite's either.
    resumed: Option<String>,
    /// It ran on GitHub Actions, not here (#697): where, for the step's note.
    ran_on: Option<String>,
    /// What the runner said about how the command ended (GitHub runs), for the note of a red
    /// whose results file is missing.
    step: Option<StepFacts>,
}

/// Whether the command ended by itself. A run cut off at the runner's limit, stopped at our time
/// limit or killed by the stall watcher did not reach most of its tests, so its named failures
/// never make it pass (decision 2437).
/// Whether the command ended by itself with exit code 0: a run that executed no test then
/// selected none, it did not fail to finish.
fn ran_clean(ran: &Ran) -> bool {
    ran.code == 0 && ran.signal == 0 && ran.stop == Stop::No && run_finished(ran)
}

/// A failed case the result parser adds itself (a world held, a world slot leaked): it is no
/// test of the suite, so no `rerun` filter or base run can select it. It is judged from the run
/// that produced it.
fn is_synthetic_case(name: &str) -> bool {
    name.starts_with("world_slot_hung::") || name.starts_with("world_slot_leak::")
}

/// The note for a red whose failing names no rerun can select, with the first lines of the
/// output that produced them.
fn not_selectable_note(suite: &str, names: &[String], output: &str) -> String {
    let mut lines: Vec<&str> = output
        .lines()
        .filter(|l| {
            l.contains("mason-world-hung")
                || l.contains("mason-world-leak")
                || names.iter().any(|n| {
                    let leaf = n.rsplit("::").next().unwrap_or(n);
                    !leaf.is_empty() && l.contains(leaf)
                })
        })
        .take(5)
        .collect();
    if lines.is_empty() {
        lines = output.lines().take(5).collect();
    }
    format!(
        "`{suite}` is red: `{}` not selectable by the rerun (no test of that name ran in the rerun or on develop); the suite is not run again.\nFirst lines of the output that named them:\n{}\n",
        names.join("`, `"),
        lines.join("\n")
    )
}

fn run_finished(ran: &Ran) -> bool {
    !ran.timed_out && ran.stalled.is_none() && !ran.step.as_ref().is_some_and(|s| s.cut)
}

/// How a runner's command ended, as `result.json` and the run's limits say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct StepFacts {
    /// `result.json` was read (false for a run cut off before it could be written).
    has_result: bool,
    phase: Option<String>,
    run_s: Option<u64>,
    /// Build plus run time in s.
    total_s: Option<u64>,
    /// The run step's `timeout-minutes`.
    timeout_min: Option<u64>,
    cut: bool,
}

/// Record how long a suite's build or run took, when it finished on its own (s385): the
/// scheduler's estimates come from these.
fn record_time(who: &Who, suite: &str, phase: &str, ran: &Ran) {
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

/// Runner counts of a sharded suite's run, `(granted, wanted)`: `None` for a suite of one shard.
fn runner_counts(who: &Who, suite: &Suite) -> Option<(u32, u32)> {
    counts_of(suite.shards, who.cover.runners)
}

/// [`runner_counts`] from the suite's shard count and what its lease was granted (`None`: all).
fn counts_of(shards: u32, granted: Option<u32>) -> Option<(u32, u32)> {
    (shards > 1).then(|| (crate::remote::shards_granted(shards, granted), shards))
}

/// Record one phase of a suite in this test step's run (#1587): what the owner reads in
/// `task show` to see where a long step went. Batches keep waits and reruns alongside their
/// host-specific run segments.
fn note_phase(
    who: &Who,
    suite: &str,
    phase: &str,
    start_ms: u64,
    end_ms: u64,
    runners: Option<(u32, u32)>,
) {
    let Some((task, run)) = who.task else {
        if matches!(phase, "wait" | "rerun") && end_ms >= start_ms {
            crate::batch_suite::segment(
                &who.d.store,
                &who.id_prefix,
                suite,
                phase,
                end_ms - start_ms,
                None,
            );
        }
        return;
    };
    if end_ms < start_ms || (phase == "wait" && end_ms == start_ms) {
        return;
    }
    let _ = who.d.store.put_step_phase(&mason_store::StepPhase {
        task: task.0,
        run: run.0,
        suite: suite.to_string(),
        phase: phase.to_string(),
        start_ms,
        end_ms,
        granted: runners.map(|r| r.0),
        wanted: runners.map(|r| r.1),
    });
}

/// Record each test's own time from a finished run, whole or narrowed (s634). Tests whose
/// output carried no time are left out.
fn record_test_times(who: &Who, suite: &str, results: &Results) {
    let times = results.test_times();
    let _ = who
        .d
        .store
        .record_test_times(&who.project, suite, &times, now_ms());
}

/// Record each test executable's own time from a finished cargo run's log, whole or narrowed
/// (s649).
fn record_target_times(who: &Who, suite: &str, output: &str) {
    let times = crate::targettimes::parse_log(output);
    let _ = who
        .d
        .store
        .record_target_times(&who.project, suite, &times, now_ms());
}

/// Record how many tests each test executable of a finished cargo run holds (#2258): a filtered
/// run says it too, in its `filtered out` figure.
fn record_target_counts(who: &Who, suite: &str, output: &str) {
    let counts = crate::targettimes::parse_counts(output);
    crate::batch_progress::record_target_counts(&who.d.store, &who.project, suite, &counts);
}

/// The estimate in ms when a narrowed run of `groups` is small enough for the `test-small`
/// lane: the definition declares it and every selected target has a recorded median whose sum
/// is under the project's `small_run_s` (s649).
fn small_run(who: &Who, c: &Ctx, suite: &Suite, groups: &[String]) -> Option<u64> {
    if !c.def.resources.contains_key(crate::jobs::TEST_SMALL) {
        return None;
    }
    let medians = who.d.store.target_medians(&who.project, &suite.name).ok()?;
    crate::targettimes::small_estimate_ms(groups, &medians, c.project.small_run_s)
}

/// What a build or run of `suite` is expected to take at most, from its recorded times (s385).
fn estimate(who: &Who, suite: &str, phase: &str) -> Option<u64> {
    who.d
        .store
        .suite_estimate(&who.project, suite, phase)
        .ok()
        .flatten()
}

type Check = Arc<dyn Fn() -> Stop + Send + Sync>;

/// The key a run is reused under: the tree it runs on and its command (the shape
/// `hostedcheck` files its evidence under). Empty where git cannot be asked at all (a directory
/// that is no worktree), which compares equal to itself and so changes nothing there; in a
/// worktree whose state git cannot read, the key is one no other run shares.
fn run_key_for(cwd: &Path, cmd: &str) -> String {
    if git::run(cwd, &["rev-parse", "--git-dir"]).is_err() {
        return String::new();
    }
    crate::hostedcheck::key_of(&crate::hostedcheck::tree_key(cwd), cmd)
}

/// The file in a host's directory that says which key it was started for.
fn host_key_file(dir: &Path) -> PathBuf {
    dir.join("run.key")
}

/// Is there a host in `dir` that was not started for `key`? One with no key file was started
/// before the key was written, and counts as another.
fn host_is_stale(dir: &Path, key: &str) -> bool {
    !key.is_empty()
        && dir.join("host.kv").exists()
        && std::fs::read_to_string(host_key_file(dir)).ok().as_deref() != Some(key)
}

/// Stop the host `id` (and its second try) and take its directory away, with the log it wrote
/// under `log_dir`: a run for another tree is not attached to.
fn discard_host(hosts: &Path, id: &str, log_dir: &Path) {
    for on in [id.to_string(), mason_hostloss_id(id)] {
        let dir = hosts.join(&on);
        if !dir.exists() {
            continue;
        }
        if let Ok(mut h) = HostClient::connect(&dir.join("sock"), PREVIOUS, CURRENT, "daemon") {
            let _ = h.stop(1000);
        }
        let _ = mason_step_host::registry::reap_dir_by(&dir, "daemon");
        let _ = std::fs::remove_dir_all(&dir);
        for ext in ["log", "exit"] {
            let _ = std::fs::remove_file(log_dir.join(format!("{on}.{ext}")));
        }
    }
}

fn mason_hostloss_id(id: &str) -> String {
    crate::hostloss::rerun_id(id)
}

/// Every attempt a step run started for one suite and rung: `<id>\t<key>` per line, written
/// before the run starts, so a recovered step finds each run it started (#1074).
fn attempts_file(who: &Who, tag: &str, suite: &str) -> PathBuf {
    who.log_dir
        .join(format!("{}-{tag}-{suite}.attempts", who.id_prefix))
}

fn read_attempts(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (id, key) = l.split_once('\t').unwrap_or((l, ""));
            (!id.is_empty()).then(|| (id.to_string(), key.to_string()))
        })
        .collect()
}

fn write_attempts(path: &Path, list: &[(String, String)]) {
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let text: String = list.iter().map(|(i, k)| format!("{i}\t{k}\n")).collect();
    let _ = std::fs::write(path, text);
}

/// What a recovered step finds of the runs its earlier job started.
struct Recovered {
    /// The latest attempt for the current key, to attach to.
    attach: Option<String>,
    /// There were attempts on record, so the plain first id may be a stale one.
    had_any: bool,
}

/// What recovery decided about the attempts on record for `key`: the one to attach to (the
/// latest for this key), the ones to cancel (another key, or replaced by a newer attempt),
/// and whether any of those was for another key.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    attach: Option<String>,
    cancel: Vec<String>,
    tree_changed: bool,
}

fn plan_recovery(all: &[(String, String)], key: &str) -> Plan {
    let latest = all.iter().rposition(|(_, k)| k == key);
    let mut plan = Plan {
        attach: latest.map(|i| all[i].0.clone()),
        cancel: vec![],
        tree_changed: false,
    };
    for (i, (id, k)) in all.iter().enumerate() {
        if Some(i) == latest {
            continue;
        }
        plan.tree_changed |= k != key;
        plan.cancel.push(id.clone());
    }
    plan
}

/// A step that starts its job again after a restart: read the attempts on record, cancel every
/// run that is for another key or was replaced by a newer attempt (giving its runner unit
/// back), and name the one to attach to. The record keeps only that one.
fn recover_attempts(who: &Who, tag: &str, suite: &str, key: &str) -> Recovered {
    let path = attempts_file(who, tag, suite);
    let all = read_attempts(&path);
    if all.is_empty() {
        return Recovered {
            attach: None,
            had_any: false,
        };
    }
    let plan = plan_recovery(&all, key);
    for id in &plan.cancel {
        tracing::info!(%id, new = %key, "not reusing an earlier run: another tree, command or a newer attempt");
        crate::remote::cancel_record(&who.d, &who.log_dir.join(format!("{id}.remote")));
        discard_host(&who.d.cfg.hosts_dir(), id, &who.log_dir);
    }
    let keep: Vec<(String, String)> = all
        .iter()
        .filter(|(i, _)| plan.attach.as_ref() == Some(i))
        .cloned()
        .collect();
    write_attempts(&path, &keep);
    if let Some(run) = who.run() {
        let text = if plan.attach.is_some() {
            Some(format!("reattached to {suite} (same tree)"))
        } else if plan.tree_changed {
            Some(format!("{suite} started again: the tree changed"))
        } else {
            None
        };
        if let Some(t) = text {
            who.d.progress_report(run, |p, now| p.set_message(&t, now));
        }
    }
    Recovered {
        attach: plan.attach,
        had_any: true,
    }
}

/// Record attempt `id` for `key` before it starts.
fn note_attempt(who: &Who, tag: &str, suite: &str, id: &str, key: &str) {
    let path = attempts_file(who, tag, suite);
    let mut all = read_attempts(&path);
    if all.iter().any(|(i, _)| i == id) {
        return;
    }
    all.push((id.to_string(), key.to_string()));
    write_attempts(&path, &all);
}

/// Run a suite command under a step host. If the host is lost before the command
/// finished, run it once more on a fresh host (`<id>-host1`) and judge that run; a
/// second loss in a row is an error naming both. A lost host is never a result.
#[allow(clippy::too_many_arguments)]
fn run_hosted(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    th: Thresholds,
    env: Vec<(String, String)>,
    place: Option<(Option<TaskId>, &Suite)>,
    cover: &Cover,
) -> Result<Ran, String> {
    run_hosted_resuming(
        d, project, id, cmd, cwd, limit, log_dir, check, run, watch, th, env, None, place, cover,
        None,
    )
}

/// [`run_hosted`]; with a `resume` template (`resume::template`), a lost host's finished cargo
/// test executables are kept and only the others run on the fresh host, the verdict reading
/// both (#621). A second loss in a row still fails the step.
#[allow(clippy::too_many_arguments)]
fn run_hosted_resuming(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    th: Thresholds,
    env: Vec<(String, String)>,
    resume: Option<&str>,
    place: Option<(Option<TaskId>, &Suite)>,
    cover: &Cover,
    batch_round: Option<&str>,
) -> Result<Ran, String> {
    use crate::hostloss as hl;
    let covered = cover.covered;
    // Where the run goes (#697, #698). A task's test step asks (`place`), and so does its
    // base probe (#1608); a landing batch and a debt follow the global switch (#702). A remote run is returned as the same
    // `Ran`, so it is judged by the code below this call, not by it. A suite whose build runs
    // as its own step here has none when it goes remote: the build comes first in the command.
    // Held until this function returns, so for the whole local run.
    let mut fallback: Option<crate::sched::Lease> = None;
    // A node returns the same `Ran` GitHub does (`run_on_node`, the multi-machine plan).
    let exec = crate::remote::executor_observed(
        d,
        project,
        crate::remote::Kind::Suite,
        place,
        |decision| {
            if let Some((round, suite)) = batch_round.zip(watch) {
                crate::batch_suite::placed(d, project, round, &suite.name, decision);
            }
        },
    );
    // Why a node cannot be sent the run at all (not a loss that a wait mends).
    let mut refused: Option<String> = None;
    if exec.is_off_machine() {
        // The base's gate scripts travel in the snapshot (#2380).
        let env = crate::gates::remote_env(d, project, &env);
        let build = place.and_then(|(_, s)| s.build.as_deref());
        let ran = match &exec {
            crate::remote::Executor::GitHub { runs_on } => {
                // The suite runs on GitHub: a node unit its step holds is for no job there
                // (#2523), so it goes back before the run starts or attaches.
                if let Some(g) = &cover.giver {
                    let back = g.give_back_node_units();
                    if !back.is_empty() {
                        tracing::info!(run = %id, units = ?back, "the suite runs on GitHub: gave back the node unit its step held");
                    }
                }
                run_remote(
                    d,
                    project,
                    id,
                    build,
                    cmd,
                    cwd,
                    limit,
                    log_dir,
                    &check,
                    run,
                    watch,
                    &env,
                    runs_on,
                    covered,
                    cover.giver.clone(),
                    cover.runners,
                    cover.units_held(),
                )?
            }
            crate::remote::Executor::Node { nid, .. } => {
                // A batch's runner units are not what a node run uses.
                cover.release_units();
                run_on_node(
                    d,
                    project,
                    id,
                    build,
                    cmd,
                    cwd,
                    limit,
                    log_dir,
                    &check,
                    run,
                    watch,
                    &env,
                    nid,
                    &mut refused,
                    place,
                    cover.giver.clone(),
                )?
            }
            crate::remote::Executor::Local => None,
        };
        if let Some(ran) = ran {
            return Ok(ran);
        }
        // Not on GitHub after all: a batch's runner units go back before a node or this machine
        // takes the run.
        cover.release_units();
        // GitHub gave a run back that waited too long for a runner (`favor-remote`): a node with
        // room takes it before this machine does.
        if matches!(exec, crate::remote::Executor::GitHub { .. }) {
            if let Some(room) = crate::nodes::best_room(d, project, place.map(|(_, s)| s)) {
                let build = place.and_then(|(_, s)| s.build.as_deref());
                if let Some(ran) = run_on_node(
                    d,
                    project,
                    id,
                    build,
                    cmd,
                    cwd,
                    limit,
                    log_dir,
                    &check,
                    run,
                    watch,
                    &env,
                    &room.nid,
                    &mut refused,
                    place,
                    None,
                )? {
                    return Ok(ran);
                }
            }
        }
        // A project that may not run this here (`remote` mode, fallback none) does not: GitHub,
        // then a node with room, then a wait. Nothing takes a local slot or starts a step host.
        // Under `[nodes] coordinator_only` that holds for every run, a suite or not.
        if place.is_some() || crate::place::coordinator_only(d) {
            let task = place.and_then(|(t, _)| t);
            let github = place.is_none_or(|(_, s)| s.github);
            if crate::hostedcheck::stays_off_for(d, project, task.map(|t| t.0), github) {
                let ran = off_machine_until_placed(
                    d,
                    project,
                    id,
                    cmd,
                    cwd,
                    limit,
                    log_dir,
                    &check,
                    run,
                    watch,
                    &env,
                    place,
                    cover,
                    &mut refused,
                    place.map(|(_, s)| s),
                )?;
                return Ok(ran);
            }
        }
        // `fallback = "local"` (or no node with room) sent it here. Its step holds runner pool units, not this
        // machine's slots (#761), so it takes what the definition's test step `uses` before it
        // starts, under the same limits and CPU and thermal holds as a local test step.
        if !mason_step_host::registry::find_dir(&d.cfg.hosts_dir(), id)
            .join("host.kv")
            .exists()
        {
            let uses = test_step_uses(d, project);
            let task = place.and_then(|(t, _)| t);
            let label = format!(
                "{} {id} (no GitHub runner, run here)",
                task.map_or_else(|| "suite".to_string(), |t| format!("#{}", t.0))
            );
            fallback = match (&cover.batch, covered) {
                // A landing batch's suite whose slots its lease does not hold takes them now,
                // ranked as the batch's own work (s943).
                (Some((owner, _)), false) => {
                    crate::remote::fallback_lease_for_batch(d, project, owner, &uses, &label)?
                }
                // `covered`: a landing batch holds this machine's slots for this very run, so
                // it does not ask again (s911, decision 0904).
                _ => crate::remote::fallback_lease_unless_covered(
                    d, project, task, &uses, &label, covered,
                )?,
            };
        }
    } else if let (Some((owner, needs)), false) = (&cover.batch, covered) {
        cover.release_units();
        // Placed here, though the batch's lease holds nothing for this suite (it was bound for
        // GitHub when the batch took its slots, or the run is a baseline or a build that never
        // goes there): it takes its slots as the batch before it starts (s943).
        if !mason_step_host::registry::find_dir(&d.cfg.hosts_dir(), id)
            .join("host.kv")
            .exists()
        {
            fallback = crate::remote::batch_lease(
                d,
                project,
                owner,
                needs.clone(),
                &format!("{id} (batch, run here)"),
            )?;
        }
    }
    let _fallback = fallback;
    let key = run_key_for(cwd, cmd);
    let hosts = d.cfg.hosts_dir();
    let again_id = hl::rerun_id(id);
    let mut first = None;
    let mut on = id.to_string();
    let mut cmd = cmd.to_string();
    let mut plan: Option<crate::resume::Plan> = None;
    // The finished part of the lost run, read from its log.
    let planned = |cmd: &mut String, plan: &mut Option<crate::resume::Plan>| {
        if let Some(t) = resume {
            *plan = crate::resume::plan_for(cwd, &log_dir.join(format!("{id}.log")));
            if let Some(p) = plan {
                *cmd = crate::resume::command(t, p);
            }
        }
    };
    // A progress file left by an earlier attempt says nothing about this one.
    if !hosts.join(id).join("host.kv").exists() && !hosts.join(&again_id).join("host.kv").exists() {
        if let Some(f) = watch.and_then(|w| w.progress.as_ref()) {
            remove_results(cwd, f);
        }
    }
    if hosts.join(&again_id).join("host.kv").exists() {
        first = mason_step_host::registry::lost_report(&hosts.join(id)).ok();
        on = again_id.clone();
        planned(&mut cmd, &mut plan);
    }
    loop {
        match run_hosted_once(
            d,
            &on,
            &cmd,
            cwd,
            limit,
            log_dir,
            check.clone(),
            run,
            watch,
            th,
            env.clone(),
            &key,
        ) {
            Ok(mut r) => {
                if let Some(p) = plan.take() {
                    let (code, output) = crate::resume::combine(&p.reused, r.code, &r.output);
                    (r.code, r.output) = (code, output);
                    r.resumed = Some(p.note());
                }
                return Ok(r);
            }
            Err(HostedErr::Other(e)) => return Err(e),
            Err(HostedErr::Lost(rep)) if on == id => {
                hl::record(d, run, id, &rep, true);
                first = Some(*rep);
                on = again_id.clone();
                planned(&mut cmd, &mut plan);
            }
            Err(HostedErr::Lost(rep)) => {
                hl::record(d, run, id, &rep, false);
                return Err(match first {
                    Some(f) => hl::both(&f, &rep),
                    None => hl::lost_text(&rep),
                });
            }
        }
    }
}

/// A suite that came back from where it was sent, in a project that may not run it on this
/// machine: it is placed again until something takes it. Each round asks GitHub (when placement
/// says so), then a node with room; it waits with backoff when a paired node may yet take it, and
/// is an outage (`env_err`, charged to no task) when no place ever can or the node lacks the base.
/// It honours a skip and a daemon shutdown. It takes no local slot and starts no step host.
#[allow(clippy::too_many_arguments)]
fn off_machine_until_placed(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: &Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    env: &[(String, String)],
    place: Option<(Option<TaskId>, &Suite)>,
    cover: &Cover,
    refused: &mut Option<String>,
    suite: Option<&Suite>,
) -> Result<Ran, String> {
    use crate::remote as rm;
    let build = suite.and_then(|s| s.build.as_deref());
    let step = crate::node_exec::poll_interval();
    let mut failed = 0u32;
    loop {
        if let Some(why) = refused.take() {
            return Err(rm::env_err(&why));
        }
        let exec = rm::executor_for(d, project, rm::Kind::Suite, place);
        let mut ran = match &exec {
            rm::Executor::GitHub { runs_on } => run_remote(
                d,
                project,
                id,
                build,
                cmd,
                cwd,
                limit,
                log_dir,
                check,
                run,
                watch,
                env,
                runs_on,
                cover.covered,
                cover.giver.clone(),
                cover.runners,
                cover.units_held(),
            )?,
            rm::Executor::Node { nid, .. } => run_on_node(
                d,
                project,
                id,
                build,
                cmd,
                cwd,
                limit,
                log_dir,
                check,
                run,
                watch,
                env,
                nid,
                refused,
                place,
                cover.giver.clone(),
            )?,
            rm::Executor::Local => None,
        };
        cover.release_units();
        if let (Some(r), rm::Executor::GitHub { .. }) = (&ran, &exec) {
            if let Some(sw) = suite.or(watch) {
                crate::placetimes::record_github(
                    d,
                    project,
                    crate::nodes::refusal_key(&sw.name, &sw.command),
                    crate::placetimes::is_whole(&sw.command, cmd, false),
                    r.ran_ms,
                    r.timed_out,
                    r.ran_on.as_deref().unwrap_or(""),
                    limit.as_millis() as u64,
                );
            }
        }
        if ran.is_none() && refused.is_none() {
            if let Some(room) = crate::nodes::best_room(d, project, suite) {
                ran = run_on_node(
                    d, project, id, build, cmd, cwd, limit, log_dir, check, run, watch, env,
                    &room.nid, refused, place, None,
                )?;
            }
        }
        if let Some(ran) = ran {
            return Ok(ran);
        }
        if let Some(why) = refused.take() {
            return Err(rm::env_err(&why));
        }
        let coordinator = crate::place::coordinator_only(d);
        if coordinator {
            // Nothing here is run on this Mac: it waits for a node or GitHub, and says so.
            if let Some(r) = run {
                let t = format!(
                    "waiting for a node or GitHub: {}",
                    crate::place::COORDINATES
                );
                d.progress_report(r, |p, now| p.set_message(&t, now));
            }
        } else if !matches!(exec, rm::Executor::Node { .. }) && !crate::nodes::may_take(d, project)
        {
            return Err(rm::env_err(
                "no GitHub runner or node could take the suite, and this project's mode does not \
                 run it on this Mac",
            ));
        }
        tracing::warn!(run = %id, "the suite was given back; waiting for a place (this project does not run suites here)");
        let rest = step * (1u32 << failed.min(6));
        failed += 1;
        let began = std::time::Instant::now();
        while began.elapsed() < rest {
            match check() {
                Stop::No => {}
                stop => {
                    return Ok(Ran {
                        code: -1,
                        signal: 9,
                        output: String::new(),
                        stop,
                        timed_out: false,
                        stalled: None,
                        ran_ms: None,
                        narrowed: false,
                        resumed: None,
                        step: None,
                        ran_on: None,
                    })
                }
            }
            if d.is_shutting_down() {
                return Err(rm::env_err("the daemon is stopping; run the suite again"));
            }
            std::thread::sleep(Duration::from_millis(200).min(rest));
        }
    }
}

/// What the definition's test step `uses`: the slots a run that falls back to this machine takes.
fn test_step_uses(d: &Arc<Daemon>, project: &str) -> std::collections::BTreeMap<String, u32> {
    d.project_id_by_name(project)
        .map(|p| d.current_def(p))
        .and_then(|def| {
            def.steps
                .iter()
                .find(|s| s.kind == mason_definition::StepType::Test)
                .map(|s| s.uses.clone())
        })
        .unwrap_or_default()
}

/// Is a run with this `id` (and whether a task owns it) a landing batch's? A task's own run, a
/// debt payment and a ledger run are not.
fn landing_batch(has_task: bool, id: &str) -> bool {
    !has_task && !id.starts_with("debt") && !id.starts_with("ledger")
}

/// A suite command run on GitHub Actions. `covered`: the caller holds this machine's slots for
/// the run, so a fallback's room check does not count them against it. `Ok(None)`: it could not
/// go remote and the project's `fallback` is `local`, so the caller runs it here. An outage or a missing runner is an `Err`
/// that [`crate::remote::environmental`] recognizes.
#[allow(clippy::too_many_arguments)]
fn run_remote(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    build: Option<&str>,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: &Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    env: &[(String, String)],
    runs_on: &str,
    covered: bool,
    giver: Option<crate::sched::Giver>,
    runners: Option<u32>,
    units_held: bool,
) -> Result<Option<Ran>, String> {
    use crate::remote as rm;
    let task = run.and_then(|r| d.world().ok().and_then(|w| w.task_of_open_run(r)));
    // The slots a fallback takes when it is placed here: the same ones `run_one` asks for.
    let uses = test_step_uses(d, project);
    let Some(mut site) = rm::site_for_run(d, project, cwd, task.map(|t| t.0), &uses, covered)
    else {
        return Err(rm::env_err("the project has no [remote_runs] section"));
    };
    // A run no runner picks up moves to a node that has room for it (#2523).
    site.node_move = crate::nodes::queued_move(d, project, task.map(|t| t.0), watch);
    // A suite whose build runs as its own step here goes in `RunSpec.build`, which the runner
    // runs as a separate `sh -c` before the command: joined with `&&`, two leading `cd`s break.
    let mut spec = rm::with_site_env(
        rm::with_build(
            rm::spec_for(project, id, watch, cmd, limit, env, runs_on, ""),
            build,
        ),
        &site,
    );
    spec.tree_key = run_key_for(cwd, cmd);
    // The whole command of a suite that has shards is split across runners (#701); a narrowed
    // run, a run without the known-red tests and the like are not the whole suite and run on one.
    let sharded = watch.and_then(|s| Some((s, rm::shard_command(s, cmd)?)));
    if let Some((s, sc)) = sharded {
        // The broker may have granted fewer runner units than the suite has shards (a flexible
        // request, first in line for what was free): the run then splits that many ways, and a
        // single unit runs the whole command on one runner.
        spec = rm::split_for_grant(spec, s.shards, sc, runners, lists_partial(s), |n| {
            shard_lists(d, project, s, n)
        });
        // A landing batch's narrowed split is bounded: it starts as many shards at once as the
        // runner units its request was granted (the most it asked for was
        // `shard_width::width_now`), and the others follow as those finish (decision 2423).
        if s.narrowed && landing_batch(task.is_some(), id) && spec.shards > 1 {
            let held = match (units_held, &giver) {
                (true, Some(g)) => g
                    .held()
                    .get(mason_scheduler::GHA)
                    .copied()
                    .filter(|n| *n > 0),
                _ => None,
            };
            spec.width = held
                .unwrap_or_else(|| crate::shard_width::width_now(d, runs_on, spec.shards))
                .min(spec.shards);
        }
        // A run that waits for a bigger grant (this machine cannot run it) is split again as
        // this one was.
        let (d, project, suite, sc) = (d.clone(), project.to_string(), s.clone(), sc.to_string());
        site.resplit = Some(Arc::new(move |rs, n| {
            rm::split_for_grant(rs, suite.shards, &sc, Some(n), lists_partial(&suite), |n| {
                shard_lists(&d, &project, &suite, n)
            })
        }));
    }
    let stop = || match check() {
        Stop::No => None,
        Stop::Skipped => Some(rm::StopWhy::Skipped),
        Stop::Gone => Some(rm::StopWhy::Gone),
    };
    // The units the run holds, on record until it ends, for a daemon that restarts (#700).
    let (key, label) = match task {
        Some(t) => (format!("task {}", t.0), format!("#{}", t.0)),
        None => (id.to_string(), id.to_string()),
    };
    // A landing batch that gave its units back asks for them before it pushes anything.
    let grant = if units_held {
        rm::Grant::borrowed(giver, rm::units_for(&spec.runs_on, spec.concurrent()))
    } else {
        rm::Grant::borrowed_given_up(giver)
    };
    grant.note_hold(&rm::holds_dir(&d.cfg.hosts_dir()), &spec.id);
    // A task's own run: its step's row shows each poll and wait, and its suite count follows the
    // result (#2108).
    if let (Some(step), Some(w)) = (run, watch) {
        let (dd, name) = (d.clone(), w.name.clone());
        // Shards done of shards, and the tests of each shard whose job has finished, for the
        // step's count while the run is out. Display only: the verdict is the full parse below.
        let tracker = crate::shard_count::Tracker::new(w.plugin_parser.is_none().then_some(w));
        let gh = site.gh.clone();
        site.on_poll = Some(Arc::new(move |_id, _suite, jobs, every_ms| {
            let counts = tracker.poll(jobs, crate::shard_count::quota_allows(), |id| {
                gh.job_log_text(id, crate::shard_count::LOG_MAX)
            });
            crate::batch_progress::task_beat(
                &dd,
                step,
                &name,
                &rm::job_view(jobs),
                every_ms,
                Some(&counts),
            );
        }));
        let (dd, name) = (d.clone(), w.name.clone());
        site.on_phase = Some(Arc::new(move |t: &str| {
            crate::batch_progress::task_phase(&dd, step, &name, t);
        }));
    }
    let _hold = rm::HoldGuard::new(
        &d.cfg.hosts_dir(),
        &spec,
        &key,
        &label,
        spec.concurrent(),
        log_dir,
        match task {
            Some(_) => "test_step",
            None if id.starts_with("debt") || id.starts_with("ledger") => "debt",
            None => "batch",
        },
        task.map_or(0, |t| t.0),
    );
    Ok(
        match rm::run_or_fallback(&site, &spec, log_dir, &stop, &grant)? {
            None => None,
            Some(rm::Outcome::Stopped(why)) => Some(Ran {
                code: -1,
                signal: 9,
                output: String::new(),
                stop: match why {
                    rm::StopWhy::Skipped => Stop::Skipped,
                    rm::StopWhy::Gone => Stop::Gone,
                },
                timed_out: false,
                stalled: None,
                ran_ms: None,
                narrowed: false,
                resumed: None,
                step: None,
                ran_on: None,
            }),
            Some(rm::Outcome::Done(f)) => {
                let ran = remote_ran(f, watch);
                if let (Some(step), Some(s)) = (run, watch) {
                    if s.plugin_parser.is_none() {
                        if let Ok(r) = parse(s.parser, &ran.output, s) {
                            let n = r.executed() as u64;
                            d.progress_sub(step, &s.name, None, |x| {
                                x.unit = "tests".into();
                                x.done = Figure::counted(n);
                                x.total = Figure::counted(n);
                            });
                        }
                    }
                }
                Some(ran)
            }
        },
    )
}

/// A suite command run on a node: the same `Ran` a step host or a GitHub run gives, so the code
/// that judges a run never knows where it was. `Ok(None)`: no node had room (or the one chosen
/// went away), and the caller places it again: here, with the slots a local run holds, or, where
/// the project may not run it here, somewhere else. `refused` gets the reason when waiting for
/// a node would not help. The suite's build
/// comes first in the job, as its own process.
#[allow(clippy::too_many_arguments)]
fn run_on_node(
    d: &Arc<Daemon>,
    project: &str,
    id: &str,
    build: Option<&str>,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: &Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    env: &[(String, String)],
    nid: &str,
    refused: &mut Option<String>,
    place: Option<(Option<TaskId>, &Suite)>,
    lent: Option<crate::sched::Giver>,
) -> Result<Option<Ran>, String> {
    use crate::remote as rm;
    let Some(base_ref) = rm::base_ref_of(d, project) else {
        *refused = Some("the project's base ref is unknown, so no node can be sent the run".into());
        return Ok(None);
    };
    let mut spec = rm::with_build(
        rm::spec_for(project, id, watch, cmd, limit, env, "node", ""),
        build,
    );
    // A rerun watches no suite: it is still that suite's, for what a node needs to run it.
    if spec.suite.is_empty() {
        spec.suite = place.map(|(_, s)| s.name.clone()).unwrap_or_default();
    }
    let stop = || match check() {
        Stop::No => None,
        Stop::Skipped => Some(rm::StopWhy::Skipped),
        Stop::Gone => Some(rm::StopWhy::Gone),
    };
    // Live counts, for progress only: the verdict is the full parse at the end.
    let name = watch.map(|w| w.name.clone()).unwrap_or_default();
    let mut live = watch.and_then(|w| LiveCount::new(w.parser, w));
    // Which group of a multi-group batch command runs (display only, #2258).
    let mut groups = crate::batch_progress::GroupFeed::new(id, cmd);
    // The build comes first in the job: its output counts the build (display only).
    let mut building = build
        .and(run)
        .zip(watch)
        .map(|(r, w)| crate::buildfeed::BuildFeed::of_suite(d, r, &w.name));
    let mut on_output = |_: u64, b: &[u8]| {
        if let Some(bf) = building.as_mut() {
            bf.feed(b);
        }
        if let Some(g) = groups.as_mut() {
            g.feed(b);
        }
        if let (Some(run), Some(l)) = (run, live.as_mut()) {
            l.feed(b);
            suite_counts(d, run, &name, l);
        }
    };
    // A task's test step of a suite with shards is split as its checks are: the shards the node
    // has no room for go to GitHub (#2429). The suite decides it, not the node.
    let outcome = match place.filter(|(t, _)| t.is_some()) {
        Some((task, suite)) => {
            let guard = check.clone();
            let cs = crate::hostedcheck::CheckSpec {
                id_prefix: id.to_string(),
                log_dir: log_dir.to_path_buf(),
                cmd: cmd.to_string(),
                build: build.map(str::to_string),
                cwd: cwd.to_path_buf(),
                env: env.to_vec(),
                limit,
                tree: crate::hostedcheck::tree_key(cwd),
                stop: Some(Arc::new(move || match guard() {
                    Stop::No => None,
                    _ => Some("the step's run ended".to_string()),
                })),
                holds: Default::default(),
                label: format!(
                    "{} {id}",
                    task.map_or_else(String::new, |t| format!("#{}", t.0))
                ),
                place: Some((task, Box::new(suite.clone()))),
                global: false,
            };
            // The step's own lease holds the node's unit: a split run gives it back while only
            // GitHub shards are out (#2596).
            let grant = lent.map(|g| {
                let held = g.held();
                rm::Grant::borrowed(Some(g), held)
            });
            crate::hostedcheck::execute_on_node(
                d,
                &cs,
                project,
                &spec,
                nid,
                &base_ref,
                &stop,
                &mut on_output,
                grant.as_ref(),
            )
            .0
        }
        None => crate::node_exec::execute(
            d,
            Some(nid),
            &spec,
            cwd,
            &base_ref,
            log_dir,
            &stop,
            &mut on_output,
        ),
    };
    match outcome {
        Ok(rm::Outcome::Done(f)) => {
            let ran = remote_ran(f, watch);
            if let (Some(r), Some(w), true) = (run, watch, build.is_some() && ran.code == 0) {
                d.progress_build_done(r, &w.name);
            }
            Ok(Some(ran))
        }
        Ok(rm::Outcome::Stopped(why)) => Ok(Some(Ran {
            code: -1,
            signal: 9,
            output: String::new(),
            stop: match why {
                rm::StopWhy::Skipped => Stop::Skipped,
                rm::StopWhy::Gone => Stop::Gone,
            },
            timed_out: false,
            stalled: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
        })),
        Err(rm::Fail::Environmental(why)) => {
            tracing::warn!(run = %id, "{why}; not on this node");
            // A node without the run's base is no passing fault: a wait would not mend it (#1197).
            if crate::node_exec::is_base_failure(&why) {
                *refused = Some(why);
            }
            Ok(None)
        }
        Err(rm::Fail::Error(e)) => Err(e),
    }
}

/// Do the shard lists name more than this run's own tests (#873)? A narrowed run takes its
/// share of the whole suite's lists, and a shard command that is not `scripts/test-shard.py`
/// (the exit scripts pick their share on the runner) does not read them at all. A shard that ran
/// none of the listed tests is then no defect.
pub(crate) fn lists_partial(s: &Suite) -> bool {
    let narrowed_cmd = s
        .dev_shard_command
        .as_deref()
        .is_some_and(|c| !crate::remote::unfilled(c));
    s.narrowed
        || narrowed_cmd
        || !s
            .shard_command
            .as_deref()
            .is_some_and(|c| c.contains("test-shard.py"))
}

/// Which tests go to which shard, from the times and names this daemon has recorded for the
/// suite (#701). Nothing recorded gives empty lists: every test then runs on its hash shard.
pub(crate) fn shard_lists(
    d: &Arc<Daemon>,
    project: &str,
    suite: &Suite,
    shards: u32,
) -> Vec<Vec<String>> {
    let weights = d
        .store
        .test_medians(project, &suite.name)
        .unwrap_or_default();
    let mut names: std::collections::BTreeSet<String> = weights.keys().cloned().collect();
    names.extend(d.store.passing_names(&suite.name).unwrap_or_default());
    // A test that was running far past its time at a cut-off has a shard of its own, so a real
    // hang costs one shard (decision 2463).
    names.extend(suite.isolate.iter().cloned());
    crate::cutrerun::isolate(
        crate::shards::assign(&names, &weights, shards),
        &suite.isolate,
    )
}

/// `suite`'s `dev_shard_command` filled in with the pick `n`, when one runner's share of it can be
/// run by scripts/test-shard.py: the packages, or whole test targets (several are a compound shell
/// command with the shard script in front of each cargo command, #873). A pick filtered by name
/// stays on one runner, so `None` (#880).
pub fn dev_shard_for(suite: &Suite, n: &crate::scope::Narrow) -> Option<String> {
    use crate::scope::Narrow;
    let t = suite.dev_shard_command.as_deref()?;
    match n {
        Narrow::Targets(g) if g.is_empty() || g.iter().any(|x| x.contains(" -- ")) => None,
        _ => Some(crate::scope::expand(t, n, false)),
    }
}

/// [`dev_shard_for`], also for a pick with name filters when `est_ms`, its expected time from
/// recorded target times, is over [`crate::targettimes::LONG_RUN_MS`] (#1278). A shorter or
/// unknown one stays on one runner.
pub fn dev_shard_for_long(
    suite: &Suite,
    n: &crate::scope::Narrow,
    est_ms: Option<u64>,
) -> Option<String> {
    use crate::scope::Narrow;
    if let Some(c) = dev_shard_for(suite, n) {
        return Some(c);
    }
    let t = suite.dev_shard_command.as_deref()?;
    match n {
        Narrow::Targets(g)
            if !g.is_empty() && est_ms.is_some_and(|e| e > crate::targettimes::LONG_RUN_MS) =>
        {
            Some(crate::scope::expand(t, n, false))
        }
        _ => None,
    }
}

/// [`dev_shard_for_long`] for a pick `n` of `suite`, with the expected time from `medians` (the
/// suite's recorded target times), and a note when a filtered pick was split for being long
/// (#1580). `landing`: the pick is a landing batch's, which is also split when it has no
/// recorded time and is big ([`crate::shard_width::is_big`], decision 2423): a long run that
/// stays on one runner is cut off at GitHub's limit, and the batch is held.
pub fn dev_shard_noted(
    suite: &Suite,
    n: &crate::scope::Narrow,
    medians: Option<&std::collections::BTreeMap<String, u64>>,
    landing: bool,
) -> (Option<String>, Option<String>) {
    let est = match (n, medians) {
        (crate::scope::Narrow::Targets(g), Some(m)) => crate::targettimes::upper_estimate_ms(g, m),
        _ => None,
    };
    let mut cmd = dev_shard_for_long(suite, n, est);
    let mut big = false;
    if let (true, None, None, crate::scope::Narrow::Targets(g)) = (landing, &cmd, est, n) {
        if !g.is_empty() && crate::shard_width::is_big(g) {
            cmd = suite
                .dev_shard_command
                .as_deref()
                .map(|t| crate::scope::expand(t, n, false));
            big = cmd.is_some();
        }
    }
    let note = match (&cmd, dev_shard_for(suite, n), est) {
        (Some(_), None, Some(e)) => Some(format!(
            "{}: the filtered pick is split across runners: estimated {} min, over {}",
            suite.name,
            e / 60_000,
            crate::targettimes::LONG_RUN_MS / 60_000
        )),
        (Some(_), None, None) if big => Some(format!(
            "{}: the filtered pick is split across runners: no recorded time and the pick is big",
            suite.name
        )),
        _ => None,
    };
    (cmd, note)
}

/// The rerun of a cut-off landing batch's suite (decision 2463): `picked`, the suite as the
/// batch ran it, over `rest` alone (the groups that had not finished), split as any landing pick
/// is. `hang`: tests that were running far past their recorded time at the kill; they run in a
/// shard of their own, and a pick with some is split even when it would not be for its size.
pub fn narrow_for_cut_rest(
    suite: &Suite,
    picked: &Suite,
    rest: &[String],
    hang: &[String],
    medians: Option<&std::collections::BTreeMap<String, u64>>,
) -> Result<Suite, String> {
    let dc = suite
        .dev_command
        .as_ref()
        .ok_or_else(|| "it has no dev_command".to_string())?;
    if rest.is_empty() {
        return Err("nothing is left to run".into());
    }
    let n = crate::scope::Narrow::Targets(rest.to_vec());
    let mut s = picked.clone();
    s.command = crate::scope::expand(dc, &n, false);
    let (mut shard, _) = dev_shard_noted(suite, &n, medians, true);
    if shard.is_none() && !hang.is_empty() {
        shard = suite
            .dev_shard_command
            .as_deref()
            .map(|t| crate::scope::expand(t, &n, false));
    }
    cap_landing_shards(&mut s, shard.is_some());
    s.dev_shard_command = shard;
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    s.isolate = hang.to_vec();
    Ok(s)
}

/// A landing batch's narrowed run that is split takes at most [`crate::shard_width::LANDING_MAX_SHARDS`]
/// shards, however many the whole suite has (decision 2423).
fn cap_landing_shards(s: &mut Suite, split: bool) {
    if split {
        s.shards = crate::shard_width::split_count(s.shards);
    }
}

/// A finished remote run as the `Ran` a step host would have given.
fn remote_ran(mut f: crate::remote::Finished, suite: Option<&Suite>) -> Ran {
    // The shards' outputs are one output, judged by the suite's own parser; a shard that ran none
    // of its tests is red even when the merged count passes `min_tests`.
    if !f.parts.is_empty() {
        let count = |t: &str| match suite {
            Some(s) if s.plugin_parser.is_none() => {
                parse(s.parser, t, s).map_or(0, |r| r.executed())
            }
            // A parser this cannot call cannot say how many ran.
            _ => 1,
        };
        (f.code, f.signal, f.output) = crate::shards::merge_judged(&f.parts, &count);
    }
    let step = StepFacts {
        has_result: !f.timed_out && f.parts.is_empty() && f.ran_ms.is_some(),
        phase: f.phase.clone(),
        run_s: f.run_s,
        total_s: f.ran_ms.map(|m| m / 1000),
        timeout_min: f.timeout_min,
        cut: f.timed_out,
    };
    Ran {
        code: f.code,
        signal: f.signal,
        output: f.output,
        stop: Stop::No,
        timed_out: f.timed_out,
        stalled: None,
        ran_ms: f.ran_ms,
        narrowed: false,
        resumed: None,
        step: Some(step),
        ran_on: Some(f.ran_on),
    }
}

enum HostedErr {
    /// Boxed: the report is large.
    Lost(Box<mason_step_host::registry::LostReport>),
    Other(String),
}

#[allow(clippy::too_many_arguments)]
fn run_hosted_once(
    d: &Arc<Daemon>,
    id: &str,
    cmd: &str,
    cwd: &Path,
    limit: Duration,
    log_dir: &Path,
    check: Check,
    run: Option<StepRunId>,
    watch: Option<&Suite>,
    th: Thresholds,
    env: Vec<(String, String)>,
    key: &str,
) -> Result<Ran, HostedErr> {
    let hosts = d.cfg.hosts_dir();
    let dir = hosts.join(id);
    // A host started for another tree or command is stopped, not attached to (#1074). One with
    // no key file was started before the key was written: it counts as another.
    if host_is_stale(&dir, key) {
        tracing::info!(%id, "not attaching to the host: it was started for another tree or command");
        discard_host(&hosts, id, log_dir);
    }
    if !dir.join("host.kv").exists() {
        // The changed-exit-scripts runner is given the scripts the coverage map selects.
        let mut env = env;
        // The gate scripts the command names come from the base commit, not this tree (#2380).
        if !env.iter().any(|(k, _)| k == crate::gates::ENV) {
            if let Some(g) =
                crate::remote::project_of(d, cwd).and_then(|p| crate::gates::env_for(d, &p, cwd))
            {
                env.push(g);
            }
        }
        crate::exitcov::provide(cmd, cwd, id, &mut env);
        let o = SpawnOptions {
            host_bin: d.cfg.host_bin.clone(),
            root: hosts.clone(),
            id: id.to_string(),
            cmd: vec!["sh".into(), "-c".into(), cmd.to_string()],
            cwd: Some(cwd.to_path_buf()),
            // The run budget is this suite's own limit, the one the watcher below kills at, not
            // the step's shortest (`step_env_pairs`): it replaces any value already in `env`.
            env: crate::jobs::with_run_budget(env, limit),
            clear_env: false,
            stdin: None,
            linger: Duration::from_secs(600),
            heartbeat: d.cfg.heartbeat,
        };
        spawn_host(&o).map_err(|e| HostedErr::Other(format!("cannot start `{cmd}`: {e}")))?;
        if !key.is_empty() {
            let _ = std::fs::write(host_key_file(&dir), key);
        }
    }
    let done = Arc::new(AtomicBool::new(false));
    let why = Arc::new(AtomicU8::new(0)); // 0 none, 1 timed out, 2 skipped, 3 gone
    {
        let (done, why, hdir) = (done.clone(), why.clone(), dir.clone());
        std::thread::spawn(move || {
            let mut end = Instant::now() + mason_step_host::registry::remaining_limit(limit, &hdir);
            let mut credited = mason_step_host::registry::paused_ms(&hdir);
            loop {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                // Minutes the shed held the suite stopped for heat are not charged to its limit.
                if Instant::now() >= end {
                    end += mason_step_host::registry::new_pause_credit(&hdir, &mut credited);
                }
                let stop = if Instant::now() >= end {
                    why.store(1, Ordering::SeqCst);
                    true
                } else {
                    match check() {
                        Stop::No => false,
                        Stop::Skipped => {
                            why.store(2, Ordering::SeqCst);
                            true
                        }
                        Stop::Gone => {
                            why.store(3, Ordering::SeqCst);
                            true
                        }
                    }
                };
                if stop {
                    mason_step_host::client::stop_or_reap(&hdir, 1000, "daemon");
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
    let _ = std::fs::create_dir_all(log_dir);
    let log = log_dir.join(format!("{id}.log"));
    // The step's generic progress: lines and bytes of this suite's output as it arrives.
    let exit = log_dir.join(format!("{id}.exit"));
    // Silence, judged on the whole tree: continue what is stopped, kill what is stuck.
    let stall = crate::watch::Watch::start(d, id, log.clone(), th, {
        let d = d.clone();
        let (name, id) = (
            watch.map(|w| w.name.clone()).unwrap_or_default(),
            id.to_string(),
        );
        move |text| {
            if let Some(run) = run {
                let text = format!("{}: {text}", if name.is_empty() { &id } else { &name });
                d.progress_report(run, |p, now| p.set_message(&text, now));
            }
        }
    });
    let rec = match run {
        Some(run) => {
            if watch.is_some_and(|w| w.pty) {
                d.progress_terminal(run, id);
            }
            d.progress_catch_up(run, id, &log);
            // Live test counts, for progress only: the verdict is the full parse at the end.
            // After a restart the log is read again from its start, so the counts are exact.
            let mut live = watch.and_then(|w| LiveCount::new(w.parser, w));
            // Which group of a multi-group batch command runs (display only, #2258).
            let mut groups = crate::batch_progress::GroupFeed::new(id, cmd);
            let name = watch.map(|w| w.name.clone()).unwrap_or_default();
            // A suite's build run: its output counts units compiled (display only).
            let mut building = crate::buildfeed::building_now()
                .map(|suite| crate::buildfeed::BuildFeed::of_suite(d, run, &suite));
            if let Ok(old) = std::fs::read(&log) {
                if let Some(bf) = building.as_mut() {
                    bf.feed(&old);
                }
                if let Some(g) = groups.as_mut() {
                    g.feed(&old);
                }
                if let Some(l) = live.as_mut() {
                    l.feed(&old);
                    suite_counts(d, run, &name, l);
                }
            }
            let _tail = watch.and_then(|w| w.progress.as_ref()).map(|f| {
                let (d, name) = (d.clone(), name.clone());
                FileTail::start(cwd.join(f), move |r| suite_report(&d, run, &name, &r))
            });
            let observe = &mut |off, b: &[u8]| {
                d.progress_observe(run, id, off, b);
                if let Some(bf) = building.as_mut() {
                    bf.feed(b);
                }
                if let Some(g) = groups.as_mut() {
                    g.feed(b);
                }
                if let Some(l) = live.as_mut() {
                    l.feed(b);
                    suite_counts(d, run, &name, l);
                }
            };
            collect_to_file_until(&dir, &log, &exit, observe, Some(&|| d.is_shutting_down()))
        }
        None => collect_to_file_until(
            &dir,
            &log,
            &exit,
            &mut |_, _| {},
            Some(&|| d.is_shutting_down()),
        ),
    };
    done.store(true, Ordering::SeqCst);
    let rec = match rec {
        Ok(r) => r,
        Err(ClientError::HostLost { .. }) => {
            return Err(match mason_step_host::registry::lost_report(&dir) {
                Ok(rep) => HostedErr::Lost(Box::new(rep)),
                Err(_) => HostedErr::Other("the command was lost (its host died)".into()),
            })
        }
        Err(e) => {
            return Err(HostedErr::Other(format!(
                "cannot collect the command's result: {e}"
            )))
        }
    };
    Ok(Ran {
        code: rec.code,
        signal: rec.signal,
        output: match crate::jobs::read_lossy(&log) {
            Ok(o) => o,
            // A run that wrote nothing has no log; one that cannot be read says nothing about
            // the change and is not judged as empty output (#2927).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(HostedErr::Other(format!(
                    "cannot read the command's log {}: {e}",
                    log.display()
                )))
            }
        },
        stop: match why.load(Ordering::SeqCst) {
            2 => Stop::Skipped,
            3 => Stop::Gone,
            _ => Stop::No,
        },
        // The timer may fire for a run that ended on its own before its limit: a restarted
        // daemon re-attaching to a finished host counts the limit from the host's start (s355).
        timed_out: why.load(Ordering::SeqCst) == 1
            && mason_step_host::registry::ran_past(limit, &dir),
        stalled: stall.as_ref().and_then(|w| w.stalled()),
        ran_ms: match (
            mason_step_host::registry::HostInfo::read(&dir),
            mason_step_host::registry::ExitRecord::read(&dir),
        ) {
            (Ok(h), Ok(e)) => Some(e.ended_ms.saturating_sub(h.started_ms)),
            _ => None,
        },
        narrowed: false,
        resumed: None,
        step: None,
        ran_on: None,
    })
}

/// An expected or minimum total the live count has passed is raised to the count, so the step
/// never reads "N of M" with N > M. A reported total stays as reported.
fn raise_total(s: &mut SubProgress) {
    if matches!(s.total.source, Source::Expected | Source::Minimum) && s.done.value > s.total.value
    {
        s.total.value = s.done.value;
    }
}

/// A suite's live count, as its sub-count: passed out of what is expected, with the
/// failed and skipped in the message. A count the suite itself reports is kept.
fn suite_counts(d: &Arc<Daemon>, run: StepRunId, name: &str, l: &LiveCount) {
    let c = l.counts();
    d.progress_sub(run, name, None, |s| {
        if s.done.source != Source::Reported {
            s.unit = "tests".into();
            s.done = Figure::counted(c.passed);
        }
        raise_total(s);
    });
    let note = format!("{name}: {} failed, {} skipped", c.failed, c.skipped);
    d.progress_report(run, |p, now| {
        if c.failed + c.skipped == 0 {
            return Change::None;
        }
        p.set_message(&note, now)
    });
}

/// A line of a suite's own progress file.
fn suite_report(d: &Arc<Daemon>, run: StepRunId, name: &str, r: &Report) {
    let msg = r.message.as_ref().map(|m| format!("{name}: {m}"));
    d.progress_sub(run, name, msg, |s| {
        if let Some(u) = &r.unit {
            s.unit = u.clone();
        } else if s.unit.is_empty() {
            s.unit = "tests".into();
        }
        if let Some(n) = r.done {
            s.done = Figure::reported(n);
        }
        if let Some(n) = r.total {
            s.total = Figure::reported(n);
        }
    });
}

/// The expected total of a suite: the last base-level run's count (never a task's own), else the
/// declared minimum, else none.
fn expected_total(d: &Arc<Daemon>, project: &str, suite: &Suite, base: &str) -> Figure {
    match d.store.suite_size(project, &suite.name, base) {
        Ok(Some(n)) if n > 0 => Figure::expected(n as u64),
        _ if suite.min_tests > 0 => Figure::minimum(suite.min_tests as u64),
        _ => Figure::default(),
    }
}

/// A narrowed (or not-run) suite does not run the whole suite, so the whole suite's expected
/// size is no denominator for it: the line reads "N tests" until a run reports its own total.
fn forget_whole_total(s: &mut SubProgress) {
    if s.total.source != Source::Reported {
        s.total = Figure::default();
    }
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Reads a suite's output with its parser plugin.
type PluginParse = dyn Fn(&str) -> Result<Results, String>;

/// What a finished attempt says, once parsed and judged.
struct Judged {
    results: Results,
    verdict: Verdict,
    output: String,
}

fn judge_ran(suite: &Suite, ran: &Ran, cwd: &Path) -> Judged {
    judge_ran_with(suite, ran, cwd, None)
}

/// The red note for a results file the command did not write: the old text, then what the
/// runner said about how the command ended, so a killed runner or a step timeout can be told
/// from a crash in the suite. The leading text stays what feedback matching looks for.
fn missing_results_why(file: &str, err: &str, ran: &Ran) -> String {
    let base = format!("the results file `{file}` was not written ({err})");
    let Some(st) = ran.step.as_ref() else {
        return base;
    };
    if st.cut {
        // The code and signal of a cut run are placeholders, not what the command did.
        return match st.timeout_min {
            Some(m) => format!(
                "{base}; no result.json: GitHub stopped the run step at its timeout-minutes ({m} min)"
            ),
            None => format!("{base}; no result.json: the run was cut off at its limit"),
        };
    }
    if !st.has_result {
        return base;
    }
    let mut facts = vec![
        format!("code {}", ran.code),
        format!("signal {}", ran.signal),
    ];
    if let Some(r) = st.run_s {
        facts.push(format!("run {r} s"));
    }
    if let Some(p) = &st.phase {
        facts.push(format!("phase {p}"));
    }
    if let (Some(t), Some(m)) = (st.total_s, st.timeout_min) {
        if t >= m * 60 {
            facts.push(format!("it used its whole timeout-minutes ({m} min)"));
        }
    }
    format!("{base}; the command ended with {}", facts.join(", "))
}

/// [`judge_ran`], reading the output with `plugin` when the suite names a parser plugin
/// (`Who::plugin_parser`). The verdict is judged from the cases exactly as for a built-in parser.
/// The "Compiler errors" block of a red that names no test: every distinct error line of the
/// whole output (up to 20, each with the line after it), so the agent sees what the tail hides.
/// `cut_log` is the full log's file when the output held here is only a tail (a GitHub run).
fn compiler_errors_block(output: &str, cut_log: Option<&Path>) -> String {
    let errors = basered::compiler_errors(output, 20);
    let mut b = String::new();
    if !errors.is_empty() {
        b.push_str(&format!("Compiler errors:\n{errors}\n"));
    }
    if let Some(p) = cut_log {
        b.push_str(&format!(
            "(This output is cut to its tail; the full log is `{}`: `Read` it for the errors above the tail.)\n",
            p.display()
        ));
    }
    if !b.is_empty() {
        b.push('\n');
    }
    b
}

fn judge_ran_with(suite: &Suite, ran: &Ran, cwd: &Path, plugin: Option<&PluginParse>) -> Judged {
    // A tree the stall watcher killed is red for that reason, whatever the partial
    // output parses to.
    if let Some(why) = &ran.stalled {
        return Judged {
            results: Results::default(),
            verdict: Verdict::Red {
                failures: vec![],
                why: why.clone(),
            },
            output: ran.output.clone(),
        };
    }
    let text = match &suite.results_file {
        Some(f) => match read_results(cwd, f) {
            Ok(t) => t,
            Err(e) => {
                return Judged {
                    results: Results::default(),
                    verdict: Verdict::Red {
                        failures: vec![],
                        why: missing_results_why(f, &e.to_string(), ran),
                    },
                    output: ran.output.clone(),
                }
            }
        },
        None => ran.output.clone(),
    };
    let parsed = match plugin {
        Some(f) => f(&text),
        None => parse(suite.parser, &text, suite),
    };
    match parsed {
        Ok(results) => {
            let exit = if ran.signal != 0 {
                Some(128 + ran.signal)
            } else {
                Some(ran.code)
            };
            let verdict = if ran.timed_out {
                Verdict::Red {
                    failures: results.failed_names(),
                    why: RAN_OUT_OF_TIME.into(),
                }
            } else {
                match judge(&results, suite.min_tests, exit) {
                    // Selected means executed: the smoke set always passes, so a pick whose own
                    // tests never ran proved nothing about the change (#2374).
                    Verdict::Green if !selected_executed(&results, &suite.selected_tests) => {
                        Verdict::Vacuous {
                            executed: 0,
                            needed: 1,
                        }
                    }
                    v => v,
                }
            };
            Judged {
                results,
                verdict,
                output: ran.output.clone(),
            }
        }
        Err(e) => Judged {
            results: Results::default(),
            verdict: Verdict::Red {
                failures: vec![],
                why: e,
            },
            output: ran.output.clone(),
        },
    }
}

// ---- one suite -------------------------------------------------------------

/// The project of a landing batch's own run (`task` is `None`), for the drain's door (#1601).
fn batch_project(who: &Who) -> Option<ProjectId> {
    who.task
        .is_none()
        .then(|| who.d.project_id_by_name(&who.project))
        .flatten()
}

/// Who is running, for skips and cancellation.
#[derive(Clone)]
struct Who {
    d: Arc<Daemon>,
    /// `None` for a deferred run, which belongs to no task.
    task: Option<(TaskId, StepRunId)>,
    step: String,
    project: String,
    log_dir: PathBuf,
    id_prefix: String,
    /// A step run that shows this run's progress though no task owns it (a landing batch's
    /// suites report into its first member's run).
    sink: Option<StepRunId>,
    /// The environment every command gets: for a task's step, its `MASON_*` facts with
    /// `MASON_HELD` naming what is leased for the command now running.
    env: Vec<(String, String)>,
    /// A red that also fails at `Tree::base` is excused. Off when `base` is the very tree
    /// under test (the post-land tier), where every red would "also fail at the base".
    trust_base: bool,
    fresh: bool,
    candidate: bool,
    /// For a landing batch's run (`task` is `None`): the tasks it verifies, whose skips and
    /// forces stop it.
    members: Members,
    /// The reuse plan of the suite now running (s707): what it ran is recorded as green or red
    /// against its input keys.
    reuse: Option<Arc<crate::reuse::Plan>>,
    /// This run is a suite's fail-first phase (s1462): it ran only some of each target's tests.
    fail_first: bool,
    /// Raised when this run is no longer wanted: its check then says `Gone`. Set for the
    /// exit-scripts run that goes beside the cargo suite, when cargo ends red (#1582).
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// What a landing batch's lease holds of this machine for the suite now running (s911,
    /// s943); nothing for a task's or a debt's run.
    cover: Cover,
    /// The files a task's change adds or edits (empty for a landing batch, a debt or a base
    /// run): a failing test that belongs to them is the change's own and must pass repeated
    /// reruns, not one, to count as flaky (#2390).
    own_files: Vec<String>,
}

/// What the caller holds of this machine for a run, so that `run_hosted_resuming` takes only
/// what is not held already (s911, decision 0904; s943, decision 0936).
#[derive(Clone, Default)]
pub struct Cover {
    /// The caller holds this machine's slots for this run (a landing batch's lease,
    /// `Runner::hold`): a run sent back here from GitHub runs under that hold and does not ask
    /// the broker for them again.
    covered: bool,
    /// A landing batch's own run that its lease does not hold: the batch, and what the suite
    /// needs here. Such a run takes its slots, as the batch, when it comes to run here.
    batch: Option<(Arc<crate::remote::BatchOwner>, Needs)>,
    /// The lease the suite's run holds its runner units in: a run on GitHub gives back the unit
    /// of each job as it finishes, and asks again for the shards it runs again (#820).
    giver: Option<crate::sched::Giver>,
    /// The runner units the run's own flexible lease was given: it splits into that many shards
    /// (see [`crate::remote::shards_granted`]). `None`: no flexible lease, all its shards.
    runners: Option<u32>,
    /// A landing batch's runner units, which it gives back between GitHub runs.
    pool: Option<Arc<BatchPool>>,
}

impl Cover {
    /// Does the lease still hold the runner units for this run? `false` for a landing batch that
    /// gave them back; every other caller holds them as it was granted.
    fn units_held(&self) -> bool {
        self.pool.as_ref().is_none_or(|p| p.out())
    }
    /// A run that is not on GitHub (a node, this machine) or has come back from it: a batch's
    /// runner units go back now, not when its last suite ends.
    fn release_units(&self) {
        if let Some(p) = &self.pool {
            p.release();
        }
    }
}

/// Is `suite` placed on GitHub now? A batch holds runner units only for such a suite.
fn bound_for_github(d: &Daemon, project: &str, suite: &Suite) -> bool {
    matches!(
        crate::remote::run_place(
            d,
            project,
            None,
            Some(suite),
            &suite.command,
            crate::remote::Kind::Suite
        ),
        crate::remote::RunPlace::GitHub { .. }
    )
}

/// The runner units of a landing batch's lease, which the batch holds only while it has runs on
/// GitHub: the lease also holds this machine's slots for the suites that run here, and those it
/// keeps for the whole batch. The units are given back when a suite is not going to GitHub and
/// after each suite that did, and a later suite on GitHub asks for its own again.
pub struct BatchPool {
    giver: crate::sched::Giver,
    /// What the lease was granted of the pool.
    units: std::collections::BTreeMap<String, u32>,
    out: std::sync::atomic::AtomicBool,
    /// The runner units a flexible lease was granted: the run splits into that many shards.
    /// `None`: not a flexible lease, so the run keeps all its shards.
    granted: Option<u32>,
}

impl BatchPool {
    pub fn new(lease: &crate::sched::Lease) -> Option<Arc<BatchPool>> {
        let units = lease.units();
        (!units.is_empty()).then(|| {
            Arc::new(BatchPool {
                giver: lease.giver(),
                units,
                out: std::sync::atomic::AtomicBool::new(true),
                granted: None,
            })
        })
    }
    /// The pool of the lease a landing batch took for one suite's runner units (see
    /// [`BatchCover::runner_lease`]). Unlike [`BatchPool::new`] there is one when the request was
    /// moved to a node's unit and holds no runner unit: it reads as given back, so a run that
    /// goes to GitHub after all asks for its units at the batch's place in line instead of
    /// claiming units the batch does not hold.
    fn of_runner_lease(lease: &crate::sched::Lease) -> Arc<BatchPool> {
        let units = lease.units();
        Arc::new(BatchPool {
            giver: lease.giver(),
            out: std::sync::atomic::AtomicBool::new(!units.is_empty()),
            units,
            granted: lease.granted_runners(),
        })
    }
    pub fn out(&self) -> bool {
        self.out.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Give back whatever of the units the lease still holds (a run on GitHub gave back the
    /// units of its jobs as they ended; the rest goes now). The next in line is granted at once.
    pub fn release(&self) {
        if self.out.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.giver.shrink(&self.units);
        }
    }
}

/// What a landing batch holds, for the suites it runs: the batch (to rank what its runs take
/// beside the lease) and the slots of the lease it took, if it took one (s943).
#[derive(Clone, Default)]
pub struct BatchCover {
    pub owner: Option<Arc<crate::remote::BatchOwner>>,
    /// What the batch's lease holds; `None` when it holds nothing.
    pub held: Option<Needs>,
    /// The lease's runner units, when it holds any.
    pub pool: Option<Arc<BatchPool>>,
}

impl BatchCover {
    /// Give back the batch's runner units, if it still holds any.
    pub fn release(&self) {
        if let Some(p) = &self.pool {
            p.release();
        }
    }

    /// `needs` is within what the lease holds, so a run of it needs nothing more of this
    /// machine. Never true without a lease.
    pub fn holds(&self, needs: &Needs) -> bool {
        self.held.as_ref().is_some_and(|h| {
            (!needs.exclusive || h.exclusive)
                && needs
                    .amounts
                    .iter()
                    .all(|(k, v)| h.amounts.get(k).is_some_and(|x| x >= v))
        })
    }

    /// The cover of a run of `suite` of this batch.
    fn of(&self, def: &Definition, suite: &str) -> Cover {
        let needs = crate::landing::suites_needs(def, &[suite.to_string()]);
        let covered = self.holds(&needs);
        Cover {
            covered,
            batch: self.owner.clone().map(|o| (o, needs)),
            giver: self.pool.as_ref().map(|p| p.giver.clone()),
            runners: None,
            pool: self.pool.clone(),
        }
    }

    /// The batch's own request for the runner units of one suite that is placed on GitHub, made
    /// when that suite is about to run and ended when it has (each suite takes its own, so each
    /// can move on its own: the batch's lease holds only this machine's slots). It is ranked as
    /// the batch's first task and queued as a hopping request, so the next node poll that finds
    /// room for the suite re-opens it for a node's unit ([`crate::gha_hop`]); the lease then
    /// holds that unit and no runner unit. `None`: the suite is not placed on GitHub or the batch
    /// has no owner, so there is nothing to hold. `Some(Err)`: the wait was ended (the batch's
    /// tasks left the landing step, or the suite was skipped meanwhile).
    pub fn runner_lease(
        &self,
        d: &Arc<Daemon>,
        project: &str,
        def: &Definition,
        suite: &Suite,
        members: &Members,
        label: &str,
    ) -> Option<Result<(crate::sched::Lease, Arc<BatchPool>), ()>> {
        let owner = self.owner.as_ref()?;
        let crate::remote::RunPlace::GitHub { mut units, runs_on } = crate::remote::run_place(
            d,
            project,
            None,
            Some(suite),
            &suite.command,
            crate::remote::Kind::Suite,
        ) else {
            return None;
        };
        if units.is_empty() {
            return None;
        }
        // A bounded split asks for the runners it can start now, not for all its shards at once
        // (decision 2423): the batch never waits for the whole set while task checks starve, and
        // the shards beyond the width start as these finish and give their units back.
        let sharded = crate::remote::shard_command(suite, &suite.command).is_some();
        if suite.narrowed && sharded {
            let w = crate::shard_width::width_now(d, &runs_on, suite.shards);
            units.values_mut().for_each(|u| *u = (*u).min(w));
        }
        for name in units.keys() {
            d.broker
                .declare(name, def.resources.get(name).copied().unwrap_or(1));
        }
        let needs = Needs {
            exclusive: false,
            amounts: units,
            flex: false,
        };
        // A whole sharded run asks for 1 to N runner units and splits into what it is granted,
        // as a task check does, so the batch (which ranks first) never waits for all N to be
        // free at once while smaller checks take the units as they free up. A bounded split
        // (`narrowed`) keeps its width cap and all its shards.
        let needs = if sharded && !suite.narrowed && suite.shards > 1 {
            needs.flexible()
        } else {
            needs
        };
        let alive = || owner.alive(d) && members.stop_running(d, &suite.name).is_none();
        let hop = crate::sched::HopTarget {
            project: project.to_string(),
            task: None,
            suite: Arc::new(suite.clone()),
        };
        Some(
            d.broker
                .acquire_hopping(
                    owner.task,
                    label,
                    owner.rank,
                    needs,
                    &alive,
                    &mut |_| {},
                    true,
                    None,
                    hop,
                )
                .map(|lease| {
                    let pool = BatchPool::of_runner_lease(&lease);
                    (lease, pool)
                })
                .map_err(|_| ()),
        )
    }
}

impl Cover {
    /// This run's runner units are the ones of `pool`, the lease its own request was granted.
    fn with_runner_pool(mut self, pool: Arc<BatchPool>) -> Cover {
        self.giver = Some(pool.giver.clone());
        self.runners = pool.granted;
        self.pool = Some(pool);
        self
    }
}

/// The tasks of a landing batch, and the name of the definition's Test step. A batch's
/// verification belongs to no task, so what the owner does to its members is read here: it
/// is stopped when every member has a skip debt for the suite (or the whole Test step), or
/// when any member is forced. A batch with some members skipped keeps running: the others
/// still need their tests.
#[derive(Clone, Default)]
pub struct Members {
    pub tasks: Vec<TaskId>,
    pub step: String,
    /// The project's name, to read its freeze.
    pub project: String,
    /// What Land now stopped in this batch (`suite:NAME`, `ci:NAME`), filled in as runs are
    /// stopped. The landing engine turns it into one deferred debt per member when it lands.
    pub stopped: Arc<Mutex<std::collections::BTreeSet<String>>>,
    /// For a batch stacked on another (task 1385): says why its result no longer counts, once
    /// it does not. Its runs are then stopped, and the batch throws them away.
    pub superseded: Option<crate::hostedcheck::StopFn>,
}

impl Members {
    pub fn new(tasks: &[TaskId], def: &Definition) -> Members {
        Members {
            tasks: tasks.to_vec(),
            step: test_step_name(def).unwrap_or_default(),
            project: String::new(),
            stopped: Default::default(),
            superseded: None,
        }
    }

    pub fn in_project(mut self, project: &str) -> Members {
        self.project = project.to_string();
        self
    }

    /// Why the batch is to stop waiting on its remaining verification because the owner
    /// pressed Land now on a member while it ran, if it is. Unlike force, it keeps the
    /// freeze: a frozen project's batch is stopped only when a member is the fix.
    pub fn land_now(&self, d: &Daemon) -> Option<String> {
        let t = self.tasks.iter().find(|t| {
            d.store.landing_flag(t.0).ok().flatten().as_deref() == Some(LAND_NOW_RUNNING)
        })?;
        let frozen = d
            .store
            .freezes()
            .ok()
            .and_then(|v| v.into_iter().find(|f| f.project == self.project));
        if let Some(f) = frozen {
            if !self.tasks.iter().any(|x| Some(x.0) == f.fix_task) {
                return None;
            }
        }
        Some(format!(
            "land now by the owner (task #{}): the remaining tests run after the merge",
            t.0
        ))
    }

    /// Remember that Land now stopped `scope`.
    pub fn note_stopped(&self, scope: &str) {
        self.stopped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(scope.to_string());
    }

    /// Stop verification when the assembly is superseded or a member must land separately.
    pub fn forced(&self, d: &Daemon) -> Option<String> {
        if let Some(why) = self.superseded.as_ref().and_then(|f| f()) {
            return Some(why);
        }
        self.tasks
            .iter()
            .find(|t| crate::landing::force_stop(d, **t))
            .map(|t| {
                format!(
                    "forced by the owner (task #{}): requeue to land separately",
                    t.0
                )
            })
    }

    /// Why the batch's run of `suite` (`""`: every suite, a build) is to stop, if it is.
    pub fn stop(&self, d: &Daemon, suite: &str) -> Option<String> {
        if self.tasks.is_empty() {
            return None;
        }
        if let Some(why) = self.forced(d) {
            return Some(why);
        }
        let debts: Option<Vec<u64>> = self
            .tasks
            .iter()
            .map(|t| skip_for(d, *t, suite, &self.step))
            .collect();
        debts
            .and_then(|v| v.first().copied())
            .map(|id| format!("skipped by the owner (debt #{id})"))
    }

    /// As [`Members::stop`], and Land now stops the run too. The builds of the batch's floor
    /// are not stopped by it (`stop` only): what lands must still build.
    pub fn stop_running(&self, d: &Daemon, suite: &str) -> Option<String> {
        self.stop(d, suite).or_else(|| self.land_now(d))
    }
}

/// The name of the definition's Test step.
pub(crate) fn test_step_name(def: &Definition) -> Option<String> {
    def.steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)
        .map(|s| s.name.clone())
}

impl Who {
    /// What the executor needs to decide where a run goes: a task's own suite names its task, a
    /// run no task owns (a landing tier, a bisect half) follows the global switch (#702).
    fn place<'a>(&self, suite: &'a Suite) -> Option<(Option<TaskId>, &'a Suite)> {
        Some((self.task.map(|(t, _)| t), suite))
    }

    /// The step run that shows this run's progress, if any.
    fn run(&self) -> Option<StepRunId> {
        self.task.map(|(_, r)| r).or(self.sink)
    }

    fn project_cfg(&self) -> Option<crate::config::ProjectCfg> {
        self.d
            .project_id_by_name(&self.project)
            .and_then(|i| self.d.project(i))
            .cloned()
    }

    /// The parser plugin for this suite, if it names one (`parser = "plugin:<name>"`). A
    /// plugin that is not approved gives a parser that fails, naming what to approve, so the
    /// suite is red for that reason and nothing runs.
    fn plugin_parser(&self, suite: &Suite) -> Option<Box<PluginParse>> {
        let name = suite.plugin_parser.clone()?;
        let p = self
            .d
            .project_id_by_name(&self.project)
            .and_then(|i| self.d.project(i))
            .cloned();
        Some(Box::new(move |text: &str| match &p {
            Some(p) => crate::plugins::parse_with_plugin(p, &name, text),
            None => Err(format!("no project to find the parser plugin `{name}` in")),
        }))
    }

    /// This project's stall thresholds (both off when the project sets none).
    fn thresholds(&self) -> Thresholds {
        self.d
            .project_id_by_name(&self.project)
            .and_then(|i| self.d.project(i))
            .map_or_else(Thresholds::default, |p| {
                Thresholds::new(p.cont_after, p.kill_after)
            })
    }

    fn check(&self, suite: &str) -> Check {
        let (d, task, step, suite, members) = (
            self.d.clone(),
            self.task,
            self.step.clone(),
            suite.to_string(),
            self.members.clone(),
        );
        let stop = self.stop.clone();
        Arc::new(move || {
            if stop
                .as_ref()
                .is_some_and(|s| s.load(std::sync::atomic::Ordering::SeqCst))
            {
                return Stop::Gone;
            }
            let Some((t, run)) = task else {
                // A batch's run: stopped by what the owner did to its members.
                return if members.stop_running(&d, &suite).is_some() {
                    Stop::Skipped
                } else {
                    Stop::No
                };
            };
            if d.world()
                .map(|w| w.open_run(t) != Some(run))
                .unwrap_or(false)
            {
                return Stop::Gone;
            }
            if skip_for(&d, t, &suite, &step).is_some() {
                Stop::Skipped
            } else {
                Stop::No
            }
        })
    }
}

/// The suite whose run covers the exit scripts' own cargo-test parts (#1291).
pub(crate) const CARGO_SUITE: &str = "cargo-workspace";

/// Read by the exit scripts: the cargo suite runs beside them, so they leave out their own
/// cargo-test parts, as GitHub CI's exit-script jobs do (#1291).
pub(crate) const TESTS_ALREADY_RAN_ENV: &str = "MASON_TESTS_ALREADY_RAN";

/// Set for an agent's check: scripts/run-changed-exit-scripts.sh reports a script killed at the
/// per-script limit as `NOT RUN` there, not as a failure (#1291). A test step never sets it.
pub(crate) const EXIT_IN_CHECK_ENV: &str = "MASON_EXIT_IN_CHECK";

/// Does `suite` run the change's exit scripts? The landing tier's suite runs the same command and
/// keeps its behaviour (#1291), so it is not one.
pub(crate) fn runs_changed_exit_scripts(suite: &Suite) -> bool {
    suite.level != "landing" && suite.command.contains("run-changed-exit-scripts")
}

/// Is `suite`'s command the exit-script runner, at any level? A rerun by script id works for it
/// at the landing level too (#2398).
pub(crate) fn is_exit_runner(suite: &Suite) -> bool {
    suite.command.contains("run-changed-exit-scripts")
}

/// Did the cargo suite run the whole workspace and prove it, among the suites of a test step that
/// came before this one? Only a `Proven` run that was not narrowed counts: a narrowed run, a reused
/// or flaky or excused one did not execute every test, so the exit scripts must run their own
/// cargo lines (#2374). `whole` says the cargo run was not narrowed.
fn cargo_suite_ran(outcomes: &[(String, SuiteOutcome)], whole: bool) -> bool {
    whole
        && outcomes
            .iter()
            .any(|(name, o)| name == CARGO_SUITE && matches!(o, SuiteOutcome::Proven))
}

/// A line for a check's answer naming the exit scripts its runner reported as too slow for a
/// check, from the whole log of the run of `suite`; `None` when there are none.
pub(crate) fn too_slow_note(suite: &str, output: &str) -> Option<String> {
    let slow: Vec<&str> = output
        .lines()
        .filter(|l| l.ends_with("too slow for a check)"))
        .filter_map(|l| l.strip_prefix("NOT RUN ")?.split_whitespace().next())
        .collect();
    (!slow.is_empty()).then(|| {
        format!(
            "{suite}: NOT RUN, too slow for a check: {}. Each needs a longer run than a check \
             gives one script. This is not a failure of your code, so do not chase it or run the \
             check again for it. The test step runs it and fails if it cannot finish there.",
            slow.join(", ")
        )
    })
}

/// Set on the cargo suite's run when an exit-scripts suite runs beside it (#1281): the run then
/// also runs the cargo-test lines of the selected `# mason: cargo-only` scripts
/// (scripts/cargo-only.sh) and prints `test cargo-only/sNNN ... ok` for each that passed.
pub(crate) const CARGO_ONLY_EXTRAS_ENV: &str = "MASON_CARGO_ONLY_EXTRAS";

/// Read by scripts/run-changed-exit-scripts.sh: the scripts (`s477 s12`) whose cargo-test lines
/// passed in the cargo suite's run. A marked script in the list reports PASS without running.
pub(crate) const CARGO_ONLY_PASSED_ENV: &str = "MASON_CARGO_ONLY_PASSED";

/// `cmd`, the cargo suite's run, followed by the cargo-only scripts' cargo tests (#1281). The status
/// is the first red of the two. Done to the final command, after any narrowing: a narrowed run's
/// filters go to the end of the template, so the addition cannot live in the template. The helper
/// is optional: a project without scripts/cargo-only.sh gets nothing added to its status.
///
/// For a run whose exit scripts are named (`only`, space-separated paths) the helper reads them as
/// the runner reads `MASON_EXIT_ONLY`, so the cargo tests it adds are those of the scripts that run
/// (a develop check's own, decision 1709, and a test step's, decision 1762). Set for the helper
/// alone, not for the cargo run, whose tests drive the runner themselves.
pub(crate) fn with_cargo_only_for(cmd: &str, only: Option<&str>) -> String {
    let only = only.map_or(String::new(), |o| {
        format!("MASON_EXIT_ONLY='{}' ", o.replace('\'', "'\\''"))
    });
    // The run's stdout is copied to a file for cargo-only.sh, which answers a line from the tests
    // that passed in this run (#1584); the status is kept through a file, as a pipe loses it. A
    // run that ends without writing it counts as red.
    let args = CARGO_ONLY_CARGO_ARGS.replace('"', "\\\"");
    format!(
        "mason_wrap_log=$(mktemp); mason_wrap_rc=$(mktemp); echo 1 > \"$mason_wrap_rc\"; \
         {{ {{ {cmd}\n}}; echo $? > \"$mason_wrap_rc\"; }} | tee \"$mason_wrap_log\"; \
         mason_wrap_co=$(cat \"$mason_wrap_rc\"); \
         if [ -f \"${{MASON_GATES:-.}}/scripts/cargo-only.sh\" ]; then \
         {only}MASON_CARGO_ONLY_RUN_LOG=\"$mason_wrap_log\" MASON_CARGO_ONLY_CARGO_ARGS=\"{args}\" \
         bash \"${{MASON_GATES:-.}}/scripts/cargo-only.sh\" run || mason_wrap_co=$?; fi; \
         rm -f \"$mason_wrap_log\" \"$mason_wrap_rc\"; exit $mason_wrap_co"
    )
}

/// The runner `--config` the cargo suite's command carries (.mason/mason.toml), given to the
/// cargo-only lines so their cargo calls share its build (#1584).
const CARGO_ONLY_CARGO_ARGS: &str =
    r#"--config 'target."cfg(unix)".runner=["env","RUSTC_BOOTSTRAP=1"]'"#;

/// The name a cargo-only script's result has in the cargo suite's output.
const CARGO_ONLY_PREFIX: &str = "cargo-only/";

/// What the exit runner adds to a script's PASS when the cargo run answered for it.
pub(crate) const FROM_CARGO_SUFFIX: &str = "(from cargo-workspace)";

/// The cargo-only scripts that passed, from the names of the cargo suite's passing tests.
pub(crate) fn cargo_only_passed<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut v: Vec<String> = names
        .filter_map(|n| n.strip_prefix(CARGO_ONLY_PREFIX))
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_string)
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Read by scripts/run-changed-exit-scripts.sh: the cargo suite runs at the same time (#1582), so
/// the passed list does not exist yet. Each marked script prints a deferred PASS and does not run;
/// [`settle_deferred`] rewrites that line when the cargo run ends.
pub(crate) const CARGO_ONLY_DEFER_ENV: &str = "MASON_CARGO_ONLY_DEFER";

/// What the exit runner prints after a deferred script's id.
pub(crate) const DEFERRED_SUFFIX: &str = "(deferred to cargo-workspace)";

/// Settle the deferred lines of an exit-scripts run that went beside the cargo suite (#1582): each
/// the cargo run passed becomes `PASS sNNN (from cargo-workspace)`. `passed` is
/// [`cargo_only_passed`] over the cargo run's results. Returns the scripts the cargo run did not
/// pass (its extras ran out of their budget, or the suite was not run there): nothing has run them.
pub(crate) fn settle_deferred(results: &mut Results, passed: &[String]) -> Vec<String> {
    let mut unpassed = vec![];
    for case in &mut results.cases {
        let Some(head) = case.name.strip_suffix(DEFERRED_SUFFIX) else {
            continue;
        };
        let head = head.trim_end();
        let id = head.strip_prefix("PASS ").unwrap_or(head).to_string();
        if passed.contains(&id) {
            case.name = format!("{head} {FROM_CARGO_SUFFIX}");
        } else {
            unpassed.push(id);
        }
    }
    unpassed
}

/// The deferred scripts in the text of an exit-scripts run that the cargo run's passes do not cover
/// (the rule of [`settle_deferred`], read from a log: `PASS sNNN (deferred to cargo-workspace)`).
/// `run_check` settles a run that went beside the cargo suite with it.
pub(crate) fn unanswered_in_log(log: &str, passed: &[String]) -> Vec<String> {
    let mut v: Vec<String> = log
        .lines()
        .filter_map(|l| {
            let head = l.trim_end().strip_suffix(DEFERRED_SUFFIX)?.trim_end();
            let id = head.rsplit(' ').next().filter(|id| !id.is_empty())?;
            Some(id.to_string())
        })
        .filter(|id| !passed.contains(id))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Did a test the pick named (not the smoke set) execute? `selected` are the libtest filters of
/// [`Suite::selected_tests`]; empty means the pick's names are not known, and the answer is yes.
/// A filter is a substring of the test's path, as libtest matches it.
fn selected_executed(results: &Results, selected: &[String]) -> bool {
    selected.is_empty()
        || results.cases.iter().any(|c| {
            c.status != mason_testing::Status::Skip
                && !c.credited
                && selected.iter().any(|f| c.name.contains(f.as_str()))
        })
}

/// The line the exit runner prints when no script ran: it does not match `pass_regex`.
const NONE_LINE: &str = "NONE";

/// A run that executed nothing, credited nothing and failed nothing, whose runner printed `NONE`:
/// it had nothing selected to run (#2374). Any other vacuous run stays vacuous.
fn ran_none(results: &Results, output: &str) -> bool {
    results.executed() == 0
        && results.credited() == 0
        && results.failures().is_empty()
        && output.lines().any(|l| l.trim_end() == NONE_LINE)
}

/// A run with no executed case whose passes were all credited (a cache, another suite's run).
fn only_credited(results: &Results) -> bool {
    results.executed() == 0 && results.credited() > 0 && results.failures().is_empty()
}

/// Where a run's credited passes came from, for a note.
fn credit_sources(results: &Results) -> String {
    let has = |m: &str| {
        results
            .cases
            .iter()
            .any(|c| c.credited && c.name.contains(m))
    };
    let mut v = vec![];
    if has("(cached)") {
        v.push("an earlier run (cache)");
    }
    if has(FROM_CARGO_SUFFIX) || has(DEFERRED_SUFFIX) {
        v.push("the cargo-workspace run");
    }
    if v.is_empty() {
        v.push("elsewhere");
    }
    v.join(" and ")
}

/// Is a script of this run still waiting for the cargo run's answer? Such a run proves nothing yet.
fn has_deferred(results: &Results) -> bool {
    results
        .cases
        .iter()
        .any(|c| c.name.ends_with(DEFERRED_SUFFIX))
}

/// An exit-scripts run that went beside the cargo suite, settled against the cargo run's passes.
/// `Err` names the deferred scripts the cargo run did not answer: the suite has to be run again,
/// after it, so that they run. A run that failed on its own stays as it was.
#[cfg(test)]
fn settle_beside(ran: SuiteRun, passed: &[String]) -> Result<SuiteRun, Vec<String>> {
    settle_beside_keep(ran, passed).map_err(|(_, unpassed)| unpassed)
}

/// [`settle_beside`] that hands the settled run back with the unanswered scripts, so the follow-up
/// run can keep what the first run passed (#1962).
fn settle_beside_keep(
    mut ran: SuiteRun,
    passed: &[String],
) -> Result<SuiteRun, (SuiteRun, Vec<String>)> {
    if let SuiteRun::Done {
        results: Some(r), ..
    } = &mut ran
    {
        let unpassed = settle_deferred(r, passed);
        if !unpassed.is_empty() {
            return Err((ran, unpassed));
        }
    }
    Ok(ran)
}

/// The script an exit-scripts result line is about: the first word of its name (`s12 (not run: ...)`).
pub(crate) fn exit_id(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or("")
}

/// Is this the id of a script under scripts/exit (`s123`)? Other lines (`select-exit-scripts`) are
/// not scripts that can be run alone.
pub(crate) fn is_script_id(id: &str) -> bool {
    id.strip_prefix('s')
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// `command` run on the named scripts alone: the runner reads `MASON_EXIT_ONLY` (#1962). A list
/// the command already carries (the test step's own, decision 1762) is replaced, not added to: with
/// two prefixes the later would win.
pub(crate) fn exit_only_command(command: &str, ids: &[String]) -> String {
    let paths: Vec<String> = ids.iter().map(|i| format!("scripts/exit/{i}.sh")).collect();
    exit_only_paths_command(command, &paths)
}

/// What the runner and `scripts/cargo-only.sh` are given when a run has no exit script to run: no
/// file has this name, so the list is not empty (which means "select by the coverage map") and
/// nothing is run, and the runner prints `NONE` (decision 1762, #2374).
pub(crate) const EXIT_NONE: &str = "scripts/exit/(none)";

/// [`exit_only_command`] for scripts given as paths. An empty list is [`EXIT_NONE`].
pub(crate) fn exit_only_paths_command(command: &str, paths: &[String]) -> String {
    let list = if paths.is_empty() {
        EXIT_NONE.to_string()
    } else {
        paths.join(" ")
    };
    let command = command
        .strip_prefix("MASON_EXIT_ONLY='")
        .and_then(|r| r.split_once("' "))
        .map_or(command, |(_, rest)| rest);
    format!(
        "MASON_EXIT_ONLY='{}' {command}",
        list.replace('\'', "'\\''")
    )
}

/// The exit scripts a landing batch runs (decision 2200): the union of what its members add or
/// edit (`own`, from the batch's diff) and what was red for a member in its last round (`red`),
/// as sorted paths, each once. The coverage map is not read: the nightly run has the whole set.
pub fn landing_exit_scripts(own: &[String], red: &[String]) -> Vec<String> {
    let mut v: Vec<String> = own.iter().chain(red.iter()).cloned().collect();
    v.sort();
    v.dedup();
    v
}

/// The note a landing batch records for an exit suite that has no script to run.
pub const LANDING_NO_EXIT: &str = "no exit scripts in the batch";

/// `suite` (an exit tier suite running the changed-exit-scripts runner) narrowed to `list`
/// (decision 2200): its command and shard command get `MASON_EXIT_ONLY`. An empty list is `Err`
/// with the note to record and runs nothing: an empty `MASON_EXIT_ONLY` must never mean "every
/// script". The copy is marked narrowed, so it records no evidence.
pub fn narrow_exit_for_landing(suite: &Suite, list: &[String]) -> Result<(Suite, String), String> {
    if list.is_empty() {
        return Err(format!("{}: {BATCH_NOT_RUN}{LANDING_NO_EXIT}", suite.name));
    }
    let mut s = suite.clone();
    s.command = exit_only_paths_command(&suite.command, list);
    s.shard_command = suite
        .shard_command
        .as_deref()
        .map(|sc| exit_only_paths_command(sc, list));
    s.min_tests = 1;
    s.narrowed = true;
    let note = format!(
        "{}: narrowed to the batch's own {} script(s); the nightly full run has the rest",
        suite.name,
        list.len()
    );
    Ok((s, note))
}

/// The exit scripts a task's test step runs (decision 1762), as paths: the ones its change adds or
/// edits relative to its merge base, those that failed in an earlier test step of the task (`reds`,
/// the names the step kept) and those red in its checks. Not the coverage selection: the landing
/// batch runs that. `None` when the branch's files cannot be read; the suite then keeps its own
/// selection.
fn test_step_exit_scripts(c: &Ctx, reds: Option<&Vec<String>>) -> Option<Vec<String>> {
    let paths = worktree_paths(&c.wt, &c.project.base_ref())?;
    let mut v = crate::greenreuse::own_exit_scripts(&c.wt, &paths);
    v.extend(crate::greenreuse::exit_paths_of(
        &c.wt,
        reds.map_or(&[][..], |r| r.as_slice()),
    ));
    v.extend(crate::greenreuse::exit_paths_of(
        &c.wt,
        &crate::greenreuse::check_exit_red(&c.task_dir()),
    ));
    v.sort();
    v.dedup();
    Some(v)
}

/// The test step's exit-scripts suite narrowed to [`test_step_exit_scripts`] (decision 1762): its
/// command and shard command are given the list as `MASON_EXIT_ONLY`, as a develop check's are, so
/// GitHub, a node and this Mac run the same scripts. Marked narrowed, so the run records no green
/// of the suite at its base or for the tree and pays no debt. `None` for a suite that is not the
/// changed-exit-scripts runner, one that already names its scripts, or an unreadable branch.
fn exit_own_step(c: &Ctx, suite: &Suite, reds: Option<&Vec<String>>) -> Option<StepNarrow> {
    if !runs_changed_exit_scripts(suite) || suite.command.starts_with("MASON_EXIT_ONLY=") {
        return None;
    }
    let list = test_step_exit_scripts(c, reds)?;
    if list.is_empty() {
        // Nothing to run is "not selected", not a pass of a script named `none`: no evidence,
        // no task green (#2374). The landing batch runs the scripts the change may affect.
        return Some(StepNarrow::NotRun(format!(
            "{}: not run, your change adds or edits no exit script; the landing batch runs the ones it may affect",
            suite.name
        )));
    }
    let mut s = suite.clone();
    s.command = exit_only_paths_command(&suite.command, &list);
    s.shard_command = suite
        .shard_command
        .as_deref()
        .map(|sc| exit_only_paths_command(sc, &list));
    s.min_tests = 1;
    s.narrowed = true;
    let ids: Vec<&str> = list
        .iter()
        .map(|p| p.rsplit('/').next().unwrap_or(p).trim_end_matches(".sh"))
        .collect();
    let note = format!(
        "{}: narrowed to {} script(s) of your own and those red for you ({}); the landing batch runs the ones your change may affect",
        suite.name,
        list.len(),
        ids.join(", ")
    );
    Some(StepNarrow::Run(Box::new(s), note, None))
}

/// The command that reruns the exit scripts named by `tests` (result names) and nothing else, or
/// `None` when one of them is not a script id.
fn exit_rerun_command(suite: &Suite, tests: &[String]) -> Option<String> {
    let mut ids: Vec<String> = tests.iter().map(|t| exit_id(t).to_string()).collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() || !ids.iter().all(|i| is_script_id(i)) {
        return None;
    }
    Some(exit_only_command(&suite.command, &ids))
}

/// What a follow-up run of an exit-scripts suite has left to answer after its first run (#1962).
#[derive(Debug, Default, PartialEq)]
struct ExitLeft {
    /// Every script to run, sorted: the three groups below, once each.
    ids: Vec<String>,
    /// Deferred to the cargo suite, which did not answer them.
    unanswered: Vec<String>,
    /// Never started (`not run: out of time`).
    not_run: Vec<String>,
    /// Failed.
    red: Vec<String>,
}

fn exit_left(first: &Results, unpassed: &[String]) -> ExitLeft {
    let mut left = ExitLeft {
        unanswered: unpassed.to_vec(),
        ..Default::default()
    };
    for c in &first.cases {
        if c.status == mason_testing::Status::Pass || c.name.contains(DEFERRED_SUFFIX) {
            continue;
        }
        let id = exit_id(&c.name).to_string();
        if !is_script_id(&id) {
            continue;
        }
        if c.name.contains("(not run:") {
            left.not_run.push(id);
        } else {
            left.red.push(id);
        }
    }
    for v in [&mut left.unanswered, &mut left.not_run, &mut left.red] {
        v.sort();
        v.dedup();
    }
    left.ids = [&left.unanswered, &left.not_run, &left.red]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    left.ids.sort();
    left.ids.dedup();
    left
}

/// The first run's results with the follow-up's in place of its lines for `ids`: every pass of the
/// first run is kept, and each script has one line.
fn merge_follow_up(first: &Results, second: &Results, ids: &[String]) -> Results {
    let mut cases: Vec<mason_testing::Case> = first
        .cases
        .iter()
        .filter(|c| !ids.iter().any(|i| i == exit_id(&c.name)))
        .cloned()
        .collect();
    cases.extend(second.cases.iter().cloned());
    Results::new(cases)
}

/// The scripts that failed in the first run and passed in the follow-up: flaky, not red. A script
/// that never started is not one of them.
fn flaky_after_follow_up(first: &Results, second: &Results) -> Vec<String> {
    let mut v: Vec<String> = first
        .cases
        .iter()
        .filter(|c| c.status != mason_testing::Status::Pass && !c.name.contains("(not run:"))
        .map(|c| exit_id(&c.name).to_string())
        .filter(|id| {
            second
                .cases
                .iter()
                .any(|c| c.status == mason_testing::Status::Pass && exit_id(&c.name) == id)
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// What the first run of an exit-scripts suite left for the run after the cargo suite.
struct FollowUp {
    first: Results,
    left: ExitLeft,
}

fn follow_up_note(name: &str, left: &ExitLeft) -> String {
    format!(
        "{name}: ran {} left after the first run: {} unanswered by {CARGO_SUITE}, {} not run, {} red",
        left.ids.len(),
        left.unanswered.len(),
        left.not_run.len(),
        left.red.len()
    )
}

/// Run `main` on this thread and `other` on a second one, both started before either is waited
/// for (#1582). When `main`'s result ends the round (`ends`), `stop` is raised so that `other`
/// stops waiting or running. Both results are returned.
fn run_beside<A, B: Send>(
    stop: &std::sync::atomic::AtomicBool,
    main: impl FnOnce() -> A,
    ends: impl Fn(&A) -> bool,
    other: impl FnOnce() -> B + Send,
) -> (A, B) {
    std::thread::scope(|sc| {
        let h = sc.spawn(other);
        let a = main();
        if ends(&a) {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let b = h.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
        (a, b)
    })
}

/// The same, read from a whole log of the cargo suite's run (`test cargo-only/sNNN ... ok`).
pub(crate) fn cargo_only_passed_in(log: &str) -> Vec<String> {
    cargo_only_passed(log.lines().filter_map(|l| {
        let rest = l.strip_prefix("test ")?;
        rest.split(" ... ")
            .next()
            .filter(|_| rest.contains(" ... ok"))
    }))
}

/// How many scripts the exit runner answered from the cargo run, from its output's `PASS` lines
/// (or the names of its cases).
pub(crate) fn from_cargo_count<'a>(names: impl Iterator<Item = &'a str>) -> usize {
    names
        .map(|n| n.strip_prefix("PASS ").unwrap_or(n))
        .filter(|n| n.ends_with(FROM_CARGO_SUFFIX))
        .count()
}

/// The line a check's answer or a test step's note carries for those scripts.
pub(crate) fn from_cargo_note(suite: &str, n: usize) -> Option<String> {
    (n > 0).then(|| {
        format!(
            "{suite}: {n} script(s) answered from the {CARGO_SUITE} run: their cargo tests ran \
             once, there, and each PASS is marked `{FROM_CARGO_SUFFIX}`"
        )
    })
}

/// The debt scope of a task made immune to testing: every suite and every step that tests
/// is skipped for it, from develop's checks to landing, and the full run is owed.
pub const ALL_TESTS: &str = "tests:all";

/// The landing flag Land now sets on a task that is already in a running batch.
pub const LAND_NOW_RUNNING: &str = "now_running";

/// Whether `suite` of the task's definition is kept on a skip (`keep_on_skip`): only a debt that
/// names the suite itself skips it, not a step or all-tests scope.
pub fn kept_on_skip(d: &Daemon, task: TaskId, suite: &str) -> bool {
    if suite.is_empty() {
        return false;
    }
    let Ok(w) = d.world() else { return false };
    let Some(t) = w.tasks.get(&task) else {
        return false;
    };
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    def.testing.suite(suite).is_some_and(|s| s.keep_on_skip)
}

/// An open debt that skips this suite or its whole step (or all of the task's testing). A
/// suite with `keep_on_skip` is skipped only by a debt that names it.
pub fn skip_for(d: &Daemon, task: TaskId, suite: &str, step: &str) -> Option<u64> {
    // The open debts are one shared copy that is read again only when a debt changes: every
    // waiting check asks this each tick, and most tasks have no open debt at all.
    let all = d.store.open_debt_snapshot().ok()?;
    let mut mine = all.scopes.iter().filter(|x| x.1 == task.0).peekable();
    mine.peek()?;
    let kept = kept_on_skip(d, task, suite);
    // A testing pause of scope `landing` skips the task's tests only while it is in landing;
    // its own test step still runs (#2811).
    let in_landing = || {
        d.world().is_ok_and(|w| {
            w.tasks
                .get(&task)
                .is_some_and(|t| t.state == State::Landing)
        })
    };
    mine.find(|x| {
        x.2 == format!("suite:{suite}")
            || (!kept
                && ((x.2 == ALL_TESTS
                    && (!all
                        .reasons
                        .get(&x.0)
                        .is_some_and(|reason| crate::testing_pause::landing_only_reason(reason))
                        || in_landing()))
                    || x.2 == format!("step:{step}")))
    })
    .map(|x| x.0)
}

/// The open debt that makes the task immune to testing, if it has one.
pub(crate) fn immune(d: &Daemon, task: TaskId) -> Option<u64> {
    d.store
        .open_debt_scopes()
        .ok()?
        .iter()
        .find(|x| x.1 == task.0 && x.2 == ALL_TESTS)
        .map(|x| x.0)
}

enum SuiteRun {
    Done {
        outcome: SuiteOutcome,
        results: Option<Results>,
        notes: Vec<String>,
    },
    /// Red, and the task's. `failing`: the tests that failed and are the task's (empty when
    /// the suite did not run, or no names were read). `red` is set for the reds that name no
    /// failing test (a vacuous run, a red run with no names): what the base is compared with (s246).
    Product {
        feedback: String,
        failing: Vec<String>,
        red: Option<(RedKind, String)>,
    },
    /// Red only for want of the network, after its reruns: nothing was proven about the
    /// change, and nothing is held against it (#1185). `line`: what the log said.
    Network { line: String, feedback: String },
    /// The task went away while this ran.
    Gone,
}

struct Tree {
    /// The tree hash of the change, for evidence.
    tree: String,
    /// The merge base, where baselines are taken.
    base: String,
}

/// A device leased for one attempt at a suite. Dropping it frees the device.
struct Dev {
    id: String,
    _lease: mason_devices::lease::DeviceLease,
}

/// A device for a gate that runs a suite outside its own attempt loop.
/// `Err` when the suite needs a device and none is free: the gate is skipped,
/// not failed.
fn lease_dev(who: &Who, def: &Definition, suite: &Suite) -> Result<Option<Dev>, ()> {
    let Some((kind, filter)) = def.testing.environment(&suite.env).and_then(|e| {
        crate::targets::kind_of_env(e).map(|k| (k, crate::targets::filter_of_env(e)))
    }) else {
        return Ok(None);
    };
    let label = format!("#{} {}", who.task.map_or(0, |t| t.0 .0), suite.name);
    match who.d.targets.lease(kind, &filter, &label) {
        Some(l) => Ok(Some(Dev {
            id: l.id.clone(),
            _lease: l,
        })),
        None => Err(()),
    }
}

fn dev_id(dev: Option<&Dev>) -> Option<&str> {
    dev.map(|x| x.id.as_str())
}

fn env_down(who: &Who, def: &Definition, suite: &Suite, cwd: &Path, dev: Option<&Dev>) {
    if let Some(e) = def.testing.environment(&suite.env) {
        if let Some(name) = &e.plugin {
            if let Some(p) = who.project_cfg() {
                let _ = crate::plugins::environment_call(&p, name, "teardown", &env_config(e, cwd));
            }
        }
        for p in lifecycle::down(e) {
            let _ = run_shell(
                &lifecycle::with_device(&p.command, dev_id(dev)),
                cwd,
                Duration::from_secs(300),
            );
        }
        // The provider lets the device go last, and only what it started.
        if let Some(dev) = dev {
            let _ = who.d.targets.provider().teardown(&dev.id);
        }
    }
}

/// What an environment plugin is told about the environment.
fn env_config(e: &mason_testing::Environment, cwd: &Path) -> serde_json::Value {
    serde_json::json!({
        "name": e.name,
        "cwd": cwd.to_string_lossy(),
        "setup": e.setup,
        "health": e.health,
        "teardown": e.teardown,
        "uses": e.uses,
    })
}

/// `environment:<name>` plugin: setup, then health until it says ok or `health_timeout` is spent.
fn env_up_plugin(
    who: &Who,
    e: &mason_testing::Environment,
    name: &str,
    cwd: &Path,
) -> Result<(), String> {
    let p = who
        .project_cfg()
        .ok_or_else(|| format!("environment `{}`: no project to find `{name}` in", e.name))?;
    let cfg = env_config(e, cwd);
    crate::plugins::environment_call(&p, name, "setup", &cfg)
        .map_err(|x| format!("environment `{}` failed at setup: {x}", e.name))?;
    let end = Instant::now() + e.health_timeout;
    loop {
        match crate::plugins::environment_call(&p, name, "health", &cfg) {
            Ok(()) => return Ok(()),
            Err(x) if Instant::now() >= end => {
                return Err(format!(
                    "environment `{}` was not healthy after {}s: {x}",
                    e.name,
                    e.health_timeout.as_secs()
                ))
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// Bring the environment up and wait for it to be healthy. `Err` names what
/// failed: the environment's fault.
fn env_up(
    who: &Who,
    def: &Definition,
    suite: &Suite,
    cwd: &Path,
    dev: Option<&Dev>,
) -> Result<(), String> {
    let Some(e) = def.testing.environment(&suite.env) else {
        return Ok(());
    };
    let provider = who.d.targets.provider();
    if let Some(name) = &e.plugin {
        return env_up_plugin(who, e, name, cwd);
    }
    if let Some(dev) = dev {
        provider.prepare(&dev.id).map_err(|x| {
            format!(
                "environment `{}`: device {} could not be readied: {x}",
                e.name, dev.id
            )
        })?;
    }
    for p in lifecycle::up(e) {
        let (ok, out) = run_shell(
            &lifecycle::with_device(&p.command, dev_id(dev)),
            cwd,
            Duration::from_secs(600),
        );
        if !ok {
            return Err(format!(
                "environment `{}` failed at {}: {}",
                e.name,
                p.name,
                tail(&out, 6).trim()
            ));
        }
    }
    let end = Instant::now() + e.health_timeout;
    if let Some(dev) = dev {
        loop {
            match provider.health(&dev.id) {
                Ok(()) => break,
                Err(x) if Instant::now() >= end => {
                    return Err(format!(
                        "environment `{}`: device {} was not healthy after {}s: {x}",
                        e.name,
                        dev.id,
                        e.health_timeout.as_secs()
                    ))
                }
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    }
    if let Some(h) = lifecycle::health(e) {
        loop {
            let (ok, out) = run_shell(
                &lifecycle::with_device(&h.command, dev_id(dev)),
                cwd,
                Duration::from_secs(30),
            );
            if ok {
                break;
            }
            if Instant::now() >= end {
                return Err(format!(
                    "environment `{}` was not healthy after {}s: {}",
                    e.name,
                    e.health_timeout.as_secs(),
                    tail(&out, 4).trim()
                ));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    Ok(())
}

/// What fails at the merge base, and every test name there: worked out once
/// per base commit and suite, in a throwaway worktree.
fn baseline(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
) -> Option<(Vec<String>, Vec<String>)> {
    baseline_noted(who, c_repo, def, suite, base, lock, dev, &mut None)
}

/// A stable hash of everything that defines how a suite runs, so a stored baseline is
/// never carried across a change to its command or settings (s478).
fn suite_def_hash(def: &Definition, suite: &Suite) -> String {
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
fn untouched_by(def: &Definition, suite: &Suite, paths: &[String]) -> bool {
    impact_leaves_alone(def, suite, &Impact::paths(Some(paths.to_vec())))
}

fn impact_leaves_alone(def: &Definition, suite: &Suite, impact: &Impact) -> bool {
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
fn since_keeps_green(
    def: &Definition,
    suite: &Suite,
    since_paths: &[String],
    red_since: bool,
) -> bool {
    !red_since && (since_paths.is_empty() || untouched_by(def, suite, since_paths))
}

/// The last green test step of this task and the diff since it, or `None` for a task with no
/// green test step yet (the first test step runs everything selected, as before).
fn since_last_green(c: &Ctx, tree: &str) -> Option<Since> {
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
fn red_in_unit(failed: &str, unit: &str) -> bool {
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
fn tree_diff(c_repo: &Path, from: &str, to: &str) -> Option<Vec<String>> {
    definition_selection::paths_between(c_repo, from, to)
}

/// An earlier round's green of `suite` that still stands for `tree`: same task, same
/// definition hash, and a non-empty diff that the impact map sends nowhere near the suite.
/// Returns `(executed, passed, step_run, from_tree)` (#677). Only whole-suite greens are ever
/// stored (a narrowed run proves only the tests it ran), so a narrowed pick is never reused.
fn reusable_task_green(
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

/// Record evidence for `tree` from an earlier round's green, when one stands. Never for a
/// landing batch or a debt run, which belong to no task. Returns the note to report.
fn adopt_earlier_green(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    tree: &Tree,
) -> Option<String> {
    let (task, run) = who.task?;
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
fn reusable_baseline(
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
fn baseline_noted(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
    note: &mut Option<String>,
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
    let (failing, names, executed, _) = run_on_base(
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
    // A whole-suite baseline is kept by name only: it matches by name.
    let failing: Vec<String> = failing.into_iter().map(|(t, _)| t).collect();
    if !suite.narrowed {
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

/// What a run at the base found: each failure with its error, every name seen, tests run.
/// The last is whether the run ended by itself with exit code 0 (not cut off, not signalled).
type BaseRun = (Vec<(String, String)>, Vec<String>, usize, bool);

/// Run `cmd` in a checkout of `base`: what failed, every name seen, and how many tests ran.
/// `None` if the checkout, the run or its time limit did not give a result (a signal, a
/// timeout). `tag` names the run's job id: `b` for the whole suite, `t` for a targeted one.
#[allow(clippy::too_many_arguments)]
fn run_on_base(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
    cmd: &str,
    tag: &str,
) -> Option<BaseRun> {
    let wt = who.log_dir.join(format!(
        "base-{}{}",
        suite.name,
        if tag == "b" { "" } else { "-t" }
    ));
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(c_repo, &wt);
        git::run(
            c_repo,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), base],
        )
        .ok()?;
    }
    if let Err(e) = crate::jobs::setup_checkout(def, &wt) {
        tracing::warn!("baseline of {} at {base}: {e}", suite.name);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(c_repo, &wt);
        return None;
    }
    let outcome = (|| {
        env_up(who, def, suite, &wt, dev).ok()?;
        if let Some(f) = &suite.results_file {
            remove_results(&wt, f);
        }
        let id = format!("{}-{tag}-{}", who.id_prefix, suite.name);
        // The develop comparison's directory (`base-<suite>`) is never a task's: prepare it (#556).
        if let Some(p) = who.project_cfg() {
            crate::taskcache::prepare_for_build(&who.d, &p, &wt, now_ms());
        }
        let ran = run_hosted(
            &who.d,
            &who.project,
            &id,
            &crate::jobs::pty_wrap(suite.pty, &lifecycle::with_device(cmd, dev_id(dev))),
            &wt,
            suite.timeout.unwrap_or(Duration::from_secs(1800)),
            &who.log_dir,
            who.check(&suite.name),
            who.run(),
            None,
            who.thresholds(),
            who.env.clone(),
            base_run_place(who, suite),
            &who.cover,
        )
        .ok()?;
        if ran.stop != Stop::No {
            return None;
        }
        let j = judge_ran_with(suite, &ran, &wt, who.plugin_parser(suite).as_deref());
        // A base run that could not reach the network says nothing about the base.
        if network_failed_run(&ran, &j.output).is_some() {
            who.d.net.note(now_ms(), who.task.map_or(0, |t| t.0 .0));
            return None;
        }
        let failed = j.results.failed_names();
        Some((
            failure_errors(&j.results, &j.output, &failed),
            j.results.names(),
            j.results.executed(),
            ran_clean(&ran),
        ))
    })();
    env_down(who, def, suite, &wt, dev);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(c_repo, &wt);
    }
    outcome
}

/// Where a run of `suite` on the base goes: where the suite's own run goes (its `runs_on`, its
/// `remote = false`, its device rules), never the project's default runner. With no place a
/// base run of a Windows suite (`windows-check`) went to an Ubuntu runner, passed there, and
/// the batch it was compared with was blamed for develop's own Windows break (batch #1619).
fn base_run_place<'a>(who: &Who, suite: &'a Suite) -> Option<(Option<TaskId>, &'a Suite)> {
    place_of_run(who.task.map(|(t, _)| t), suite)
}

/// The place of a run of `suite` owned by `task` (none for a landing batch or a debt): always
/// the suite's own, never "no place", which sends the run to the project's default runner.
fn place_of_run(task: Option<TaskId>, suite: &Suite) -> Option<(Option<TaskId>, &Suite)> {
    Some((task, suite))
}

/// Is there no `scripts/exit/<id>.sh` at `base`? A git error that is not "no such path" is no
/// answer, so the script counts as present and keeps today's reading.
pub fn script_absent_at(c_repo: &Path, base: &str, id: &str) -> bool {
    match git::run(
        c_repo,
        &["cat-file", "-e", &format!("{base}:scripts/exit/{id}.sh")],
    ) {
        Ok(_) => false,
        Err(e) => e.code == Some(128) && !e.timed_out,
    }
}

/// The tests red at the base that the ledger and the quarantine hold, for every suite of the
/// definition, and the tests this batch's own readings found red at the base.
fn known_red_names(
    d: &Daemon,
    def: &Definition,
    report: Option<&crate::batch_red_tests::Report>,
) -> Vec<String> {
    let mut names: Vec<String> = vec![];
    for s in &def.testing.suites {
        names.extend(
            crate::knownred::known_for(&d.store, &s.name)
                .into_iter()
                .map(|k| k.test),
        );
        names.extend(
            d.store
                .ledger_base_reds(&s.name, now_ms())
                .unwrap_or_default()
                .into_iter()
                .map(|(t, _)| t),
        );
    }
    if let Some(r) = report {
        names.extend(
            r.reds
                .iter()
                .filter(|t| t.base == "red" && t.outcome == "excused")
                .map(|t| t.name.clone()),
        );
    }
    names
}

/// What [`judge_absent_scripts`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AbsentJudgement {
    /// The failing scripts that are not at the base.
    pub absent: Vec<String>,
    /// Those of them whose only failures are red at the base.
    pub excused: Vec<String>,
    /// The excused ones as base readings `(script, its error here)`, to add to the base's.
    pub base_add: Vec<(String, String)>,
    /// What to tell the reader, or empty.
    pub note: String,
}

/// The failing exit scripts of `persistent` that `is_absent` says the base does not have, and
/// which of those fail only on tests that `known` holds red at the base. `base_failing` is what
/// the base run read as failing: a script it read is not judged again here.
pub fn judge_absent_scripts(
    persistent: &[String],
    quarantined: &[String],
    base_failing: &[(String, String)],
    errors: &[(String, String)],
    output: &str,
    is_absent: &dyn Fn(&str) -> bool,
    known: &dyn Fn(&str) -> bool,
) -> AbsentJudgement {
    let mut out = AbsentJudgement::default();
    for t in persistent {
        let id = exit_id(t);
        if !is_script_id(id)
            || quarantined.contains(t)
            || base_failing.iter().any(|(n, _)| n == t)
            || !is_absent(id)
        {
            continue;
        }
        out.absent.push(t.clone());
        let Some(named) = new_script_known_red(output, t, known) else {
            continue;
        };
        out.note.push_str(&format!(
            " {id} is new in this change; its only failure is {}, red at the base.",
            named.join(", ")
        ));
        let e = errors
            .iter()
            .find(|(n, _)| n == t)
            .map_or(String::new(), |(_, e)| e.clone());
        out.base_add.push((t.clone(), e));
        out.excused.push(t.clone());
    }
    out
}

/// A new exit script's judgement by its own output: the cargo tests its block names as failing,
/// when it names some and `known` holds every one of them (they fail at the base too, so the
/// script's red is the base's). `None` when it names none, or one is not known red.
pub fn new_script_known_red(
    output: &str,
    script: &str,
    known: &dyn Fn(&str) -> bool,
) -> Option<Vec<String>> {
    let block = crate::net::script_block(output, script).join("\n");
    let named = crate::rerun::failing_names(&block);
    (!named.is_empty() && named.iter().all(|n| known(n))).then_some(named)
}

/// What develop says of the tests that stayed red on the task's tree.
enum AtBase {
    /// The tests that failed there, each with its first error (empty: they all passed).
    Failing(Vec<(String, String)>),
    /// No run finished with the tests' names read.
    Unknown,
    /// A run finished (exit code 0, not cut off) and its filter selected no test: develop has no
    /// test of that name, so it says nothing of them. Not [`AtBase::Unknown`] (that is the
    /// machine's fault and is run again): nothing a rerun could change.
    NoneSelected,
}

/// Run only `tests` at `base`, with the suite's `rerun` command (`{tests}` filled in). A run
/// that did not finish (a signal, a timeout) or read no names is tried once more; if that
/// one fails the same way the answer is [`AtBase::Unknown`], not "green" (#494).
#[allow(clippy::too_many_arguments)]
fn failing_at_base(
    who: &Who,
    c_repo: &Path,
    def: &Definition,
    suite: &Suite,
    base: &str,
    lock: &crate::daemon::RepoLock,
    dev: Option<&Dev>,
    template: &str,
    tests: &[String],
) -> AtBase {
    let cmd = template.replace(
        "{tests}",
        &tests.iter().map(|x| quote(x)).collect::<Vec<_>>().join(" "),
    );
    for _ in 0..2 {
        let tag = format!("t{}", now_ms());
        if let Some((failing, _, executed, clean)) =
            run_on_base(who, c_repo, def, suite, base, lock, dev, &cmd, &tag)
        {
            if executed > 0 {
                return AtBase::Failing(failing);
            }
            if clean {
                return AtBase::NoneSelected;
            }
        }
    }
    AtBase::Unknown
}

/// The record of a green run of `suite` on `tree`. A narrowed run proves only the tests it ran: no
/// evidence for the tree, and no record that the suite is green at its base (s386).
fn record_proof(who: &Who, def_hash: &str, suite: &Suite, tree: &Tree, results: &Results) {
    // A suite whose command selects by change proves only what a task's run executed (#1720):
    // no suite green at the base, so no debt is paid by it.
    if who.candidate || suite.narrowed || (suite.selects_by_change && who.task.is_some()) {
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
fn record_settled(who: &Who, def: &Definition, suite: &Suite, tree: &Tree, ran: &SuiteRun) {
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

#[allow(clippy::too_many_arguments)]
fn run_suite(
    who: &Who,
    c_repo: &Path,
    repo_lock: &crate::daemon::RepoLock,
    def: &Definition,
    suite: &Suite,
    cwd: &Path,
    tree: &Tree,
    on_wait: &mut dyn FnMut(Option<String>),
) -> SuiteRun {
    run_suite_observed(who, c_repo, repo_lock, def, suite, cwd, tree, on_wait, None)
}

#[allow(clippy::too_many_arguments)]
fn run_suite_observed(
    who: &Who,
    c_repo: &Path,
    repo_lock: &crate::daemon::RepoLock,
    def: &Definition,
    suite: &Suite,
    cwd: &Path,
    tree: &Tree,
    on_wait: &mut dyn FnMut(Option<String>),
    mut report: Option<&mut crate::batch_red_tests::Report>,
) -> SuiteRun {
    let d = &who.d;
    // The test step writes the project's `test` command into its suites before it calls here;
    // a debt run, a ledger rerun and a landing batch did not, and ran `{project_test}` as a
    // command (s271). Writing it in again changes nothing for a suite that has it already.
    let orig_suite = suite;
    let filled;
    let suite = if uses_project_test(suite) {
        let test = d
            .project_id_by_name(&who.project)
            .and_then(|pid| crate::jobs::test_commands(d, def, pid, who.task.map(|(t, _)| t)))
            .map(|t| t.test);
        filled = match with_project_test(suite, test.as_deref()) {
            Ok(s) => s,
            Err(why) => {
                return SuiteRun::Done {
                    outcome: SuiteOutcome::Failed,
                    results: None,
                    notes: vec![format!("{}: {why}", suite.name)],
                }
            }
        };
        &filled
    } else {
        suite
    };
    // A narrowed suite whose `--workspace` would override its `-p` groups is refused, not run
    // once per group over the whole workspace (decision 2062).
    if let Some(why) = workspace_widens_groups(suite) {
        tracing::warn!(suite = %suite.name, "{why}");
        return SuiteRun::Done {
            outcome: SuiteOutcome::Failed,
            results: None,
            notes: vec![why],
        };
    }
    // What an earlier round of this task proved, when nothing since touches the suite (#677).
    let def_hash = suite_def_hash(def, orig_suite);
    let adopted = (!who.fresh)
        .then(|| adopt_earlier_green(who, c_repo, def, orig_suite, tree))
        .flatten();
    // Identical code never tests twice.
    if let Some((executed, _, task)) = (!who.fresh)
        .then(|| d.store.evidence(&tree.tree, &suite.name).ok().flatten())
        .flatten()
    {
        if let Some(run) = who.run() {
            d.progress_sub(run, &suite.name, None, |s| {
                s.unit = "tests".into();
                s.done = Figure::counted(executed as u64);
                s.total = Figure::expected(executed as u64);
            });
        }
        return SuiteRun::Done {
            outcome: SuiteOutcome::Reused,
            results: None,
            notes: vec![adopted.unwrap_or_else(|| {
                format!(
                    "{}: green for this exact tree already ({executed} tests, from task #{task})",
                    suite.name
                )
            })],
        };
    }
    let signatures: &[Signature] = &def.testing.signatures;
    let known = crate::knownred::known_for(&d.store, &suite.name);
    let quarantined: Vec<String> = known
        .iter()
        .filter(|_| !who.candidate)
        .map(|k| k.test.clone())
        .collect();
    // With a `skip` template the known-red tests are not run at all.
    let skipped_cmd: Option<String> = suite.skip.as_deref().and_then(|t| {
        (!who.candidate)
            .then(|| crate::knownred::skip_command(t, &quarantined))
            .flatten()
    });
    let limit = suite.timeout.unwrap_or(Duration::from_secs(1800));
    let mut attempt = 0u32;
    let mut recovered: Option<Recovered> = None;
    let mut remote_env_fails = 0u32;
    let mut network_reds = 0usize;
    let mut base_unknown_reds = 0usize;
    // Runs repeated because tests starved for a test world; once.
    let mut starved_reruns = 0usize;
    let mut waiting = false;
    let mut wait_since: Option<u64> = None;
    // The lease whose runner units a run gives back when GitHub fails it, and asks for again at
    // its place in line (#822). It holds what was asked again until this function returns.
    let mut own = who.clone();
    let parked = crate::remote::Grant::borrowed(
        who.cover.giver.clone(),
        who.cover
            .giver
            .as_ref()
            .map(|g| g.held())
            .unwrap_or_default(),
    );
    loop {
        let who = &own;
        // A skip may arrive at any time, even before the suite starts.
        let check = who.check(&suite.name);
        match check() {
            Stop::Skipped => {
                if waiting {
                    on_wait(None);
                }
                return SuiteRun::Done {
                    outcome: SuiteOutcome::Skipped,
                    results: None,
                    notes: vec![format!("{}: skipped by force", suite.name)],
                };
            }
            Stop::Gone => return SuiteRun::Gone,
            Stop::No => {}
        }
        // A bounded wait: the environment did not come back in `env_wait`.
        if waiting {
            let since = *wait_since.get_or_insert_with(now_ms);
            if env_wait_over(Some(since), now_ms(), d.cfg.env_wait) {
                on_wait(None);
                let why = format!(
                    "the environment did not come back in {} s",
                    d.cfg.env_wait.as_secs()
                );
                tracing::warn!(suite = %suite.name, %why, "environmental wait over: no result");
                return infra_run(&why, why.clone());
            }
        }
        let environmental = |why: String,
                             advice: String,
                             on_wait: &mut dyn FnMut(Option<String>)| {
            tracing::warn!(suite = %suite.name, %why, "environmental failure: waiting, charged to no task");
            on_wait(Some(format!(
                "environment problem, not the task's fault: {why}{}; retrying",
                if advice.is_empty() {
                    String::new()
                } else {
                    format!(" ({advice})")
                }
            )));
        };
        // A device environment leases one particular device for this attempt.
        let dev: Option<Dev> = match def.testing.environment(&suite.env).and_then(|e| {
            crate::targets::kind_of_env(e).map(|k| (k, crate::targets::filter_of_env(e)))
        }) {
            Some((kind, filter)) => {
                let label = format!("#{} {}", who.task.map_or(0, |t| t.0 .0), suite.name);
                match d.targets.lease(kind, &filter, &label) {
                    Some(l) => Some(Dev {
                        id: l.id.clone(),
                        _lease: l,
                    }),
                    None => {
                        environmental(
                            format!(
                                "no free {} ({}) is available right now",
                                kind.noun(),
                                kind.capability()
                            ),
                            String::new(),
                            on_wait,
                        );
                        waiting = true;
                        attempt += 1;
                        std::thread::sleep(d.cfg.env_retry);
                        continue;
                    }
                }
            }
            None => None,
        };
        if let Err(why) = env_up(who, def, suite, cwd, dev.as_ref()) {
            env_down(who, def, suite, cwd, dev.as_ref());
            environmental(why, String::new(), on_wait);
            waiting = true;
            attempt += 1;
            std::thread::sleep(d.cfg.env_retry);
            continue;
        }
        let run_cmd = crate::jobs::pty_wrap(
            suite.pty,
            &lifecycle::with_device(
                skipped_cmd.as_deref().unwrap_or(&suite.command),
                dev_id(dev.as_ref()),
            ),
        );
        let key = run_key_for(cwd, &run_cmd);
        // The first time round after a restart: find what the earlier job started (#1074).
        let recovered =
            recovered.get_or_insert_with(|| recover_attempts(who, "u", &suite.name, &key));
        let reattaching = recovered.attach.is_some();
        let id = match recovered.attach.take() {
            Some(id) => id,
            None if attempt == 0 && !recovered.had_any => {
                format!("{}-u-{}", who.id_prefix, suite.name)
            }
            None => format!("{}-u{}-{}", who.id_prefix, now_ms(), suite.name),
        };
        // A host that finished while the daemon was down keeps its results file (#2927).
        if !reattaching {
            if let Some(f) = &suite.results_file {
                remove_results(cwd, f);
            }
        }
        note_attempt(who, "u", &suite.name, &id, &key);
        // A whole-suite run with no skips can go on after a lost host from what finished (#621).
        let resume = if skipped_cmd.is_none() && suite.results_file.is_none() && !suite.pty {
            crate::resume::template(suite)
        } else {
            None
        };
        let hosted_from = now_ms();
        let ran = match run_hosted_resuming(
            d,
            &who.project,
            &id,
            &run_cmd,
            cwd,
            limit,
            &who.log_dir,
            check,
            who.run(),
            Some(suite),
            who.thresholds(),
            who.env.clone(),
            resume.as_deref(),
            who.place(suite),
            &who.cover,
            who.task.is_none().then_some(&who.id_prefix),
        ) {
            Ok(r) => r,
            Err(e) if host_error(d.is_shutting_down(), &e) == HostErr::Gone => {
                env_down(who, def, suite, cwd, dev.as_ref());
                return SuiteRun::Gone;
            }
            Err(e) if crate::remote::environmental(&e).is_some() => {
                note_phase(who, &suite.name, "wait", hosted_from, now_ms(), None);
                // No runner, or GitHub is down: a wait charged to no task, as a missing device is.
                env_down(who, def, suite, cwd, dev.as_ref());
                environmental(
                    crate::remote::environmental(&e)
                        .unwrap_or_default()
                        .to_string(),
                    String::new(),
                    on_wait,
                );
                waiting = true;
                attempt += 1;
                // The run keeps its place in line and holds nothing while it waits. A runner
                // that fails the same way again and again is not helped by trying at once:
                // from the second failure in a row, wait twice as long each time (#822).
                remote_env_fails += 1;
                let units = requeue_units(d, who, suite, &run_cmd);
                let check = who.check(&suite.name);
                let stop = || match check() {
                    Stop::No => None,
                    Stop::Skipped => Some(crate::remote::StopWhy::Skipped),
                    Stop::Gone => Some(crate::remote::StopWhy::Gone),
                };
                if crate::remote::wait_again(
                    &crate::remote::SystemClock,
                    d.cfg.env_retry,
                    &parked,
                    units,
                    remote_env_fails,
                    &stop,
                ) {
                    own.cover.giver = parked.giver();
                }
                // Told to stop while it waited: the top of the loop says which.
                continue;
            }
            Err(e) => {
                // The host lost twice, no host to spawn, a lease error, an unreadable log:
                // nothing was proven about the change, so no red round (#2927).
                env_down(who, def, suite, cwd, dev.as_ref());
                if waiting {
                    on_wait(None);
                }
                return infra_run(&e, format!("`{}` could not run: {e}", suite.name));
            }
        };
        remote_env_fails = 0;
        if waiting {
            on_wait(None);
            waiting = false;
            wait_since = None;
        }
        {
            // The time before the command ran is waiting (for a runner, a pickup); the rest is
            // the run. The first phase of a fail-first round has its own name (#1587).
            let end = now_ms();
            let began = end
                .saturating_sub(ran.ran_ms.unwrap_or(end.saturating_sub(hosted_from)))
                .max(hosted_from);
            note_phase(who, &suite.name, "wait", hosted_from, began, None);
            if who.task.is_none() {
                crate::batch_suite::segment(
                    &d.store,
                    &who.id_prefix,
                    &suite.name,
                    "run",
                    end.saturating_sub(began),
                    Some(ran.ran_on.as_deref().unwrap_or("ran on this Mac")),
                );
            }
            let phase = if who.fail_first { "fail-first" } else { "run" };
            note_phase(
                who,
                &suite.name,
                phase,
                began,
                end,
                runner_counts(who, suite),
            );
        }
        let ran = Ran {
            narrowed: suite.narrowed || ran.resumed.is_some(),
            ..ran
        };
        record_time(who, &suite.name, "run", &ran);
        match ran.stop {
            Stop::Skipped => {
                env_down(who, def, suite, cwd, dev.as_ref());
                if waiting {
                    on_wait(None);
                }
                return SuiteRun::Done {
                    outcome: SuiteOutcome::Skipped,
                    results: None,
                    notes: vec![format!("{}: skipped by force while it ran", suite.name)],
                };
            }
            Stop::Gone => {
                env_down(who, def, suite, cwd, dev.as_ref());
                return SuiteRun::Gone;
            }
            Stop::No => {}
        }
        let j = judge_ran_with(suite, &ran, cwd, who.plugin_parser(suite).as_deref());
        if who.task.is_none() && suite.narrowed && run_finished(&ran) {
            crate::batch_suite::counted(
                &d.store,
                &who.id_prefix,
                &suite.name,
                j.results.executed(),
            );
        }
        if let Some(report) = report.as_deref_mut() {
            report_passes(report, suite, &j.results);
        }
        record_test_times(who, &suite.name, &j.results);
        // A first phase's filtered executables say nothing of a target's time (s1462).
        if !who.fail_first {
            record_target_times(who, &suite.name, &j.output);
        }
        record_target_counts(who, &suite.name, &j.output);
        let out = |extra: &str| {
            format!(
                "{extra}Last output of `{}`:\n{}",
                suite.name,
                tail(&j.output, 40)
            )
        };
        let result = match &j.verdict {
            Verdict::Green if skipped_cmd.is_some() => {
                // Not the whole suite's green: no proof is recorded for the tree, and no
                // `suite_green` for the base. A whole, unnarrowed run at a base is recorded
                // apart, with the tests it skipped (s476).
                if !who.candidate && !suite.narrowed {
                    let _ = d.store.put_suite_skip_green(
                        &who.project,
                        &suite.name,
                        &tree.base,
                        j.results.executed(),
                        &quarantined,
                        now_ms(),
                    );
                }
                SuiteRun::Done {
                    outcome: SuiteOutcome::Proven,
                    results: Some(j.results.clone()),
                    notes: vec![format!(
                        "{}: green, {} tests ran; skipped, known red: {}",
                        suite.name,
                        j.results.executed(),
                        quarantined.join(", ")
                    )],
                }
            }
            Verdict::Green => {
                // What a green run ran passed: the proof that these names are tests (s253).
                if !who.candidate {
                    let _ = d
                        .store
                        .note_passing(&suite.name, &j.results.names(), now_ms());
                    crate::autoquarantine::count_passes(
                        d,
                        &suite.name,
                        &j.results.names(),
                        now_ms(),
                    );
                }
                // Each target this run built and ran is green on its input key (s707).
                if let Some(plan) = who.reuse.as_ref().filter(|_| !who.fail_first) {
                    plan.record_green(
                        &d.store,
                        &j.output,
                        &tree.tree,
                        who.task.map_or(0, |t| t.0 .0),
                        now_ms(),
                    );
                }
                // A run with deferred scripts is recorded only once they are settled (#1582).
                if !has_deferred(&j.results) {
                    record_proof(who, def_hash.as_str(), suite, tree, &j.results);
                }
                SuiteRun::Done {
                    outcome: SuiteOutcome::Proven,
                    results: Some(j.results.clone()),
                    notes: vec![format!(
                        "{}: green, {} tests ran",
                        suite.name,
                        j.results.executed()
                    )],
                }
            }
            Verdict::Vacuous { .. } | Verdict::Red { .. } if ran_none(&j.results, &j.output) => {
                // The runner had no script to run and said so (`NONE`): nothing was selected, so
                // nothing is proven and nothing recorded (#2374).
                SuiteRun::Done {
                    outcome: SuiteOutcome::NotSelected,
                    results: None,
                    notes: vec![format!(
                        "{}: not run, the runner had nothing to run for this change",
                        suite.name
                    )],
                }
            }
            Verdict::Vacuous { .. } if only_credited(&j.results) => {
                // Every pass was answered from elsewhere: listed, not counted, and no new proof.
                SuiteRun::Done {
                    outcome: SuiteOutcome::Reused,
                    results: Some(j.results.clone()),
                    notes: vec![format!(
                        "{}: no test ran here; {} pass(es) credited from {}",
                        suite.name,
                        j.results.credited(),
                        credit_sources(&j.results)
                    )],
                }
            }
            Verdict::Vacuous { .. } if starved_reruns == 0 && !j.results.starved.is_empty() => {
                // Tests that only waited out their patience for a test world did not run: not a
                // red. Run the suite once more; the test that hung holding a world is a failed
                // case of its own, so it is not here.
                starved_reruns += 1;
                let note = j.results.starved_note().unwrap_or_default();
                tracing::warn!(suite = %suite.name, %note, "tests starved for a world: running it again");
                if let Some(run) = who.run() {
                    d.progress_report(run, |p, now| {
                        p.set_message(&format!("{}: {note}", suite.name), now)
                    });
                }
                attempt += 1;
                continue;
            }
            Verdict::Vacuous { executed, needed } => {
                // The machine's fault takes precedence even here.
                if let RedClass::Environmental { signature, advice } = classify(&Inputs {
                    failing: &[],
                    output: &j.output,
                    signatures,
                    rerun_failing: None,
                    baseline_failing: None,
                    failing_errors: &[],
                    quarantined: &[],
                    own_selected: &[],
                    finished: run_finished(&ran),
                }) {
                    env_down(who, def, suite, cwd, dev.as_ref());
                    environmental(format!("matches `{signature}`"), advice, on_wait);
                    waiting = true;
                    attempt += 1;
                    std::thread::sleep(d.cfg.env_retry);
                    continue;
                }
                SuiteRun::Product {
                    feedback: out(&match j.results.starved_note() {
                        Some(note) => format!(
                            "`{}` proved nothing: {note}, and a second run starved again. The test holding the world is the failure to fix, not the starved tests.\n",
                            suite.name
                        ),
                        None => format!(
                            "`{}` proved nothing: {executed} test(s) ran and at least {needed} must. A run that executes no tests is not a pass; make the suite run the tests (or fix what stopped it).\n",
                            suite.name
                        ),
                    }),
                    red: Some((RedKind::Vacuous, String::new())),
                    failing: vec![],
                }
            }
            Verdict::Red { failures, why } => {
                // The network was not there: whatever "failed" says nothing about the change or
                // the base, so nothing is rerun, excused, recorded as known red or filed. This
                // holds when scripts are named failing (an exit-scripts run that could not
                // start them) and for results handed in after the outage (decision 2461).
                if let Some(line) = network_failed_run(&ran, &j.output) {
                    env_down(who, def, suite, cwd, dev.as_ref());
                    if network_again(who, &suite.name, &mut network_reds, &line) {
                        attempt += 1;
                        continue;
                    }
                    if waiting {
                        on_wait(None);
                    }
                    return SuiteRun::Network {
                        line,
                        feedback: out(""),
                    };
                }
                // A red target is never reused on these inputs, even if a rerun is green (s707).
                if let Some(plan) = &who.reuse {
                    plan.record_red(
                        &d.store,
                        &j.output,
                        &tree.tree,
                        who.task.map_or(0, |t| t.0 .0),
                        now_ms(),
                    );
                }
                // A landing batch's run stops at the boundary for a waiting update (s705, s739):
                // the immediate rerun is one more run, so it is left to the next batch.
                let yielding = who.task.is_none()
                    && d.project_id_by_name(&who.project)
                        .map_or_else(|| d.landing.draining(), |p| d.landing.holds_batch_work(p));
                // Cases the parser adds itself are no tests: they are judged from this run, never
                // sent to the rerun or the base.
                let selectable: Vec<String> = failures
                    .iter()
                    .filter(|f| !is_synthetic_case(f))
                    .cloned()
                    .collect();
                let mut none_selected = false;
                let rerun = if failures.is_empty() || yielding || selectable.is_empty() {
                    None
                } else {
                    let from = now_ms();
                    let r = rerun_failing(who, suite, cwd, &selectable, attempt, dev.as_ref());
                    note_phase(who, &suite.name, "rerun", from, now_ms(), None);
                    match r {
                        Rerun::Ran(mut v) => {
                            v.extend(failures.iter().filter(|f| is_synthetic_case(f)).cloned());
                            Some(v)
                        }
                        Rerun::Unclear => None,
                        Rerun::NoneSelected => {
                            none_selected = true;
                            None
                        }
                        Rerun::Gone => {
                            env_down(who, def, suite, cwd, dev.as_ref());
                            return SuiteRun::Gone;
                        }
                        // The rerun did not run: the failures are not persistent for it, and
                        // the round is no result, not a red charged to the change (#2927).
                        Rerun::Infra(why) => {
                            env_down(who, def, suite, cwd, dev.as_ref());
                            return infra_run(
                                &why,
                                format!("the rerun of `{}` could not run: {why}", suite.name),
                            );
                        }
                    }
                };
                // A failing test of the change's own that passed the one rerun is run again
                // `OWN_RERUNS` times: it is flaky only if it passed them all, else it is the
                // change's (#2390). A landing batch, a debt and a base run have no own files.
                let own_failing: Vec<String> = if who.own_files.is_empty() || rerun.is_none() {
                    vec![]
                } else {
                    let base_names = d
                        .store
                        .baseline(&tree.base, &suite.name)
                        .ok()
                        .flatten()
                        .map(|b| b.1);
                    gates::own_failing(failures, &who.own_files, base_names.as_deref())
                };
                let mut own_selected: Vec<String> = vec![];
                let mut own_note = String::new();
                {
                    let own_passed: Vec<String> = rerun.as_ref().map_or(vec![], |again| {
                        own_failing
                            .iter()
                            .filter(|t| !again.contains(t))
                            .cloned()
                            .collect()
                    });
                    if !own_passed.is_empty() {
                        let mut failed = vec![0usize; own_passed.len()];
                        let mut done = 0usize;
                        for k in 0..gates::OWN_RERUNS {
                            let from = now_ms();
                            let r = rerun_failing(
                                who,
                                suite,
                                cwd,
                                &own_passed,
                                attempt + 1 + k as u32,
                                dev.as_ref(),
                            );
                            note_phase(who, &suite.name, "rerun", from, now_ms(), None);
                            let still = match r {
                                Rerun::Ran(v) => v,
                                Rerun::Unclear | Rerun::NoneSelected => break,
                                Rerun::Gone => {
                                    env_down(who, def, suite, cwd, dev.as_ref());
                                    return SuiteRun::Gone;
                                }
                                Rerun::Infra(why) => {
                                    env_down(who, def, suite, cwd, dev.as_ref());
                                    return infra_run(
                                        &why,
                                        format!("a rerun of `{}` could not run: {why}", suite.name),
                                    );
                                }
                            };
                            done += 1;
                            for (i, t) in own_passed.iter().enumerate() {
                                if still.contains(t) {
                                    failed[i] += 1;
                                }
                            }
                            if failed.iter().all(|f| *f > 0) {
                                break;
                            }
                        }
                        for (i, t) in own_passed.iter().enumerate() {
                            if failed[i] > 0 || done < gates::OWN_RERUNS {
                                own_selected.push(t.clone());
                                own_note.push_str(&format!(
                                    " `{t}` is this change's own test: it failed, passed one rerun, then failed {} of {done} further reruns (it counts as flaky only if it passes {} in a row).",
                                    failed[i],
                                    gates::OWN_RERUNS
                                ));
                            }
                        }
                    }
                }
                // Every failing name is one no runner can select: running the suite again would
                // end the same way. End it red with a note (not a base red, not flaky, not the
                // machine's), after asking develop once for a name the rerun found nothing for.
                if !failures.is_empty() && !yielding && (selectable.is_empty() || none_selected) {
                    let at_base = match (suite.rerun.as_deref(), who.trust_base, none_selected) {
                        (Some(tpl), true, true) => failing_at_base(
                            who,
                            c_repo,
                            def,
                            suite,
                            &tree.base,
                            repo_lock,
                            dev.as_ref(),
                            tpl,
                            &selectable,
                        ),
                        _ => AtBase::NoneSelected,
                    };
                    if matches!(at_base, AtBase::NoneSelected) {
                        env_down(who, def, suite, cwd, dev.as_ref());
                        if waiting {
                            on_wait(None);
                        }
                        let note = not_selectable_note(&suite.name, failures, &j.output);
                        return SuiteRun::Product {
                            feedback: out(&note),
                            red: None,
                            failing: failures.to_vec(),
                        };
                    }
                }
                // Baseline only when something still fails after a rerun.
                let persistent: Vec<String> = match &rerun {
                    Some(again) => failures
                        .iter()
                        .filter(|f| again.contains(f))
                        .cloned()
                        .collect(),
                    None => failures.clone(),
                };
                // What the known-red ledger holds for this suite, unexpired and failing the way
                // it did at the base: red on develop already, so a landing batch is not blamed for it and need not prove it
                // again (a batch red only on these used to be split anyway).
                let errors = failure_errors(&j.results, &j.output, failures);
                let ledger_red: Vec<String> = if who.task.is_none() && who.trust_base {
                    ledger_red_tests(d, &suite.name, &persistent, &errors, &quarantined, now_ms())
                } else {
                    vec![]
                };
                // A known-red failure needs no base run: the ledger already excuses it.
                let unexcused = persistent
                    .iter()
                    .any(|t| !quarantined.contains(t) && !ledger_red.contains(t));
                let mut reuse_note: Option<String> = None;
                let mut unknown_at_base: Vec<String> = vec![];
                // A whole-suite baseline already known for this base is used as is.
                let cached = !suite.narrowed
                    && d.store
                        .baseline(&tree.base, &suite.name)
                        .ok()
                        .flatten()
                        .is_some_and(|(failing, _)| {
                            // A whole-suite baseline may come from another host than the one
                            // this red ran on (a test red only on Apple silicon is green on
                            // a runner). A landing batch whose rerun can name tests checks the
                            // ones the baseline does not show red, by name, instead.
                            !(who.task.is_none()
                                && suite.rerun.is_some()
                                && persistent.iter().any(|t| {
                                    !quarantined.contains(t)
                                        && !ledger_red.contains(t)
                                        && !failing.contains(t)
                                }))
                        });
                let base = if persistent.is_empty() || !unexcused || !who.trust_base {
                    None
                } else if let (Some(tpl), false) = (suite.rerun.as_deref(), cached) {
                    // Only the tests that failed, not the suite (#494).
                    let ask: Vec<String> = persistent
                        .iter()
                        .filter(|t| {
                            !quarantined.contains(t)
                                && !ledger_red.contains(t)
                                && !is_synthetic_case(t)
                        })
                        .cloned()
                        .collect();
                    if ask.is_empty() {
                        None
                    } else {
                    match failing_at_base(
                        who,
                        c_repo,
                        def,
                        suite,
                        &tree.base,
                        repo_lock,
                        dev.as_ref(),
                        tpl,
                        &ask,
                    ) {
                        AtBase::Failing(f) => {
                            let own = who.task.map_or(vec![], |(t, _)| {
                                crate::basecheck::own_tests(&d.store, &suite.name, t.0)
                            });
                            Some(
                                f.into_iter()
                                    .filter(|(t, _)| !own.contains(t))
                                    .collect::<Vec<_>>(),
                            )
                        }
                        AtBase::Unknown => {
                            unknown_at_base = ask;
                            None
                        }
                        // develop has no test of that name: nothing to excuse them by.
                        AtBase::NoneSelected => None,
                    }
                    }
                } else {
                    baseline_noted(
                        who,
                        c_repo,
                        def,
                        suite,
                        &tree.base,
                        repo_lock,
                        dev.as_ref(),
                        &mut reuse_note,
                    )
                    .map(|b| {
                        // The fix task's own step is not excused for its tests.
                        let own = who.task.map_or(vec![], |(t, _)| {
                            crate::basecheck::own_tests(&d.store, &suite.name, t.0)
                        });
                        b.0.into_iter()
                            .filter(|t| !own.contains(t))
                            .map(|t| (t, String::new()))
                            .collect::<Vec<(String, String)>>()
                    })
                };
                let checked_base = base.is_some();
                let base = merge_ledger_red(base, &ledger_red, &errors);
                // A script the member adds does not exist at the base, so the base run cannot
                // have run it: that is "absent", not green. What it fails on that is red at the
                // base is not the member's.
                let mut absent: Vec<String> = vec![];
                let mut absent_excused: Vec<String> = vec![];
                let mut absent_note = String::new();
                let base = if who.trust_base && is_exit_runner(suite) {
                    let known = known_red_names(d, def, report.as_deref());
                    let judged = judge_absent_scripts(
                        &persistent,
                        &quarantined,
                        base.as_deref().unwrap_or(&[]),
                        &errors,
                        &j.output,
                        &|id| script_absent_at(c_repo, &tree.base, id),
                        &|n| known.iter().any(|k| k == n),
                    );
                    absent = judged.absent;
                    absent_excused = judged.excused;
                    absent_note = judged.note;
                    if judged.base_add.is_empty() {
                        base
                    } else {
                        let mut b = base.unwrap_or_default();
                        b.extend(judged.base_add);
                        Some(b)
                    }
                } else {
                    base
                };
                let class = classify(&Inputs {
                    failing: failures,
                    output: &j.output,
                    signatures,
                    rerun_failing: rerun.as_deref(),
                    baseline_failing: base.as_deref(),
                    failing_errors: &errors,
                    quarantined: &quarantined,
                    own_selected: &own_selected,
                    // A run cut off never reached most of its tests: what it named as red being
                    // base-red, quarantined or flaky does not make it pass (decision 2437).
                    finished: run_finished(&ran),
                });
                // What failed at the base goes into the ledger, with one fix task each.
                let known_red: Vec<String> = match &class {
                    RedClass::Baseline { tests } => tests.clone(),
                    RedClass::Product { excused, .. } => excused
                        .iter()
                        .filter(|t| {
                            base.as_ref()
                                .is_some_and(|b| b.iter().any(|(n, _)| n == *t))
                        })
                        .cloned()
                        .collect(),
                    _ => vec![],
                };
                // A script that is not at the base is no base red of its own: it is not ledgered,
                // and no fix task is filed for it.
                let known_red: Vec<String> = known_red
                    .into_iter()
                    .filter(|t| !absent_excused.contains(t))
                    .collect();
                if let Some(report) = report.as_deref_mut() {
                    for (name, error) in &errors {
                        if !crate::exhausted::ran(name) {
                            continue;
                        }
                        let mut test = reported_red(suite, name, &id, &ran, &j.output, error);
                        if let Some(again) = &rerun {
                            test.rerun = if again.contains(name) {
                                "reproduced"
                            } else {
                                "passed"
                            }
                            .into();
                        }
                        let flaky = match &class {
                            RedClass::Flaky { tests } | RedClass::Product { flaky: tests, .. } => {
                                tests.contains(name)
                            }
                            _ => false,
                        };
                        if flaky {
                            test.outcome = "flaky".into();
                        } else if known_red.contains(name) {
                            test.base = "red".into();
                            test.outcome = "excused".into();
                        } else if absent.contains(name) {
                            test.base = "absent".into();
                            if absent_excused.contains(name) {
                                test.outcome = "excused".into();
                            }
                        } else if checked_base
                            && persistent.contains(name)
                            && !quarantined.contains(name)
                        {
                            test.base = if base
                                .as_ref()
                                .is_some_and(|b| b.iter().any(|(t, _)| t == name))
                            {
                                "red_different"
                            } else {
                                "green"
                            }
                            .into();
                        }
                        report.reds.push(test);
                    }
                }
                let fixes = record_known_red(
                    who,
                    suite,
                    &tree.base,
                    &known_red,
                    &j.output,
                    ran.ran_on.as_deref(),
                    &errors,
                );
                let fixes = format!("{fixes}{absent_note}");
                match class {
                    RedClass::Environmental { signature, advice } => {
                        env_down(who, def, suite, cwd, dev.as_ref());
                        environmental(format!("matches `{signature}`"), advice, on_wait);
                        waiting = true;
                        attempt += 1;
                        std::thread::sleep(d.cfg.env_retry);
                        continue;
                    }
                    RedClass::Flaky { tests } => {
                        // A script that never started (`not run: out of time`) is not a flake:
                        // it ran once, in the rerun. Keep it out of the flake log and the
                        // auto-quarantine inputs (#1499).
                        let (not_run, tests) = split_not_run(tests);
                        for t in &tests {
                            let _ = d.store.record_flaky_in(
                                &suite.name,
                                t,
                                who.task.map_or(0, |t| t.0 .0),
                                Some(&who.project),
                                now_ms(),
                                own_failing.contains(t),
                            );
                        }
                        // Three tasks in a week make it a quarantine and a task (s253).
                        if let Some(pid) = d.project_id_by_name(&who.project) {
                            crate::autoquarantine::consider(d, pid, &suite.name, &tests);
                        }
                        let mut notes = vec![];
                        if !tests.is_empty() {
                            notes.push(format!(
                                "{}: flaky, passed on an immediate rerun: {}",
                                suite.name,
                                tests.join(", ")
                            ));
                        }
                        if !not_run.is_empty() {
                            notes.push(format!(
                                "{}: not run in the first attempt, run in the rerun: {}",
                                suite.name,
                                not_run.join(", ")
                            ));
                        }
                        SuiteRun::Done {
                            outcome: if tests.is_empty() {
                                SuiteOutcome::Proven
                            } else {
                                SuiteOutcome::Flaky
                            },
                            results: None,
                            notes,
                        }
                    }
                    RedClass::Baseline { tests } => SuiteRun::Done {
                        outcome: SuiteOutcome::Excused,
                        results: None,
                        notes: std::iter::once(format!(
                            "{}: {BASE_EXCUSED_MARK}{}): {}{}",
                            suite.name,
                            &tree.base[..tree.base.len().min(10)],
                            tests.join(", "),
                            fixes
                        ))
                        .chain(reuse_note.clone())
                        .collect(),
                    },
                    RedClass::Quarantined { tests } => SuiteRun::Done {
                        outcome: SuiteOutcome::Excused,
                        results: None,
                        notes: vec![format!(
                            "{}: excused, quarantined: {}",
                            suite.name,
                            tests.join(", ")
                        )],
                    },
                    RedClass::Product {
                        tests,
                        excused,
                        flaky,
                        changed,
                    } => {
                        // No test failed and the log says the network was not there: nothing
                        // was proven about the change (#1185).
                        if let Some(line) = network_red(failures, &j.results, &ran, &j.output) {
                            env_down(who, def, suite, cwd, dev.as_ref());
                            if network_again(who, &suite.name, &mut network_reds, &line) {
                                attempt += 1;
                                continue;
                            }
                            if waiting {
                                on_wait(None);
                            }
                            return SuiteRun::Network {
                                line,
                                feedback: out(""),
                            };
                        }
                        // develop's answer is unknown (the run on it did not finish twice):
                        // that is the machine's, not an answer. The whole attempt is run again a
                        // bounded number of times; then the step fails outside the code, and is
                        // retried. It is never excused (#2390).
                        if tests.iter().any(|t| unknown_at_base.contains(t)) {
                            env_down(who, def, suite, cwd, dev.as_ref());
                            let line = format!(
                                "{BASE_UNKNOWN_MARK}`{}` failed and the run of those tests on develop ({}) did not finish twice",
                                tests.join("`, `"),
                                &tree.base[..tree.base.len().min(10)]
                            );
                            if base_unknown_reds < BASE_UNKNOWN_RERUNS {
                                base_unknown_reds += 1;
                                tracing::warn!(suite = %suite.name, %line, "base unknown: running it again");
                                if let Some(run) = who.run() {
                                    let note = format!(
                                        "{}: {line}; running it again ({base_unknown_reds} of {BASE_UNKNOWN_RERUNS})",
                                        suite.name
                                    );
                                    d.progress_report(run, |p, now| p.set_message(&note, now));
                                }
                                attempt += 1;
                                std::thread::sleep(d.cfg.env_retry);
                                continue;
                            }
                            if waiting {
                                on_wait(None);
                            }
                            return SuiteRun::Network {
                                line,
                                feedback: out(""),
                            };
                        }
                        let mut extra = format!("`{}` is red ({why}).", suite.name);
                        if why == RAN_OUT_OF_TIME {
                            let _ = std::fs::write(
                                cut_log_path(&who.log_dir, &who.id_prefix, &suite.name),
                                &j.output,
                            );
                        }
                        if why == RAN_OUT_OF_TIME && tests.is_empty() {
                            let still = still_running(&j.output);
                            if !still.is_empty() {
                                extra.push_str(&format!("\n{STILL_RUNNING}{}.", still.join(", ")));
                            }
                        }
                        if !tests.is_empty() {
                            extra.push_str(&format!(" Failing: {}.", tests.join(", ")));
                        }
                        for (t, was, now) in &changed {
                            extra.push_str(&format!(
                                " `{t}` also fails at the base, but differently, so it is yours: at the base `{was}`, here `{now}`."
                            ));
                        }
                        if !excused.is_empty() {
                            extra.push_str(&format!(
                                " Not yours (failing at the base too, or quarantined): {}.{}",
                                excused.join(", "),
                                fixes
                            ));
                        }
                        if !flaky.is_empty() {
                            extra.push_str(&format!(
                                " Flaked and passed on rerun: {}.",
                                flaky.join(", ")
                            ));
                        }
                        extra.push_str(&own_note);
                        if let Some(n) = &reuse_note {
                            extra.push_str(&format!(" {n}."));
                        }
                        extra.push('\n');
                        // A red that names no test is compared with the base by its first error.
                        let red = failures.is_empty().then(|| {
                            let e = basered::first_error(&j.output);
                            (
                                RedKind::Nameless,
                                if e.is_empty() { why.clone() } else { e },
                            )
                        });
                        if red.is_some() {
                            let full = ran
                                .ran_on
                                .is_some()
                                .then(|| who.log_dir.join(format!("{id}.log")));
                            extra.push_str(&compiler_errors_block(&j.output, full.as_deref()));
                        }
                        SuiteRun::Product {
                            feedback: out(&extra),
                            red,
                            failing: tests.clone(),
                        }
                    }
                }
            }
        };
        env_down(who, def, suite, cwd, dev.as_ref());
        if waiting {
            on_wait(None);
        }
        // Say what a lost host's run left reusable (#621).
        let said = [ran.resumed.clone(), ran.ran_on.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; ");
        let said = (!said.is_empty()).then_some(said);
        // A run no task owns (a landing tier, a bisect half) says where it ran, for `mason landing`.
        if who.task.is_none() {
            crate::place::note_landing_run(
                &who.project,
                &id,
                &suite.name,
                ran.ran_on.as_deref().unwrap_or("ran on this Mac"),
            );
        }
        let result = match (result, &said) {
            (
                SuiteRun::Done {
                    outcome,
                    results,
                    mut notes,
                },
                Some(r),
            ) => {
                notes.push(format!("{}: {r}", suite.name));
                SuiteRun::Done {
                    outcome,
                    results,
                    notes,
                }
            }
            (
                SuiteRun::Product {
                    feedback,
                    failing,
                    red,
                },
                Some(r),
            ) => SuiteRun::Product {
                feedback: format!("({}: {r})\n{feedback}", suite.name),
                failing,
                red,
            },
            (other, _) => other,
        };
        return result;
    }
}

/// The runner units a run of `cmd` asks for again after GitHub failed it (#822): those of the
/// jobs it starts, and no more of any pool than the run's flexible lease was given.
fn requeue_units(
    d: &Daemon,
    who: &Who,
    suite: &Suite,
    cmd: &str,
) -> std::collections::BTreeMap<String, u32> {
    use crate::remote as rm;
    let task = who.task.map(|(t, _)| t);
    match rm::run_place(d, &who.project, task, Some(suite), cmd, rm::Kind::Suite) {
        rm::RunPlace::GitHub { mut units, runs_on } => {
            if let Some(n) = who.cover.runners {
                units.values_mut().for_each(|u| *u = (*u).min(n.max(1)));
            }
            // A landing batch's bounded split asks again for the runners it can start, as it
            // asked the first time (decision 2423).
            if task.is_none()
                && suite.narrowed
                && rm::shard_command(suite, cmd).is_some()
                && landing_batch(false, &who.id_prefix)
            {
                let w = crate::shard_width::width_now(d, &runs_on, suite.shards);
                units.values_mut().for_each(|u| *u = (*u).min(w));
            }
            units
        }
        // No runner units: a node's own unit is not given back by a run, and a run placed
        // here takes its slots when it starts.
        rm::RunPlace::Node { .. } | rm::RunPlace::Local => Default::default(),
    }
}

/// The excerpt a ledger-filed task quotes: the captured output of the first failing test (its
/// `---- name stdout ----` block), else the last lines. A sharded run's last lines may belong to
/// a shard that passed (#1615).
fn failure_tail(output: &str, tests: &[String]) -> String {
    let lines: Vec<&str> = output.lines().collect();
    for t in tests {
        let head = format!("---- {t} stdout ----");
        if let Some(at) = lines.iter().position(|l| l.trim() == head) {
            return lines[at..]
                .iter()
                .take(30)
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    tail(output, 30)
}

/// `tail` with each failing exit script's first output line next to its name, so a reader can tell
/// an outage from a real red without the whole log.
fn with_first_errors(tail: String, output: &str, tests: &[String]) -> String {
    let lines: Vec<String> = tests
        .iter()
        .filter_map(|t| {
            let block = crate::net::script_block(output, t);
            let first = block
                .iter()
                .map(|l| l.trim())
                .find(|l| !l.is_empty())?
                .chars()
                .take(200)
                .collect::<String>();
            Some(format!("{t}: {first}"))
        })
        .take(20)
        .collect();
    if lines.is_empty() {
        tail
    } else {
        format!("{}\n{tail}", lines.join("\n"))
    }
}

/// How each of `tests` failed: `(test, first error)`. The message of the parsed failure when it
/// says more than "failed", else the first error in the test's own `---- name stdout ----`
/// block (a panic line is joined with the message under it). Empty when none can be read.
fn failure_errors(results: &Results, output: &str, tests: &[String]) -> Vec<(String, String)> {
    let lines: Vec<&str> = output.lines().collect();
    tests
        .iter()
        .map(|t| {
            let msg = results
                .cases
                .iter()
                .find_map(|c| match &c.status {
                    mason_testing::Status::Fail(m) if &c.name == t => Some(m.as_str()),
                    _ => None,
                })
                .and_then(|m| m.lines().map(str::trim).find(|l| !l.is_empty()))
                .filter(|m| {
                    !matches!(
                        m.to_ascii_lowercase().as_str(),
                        "failed" | "fail" | "failure" | "not ok" | "unexpected"
                    )
                });
            let err = match msg {
                Some(m) => m.chars().take(300).collect(),
                None => {
                    let head = format!("---- {t} stdout ----");
                    lines
                        .iter()
                        .position(|l| l.trim() == head)
                        .map_or(String::new(), |at| block_error(&lines[at + 1..]))
                }
            };
            (t.clone(), err)
        })
        .collect()
}

fn reported_name(suite: &Suite, name: &str) -> String {
    if is_exit_runner(suite) && is_script_id(exit_id(name)) {
        exit_id(name).into()
    } else {
        name.into()
    }
}

fn reported_red(
    suite: &Suite,
    name: &str,
    id: &str,
    ran: &Ran,
    output: &str,
    error: &str,
) -> mason_protocol::RedTest {
    let line = if error.contains("panicked at") {
        // The classifier joins the panic with its message for comparison. Show the log line.
        output
            .lines()
            .map(str::trim)
            .find(|line| line.contains("panicked at") && error.starts_with(line))
            .unwrap_or(error)
    } else if error.is_empty() {
        output
            .lines()
            .find(|l| {
                l.contains(name)
                    && (l.starts_with("not ok ") || l.starts_with("FAIL ") || l.contains("FAILED"))
            })
            .unwrap_or("")
    } else {
        error
    };
    let line: String = line.chars().take(300).collect();
    crate::batch_red_tests::observed(
        &suite.name,
        &reported_name(suite, name),
        id,
        ran.ran_on.as_deref(),
        &line,
    )
}

fn report_passes(report: &mut crate::batch_red_tests::Report, suite: &Suite, results: &Results) {
    let names = results
        .cases
        .iter()
        .filter(|c| !c.credited && c.status == mason_testing::Status::Pass);
    report
        .passes
        .entry(suite.name.clone())
        .or_default()
        .extend(names.map(|c| reported_name(suite, &c.name)));
}

/// The error of one test's captured output (up to the next `----` block): a `panicked at` line
/// with the message under it, else the first line that reads as an error.
fn block_error(lines: &[&str]) -> String {
    let block: Vec<&str> = lines
        .iter()
        .take(60)
        .take_while(|l| !l.trim_start().starts_with("---- "))
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if let Some(i) = block.iter().position(|l| l.contains("panicked at")) {
        let msg = block.get(i + 1).copied().unwrap_or("");
        return format!("{} {msg}", block[i]).chars().take(300).collect();
    }
    if block.is_empty() {
        return String::new();
    }
    basered::first_error(&block.join("\n"))
}

/// Add the tests seen red at the base to the ledger and file one fix task each (the first
/// time only). Returns a note naming the fixes, or nothing.
fn record_known_red(
    who: &Who,
    suite: &Suite,
    base: &str,
    tests: &[String],
    output: &str,
    ran_on: Option<&str>,
    errors: &[(String, String)],
) -> String {
    if tests.is_empty() || crate::net::tool_failure(output).is_some() {
        return String::new();
    }
    let Some(pid) = who.d.project_id_by_name(&who.project) else {
        return String::new();
    };
    let tail = with_first_errors(failure_tail(output, tests), output, tests);
    let seen = crate::basecheck::Seen {
        project: pid,
        project_name: &who.project,
        task: who.task.map_or(0, |(t, _)| t.0),
        step: &suite.name,
        base,
        cmd: &suite.command,
        log_tail: &tail,
        run: ran_on.filter(|r| r.contains("GitHub")),
        follows: None,
    };
    let fixes = crate::basecheck::record_red_in(&who.d, &suite.name, &seen, tests, errors, output);
    let named: Vec<String> = fixes
        .iter()
        .filter_map(|(t, f)| f.as_ref().map(|f| format!("{t}: {}", f.text())))
        .collect();
    if named.is_empty() {
        String::new()
    } else {
        format!(" Fix: {}.", named.join("; "))
    }
}

/// The names of the tests a run executed and passed.
fn passed_names(results: &Results) -> Vec<String> {
    results
        .cases
        .iter()
        .filter(|c| c.status == mason_testing::Status::Pass)
        .map(|c| c.name.clone())
        .collect()
}

/// Lift ledger entries for tests this run executed and passed. Only a run on the base
/// branch calls this; a run that did not execute a test never lifts it.
fn lift_proven(d: &Daemon, suite: &str, results: &Results) {
    let passed = passed_names(results);
    if passed.is_empty() {
        return;
    }
    if let Ok(l) = d.store.ledger_lift(suite, &passed) {
        for t in l {
            tracing::info!(suite, test = %t, "known-red entry lifted: the test passed");
        }
    }
}

/// Run the failing tests again, straight away. Returns what still fails, or
/// `None` if the rerun could not tell (then nothing is called flaky).
/// Split failed-then-passed names into those that never started (`not run: out of time`) and
/// real flakes (#1499).
fn split_not_run(tests: Vec<String>) -> (Vec<String>, Vec<String>) {
    tests.into_iter().partition(|t| t.contains("(not run:"))
}

fn rerun_failing(
    who: &Who,
    suite: &Suite,
    cwd: &Path,
    failures: &[String],
    attempt: u32,
    dev: Option<&Dev>,
) -> Rerun {
    let cmd = crate::jobs::pty_wrap(
        suite.pty,
        &lifecycle::with_device(&rerun_command(suite, failures, false), dev_id(dev)),
    );
    let key = run_key_for(cwd, &cmd);
    // Only the first rung of this suite in this process looks for what an earlier process
    // started; a later one (after a retry) is a new run.
    static LOOKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let first_here = {
        let mut l = LOOKED.lock().unwrap_or_else(|e| e.into_inner());
        let me = format!("{}-{}", who.id_prefix, suite.name);
        let fresh = !l.contains(&me);
        if fresh {
            l.push(me);
        }
        fresh
    };
    let rec = if first_here {
        recover_attempts(who, "r", &suite.name, &key)
    } else {
        Recovered {
            attach: None,
            had_any: false,
        }
    };
    let id = match rec.attach {
        Some(id) => id,
        None if attempt == 0 && !rec.had_any => format!("{}-r-{}", who.id_prefix, suite.name),
        None => format!("{}-r{}-{}", who.id_prefix, now_ms(), suite.name),
    };
    note_attempt(who, "r", &suite.name, &id, &key);
    let still = match run_tests_alone_in(who, suite, cwd, failures, &id, false, dev, None) {
        Rerun::Ran(v) => v,
        other => return other,
    };
    if is_exit_runner(suite) && exit_rerun_command(suite, failures).is_some() {
        // The rerun's lines may be worded differently (`over 900 s` against `over 412 s`): a
        // script is still red when its id is.
        let still_ids: Vec<&str> = still.iter().map(|t| exit_id(t)).collect();
        return Rerun::Ran(
            failures
                .iter()
                .filter(|f| still_ids.contains(&exit_id(f)))
                .cloned()
                .collect(),
        );
    }
    Rerun::Ran(still)
}

/// What an immediate rerun of failing tests came to (#2927).
#[derive(Debug, PartialEq, Eq)]
enum Rerun {
    /// It ran: the tests that still fail.
    Ran(Vec<String>),
    /// It ran, or was stopped, and could not tell.
    Unclear,
    /// It finished (exit code 0) and its filter selected no test: the names are not tests.
    NoneSelected,
    /// The daemon is stopping or the task went away.
    Gone,
    /// It could not be run (infrastructure): nothing is known of the tests.
    Infra(String),
}

/// The suite's `rerun` template with `{tests}` filled in; one test at a time (`serial`) adds
/// libtest's `--test-threads=1` after a `--`, so a red that came from load shows as green.
fn rerun_command(suite: &Suite, tests: &[String], serial: bool) -> String {
    let Some(t) = &suite.rerun else {
        // The exit scripts rerun the named scripts, not the whole selection (#1962).
        if is_exit_runner(suite) {
            if let Some(c) = exit_rerun_command(suite, tests) {
                return c;
            }
        }
        return suite.command.clone();
    };
    let mut cmd = t.replace(
        "{tests}",
        &tests.iter().map(|f| quote(f)).collect::<Vec<_>>().join(" "),
    );
    if serial && cmd.contains(" -- ") {
        cmd.push_str(" --test-threads=1");
    }
    cmd
}

/// Run `tests` of a suite alone with its `rerun` template (the whole suite when it has none)
/// under log `id`. What still fails, or `None` when the run could not tell.
#[allow(clippy::too_many_arguments)]
fn run_tests_alone(
    who: &Who,
    suite: &Suite,
    cwd: &Path,
    tests: &[String],
    id: &str,
    serial: bool,
    dev: Option<&Dev>,
    report: Option<&mut crate::batch_red_tests::Report>,
) -> Option<Vec<String>> {
    match run_tests_alone_in(who, suite, cwd, tests, id, serial, dev, report) {
        Rerun::Ran(v) => Some(v),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_tests_alone_in(
    who: &Who,
    suite: &Suite,
    cwd: &Path,
    tests: &[String],
    id: &str,
    serial: bool,
    dev: Option<&Dev>,
    report: Option<&mut crate::batch_red_tests::Report>,
) -> Rerun {
    let cmd = rerun_command(suite, tests, serial);
    let cmd = crate::jobs::pty_wrap(suite.pty, &lifecycle::with_device(&cmd, dev_id(dev)));
    // A host that is there already may have finished while the daemon was down: it keeps its
    // results file (#2927).
    if let Some(f) = suite
        .results_file
        .as_ref()
        .filter(|_| !results_kept(&who.d.cfg.hosts_dir(), id))
    {
        remove_results(cwd, f);
    }
    let ran = match run_hosted(
        &who.d,
        &who.project,
        id,
        &cmd,
        cwd,
        suite.timeout.unwrap_or(Duration::from_secs(1800)),
        &who.log_dir,
        who.check(&suite.name),
        who.run(),
        None,
        who.thresholds(),
        who.env.clone(),
        who.place(suite),
        &who.cover,
    ) {
        Ok(r) => r,
        Err(e) => {
            return match host_error(who.d.is_shutting_down(), &e) {
                HostErr::Gone => Rerun::Gone,
                HostErr::Env(w) | HostErr::Infra(w) => Rerun::Infra(w),
            }
        }
    };
    if ran.stop != Stop::No {
        return Rerun::Unclear;
    }
    // A test that hangs is still not green (s702): it stays on the list.
    if ran.timed_out {
        return Rerun::Ran(tests.to_vec());
    }
    let j = judge_ran_with(suite, &ran, cwd, who.plugin_parser(suite).as_deref());
    if j.results.executed() == 0 {
        // It ran nothing, so it proved nothing: not flaky. When it finished cleanly, the filter
        // selected nothing: the names cannot be rerun, which is an answer of its own.
        return if ran_clean(&ran) && suite.rerun.is_some() {
            Rerun::NoneSelected
        } else {
            Rerun::Unclear
        };
    }
    if let Some(report) = report {
        report_passes(report, suite, &j.results);
        let failed = j.results.failed_names();
        for (name, error) in failure_errors(&j.results, &j.output, &failed) {
            if crate::exhausted::ran(&name) {
                report
                    .reds
                    .push(reported_red(suite, &name, id, &ran, &j.output, &error));
            }
        }
    }
    Rerun::Ran(j.results.failed_names())
}

/// Whether a host of run `id` is already there: one a daemon that went down left behind, which
/// may have finished and written the results file.
fn results_kept(hosts: &Path, id: &str) -> bool {
    hosts.join(id).join("host.kv").exists()
}

/// Whether every red suite in `failing` can be run on its failing tests alone: it names some
/// and the suite defines a `rerun` template.
pub fn can_run_alone(
    def: &Definition,
    failed: &std::collections::BTreeSet<String>,
    failing: &std::collections::BTreeMap<String, Vec<String>>,
) -> bool {
    !failed.is_empty()
        && failed.iter().all(|n| {
            failing.get(n).is_some_and(|t| !t.is_empty())
                && def
                    .testing
                    .suite(n)
                    .is_some_and(|s| s.rerun.is_some() || is_exit_runner(s))
        })
}

/// Run only the failing tests of each suite in `wt` (#682), one at a time when `serial`;
/// with `build`, after the suite's own `build` (a bisect subset is a fresh tree). A suite that
/// goes to GitHub or a node is not built here: its build is sent with the run. Green when
/// none of them still fails. Where the batch's logs name each test's cargo target, only those
/// are built (`cargo_targets`). A build that fails, or a run that cannot tell, is red for the
/// suite, with no names. This proves less than a whole run: nothing lands on it alone.
#[allow(clippy::too_many_arguments)]
pub fn run_alone(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    failing: &std::collections::BTreeMap<String, Vec<String>>,
    wt: &Path,
    log_dir: &Path,
    id_prefix: &str,
    sink: Option<StepRunId>,
    build: bool,
    serial: bool,
    cover: &BatchCover,
) -> OverRun {
    let who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: log_dir.to_path_buf(),
        id_prefix: id_prefix.to_string(),
        sink,
        env: vec![],
        trust_base: true,
        fresh: false,
        candidate: false,
        members: Members::default(),
        reuse: None,
        fail_first: false,
        stop: None,
        own_files: vec![],
        cover: Cover::default(),
    };
    let _ = std::fs::create_dir_all(log_dir);
    let project_test = d
        .project_id_by_name(&p.id)
        .and_then(|pid| crate::jobs::test_commands(d, def, pid, None))
        .map(|t| t.test);
    let mut out = OverRun {
        green: true,
        failed: Default::default(),
        notes: vec![],
        failing: Default::default(),
        unfinished: Default::default(),
        network: None,
        timed_out: Default::default(),
        cut_logs: Default::default(),
        passed: Default::default(),
        test_report: Default::default(),
    };
    let mut ran_before = false;
    for (name, tests) in failing {
        let mut who = who.clone();
        who.cover = cover.of(def, name);
        // The batch's runner units are for a run on GitHub only: a suite that goes elsewhere does
        // not hold them, and what an earlier suite left goes back before the next one asks again.
        let after_one = std::mem::replace(&mut ran_before, true);
        if after_one
            || def
                .testing
                .suite(name)
                .is_none_or(|su| !bound_for_github(d, &p.id, su))
        {
            who.cover.release_units();
        }
        let who = &who;
        let red = |out: &mut OverRun, note: String| {
            out.green = false;
            out.failed.insert(name.clone());
            out.notes.push(note);
        };
        let Some(suite) = def.testing.suite(name) else {
            red(&mut out, format!("{name}: not a suite of the definition"));
            continue;
        };
        let suite = match with_project_test(suite, project_test.as_deref()) {
            Ok(s) => s,
            Err(why) => {
                red(&mut out, format!("{name}: {why}"));
                continue;
            }
        };
        // Only the targets the failing tests are in, where the batch's earlier runs name them.
        let suite = match crate::cargo_targets::narrowed(&suite, log_dir, tests) {
            Some((narrow, flags)) => {
                tracing::info!(suite = %name, %flags, "rerunning the failing tests in their own targets");
                narrow
            }
            None => suite,
        };
        // A suite placed on GitHub queues for its own runner units, as the batch (see
        // `run_over`), and may move to a node while it waits.
        let mut own = who.clone();
        let _runners = match cover.runner_lease(
            d,
            &p.id,
            def,
            &suite,
            &who.members,
            &format!("batch {id_prefix}"),
        ) {
            Some(Ok((lease, pool))) => {
                own.cover = own.cover.clone().with_runner_pool(pool);
                Some(lease)
            }
            Some(Err(())) => {
                red(&mut out, format!("{name}: stopped"));
                continue;
            }
            None => None,
        };
        let who = &own;
        if build {
            // On GitHub or a node the build is the first part of the suite's own run, as in a
            // test step: one made here would be thrown away.
            let off = crate::remote::executor_for(
                d,
                &p.id,
                crate::remote::Kind::Suite,
                who.place(&suite),
            )
            .is_off_machine();
            if let Some(b) = suite.build.as_deref().filter(|_| !off) {
                match run_build(who, &suite, b, 0, wt) {
                    Built::Ok => {}
                    Built::Gone => {
                        red(&mut out, format!("{name}: stopped"));
                        continue;
                    }
                    Built::Red(why) => {
                        red(&mut out, format!("{name}: {}", tail(&why, 12)));
                        continue;
                    }
                    Built::Network { line, .. } => {
                        out.network = Some(network_reason(name, &line));
                        red(&mut out, format!("{name}: {line}"));
                        continue;
                    }
                }
            }
        }
        let id = format!("{id_prefix}-n-{name}");
        let rerun_start = now_ms();
        let result = run_tests_alone(
            who,
            &suite,
            wt,
            tests,
            &id,
            serial,
            None,
            Some(&mut out.test_report),
        );
        note_phase(who, name, "rerun", rerun_start, now_ms(), None);
        match result {
            Some(still) if still.is_empty() => out.notes.push(format!(
                "{name}: {} failing test(s) green on their own",
                tests.len()
            )),
            Some(still) => {
                red(
                    &mut out,
                    format!("{name}: still red on its own: {}", still.join(", ")),
                );
                out.failing.insert(name.clone(), still);
            }
            None => red(&mut out, format!("{name}: the rerun could not tell")),
        }
    }
    cover.release();
    out
}

// ---- the step --------------------------------------------------------------

enum Built {
    Ok,
    Red(String),
    /// Red only for want of the network, after its reruns.
    Network {
        line: String,
        feedback: String,
    },
    Gone,
}

/// What waiting for a suite's slot came to.
enum Leased {
    Got,
    /// The suite (or its step) was skipped by force before or while it waited: it holds
    /// nothing, and its own run reports the skip at once.
    Skipped,
    Gone,
}

/// Wait for `needs` for one suite and hold them as the step's lease, unless the suite
/// is skipped first: a skip ends the wait, so a skipped suite never takes a slot. On
/// 2026-11-13 #288's test step was skipped while it waited for a compile slot, and it
/// waited on until a slot came, built, and only then noticed.
fn lease_suite(
    c: &Ctx,
    needs: Needs,
    check: &Check,
    expected_ms: Option<u64>,
    label: Option<&str>,
    suite: &Suite,
    batch: Option<ProjectId>,
) -> Leased {
    match check() {
        Stop::Skipped => return Leased::Skipped,
        Stop::Gone => return Leased::Gone,
        Stop::No => {}
    }
    // The door of a takeover (#1329): a suite that has not begun waits while one drains,
    // unless it is expected to end inside the drain's own wait.
    let d = &c.d;
    let expected = expected_ms.map(Duration::from_millis);
    // A landing batch admitted during the drain (#1601) is not held at the door.
    let held = || match batch {
        Some(p) => d.landing.holds_batch_work(p),
        None => d.landing.holds_work(expected),
    };
    let door = crate::takeover_cost::door_enter(&format!("suite {}", suite.name), c.task.0);
    let (open, waited) = crate::livework::Live::hold_new_timed(
        &held,
        &|| check() == Stop::No,
        &crate::daemon::now_ms,
        &|| std::thread::sleep(Duration::from_millis(200)),
    );
    crate::takeover_cost::door_leave(door, waited);
    if !open {
        return match check() {
            Stop::Skipped => Leased::Skipped,
            _ => Leased::Gone,
        };
    }
    let place = if crate::place::place_of(d, &c.project.id, Some(c.task.0), suite, "suite")
        .is_off_machine()
    {
        "remote"
    } else {
        "here"
    };
    d.live.begin_suite(
        c.task.0,
        c.run.0,
        &suite.name,
        place,
        crate::daemon::now_ms(),
    );
    if !needs.exclusive && needs.amounts.is_empty() {
        return Leased::Got;
    }
    let wanted = || check() == Stop::No;
    match crate::jobs::acquire_needs_labeled(
        c,
        needs,
        &wanted,
        false,
        expected_ms,
        label,
        Some(suite),
    ) {
        Ok(l) => {
            *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
            Leased::Got
        }
        Err(_) if check() == Stop::Skipped => Leased::Skipped,
        Err(_) => Leased::Gone,
    }
}

/// Wait for `needs` and hold them as the step's lease. `false`: the task went away.
fn lease(c: &Ctx, needs: Needs) -> bool {
    if !needs.exclusive && needs.amounts.is_empty() {
        return true;
    }
    match crate::jobs::acquire_needs(c, needs) {
        Ok(l) => {
            *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
            true
        }
        Err(_) => false,
    }
}

/// The step's `MASON_*` variables, with `MASON_HELD` naming what is leased for the
/// command about to run (not just the step's own `uses`).
/// What the test step does with one suite once narrowing is applied.
enum StepNarrow {
    Whole,
    Run(Box<Suite>, String, Option<Vec<String>>),
    /// The suite is not run; the note says why (it runs whole later).
    NotRun(String),
}

/// The suite's `whole_later` claim, when it holds for this project now: `batch` needs a landing
/// tier that lists the suite, `ci` a `[ci]` section. A claim that does not hold changes nothing.
fn whole_later_holds(c: &Ctx, suite: &Suite) -> Option<mason_testing::WholeLater> {
    let w = suite.whole_later?;
    let claim = [(suite.name.clone(), w.name().to_string())];
    let cfg = crate::landing::load_config(&c.d, c.project_id).ok()?;
    let ci = c.project.services.ci.is_some();
    mason_landing::config::whole_later_problems(&cfg, &claim, ci)
        .is_empty()
        .then_some(w)
}

fn narrow_step(
    c: &Ctx,
    suite: &Suite,
    since: Option<&Since>,
    reds: Option<&Vec<String>>,
    fail_first: bool,
    paths: Option<&[String]>,
) -> StepNarrow {
    // The exit scripts of a task's test step are its own (decision 1762), not the coverage map's.
    if let Some(own) = exit_own_step(c, suite, reds) {
        return own;
    }
    // A landing split blamed this task for the suite alone: it runs whole once (decision 2502).
    if crate::blamed_whole::batch_of(&c.task_dir(), &suite.name).is_some() {
        return StepNarrow::Whole;
    }
    if suite.narrow_packages {
        let red_since = since.and(reds);
        let mut not_run = None;
        let step = package_step(red_since, fail_first, || {
            match narrow_packages_for_step(c, suite, since, reds, paths) {
                Ok(x) => Some(x),
                Err(note) => {
                    not_run = note;
                    None
                }
            }
        });
        return match (step, not_run) {
            (StepNarrow::Whole, Some(note)) => StepNarrow::NotRun(note),
            (step, _) => step,
        };
    }
    let later = whole_later_holds(c, suite);
    narrow_units_for_step(c, suite, later, since, reds, paths).unwrap_or(StepNarrow::Whole)
}

/// [`narrow_step`] for a package-narrowed suite. Tests that failed since the last green step
/// (`red_since`) are not tracked by package, so the suite runs whole unless the fail-first
/// phase will run every one of them by name before the narrowed pick (s1462). `narrow` gives
/// `None` when the change cannot be read or reaches everything: the suite runs whole.
fn package_step(
    red_since: Option<&Vec<String>>,
    fail_first: bool,
    narrow: impl FnOnce() -> Option<(Suite, String, Option<Vec<String>>)>,
) -> StepNarrow {
    if red_since.is_some_and(|r| !fail_first || !reds_fit_first_phase(r)) {
        return StepNarrow::Whole;
    }
    match narrow() {
        Some((s, n, g)) => StepNarrow::Run(Box::new(s), n, g),
        None => StepNarrow::Whole,
    }
}

// ---- the fail-first phase ----------------------------------------------------

/// The most tests the fail-first phase runs.
const FAIL_FIRST_CAP: usize = 20;

/// How far back a red or a flake makes a test likely to fail.
const FAIL_FIRST_WINDOW_MS: u64 = 14 * 86_400_000;

/// Whether a round's reds can all run in the first phase: each is known by name, and there are
/// no more than it takes. A red with no names (a build, a hang) cannot be run by name.
fn reds_fit_first_phase(reds: &[String]) -> bool {
    !reds.is_empty() && reds.len() <= FAIL_FIRST_CAP
}

/// The risk of each test of `suite` seen red lately: 2 for each task whose check last saw it
/// red and for a test that failed on every run of a task's step, 1 for each flake.
fn fail_risk(
    suite: &str,
    sightings: &[(u64, String, String, u64)],
    flaky: &[(String, String, u64)],
    persistent: &[(String, String, u64)],
) -> std::collections::BTreeMap<String, u32> {
    let seen = sightings.iter().map(|(_, s, t, _)| (s, t, 2));
    let stayed = persistent.iter().map(|(s, t, _)| (s, t, 2));
    let flaked = flaky.iter().map(|(s, t, _)| (s, t, 1));
    let mut risk: std::collections::BTreeMap<String, u32> = Default::default();
    for (s, t, by) in seen.chain(stayed).chain(flaked) {
        if s == suite {
            *risk.entry(t.clone()).or_default() += by;
        }
    }
    risk
}

/// The tests of `risk` to run first: the riskiest, then by name, no known-red one, at most
/// [`FAIL_FIRST_CAP`].
fn rank_by_risk(
    risk: &std::collections::BTreeMap<String, u32>,
    quarantined: &[String],
) -> Vec<String> {
    let mut ranked: Vec<(&String, u32)> = risk
        .iter()
        .filter(|(t, r)| **r > 0 && !quarantined.contains(t))
        .map(|(t, r)| (t, *r))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    ranked
        .into_iter()
        .take(FAIL_FIRST_CAP)
        .map(|(t, _)| t.clone())
        .collect()
}

/// What the first phase of a suite's round runs.
struct FirstPhase {
    /// The copy of the suite that runs only [`FirstPhase::names`].
    suite: Suite,
    names: Vec<String>,
    /// These failed in this task since its last green step, so any red of this phase ends the
    /// round: the narrowed pick after it may not run them.
    required: bool,
}

/// The first phase for `suite` as this round runs it (`groups`: its narrowed target groups),
/// or `None` to run it in one go. The task's own `reds` run by name with the suite's `rerun`
/// template, wherever they are. Without them, the `history` tests run within the pick: the
/// pick's targets filtered to those names, or by name when the suite runs whole.
fn first_phase(
    suite: &Suite,
    groups: Option<&[String]>,
    reds: &[String],
    history: &std::collections::BTreeMap<String, u32>,
    quarantined: &[String],
) -> Option<FirstPhase> {
    suite.rerun.as_ref()?;
    let own: Vec<String> = reds
        .iter()
        .filter(|t| !quarantined.contains(t))
        .cloned()
        .collect();
    let required = reds_fit_first_phase(&own);
    let names = if required {
        own
    } else {
        rank_by_risk(history, quarantined)
    };
    if names.is_empty() {
        return None;
    }
    let command = match (groups, suite.dev_command.as_deref()) {
        (Some(groups), Some(dc)) if !required => {
            let exact: Vec<String> = names.iter().map(|n| quote(n)).collect();
            let mut picked: Vec<String> = vec![];
            for g in groups {
                // The group's targets without its own module filter.
                let cargo = g.split(" -- ").next().unwrap_or(g).trim_end();
                let cargo = cargo.strip_suffix(" --").unwrap_or(cargo);
                let g = format!("{cargo} -- --exact {}", exact.join(" "));
                if !picked.contains(&g) {
                    picked.push(g);
                }
            }
            if picked.is_empty() {
                return None;
            }
            crate::scope::expand(dc, &crate::scope::Narrow::Targets(picked), false)
        }
        // A narrowed pick this cannot filter: nothing outside the pick is run for history.
        _ if !required && suite.narrowed => return None,
        _ => rerun_command(suite, &names, false),
    };
    let mut s = suite.clone();
    s.command = command;
    s.build = None;
    s.min_tests = 1;
    // Part of the suite: it records no evidence, no suite green and no suite time.
    s.narrowed = true;
    s.skip = None;
    s.shard_command = None;
    s.dev_shard_command = None;
    s.resume_after_loss = false;
    Some(FirstPhase {
        suite: s,
        names,
        required,
    })
}

/// Whether the first phase's result is the round's: its red, or a skip, a lost task or no
/// network. A green, a flake or an excused red goes on to the rest of the pick, and so does a
/// run that matched no test.
fn first_phase_ends(r: &SuiteRun, required: bool) -> bool {
    match r {
        SuiteRun::Product { failing, red, .. } => {
            !failing.is_empty() || (required && !matches!(red, Some((RedKind::Vacuous, _))))
        }
        SuiteRun::Done { outcome, .. } => {
            matches!(outcome, SuiteOutcome::Skipped | SuiteOutcome::Reused)
        }
        SuiteRun::Network { .. } | SuiteRun::Gone => true,
    }
}

/// A suite's round in its phases.
struct Phased {
    ran: SuiteRun,
    /// The first phase's time, when there was one.
    first_ms: Option<u64>,
    /// The round ended red in the first phase: the rest was not run.
    red_first: bool,
    /// What a first phase that did not end the round said.
    notes: Vec<String>,
}

/// Run `first`, then the rest unless the first ended the round. `run` runs the suite copy it
/// is given, or with `None` the round's whole pick.
fn run_phases(
    first: Option<&FirstPhase>,
    run: &mut dyn FnMut(Option<&Suite>) -> SuiteRun,
) -> Phased {
    let Some(f) = first else {
        return Phased {
            ran: run(None),
            first_ms: None,
            red_first: false,
            notes: vec![],
        };
    };
    let started = std::time::Instant::now();
    let r = run(Some(&f.suite));
    let first_ms = Some(started.elapsed().as_millis() as u64);
    if first_phase_ends(&r, f.required) {
        let mut red_first = false;
        let ran = match r {
            SuiteRun::Product {
                feedback,
                failing,
                red,
            } => {
                red_first = true;
                SuiteRun::Product {
                    feedback: format!(
                        "(fail-first phase: {} test(s) likely to fail ran first and this is their red; the rest of `{}` was not run)\n{feedback}",
                        f.names.len(),
                        f.suite.name
                    ),
                    failing,
                    red,
                }
            }
            other => other,
        };
        return Phased {
            ran,
            first_ms,
            red_first,
            notes: vec![],
        };
    }
    let mut notes = vec![format!(
        "{}: the fail-first phase of {} test(s) did not end the round",
        f.suite.name,
        f.names.len()
    )];
    if let SuiteRun::Done {
        outcome: SuiteOutcome::Flaky | SuiteOutcome::Excused,
        notes: n,
        ..
    } = r
    {
        notes.extend(n);
    }
    Phased {
        ran: run(None),
        first_ms,
        red_first: false,
        notes,
    }
}

/// The risk map of `suite` from the store, over [`FAIL_FIRST_WINDOW_MS`].
fn fail_history(
    store: &mason_store::Store,
    suite: &str,
    now: u64,
) -> std::collections::BTreeMap<String, u32> {
    let since = now.saturating_sub(FAIL_FIRST_WINDOW_MS);
    fail_risk(
        suite,
        &store.red_sightings_since(since).unwrap_or_default(),
        &store.flaky_since(since).unwrap_or_default(),
        &store.persistent_reds_since(since).unwrap_or_default(),
    )
}

/// The narrowed copy of `suite` for this task's test step (s386), with a note naming what it
/// runs, or `None` to run it whole: no `narrow_*` keys, the change unreadable, or
/// [`mason_testing::narrow::select`] picks nothing or most of it. With `whole_later`, see
/// [`mason_testing::narrow::select_later`].
fn narrow_units_for_step(
    c: &Ctx,
    suite: &Suite,
    later: Option<mason_testing::WholeLater>,
    since: Option<&Since>,
    reds: Option<&Vec<String>>,
    ordinary_paths: Option<&[String]>,
) -> Option<StepNarrow> {
    let n = suite.narrow.as_ref()?;
    // From a task's second test step on, the change is what differs from the last green step.
    let base = match since {
        Some(s) => s.tree.clone(),
        None => git::run(&c.wt, &["merge-base", &c.project.base_ref(), "HEAD"])
            .ok()?
            .trim()
            .to_string(),
    };
    let base = base.as_str();
    let paths = match (ordinary_paths, since) {
        (Some(p), _) => p.to_vec(),
        (None, Some(s)) => s.paths.clone(),
        _ => worktree_paths(&c.wt, &c.project.base_ref())?,
    };
    let listed = git::run(&c.wt, &["ls-files"]).ok()?;
    let files: std::collections::BTreeMap<String, String> = listed
        .lines()
        .filter(|p| mason_testing::glob::matches(&n.tests, p))
        .filter_map(|p| Some((p.to_string(), std::fs::read_to_string(c.wt.join(p)).ok()?)))
        .collect();
    let mut added: std::collections::BTreeMap<String, Vec<u32>> = Default::default();
    for p in paths.iter().filter(|p| files.contains_key(*p)) {
        let diff = git::run(&c.wt, &["diff", "-U0", base, "--", p]).unwrap_or_default();
        added.insert(p.clone(), added_lines(&diff));
    }
    // Star's coverage map (#1522): read once, with what this change needs to look itself up in it.
    let coverage = n.map.as_deref().map(|m| {
        std::fs::read_to_string(narrow_map_path(&c.wt, m))
            .map_err(|e| format!("unreadable: {e}"))
            .and_then(|t| mason_testing::narrow::Coverage::parse(&t))
    });
    let mut stale: std::collections::BTreeSet<String> = Default::default();
    let mut old_lines: std::collections::BTreeMap<String, Vec<u32>> = Default::default();
    if let Some(Ok(cov)) = &coverage {
        for p in paths
            .iter()
            .filter(|p| !mason_testing::glob::matches(&n.tests, p))
        {
            let same = !cov.dirty
                && git::run(&c.wt, &["diff", "--name-only", &cov.commit, base, "--", p])
                    .is_ok_and(|o| o.trim().is_empty());
            if !same {
                stale.insert(p.clone());
            }
            let diff = git::run(&c.wt, &["diff", "-U0", base, "--", p]).unwrap_or_default();
            old_lines.insert(p.clone(), old_side_lines(&diff));
        }
    }
    let view = match &coverage {
        Some(Ok(cov)) => Some(mason_testing::narrow::MapView {
            coverage: cov,
            stale: &stale,
            old_lines: &old_lines,
        }),
        _ => None,
    };
    let change = mason_testing::narrow::Change {
        paths: &paths,
        added: &added,
        map: view.as_ref(),
    };
    let map_note = match &coverage {
        None => String::new(),
        Some(Err(e)) => format!(" (narrow_map {e}; picked by test names)"),
        Some(Ok(_)) => map_note(&mason_testing::narrow::map_uses(n, &files, &change)),
    };
    let total = mason_testing::narrow::units(n, &files).len();
    let carried = |mut picked: Vec<mason_testing::narrow::Unit>| {
        // The tests that failed since the last green step run again whatever the change was.
        if let Some(r) = reds {
            for u in mason_testing::narrow::units(n, &files) {
                if r.iter().any(|f| red_in_unit(f, &u.name)) && !picked.contains(&u) {
                    picked.push(u);
                }
            }
        }
        picked
    };
    let (picked, case) = match later {
        None => (
            carried(mason_testing::narrow::select(n, &files, &change)?),
            None,
        ),
        Some(w) => match mason_testing::narrow::select_later(n, &files, &change) {
            mason_testing::narrow::Later::Whole => return None,
            mason_testing::narrow::Later::Run(u, case) => (carried(u), Some((w, case))),
            mason_testing::narrow::Later::NotRun => {
                let why = whole_later_why(n, &change);
                return Some(StepNarrow::NotRun(format!(
                    "{}: not run: {why}; runs whole at {}",
                    suite.name,
                    w.name()
                )));
            }
        },
    };
    let mut s = suite.clone();
    s.command = mason_testing::narrow::command(n, &picked);
    s.min_tests = 1;
    s.narrowed = true;
    let names: Vec<&str> = picked.iter().take(8).map(|u| u.name.as_str()).collect();
    let more = picked.len().saturating_sub(names.len());
    let list = format!(
        "{}{}",
        names.join(", "),
        if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        }
    );
    let note = match case {
        None => format!(
            "{}: narrowed to {} of {} test units ({list}){map_note}; the landing batch runs it whole",
            suite.name,
            picked.len(),
            total
        ),
        Some((w, case)) => format!(
            "{}: narrowed to {} of {} test units ({list}){map_note}{}; runs whole at {}",
            suite.name,
            picked.len(),
            total,
            case.map_or(String::new(), |c| format!(" because {}", c.describe())),
            w.name()
        ),
    };
    Some(StepNarrow::Run(Box::new(s), note, None))
}

/// A run that ended red as vacuous: no test executed.
fn narrow_vacuous(r: &SuiteRun) -> bool {
    matches!(
        r,
        SuiteRun::Product {
            red: Some((RedKind::Vacuous, _)),
            ..
        }
    )
}

/// Why nothing runs for a suite whose pick is empty and which has no smoke units.
fn whole_later_why(
    n: &mason_testing::Narrow,
    change: &mason_testing::narrow::Change,
) -> &'static str {
    let never = change
        .paths
        .iter()
        .any(|p| n.never.iter().any(|g| mason_testing::glob::matches(g, p)));
    if never {
        "a changed path matches narrow_never, but none of the suite's tests is picked and narrow_smoke is empty"
    } else {
        "nothing in this change reaches its tests"
    }
}

/// A narrowed suite, its step note and its target groups.
type NarrowedStep = (Suite, String, Option<Vec<String>>);

/// The package-mode narrowing of `suite` for a task's test step (s396): its `dev_command`
/// (and `dev_build`) with `{packages}` for the crates the change touches and their dependents,
/// as `run_check` does. `None` (runs whole) when the suite has no `dev_command`, or no package
/// list can be found. Like a test-unit narrowing, it records no evidence.
fn narrow_packages_for_step(
    c: &Ctx,
    suite: &Suite,
    since: Option<&Since>,
    reds: Option<&Vec<String>>,
    ordinary_paths: Option<&[String]>,
) -> Result<NarrowedStep, Option<String>> {
    let dc = suite.dev_command.as_ref().ok_or(None)?;
    let all = match (ordinary_paths, since) {
        (Some(p), _) => p.to_vec(),
        (None, Some(s)) => s.paths.clone(),
        _ => worktree_paths(&c.wt, &c.project.base_ref()).ok_or(None)?,
    };
    let (paths, dropped) = split_for_suite(&c.def, suite, &all);
    // A `{tests_for_change}` command narrows to test targets and adds the smoke set (decision
    // 0539); a `{packages}` one to whole packages.
    let named = [
        Some(suite.command.as_str()),
        suite.build.as_deref(),
        suite.dev_command.as_deref(),
        suite.dev_build.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n");
    // `impact_budget`: the map's extra picks run in rank order up to the budget; the rest wait
    // for the landing batch (decision 1667).
    let budget = suite.impact_budget.map(|d| crate::affected::Budget {
        limit_ms: d.as_millis() as u64,
        times: c
            .d
            .store
            .test_medians(&c.project.id, &suite.name)
            .unwrap_or_default(),
        failed: reds.into_iter().flatten().cloned().collect(),
    });
    // A change whose only cargo-mapped paths are new stage, decision and exit files every task
    // adds for itself does not add the smoke set (decision 1978).
    let own_only =
        crate::scope::wants_tests(dc) && crate::scope::only_new_own_files_in(&c.wt, &paths);
    let n = crate::scope::narrow_with_selected(
        &c.wt,
        &paths,
        crate::scope::wants_tests(dc),
        !own_only,
        &named,
        budget.as_ref(),
        true,
    );
    let (n, deferred, what_drove, selected) = match n {
        Ok((n, notes, deferred, selected)) => (n, deferred, notes.first().cloned(), selected),
        Err(why) if own_only && why == "no test target reads what changed" => {
            return Err(Some(format!(
                "{}: only new stage/exit files changed; smoke set not added, and no test reads them, so it does not run",
                suite.name
            )));
        }
        Err(why) => {
            // A path that reaches every target (a root file) or no cargo: the suite runs whole.
            eprintln!(
                "suite {}: runs whole because {why} ({} changed paths)",
                suite.name,
                paths.len()
            );
            return Err(None);
        }
    };
    let mut s = suite.clone();
    s.command = crate::scope::expand(dc, &n, false);
    let medians = c.d.store.target_medians(&c.project.id, &suite.name).ok();
    let (shard, split_note) = dev_shard_noted(suite, &n, medians.as_ref(), false);
    s.dev_shard_command = shard;
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    s.selected_tests = selected;
    let left = left_out_note(&dropped);
    let note = format!(
        "{}: narrowed to {}{}; the landing batch runs it whole",
        suite.name,
        n.describe(),
        if left.is_empty() {
            String::new()
        } else {
            format!(" ({left})")
        }
    );
    let mut note = match split_note {
        Some(x) => format!("{note}; {x}"),
        None => note,
    };
    // What made the pick the size it is (the first of the narrowing's notes).
    if let Some(w) = what_drove {
        eprintln!("suite {}: {w}", suite.name);
        note = format!("{note}; {w}");
    }
    if let Some(b) = suite.impact_budget.filter(|_| !deferred.is_empty()) {
        let line = deferred_line(deferred.len(), b);
        eprintln!("suite {}: {line}", suite.name);
        note = format!("{note}; {line}");
        let file = c.task_dir().join("deferred-tests.txt");
        let _ = std::fs::write(file, deferred.join("\n") + "\n");
    }
    let groups = match &n {
        crate::scope::Narrow::Targets(t) => Some(t.clone()),
        crate::scope::Narrow::Packages(_) => None,
    };
    if own_only {
        note = format!(
            "{note}; {}: only new stage/exit files changed; smoke set not added",
            suite.name
        );
    }
    Ok((s, note, groups))
}

/// The log line for impact picks the budget deferred to landing.
fn deferred_line(n: usize, budget: Duration) -> String {
    format!(
        "{n} impact-selected tests deferred to landing: over the {} min budget",
        budget.as_secs() / 60
    )
}

/// A batch suite narrowed to the union diff `base..HEAD` in `wt` (s804): its `dev_command` (and
/// `dev_build`) over the affected tests plus the smoke set, the pick a task's test step makes.
/// `Err` says why it runs whole: no `dev_command`, an empty union, or a path that reaches every
/// target (`Cargo.lock`, `Cargo.toml`, `build.rs`, `tests/support/**`, ...). The copy is marked
/// narrowed, so it records no evidence.
pub fn narrow_for_batch(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    base: &str,
) -> Result<(Suite, String), String> {
    narrow_for_batch_plus(def, suite, wt, base, &[], None).map(|(s, note, _)| (s, note))
}

/// Starts the `Err` of [`narrow_for_batch_plus`] that says the suite has nothing to run for the
/// batch: the rest of the text is the note to record.
pub const BATCH_NOT_RUN: &str = "not run: ";

/// Is every path a doc (`docs/**` or a markdown file)? An empty union counts as docs only.
pub fn docs_only(paths: &[String]) -> bool {
    paths
        .iter()
        .all(|p| p.starts_with("docs/") || p.ends_with(".md"))
}

/// Add the landing `exit` tier's suites (decision 2161) to a batch's picked suites. They choose
/// their own scripts from the diff, so the impact map does not select them; a docs-only union
/// skips them, and a name the definition lacks is left out.
pub fn add_exit_tier(
    picked: &mut Vec<String>,
    exit: &[String],
    paths: &[String],
    defined: impl Fn(&str) -> bool,
) {
    if docs_only(paths) {
        return;
    }
    for s in exit {
        if defined(s) && !picked.contains(s) {
            picked.push(s.clone());
        }
    }
}

/// [`narrow_for_batch`], running the target groups `extra` too: the red tests of a ticketed
/// red full test (s1323). A suite whose `dev_command` takes no target groups cannot run them,
/// so it runs whole. Also returns the target groups the copy runs (none for a package pick).
pub fn narrow_for_batch_plus(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    base: &str,
    extra: &[String],
    medians: Option<&std::collections::BTreeMap<String, u64>>,
) -> Result<(Suite, String, Vec<String>), String> {
    narrow_for_batch_paths(
        def,
        suite,
        wt,
        base,
        extra,
        medians,
        None,
        &mut String::new(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn narrow_for_batch_paths(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    base: &str,
    extra: &[String],
    medians: Option<&std::collections::BTreeMap<String, u64>>,
    ordinary_paths: Option<&[String]>,
    explanation: &mut String,
) -> Result<(Suite, String, Vec<String>), String> {
    let dc = suite
        .dev_command
        .as_ref()
        .ok_or_else(|| "it has no dev_command".to_string())?;
    let paths;
    let all = match ordinary_paths {
        Some(paths) => paths,
        None => {
            paths = definition_selection::paths_between(wt, base, "HEAD")
                .ok_or("the union diff could not be read")?;
            &paths
        }
    };
    if all.is_empty() {
        return Err("the union changes nothing".into());
    }
    let (paths, dropped) = split_for_suite(def, suite, all);
    let named = [
        Some(suite.command.as_str()),
        suite.build.as_deref(),
        suite.dev_command.as_deref(),
        suite.dev_build.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n");
    // A union whose only cargo-mapped paths are new stage, decision and exit files adds no smoke
    // set, and when no test reads them the suite is not run at landing (decision 2056). Red
    // tests to re-run (`extra`) keep today's behaviour.
    let own_only = extra.is_empty()
        && crate::scope::wants_tests(dc)
        && crate::scope::only_new_own_files_since(wt, Some(base), &paths);
    let mut n = match crate::scope::narrow_noted(
        wt,
        &paths,
        crate::scope::wants_tests(dc),
        !own_only,
        &named,
    ) {
        Ok((n, notes)) => {
            *explanation = notes
                .into_iter()
                .next()
                .unwrap_or_else(|| format!("{} changed file(s), {}", all.len(), n.describe()));
            n
        }
        Err(why) if own_only && why == "no test target reads what changed" => {
            return Err(format!(
                "{BATCH_NOT_RUN}{}: only new stage/exit files and client paths changed; not run at landing; the nightly full test runs it",
                suite.name
            ));
        }
        Err(why) => return Err(why),
    };
    if !extra.is_empty() {
        let crate::scope::Narrow::Targets(runs) = &mut n else {
            return Err(
                "the red tests of the last full test cannot be added to its dev_command".into(),
            );
        };
        for g in extra {
            if !runs.contains(g) {
                runs.push(g.clone());
            }
        }
    }
    // A pick whose whole-package groups cover every workspace member is the whole suite: its
    // own `command` runs the same tests in one build (decision 2086). Running whole never runs
    // fewer tests than the pick.
    let whole = crate::scope::whole_packages(&n);
    if !whole.is_empty() && crate::scope::workspace_members(wt).is_some_and(|m| m.is_subset(&whole))
    {
        return Err("the pick covers every package".into());
    }
    let mut s = suite.clone();
    s.command = crate::scope::expand(dc, &n, false);
    let (shard, split_note) = dev_shard_noted(suite, &n, medians, true);
    cap_landing_shards(&mut s, shard.is_some());
    s.dev_shard_command = shard;
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    let left = left_out_note(&dropped);
    let note = format!(
        "{}: narrowed to {} over the batch's {} changed file(s){}; the scheduled full test runs it whole",
        suite.name,
        n.describe(),
        all.len(),
        if left.is_empty() {
            String::new()
        } else {
            format!(" ({left})")
        }
    );
    let note = match split_note {
        Some(x) => format!("{note}; {x}"),
        None => note,
    };
    // Say when several whole-package groups were folded into one cargo run (decision 2086).
    let folded = match &n {
        crate::scope::Narrow::Targets(t) => {
            t.iter()
                .filter(|g| crate::scope::plain_packages(g).is_some())
                .count()
                > 1
        }
        crate::scope::Narrow::Packages(_) => false,
    };
    let note = if folded {
        format!("{note}; narrowed to {} packages in one run", whole.len())
    } else {
        note
    };
    // The target groups it runs, for the batch header's expected total (#2258).
    let groups = match n {
        crate::scope::Narrow::Targets(t) => t,
        crate::scope::Narrow::Packages(_) => vec![],
    };
    Ok((s, note, groups))
}

/// What the re-check after a split (#2262) runs of one batch-tier suite.
#[derive(Debug)]
pub enum DeltaPick {
    /// The suite narrowed to what differs, with its note and the number of test groups (or
    /// packages) it runs.
    Run(Box<Suite>, String, usize),
    /// Nothing the parked tasks changed is read by the suite's tests: it runs only the tests
    /// that were red. Says why.
    Nothing(String),
}

/// Why a [`crate::scope::narrow_against`] pick has nothing to run, as opposed to a reason to run
/// the suite whole.
fn picks_nothing(why: &str) -> bool {
    matches!(
        why,
        "no test target reads what changed" | "nothing changed that it reads"
    )
}

/// A batch-tier suite narrowed for the re-check after a split (#2262): the tests that may answer
/// differently in the worktree `wt` (the remaining tasks' union) than in the tree `tested` (the
/// red round's union, the same base and remaining heads plus the parked tasks). The pick is the
/// one [`narrow_for_batch_plus`] makes (the changed files and the measured coverage; a file the map
/// cannot place runs its target or package whole), over the files that differ between the two
/// trees and with each compared with its text in `tested`, without the smoke set: every test of
/// the red round's pick that reads none of those files answers the same. `Err` says why the
/// re-check cannot narrow and runs the batch's whole pick instead.
pub fn narrow_for_split_delta(
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    tested: &str,
    medians: Option<&std::collections::BTreeMap<String, u64>>,
) -> Result<DeltaPick, String> {
    let dc = suite
        .dev_command
        .as_ref()
        .ok_or_else(|| "it has no dev_command".to_string())?;
    let diff = git::run(wt, &["diff", "--name-only", "HEAD", tested]).map_err(|e| e.to_string())?;
    let all: Vec<String> = diff
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();
    if all.is_empty() {
        return Ok(DeltaPick::Nothing(
            "the parked tasks change nothing in the remaining tree".into(),
        ));
    }
    let (paths, _) = split_for_suite(def, suite, &all);
    if paths.is_empty() {
        return Ok(DeltaPick::Nothing(
            "the impact map sends the parked tasks' files only to other suites".into(),
        ));
    }
    let named = [
        Some(suite.command.as_str()),
        suite.build.as_deref(),
        suite.dev_command.as_deref(),
        suite.dev_build.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n");
    let n = match crate::scope::narrow_against(
        wt,
        &paths,
        crate::scope::wants_tests(dc),
        false,
        &named,
        tested,
    ) {
        Ok((n, _)) => n,
        Err(why) if picks_nothing(&why) => return Ok(DeltaPick::Nothing(why)),
        Err(why) => return Err(why),
    };
    let count = match &n {
        crate::scope::Narrow::Packages(p) => p.len(),
        crate::scope::Narrow::Targets(t) => t.len(),
    };
    let mut s = suite.clone();
    s.command = crate::scope::expand(dc, &n, false);
    let (shard, _) = dev_shard_noted(suite, &n, medians, true);
    cap_landing_shards(&mut s, shard.is_some());
    s.dev_shard_command = shard;
    if let Some(db) = &suite.dev_build {
        s.build = Some(crate::scope::expand(db, &n, true));
    }
    s.min_tests = 1;
    s.narrowed = true;
    let note = format!(
        "{}: re-check narrowed to {} over the parked tasks' {} file(s)",
        suite.name,
        n.describe(),
        all.len()
    );
    Ok(DeltaPick::Run(Box::new(s), note, count))
}

/// Whether `suite`'s run stops at its first failing test binary (a `cargo test` or `cargo
/// nextest` without `--no-fail-fast`, `project_test` standing for `{project_test}`): a red run of
/// it did not run every test it picked, so it vouches for none of the rest (#2262).
pub fn stops_at_first_failure(suite: &Suite, project_test: Option<&str>) -> bool {
    let text = [
        Some(suite.command.as_str()),
        suite.dev_command.as_deref(),
        suite.dev_shard_command.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(|c| c.replace("{project_test}", project_test.unwrap_or("")))
    .collect::<Vec<_>>()
    .join("\n");
    (text.contains("cargo test") || text.contains("cargo nextest"))
        && !text.contains("--no-fail-fast")
}

/// Where a suite's `narrow_map` is: `~/` is the home directory, else relative to the worktree.
fn narrow_map_path(wt: &Path, m: &str) -> PathBuf {
    match (m.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => wt.join(m),
    }
}

/// The old-side line numbers a `git diff -U0` touches (`@@ -a,b +c,d @@`): the lines it removes
/// or changes, and for a pure insertion the line it follows (the map is of the old side).
fn old_side_lines(diff: &str) -> Vec<u32> {
    let mut out = vec![];
    for l in diff.lines().filter(|l| l.starts_with("@@")) {
        let Some(minus) = l.split_whitespace().find(|w| w.starts_with('-')) else {
            continue;
        };
        let mut it = minus[1..].split(',');
        let start: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let count: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(1);
        if count == 0 {
            out.push(start.max(1));
        } else {
            out.extend(start..start + count);
        }
    }
    out
}

/// What the test step's note says about the coverage map: how many changed files it mapped,
/// and for each that fell back to test names, why.
fn map_note(uses: &std::collections::BTreeMap<String, mason_testing::narrow::MapUse>) -> String {
    use mason_testing::narrow::MapUse;
    let mapped = uses
        .values()
        .filter(|u| matches!(u, MapUse::Mapped(_)))
        .count();
    let fell: Vec<String> = uses
        .iter()
        .filter_map(|(p, u)| match u {
            MapUse::Fallback(why) => Some(format!("{p}: {why}")),
            _ => None,
        })
        .collect();
    if fell.is_empty() {
        format!(" by star's coverage map ({mapped} changed file(s) mapped)")
    } else {
        format!(
            " by star's coverage map ({mapped} changed file(s) mapped; {} fell back to test names: {})",
            fell.len(),
            fell.join("; ")
        )
    }
}

/// The new-file line numbers a `git diff -U0` adds or changes (`@@ -a,b +c,d @@`).
fn added_lines(diff: &str) -> Vec<u32> {
    let mut out = vec![];
    for l in diff.lines().filter(|l| l.starts_with("@@")) {
        let Some(plus) = l.split_whitespace().find(|w| w.starts_with('+')) else {
            continue;
        };
        let mut it = plus[1..].split(',');
        let start: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let count: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(1);
        out.extend(start..start + count);
    }
    out
}

/// The `CARGO_TARGET_DIR=path` a suite's commands set, when it is a plain path.
fn target_dir_hint(suite: &Suite) -> Option<PathBuf> {
    [Some(suite.command.as_str()), suite.build.as_deref()]
        .into_iter()
        .flatten()
        .flat_map(|t| t.split_whitespace())
        .find_map(|w| w.strip_prefix("CARGO_TARGET_DIR="))
        .map(|v| v.trim_matches(|c| c == '"' || c == '\''))
        .filter(|v| !v.is_empty() && !v.contains('$'))
        .map(PathBuf::from)
}

/// The plan for leaving out of a narrowed run the targets that are green on the same inputs
/// (s707), after the suite's build. `None` when the suite cannot be narrowed by target, the
/// workspace cannot be read, or the suite has known-red tests (a quarantined test is not
/// green, so nothing is reused or recorded around it).
fn reuse_plan(who: &Who, c: &Ctx, suite: &Suite, groups: &[String]) -> Option<crate::reuse::Plan> {
    let dc = suite.dev_command.as_deref()?;
    if !crate::scope::wants_tests(dc)
        || !crate::knownred::known_for(&who.d.store, &suite.name).is_empty()
    {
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
fn proven(d: &Daemon, tree: &Tree, suite: &str) -> bool {
    matches!(d.store.evidence(&tree.tree, suite), Ok(Some(_)))
}

/// A suite whose run needs `compile` and nothing else, with no build of its own: a build
/// that can run beside others of its kind (s345).
fn compile_only(def: &Definition, step: &Step, suite: &Suite) -> bool {
    let n = run_needs(def, step, suite);
    suite.build.is_none()
        && !n.exclusive
        && !n.amounts.is_empty()
        && n.amounts.keys().all(|k| k == "compile")
}

/// The exit-scripts suite to start beside the cargo suite, as it will run in this step (#1582), or
/// `None` when it is left to its turn in the loop: not selected, already settled, carried from the
/// last green step, not run in a step, narrowed to groups, built first, or already proven.
#[allow(clippy::too_many_arguments)]
fn exit_beside(
    c: &Ctx,
    tree: &Tree,
    sels: &[Sel],
    project_test: Option<&str>,
    since: Option<&Since>,
    reds: &std::collections::BTreeMap<String, Vec<String>>,
    done: &[(String, SuiteOutcome)],
    side: &std::collections::HashMap<String, SuiteRun>,
) -> Option<Suite> {
    let sel = sels.iter().find(|s| {
        s.selected
            && !s.whole
            && runs_changed_exit_scripts(&s.suite)
            && !done.iter().any(|(n, _)| *n == s.suite.name)
            && !side.contains_key(&s.suite.name)
    })?;
    let name = &sel.suite.name;
    let suite = with_project_test(&sel.suite, project_test).ok()?;
    if suite.build.is_some() || suite.rerun.is_some() || proven(&c.d, tree, name) {
        return None;
    }
    if let Some(s) = since {
        if (!s.paths.is_empty() || s.base_only > 0)
            && since_keeps_green(&c.def, &sel.suite, &s.paths, reds.contains_key(name))
        {
            return None;
        }
    }
    let suite = match narrow_step(c, &suite, since, reds.get(name), false, None) {
        StepNarrow::Whole => suite,
        StepNarrow::Run(narrowed, _, None) => *narrowed,
        StepNarrow::Run(_, _, Some(_)) | StepNarrow::NotRun(_) => return None,
    };
    Some(suite)
}

/// The exit-scripts run that goes beside the cargo suite: its own lease, `MASON_TESTS_ALREADY_RAN`
/// from the start (the step is green only if the cargo suite is too), and the cargo-only scripts
/// deferred to the cargo run (#1582).
fn run_exit_beside(
    cargo_whole: bool,
    c: &Ctx,
    who: &Who,
    lock: &crate::daemon::RepoLock,
    suite: &Suite,
    tree: &Tree,
) -> SuiteRun {
    let needs = run_needs(&c.def, &c.step, suite);
    let covered_needs = needs.amounts.clone();
    let mut who = who.clone();
    who.env = held_env(c, &needs);
    // Only a whole cargo run beside answers for the scripts' own cargo lines (#2374).
    if cargo_whole {
        who.env.push((TESTS_ALREADY_RAN_ENV.into(), "1".into()));
    }
    who.env.push((CARGO_ONLY_DEFER_ENV.into(), "1".into()));
    let check = who.check(&suite.name);
    let lease = match check() {
        Stop::Gone => return SuiteRun::Gone,
        Stop::Skipped => None,
        Stop::No => {
            let wanted = || check() == Stop::No;
            let expected = estimate(&who, &suite.name, "run");
            let wait_from = now_ms();
            let got = crate::jobs::acquire_needs_expecting(
                c,
                needs,
                &wanted,
                true,
                expected,
                Some(suite),
            );
            note_phase(&who, &suite.name, "wait", wait_from, now_ms(), None);
            match got {
                Ok(l) => Some(l),
                Err(_) if check() == Stop::Skipped => None,
                Err(_) => return SuiteRun::Gone,
            }
        }
    };
    who.cover.giver = lease.as_ref().map(|l| l.giver());
    who.cover.runners = lease.as_ref().and_then(|l| l.granted_runners());
    who.cover.covered = lease
        .as_ref()
        .is_some_and(|l| l.shortfall(&covered_needs).is_empty());
    let ran = run_suite(
        &who,
        &c.project.path,
        lock,
        &c.def,
        suite,
        &c.wt,
        tree,
        &mut |_| {},
    );
    if lease.is_some() {
        drop(lease);
        c.d.admit();
    }
    ran
}

/// Run `suites` side by side, each in its own thread on its own lease, as [`lease_suite`]
/// and the step's loop would one at a time. The broker decides how many run at once.
fn run_side_by_side(
    c: &Ctx,
    who: &Who,
    lock: &crate::daemon::RepoLock,
    suites: &[Suite],
    tree: &Tree,
) -> std::collections::HashMap<String, SuiteRun> {
    std::thread::scope(|sc| {
        let runs: Vec<_> = suites
            .iter()
            .map(|suite| {
                sc.spawn(move || {
                    let needs = run_needs(&c.def, &c.step, suite);
                    let mut who = who.clone();
                    who.env = held_env(c, &needs);
                    let check = who.check(&suite.name);
                    // A skipped suite holds nothing: `run_suite` sees the skip before it runs.
                    // Nor does one already green for this tree: `run_suite` reuses it (s380).
                    let lease = match check() {
                        Stop::Gone => return (suite.name.clone(), SuiteRun::Gone),
                        Stop::Skipped => None,
                        Stop::No if proven(&c.d, tree, &suite.name) => None,
                        Stop::No => {
                            let wanted = || check() == Stop::No;
                            let expected = estimate(&who, &suite.name, "run");
                            let wait_from = now_ms();
                            let got = crate::jobs::acquire_needs_expecting(
                                c,
                                needs,
                                &wanted,
                                true,
                                expected,
                                Some(suite),
                            );
                            note_phase(&who, &suite.name, "wait", wait_from, now_ms(), None);
                            match got {
                                Ok(l) => Some(l),
                                Err(_) if check() == Stop::Skipped => None,
                                Err(_) => return (suite.name.clone(), SuiteRun::Gone),
                            }
                        }
                    };
                    who.cover.giver = lease.as_ref().map(|l| l.giver());
                    who.cover.runners = lease.as_ref().and_then(|l| l.granted_runners());
                    let ran = run_suite(
                        &who,
                        &c.project.path,
                        lock,
                        &c.def,
                        suite,
                        &c.wt,
                        tree,
                        &mut |_| {},
                    );
                    if lease.is_some() {
                        drop(lease);
                        c.d.admit();
                    }
                    (suite.name.clone(), ran)
                })
            })
            .collect();
        runs.into_iter().filter_map(|h| h.join().ok()).collect()
    })
}

fn held_env(c: &Ctx, held: &Needs) -> Vec<(String, String)> {
    let mut env = crate::jobs::step_env_pairs(c);
    for (k, v) in env.iter_mut() {
        if k == "MASON_HELD" {
            *v = crate::jobs::held_needs_text(held);
        }
    }
    env
}

/// How often a suite that is red only for want of the network is run again.
const NETWORK_RERUNS: usize = 2;

/// How many times a suite is run again when the run of its failing tests at the base did not
/// finish (#2390). The line of a `SuiteRun::Network` that starts with the mark is that case.
const BASE_UNKNOWN_RERUNS: usize = 2;
const BASE_UNKNOWN_MARK: &str = "base unknown: ";

/// The line of a `SuiteRun::Network` (or `Built::Network`) that is "no result (infrastructure)":
/// the command could not be run or collected, which says nothing about the change (#2927).
const INFRA_MARK: &str = "infrastructure: ";
/// Like [`INFRA_MARK`], for a build that met an environmental failure: `run_build` waits.
const ENV_BUILD_MARK: &str = "infrastructure: environment: ";

/// What an error of a hosted run is.
#[derive(Debug, PartialEq, Eq)]
enum HostErr {
    /// The daemon is stopping, or the controller detached: the task did not go away, the run
    /// is taken up again by the next daemon.
    Gone,
    /// No runner, or GitHub is down: wait, charged to no task.
    Env(String),
    /// Outside the code and not to be mended by waiting here: no result.
    Infra(String),
}

fn host_error(shutting_down: bool, e: &str) -> HostErr {
    if shutting_down || e.contains("Detached") || e.contains("the daemon is stopping") {
        return HostErr::Gone;
    }
    match crate::remote::environmental(e) {
        Some(w) => HostErr::Env(w.to_string()),
        None => HostErr::Infra(e.to_string()),
    }
}

/// Whether an environmental wait that began at `since` (ms) has lasted `bound` by `now` (ms).
fn env_wait_over(since: Option<u64>, now: u64, bound: Duration) -> bool {
    since.is_some_and(|s| now.saturating_sub(s) >= bound.as_millis() as u64)
}

fn infra_run(why: &str, feedback: String) -> SuiteRun {
    SuiteRun::Network {
        line: format!("{INFRA_MARK}{why}"),
        feedback,
    }
}

/// The log line that makes a red the network's: the command ran to its own end, failed, no
/// test is reported failing, and the end of its log says the network was not there.
fn network_red(failures: &[String], results: &Results, ran: &Ran, output: &str) -> Option<String> {
    let proves_nothing = failures.is_empty()
        && results.failed_names().is_empty()
        && !ran.timed_out
        && ran.stalled.is_none()
        && (ran.code != 0 || ran.signal != 0);
    proves_nothing
        .then(|| crate::net::log_failure(output))
        .flatten()
}

/// The network's line when a run that failed on its own says (by cargo's, git's or ssh's own
/// error in its output, wherever the run happened or was judged) that the network was not there, whatever tests it names failing.
fn network_failed_run(ran: &Ran, output: &str) -> Option<String> {
    (!ran.timed_out && ran.stalled.is_none())
        .then(|| crate::net::tool_failure(output))
        .flatten()
}

/// Note a network red. `true`: it was waited for and the command is to run again.
fn network_again(who: &Who, suite: &str, seen: &mut usize, line: &str) -> bool {
    let d = &who.d;
    d.net.note(now_ms(), who.task.map_or(0, |t| t.0 .0));
    if *seen >= NETWORK_RERUNS {
        return false;
    }
    *seen += 1;
    tracing::warn!(%suite, %line, "red for want of the network: running it again");
    if let Some(run) = who.run() {
        let note = format!(
            "{suite}: the network failed ({line}); running it again ({seen} of {NETWORK_RERUNS})"
        );
        d.progress_report(run, |p, now| p.set_message(&note, now));
    }
    std::thread::sleep(d.cfg.network_rerun);
    true
}

/// A suite's build, in a worktree, under a step host. Green is exit status 0. A build that
/// fails for want of the network is run again, as a suite is (#1185).
fn run_build(who: &Who, suite: &Suite, build: &str, n: usize, cwd: &Path) -> Built {
    let mut seen = 0;
    let mut tries = 0u32;
    let mut waiting_since: Option<u64> = None;
    loop {
        let id = match (seen, tries) {
            (0, 0) => format!("{}-b{n}-{}", who.id_prefix, suite.name),
            (k, 0) => format!("{}-b{n}n{k}-{}", who.id_prefix, suite.name),
            (k, t) => format!("{}-b{n}n{k}e{t}-{}", who.id_prefix, suite.name),
        };
        match run_build_once(who, suite, build, id, cwd) {
            // An environmental failure waits as the suite loop does, up to `env_wait`.
            Built::Network { line, feedback } if line.starts_with(ENV_BUILD_MARK) => {
                let since = *waiting_since.get_or_insert_with(now_ms);
                if env_wait_over(Some(since), now_ms(), who.d.cfg.env_wait) {
                    return Built::Network {
                        line: line.replacen(ENV_BUILD_MARK, INFRA_MARK, 1),
                        feedback,
                    };
                }
                tracing::warn!(suite = %suite.name, %line, "environmental failure in the build: waiting");
                tries += 1;
                std::thread::sleep(who.d.cfg.env_retry);
            }
            Built::Network { line, feedback } if line.starts_with(INFRA_MARK) => {
                return Built::Network { line, feedback };
            }
            Built::Network { line, feedback } => {
                if !network_again(who, &suite.name, &mut seen, &line) {
                    return Built::Network { line, feedback };
                }
            }
            done => return done,
        }
    }
}

fn run_build_once(who: &Who, suite: &Suite, build: &str, id: String, cwd: &Path) -> Built {
    let limit = suite.timeout.unwrap_or(Duration::from_secs(1800));
    // Object sets of older crate hashes pile up in a build directory (#476). Every directory a
    // build runs in is prepared: a task's, a landing slot's, `wt`'s (#556).
    if let Some(p) = who.project_cfg() {
        crate::taskcache::prepare_for_build(&who.d, &p, cwd, now_ms());
        if let Some((task, _)) = who.task {
            crate::taskcache::prune_task_objects(&who.d, &p, task.0, now_ms());
        }
    }
    let counting = crate::buildfeed::Building::of(&suite.name);
    let ran = match run_hosted(
        &who.d,
        &who.project,
        &id,
        build,
        cwd,
        limit,
        &who.log_dir,
        who.check(&suite.name),
        who.run(),
        None,
        who.thresholds(),
        who.env.clone(),
        None,
        &who.cover,
    ) {
        Ok(r) => r,
        Err(e) => {
            return match host_error(who.d.is_shutting_down(), &e) {
                HostErr::Gone => Built::Gone,
                HostErr::Env(w) => Built::Network {
                    line: format!("{ENV_BUILD_MARK}{w}"),
                    feedback: w,
                },
                HostErr::Infra(w) => Built::Network {
                    line: format!("{INFRA_MARK}{w}"),
                    feedback: format!("Building `{}` could not run: {w}", suite.name),
                },
            }
        }
    };
    drop(counting);
    record_time(who, &suite.name, "build", &ran);
    match ran.stop {
        Stop::Gone => return Built::Gone,
        // A skip is the suite's own run to notice; nothing was built, nothing is blamed.
        Stop::Skipped => return Built::Ok,
        Stop::No => {}
    }
    if ran.timed_out {
        return Built::Red(format!(
            "Building `{}` did not finish within {} s and was stopped. Last output:\n{}",
            suite.name,
            limit.as_secs(),
            tail(&ran.output, 40)
        ));
    }
    if ran.code != 0 || ran.signal != 0 {
        let feedback = format!(
            "Building `{}` failed (`{build}`). Last output:\n{}",
            suite.name,
            tail(&ran.output, 40)
        );
        return match crate::net::log_failure(&ran.output) {
            Some(line) => Built::Network { line, feedback },
            None => Built::Red(feedback),
        };
    }
    // Display only: keep how many units this build compiled, for the usual figure.
    if let Some(run) = who.run() {
        who.d.progress_build_done(run, &suite.name);
    }
    Built::Ok
}

mod base_red;

/// The test step. A suite that is red in a way the base has too (s246) makes the task wait; once
/// the base is green and folded in, the step runs again from the start.
pub fn run(c: &Ctx) {
    // A takeover now would cut this step mid-suite (#1082).
    let _mid_suite = crate::update_plan::test_step_started();
    let again = std::cell::Cell::new(false);
    let mut pass = 0u32;
    loop {
        run_once(c, &again, pass);
        if !again.replace(false) {
            return;
        }
        pass += 1;
    }
}

/// `pass` counts the runs of the step in this job: each one names its commands apart, so a host
/// that finished the first pass's command is not mistaken for this pass's.
fn run_once(c: &Ctx, again: &std::cell::Cell<bool>, pass: u32) {
    // As for a test command: test what would land, with the base folded in.
    match crate::jobs::prepare_for(c, pass == 0) {
        Ok(None) => {}
        Ok(Some(files)) => {
            let base = c.project.base_ref();
            return c.conflict(
                format!(
                    "the branch conflicts with {base} in: {}",
                    files.replace('\n', ", ")
                ),
                crate::jobs::conflict_note(&base, &files),
            );
        }
        Err(why) => return c.fail(why),
    }
    let d = &c.d;
    let log_dir = c.task_dir().join(format!("suites-r{}", c.run.0));
    let mut who = Who {
        d: d.clone(),
        task: Some((c.task, c.run)),
        step: c.step.name.clone(),
        project: c.project.id.clone(),
        log_dir: log_dir.clone(),
        id_prefix: if pass == 0 {
            format!("t{}r{}", c.task.0, c.run.0)
        } else {
            format!("t{}r{}p{pass}", c.task.0, c.run.0)
        },
        sink: None,
        env: vec![],
        trust_base: true,
        fresh: false,
        candidate: false,
        members: Members::default(),
        reuse: None,
        fail_first: false,
        stop: None,
        own_files: vec![],
        cover: Cover::default(),
    };
    let head = |rev: &str| git::run(&c.wt, &["rev-parse", rev]).map(|s| s.trim().to_string());
    let (Ok(tree_hash), Ok(head_sha)) = (head("HEAD^{tree}"), head("HEAD")) else {
        return c.fail("cannot read the change's tree");
    };
    let base_ref = c.project.base_ref();
    let base = git::run(&c.wt, &["merge-base", &base_ref, &head_sha])
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| base_ref.clone());
    let tree = Tree {
        tree: tree_hash,
        base: base.clone(),
    };
    who.own_files = git::run(&c.wt, &["diff", "--name-only", &format!("{base}..HEAD")])
        .map(|o| o.lines().map(str::to_string).collect())
        .unwrap_or_default();
    let lock = d.repo_lock(c.project_id);

    let impact = task_impact(c, &head_sha);
    let mut sels = task_plan(c, &impact);
    // A suite red for this task in its last landing runs again, even where narrowing would
    // leave it out.
    crate::batch_jobs::force_red_suites(
        &mut sels,
        &d.store.task_step_reds(c.task.0).unwrap_or_default(),
    );
    // One sub-count per selected suite, each with the total it is expected to reach.
    let subs: Vec<SubProgress> = sels
        .iter()
        .filter(|s| s.selected)
        .map(|s| SubProgress {
            name: s.suite.name.clone(),
            unit: "tests".into(),
            done: Figure::counted(0),
            total: expected_total(d, &c.project.id, &s.suite, &base),
            ..SubProgress::default()
        })
        .collect();
    d.progress_report(c.run, |p, now| {
        // After a restart the stored record already has the finished suites' counts.
        for s in subs {
            if !p.subs.iter().any(|o| o.name == s.name) {
                p.subs.push(s);
            }
        }
        crate::progress::rollup(p);
        p.updated_at_ms = now;
        Change::Urgent
    });
    let mut outcomes: Vec<(String, SuiteOutcome)> = vec![];
    // Set once the cargo suite ended `Proven` from a run that was not narrowed (#2374).
    let mut cargo_whole = false;
    let mut notes: Vec<String> = impact.note().into_iter().collect();
    if let Some(note) = notes.first() {
        let _ = std::fs::write(c.task_dir().join("test-notes.txt"), note);
    }
    // Why, for every suite that did not simply pass: the closing note says it.
    let mut details = notes.clone();
    let mut head_results: Vec<(Suite, Results)> = vec![];
    // The reuse plans of the suites that ran: a flaky new test marks its targets red (s707).
    let mut reuse_plans: ReusePlans = Default::default();
    let mut waited = false;
    let mut on_wait = |why: Option<String>| match why {
        Some(w) if !waited => {
            waited = c.emit(EventKind::WaitStarted {
                task: c.task,
                on: w,
                class: Some("environment".into()),
            });
        }
        Some(_) => {}
        None => {
            if waited {
                c.emit(EventKind::WaitEnded { task: c.task });
                waited = false;
            }
        }
    };

    // A suite that builds first queues phase by phase: its build holds one `compile` slot and
    // gives it back, then its run holds the rest. The step then holds nothing between suites.
    // So does a step with a suite that needs the whole machine (s340): only that suite's run
    // holds `exclusive`; and one with two or more suites that only build (s345), which run
    // side by side below. Base-red checks still go with builds, as before.
    let builds = sels.iter().any(|s| s.selected && s.suite.build.is_some());
    let chosen: Vec<Suite> = sels
        .iter()
        .filter(|s| s.selected)
        .map(|s| s.suite.clone())
        .collect();
    let per_suite = impact.changed_definition() || queues_per_suite(&c.def, &c.step, &chosen);
    if per_suite {
        c.release_lease();
    }
    if !per_suite {
        // The step holds one lease for all its suites (see `jobs::acquire`).
        let mut needs = needs_of(&c.step.uses, None);
        let more = needs_for_plan(c, &chosen);
        needs.exclusive |= more.exclusive;
        for (k, v) in more.amounts {
            let have = needs.amounts.entry(k).or_insert(0);
            *have = (*have).max(v);
        }
        who.env = held_env(c, &needs);
    }
    let project_test =
        crate::jobs::test_commands(d, &c.def, c.project_id, Some(c.task)).map(|t| t.test);
    let mut built: Vec<String> = vec![];
    // A restarted daemon finds the wait it was in: no second run of the suite to learn the same.
    if builds {
        if let Ok(Some(w)) = d.store.base_red(c.task.0) {
            let suite = sels
                .iter()
                .find(|s| s.suite.name == w.suite && !s.candidate)
                .and_then(|s| with_project_test(&s.suite, project_test.as_deref()).ok());
            match (suite, RedKind::parse(&w.kind)) {
                (Some(suite), Some(kind)) => {
                    let fe = w.first_error.clone();
                    match base_red::gate(c, &who, &lock, &suite, &tree.base, kind, &fe, "", Some(w))
                    {
                        base_red::Gate::Cleared => {
                            again.set(true);
                            return;
                        }
                        base_red::Gate::Gone => return,
                        base_red::Gate::NotBase | base_red::Gate::Skipped => {}
                    }
                }
                _ => {
                    let _ = d.store.clear_base_red(c.task.0);
                }
            }
        }
    }
    // Suites whose run needs nothing but `compile` (star's `build-*`) run side by side first,
    // each on its own lease (s345): as many at once as the broker grants `compile` slots. The
    // loop below then takes their results in order, so reds, debts and notes are as before.
    let mut side: std::collections::HashMap<String, SuiteRun> = Default::default();
    if per_suite {
        let builds_only: Vec<Suite> = sels
            .iter()
            .filter(|s| s.selected && !s.whole)
            .filter_map(|s| with_project_test(&s.suite, project_test.as_deref()).ok())
            .filter(|s| compile_only(&c.def, &c.step, s))
            .collect();
        if builds_only.len() > 1 {
            side = run_side_by_side(c, &who, &lock, &builds_only, &tree);
        }
    }
    // From the second test step on: what changed since the last green one, and the suites that
    // were red since (#1289). The first test step has neither and runs as before.
    let since = since_last_green(c, &tree.tree);
    let since_impact = since.as_ref().map(|s| {
        Impact::between(
            &c.wt,
            Some(s.paths.clone()),
            &s.tree,
            &tree.tree,
            &d.caps_for(&c.project),
        )
    });
    let reds: std::collections::BTreeMap<String, Vec<String>> = d
        .store
        .task_step_reds(c.task.0)
        .unwrap_or_default()
        .into_iter()
        .collect();
    // What the submit gate proved on this very tree (#1670): the same suites with the same
    // commands, so the step has nothing new to prove for them.
    let gate_greens = crate::greenreuse::load(&c.task_dir());
    for sel in &sels {
        who.fresh = sel.whole;
        who.candidate = sel.candidate;
        who.trust_base = !sel.candidate;
        let name = sel.suite.name.clone();
        if !sel.selected {
            notes.push(format!("{name}: not run, {}", sel.why));
            outcomes.push((name, SuiteOutcome::NotSelected));
            continue;
        }
        let suite = match with_project_test(&sel.suite, project_test.as_deref()) {
            Ok(s) => s,
            Err(why) => return c.fail(why),
        };
        if let Some(g) = (!sel.whole)
            .then(|| crate::greenreuse::gate_green(&gate_greens, &name, &tree.tree))
            .flatten()
        {
            let note = crate::greenreuse::gate_line(&name, g);
            details.push(note.clone());
            notes.push(note);
            d.progress_sub(c.run, &name, None, forget_whole_total);
            outcomes.push((name, SuiteOutcome::Reused));
            continue;
        }
        if let Some(s) = since.as_ref().filter(|_| !sel.whole) {
            // An identical tree is left to the exact-tree reuse below (#677).
            if (!s.paths.is_empty() || s.base_only > 0)
                && !reds.contains_key(&name)
                && since_impact
                    .as_ref()
                    .is_some_and(|impact| impact_leaves_alone(&c.def, &sel.suite, impact))
            {
                let note = format!(
                    "{name}: green, carried from the last green test step (step run #{}); nothing changed since touches it ({} paths changed by the task, {} base-only left to landing)",
                    s.run,
                    s.paths.len(),
                    s.base_only
                );
                details.push(note.clone());
                notes.push(note);
                d.progress_sub(c.run, &name, None, forget_whole_total);
                outcomes.push((name, SuiteOutcome::Reused));
                continue;
            }
        }
        if let Some(s) = since.as_ref().filter(|s| s.base_only > 0) {
            let note = format!(
                "{name}: {} paths changed by the task since step run #{}; {} base-only paths left to landing",
                s.paths.len(),
                s.run,
                s.base_only
            );
            details.push(note.clone());
            notes.push(note);
        }
        // The last round before the task fails runs in one go, as every round did before
        // (s1462).
        let fail_first = !sel.whole && suite.rerun.is_some() && !crate::exhausted::is_last_round(c);
        let own_reds: &[String] = reds.get(&name).map_or(&[], Vec::as_slice);
        // Reds run by name first: they are not left to a reused target or the small lane.
        let reds_first = fail_first && reds_fit_first_phase(own_reds);
        // Only the tests this change needs, when the suite says how (s386). The landing batch
        // runs it whole.
        let red_names = reds.get(&name);
        let whole_suite = suite.clone();
        let pick = if sel.whole {
            StepNarrow::Whole
        } else {
            let paths = since_impact.as_ref().unwrap_or(&impact);
            let ordinary = paths
                .change()
                .filter(|_| !paths.whole(&name))
                .and(paths.paths.as_deref());
            narrow_step(c, &suite, since.as_ref(), red_names, fail_first, ordinary)
        };
        let (suite, groups) = match pick {
            StepNarrow::Run(narrowed, note, groups) => {
                // Said in the closing note too: a narrowed green is not the whole suite's.
                details.push(note.clone());
                notes.push(note);
                // The stored total is the whole suite's size: wrong for a narrowed pick.
                d.progress_sub(c.run, &name, None, forget_whole_total);
                (*narrowed, groups)
            }
            StepNarrow::NotRun(note) => {
                // It runs whole at landing: the step has nothing to prove, and says so.
                details.push(note.clone());
                notes.push(note);
                d.progress_sub(c.run, &name, None, forget_whole_total);
                outcomes.push((name, SuiteOutcome::NotSelected));
                continue;
            }
            StepNarrow::Whole => {
                if let Some(b) = crate::blamed_whole::batch_of(&c.task_dir(), &name) {
                    let note = crate::blamed_whole::note(&name, b);
                    details.push(note.clone());
                    notes.push(note);
                }
                (suite, None)
            }
        };
        // A narrowed run of short targets takes the small lane; a whole run never does (s649).
        let small = groups
            .as_deref()
            .filter(|_| !reds_first)
            .and_then(|g| small_run(&who, c, &suite, g));
        let cargo_passes = || {
            cargo_only_passed(
                head_results
                    .iter()
                    .filter(|(s, _)| s.name == CARGO_SUITE)
                    .flat_map(|(_, r)| r.cases.iter())
                    .filter(|c| c.status == mason_testing::Status::Pass)
                    .map(|c| c.name.as_str()),
            )
        };
        // An exit-scripts run that went beside the cargo suite is settled against its result.
        let mut follow_up: Option<FollowUp> = None;
        let ran_beside = match side.remove(&name) {
            Some(r) if runs_changed_exit_scripts(&suite) => {
                match settle_beside_keep(r, &cargo_passes()) {
                    Ok(r) => {
                        record_settled(&who, &c.def, &suite, &tree, &r);
                        Some(r)
                    }
                    // Run after the cargo suite instead: it answers what it passed, and only
                    // what is left runs here (#1962); the first run's passes are kept.
                    Err((first, unpassed)) => {
                        let note = format!(
                            "{name}: run again after {CARGO_SUITE}, which did not answer: {}",
                            unpassed.join(", ")
                        );
                        details.push(note.clone());
                        notes.push(note);
                        if let SuiteRun::Done {
                            results: Some(res), ..
                        } = first
                        {
                            let left = exit_left(&res, &unpassed);
                            let note = follow_up_note(&name, &left);
                            details.push(note.clone());
                            notes.push(note);
                            follow_up = Some(FollowUp { first: res, left });
                        }
                        None
                    }
                }
            }
            r => r,
        };
        let mut suite = suite;
        if let Some(f) = &follow_up {
            suite.command = exit_only_command(&suite.command, &f.left.ids);
            suite.shard_command = suite
                .shard_command
                .as_deref()
                .map(|sc| exit_only_command(sc, &f.left.ids));
            suite.narrowed = true;
        }
        let mut reused_whole: Option<usize> = None;
        if per_suite && ran_beside.is_none() {
            c.release_lease();
            let reused = !sel.whole && proven(d, &tree, &suite.name);
            if let Some(b) = suite
                .build
                .as_ref()
                .filter(|b| !reused && !built.contains(b))
                // On GitHub or a node the build is the first part of the suite's own command.
                .filter(|_| {
                    !crate::place::place_of(d, &c.project.id, Some(c.task.0), &suite, "suite")
                        .is_off_machine()
                })
            {
                let needs = needs_of(&crate::jobs::build_uses(), None);
                who.env = held_env(c, &needs);
                let wait_from = now_ms();
                let leased = lease_suite(
                    c,
                    needs,
                    &who.check(&name),
                    estimate(&who, &name, "build"),
                    None,
                    &suite,
                    batch_project(&who),
                );
                let build_from = now_ms();
                note_phase(&who, &name, "wait", wait_from, build_from, None);
                match leased {
                    Leased::Gone => return,
                    // Nothing is built; the suite's run below reports the skip.
                    Leased::Skipped => {}
                    Leased::Got => {
                        let ran = run_build(&who, &suite, b, built.len(), &c.wt);
                        note_phase(&who, &name, "build", build_from, now_ms(), None);
                        c.release_lease();
                        match ran {
                            Built::Gone => return,
                            Built::Red(feedback) => {
                                let err = basered::first_error(base_red::output_of(&feedback));
                                match if sel.candidate {
                                    base_red::Gate::NotBase
                                } else {
                                    base_red::gate(
                                        c,
                                        &who,
                                        &lock,
                                        &suite,
                                        &tree.base,
                                        RedKind::Build,
                                        &err,
                                        base_red::output_of(&feedback),
                                        None,
                                    )
                                } {
                                    base_red::Gate::Cleared => {
                                        again.set(true);
                                        return;
                                    }
                                    base_red::Gate::Gone => return,
                                    base_red::Gate::Skipped => {
                                        let _ = record_skip_debt(d, c, &name);
                                        notes.push(format!("{name}: skipped by force"));
                                        outcomes.push((name, SuiteOutcome::Skipped));
                                        continue;
                                    }
                                    base_red::Gate::NotBase => {}
                                }
                                let _ = d.store.put_task_step_red(c.task.0, &name, &[]);
                                outcomes.push((name.clone(), SuiteOutcome::Failed));
                                let (v, note) = closing(&outcomes);
                                let _ = d.store.set_closing(c.task.0, v.name(), &note, now_ms());
                                let reason = format!("the build of suite `{name}` is red");
                                return c.conclude(Outcome::Red, reason, Some(feedback));
                            }
                            Built::Network { line, feedback } => {
                                let _ = std::fs::write(
                                    c.task_dir().join("network-failure.txt"),
                                    feedback,
                                );
                                return c.fail(network_reason(&name, &line));
                            }
                            Built::Ok => built.push(b.clone()),
                        }
                    }
                }
            }
            // A target green on exactly these inputs is left out of the run (s707).
            who.reuse = None;
            let reusable = reused_whole.is_none() && !reds_first;
            if let (Some(g), true) = (groups.as_deref(), reusable) {
                if let Some(plan) = reuse_plan(&who, c, &suite, g) {
                    if let Some(note) = plan.note() {
                        details.push(note.clone());
                        notes.push(note);
                    }
                    if plan.all_reused() {
                        reused_whole = Some(plan.reused.len());
                    } else if !plan.reused.is_empty() {
                        // Targets left out of the run are green already: which of the picked
                        // tests still run is not known, so the selection check does not apply.
                        suite.selected_tests.clear();
                        if let Some(dc) = suite.dev_command.as_deref() {
                            suite.command = crate::scope::expand(
                                dc,
                                &crate::scope::Narrow::Targets(plan.groups.clone()),
                                false,
                            );
                        }
                    }
                    who.reuse = Some(Arc::new(plan));
                }
            }
            let mut needs = run_needs(&c.def, &c.step, &suite);
            let mut label = None;
            if let Some(ms) = small {
                let before = needs.amounts.clone();
                needs.amounts = crate::jobs::small_lane(&c.def, needs.amounts);
                if needs.amounts != before {
                    let l = crate::targettimes::label(ms);
                    notes.push(format!(
                        "{name}: {l}: queued for {}",
                        crate::jobs::TEST_SMALL
                    ));
                    label = Some(l);
                }
            }
            who.env = held_env(c, &needs);
            // A skipped suite holds nothing: `run_suite` sees the skip before it runs. Nor does
            // one already green for this exact tree, which `run_suite` reuses without running
            // (s380): it must not wait in the queue to learn that.
            if (sel.whole || !proven(d, &tree, &name)) && reused_whole.is_none() {
                let wait_from = now_ms();
                let leased = lease_suite(
                    c,
                    needs,
                    &who.check(&name),
                    estimate(&who, &name, "run"),
                    label.as_deref(),
                    &suite,
                    batch_project(&who),
                );
                note_phase(&who, &name, "wait", wait_from, now_ms(), None);
                if let Leased::Gone = leased {
                    return;
                }
            }
        }
        {
            let held = c.lease.lock().unwrap_or_else(|e| e.into_inner());
            who.cover.giver = held.as_ref().map(|l| l.giver());
            who.cover.runners = held.as_ref().and_then(|l| l.granted_runners());
            // A step lease that holds the suite's needs covers a fallback run here: it must not
            // queue for the same slots again (#2163).
            let wanted = run_needs(&c.def, &c.step, &suite);
            who.cover.covered = held
                .as_ref()
                .is_some_and(|l| l.shortfall(&wanted.amounts).is_empty());
        }
        // The exit scripts leave out the cargo parts that this step's cargo suite ran (#1291).
        // The cargo suite itself also runs the cargo-only scripts' lines when exit scripts run
        // beside it, and the exit scripts are told which of them passed (#1281).
        let covered;
        let after_cargo = !sel.whole
            && runs_changed_exit_scripts(&suite)
            && cargo_suite_ran(&outcomes, cargo_whole);
        // The cargo-only extras follow the exit suite's own list (decision 1762): those of the
        // scripts that run, and none when none run. `None`: the exit suite keeps its selection.
        let exit_list: Option<Vec<String>> = (suite.name == CARGO_SUITE)
            .then(|| {
                sels.iter()
                    .find(|s| s.selected && !s.whole && runs_changed_exit_scripts(&s.suite))
                    .map(|s| &s.suite)
            })
            .flatten()
            .and_then(|ex| {
                let named = ex.command.starts_with("MASON_EXIT_ONLY=");
                (!named)
                    .then(|| test_step_exit_scripts(c, reds.get(&ex.name)))
                    .flatten()
            });
        let feeds_scripts = !sel.whole
            && suite.name == CARGO_SUITE
            && sels
                .iter()
                .any(|s| s.selected && !s.whole && runs_changed_exit_scripts(&s.suite))
            && exit_list.as_ref().is_none_or(|l| !l.is_empty());
        let runner = if after_cargo || feeds_scripts {
            let mut w = who.clone();
            if after_cargo {
                w.env.push((TESTS_ALREADY_RAN_ENV.into(), "1".into()));
                let passed = cargo_only_passed(
                    head_results
                        .iter()
                        .filter(|(s, _)| s.name == CARGO_SUITE)
                        .flat_map(|(_, r)| r.cases.iter())
                        .filter(|c| c.status == mason_testing::Status::Pass)
                        .map(|c| c.name.as_str()),
                );
                if !passed.is_empty() {
                    w.env.push((CARGO_ONLY_PASSED_ENV.into(), passed.join(" ")));
                }
            }
            if feeds_scripts {
                w.env.push((CARGO_ONLY_EXTRAS_ENV.into(), "1".into()));
            }
            covered = w;
            &covered
        } else {
            &who
        };
        let with_scripts;
        let run_suite_def = if feeds_scripts {
            let mut s2 = suite.clone();
            let only = exit_list.as_ref().map(|l| l.join(" "));
            s2.command = with_cargo_only_for(&suite.command, only.as_deref());
            with_scripts = s2;
            &with_scripts
        } else {
            &suite
        };
        let runs_here = ran_beside.is_none() && reused_whole.is_none();
        let first = (fail_first && runs_here && !proven(d, &tree, &name))
            .then(|| {
                let known: Vec<String> = crate::knownred::known_for(&d.store, &name)
                    .into_iter()
                    .map(|k| k.test)
                    .collect();
                let history = fail_history(&d.store, &name, now_ms());
                first_phase(&suite, groups.as_deref(), own_reds, &history, &known)
            })
            .flatten();
        let round_started = std::time::Instant::now();
        let mut whole_again = false;
        let mut first_ms = None;
        let mut red_first = false;
        let ran = match ran_beside {
            Some(r) => r,
            None if reused_whole.is_some() => SuiteRun::Done {
                outcome: SuiteOutcome::Reused,
                results: None,
                notes: vec![],
            },
            None => {
                // Exit scripts start now, on their own lease, while the cargo suite runs (#1582).
                let beside = (!sel.whole
                    && suite.name == CARGO_SUITE
                    && per_suite
                    && !proven(d, &tree, &name))
                .then(|| {
                    exit_beside(
                        c,
                        &tree,
                        &sels,
                        project_test.as_deref(),
                        since.as_ref(),
                        &reds,
                        &outcomes,
                        &side,
                    )
                })
                .flatten();
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let mut run_cargo = || {
                    run_phases(first.as_ref(), &mut |part| {
                        let own;
                        let (as_who, part_suite) = match part {
                            Some(p1) => {
                                // Its own run ids, so neither phase takes the other's for its own.
                                let mut w = who.clone();
                                w.id_prefix.push('f');
                                w.fail_first = true;
                                own = w;
                                (&own, p1)
                            }
                            None => (runner, run_suite_def),
                        };
                        run_suite(
                            as_who,
                            &c.project.path,
                            &lock,
                            &c.def,
                            part_suite,
                            &c.wt,
                            &tree,
                            &mut on_wait,
                        )
                    })
                };
                let phased = match beside {
                    Some(es) => {
                        let (phased, exit_run) = run_beside(
                            &stop,
                            run_cargo,
                            |p| !matches!(p.ran, SuiteRun::Done { .. }),
                            || {
                                let mut w = who.clone();
                                w.stop = Some(stop.clone());
                                run_exit_beside(!suite.narrowed, c, &w, &lock, &es, &tree)
                            },
                        );
                        side.insert(es.name.clone(), exit_run);
                        phased
                    }
                    None => run_cargo(),
                };
                first_ms = phased.first_ms;
                red_first = phased.red_first;
                details.extend(phased.notes.iter().cloned());
                notes.extend(phased.notes);
                let mut ran = phased.ran;
                // A narrowed run that executed no tests (the pick was a base class, say) says
                // nothing about the change: run the suite whole once instead of going red.
                if suite.narrowed
                    && follow_up.is_none()
                    && !whole_suite.narrowed
                    && narrow_vacuous(&ran)
                    && ((groups.is_none() && whole_suite.narrow.is_some())
                        || (whole_suite.narrow_packages && !suite.selected_tests.is_empty()))
                {
                    let note = format!(
                        "{name}: the narrowed filters matched no tests (`{}`); ran {name} whole",
                        suite.command
                    );
                    details.push(note.clone());
                    notes.push(note);
                    whole_again = true;
                    let mut again = who.clone();
                    again.id_prefix.push('w');
                    ran = run_suite(
                        &again,
                        &c.project.path,
                        &lock,
                        &c.def,
                        &whole_suite,
                        &c.wt,
                        &tree,
                        &mut on_wait,
                    );
                }
                ran
            }
        };
        let red = matches!(ran, SuiteRun::Product { .. });
        if runs_here && (first_ms.is_some() || red) {
            // The slot time not spent on the rest: its expected time, when that is known.
            let saved = match (red_first, groups.as_deref()) {
                (false, _) => None,
                (true, Some(g)) => d
                    .store
                    .target_medians(&c.project.id, &name)
                    .ok()
                    .and_then(|m| crate::targettimes::estimate_ms(g, &m)),
                (true, None) => estimate(&who, &name, "run"),
            };
            let _ = d.store.put_round_phase(&mason_store::RoundPhase {
                project: c.project.id.clone(),
                task: c.task.0,
                suite: name.clone(),
                round: c.run.0,
                phase1_ms: first_ms,
                red_first,
                saved_ms: saved,
                first_red_ms: red.then(|| round_started.elapsed().as_millis() as u64),
                at_ms: now_ms(),
            });
        }
        if let Some(plan) = who.reuse.take() {
            reuse_plans.insert(name.clone(), plan);
        }
        if per_suite {
            c.release_lease();
        }
        match ran {
            SuiteRun::Gone => return,
            // Not a red round: the step fails outside the code, and is retried (#1185).
            SuiteRun::Network { line, feedback } => {
                let _ = std::fs::write(c.task_dir().join("network-failure.txt"), feedback);
                // develop's answer never came: a check without a result, outside the code.
                if line.starts_with(BASE_UNKNOWN_MARK) || line.starts_with(INFRA_MARK) {
                    return c.fail_cause(FailCause::CheckNoResult, network_reason(&name, &line));
                }
                return c.fail(network_reason(&name, &line));
            }
            SuiteRun::Done {
                outcome,
                results,
                notes: n,
            } => {
                if outcome == SuiteOutcome::Skipped {
                    let _ = record_skip_debt(d, c, &name);
                }
                if !matches!(outcome, SuiteOutcome::Proven | SuiteOutcome::Reused) {
                    details.extend(n.clone());
                } else {
                    // What a lost host's run left reusable is said in the closing note (#621).
                    details.extend(
                        n.iter()
                            .filter(|x| x.contains(": lost host after "))
                            .cloned(),
                    );
                }
                notes.extend(n);
                let results = match (results, follow_up.take()) {
                    (Some(second), Some(f)) => {
                        let flaky = flaky_after_follow_up(&f.first, &second);
                        if !flaky.is_empty() {
                            for t in &flaky {
                                let _ = d.store.record_flaky_in(
                                    &name,
                                    t,
                                    who.task.map_or(0, |t| t.0 .0),
                                    Some(&who.project),
                                    now_ms(),
                                    !who.own_files.is_empty()
                                        && !gates::own_failing(
                                            std::slice::from_ref(t),
                                            &who.own_files,
                                            None,
                                        )
                                        .is_empty(),
                                );
                            }
                            notes.push(format!(
                                "{name}: flaky, passed on the follow-up run: {}",
                                flaky.join(", ")
                            ));
                        }
                        Some(merge_follow_up(&f.first, &second, &f.left.ids))
                    }
                    (r, _) => r,
                };
                if let Some(r) = results {
                    if runs_changed_exit_scripts(&suite) {
                        let n = from_cargo_count(r.cases.iter().map(|c| c.name.as_str()));
                        notes.extend(from_cargo_note(&name, n));
                    }
                    head_results.push((sel.suite.clone(), r));
                }
                if name == CARGO_SUITE {
                    cargo_whole = whole_again || !suite.narrowed;
                }
                outcomes.push((name, outcome));
            }
            SuiteRun::Product {
                feedback,
                failing,
                red,
            } => {
                if let (true, Some((kind, err))) = (builds && !sel.candidate, red) {
                    match base_red::gate(
                        c,
                        &who,
                        &lock,
                        &suite,
                        &tree.base,
                        kind,
                        &err,
                        base_red::output_of(&feedback),
                        None,
                    ) {
                        base_red::Gate::Cleared => {
                            again.set(true);
                            return;
                        }
                        base_red::Gate::Gone => return,
                        base_red::Gate::Skipped => {
                            let _ = record_skip_debt(d, c, &name);
                            notes.push(format!("{name}: skipped by force"));
                            outcomes.push((name, SuiteOutcome::Skipped));
                            continue;
                        }
                        base_red::Gate::NotBase => {}
                    }
                }
                let mut reason = format!("suite `{name}` is red");
                let mut feedback = feedback;
                // What failed is kept for the last round, counted across tasks, and on the
                // last round run at the merge base (s282).
                if !sel.candidate && !failing.is_empty() {
                    crate::exhausted::record_round(c, &failing);
                    let repeated = crate::exhausted::record_persistent(c, &name, &failing);
                    let cmd_for = |t: &[String]| match &suite.rerun {
                        Some(tpl) => tpl.replace(
                            "{tests}",
                            &t.iter().map(|x| quote(x)).collect::<Vec<_>>().join(" "),
                        ),
                        None => suite.command.clone(),
                    };
                    // The suite's own lease and device are gone by now: a suite with an
                    // environment runs at the base on one too, brought up before the base
                    // runs and torn down after, as its own attempts are.
                    let at_base = |tests: &[String], check: crate::exhausted::BaseCheck| {
                        let dev = lease_dev(&who, &c.def, &suite);
                        let up = match &dev {
                            Ok(dv) => env_up(&who, &c.def, &suite, &c.wt, dv.as_ref()),
                            Err(()) => Err("no device is free for it".to_string()),
                        };
                        let ex = match up {
                            Ok(()) => {
                                let id = dev
                                    .as_ref()
                                    .ok()
                                    .and_then(|x| dev_id(x.as_ref()))
                                    .map(str::to_string);
                                let on_dev = |t: &[String]| {
                                    lifecycle::with_device(&cmd_for(t), id.as_deref())
                                };
                                check(&on_dev)
                            }
                            Err(why) => crate::exhausted::Exhausted {
                                why: Some(format!(
                                    "could not check at the base: `{}` ({why})",
                                    tests.join("`, `")
                                )),
                                ..Default::default()
                            },
                        };
                        if let Ok(dv) = &dev {
                            env_down(&who, &c.def, &suite, &c.wt, dv.as_ref());
                        }
                        ex
                    };
                    if !crate::exhausted::is_last_round(c) && !repeated.is_empty() {
                        // Failing in many tasks is not proof: known red only if red at the
                        // base too (s416).
                        at_base(&repeated, &|on_dev| {
                            crate::exhausted::repeated_at_base(
                                c,
                                &name,
                                suite.build.as_deref(),
                                on_dev,
                                &repeated,
                            )
                        });
                    }
                    if crate::exhausted::is_last_round(c) {
                        let ex = at_base(&failing, &|on_dev| {
                            crate::exhausted::on_last_round(
                                c,
                                &name,
                                suite.build.as_deref(),
                                on_dev,
                                &failing,
                            )
                        });
                        let left = failing.iter().any(|t| !ex.excused.contains(t));
                        if !ex.excused.is_empty() && !left && ex.why.is_none() {
                            // Red at the base too: in the ledger now, and the step goes on.
                            let mut n = vec![format!(
                                "{name}: excused on the last round, red at the merge base too"
                            )];
                            n.extend(ex.lines);
                            details.extend(n.clone());
                            notes.extend(n);
                            outcomes.push((name, SuiteOutcome::Excused));
                            continue;
                        }
                        if let Some(w) = ex.why {
                            reason = format!("{reason}; {w}");
                            feedback = format!("{feedback}\nChecked at the base: {w}\n");
                        }
                    }
                }
                let _ = d.store.put_task_step_red(c.task.0, &name, &failing);
                outcomes.push((name.clone(), SuiteOutcome::Failed));
                let (v, note) = closing(&outcomes);
                let _ = d.store.set_closing(c.task.0, v.name(), &note, now_ms());
                return c.conclude(Outcome::Red, reason, Some(feedback));
            }
        }
    }

    who.fresh = false;
    who.candidate = false;
    who.trust_base = true;
    // The optional gates run suites of their own: hold what the whole step needs for them.
    // `repeat_new` takes its own leases, and only when it has something to run.
    if per_suite && c.step.gates.iter().any(|g| g != REPEAT_NEW) {
        let all = needs_for_plan(c, &chosen);
        who.env = held_env(c, &all);
        if !lease(c, all) {
            return;
        }
    }
    // The optional gates, over what the suites found.
    if let Some(feedback) = gates_failed(c, &who, &base, &head_results, &mut notes) {
        let (v, note) = closing(&outcomes);
        let _ = d.store.set_closing(
            c.task.0,
            v.name(),
            &format!("{note}; {}", feedback.lines().next().unwrap_or("")),
            now_ms(),
        );
        return c.conclude(Outcome::Red, "a gate failed".into(), Some(feedback));
    }
    if c.step.gates.iter().any(|g| g == REPEAT_NEW) {
        let step = RepeatStep {
            c,
            who: &who,
            lock: &lock,
            tree: &tree,
            per_suite,
            project_test: project_test.as_deref(),
            reuse_plans: &reuse_plans,
        };
        match repeat_new(&step, &head_results, &mut notes, &mut details) {
            Repeat::Pass => {}
            Repeat::Gone => return,
            Repeat::Red { reason, feedback } => {
                let (v, note) = closing(&outcomes);
                let _ =
                    d.store
                        .set_closing(c.task.0, v.name(), &format!("{note}; {reason}"), now_ms());
                return c.conclude(Outcome::Red, reason, Some(feedback));
            }
        }
    }

    // The CI jobs the landing batch sent this task back for (decision 1329): the suites above
    // do not include them, so run them on GitHub now.
    if !crate::batch_jobs::gate(c, &mut notes) {
        return;
    }

    let (verdict, note) = closing(&outcomes);
    let note = if details.is_empty() {
        note
    } else {
        format!("{note} [{}]", details.join("; "))
    };
    let _ = d
        .store
        .set_closing(c.task.0, verdict.name(), &note, now_ms());
    let _ = std::fs::write(c.task_dir().join("test-notes.txt"), notes.join("\n"));
    let _ = std::fs::remove_file(c.task_dir().join("feedback.txt"));
    crate::blamed_whole::clear(&c.task_dir());
    let _ = Closing::Verified; // (the verdict is recorded; it never blocks a green step)
                               // The next test step of this task starts from this tree (#1289).
    let _ = d
        .store
        .put_task_step_green(c.task.0, &tree.tree, &tree.base, c.run.0, now_ms());
    c.green();
}

fn record_skip_debt(d: &Arc<Daemon>, c: &Ctx, suite: &str) -> Option<()> {
    // The debt was recorded when the skip was requested; nothing to add.
    let _ = (d, c, suite);
    Some(())
}

/// The gates the step names. Returns feedback if one fails.
fn gates_failed(
    c: &Ctx,
    who: &Who,
    base: &str,
    results: &[(Suite, Results)],
    notes: &mut Vec<String>,
) -> Option<String> {
    let step = &c.step;
    let test_paths: Vec<String> = c
        .def
        .testing
        .suites
        .iter()
        .flat_map(|s| s.test_paths.clone())
        .collect();
    if step.gates.iter().any(|g| g == "assertion_scan") {
        let diff = git::run(&c.wt, &["diff", &format!("{base}..HEAD")]).unwrap_or_default();
        let found = gates::weakening(&diff, &test_paths);
        let message =
            git::run(&c.wt, &["log", "--format=%B", &format!("{base}..HEAD")]).unwrap_or_default();
        if !found.is_empty() && !gates::explains_weakening(&message) {
            let list: Vec<String> = found
                .iter()
                .map(|w| format!("  {}: {}", w.file, w.what))
                .collect();
            return Some(format!(
                "The change weakens assertions and does not say so:\n{}\nIf this is right, say why in the commit message, naming the assertions (it must mention \"assertion\" and give a reason). Otherwise put them back.",
                list.join("\n")
            ));
        }
        notes.push(if found.is_empty() {
            "assertion scan: nothing weakened".into()
        } else {
            "assertion scan: weakened, and explained in the commit message".into()
        });
    }
    if step.gates.iter().any(|g| g == "acceptance") {
        let criteria: Vec<String> = std::fs::read_to_string(c.task_dir().join("plan.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .map(|v| {
                crate::criteria::of_plan(&v)
                    .into_iter()
                    .map(|c| c.criterion)
                    .collect()
            })
            .unwrap_or_default();
        let mapping = std::fs::read_to_string(c.wt.join(".mason/acceptance.json"))
            .map_err(|_| "there is no .mason/acceptance.json".to_string())
            .and_then(|t| gates::parse_acceptance(&t));
        let all = Results::new(results.iter().flat_map(|(_, r)| r.cases.clone()).collect());
        match mapping {
            Err(e) => {
                return Some(format!(
                    "The acceptance gate needs a table of evidence: {e}. Write `.mason/acceptance.json` as {{\"criterion\": [\"test name\", ...]}} for each acceptance criterion in the plan:\n  {}",
                    criteria.join("\n  ")
                ))
            }
            Ok(m) => {
                let gaps = gates::acceptance_table(&criteria, &m, &all);
                if !gaps.is_empty() {
                    let list: Vec<String> = gaps
                        .iter()
                        .map(|g| match g {
                            gates::Gap::Unmapped(c) => format!("  no test is named for: {c}"),
                            gates::Gap::Missing { criterion, test } => format!("  `{test}` (for: {criterion}) did not run"),
                            gates::Gap::NotPassing { criterion, test } => format!("  `{test}` (for: {criterion}) did not pass"),
                        })
                        .collect();
                    return Some(format!("Acceptance criteria without evidence:\n{}", list.join("\n")));
                }
                notes.push("acceptance: every criterion has a passing test".into());
            }
        }
    }
    if step.gates.iter().any(|g| g == "negative_control") {
        for (suite, head) in results {
            let Ok(dev) = lease_dev(who, &c.def, suite) else {
                notes.push(format!(
                    "negative control: not run for `{}`, no free device",
                    suite.name
                ));
                continue;
            };
            let Some((_, base_names)) = baseline(
                who,
                &c.project.path,
                &c.def,
                suite,
                base,
                &c.d.repo_lock(c.project_id),
                dev.as_ref(),
            ) else {
                continue;
            };
            let new = gates::new_tests(head, &base_names);
            if new.is_empty() {
                continue;
            }
            let at_base = run_new_tests_at_base(c, who, suite, base, dev.as_ref());
            let bad = match at_base {
                Some(r) => gates::negative_control(&new, &r),
                None => new.clone(),
            };
            if !bad.is_empty() {
                return Some(format!(
                    "Negative control: these new tests do not fail against the old code, so they prove nothing about the change: {}",
                    bad.join(", ")
                ));
            }
            notes.push(format!(
                "negative control: {} new test(s) in `{}` fail without the change",
                new.len(),
                suite.name
            ));
        }
    }
    None
}

/// Run the suite at the base with the change's test files laid over it.
fn run_new_tests_at_base(
    c: &Ctx,
    who: &Who,
    suite: &Suite,
    base: &str,
    dev: Option<&Dev>,
) -> Option<Results> {
    let wt = who.log_dir.join(format!("negctl-{}", suite.name));
    let lock = c.d.repo_lock(c.project_id);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&c.project.path, &wt);
        git::run(
            &c.project.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), base],
        )
        .ok()?;
    }
    if let Err(e) = crate::jobs::setup_checkout(&c.def, &wt) {
        tracing::warn!("negative control of {} at {base}: {e}", suite.name);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&c.project.path, &wt);
        return None;
    }
    let result = (|| {
        let changed = git::run(&c.wt, &["diff", "--name-only", &format!("{base}..HEAD")]).ok()?;
        for p in changed
            .lines()
            .filter(|p| gates::is_test_path(p, &suite.test_paths))
        {
            let from = c.wt.join(p);
            let to = wt.join(p);
            if let Some(parent) = to.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if from.exists() {
                let _ = std::fs::copy(&from, &to);
            }
        }
        env_up(who, &c.def, suite, &wt, dev).ok()?;
        if let Some(f) = &suite.results_file {
            remove_results(&wt, f);
        }
        let ran = run_hosted(
            &c.d,
            &who.project,
            &format!("{}-n-{}", who.id_prefix, suite.name),
            &crate::jobs::pty_wrap(
                suite.pty,
                &lifecycle::with_device(&suite.command, dev_id(dev)),
            ),
            &wt,
            suite.timeout.unwrap_or(Duration::from_secs(1800)),
            &who.log_dir,
            who.check(&suite.name),
            who.run(),
            None,
            who.thresholds(),
            who.env.clone(),
            base_run_place(who, suite),
            &who.cover,
        )
        .ok()?;
        Some(judge_ran_with(suite, &ran, &wt, who.plugin_parser(suite).as_deref()).results)
    })();
    env_down(who, &c.def, suite, &wt, dev);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&c.project.path, &wt);
    }
    result
}

// ---- repeating new tests ---------------------------------------------------

/// The gate that runs a change's new tests again.
const REPEAT_NEW: &str = "repeat_new";

type ReusePlans = std::collections::HashMap<String, Arc<crate::reuse::Plan>>;

/// What the `repeat_new` gate needs of the test step it runs in.
struct RepeatStep<'a> {
    c: &'a Ctx,
    who: &'a Who,
    lock: &'a crate::daemon::RepoLock,
    tree: &'a Tree,
    per_suite: bool,
    project_test: Option<&'a str>,
    reuse_plans: &'a ReusePlans,
}

enum Repeat {
    Pass,
    /// The task or its step run is gone.
    Gone,
    Red {
        reason: String,
        feedback: String,
    },
}

impl RepeatStep<'_> {
    /// Hold what `suite`'s own run holds, when the step queues suite by suite (otherwise it
    /// holds its lease already). Returns the identity the runs under that lease use.
    fn hold(&self, suite: &Suite) -> Result<Who, Leased> {
        let mut who = self.who.clone();
        who.reuse = None;
        if self.per_suite {
            self.c.release_lease();
            let needs = run_needs(&self.c.def, &self.c.step, suite);
            who.env = held_env(self.c, &needs);
            match lease_suite(
                self.c,
                needs,
                &who.check(&suite.name),
                None,
                None,
                suite,
                batch_project(&who),
            ) {
                Leased::Got => {}
                other => return Err(other),
            }
        }
        let held = self.c.lease.lock().unwrap_or_else(|e| e.into_inner());
        who.cover.giver = held.as_ref().map(|l| l.giver());
        who.cover.runners = held.as_ref().and_then(|l| l.granted_runners());
        drop(held);
        Ok(who)
    }

    fn release(&self) {
        if self.per_suite {
            self.c.release_lease();
        }
    }

    /// The tests of `head` that the base does not have. The base's names come from a stored
    /// baseline when there is one. Without one, a suite the step narrows is not run whole at the
    /// base for this: its new tests are the `#[test]` fns the diff adds. Any other suite is run
    /// at the base, as `negative_control` does.
    fn new_in(
        &self,
        suite: &Suite,
        head: &Results,
        notes: &mut Vec<String>,
    ) -> Result<Vec<String>, Leased> {
        let d = &self.c.d;
        let base = &self.tree.base;
        let hash = suite_def_hash(&self.c.def, suite);
        let stored = d
            .store
            .baseline(base, &suite.name)
            .ok()
            .flatten()
            .map(|(_, names)| names)
            .or_else(|| {
                reusable_baseline(
                    &d.store,
                    &self.c.project.path,
                    &self.c.def,
                    suite,
                    &hash,
                    base,
                )
                .map(|b| b.2)
            })
            .filter(|n| !n.is_empty());
        let names = match stored {
            Some(n) => n,
            None if suite.narrow_packages || suite.narrow.is_some() => {
                let added = match crate::newtests::in_range(&self.c.wt, base, "HEAD") {
                    Ok(a) => a.names(),
                    Err(e) => {
                        notes.push(format!(
                            "{REPEAT_NEW}: `{}` skipped, the change's diff cannot be read: {e}",
                            suite.name
                        ));
                        return Ok(vec![]);
                    }
                };
                return Ok(head
                    .names()
                    .into_iter()
                    .filter(|n| {
                        n.rsplit("::")
                            .next()
                            .is_some_and(|last| added.iter().any(|a| a == last))
                    })
                    .collect());
            }
            None => {
                let who = self.hold(suite)?;
                let found = lease_dev(&who, &self.c.def, suite).ok().and_then(|dev| {
                    baseline(
                        &who,
                        &self.c.project.path,
                        &self.c.def,
                        suite,
                        base,
                        self.lock,
                        dev.as_ref(),
                    )
                });
                self.release();
                match found {
                    Some((_, n)) if !n.is_empty() => n,
                    _ => {
                        notes.push(format!(
                            "{REPEAT_NEW}: `{}` skipped, the base's test names could not be read",
                            suite.name
                        ));
                        return Ok(vec![]);
                    }
                }
            }
        };
        Ok(gates::new_tests(head, &names))
    }
}

/// After a green run, run the tests the change added again through each suite's `rerun`
/// template, as many times as [`gates::repeat_count`] gives their duration. A test that fails a
/// repetition is flaky: recorded as a flake, then noted (report) or red (enforce). What did not
/// finish is logged and never red.
fn repeat_new(
    step: &RepeatStep,
    results: &[(Suite, Results)],
    notes: &mut Vec<String>,
    details: &mut Vec<String>,
) -> Repeat {
    let c = step.c;
    let mode = c.step.repeat_new.unwrap_or_default();
    // The new tests that passed, per suite, with what each took.
    let mut suites: Vec<Suite> = vec![];
    let mut new: Vec<((usize, String), Option<u64>)> = vec![];
    for (suite, head) in results {
        let suite = match with_project_test(suite, step.project_test) {
            Ok(s) => s,
            Err(why) => {
                notes.push(format!("{REPEAT_NEW}: `{}` skipped, {why}", suite.name));
                continue;
            }
        };
        if suite.rerun.is_none() {
            notes.push(format!(
                "{REPEAT_NEW}: `{}` skipped, it has no `rerun` template",
                suite.name
            ));
            continue;
        }
        let found = match step.new_in(&suite, head, notes) {
            Ok(f) => f,
            Err(Leased::Gone) => return Repeat::Gone,
            Err(_) => {
                notes.push(format!("{REPEAT_NEW}: `{}` skipped by force", suite.name));
                continue;
            }
        };
        // A quarantined test is already known to flake and decides nothing.
        let quarantined: Vec<String> = crate::knownred::known_for(&c.d.store, &suite.name)
            .into_iter()
            .map(|k| k.test)
            .collect();
        let at = suites.len();
        let mut seen = std::collections::BTreeSet::new();
        for name in found {
            if quarantined.contains(&name) {
                continue;
            }
            let cases: Vec<_> = head.cases.iter().filter(|x| x.name == name).collect();
            // Only a test the suite's run passed can pass and then fail.
            let passed = cases
                .iter()
                .any(|x| x.status == mason_testing::Status::Pass)
                && !cases
                    .iter()
                    .any(|x| matches!(x.status, mason_testing::Status::Fail(_)));
            if passed && seen.insert(name.clone()) {
                new.push(((at, name), cases.iter().filter_map(|x| x.ms).max()));
            }
        }
        suites.push(suite);
    }
    if new.is_empty() {
        return Repeat::Pass;
    }
    let plan = gates::plan_repeats(&new);
    if plan.bulk {
        let note = format!(
            "{REPEAT_NEW}: skipped, a bulk change adds {} new tests (more than {})",
            new.len(),
            gates::REPEAT_MAX_TESTS
        );
        details.push(note.clone());
        notes.push(note);
        return Repeat::Pass;
    }
    if !plan.excluded.is_empty() {
        let list: Vec<&str> = plan.excluded.iter().map(|(_, n)| n.as_str()).collect();
        notes.push(format!(
            "{REPEAT_NEW}: not repeated, slower than 5 minutes or with no recorded duration: {}",
            list.join(", ")
        ));
    }
    // The ceiling counts the time repetitions run, not the time spent queueing for a slot.
    let mut left = gates::REPEAT_CEILING;
    let mut reds: Vec<String> = vec![];
    let mut logs = String::new();
    for (at, suite) in suites.iter().enumerate() {
        let runs: Vec<(String, u32)> = plan
            .runs
            .iter()
            .filter(|((s, _), _)| *s == at)
            .map(|((_, n), times)| (n.clone(), *times))
            .collect();
        if runs.is_empty() {
            continue;
        }
        if left.is_zero() {
            notes.push(format!(
                "{REPEAT_NEW}: `{}` not repeated, the {} s ceiling was reached; inconclusive",
                suite.name,
                gates::REPEAT_CEILING.as_secs()
            ));
            continue;
        }
        let who = match step.hold(suite) {
            Ok(w) => w,
            Err(Leased::Gone) => return Repeat::Gone,
            Err(_) => {
                notes.push(format!("{REPEAT_NEW}: `{}` skipped by force", suite.name));
                continue;
            }
        };
        let ran = run_repetitions(step, &who, suite, &runs, &mut left);
        step.release();
        let Some(ran) = ran else {
            return Repeat::Gone;
        };
        let verdict = gates::repeated(&runs, &ran.results);
        if !verdict.unfinished.is_empty() {
            notes.push(format!(
                "{REPEAT_NEW}: `{}` inconclusive, {}: not every repetition ran of {}",
                suite.name,
                ran.stopped
                    .as_deref()
                    .unwrap_or("a repetition did not report them"),
                verdict.unfinished.join(", ")
            ));
        }
        let finished = runs.len() - verdict.unfinished.len() - verdict.flaky.len();
        if finished > 0 {
            notes.push(format!(
                "{REPEAT_NEW}: `{}`: {finished} new test(s) passed every repetition",
                suite.name
            ));
        }
        if verdict.flaky.is_empty() {
            continue;
        }
        let names: Vec<String> = verdict.flaky.iter().map(|(t, _)| t.clone()).collect();
        for t in &names {
            let _ = c.d.store.record_flaky_in(
                &suite.name,
                t,
                c.task.0,
                c.d.task_project_name(c.task).as_deref(),
                now_ms(),
                true,
            );
        }
        crate::autoquarantine::consider(&c.d, c.project_id, &suite.name, &names);
        match mode {
            RepeatMode::Report => {
                for t in &names {
                    let note = format!("{REPEAT_NEW}: flaky new test: {t} (report only)");
                    details.push(note.clone());
                    notes.push(note);
                }
            }
            RepeatMode::Enforce => {
                // The suite's green proves nothing now: no later round may stand on it.
                let _ =
                    c.d.store
                        .forget_suite_green(c.task.0, &step.tree.tree, &suite.name);
                let _ = c.d.store.put_task_step_red(c.task.0, &suite.name, &names);
                let mut quoted = std::collections::BTreeSet::new();
                for (test, rep) in &verdict.flaky {
                    reds.push(format!("flaky new test: {test}"));
                    logs.push_str(&format!(
                        "`{test}` of suite `{}` passed in the suite's run and failed repetition {rep}.\n",
                        suite.name
                    ));
                    let i = *rep as usize - 1;
                    if let (true, Some((path, output))) = (quoted.insert(i), ran.logs.get(i)) {
                        if let Some(p) = step.reuse_plans.get(&suite.name) {
                            p.record_red(&c.d.store, output, &step.tree.tree, c.task.0, now_ms());
                        }
                        logs.push_str(&format!(
                            "Log of repetition {rep} ({}):\n{}\n",
                            path.display(),
                            tail(output, 40)
                        ));
                    }
                }
            }
        }
    }
    if reds.is_empty() {
        return Repeat::Pass;
    }
    Repeat::Red {
        reason: reds.join("; "),
        feedback: format!(
            "{}\nThese tests are new in this change and do not pass every time. Make them deterministic.\n{logs}",
            reds.join("\n")
        ),
    }
}

/// The repetitions that ran of one suite's new tests.
struct Repetitions {
    results: Vec<Results>,
    /// Each repetition's log file and output, as `results`.
    logs: Vec<(PathBuf, String)>,
    /// Why they stopped before every one had run.
    stopped: Option<String>,
}

/// Run the repetitions of `runs`, one `rerun` command each holding the tests still owed one,
/// until all have run or `left` is spent. `None` when the task went away.
fn run_repetitions(
    step: &RepeatStep,
    who: &Who,
    suite: &Suite,
    runs: &[(String, u32)],
    left: &mut Duration,
) -> Option<Repetitions> {
    let c = step.c;
    let mut out = Repetitions {
        results: vec![],
        logs: vec![],
        stopped: None,
    };
    let Ok(dev) = lease_dev(who, &c.def, suite) else {
        out.stopped = Some("no device was free".into());
        return Some(out);
    };
    if let Err(why) = env_up(who, &c.def, suite, &c.wt, dev.as_ref()) {
        env_down(who, &c.def, suite, &c.wt, dev.as_ref());
        out.stopped = Some(why);
        return Some(out);
    }
    let most = runs.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let mut gone = false;
    for rep in 0..most {
        let tests = gates::owed(runs, &out.results, rep);
        if tests.is_empty() {
            continue;
        }
        if left.is_zero() {
            out.stopped = Some(format!(
                "the {} s ceiling was reached",
                gates::REPEAT_CEILING.as_secs()
            ));
            break;
        }
        let cmd = crate::jobs::pty_wrap(
            suite.pty,
            &lifecycle::with_device(&rerun_command(suite, &tests, false), dev_id(dev.as_ref())),
        );
        if let Some(f) = &suite.results_file {
            remove_results(&c.wt, f);
        }
        let id = format!("{}-rep{}-{}", who.id_prefix, rep + 1, suite.name);
        let limit = suite.timeout.unwrap_or(Duration::from_secs(1800));
        let started = Instant::now();
        let ran = run_hosted(
            &who.d,
            &who.project,
            &id,
            &cmd,
            &c.wt,
            limit.min(*left),
            &who.log_dir,
            who.check(&suite.name),
            who.run(),
            None,
            who.thresholds(),
            who.env.clone(),
            who.place(suite),
            &who.cover,
        );
        *left = left.saturating_sub(started.elapsed());
        let ran = match ran {
            Ok(r) => r,
            Err(e) => {
                out.stopped = Some(format!("a repetition could not run: {e}"));
                break;
            }
        };
        match ran.stop {
            Stop::No => {}
            Stop::Skipped => {
                out.stopped = Some("skipped by force".into());
                break;
            }
            Stop::Gone => {
                gone = true;
                break;
            }
        }
        let timed_out = ran.timed_out;
        let j = judge_ran_with(suite, &ran, &c.wt, who.plugin_parser(suite).as_deref());
        // A command that ran none of them will do no better the next time.
        let none = !j
            .results
            .cases
            .iter()
            .any(|x| tests.contains(&x.name) && x.status != mason_testing::Status::Skip);
        out.logs
            .push((who.log_dir.join(format!("{id}.log")), j.output));
        out.results.push(j.results);
        if timed_out {
            out.stopped = Some("a repetition ran out of time".into());
            break;
        }
        if none {
            out.stopped = Some("a repetition ran none of them".into());
            break;
        }
    }
    env_down(who, &c.def, suite, &c.wt, dev.as_ref());
    (!gone).then_some(out)
}

// ---- debts -----------------------------------------------------------------

/// Skip a suite or a whole step by force, now or ahead of time. The task's
/// running suite is stopped within a moment, green lanes keep their results,
/// the closing verdict is downgraded, and a debt is recorded. `tests:all` makes the
/// task immune to testing: every check, suite and test tier is skipped for it until it lands.
pub fn skip(
    d: &Arc<Daemon>,
    task: TaskId,
    scope: &str,
    reason: &str,
    owner: &str,
    deferred: bool,
) -> Result<u64, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w.tasks.get(&task).ok_or("no such task")?;
    let project = d.project(t.project).ok_or("no such project")?.id.clone();
    if scope == ALL_TESTS {
        if matches!(t.state, State::Landed | State::Canceled) {
            return Err("the task is done; there is no testing left to skip".into());
        }
        if let Some(id) = immune(d, task) {
            return Err(format!(
                "the task is already immune to testing (debt #{id})"
            ));
        }
        return d
            .store
            .add_debt(
                task.0,
                &project,
                ALL_TESTS,
                reason,
                owner,
                deferred,
                now_ms(),
            )
            .map_err(|e| e.to_string());
    }
    let (kind, name) = scope
        .split_once(':')
        .ok_or("scope is `suite:NAME`, `step:NAME` or `tests:all`")?;
    // A task that has not started yet is pinned to nothing (an empty hash), and
    // `pinned_def("")` is the built-in graph: judge it by the project's current one instead
    // (s1007 went red when its task was still queued at the skip).
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    // A client that has no step name for the row (a task waiting in `base-red` shows none)
    // leaves it empty: that means the task's test step.
    let test_scope;
    let (scope, name) = if kind == "step" && name.is_empty() {
        let test = test_step_name(&def).ok_or("this project has no test step")?;
        test_scope = format!("step:{test}");
        (test_scope.as_str(), test)
    } else {
        (scope, name.to_string())
    };
    let name = name.as_str();
    match kind {
        "suite" if def.testing.suite(name).is_none() => {
            return Err(format!("there is no suite `{name}`"))
        }
        "step" if def.step(name).is_none() => return Err(format!("there is no step `{name}`")),
        "suite" | "step" => {}
        _ => return Err("scope is `suite:NAME` or `step:NAME`".into()),
    }
    let scope = landing_scope(&def, t.state, scope);
    // Only the Test step reads a step skip; a skip of any other step would be recorded and do
    // nothing, so it is refused (s1007).
    if let Some(("step", n)) = scope.split_once(':') {
        if def
            .step(n)
            .is_none_or(|s| s.kind != mason_definition::StepType::Test)
        {
            return Err(format!(
                "step `{n}` cannot be skipped: only the test step can. To get a task past \
                 review use `mason task force` or `mason task land-now`"
            ));
        }
    }
    d.store
        .add_debt(task.0, &project, &scope, reason, owner, deferred, now_ms())
        .map_err(|e| e.to_string())
}

/// Whether an open debt skips a step that nothing reads a skip of (any step but the Test
/// step), so it has no effect. Debts recorded before such skips were refused (s1007).
pub fn skip_has_no_effect(d: &Arc<Daemon>, debt: &mason_store::DebtRow) -> bool {
    let Some(("step", name)) = debt.scope.split_once(':') else {
        return false;
    };
    if debt.status != "open" {
        return false;
    }
    let Ok(w) = d.world() else {
        return false;
    };
    let Some(t) = w.tasks.get(&TaskId(debt.task)) else {
        return false;
    };
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    def.step(name)
        .is_some_and(|s| s.kind != mason_definition::StepType::Test)
}

/// The scope a skip is recorded against. A task in landing is shown with its landing step, and
/// the clients send that step's name, but what landing can honour is a skip of the Test step
/// (`tests_skipped`, and a batch's verification, read `step:<Test step>`). So a `step:` scope
/// that names a step other than the Test step is, for a task in landing, the Test step's.
/// Every other scope stays as it was.
pub fn landing_scope(def: &Definition, state: State, scope: &str) -> String {
    let Some(("step", name)) = scope.split_once(':') else {
        return scope.to_string();
    };
    let named_is_test = def
        .step(name)
        .is_some_and(|s| s.kind == mason_definition::StepType::Test);
    match test_step_name(def) {
        Some(test) if state == State::Landing && !named_is_test => format!("step:{test}"),
        _ => scope.to_string(),
    }
}

/// The suites a debt's scope names in `def`. Immunity (`tests:all`) owes the Test step's
/// suites, or every suite when there is no Test step.
///
/// A force or an early Land now (`landing:force`, `landing:land_now`) skipped the landing tier
/// and owes its suites: `tier` (the batch tier's suite names; empty when the project has none,
/// then the Test step's suites).
fn debt_suites(def: &Definition, tier: &[String], scope: &str) -> Vec<Suite> {
    if scope == ALL_TESTS {
        return match test_step_name(def) {
            Some(test) => debt_suites(def, tier, &format!("step:{test}")),
            None => def.testing.suites.clone(),
        };
    }
    let (kind, name) = scope.split_once(':').unwrap_or(("", ""));
    match kind {
        "landing" if matches!(name, "force" | "land_now") => {
            if tier.is_empty() {
                match test_step_name(def) {
                    Some(test) => debt_suites(def, tier, &format!("step:{test}")),
                    None => vec![],
                }
            } else {
                tier.iter()
                    .filter_map(|n| def.testing.suite(n).cloned())
                    .collect()
            }
        }
        "suite" => def.testing.suite(name).cloned().into_iter().collect(),
        "step" => def
            .step(name)
            .map(|s| {
                s.suites
                    .iter()
                    .filter_map(|n| def.testing.suite(n).cloned())
                    .collect()
            })
            .unwrap_or_default(),
        _ => vec![],
    }
}

/// The suite names of the project's landing `batch` tier (empty when it has none).
fn landing_tier(d: &Daemon, pid: ProjectId) -> Vec<String> {
    crate::landing::load_config(d, pid)
        .ok()
        .and_then(|c| c.batch_suites().map(<[String]>::to_vec))
        .unwrap_or_default()
}

/// The task's last commit as the second parent of the oldest merge in `tip`'s history whose
/// subject starts `Merge branch '<branch>'`; `None` when no such merge exists. For a task whose
/// branch has been deleted, so its debt can still be proven landed and paid.
fn merged_branch_commit(path: &std::path::Path, branch: &str, tip: &str) -> Option<String> {
    let subject = format!("Merge branch '{branch}'");
    let out = git::run(
        path,
        &[
            "log",
            "--merges",
            "--fixed-strings",
            "--format=%H%x09%s",
            &format!("--grep={subject}"),
            tip,
        ],
    )
    .ok()?;
    let merge = out
        .lines()
        .filter_map(|l| l.split_once('\t'))
        // The closing quote keeps `t96` from matching `t966`.
        .filter(|(_, s)| s.starts_with(&subject))
        .map(|(h, _)| h.trim().to_string())
        .next_back()?;
    let second = git::run(path, &["rev-parse", &format!("{merge}^2")]).ok()?;
    Some(second.trim().to_string())
}

/// The commit a debt's task landed, when the base branch `tip` contains it. Recorded on the
/// debt the first time it is seen; `None` when the task's branch is gone or never landed, so a
/// debt without proof of landing is never closed.
fn debt_landed(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    tip: &str,
) -> Option<String> {
    let landed = if row.landed.is_empty() {
        let branch = p.branch(row.task);
        match git::run(
            &p.path,
            &["rev-parse", "--verify", &format!("{branch}^{{commit}}")],
        ) {
            Ok(c) => c.trim().to_string(),
            // The branch is deleted once its task lands; the merge on the base names it still.
            Err(_) => merged_branch_commit(&p.path, &branch, tip)?,
        }
    } else {
        row.landed.clone()
    };
    if !is_anc(&p.path, &landed, tip) {
        return None;
    }
    if row.landed.is_empty() {
        let _ = d.store.set_debt_landed(row.id, &landed);
    }
    Some(landed)
}

/// The part of a test's name that appears in source: the last `::` or `.` segment.
fn test_leaf(test: &str) -> &str {
    let t = test.rsplit("::").next().unwrap_or(test);
    t.rsplit('.').next().unwrap_or(t).trim()
}

/// Answers of settlement's git questions, kept by commit: a commit's ancestry and the diff of
/// a merge never change, so a pass that finds nothing new starts no git. Only full 40-digit
/// commit names are kept (a ref name moves). No verdict changes: only how often git is asked.
static SETTLE_MEMO: std::sync::Mutex<Option<std::collections::HashMap<String, Option<String>>>> =
    std::sync::Mutex::new(None);

fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `f()`, kept under `key` when `shas` are all full commit names.
fn memo(key: String, shas: &[&str], f: impl FnOnce() -> Option<String>) -> Option<String> {
    let keep = shas.iter().all(|s| is_sha(s));
    let lock = || SETTLE_MEMO.lock().unwrap_or_else(|e| e.into_inner());
    if keep {
        if let Some(v) = lock().get_or_insert_with(Default::default).get(&key) {
            return v.clone();
        }
    }
    let v = f();
    if keep {
        let mut g = lock();
        let m = g.get_or_insert_with(Default::default);
        if m.len() > 20_000 {
            m.clear();
        }
        m.insert(key, v.clone());
    }
    v
}

/// The base's tip commit, read from the ref files when they allow it, else by git.
fn base_tip(p: &crate::config::ProjectCfg) -> Option<String> {
    crate::file_hold::read_ref(&p.path, &p.base_ref()).or_else(|| {
        git::run(&p.path, &["rev-parse", &p.base_ref()])
            .ok()
            .map(|t| t.trim().to_string())
    })
}

/// `git merge-base --is-ancestor`, answered from the ancestor set of `b` that one `git
/// rev-list` listed ([`crate::anc`]); no git process per pair.
fn is_anc(repo: &std::path::Path, a: &str, b: &str) -> bool {
    crate::anc::is_ancestor(repo, a, b)
}

/// The commit on the base's first-parent line that holds the task's commit `landed`: a merge
/// (its first parent is the base before the task) or the task's own commit when fast-forwarded.
/// `None` when the history cannot be read.
fn task_entry(p: &crate::config::ProjectCfg, landed: &str, tip: &str) -> Option<String> {
    memo(
        format!("entry\0{}\0{landed}\0{tip}", p.path.display()),
        &[landed, tip],
        || task_entry_git(p, landed, tip),
    )
}

fn task_entry_git(p: &crate::config::ProjectCfg, landed: &str, tip: &str) -> Option<String> {
    if landed == tip {
        return Some(landed.to_string());
    }
    let range = format!("{landed}..{tip}");
    let l = git::run(
        &p.path,
        &["rev-list", "--first-parent", "--ancestry-path", &range],
    )
    .ok()?;
    Some(match l.lines().last().map(str::trim) {
        // Only a merge that took the task's commit as its second parent is the entry;
        // otherwise the task's commit is itself on the line (fast-forwarded).
        Some(c)
            if git::run(&p.path, &["rev-parse", &format!("{c}^2")])
                .is_ok_and(|x| x.trim() == landed) =>
        {
            c.to_string()
        }
        _ => landed.to_string(),
    })
}

/// The files the debt's own task changed, one path per line; `None` when they cannot be read.
fn task_files(p: &crate::config::ProjectCfg, landed: &str, tip: &str) -> Option<String> {
    let entry = task_entry(p, landed, tip)?;
    memo(
        format!("files\0{}\0{entry}", p.path.display()),
        &[&entry],
        || {
            git::run(
                &p.path,
                &["diff", "--name-only", &format!("{entry}^1"), &entry],
            )
            .ok()
        },
    )
}

/// Whether the debt's own task added or changed one of these tests: a line its diff against
/// the base adds or removes names the test. Errs toward yes (an unreadable diff counts).
fn task_touched(
    p: &crate::config::ProjectCfg,
    landed: &str,
    tip: &str,
    skipped: &[String],
) -> Option<String> {
    let Some(entry) = task_entry(p, landed, tip) else {
        return skipped.first().cloned();
    };
    let Some(diff) = memo(
        format!("diff0\0{}\0{entry}", p.path.display()),
        &[&entry],
        || git::run(&p.path, &["diff", "-U0", &format!("{entry}^1"), &entry]).ok(),
    ) else {
        return skipped.first().cloned();
    };
    let changed: Vec<&str> = diff
        .lines()
        .filter(|l| {
            (l.starts_with('+') && !l.starts_with("+++"))
                || (l.starts_with('-') && !l.starts_with("---"))
        })
        .collect();
    skipped
        .iter()
        .find(|t| {
            let leaf = test_leaf(t);
            !leaf.is_empty() && changed.iter().any(|l| l.contains(leaf))
        })
        .cloned()
}

/// How one suite stands for a debt whose task landed as `landed`: the proof line when the suite
/// is green at a base holding that commit, either whole or with known-red tests skipped
/// (named in the line), and none when the task itself touched a skipped test.
fn suite_proof(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let short = |b: &str| b[..b.len().min(10)].to_string();
    let greens = d
        .store
        .suite_green_bases(&row.project, suite)
        .unwrap_or_default();
    if let Some((base, _)) = greens
        .iter()
        .find(|(base, _)| is_anc(&p.path, landed, base))
    {
        return Some(format!(
            "{suite} green on {} at {} since",
            p.base,
            short(base)
        ));
    }
    let skips = d
        .store
        .suite_skip_green_bases(&row.project, suite)
        .unwrap_or_default();
    for (base, skipped) in skips {
        if !is_anc(&p.path, landed, &base) {
            continue;
        }
        if task_touched(p, landed, tip, &skipped).is_some() {
            continue;
        }
        return Some(format!(
            "{suite} green on {} at {} since, with known-red tests skipped: {}",
            p.base,
            short(&base),
            skipped.join(", ")
        ));
    }
    None
}

/// The tests a suite's note of a batch run says it set aside as known red.
fn note_excused(note: &str) -> Vec<String> {
    let mut out = vec![];
    for marker in ["skipped, known red: ", "excused, quarantined: "] {
        if let Some((_, rest)) = note.split_once(marker) {
            out.extend(
                rest.split(", ")
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty()),
            );
        }
    }
    out
}

/// Whether a kept landing-batch run (`filter`, `detail` as `landing.rs` writes them) ran
/// `suite` whole: the full round (not a split or a delta), the suite in its list, not the fast
/// tier, not narrowed (or narrowed off for this suite, as its note says), and no note says the
/// owner or a force stopped it. The tests it set aside as known red are returned, for the
/// caller to check against the task's own changes. `None`: it did not run it whole.
fn batch_ran_whole(filter: &str, detail: &str, suite: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = filter.split('|').collect();
    if parts.first() != Some(&"full") || !parts.get(1)?.split(',').any(|s| s == suite) {
        return None;
    }
    if parts.contains(&"fast=true") {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(detail).ok()?;
    let strs = |x: &serde_json::Value| -> Vec<String> {
        x.as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(String::from))
            .collect()
    };
    if strs(&v["timed_out"]).iter().any(|s| s == suite) {
        return None;
    }
    let prefix = format!("{suite}: ");
    let notes: Vec<String> = strs(&v["notes"])
        .into_iter()
        .filter(|n| n.starts_with(&prefix))
        .collect();
    if notes
        .iter()
        .any(|n| n.contains("by the owner") || n.contains("stopped") || n.contains("not selected"))
    {
        return None;
    }
    if parts.contains(&"narrow=narrow")
        && !notes
            .iter()
            .any(|n| n.starts_with(&format!("{suite}: the batch runs it whole because")))
    {
        return None;
    }
    Some(notes.iter().flat_map(|n| note_excused(n)).collect())
}

/// The id of the landing batch that landed task `task` of `project`, if one is recorded.
fn landing_batch_of(d: &Arc<Daemon>, project: &str, task: u64) -> Option<u64> {
    let has = |list: &str| {
        list.split(',')
            .any(|t| t.trim().trim_start_matches('#').parse::<u64>().ok() == Some(task))
    };
    d.store
        .batches(Some(project), 100_000)
        .ok()?
        .into_iter()
        .find(|b| b.phase == "landed" && has(&b.tasks) && has(&b.landed))
        .map(|b| b.id)
}

/// Settle rule 1 (#2359): the landing batch the debt's task was verified in ran `suite` whole,
/// over the task's own head, and it was green (a known-red excuse counts unless the task itself
/// touched an excused test). A green recorded over the task's head is a green of the very tree
/// the debt's skip left unproved, so it cannot hide a red the task caused. Not settled when the
/// batch was stopped, narrowed or split for that suite, or the head differs from the commit that
/// landed (`landed`).
fn batch_whole_proof(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let runs = d.store.green_batch_runs_with(&row.project, row.task).ok()?;
    for (tasks, filter, detail, _) in runs {
        let head_ok = tasks.split(',').any(|e| {
            e.split_once('@')
                .is_some_and(|(i, h)| i.parse::<u64>().ok() == Some(row.task) && h == landed)
        });
        if !head_ok {
            continue;
        }
        let Some(excused) = batch_ran_whole(&filter, &detail, suite) else {
            continue;
        };
        if !excused.is_empty() && task_touched(p, landed, tip, &excused).is_some() {
            continue;
        }
        let who = match landing_batch_of(d, &row.project, row.task) {
            Some(b) => format!("landing batch b{b} ran it whole"),
            None => "a landing batch ran it whole".to_string(),
        };
        return Some(format!(
            "{who}: {suite} green over the task's head {}{}",
            &landed[..landed.len().min(10)],
            if excused.is_empty() {
                String::new()
            } else {
                format!(", with known-red tests set aside: {}", excused.join(", "))
            }
        ));
    }
    None
}

/// Settle rule 2 (#2359): the suite's red record (a run at a base holding the task's commit)
/// names tests that are all either known red (the quarantine ledger) or tests the task has no
/// part in, and the task did not touch any of them. A test outside the task is one whose name
/// is not in the task's diff, whose module is in none of the task's changed files, and that
/// has failed on the same names in two debt runs in a row (`red_streak`); a red that names no
/// test never settles. Known red tests need no repeat. Heuristic by name and path (there is
/// no coverage map of the task here): it is why a red that the task did cause through code
/// it changed in a module of another name, and that fails only once, stays open.
fn red_excuse(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let (base, tests, _) = d.store.suite_red(&row.project, suite).ok()??;
    if tests.is_empty() || !is_anc(&p.path, landed, &base) {
        return None;
    }
    let known = crate::knownred::known_for(&d.store, suite);
    let (new, excused) = crate::knownred::split(&tests, &known);
    if task_touched(p, landed, tip, &tests).is_some() {
        return None;
    }
    let mut outside: Vec<String> = vec![];
    if !new.is_empty() {
        let mut sorted = tests.clone();
        sorted.sort();
        sorted.dedup();
        if row.red_streak < 2 || row.red_tests != sorted.join("\n") {
            return None;
        }
        let files = task_files(p, landed, tip)?;
        for t in &new {
            if touches_modules(&files, &red_modules(std::slice::from_ref(t))) {
                return None;
            }
            outside.push(t.clone());
        }
    }
    let mut parts = vec![];
    if !excused.is_empty() {
        parts.push(format!(
            "known red: {}",
            excused
                .iter()
                .map(|k| k.test.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !outside.is_empty() {
        parts.push(format!(
            "outside the task's files, same red in {} runs: {}",
            row.red_streak,
            outside.join(", ")
        ));
    }
    Some(format!(
        "red only on base reds / tests outside the task ({suite} at {}): {}",
        &base[..base.len().min(10)],
        parts.join("; ")
    ))
}

/// How one suite stands for a debt, by any of the rules that settle it: a recorded green
/// ([`suite_proof`]), the landing batch's whole run ([`batch_whole_proof`]) or a red that is
/// not the task's ([`red_excuse`]).
fn suite_settled(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
    suite: &str,
    landed: &str,
    tip: &str,
) -> Option<String> {
    let moved = row
        .reason
        .strip_prefix(OWED_TO_FULL_TEST)
        .unwrap_or(&row.reason)
        .starts_with(MOVED_BASE_DEBT);
    suite_proof(d, p, row, suite, landed, tip)
        .or_else(|| {
            (!moved)
                .then(|| batch_whole_proof(d, p, row, suite, landed, tip))
                .flatten()
        })
        .or_else(|| red_excuse(d, p, row, suite, landed, tip))
}

/// Whether `name` is a suite the definition no longer has. A definition with no suites at all
/// is taken as unloaded, not as proof that the suite is gone.
fn suite_gone(def: &Definition, name: &str) -> bool {
    !def.testing.suites.is_empty() && def.testing.suite(name).is_none()
}

/// Why an open debt can never matter, or `None` (s1619). Nothing is proven by it: the debt is
/// closed with a `how` that starts `moot:`, apart from the proofs `settle_debts` writes.
/// - A `step:` skip of a step other than the Test step has no effect (`skip_has_no_effect`).
/// - The task was canceled and its commit was never seen on the base (`landed` empty, and the
///   branch is neither an ancestor of the base tip nor named by a merge on it). A revived task
///   is not canceled, so it is not moot; a skip acts only while its debt is open, so once this
///   closes the debt a revived task is tested in full. A debt ever proven landed stays.
fn moot_reason(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    row: &mason_store::DebtRow,
) -> Option<String> {
    if skip_has_no_effect(d, row) {
        let name = row.scope.strip_prefix("step:").unwrap_or(&row.scope);
        return Some(format!(
            "moot: `{name}` is not the test step, so skipping it had no effect"
        ));
    }
    if !row.landed.is_empty() {
        return None;
    }
    let canceled = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(row.task)).map(|t| t.state))
        == Some(State::Canceled);
    if !canceled {
        return None;
    }
    let tip = base_tip(p)?;
    if debt_landed(d, p, row, tip.trim()).is_some() {
        return None;
    }
    Some(format!(
        "moot: task #{} was canceled and its branch never merged into {}",
        row.task, p.base
    ))
}

/// Close every open debt whose suites (all of its step's, for a step) have been recorded
/// green at a base that contains the commit its task landed. A green with known-red tests
/// skipped counts too, unless the debt's own task touched a skipped test; the skipped tests
/// are written in `how`. The proof is written on the debt. Returns how many were closed.
pub fn settle_debts(d: &Arc<Daemon>) -> usize {
    settle_debts_counting(d).0
}

/// What a debt's proof reads, as one number: the tip, the commit its task landed, its own
/// record, and, per suite, the greens, the greens with skips, the red record, the known-red
/// ledger and the landing batches' runs. `None` when a read failed (the debt is then looked at).
fn proof_inputs(
    d: &Arc<Daemon>,
    row: &mason_store::DebtRow,
    suites: &[Suite],
    tip: &str,
    landed: &str,
) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (
        tip,
        landed,
        &row.reason,
        row.red_streak,
        &row.red_tests,
        row.attempts,
        row.tried_at,
    )
        .hash(&mut h);
    for s in suites {
        s.name.hash(&mut h);
        d.store
            .suite_green_bases(&row.project, &s.name)
            .ok()?
            .hash(&mut h);
        d.store
            .suite_skip_green_bases(&row.project, &s.name)
            .ok()?
            .hash(&mut h);
        d.store.suite_red(&row.project, &s.name).ok()?.hash(&mut h);
        for k in crate::knownred::known_for(&d.store, &s.name) {
            k.test.hash(&mut h);
        }
    }
    d.store
        .green_batch_runs_with(&row.project, row.task)
        .ok()?
        .hash(&mut h);
    Some(h.finish())
}

type SettleSeen = std::collections::HashMap<(usize, u64), (u64, std::time::Instant)>;

/// The debts [`settle_debts_counting`] looked at, by daemon and debt, with the inputs of their
/// last look that closed nothing and when it was. A debt whose inputs are the same is not
/// looked at again until an hour has passed (the hour bounds what an input missed here could
/// delay). Lost on a restart: the first pass looks at everything.
static SETTLE_SEEN: Mutex<Option<SettleSeen>> = Mutex::new(None);
const SETTLE_SEEN_FOR: Duration = Duration::from_secs(3600);

/// [`settle_debts`], and how many open debts it skipped because nothing their proof reads
/// changed since the last pass that found nothing to close.
pub fn settle_debts_counting(d: &Arc<Daemon>) -> (usize, usize) {
    single_flight_settle(Arc::as_ptr(d) as usize, || settle_pass(d))
}

/// Per daemon: (a pass is running, another was asked for meanwhile).
static SETTLE_FLIGHT: Mutex<Option<std::collections::HashMap<usize, (bool, bool)>>> =
    Mutex::new(None);

/// One settling pass at a time per daemon: a call made while a pass runs only marks it dirty
/// and returns (0, 0); the running pass goes round once more when it ends. Counts are the
/// sums over the rounds this call ran.
fn single_flight_settle(me: usize, pass: impl Fn() -> (usize, usize)) -> (usize, usize) {
    fn state<R>(f: impl FnOnce(&mut (bool, bool)) -> R, me: usize) -> R {
        let mut m = SETTLE_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        f(m.get_or_insert_with(Default::default)
            .entry(me)
            .or_default())
    }
    if state(
        |s| {
            let was = s.0;
            if was {
                s.1 = true;
            } else {
                s.0 = true;
            }
            was
        },
        me,
    ) {
        return (0, 0);
    }
    // A pass that panics still leaves the daemon idle.
    struct Done(usize);
    impl Drop for Done {
        fn drop(&mut self) {
            // On a normal return the loop already went idle; clearing again here could undo
            // a pass another call has started since.
            if std::thread::panicking() {
                state(|s| *s = (false, false), self.0);
            }
        }
    }
    let _done = Done(me);
    let mut closed = 0;
    loop {
        let (c, skipped) = pass();
        closed += c;
        // Check for a rerun and go idle under one lock, so a call made in between is never
        // lost.
        let again = state(
            |s| {
                if s.1 {
                    s.1 = false;
                } else {
                    *s = (false, false);
                }
                s.0
            },
            me,
        );
        if !again {
            return (closed, skipped);
        }
    }
}

fn settle_pass(d: &Arc<Daemon>) -> (usize, usize) {
    let Ok(rows) = d.store.debts(None, true) else {
        return (0, 0);
    };
    let me = Arc::as_ptr(d) as usize;
    let open: std::collections::HashSet<u64> = rows.iter().map(|r| r.id).collect();
    let (mut closed, mut skipped) = (0, 0);
    for row in rows {
        let Some(pid) = d.project_id_by_name(&row.project) else {
            continue;
        };
        let Some(p) = d.project(pid).cloned() else {
            continue;
        };
        if let Some(how) = moot_reason(d, &p, &row) {
            if d.store.moot_debt(row.id, now_ms(), &how).unwrap_or(false) {
                closed += 1;
            }
            continue;
        }
        let def = d.current_def(pid);
        if let Some(name) = row.scope.strip_prefix("suite:") {
            if suite_gone(&def, name) {
                let how = format!(
                    "suite `{name}` is no longer in the project's definition, so nothing can pay this debt"
                );
                if d.store.pay_debt(row.id, now_ms(), &how).unwrap_or(false) {
                    closed += 1;
                }
                continue;
            }
        }
        let suites = debt_suites(&def, &landing_tier(d, pid), &row.scope);
        if suites.is_empty() {
            continue;
        }
        let Some(tip) = base_tip(&p) else {
            continue;
        };
        let Some(landed) = debt_landed(d, &p, &row, &tip) else {
            continue;
        };
        let inputs = proof_inputs(d, &row, &suites, &tip, &landed);
        let unchanged = inputs.is_some_and(|i| {
            SETTLE_SEEN
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|m| m.get(&(me, row.id)))
                .is_some_and(|(j, at)| *j == i && at.elapsed() < SETTLE_SEEN_FOR)
        });
        if unchanged {
            skipped += 1;
            continue;
        }
        let mut proofs = vec![];
        for s in &suites {
            match suite_settled(d, &p, &row, &s.name, &landed, &tip) {
                Some(x) => proofs.push(x),
                None => break,
            }
        }
        if proofs.len() != suites.len() {
            if let Some(i) = inputs {
                SETTLE_SEEN
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_or_insert_with(Default::default)
                    .insert((me, row.id), (i, std::time::Instant::now()));
            }
        }
        if proofs.len() == suites.len() {
            let how = format!(
                "{} (base holds the task's commit {})",
                proofs.join("; "),
                &landed[..landed.len().min(10)]
            );
            if d.store.pay_debt(row.id, now_ms(), &how).unwrap_or(false) {
                closed += 1;
                tracing::info!(debt = row.id, "debt settled: {how}");
            }
        }
    }
    if let Some(m) = SETTLE_SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        m.retain(|(who, id), _| *who != me || open.contains(id));
    }
    (closed, skipped)
}

/// Ask the debt-settle loop to look at the open debts: new greens were recorded.
pub fn request_settle(d: &Daemon) {
    d.debt_settle_wake.store(true, Ordering::SeqCst);
}

/// The least time between two passes of the debt-settle loop.
const SETTLE_GAP: Duration = Duration::from_secs(120);

/// Settle the open debts on a thread of their own (s2700), after [`request_settle`]. The
/// CI-watch thread records greens and moves on: with hundreds of debts a settling pass took
/// half an hour there, and every project's CI freeze was set and lifted that late.
pub fn spawn_debt_settle(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "debt-settle", move |weak| {
        crate::bg::sleep(Duration::from_millis(500));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if !d.debt_settle_wake.swap(false, Ordering::SeqCst) {
            return true;
        }
        let (closed, skipped) = settle_debts_counting(&d);
        tracing::info!(closed, skipped, "debt-settle pass");
        drop(d);
        crate::bg::sleep(SETTLE_GAP);
        true
    });
}

/// The error of a payment that stopped waiting because its daemon is shutting down or its debt
/// was closed by another path. The debt stays as it was; it is not marked tried.
pub const PAY_CANCELLED: &str = "cancelled: the debt was closed or the daemon is shutting down";

/// Whether a payment of `debt` should keep waiting: the daemon runs and the debt is still open.
pub fn debt_wait_goes_on(d: &Daemon, debt: u64) -> bool {
    if d.is_shutting_down() {
        return false;
    }
    match d.store.debt(debt) {
        Ok(row) => row.is_some_and(|x| x.status == "open"),
        Err(_) => true,
    }
}

/// A debt's suites run as at most `debt_units` shards; the shard lists are made from `shards`.
fn cap_debt_shards(suites: &mut [Suite], debt_units: u32) {
    for s in suites.iter_mut() {
        s.shards = s.shards.min(debt_units.max(1));
    }
}

/// `[remote_runs] debt_units` when a project has no `[remote_runs]`.
const DEFAULT_DEBT_UNITS: u32 = crate::sched::DEFAULT_DEBT_CAP_UNITS;

/// Hold what the definition's test step `uses` (`compile` and `test-suite` for MASON) while a
/// debt runs, ranked in the debts band (behind all task work), so a payment queues like a
/// test step and never runs beside a full set of them, nor ahead of any task (#835). Nothing to hold gives `Ok(None)`.
#[allow(clippy::too_many_arguments)]
fn hold_for_debt(
    d: &Arc<Daemon>,
    def: &Definition,
    project: &str,
    task: TaskId,
    debt: u64,
    at: u64,
    suite: Option<&Suite>,
    debt_units: u32,
    what: &str,
    goes_on: &dyn Fn() -> bool,
) -> Result<Option<crate::sched::Lease>, String> {
    let Some(step) = def
        .steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)
    else {
        return Ok(None);
    };
    let needs = needs_of(&step.uses, None);
    if !needs.exclusive && needs.amounts.is_empty() {
        return Ok(None);
    }
    // A payment that runs on GitHub holds runner pool units, not this machine's slots (#761).
    let mut _waiting = None;
    // The units are those of the jobs the debt's suite starts (#818).
    let pooled = match suite {
        Some(s) => crate::remote::suite_pool_needs(d, project, Some(task), &needs, s, false),
        None => crate::remote::pool_needs(d, project, &needs, Some(task)),
    };
    let needs = match pooled {
        Some(n) => {
            _waiting = Some(crate::remote_runs::waiting(
                d,
                task.0,
                "debt payment",
                &format!("debt #{}", task.0),
            ));
            n
        }
        None => needs,
    };
    // Debt payments together hold at most `debt_units` runner units: each asks for its `gha`
    // units from the `gha-debt` pool too, which has that size.
    let mut needs = needs;
    if let Some(g) = needs.amounts.get(mason_scheduler::GHA).copied() {
        d.broker
            .set_pool_units(mason_scheduler::GHA_DEBT, debt_units);
        needs
            .amounts
            .insert(mason_scheduler::GHA_DEBT.to_string(), g.min(debt_units));
    }
    if needs.amounts.keys().any(|n| n.starts_with("device:")) {
        d.targets.declare_all(d);
    }
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:")
            && !name.starts_with("device:")
            && name != mason_scheduler::GHA_DEBT
        {
            d.broker
                .declare(name, def.resources.get(name).copied().unwrap_or(1));
        }
    }
    // The debts band: behind all task work, the landing band and every step, oldest first.
    let rank = mason_scheduler::Rank::new(false, 0, 0, at, debt, false).debt();
    // Beside: the task may still hold a step's own request (a debt paid by hand).
    d.broker
        .acquire_beside(
            task,
            &format!("{what} (behind task work)"),
            rank,
            needs,
            goes_on,
            &mut |_| {},
        )
        .map(Some)
        .map_err(|_| PAY_CANCELLED.to_string())
}

/// The path-and-module words of red tests: every `::`, `.` or `/` segment but the last of each
/// name, with `-` read as `_`, three characters or more.
fn red_modules(tests: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for t in tests {
        let segs: Vec<&str> = t.split(['/', '.']).flat_map(|x| x.split("::")).collect();
        for seg in segs.iter().take(segs.len().saturating_sub(1)) {
            let seg = seg.trim().replace('-', "_");
            if seg.len() >= 3 && !out.contains(&seg) {
                out.push(seg);
            }
        }
    }
    out
}

/// Whether a file in `files` (one path per line) has a path component, extension off, named
/// like one of the `modules`.
fn touches_modules(files: &str, modules: &[String]) -> bool {
    files.lines().any(|f| {
        f.split(['/', '.'])
            .map(|c| c.replace('-', "_"))
            .any(|c| modules.contains(&c))
    })
}

/// Whether the suite's last red record keeps it from running for debts at `tip`: yes at the
/// base it was red at; at a later one only until a landing touched a module of the red tests or
/// `debt_red_backoff` has passed (#774).
fn red_blocks(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    suite: &str,
    tip: &str,
    now: u64,
) -> bool {
    let Ok(Some((base, tests, at))) = d.store.suite_red(&p.id, suite) else {
        return false;
    };
    if now.saturating_sub(at) >= d.cfg.debt_red_backoff.as_millis() as u64 {
        return false;
    }
    if base == tip {
        return true;
    }
    let modules = red_modules(&tests);
    if modules.is_empty() {
        return true;
    }
    match git::run(&p.path, &["diff", "--name-only", &base, tip]) {
        Ok(files) => !touches_modules(&files, &modules),
        // A base that cannot be compared with is no reason to hold the suite back.
        Err(_) => false,
    }
}

/// Mark every open debt of the project that needs `suite` as tried: the suite was red on
/// `tests` (empty: the red named none). A debt whose last `debt_red_stop` runs failed on the
/// same tests stops being retried (#2359); `stuck_debts` raises the one attention line.
pub fn mark_tried_covering(d: &Arc<Daemon>, project: &str, suite: &str, tests: &[String]) {
    let Some(pid) = d.project_id_by_name(project) else {
        return;
    };
    let (def, tier) = (d.current_def(pid), landing_tier(d, pid));
    for row in d.store.debts(None, true).unwrap_or_default() {
        if row.project == project
            && !row.scope.starts_with("ci:")
            && debt_suites(&def, &tier, &row.scope)
                .iter()
                .any(|s| s.name == suite)
        {
            let streak = d.store.debt_red_run(row.id, now_ms(), tests).unwrap_or(0);
            let stop = u64::from(d.cfg.debt_red_stop);
            if stop > 0 && streak >= stop {
                let _ = d.store.set_debt_stuck(row.id, now_ms());
            }
        }
    }
}

/// The open debts the idle pass stopped retrying, as one attention text: the debts and the
/// tests they keep failing on. `None` when there are none.
pub fn stuck_debts_text(d: &Daemon) -> Option<String> {
    let rows: Vec<_> = d
        .store
        .debts(None, true)
        .ok()?
        .into_iter()
        .filter(|r| r.stuck_at > 0)
        .collect();
    if rows.is_empty() {
        return None;
    }
    let mut tests: Vec<String> = rows
        .iter()
        .flat_map(|r| r.red_tests.lines().map(str::to_string))
        .collect();
    tests.sort();
    tests.dedup();
    let more = |n: usize, shown: usize| {
        if n > shown {
            format!(" and {} more", n - shown)
        } else {
            String::new()
        }
    };
    let ids: Vec<String> = rows.iter().take(15).map(|r| format!("#{}", r.id)).collect();
    Some(format!(
        "{} skip debt(s) stopped retrying after {} red runs on the same tests: debts {}{}; tests {}{}",
        rows.len(),
        d.cfg.debt_red_stop,
        ids.join(", "),
        more(rows.len(), 15),
        tests.iter().take(8).cloned().collect::<Vec<_>>().join(", "),
        more(tests.len(), 8)
    ))
}

/// Whether the project's runs go to GitHub (a node uses no `gha` unit) and the `gha` pool has no idle unit: a debt run
/// then waits for the next pass instead of queueing behind every task.
fn gha_full(d: &Arc<Daemon>, project: &str) -> bool {
    matches!(
        crate::remote::executor_global(d, project),
        crate::remote::Executor::GitHub { .. }
    ) && d
        .broker
        .limit("gha")
        .is_some_and(|l| d.broker.used("gha") >= l)
}

/// One thing the idle pass may run: a debt to run it for, and which suite of its scope (`None`
/// for a CI debt, which runs as a whole).
struct Pick {
    row: mason_store::DebtRow,
    suite: Option<String>,
    tip: String,
}

/// The next suite some open debt needs and that may run now, or `None`. A suite is needed when
/// a landed debt's scope names it and no proof of it is recorded; it may run when it has not run
/// in this pass at this tip and its red record (if any) does not hold it back.
fn next_pick(d: &Arc<Daemon>, ran: &[(String, String, String)]) -> Option<Result<Pick, ()>> {
    let rows = d.store.debts(None, true).ok()?;
    let now = now_ms();
    for row in rows {
        // The idle pass gave up on it after repeated reds on the same tests (#2359).
        if row.stuck_at > 0 {
            continue;
        }
        let Some(pid) = d.project_id_by_name(&row.project) else {
            continue;
        };
        let Some(p) = d.project(pid).cloned() else {
            continue;
        };
        let Some(tip) = base_tip(&p) else {
            continue;
        };
        let Some(landed) = debt_landed(d, &p, &row, &tip) else {
            continue;
        };
        if row.scope.starts_with("ci:") {
            let key = (row.project.clone(), tip.clone(), row.scope.clone());
            // A CI debt that was tried and failed is tried again after the backoff, as a
            // suite debt is (s1619).
            let backoff = d.cfg.debt_red_backoff.as_millis() as u64;
            let due = row.tried_at == 0 || now.saturating_sub(row.tried_at) >= backoff;
            if due && !ran.contains(&key) {
                return Some(Ok(Pick {
                    row,
                    suite: None,
                    tip,
                }));
            }
            continue;
        }
        let backoff = d.cfg.debt_red_backoff.as_millis() as u64;
        for s in debt_suites(&d.current_def(pid), &landing_tier(d, pid), &row.scope) {
            if suite_settled(d, &p, &row, &s.name, &landed, &tip).is_some() {
                continue;
            }
            let key = (row.project.clone(), tip.clone(), s.name.clone());
            if ran.contains(&key) {
                continue;
            }
            let allowed = match d.store.suite_red(&p.id, &s.name) {
                Ok(Some(_)) => !red_blocks(d, &p, &s.name, &tip, now),
                // No red on record: a debt that was tried waits out the backoff.
                _ => row.tried_at == 0 || now.saturating_sub(row.tried_at) >= backoff,
            };
            if !allowed {
                continue;
            }
            if gha_full(d, &row.project) {
                return Some(Err(()));
            }
            return Some(Ok(Pick {
                suite: Some(s.name.clone()),
                row,
                tip,
            }));
        }
    }
    None
}

/// The id of the debt the idle pass would run next (and which suite of its scope, `None` for a
/// CI debt), without running it. For tests of what is due and what waits out the backoff.
pub fn next_due_debt(d: &Arc<Daemon>) -> Option<(u64, Option<String>)> {
    match next_pick(d, &[])? {
        Ok(p) => Some((p.row.id, p.suite)),
        Err(()) => None,
    }
}

/// Run the suites that open debts need, one at a time, as work below every task: only while the
/// compile queue is empty and a slot is free (and, with remote on, the `gha` pool has an idle
/// unit). The pass picks suites, not debts (#774): each suite runs at most once per base tip
/// however many debts of whatever scope need it, [`settle_debts`] then closes every debt the
/// recorded green covers, and a suite that was red is not run again until a landing touched a
/// module of its red tests or `debt_red_backoff` passed. Only debts whose task landed count.
pub fn run_idle_debts(d: &Arc<Daemon>) {
    if d.idle_run.swap(true, Ordering::SeqCst) {
        return;
    }
    struct Reset(Arc<Daemon>);
    impl Drop for Reset {
        fn drop(&mut self) {
            self.0.idle_run.store(false, Ordering::SeqCst);
        }
    }
    let _reset = Reset(d.clone());
    // (project, tip, suite or CI scope) already run in this pass.
    let mut ran: Vec<(String, String, String)> = vec![];
    loop {
        settle_debts(d);
        let c = d.broker.compilation();
        // A limit of 0 means no `compile` pool is declared: nothing to wait for.
        if !c.pending.is_empty() || (c.limit > 0 && c.used >= c.limit) {
            return;
        }
        // Debt payments go to GitHub only when nothing else waits for a runner (#766).
        if d.broker.gha_waiting() > 0 {
            return;
        }
        let Some(Ok(pick)) = next_pick(d, &ran) else {
            return;
        };
        let (row, tip) = (pick.row, pick.tip);
        let unit = pick.suite.clone().unwrap_or_else(|| row.scope.clone());
        ran.push((row.project.clone(), tip, unit.clone()));
        let started = now_ms();
        match pay_with(d, row.id, pick.suite.as_deref()) {
            Ok(m) => tracing::info!(debt = row.id, "idle run: {m}"),
            Err(e) if e == PAY_CANCELLED || e == PAY_YIELDED => {
                tracing::info!(debt = row.id, "idle run: {e}");
                if d.is_shutting_down() || e == PAY_YIELDED {
                    return;
                }
            }
            Err(e) => {
                if pick.suite.is_some() {
                    // The tests this run found red; a record older than the run is not its.
                    let tests = match d.store.suite_red(&row.project, &unit) {
                        Ok(Some((_, t, at))) if at >= started => t,
                        _ => vec![],
                    };
                    mark_tried_covering(d, &row.project, &unit, &tests);
                } else {
                    let _ = d.store.debt_tried(row.id, now_ms());
                }
                tracing::warn!(debt = row.id, "idle run: {e}");
            }
        }
    }
}

/// `*` matches any run of characters; everything else matches itself.
fn glob_match(pat: &str, text: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return pat == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut at = first.len();
    let end = text.len() - last.len();
    for mid in &parts[1..parts.len() - 1] {
        match text[at..end].find(mid) {
            Some(i) => at += i + mid.len(),
            None => return false,
        }
    }
    true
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
            }
        }
    }
    if recorded > 0 {
        // The debts they cover are settled by the debt-settle loop, not on this thread.
        request_settle(d);
    }
    recorded
}

/// Look at the open debts once an hour (`debt_interval`), the first time soon after start.
pub fn spawn_debts(d: &Arc<Daemon>) {
    let every = d.cfg.debt_interval;
    // A zero interval turns the idle pass off (a test that pays by hand).
    if every.is_zero() {
        return;
    }
    let mut first = true;
    crate::bg::spawn_loop(d, "debts", move |weak| {
        crate::bg::sleep(if first {
            every.min(Duration::from_secs(60))
        } else {
            every
        });
        first = false;
        let Some(d) = weak.upgrade() else {
            return false;
        };
        run_idle_debts(&d);
        true
    });
}

/// Pay a debt by running the skipped suite on the base branch's tip. Green
/// pays it; red leaves it open and says why.
/// The debts a run is paying now, for the landing view's debt state (#1568).
static PAYING: std::sync::Mutex<std::collections::BTreeSet<u64>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Whether a run is paying this debt now.
pub fn debt_running(id: u64) -> bool {
    PAYING.lock().is_ok_and(|g| g.contains(&id))
}

/// Marks a debt as being paid until dropped.
struct Paying(u64);

impl Paying {
    fn mark(id: u64) -> Paying {
        if let Ok(mut g) = PAYING.lock() {
            g.insert(id);
        }
        Paying(id)
    }
}

impl Drop for Paying {
    fn drop(&mut self) {
        if let Ok(mut g) = PAYING.lock() {
            g.remove(&self.0);
        }
    }
}

/// The error of a payment whose run was stopped to let waiting work through: not a result, the
/// debt stays open and is not marked tried.
pub const PAY_YIELDED: &str = "stopped to let waiting work through; the debt stays open";

/// A debt payment's or ledger re-run's stop flag, by the id prefix of its runs.
struct YieldEntry {
    prefix: String,
    debt: u64,
    flag: Arc<std::sync::atomic::AtomicBool>,
}

static YIELDABLE: std::sync::Mutex<Vec<YieldEntry>> = std::sync::Mutex::new(Vec::new());
/// Debts whose run was stopped for waiting work, and what it gave way to, until they run again.
static YIELDED: std::sync::Mutex<std::collections::BTreeMap<u64, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Registers the stop flag of a run's debt until dropped.
struct Yieldable(String);

impl Yieldable {
    fn new(prefix: &str, debt: u64) -> (Yieldable, Arc<std::sync::atomic::AtomicBool>) {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Ok(mut g) = YIELDABLE.lock() {
            g.push(YieldEntry {
                prefix: format!("{prefix}-"),
                debt,
                flag: flag.clone(),
            });
        }
        if debt > 0 {
            if let Ok(mut g) = YIELDED.lock() {
                g.remove(&debt);
            }
        }
        (Yieldable(format!("{prefix}-")), flag)
    }
}

impl Drop for Yieldable {
    fn drop(&mut self) {
        if let Ok(mut g) = YIELDABLE.lock() {
            g.retain(|e| e.prefix != self.0);
        }
    }
}

/// Tell the run `key` (the id of a GitHub run of a debt payment or ledger re-run of this
/// daemon) to stop for the request `to`; its payment then ends with [`PAY_YIELDED`]. `false`:
/// no payment of this daemon owns the run.
pub fn yield_run(key: &str, to: &str) -> bool {
    let Ok(g) = YIELDABLE.lock() else {
        return false;
    };
    let Some(e) = g.iter().find(|e| key.starts_with(&e.prefix)) else {
        return false;
    };
    e.flag.store(true, Ordering::SeqCst);
    if e.debt > 0 {
        if let Ok(mut y) = YIELDED.lock() {
            y.insert(e.debt, to.to_string());
        }
    }
    true
}

#[cfg(test)]
pub(crate) fn yield_test_register(
    prefix: &str,
    debt: u64,
) -> (impl Drop, Arc<std::sync::atomic::AtomicBool>) {
    Yieldable::new(prefix, debt)
}

/// Has the run `key` been told to stop, and not ended yet?
pub fn yield_pending(key: &str) -> bool {
    YIELDABLE.lock().is_ok_and(|g| {
        g.iter()
            .any(|e| key.starts_with(&e.prefix) && e.flag.load(Ordering::SeqCst))
    })
}

/// What the debt's last run was stopped for, while it has not run again.
pub fn debt_yielded(debt: u64) -> Option<String> {
    YIELDED.lock().ok().and_then(|g| g.get(&debt).cloned())
}

pub fn pay(d: &Arc<Daemon>, debt: u64) -> Result<String, String> {
    pay_with(d, debt, None)
}

/// [`pay`], or with `only` set, run just that one suite of the debt's scope on the tip: what the
/// idle pass does, so a suite runs once however many debts need it. A green is recorded for the
/// base and closes the debts it covers through [`settle_debts`]; a red is recorded in `suite_red`.
fn pay_with(d: &Arc<Daemon>, debt: u64, only: Option<&str>) -> Result<String, String> {
    let row = d
        .store
        .debt(debt)
        .map_err(|e| e.to_string())?
        .ok_or("no such debt")?;
    if row.status == "waived" {
        return Ok("already waived".into());
    }
    if row.status != "open" {
        return Ok("already paid".into());
    }
    let _paying = Paying::mark(row.id);
    let pid = d
        .project_id_by_name(&row.project)
        .ok_or("its project is gone")?;
    let p = d.project(pid).ok_or("its project is gone")?.clone();
    let def = d.current_def(pid);
    if row.scope.starts_with("ci:") {
        return pay_ci(d, &row, &p);
    }
    let mut suites = debt_suites(&def, &landing_tier(d, pid), &row.scope);
    if let Some(name) = only {
        suites.retain(|s| s.name == name);
    }
    if suites.is_empty() {
        return Err("the debt's suite no longer exists in the definition".into());
    }
    // A debt never waits for more runner units than `debt_units`: a sharded suite runs as at
    // most that many shards, and its shard lists are made for that many.
    let debt_units =
        crate::remote::remote_cfg(d, &row.project).map_or(DEFAULT_DEBT_UNITS, |r| r.debt_units);
    cap_debt_shards(&mut suites, debt_units);
    // One payment at a time in this daemon. The wait ends when the daemon shuts down or the
    // debt is closed meanwhile; there is no fixed timeout.
    let _one = loop {
        match d.paying.try_lock() {
            Ok(g) => break g,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                if d.is_shutting_down() {
                    return Err(PAY_CANCELLED.into());
                }
                // Another payment may have settled this one while it waited.
                if d.store
                    .debt(debt)
                    .map_err(|e| e.to_string())?
                    .is_some_and(|x| x.status != "open")
                {
                    return Err(PAY_CANCELLED.into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    // Another payment may have settled this one while it waited.
    if d.store
        .debt(debt)
        .map_err(|e| e.to_string())?
        .is_some_and(|x| x.status != "open")
    {
        return Ok("already paid".into());
    }
    let _lease = hold_for_debt(
        d,
        &def,
        &row.project,
        TaskId(row.task),
        debt,
        row.at,
        suites.first(),
        debt_units,
        &format!("debt #{debt}"),
        &|| debt_wait_goes_on(d, debt),
    )?;
    if p.remote.is_some() {
        let _ = d.fetch_remote(pid);
    }
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()]).map_err(|e| e.to_string())?;
    let tip = tip.trim().to_string();
    let dir = d.cfg.task_dir(row.task).join(format!("debt-{debt}"));
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        git::run(
            &p.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
        )
        .map_err(|e| e.to_string())?;
    }
    if let Err(e) = crate::jobs::setup_checkout(&def, &wt) {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        return Err(e);
    }
    let (_yieldable, yield_flag) = Yieldable::new(&format!("debt{debt}"), debt);
    let who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: dir.clone(),
        id_prefix: format!("debt{debt}"),
        sink: None,
        env: vec![],
        trust_base: true,
        fresh: false,
        candidate: false,
        members: Members::default(),
        reuse: None,
        fail_first: false,
        stop: Some(yield_flag.clone()),
        own_files: vec![],
        cover: Cover {
            giver: _lease.as_ref().map(|l| l.giver()),
            runners: _lease.as_ref().and_then(|l| l.granted_runners()),
            ..Cover::default()
        },
    };
    let tree_hash = git::run(&wt, &["rev-parse", "HEAD^{tree}"])
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())?;
    let tree = Tree {
        tree: tree_hash,
        base: tip.clone(),
    };
    let mut verdicts = vec![];
    let mut all_green = true;
    // The tests a red run named, for the backoff (#774).
    let mut red_tests: Vec<String> = vec![];
    let mut red_suite: Option<String> = None;
    let mut network: Option<String> = None;
    for s in &suites {
        let r = run_suite(&who, &p.path, &lock, &def, s, &wt, &tree, &mut |_| {});
        match r {
            SuiteRun::Done {
                outcome: SuiteOutcome::Proven | SuiteOutcome::Reused,
                results,
                notes,
            } => {
                // A deferred debt runs on the base branch's tip: what passed there is proven.
                if let Some(r) = &results {
                    lift_proven(d, &s.name, r);
                }
                verdicts.push(notes.join("; "))
            }
            SuiteRun::Done { notes, .. } => {
                all_green = false;
                red_suite.get_or_insert(s.name.clone());
                verdicts.push(notes.join("; "));
            }
            SuiteRun::Product {
                feedback, failing, ..
            } => {
                all_green = false;
                red_suite.get_or_insert(s.name.clone());
                red_tests.extend(failing);
                verdicts.push(feedback.lines().next().unwrap_or("red").to_string());
            }
            SuiteRun::Network { line, .. } => {
                all_green = false;
                network = Some(network_reason(&s.name, &line));
                break;
            }
            SuiteRun::Gone => all_green = false,
        }
    }
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    }
    // Stopped for waiting work and nothing red came first: no result, the debt stays open and
    // is not marked tried.
    if yield_flag.load(Ordering::SeqCst) && red_suite.is_none() {
        return Err(PAY_YIELDED.into());
    }
    if let Some(name) = &red_suite {
        let _ = d
            .store
            .put_suite_red(&row.project, name, &tip, &red_tests, now_ms());
    } else if let Some(why) = network {
        // Neither paid nor red: it is tried again, as a run that could not start is.
        return Err(why);
    }
    if all_green {
        for s in &suites {
            let _ = d.store.clear_suite_red(&row.project, &s.name);
        }
    }
    let _ = who.project;
    // Tests a green run skipped as known red at this tip. A debt whose own task touched one of
    // them is not paid by a run that never ran it (s476).
    let mut skipped_at_tip: Vec<String> = vec![];
    if all_green {
        for s in &suites {
            let skips = d
                .store
                .suite_skip_green_bases(&row.project, &s.name)
                .unwrap_or_default();
            if let Some((_, sk)) = skips.into_iter().find(|(b, _)| *b == tip) {
                skipped_at_tip.extend(sk);
            }
        }
        if let Some(landed) = debt_landed(d, &p, &row, &tip) {
            if let Some(t) = task_touched(&p, &landed, &tip, &skipped_at_tip) {
                let _ = d.store.debt_tried(debt, now_ms());
                return Err(format!(
                    "still owed: the task touched `{t}`, which the run skipped as known red"
                ));
            }
        }
    }
    if all_green && only.is_some() {
        // The green is recorded for the tip; every debt it covers closes in `settle_debts`.
        return Ok(format!("suite green at {}", &tip[..tip.len().min(10)]));
    }
    if all_green {
        let mut how = format!(
            "green when run on {} at {}",
            p.base_ref(),
            &tip[..tip.len().min(10)]
        );
        if !skipped_at_tip.is_empty() {
            skipped_at_tip.sort();
            skipped_at_tip.dedup();
            how.push_str(&format!(
                ", with known-red tests skipped: {}",
                skipped_at_tip.join(", ")
            ));
        }
        d.store
            .pay_debt(debt, now_ms(), &how)
            .map_err(|e| e.to_string())?;
        Ok(format!("paid: {}", verdicts.join("; ")))
    } else {
        let _ = d.store.debt_tried(debt, now_ms());
        Err(format!("still owed: {}", verdicts.join("; ")))
    }
}

// ---- the scheduled full test: every listed suite, whole, on the base tip (#783) ----------------

/// How one suite of a scheduled full test turned out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WholeState {
    /// Green, and recorded green at the tip.
    Green,
    /// Green at the tip already (a recorded green), so not run again.
    AlreadyGreen,
    /// Red, then green on the immediate rerun: a flake.
    Flaky,
    /// Failed only on quarantined or known-red tests: set aside, no green recorded.
    Excused,
    /// Red (after the rerun), or the suite could not be judged.
    Red,
}

/// One suite's part of a [`Whole`] run.
#[derive(Clone, Debug)]
pub struct WholeSuite {
    pub name: String,
    pub state: WholeState,
    /// What the run said, for the status and for a ticket.
    pub note: String,
    /// The tests that failed (red only).
    pub failing: Vec<String>,
}

/// What a scheduled full test did: the tip it ran on and each suite's part.
#[derive(Clone, Debug)]
pub struct Whole {
    pub tip: String,
    pub suites: Vec<WholeSuite>,
}

impl Whole {
    pub fn red(&self) -> bool {
        self.suites.iter().any(|s| s.state == WholeState::Red)
    }
}

/// The suites a `suites` schedule runs when it names none: every suite bound to the Test step
/// and to the landing tiers, or every suite when the definition has no Test step.
pub fn default_full_suites(d: &Daemon, pid: ProjectId, def: &Definition) -> Vec<String> {
    let mut names: Vec<String> = match test_step_name(def) {
        Some(test) => debt_suites(def, &[], &format!("step:{test}"))
            .into_iter()
            .map(|s| s.name)
            .collect(),
        None => def.testing.suites.iter().map(|s| s.name.clone()).collect(),
    };
    for n in landing_tier(d, pid) {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names
}

/// Hold what the Test step `uses` as work below every task: the lowest rank there is, so a
/// task's step never waits behind it. With remote on the units are `gha` pool units (#761).
fn hold_below_all(
    d: &Arc<Daemon>,
    def: &Definition,
    project: &str,
    label: &str,
    normal_rank: bool,
    alive: &dyn Fn() -> bool,
) -> Result<Option<crate::sched::Lease>, String> {
    let Some(step) = def
        .steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)
    else {
        return Ok(None);
    };
    let needs = needs_of(&step.uses, None);
    if !needs.exclusive && needs.amounts.is_empty() {
        return Ok(None);
    }
    let needs = crate::remote::pool_needs(d, project, &needs, None).unwrap_or(needs);
    if needs.amounts.keys().any(|n| n.starts_with("device:")) {
        d.targets.declare_all(d);
    }
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:") && !name.starts_with("device:") {
            d.broker
                .declare(name, def.resources.get(name).copied().unwrap_or(1));
        }
    }
    // A forced whole run (#2388) waits at the rank of a landing, so it cannot be starved.
    let rank = if normal_rank {
        mason_scheduler::Rank::new(false, 0, 2, now_ms(), 0, false)
    } else {
        mason_scheduler::Rank::new(false, u32::MAX, u8::MAX, now_ms(), 0, false)
    };
    d.broker
        .acquire_beside(TaskId(0), label, rank, needs, alive, &mut |_| {})
        .map(Some)
        .map_err(|_| PAY_CANCELLED.to_string())
}

/// Run `names` (suites of the definition) whole on the base branch's tip, one after another, on
/// a clean checkout. Each goes through [`run_suite`], so the quarantine, the immediate rerun of
/// a red test, the judge and the executor (GitHub shards when remote is on, this Mac when it is
/// off) are the ones a debt payment uses. A suite that was green is recorded green at the tip,
/// which closes every debt it covers ([`settle_debts`]); a red is recorded in `suite_red`.
/// `at` is the commit to run on (the base tip the caller read); `force` runs a suite even when
/// a green at it is on record. Waits behind every task for
/// its slots and behind a running payment; `alive` says whether to go on waiting.
pub fn run_whole(
    d: &Arc<Daemon>,
    pid: ProjectId,
    names: &[String],
    at: &str,
    force: bool,
    alive: &dyn Fn() -> bool,
) -> Result<Whole, String> {
    run_whole_ranked(d, pid, names, at, force, false, alive)
}

/// [`run_whole`] with the rank it waits at: `normal_rank` holds its slots at a landing's rank
/// instead of below every task (#2388).
pub fn run_whole_ranked(
    d: &Arc<Daemon>,
    pid: ProjectId,
    names: &[String],
    at: &str,
    force: bool,
    normal_rank: bool,
    alive: &dyn Fn() -> bool,
) -> Result<Whole, String> {
    let p = d.project(pid).ok_or("its project is gone")?.clone();
    let def = d.current_def(pid);
    let names: Vec<String> = if names.is_empty() {
        default_full_suites(d, pid, &def)
    } else {
        names.to_vec()
    };
    if names.is_empty() {
        return Err("the definition has no suites to run".into());
    }
    let mut suites = vec![];
    for n in &names {
        match def.testing.suite(n) {
            Some(s) => suites.push(s.clone()),
            None => return Err(format!("the definition has no suite `{n}`")),
        }
    }
    // One payment or full test at a time in this daemon.
    let _one = loop {
        match d.paying.try_lock() {
            Ok(g) => break g,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                if d.is_shutting_down() || !alive() {
                    return Err(PAY_CANCELLED.into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    let _lease = hold_below_all(d, &def, &p.id, "scheduled full test", normal_rank, alive)?;
    // The commit the caller decided on; nothing is fetched here, so the record and the run agree.
    let tip = git::run(&p.path, &["rev-parse", &format!("{at}^{{commit}}")])
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();
    let mut out = Whole {
        tip: tip.clone(),
        suites: vec![],
    };
    let mut todo = vec![];
    for s in suites {
        let known = d
            .store
            .suite_green_bases(&p.id, &s.name)
            .unwrap_or_default();
        if !force && known.iter().any(|(b, _)| *b == tip) {
            out.suites.push(WholeSuite {
                name: s.name.clone(),
                state: WholeState::AlreadyGreen,
                note: format!("{}: already green at {}", s.name, &tip[..tip.len().min(10)]),
                failing: vec![],
            });
        } else {
            todo.push(s);
        }
    }
    if todo.is_empty() {
        return Ok(out);
    }
    let dir = d.cfg.task_dir(0).join(format!("full-{}", p.id));
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        git::run(
            &p.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
        )
        .map_err(|e| e.to_string())?;
    }
    if let Err(e) = crate::jobs::setup_checkout(&def, &wt) {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        return Err(e);
    }
    let who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: dir.clone(),
        id_prefix: format!("full-{}", p.id),
        sink: None,
        env: vec![],
        // The tip is the tree under test, so no red is excused as "also red at the base".
        trust_base: false,
        fresh: false,
        candidate: false,
        members: Members::default(),
        reuse: None,
        fail_first: false,
        stop: None,
        own_files: vec![],
        cover: Cover::default(),
    };
    let tree_hash = git::run(&wt, &["rev-parse", "HEAD^{tree}"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let tree = Tree {
        tree: tree_hash,
        base: tip.clone(),
    };
    let mut network: Option<String> = None;
    for s in &todo {
        let r = run_suite(&who, &p.path, &lock, &def, s, &wt, &tree, &mut |_| {});
        let part = |state, note: String, failing: Vec<String>| WholeSuite {
            name: s.name.clone(),
            state,
            note,
            failing,
        };
        let part = match r {
            SuiteRun::Done {
                outcome: SuiteOutcome::Proven | SuiteOutcome::Reused,
                results,
                notes,
            } => {
                if let Some(r) = &results {
                    lift_proven(d, &s.name, r);
                }
                let _ = d.store.clear_suite_red(&p.id, &s.name);
                part(WholeState::Green, notes.join("; "), vec![])
            }
            SuiteRun::Done {
                outcome: SuiteOutcome::Flaky,
                notes,
                ..
            } => part(WholeState::Flaky, notes.join("; "), vec![]),
            SuiteRun::Done {
                outcome: SuiteOutcome::Excused | SuiteOutcome::NotSelected | SuiteOutcome::Skipped,
                notes,
                ..
            } => part(WholeState::Excused, notes.join("; "), vec![]),
            SuiteRun::Done { notes, .. } => part(WholeState::Red, notes.join("; "), vec![]),
            SuiteRun::Product {
                feedback, failing, ..
            } => part(WholeState::Red, feedback, failing),
            SuiteRun::Gone => part(WholeState::Red, format!("{}: went away", s.name), vec![]),
            // Not a red of the tip: the run is given up, to be made again.
            SuiteRun::Network { line, .. } => {
                network = Some(network_reason(&s.name, &line));
                break;
            }
        };
        if part.state == WholeState::Red {
            let _ = d
                .store
                .put_suite_red(&p.id, &s.name, &tip, &part.failing, now_ms());
        }
        out.suites.push(part);
    }
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    }
    // Every green recorded at the tip closes the debts it covers.
    settle_debts(d);
    if let Some(why) = network {
        return Err(why);
    }
    Ok(out)
}

/// The name a CI debt's scope carries: the workflow when the CI system names one, else `ci`.
pub fn ci_scope(p: &crate::config::ProjectCfg) -> String {
    let name = match p.services.ci.as_ref().map(|c| &c.kind) {
        Some(crate::config::CiKind::GithubActions {
            workflow: Some(w), ..
        }) => w.clone(),
        _ => "ci".to_string(),
    };
    format!("ci:{name}")
}

/// Pay a CI debt (`ci:<name>`, left by Land now): push the base branch's tip under a
/// candidate name, wait for CI on it, and delete the name again. Green pays the debt; red
/// leaves it owed.
fn pay_ci(
    d: &Arc<Daemon>,
    row: &mason_store::DebtRow,
    p: &crate::config::ProjectCfg,
) -> Result<String, String> {
    let (ci, cfg) = crate::services::ci(p)?.ok_or("the project has no [ci] section any more")?;
    let remote = p
        .remote
        .clone()
        .ok_or("the project has no remote to run CI on")?;
    let pid = d.project_id_by_name(&p.id).ok_or("its project is gone")?;
    let _ = d.fetch_remote(pid);
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()]).map_err(|e| e.to_string())?;
    let tip = tip.trim().to_string();
    let name = format!("mason/ci/{}-debt{}", p.id, row.id);
    // The runs already on this ref (an earlier attempt's) are no part of this attempt; read
    // before the push, which starts the first of the new ones.
    let floor = match ci.runs_floor(&name) {
        Ok(f) => f,
        Err(e) => {
            let _ = d.store.debt_tried(row.id, now_ms());
            return Err(format!("still owed: {e}"));
        }
    };
    git::run(
        &p.path,
        &[
            "push",
            "--porcelain",
            &remote,
            &format!("{tip}:refs/heads/{name}"),
        ],
    )
    .map_err(|e| format!("could not push {name}: {e}"))?;
    let started = Instant::now();
    // The commit until the trigger names the run.
    let mut run_id = tip.clone();
    let state = (|| -> Result<mason_adapter_api::service::CiState, String> {
        let run = ci.trigger(&name, &tip).map_err(|e| e.to_string())?;
        run_id.clone_from(&run);
        loop {
            // Only the runs of this debt's own ref and attempt count: the commit is the
            // base tip, which other branches and workflows have run (s1619).
            match ci
                .status_own(&run, &name, floor)
                .map_err(|e| e.to_string())?
            {
                mason_adapter_api::service::CiState::Pending => {
                    if started.elapsed().as_secs() > cfg.timeout_s {
                        return Err(format!("CI still not finished after {} s", cfg.timeout_s));
                    }
                    std::thread::sleep(Duration::from_secs(cfg.poll_s.max(1)));
                }
                done => return Ok(done),
            }
        }
    })();
    // No verdict (timeout, an error): cancel the run, best effort, before its ref goes
    // (task 1108). The debt's outcome does not depend on it.
    if state.is_err() {
        crate::landing::cancel_runs(ci.as_ref(), &run_id, &name);
    }
    let _ = git::run(
        &p.path,
        &["push", &remote, "--delete", &format!("refs/heads/{name}")],
    );
    match state {
        Ok(mason_adapter_api::service::CiState::Green) => {
            let how = format!(
                "CI green when run on {} at {}",
                p.base_ref(),
                &tip[..tip.len().min(10)]
            );
            d.store
                .pay_debt(row.id, now_ms(), &how)
                .map_err(|e| e.to_string())?;
            Ok(format!("paid: {how}"))
        }
        Ok(mason_adapter_api::service::CiState::Red { summary, .. }) => {
            let _ = d.store.debt_tried(row.id, now_ms());
            Err(format!("still owed: CI is red on the base: {summary}"))
        }
        Ok(_) => Err("CI did not answer".into()),
        Err(e) => {
            let _ = d.store.debt_tried(row.id, now_ms());
            Err(format!("still owed: {e}"))
        }
    }
}

/// One deferred debt for each of `tasks` and each scope in `scopes` that it does not owe yet:
/// what Land now stopped, to be run on the base after the merge.
pub fn defer_stopped(d: &Daemon, project: &str, tasks: &[u64], scopes: &[String]) {
    owe_scopes(
        d,
        project,
        tasks,
        scopes,
        "Land now: skipped to land past slow testing; runs after the merge",
    );
}

/// What a debt's reason starts with when landing left the suite for the scheduled full test:
/// [`after_landing`] does not pay it at the merge, the nightly run does and closes it.
pub const OWED_TO_FULL_TEST: &str = "Owed to the full test: ";

/// How a moved-base debt's reason starts (after [`OWED_TO_FULL_TEST`] when one is scheduled):
/// the suite went unrun over the folded tree, so the batch's whole run before the fold proves
/// nothing about it and [`batch_whole_proof`] must not settle it.
pub const MOVED_BASE_DEBT: &str = "the base moved while ";

/// Landing did not run `scopes` again for `tasks` (the base moved under a verified batch: build
/// and lint ran on the folded tree, the suites did not). Each is owed like a skipped suite. When
/// the project has a full-test schedule (`scheduled`) the scheduled run pays it; without one the
/// debt is paid after the merge as any other.
pub fn owe_to_full_test(
    d: &Daemon,
    project: &str,
    tasks: &[u64],
    scopes: &[String],
    scheduled: bool,
    why: &str,
) {
    let reason = if scheduled {
        format!("{OWED_TO_FULL_TEST}{why}")
    } else {
        why.to_string()
    };
    owe_scopes(d, project, tasks, scopes, &reason);
}

fn owe_scopes(d: &Daemon, project: &str, tasks: &[u64], scopes: &[String], reason: &str) {
    let owner = d.cfg.owner_names.first().cloned().unwrap_or_default();
    for t in tasks {
        let open = d.store.debts(Some(*t), true).unwrap_or_default();
        for sc in scopes {
            if open.iter().any(|x| &x.scope == sc) {
                continue;
            }
            let _ = d
                .store
                .add_debt(*t, project, sc, reason, &owner, true, now_ms());
        }
    }
}

/// The `~ledger` re-runs this process started: the fix task and when (ms). A re-run that is
/// still running is not started twice, and one that settled nothing waits an hour.
static LEDGER_RERUNS: Mutex<Vec<(usize, u64, u64, bool)>> = Mutex::new(Vec::new());

const LEDGER_RETRY_MS: u64 = 3_600_000;

/// The note [`ledger_run`] leaves on an entry whose fix landed and whose test is still red.
fn reopened_note_of(fix: u64) -> String {
    format!("task #{fix} landed but this test is still red")
}

/// The fix tasks whose landed fix still owes a ledger re-run: a base or exhausted entry naming a
/// landed task, not already reopened by a re-run of that task, oldest entry first (#2655).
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
            let landed = w
                .tasks
                .get(&TaskId(n))
                .is_some_and(|t| t.state == State::Landed);
            (landed && !r.note.starts_with(&reopened_note_of(n))).then_some((r.at, n, r))
        })
        .collect();
    rows.sort_by_key(|(at, n, _)| (*at, *n));
    rows.into_iter()
        .map(|(_, n, r)| (n, r.suite, r.test))
        .collect()
}

/// Start the re-run of `task`'s ledger entries on its own thread, unless one is running or (when
/// not `fresh`) one was tried within the last hour. Whether a thread was started.
fn start_ledger_rerun(d: &Arc<Daemon>, task: TaskId, fresh: bool) -> bool {
    // One daemon's record: several run in one process in tests.
    let me = Arc::as_ptr(d) as usize;
    {
        let mut l = LEDGER_RERUNS.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();
        if let Some(r) = l.iter().find(|r| r.0 == me && r.1 == task.0) {
            if r.3 || (!fresh && now.saturating_sub(r.2) < LEDGER_RETRY_MS) {
                return false;
            }
        }
        l.retain(|r| !(r.0 == me && r.1 == task.0));
        l.push((me, task.0, now, true));
    }
    let d2 = d.clone();
    let started = std::thread::Builder::new()
        .name(format!("ledger-{}", task.0))
        .spawn(move || {
            match ledger_run(&d2, task) {
                Ok(m) => tracing::info!(task = task.0, "{m}"),
                Err(e) => tracing::warn!(task = task.0, "ledger run: {e}"),
            }
            let mut l = LEDGER_RERUNS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = l.iter_mut().find(|r| r.0 == me && r.1 == task.0) {
                r.2 = now_ms();
                r.3 = false;
            }
        })
        .is_ok();
    if !started {
        LEDGER_RERUNS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| !(r.0 == me && r.1 == task.0));
    }
    started
}

/// Start every owed ledger re-run that is not running. Called from the sweep, so a daemon that
/// restarted mid-re-run picks them up again (#2655). Returns the tasks started.
pub fn resume_owed_reruns(d: &Arc<Daemon>) -> Vec<u64> {
    if d.is_shutting_down() {
        return vec![];
    }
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
    // The ledger's tests this task was filed for run once at the new base. The re-run is owed
    // until it settles, so a restart that kills it is made up for by `resume_owed_reruns`.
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
        s.current = Some(id);
        Some(id)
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
fn ledger_red_tests(
    d: &Daemon,
    suite: &str,
    persistent: &[String],
    errors: &[(String, String)],
    quarantined: &[String],
    now_ms: u64,
) -> Vec<String> {
    let Ok(held) = d.store.ledger_base_reds(suite, now_ms) else {
        return vec![];
    };
    ledger_matches(&held, persistent, errors, quarantined)
}

/// The pure part of [`ledger_red_tests`]: `held` is `(test, recorded error)`.
fn ledger_matches(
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

/// `base`, the tests that failed at the merge base, with the ledger's reds added: they are red
/// on develop too, failing the way this run fails them. `None` stays `None` when the ledger
/// adds nothing.
fn merge_ledger_red(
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
const BASE_EXCUSED_MARK: &str = "excused, also failing at the merge base (";

/// The ledger tests a not-green `~ledger` re-run shows to be still red. A named test is red
/// only when the parsed results (or the run's failing list) name it; a pseudo-test (`build`, a
/// banner) only when the run really failed with no test named. A run that could not tell (setup
/// failure, vacuous, stopped, network) reopens nothing: no substring match on the output, since
/// a suite called `build-x` contains `build`.
fn reopened(tests: &[String], run: &SuiteRun) -> Vec<String> {
    let named: Vec<&str> = match run {
        SuiteRun::Product { failing, .. } => failing.iter().map(String::as_str).collect(),
        SuiteRun::Done {
            results: Some(res), ..
        } => res
            .cases
            .iter()
            .filter(|c| matches!(c.status, mason_testing::Status::Fail(_)))
            .map(|c| c.name.as_str())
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
    let whole_failure = matches!(
        run,
        SuiteRun::Product {
            red: Some((RedKind::Build | RedKind::Nameless, _)),
            ..
        }
    ) || (matches!(run, SuiteRun::Product { .. }) && !named.is_empty());
    tests
        .iter()
        .filter(|t| {
            if crate::baselift::is_pseudo(t) {
                whole_failure
            } else {
                named.contains(&t.as_str())
            }
        })
        .cloned()
        .collect()
}

/// The test-wait floor, in seconds, of a `~ledger` re-run (#1380): its tests are expected to
/// fail, and one that waits for something that never comes would sit out the whole floor of an
/// ordinary run. `MASON_LEDGER_MIN_WAIT_S` in the daemon's environment overrides it.
const LEDGER_MIN_WAIT_S: u64 = 120;

/// How many runs one suite of a `~ledger` re-run may make while scripts are still not run.
const LEDGER_CONTINUE_ROUNDS: u32 = 8;

/// The floor [`LEDGER_MIN_WAIT_S`] stands for, given the override's value: anything but a
/// whole number of seconds above zero leaves the default, as the tests' `floor_from` does.
fn ledger_floor(over: Option<&str>) -> u64 {
    over.and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(LEDGER_MIN_WAIT_S)
}

/// What a `~ledger` re-run adds to its commands' environment. It replaces an inherited value
/// and the project's `[remote_runs] test_env` one; no other run is given it.
fn ledger_env(floor_s: u64) -> Vec<(String, String)> {
    vec![("MASON_TEST_MIN_WAIT_S".to_string(), floor_s.to_string())]
}

/// Run the ledger's tests for fix `task` once on the base branch's tip. A test that passes
/// is lifted. One still red reopens its entry with a note beside the fix task and gets a
/// follow-up task that links it. A test the run did not execute stays as it is.
pub fn ledger_run(d: &Arc<Daemon>, task: TaskId) -> Result<String, String> {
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
    // for the whole re-run, under the first suite's needs.
    let debt_units =
        crate::remote::remote_cfg(d, &p.id).map_or(DEFAULT_DEBT_UNITS, |r| r.debt_units);
    let first = rows
        .first()
        .and_then(|r| def.testing.suite(&r.suite))
        .cloned()
        .map(|mut s| {
            s.shards = s.shards.min(debt_units.max(1));
            s
        });
    let _lease = hold_for_debt(
        d,
        &def,
        &p.id,
        task,
        task.0,
        now_ms(),
        first.as_ref(),
        debt_units,
        &format!("debt ledger re-run for #{}", task.0),
        &|| !d.is_shutting_down(),
    )?;
    // Dispatched now: a takeover waits for it (queued ones are resumed after the restart).
    let _running = crate::update_plan::ledger_rerun_started();
    if p.remote.is_some() {
        let _ = d.fetch_remote(pid);
    }
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()])
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();
    let dir = d.cfg.task_dir(task.0).join("ledger");
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        git::run(
            &p.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
        )
        .map_err(|e| e.to_string())?;
    }
    if let Err(e) = crate::jobs::setup_checkout(&def, &wt) {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        return Err(e);
    }
    let floor_s = ledger_floor(std::env::var("MASON_LEDGER_MIN_WAIT_S").ok().as_deref());
    let (_yieldable, yield_flag) = Yieldable::new(&format!("ledger{}", task.0), 0);
    let who = Who {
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
        members: Members::default(),
        reuse: None,
        fail_first: false,
        stop: Some(yield_flag.clone()),
        own_files: vec![],
        cover: Cover {
            giver: _lease.as_ref().map(|l| l.giver()),
            runners: _lease.as_ref().and_then(|l| l.granted_runners()),
            ..Cover::default()
        },
    };
    let tree = Tree {
        tree: git::run(&wt, &["rev-parse", "HEAD^{tree}"])
            .map(|s| s.trim().to_string())
            .map_err(|e| e.to_string())?,
        base: tip.clone(),
    };
    let mut report = vec![];
    let mut suites: Vec<String> = rows.iter().map(|r| r.suite.clone()).collect();
    suites.dedup();
    for name in suites {
        let tests: Vec<String> = rows
            .iter()
            .filter(|r| r.suite == name)
            .map(|r| r.test.clone())
            .collect();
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
                            let _ = d.store.ledger_lift(&name, &passed);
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
            SuiteRun::Done {
                outcome: SuiteOutcome::Proven,
                results: Some(res),
                ..
            } => {
                lift_proven(d, &name, &res);
                report.push(format!("{name}: green"));
                continue;
            }
            SuiteRun::Done { notes, results, .. } => {
                // A red run still answers for the tests that passed in it (#2655).
                if let Some(res) = &results {
                    lift_proven(d, &name, res);
                }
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
        for t in tests.iter().filter(|t| reopen.contains(t)) {
            let note = format!(
                "{} at {}",
                reopened_note_of(task.0),
                &tip[..tip.len().min(10)]
            );
            let _ = d.store.ledger_reopen(&name, t, &note, now_ms());
            let _ = std::fs::write(
                d.cfg.task_dir(task.0).join(format!(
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
                follows: Some(task.0),
            };
            crate::basecheck::follow_up(d, &name, &seen, t);
        }
        report.push(format!("{name}: red"));
    }
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    }
    Ok(report.join("; "))
}

/// The `why` of a run that was stopped at its time limit (s702).
pub const RAN_OUT_OF_TIME: &str = "it ran out of time";

/// Starts the line of a timed-out run's feedback that names the tests still running at the kill.
const STILL_RUNNING: &str = "Still running at the kill: ";

/// The tests libtest reported as "has been running for over N seconds" that never printed a
/// result: what a run killed at its limit was still doing (s702).
pub fn still_running(output: &str) -> Vec<String> {
    let mut slow: Vec<String> = vec![];
    let mut done: std::collections::BTreeSet<&str> = Default::default();
    for l in output.lines() {
        let Some(rest) = l.trim().strip_prefix("test ") else {
            continue;
        };
        if let Some((name, _)) = rest.split_once(" has been running for over ") {
            if !slow.iter().any(|n| n == name) {
                slow.push(name.to_string());
            }
        } else if let Some((name, _)) = rest.split_once(" ... ") {
            done.insert(name);
        }
    }
    slow.retain(|n| !done.contains(n.as_str()));
    slow
}

/// How many more times a landing round runs a suite whose only red entries did not run.
const MAX_CONTINUE_PASSES: usize = 6;

/// Split a red suite's failing names into those that ran and those that never started
/// (`s12 (not run: out of time; ...)`), by the one parser ([`crate::exhausted::ran`]).
fn split_unrun_names(failing: &[String]) -> (Vec<String>, Vec<String>) {
    failing
        .iter()
        .cloned()
        .partition(|n| crate::exhausted::ran(n))
}

/// Where the whole log of a suite's cut-off run is kept for the rerun (decision 2463).
pub fn cut_log_path(log_dir: &Path, id_prefix: &str, suite: &str) -> PathBuf {
    log_dir.join(format!("{id_prefix}-cut-{suite}.log"))
}

/// Whether a red suite's feedback is a timeout's: its run was stopped at its time limit.
fn ran_out_of_time(feedback: &str) -> bool {
    feedback
        .lines()
        .any(|l| l.starts_with('`') && l.contains(&format!("({RAN_OUT_OF_TIME})")))
}

/// The names a timed-out run's feedback lists as still running, when the feedback is a timeout's
/// (`None` otherwise).
fn timeout_names(feedback: &str) -> Option<Vec<String>> {
    ran_out_of_time(feedback).then(|| {
        feedback
            .lines()
            .find_map(|l| l.strip_prefix(STILL_RUNNING))
            .map(|r| {
                r.trim_end_matches('.')
                    .split(", ")
                    .filter(|n| !n.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn network_reason(suite: &str, line: &str) -> String {
    if let Some(rest) = line.strip_prefix(INFRA_MARK) {
        return format!("suite `{suite}`: no result (infrastructure): {rest}");
    }
    if let Some(rest) = line.strip_prefix(BASE_UNKNOWN_MARK) {
        return format!(
            "suite `{suite}` is red and develop's answer for it is unknown, in {} runs: {rest}",
            BASE_UNKNOWN_RERUNS + 1,
        );
    }
    format!(
        "suite `{suite}` {} in {} runs and no test failed: {line}",
        crate::net::SUITE_REASON,
        NETWORK_RERUNS + 1
    )
}

/// What running suites over a batch's integration branch said.
#[derive(Default)]
pub struct OverRun {
    pub green: bool,
    /// The suites that were red.
    pub failed: std::collections::BTreeSet<String>,
    /// One line per suite, and the feedback of a red.
    pub notes: Vec<String>,
    /// The failing tests of each red suite that named some (a red that read none, a build
    /// failure or a timeout has no entry): what a rerun or a bisect can run alone (#682).
    pub failing: std::collections::BTreeMap<String, Vec<String>>,
    /// The suites that were stopped at their time limit with no failing test named, each with
    /// the tests still running at the kill (possibly none read): a timeout is not a red to
    /// bisect (s702).
    pub unfinished: std::collections::BTreeMap<String, Vec<String>>,
    /// A suite could not reach the network, after its reruns: the run proves nothing, and the
    /// batch waits (#1185).
    pub network: Option<String>,
    /// Every suite stopped at its time limit, whether it named failing tests or not: its run
    /// did not reach the tests after the kill (#2262).
    pub timed_out: std::collections::BTreeSet<String>,
    /// For each suite stopped at its time limit: the whole log of the cut-off run, which the
    /// rerun reads to leave out what finished (decision 2463).
    pub cut_logs: std::collections::BTreeMap<String, PathBuf>,
    /// For each suite that ran green over the tree (proven or reused): the tests that passed. A
    /// forced whole batch lifts known-red entries by it once the batch has landed (#2388).
    pub passed: std::collections::BTreeMap<String, Vec<String>>,
    pub(crate) test_report: crate::batch_red_tests::Report,
}

static LAST_FULL: std::sync::Mutex<Vec<(String, u64)>> = std::sync::Mutex::new(Vec::new());

/// Is a full run (every target, reuse off) due for this project? True at the first batch after
/// the daemon starts and again once `hours` have passed since the last one; 0 hours: always.
fn full_run_due(project: &str, hours: u64) -> bool {
    let g = LAST_FULL.lock().unwrap_or_else(|e| e.into_inner());
    match g.iter().find(|(p, _)| p == project) {
        None => true,
        Some((_, at)) => now_ms().saturating_sub(*at) >= hours.saturating_mul(3_600_000),
    }
}

fn note_full_run(project: &str) {
    let mut g = LAST_FULL.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(p, _)| p != project);
    g.push((project.to_string(), now_ms()));
}

/// A batch's reuse (s707): build every package's targets, then leave out of the run those green
/// on the same inputs (`full`: none, but each is recorded). `None` runs the suite as it is.
fn batch_reuse(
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

/// What one suite of [`run_over`] came to before its result is judged.
struct Prepared {
    /// Notes made before the run (the reuse note), kept in front of its result's.
    notes: Vec<String>,
    end: End,
}

enum End {
    /// The landing tier names a suite the definition lacks.
    Missing,
    /// Every target was reused: nothing ran.
    Reused,
    /// The wait for its runner units was ended.
    Stopped,
    Ran {
        res: SuiteRun,
        full: bool,
        report: crate::batch_red_tests::Report,
    },
}

/// Run the named suites in `wt` (a batch's integration worktree, at the tree
/// to be landed) once, as the landing engine does over a batch's union diff.
/// They belong to no task, so a skip is read from `members`: the run stops when every member
/// has skipped the suite (or the Test step), and is green with a note naming the debt; a
/// forced member stops it too. Evidence is by tree, so a
/// tree that was green is not run twice, whoever asks. `base` is where the
/// batch started (baselines are taken there). A suite whose only reds are excused (also red
/// at `base`, or known red) is green for the batch, with a note naming them; `base_excuses`
/// false (post-land, where `base` is the tree itself) lets only known-red tests excuse.
/// `cover`: what the batch's lease holds of this machine. A suite whose slots it holds, and that
/// falls back from GitHub, runs under that hold (s911); one it does not hold takes its slots as
/// the batch when it runs here (s943).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_over(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    suites: &[String],
    wt: &Path,
    base: &str,
    log_dir: &Path,
    id_prefix: &str,
    sink: Option<StepRunId>,
    base_excuses: bool,
    members: &Members,
    reuse: bool,
    cover: &BatchCover,
    impact: Option<&Impact>,
) -> OverRun {
    let lock = d.repo_lock(d.project_id_by_name(&p.id).unwrap_or(ProjectId(0)));
    let tree_hash = git::run(wt, &["rev-parse", "HEAD^{tree}"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let tree = Tree {
        tree: tree_hash,
        base: base.to_string(),
    };
    let who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: log_dir.to_path_buf(),
        id_prefix: id_prefix.to_string(),
        sink,
        env: vec![],
        trust_base: base_excuses,
        fresh: false,
        candidate: false,
        members: members.clone(),
        reuse: None,
        fail_first: false,
        stop: None,
        own_files: vec![],
        cover: Cover::default(),
    };
    let _ = std::fs::create_dir_all(log_dir);
    let mut out = OverRun {
        green: true,
        failed: Default::default(),
        notes: vec![],
        failing: Default::default(),
        unfinished: Default::default(),
        network: None,
        timed_out: Default::default(),
        cut_logs: Default::default(),
        passed: Default::default(),
        test_report: Default::default(),
    };
    // The suites of one round that run off this Mac (GitHub or a node) and take nothing of the
    // batch's lease run side by side, each asking for its own runner units at the batch's landing
    // rank, beside the suites that run here, which stay one after another in the given order.
    // Results are judged below in the order the suites were given, so the verdict, the notes and
    // the stop at a network failure are those of running them in order.
    let concurrent: Vec<bool> = suites
        .iter()
        .map(|name| {
            def.testing.suite(name).is_some_and(|suite| {
                // One that runs under slots of this machine the batch's lease holds stays in
                // line with the local suites (a suite that needs nothing of it holds nothing).
                let needs = crate::landing::suites_needs(def, std::slice::from_ref(name));
                let under_lease =
                    cover.holds(&needs) && (needs.exclusive || !needs.amounts.is_empty());
                !under_lease && crate::remote::suite_goes_remote(d, &p.id, None, suite)
            })
        })
        .collect();
    let one = |name: &String| -> Prepared {
        let mut notes: Vec<String> = vec![];
        let Some(suite) = def.testing.suite(name) else {
            return Prepared {
                notes,
                end: End::Missing,
            };
        };
        // Targets green on the same inputs are left out, except on the periodic full run that
        // checks the keys (s707).
        let mut who = who.clone();
        who.fresh = impact.is_some_and(|impact| impact.whole(name));
        who.candidate = impact
            .and_then(Impact::change)
            .is_some_and(|change| change.replacements.contains_key(name));
        who.trust_base &= !who.candidate;
        who.cover = cover.of(def, name);
        // A suite that does not go to GitHub is not run under the batch's runner units.
        if !bound_for_github(d, &p.id, suite) {
            who.cover.release_units();
        }
        let mut left_out: Option<Suite> = None;
        let reuse = reuse && !who.fresh;
        let full = reuse && p.reuse_green && full_run_due(&p.id, p.reuse_full_hours);
        if reuse && p.reuse_green {
            if let Some((s, plan)) = batch_reuse(&who, p, def, suite, wt, full) {
                if let Some(note) = plan.note() {
                    notes.push(note);
                }
                if plan.all_reused() {
                    who.cover.release_units();
                    return Prepared {
                        notes,
                        end: End::Reused,
                    };
                }
                if !plan.reused.is_empty() {
                    left_out = Some(s);
                }
                who.reuse = Some(Arc::new(plan));
            }
        }
        let suite = left_out.as_ref().unwrap_or(suite);
        // A suite placed on GitHub queues for its own runner units, as the batch, and may move
        // to a node while it waits. One already green for this tree, or skipped, waits for none.
        let wait_from = now_ms();
        let runners =
            if (!who.fresh && proven(d, &tree, name)) || members.stop_running(d, name).is_some() {
                None
            } else {
                cover.runner_lease(d, &p.id, def, suite, members, &format!("batch {id_prefix}"))
            };
        if runners.is_some() {
            note_phase(&who, name, "wait", wait_from, now_ms(), None);
        }
        let runners = match runners {
            Some(Ok((lease, pool))) => {
                who.cover = who.cover.clone().with_runner_pool(pool);
                Some(lease)
            }
            // Skipped while it waited: `run_suite` sees the skip and runs nothing.
            Some(Err(())) if members.stop_running(d, name).is_some() => None,
            Some(Err(())) => {
                return Prepared {
                    notes,
                    end: End::Stopped,
                };
            }
            None => None,
        };
        let mut report = crate::batch_red_tests::Report::default();
        let mut res = run_suite_observed(
            &who,
            &p.path,
            &lock,
            def,
            suite,
            wt,
            &tree,
            &mut |_| {},
            Some(&mut report),
        );
        // Whatever the run did not give back as its jobs ended goes now: the next suite takes
        // its own units when it goes to GitHub.
        who.cover.release_units();
        // A run whose only red entries are scripts that never started (`not run: out of time`)
        // is unfinished, not red (#2492): the suite is run again, and the scripts that passed
        // for this tree are kept, so only the rest runs. It goes on while each pass runs more.
        let mut left_to_continue: Option<usize> = None;
        let mut passes = 0;
        while let SuiteRun::Product { failing, .. } = &res {
            let (_, not_run) = split_unrun_names(failing);
            if not_run.is_empty() || not_run.len() != failing.len() {
                break;
            }
            let before = not_run.len();
            if passes >= MAX_CONTINUE_PASSES || left_to_continue.is_some_and(|l| before >= l) {
                break;
            }
            passes += 1;
            left_to_continue = Some(before);
            res = run_suite_observed(
                &who,
                &p.path,
                &lock,
                def,
                suite,
                wt,
                &tree,
                &mut |_| {},
                Some(&mut report),
            );
            who.cover.release_units();
        }
        drop(runners);
        Prepared {
            notes,
            end: End::Ran { res, full, report },
        }
    };
    // Two suites side by side would both read the batch's runner units as held and run on the
    // same ones, and the first to end would free them under the other: give them back now, so
    // each suite that goes to GitHub asks for its own at the batch's landing rank.
    if concurrent.iter().filter(|c| **c).count() > 1 {
        who.cover.release_units();
    }
    let mut prepared: Vec<Option<Prepared>> = suites.iter().map(|_| None).collect();
    std::thread::scope(|sc| {
        let handles: Vec<_> = suites
            .iter()
            .enumerate()
            .filter(|(i, _)| concurrent[*i])
            .map(|(i, name)| (i, sc.spawn(|| one(name))))
            .collect();
        for (i, name) in suites.iter().enumerate() {
            if !concurrent[i] {
                prepared[i] = Some(one(name));
            }
        }
        for (i, h) in handles {
            prepared[i] = Some(h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
    });
    for (name, pre) in suites.iter().zip(prepared) {
        let Prepared {
            notes: pre_notes,
            end,
        } = pre.expect("every suite ran");
        out.notes.extend(pre_notes);
        let (res, full) = match end {
            End::Missing => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(format!(
                    "{name}: the landing tier names a suite the definition does not have"
                ));
                continue;
            }
            End::Reused => continue,
            End::Stopped => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(format!("{name}: stopped"));
                continue;
            }
            End::Ran { res, full, report } => {
                out.test_report.reds.extend(report.reds);
                out.test_report.passes.extend(report.passes);
                (res, full)
            }
        };
        if full && !matches!(res, SuiteRun::Gone | SuiteRun::Network { .. }) {
            note_full_run(&p.id);
        }
        // A red on the full run where reuse had said green points at the key computation: every
        // recorded key of the suite is dropped and the note says so.
        if full
            && matches!(
                res,
                SuiteRun::Product { .. }
                    | SuiteRun::Done {
                        outcome: SuiteOutcome::Failed,
                        ..
                    }
            )
        {
            if let Ok(n) = d.store.clear_target_runs(&p.id, name) {
                if n > 0 {
                    out.notes.push(format!(
                        "{name}: red on the full run with reuse off: if a reuse recorded one of its targets green, the input key missed an input (file a bug against crates/daemon/src/reuse.rs); {n} recorded keys dropped"
                    ));
                }
            }
        }
        match res {
            SuiteRun::Done {
                outcome:
                    outcome @ (SuiteOutcome::Proven
                    | SuiteOutcome::Reused
                    | SuiteOutcome::Flaky
                    | SuiteOutcome::Excused
                    | SuiteOutcome::NotSelected),
                notes,
                results,
            } => {
                if matches!(outcome, SuiteOutcome::Proven | SuiteOutcome::Reused) {
                    let names = results.as_ref().map_or_else(Vec::new, passed_names);
                    out.passed.insert(name.clone(), names);
                }
                out.notes.push(notes.join("; "))
            }
            SuiteRun::Done {
                outcome: SuiteOutcome::Skipped,
                notes,
                ..
            } => out.notes.push(match members.stop_running(d, name) {
                Some(why) => {
                    if members.land_now(d).is_some() {
                        members.note_stopped(&format!("suite:{name}"));
                    }
                    format!("{name}: {why}")
                }
                None => notes.join("; "),
            }),
            SuiteRun::Done { notes, .. } => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(notes.join("; "));
            }
            SuiteRun::Product {
                feedback, failing, ..
            } => {
                out.green = false;
                out.failed.insert(name.clone());
                if ran_out_of_time(&feedback) {
                    out.timed_out.insert(name.clone());
                    let log = cut_log_path(&who.log_dir, &who.id_prefix, name);
                    if log.exists() {
                        out.cut_logs.insert(name.clone(), log);
                    }
                }
                // Scripts that never started are no failure: red only for those that ran.
                let (ran, not_run) = split_unrun_names(&failing);
                if ran.is_empty() {
                    if !not_run.is_empty() {
                        out.notes.push(format!(
                            "{name}: unfinished, {} script(s) left to continue: they did not run (out of time), no script that ran failed",
                            not_run.len()
                        ));
                        out.unfinished.insert(name.clone(), not_run);
                    } else if let Some(names) = timeout_names(&feedback) {
                        out.unfinished.insert(name.clone(), names);
                    }
                } else {
                    if !not_run.is_empty() {
                        out.notes.push(format!(
                            "{name}: {} script(s) left to continue besides the failures",
                            not_run.len()
                        ));
                    }
                    out.failing.insert(name.clone(), ran);
                }
                out.notes.push(format!("{name}: {}", tail(&feedback, 12)));
            }
            SuiteRun::Network { line, .. } => {
                out.green = false;
                out.failed.insert(name.clone());
                let why = network_reason(name, &line);
                out.notes.push(why.clone());
                out.network = Some(why);
                break;
            }
            SuiteRun::Gone => {
                out.green = false;
                out.failed.insert(name.clone());
                out.notes.push(format!("{name}: stopped"));
            }
        }
    }
    cover.release();
    out
}

#[cfg(test)]
mod lossy_tests {
    use super::*;
    use mason_testing::ParserKind;

    fn ran_from(bytes: &[u8], code: i32) -> (Ran, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        std::fs::write(&log, bytes).unwrap();
        let ran = Ran {
            code,
            signal: 0,
            output: crate::jobs::read_lossy(&log).unwrap_or_default(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
        };
        (ran, dir)
    }

    #[test]
    fn a_stray_byte_does_not_hide_the_test_lines() {
        let suite = Suite::new("t", "x", ParserKind::Tap);
        let (ran, dir) = ran_from(b"junk \xff here\nok 1 - a\nok 2 - b\n", 0);
        assert!(ran.output.contains("ok 1 - a"));
        let j = judge_ran(&suite, &ran, dir.path());
        assert!(matches!(j.verdict, Verdict::Green), "{:?}", j.verdict);
    }

    #[test]
    fn a_stray_byte_does_not_turn_a_failure_green() {
        let suite = Suite::new("t", "x", ParserKind::Tap);
        let (ran, dir) = ran_from(b"\xff\nok 1 - a\nnot ok 2 - b\n", 1);
        let j = judge_ran(&suite, &ran, dir.path());
        assert!(matches!(j.verdict, Verdict::Red { .. }));
        // Test lines hidden behind the byte do not make a pass either.
        let (ran, dir) = ran_from(b"\xff\nnothing here\n", 0);
        let j = judge_ran(&suite, &ran, dir.path());
        assert!(!matches!(j.verdict, Verdict::Green));
    }

    #[test]
    fn a_stalled_run_is_red_with_its_reason_even_if_the_output_looks_green() {
        let suite = Suite::new("t", "x", ParserKind::Tap);
        let (mut ran, dir) = ran_from(b"ok 1 - a\nok 2 - b\n", 0);
        ran.stalled = Some("stalled: no output or CPU for 30 min".into());
        let j = judge_ran(&suite, &ran, dir.path());
        match j.verdict {
            Verdict::Red { why, .. } => assert_eq!(why, "stalled: no output or CPU for 30 min"),
            v => panic!("{v:?}"),
        }
    }
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    use mason_testing::ParserKind;

    /// What a local step host gives for a command that printed `output` and exited `code`.
    fn local(output: &str, code: i32) -> Ran {
        Ran {
            code,
            signal: 0,
            output: output.to_string(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            ran_ms: Some(12_000),
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
        }
    }

    fn finished(output: &str, code: i32) -> crate::remote::Finished {
        crate::remote::Finished {
            code,
            signal: 0,
            output: output.to_string(),
            timed_out: false,
            stop: None,
            ran_ms: Some(12_000),
            phase: None,
            run_s: None,
            timeout_min: None,
            ran_on: "ran on GitHub (ubuntu-latest), run u, picked up after 6 s".into(),
            parts: vec![],
            missing: vec![],
        }
    }

    fn remote(output: &str, code: i32) -> Ran {
        remote_ran(finished(output, code), None)
    }

    fn missing_why(ran: &Ran) -> String {
        let mut suite = Suite::new("t", "x", ParserKind::Tap);
        suite.results_file = Some("out.xml".into());
        let dir = tempfile::tempdir().unwrap();
        match judge_ran(&suite, ran, dir.path()).verdict {
            Verdict::Red { why, .. } => why,
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn a_missing_results_file_quotes_what_the_runner_recorded() {
        let mut f = finished("", 137);
        f.signal = 9;
        f.run_s = Some(900);
        f.phase = Some("run".into());
        let why = missing_why(&remote_ran(f, None));
        assert!(
            why.starts_with("the results file `out.xml` was not written"),
            "{why}"
        );
        for want in ["code 137", "signal 9", "run 900 s", "phase run"] {
            assert!(why.contains(want), "{want}: {why}");
        }
    }

    #[test]
    fn a_run_cut_off_by_the_runner_or_stalled_is_not_a_finished_run() {
        // The shape a bounded split's cut wave returns: timed out, with the shards it had.
        let mut f = finished("", -1);
        f.timed_out = true;
        f.parts = vec![part(1, 1, 101, "test a::b ... FAILED\n")];
        assert!(!run_finished(&remote_ran(f, None)));
        // A cut run with no shard parts, as one runner's job cut at its limit.
        let mut f = finished("test a::b ... FAILED\n", -1);
        f.timed_out = true;
        assert!(!run_finished(&remote_ran(f, None)));
        let mut stalled = local("", 0);
        stalled.stalled = Some("stalled: no output or CPU for 30 min".into());
        assert!(!run_finished(&stalled));
        assert!(run_finished(&remote("test a ... ok\n", 0)));
        assert!(run_finished(&local("", 1)));
    }

    #[test]
    fn a_cut_run_names_its_timeout_and_no_placeholder_code() {
        let mut f = finished("", -1);
        f.signal = 9;
        f.timed_out = true;
        f.timeout_min = Some(15);
        let why = missing_why(&remote_ran(f, None));
        assert!(why.contains("timeout-minutes (15 min)"), "{why}");
        assert!(!why.contains("code -1"), "{why}");
    }

    #[test]
    fn a_run_that_used_its_whole_limit_says_so() {
        let mut f = finished("", 1);
        f.ran_ms = Some(900_000);
        f.run_s = Some(850);
        f.timeout_min = Some(15);
        let why = missing_why(&remote_ran(f, None));
        assert!(why.contains("timeout-minutes (15 min)"), "{why}");
    }

    #[test]
    fn a_local_run_keeps_the_old_missing_results_note() {
        let why = missing_why(&local("", 1));
        assert!(
            why.starts_with("the results file `out.xml` was not written ("),
            "{why}"
        );
        assert!(why.ends_with(')'), "{why}");
        assert!(!why.contains("command ended"), "{why}");
    }

    fn part(shard: u32, listed: u32, code: i32, output: &str) -> crate::shards::Part {
        crate::shards::Part {
            shard,
            listed,
            code,
            signal: 0,
            output: output.to_string(),
            run_s: 1,
            build_s: 1,
        }
    }

    /// A suite with cargo's lines and a minimum, as `cargo-workspace` has.
    fn cargo_suite(min_tests: u32) -> Suite {
        let mut s = Suite::new("cargo", "x", ParserKind::Regex);
        s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
        s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
        s.min_tests = min_tests;
        s
    }

    fn sharded(parts: Vec<crate::shards::Part>, suite: &Suite) -> Ran {
        let mut f = finished("", 0);
        f.parts = parts;
        remote_ran(f, Some(suite))
    }

    #[test]
    fn three_shards_are_judged_as_the_one_combined_output() {
        let suite = cargo_suite(4);
        let dir = tempfile::tempdir().unwrap();
        let outs = [
            "test a ... ok\ntest b ... ok\n",
            "test c ... ok\n",
            "test d ... ok\n",
        ];
        let merged = sharded(
            outs.iter()
                .enumerate()
                .map(|(i, o)| part(i as u32 + 1, if i == 0 { 2 } else { 1 }, 0, o))
                .collect(),
            &suite,
        );
        let whole = remote(&outs.concat(), 0);
        assert!(same(&merged, &whole));
        let (jm, jw) = (
            judge_ran(&suite, &merged, dir.path()),
            judge_ran(&suite, &whole, dir.path()),
        );
        assert_eq!(jm.verdict, jw.verdict);
        assert_eq!(jm.verdict, Verdict::Green);
        assert_eq!(jm.results.executed(), 4);
        // `min_tests` applies to the merge: three tests of four are too few.
        let few = judge_ran(&cargo_suite(5), &merged, dir.path());
        assert!(matches!(
            few.verdict,
            Verdict::Vacuous { .. } | Verdict::Red { .. }
        ));
    }

    #[test]
    fn a_red_shard_names_its_failing_tests_and_an_empty_shard_is_red_whatever_the_count() {
        let suite = cargo_suite(2);
        let dir = tempfile::tempdir().unwrap();
        let red = sharded(
            vec![
                part(1, 1, 0, "test a ... ok\n"),
                part(2, 2, 101, "test b ... FAILED\ntest c ... ok\n"),
            ],
            &suite,
        );
        let j = judge_ran(&suite, &red, dir.path());
        assert!(matches!(j.verdict, Verdict::Red { .. }));
        assert_eq!(j.results.failed_names(), vec!["b".to_string()]);
        // Shard 3 ran none of its 140 tests, yet the other two pass `min_tests`.
        let empty = sharded(
            vec![
                part(1, 1, 0, "test a ... ok\ntest b ... ok\n"),
                part(2, 1, 0, "test c ... ok\n"),
                part(3, 140, 0, "error: no runner\n"),
            ],
            &suite,
        );
        let j = judge_ran(&suite, &empty, dir.path());
        assert!(matches!(j.verdict, Verdict::Red { .. }), "{:?}", j.verdict);
        assert!(j.output.contains("shard 3 ran 0 of 140 tests"));
    }

    fn same(a: &Ran, b: &Ran) -> bool {
        (
            a.code,
            a.signal,
            &a.output,
            a.stop,
            a.timed_out,
            &a.stalled,
            a.ran_ms,
            a.narrowed,
        ) == (
            b.code,
            b.signal,
            &b.output,
            b.stop,
            b.timed_out,
            &b.stalled,
            b.ran_ms,
            b.narrowed,
        )
    }

    #[test]
    fn a_remote_run_is_the_same_ran_and_is_judged_the_same_as_a_local_one() {
        let suite = Suite::new("t", "x", ParserKind::Tap);
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("ok 1 - a\nok 2 - b\n", 0),
            ("ok 1 - a\nnot ok 2 - b\n", 1),
            ("nothing ran here\n", 0),
        ];
        let mut kinds = vec![];
        for (out, code) in cases {
            let (l, r) = (local(out, code), remote(out, code));
            assert!(same(&l, &r));
            assert!(r.ran_on.as_deref().is_some_and(|w| w.contains("GitHub")));
            let (jl, jr) = (
                judge_ran(&suite, &l, dir.path()),
                judge_ran(&suite, &r, dir.path()),
            );
            assert_eq!(jl.verdict, jr.verdict);
            assert_eq!(jl.results.failed_names(), jr.results.failed_names());
            assert_eq!(jl.results.executed(), jr.results.executed());
            kinds.push(match jr.verdict {
                Verdict::Green => "green",
                Verdict::Red { .. } => "red",
                Verdict::Vacuous { .. } => "vacuous",
            });
            if code == 1 {
                assert_eq!(jr.results.failed_names().len(), 1);
            }
        }
        assert_eq!(kinds, ["green", "red", "vacuous"]);
    }
}

#[cfg(test)]
mod results_file_tests {
    use super::*;

    #[test]
    fn a_wildcard_results_file_reads_every_matching_file_and_a_plain_one_reads_itself() {
        // On 2026-11-14 star's test-desktop (`star-desktop/build/test-results/test/*.xml`)
        // had never been green: the pattern was opened as a file name.
        let dir = tempfile::tempdir().unwrap();
        let res = dir.path().join("build/test-results/test");
        std::fs::create_dir_all(&res).unwrap();
        std::fs::write(res.join("TEST-b.xml"), "<testcase name=\"b\"/>").unwrap();
        std::fs::write(res.join("TEST-a.xml"), "<testcase name=\"a\"/>").unwrap();
        std::fs::write(res.join("output.bin"), "not results").unwrap();
        let pattern = "build/test-results/test/*.xml";
        let paths = results_paths(dir.path(), pattern);
        assert_eq!(paths, vec![res.join("TEST-a.xml"), res.join("TEST-b.xml")]);
        let text = read_results(dir.path(), pattern).unwrap();
        assert!(
            text.contains("name=\"a\"") && text.contains("name=\"b\""),
            "{text}"
        );
        assert!(!text.contains("not results"));
        // A plain path is the file itself, read as before.
        assert_eq!(
            read_results(dir.path(), "build/test-results/test/TEST-a.xml").unwrap(),
            "<testcase name=\"a\"/>\n"
        );
        // Removing before a run takes every match and leaves the rest.
        remove_results(dir.path(), pattern);
        assert!(results_paths(dir.path(), pattern).is_empty());
        assert!(res.join("output.bin").exists());
        // No match reads as "not written", as a missing plain file does.
        assert!(read_results(dir.path(), pattern).is_err());
        assert!(read_results(dir.path(), "missing.xml").is_err());
    }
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

    #[test]
    fn the_riskiest_tests_rank_first_without_known_reds_and_capped() {
        let sight = |t: u64, test: &str| (t, "cargo".to_string(), test.to_string(), 1);
        let row = |s: &str, test: &str| (s.to_string(), test.to_string(), 1);
        let risk = fail_risk(
            "cargo",
            &[sight(1, "b"), sight(2, "b"), sight(1, "c"), sight(1, "q")],
            &[row("cargo", "a"), row("other", "z")],
            &[row("cargo", "c")],
        );
        assert_eq!(rank_by_risk(&risk, &strs(&["q"])), strs(&["b", "c", "a"]));
        let many = (0..50).map(|i| (format!("t{i:02}"), 1)).collect();
        assert_eq!(rank_by_risk(&many, &[]).len(), FAIL_FIRST_CAP);
    }

    #[test]
    fn history_runs_first_within_the_pick_and_reds_by_name() {
        let mut s = cargo_suite();
        s.narrowed = true;
        s.command = "cargo test -p a --lib".into();
        let groups = strs(&["-p a --lib", "-p a --test it -- m::"]);
        let history = [("m::fragile".to_string(), 2)].into_iter().collect();
        let f = first_phase(&s, Some(&groups), &[], &history, &[]).unwrap();
        assert!(!f.required);
        assert_eq!(f.names, strs(&["m::fragile"]));
        // Both targets of the pick, filtered to the name; the module filter is gone.
        assert!(f.suite.command.contains("-p a --lib"));
        assert!(f.suite.command.contains("-p a --test it "));
        assert!(f.suite.command.contains("--exact 'm::fragile'"));
        assert!(!f.suite.command.contains("m:: "));
        assert!(f.suite.narrowed && f.suite.dev_shard_command.is_none());
        // The task's own reds run with the rerun template, wherever they are.
        let f = first_phase(&s, Some(&groups), &strs(&["x::red"]), &history, &[]).unwrap();
        assert!(f.required);
        assert_eq!(f.suite.command, "cargo test -- --exact 'x::red'");
        // Nothing risky, or no rerun template: one run, as before.
        assert!(first_phase(&s, Some(&groups), &[], &Default::default(), &[]).is_none());
        s.rerun = None;
        assert!(first_phase(&s, Some(&groups), &strs(&["x"]), &history, &[]).is_none());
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

    /// Runs the phases with a fake runner: what ran, in order, and the outcome.
    fn phases(required: bool, first: fn() -> SuiteRun) -> (Vec<String>, Phased) {
        let s = cargo_suite();
        let history = [("fragile".to_string(), 2)].into_iter().collect();
        let reds = if required { strs(&["fragile"]) } else { vec![] };
        let f = first_phase(&s, None, &reds, &history, &[]).unwrap();
        let mut ran = vec![];
        let p = run_phases(Some(&f), &mut |part| match part {
            Some(p1) => {
                ran.push(p1.command.clone());
                first()
            }
            None => {
                ran.push("rest".into());
                green()
            }
        });
        (ran, p)
    }

    #[test]
    fn a_red_in_the_first_phase_ends_the_round_before_the_rest() {
        let (ran, p) = phases(false, || product(&["fragile"], None));
        assert_eq!(ran, strs(&["cargo test -- --exact 'fragile'"]));
        assert!(p.red_first);
        match p.ran {
            SuiteRun::Product {
                feedback, failing, ..
            } => {
                assert!(feedback.contains("the log") && feedback.contains("fail-first"));
                assert_eq!(failing, strs(&["fragile"]));
            }
            _ => panic!("not red"),
        }
        // A red of the task's own tests with no names (a hang, a build) ends it too.
        let (ran, p) = phases(true, || product(&[], Some(RedKind::Nameless)));
        assert_eq!(ran.len(), 1);
        assert!(p.red_first);
    }

    #[test]
    fn anything_but_a_red_runs_the_whole_pick_after_the_first_phase() {
        let flaky = || SuiteRun::Done {
            outcome: SuiteOutcome::Flaky,
            results: None,
            notes: strs(&["flaked"]),
        };
        for first in [green as fn() -> SuiteRun, flaky] {
            for required in [false, true] {
                let (ran, p) = phases(required, first);
                assert_eq!(ran.len(), 2);
                assert_eq!(ran[1], "rest");
                assert!(!p.red_first);
            }
        }
        // A run that matched no test proves nothing either way: the pick runs.
        let none = || product(&[], Some(RedKind::Vacuous));
        assert_eq!(phases(true, none).0.len(), 2);
        // A build that fails for history tests is left to the whole pick to report.
        let build = || product(&[], Some(RedKind::Nameless));
        assert_eq!(phases(false, build).0.len(), 2);
        // With no first phase the pick runs once.
        let mut ran = 0;
        run_phases(None, &mut |part| {
            assert!(part.is_none());
            ran += 1;
            green()
        });
        assert_eq!(ran, 1);
    }

    #[test]
    fn a_red_round_narrows_only_when_its_reds_run_first() {
        let pick = || Some((cargo_suite(), "narrowed".to_string(), None));
        let reds = strs(&["x"]);
        assert!(matches!(
            package_step(Some(&reds), true, pick),
            StepNarrow::Run(..)
        ));
        // No first phase (the last round, no rerun), reds with no names, or too many: whole.
        let many: Vec<String> = (0..=FAIL_FIRST_CAP).map(|i| i.to_string()).collect();
        for (r, first) in [(&reds, false), (&Vec::new(), true), (&many, true)] {
            assert!(matches!(
                package_step(Some(r), first, pick),
                StepNarrow::Whole
            ));
        }
        // A change that cannot be read runs whole.
        for r in [Some(&reds), None] {
            assert!(matches!(package_step(r, true, || None), StepNarrow::Whole));
        }
    }

    #[test]
    fn a_failed_test_name_belongs_to_its_unit() {
        assert!(red_in_unit("tests::foo::bar", "foo"));
        assert!(red_in_unit("foo", "foo"));
        assert!(!red_in_unit("tests::baz", "foo"));
    }

    #[test]
    fn a_base_run_is_placed_by_its_suite_so_a_windows_suite_is_not_read_on_ubuntu() {
        // Batch #1619 (2026-12-15): the base run of `windows-check` was given no place, went to the
        // default Ubuntu runner, read green, and the batch was blamed for develop's Windows break.
        let mut suite = Suite::new("windows-check", "x", ParserKind::Regex);
        suite.runs_on = Some("windows-2022".into());
        for task in [None, Some(TaskId(7))] {
            let (t, s) = place_of_run(task, &suite).expect("a base run always has a place");
            assert_eq!(t, task);
            assert_eq!(s.runs_on.as_deref(), Some("windows-2022"));
        }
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
mod land_now_debt_tests {
    use super::*;
    use mason_testing::ParserKind;

    #[test]
    fn a_forced_or_land_now_debt_owes_the_suites_of_the_tier_it_skipped() {
        let mut def = Definition::empty();
        for n in ["unit", "integration", "smoke"] {
            def.testing.suites.push(Suite::new(n, "x", ParserKind::Tap));
        }
        let tier = vec!["integration".to_string(), "smoke".to_string()];
        for scope in ["landing:force", "landing:land_now"] {
            let names: Vec<String> = debt_suites(&def, &tier, scope)
                .into_iter()
                .map(|s| s.name)
                .collect();
            assert_eq!(names, ["integration", "smoke"], "{scope}");
        }
        // A tier that names a suite the definition lost owes the rest, not an error.
        let gone = vec!["integration".to_string(), "removed".to_string()];
        assert_eq!(debt_suites(&def, &gone, "landing:force").len(), 1);
        // Other scopes are as before.
        assert_eq!(debt_suites(&def, &tier, "suite:unit").len(), 1);
        assert!(debt_suites(&def, &tier, "landing:other").is_empty());
    }

    #[test]
    fn a_ci_scope_names_the_workflow_or_ci() {
        // `ci:` debts are paid by running CI on the base, not by suites.
        let def = Definition::empty();
        assert!(debt_suites(&def, &[], "ci:build").is_empty());
    }
}

#[cfg(test)]
mod alone_tests {
    use super::*;
    use mason_testing::ParserKind;
    use std::collections::{BTreeMap, BTreeSet};

    fn def(rerun: Option<&str>) -> Definition {
        let mut def = Definition::empty();
        let mut s = Suite::new("cw", "cargo test", ParserKind::Tap);
        s.rerun = rerun.map(String::from);
        def.testing.suites.push(s);
        def
    }

    fn red(names: &[&str]) -> (BTreeSet<String>, BTreeMap<String, Vec<String>>) {
        let failed: BTreeSet<String> = ["cw".to_string()].into();
        let mut m = BTreeMap::new();
        if !names.is_empty() {
            m.insert(
                "cw".to_string(),
                names.iter().map(|n| n.to_string()).collect(),
            );
        }
        (failed, m)
    }

    #[test]
    fn a_red_runs_alone_only_when_every_red_suite_has_names_and_a_rerun_template() {
        let (f, n) = red(&["a::b"]);
        assert!(can_run_alone(&def(Some("t -- {tests}")), &f, &n));
        // No readable names: the whole suite, as before.
        let (f, none) = red(&[]);
        assert!(!can_run_alone(&def(Some("t -- {tests}")), &f, &none));
        // No rerun template: the whole suite.
        let (f, n) = red(&["a::b"]);
        assert!(!can_run_alone(&def(None), &f, &n));
        // A red the names do not cover (a lint, a floor) is not searched on tests alone.
        let mut f2 = f.clone();
        f2.insert("lint".into());
        assert!(!can_run_alone(&def(Some("t -- {tests}")), &f2, &n));
    }

    #[test]
    fn the_rerun_command_names_the_tests_and_runs_them_one_at_a_time_when_asked() {
        let d = def(Some("cargo test -- --exact {tests}"));
        let s = d.testing.suite("cw").unwrap();
        let t = vec!["a::b".to_string(), "c::d".to_string()];
        assert_eq!(
            rerun_command(s, &t, false),
            "cargo test -- --exact 'a::b' 'c::d'"
        );
        assert_eq!(
            rerun_command(s, &t, true),
            "cargo test -- --exact 'a::b' 'c::d' --test-threads=1"
        );
        // Without a `--` there is nowhere to put a libtest flag.
        let d = def(Some("run {tests}"));
        assert_eq!(
            rerun_command(d.testing.suite("cw").unwrap(), &t, true),
            "run 'a::b' 'c::d'"
        );
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    #[test]
    fn the_tests_still_running_at_the_kill_are_the_slow_ones_with_no_result() {
        let out = "test a ... ok\ntest b has been running for over 60 seconds\ntest c has been running for over 60 seconds\ntest b has been running for over 120 seconds\ntest c ... ok <61.2s>\n";
        assert_eq!(still_running(out), vec!["b".to_string()]);
        assert!(still_running("1..1\nok 1 - x\n").is_empty());
    }

    #[test]
    fn a_timeout_feedback_gives_its_names_and_another_red_gives_none() {
        let f = format!(
            "`s` is red ({RAN_OUT_OF_TIME}).\n{STILL_RUNNING}a::b, c.\nLast output of `s`:\n"
        );
        assert_eq!(
            timeout_names(&f),
            Some(vec!["a::b".to_string(), "c".to_string()])
        );
        let none = format!("`s` is red ({RAN_OUT_OF_TIME}).\nLast output of `s`:\n");
        assert_eq!(timeout_names(&none), Some(vec![]));
        assert_eq!(timeout_names("`s` is red (3 tests failed).\n"), None);
    }
}

#[cfg(test)]
mod narrow_batch_tests {
    use super::*;
    use mason_testing::ParserKind;

    fn git_in(d: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(d)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn put(d: &Path, p: &str, s: &str) {
        let f = d.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, s).unwrap();
    }

    /// Three crates, `a`, `b` and `c`, one commit: the base. (A pick of `a` and `b` does not
    /// cover every package, so it stays narrowed.)
    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        put(
            r,
            "Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
        );
        for n in ["a", "b", "c"] {
            put(
                r,
                &format!("crates/{n}/Cargo.toml"),
                &format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            );
            put(r, &format!("crates/{n}/src/lib.rs"), "");
        }
        git_in(r, &["init", "-q"]);
        git_in(r, &["add", "-A"]);
        git_in(r, &["commit", "-q", "-m", "base"]);
        d
    }

    fn base(d: &Path) -> String {
        git::run(d, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string()
    }

    fn commit(d: &Path, file: &str) {
        put(d, file, "// changed\n");
        git_in(d, &["add", "-A"]);
        git_in(d, &["commit", "-q", "-m", "change"]);
    }

    fn suite() -> Suite {
        let mut s = Suite::new("cw", "cargo test --workspace", ParserKind::Tap);
        s.dev_command = Some("cargo test {tests_for_change}".into());
        s
    }

    #[test]
    fn a_batch_touching_one_crate_runs_the_narrowed_command_over_the_union() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "crates/a/src/lib.rs");
        let (s, note) = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap();
        assert!(s.narrowed);
        assert!(s.command.starts_with("cargo test "), "{}", s.command);
        assert!(s.command.contains("-p a"), "{}", s.command);
        assert!(!s.command.contains("-p b"), "{}", s.command);
        assert!(note.contains("scheduled full test"), "{note}");
        // A second commit in the other crate joins the union.
        commit(d.path(), "crates/b/src/lib.rs");
        let (s, _) = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap();
        assert!(
            s.command.contains("-p a") && s.command.contains("-p b"),
            "{}",
            s.command
        );
    }

    /// The cargo-workspace suite with this repository's own templates (.mason/mason.toml).
    fn real_suite() -> Suite {
        let run = r#"--config 'target."cfg(unix)".runner=["env","RUSTC_BOOTSTRAP=1"]' -- -Z unstable-options --report-time"#;
        let mut s = Suite::new(
            "cargo-workspace",
            &format!(r#"RUSTDOC="$PWD/scripts/rustdoc-bootstrap.sh" {{project_test}} {run}"#),
            ParserKind::Tap,
        );
        s.build = Some("{project_test} --no-run".into());
        s.rerun = Some("{project_test} -- --exact {tests}".into());
        s.dev_command = Some(format!(
            r#": {{packages}}; RUSTDOC="$PWD/scripts/rustdoc-bootstrap.sh" {{project_test}} {{tests_for_change}} {run}"#
        ));
        s.dev_build = Some(": {packages}; {project_test} {tests_for_change} --no-run".into());
        s.dev_shard_command = Some(format!(
            r#"RUSTDOC="$PWD/scripts/rustdoc-bootstrap.sh" python3 -I scripts/test-shard.py -- {{project_test}} {{tests_for_change}} {run}"#
        ));
        s
    }

    const PROJECT_TEST: &str = "cargo test --workspace --no-fail-fast --target-dir X";

    /// `real_suite` narrowed to the batch `base..HEAD` plus `extra`, then filled as `run_suite`
    /// fills it; asserts no command left carries `--workspace` and each names every group.
    fn narrowed_then_filled(d: &Path, b: &str, extra: &[String], groups: &[&str]) -> Suite {
        let (s, _, _) =
            narrow_for_batch_plus(&Definition::empty(), &real_suite(), d, b, extra, None).unwrap();
        let s = with_project_test(&s, Some(PROJECT_TEST)).unwrap();
        let mut cmds = vec![("command", s.command.clone())];
        cmds.extend(s.build.clone().map(|b| ("build", b)));
        cmds.extend(
            s.dev_shard_command
                .clone()
                .map(|c| ("dev_shard_command", c)),
        );
        for (what, c) in &cmds {
            assert!(!c.contains("--workspace"), "{what}: {c}");
            assert!(c.contains("--target-dir X"), "{what}: {c}");
            for g in groups {
                assert!(c.contains(g), "{what} lacks `{g}`: {c}");
            }
        }
        // A rerun names its tests exactly and keeps the whole form.
        assert!(s.rerun.as_deref().unwrap().contains("--workspace"));
        assert_eq!(workspace_widens_groups(&s), None);
        s
    }

    #[test]
    fn s2287_a_narrowed_batch_of_two_package_groups_has_no_workspace_after_the_fill() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "crates/a/src/lib.rs");
        commit(d.path(), "crates/b/src/lib.rs");
        let s = narrowed_then_filled(d.path(), &b, &[], &["-p a", "-p b"]);
        assert!(s.dev_shard_command.is_some(), "whole packages shard");
    }

    #[test]
    fn s2287_a_narrowed_lib_group_has_no_workspace_after_the_fill() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "crates/a/src/lib.rs");
        narrowed_then_filled(d.path(), &b, &["-p b --lib".to_string()], &["-p b --lib"]);
    }

    #[test]
    fn s2287_a_narrowed_filtered_test_group_has_no_workspace_after_the_fill() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "crates/a/src/lib.rs");
        let s = narrowed_then_filled(
            d.path(),
            &b,
            &["-p b --test it -- filter::".to_string()],
            &["-p b --test it"],
        );
        // The build builds the target; the command also filters it.
        assert!(s.command.contains("filter::"), "{}", s.command);
    }

    #[test]
    fn s2287_a_whole_suite_keeps_workspace_after_the_fill() {
        let s = with_project_test(&real_suite(), Some(PROJECT_TEST)).unwrap();
        assert!(s.command.contains("--workspace"), "{}", s.command);
        assert!(s.build.unwrap().contains("--workspace"));
    }

    #[test]
    fn s2287_a_narrowed_suite_with_workspace_and_a_group_is_refused() {
        let mut s = Suite::new(
            "cargo-workspace",
            "cargo test --workspace -p a",
            ParserKind::Tap,
        );
        s.narrowed = true;
        let why = workspace_widens_groups(&s).expect("refused");
        assert!(why.contains("cargo-workspace"), "{why}");
        assert!(why.contains("--workspace"), "{why}");
        assert!(why.contains("command"), "{why}");
        // The build alone is refused too.
        s.command = "cargo test -p a".into();
        s.build = Some("cargo test --workspace -p a --no-run".into());
        assert!(workspace_widens_groups(&s).unwrap().contains("build"));
        // A whole suite's `--workspace` and a narrowed one without it are fine.
        s.build = Some("cargo test -p a --no-run".into());
        assert_eq!(workspace_widens_groups(&s), None);
        s.narrowed = false;
        s.command = "cargo test --workspace -p a".into();
        assert_eq!(workspace_widens_groups(&s), None);
    }

    #[test]
    fn s2311_a_batch_touching_every_members_manifest_runs_whole() {
        let d = repo();
        let b = base(d.path());
        for n in ["a", "b", "c"] {
            put(
                d.path(),
                &format!("crates/{n}/Cargo.toml"),
                &format!("[package]\nname = \"{n}\"\nversion = \"0.2.0\"\nedition = \"2021\"\n"),
            );
        }
        git_in(d.path(), &["add", "-A"]);
        git_in(d.path(), &["commit", "-q", "-m", "versions"]);
        let why = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap_err();
        assert!(why.contains("every package"), "{why}");
    }

    #[test]
    fn s2311_a_batch_of_two_of_three_crates_runs_them_in_one_command() {
        let d = repo();
        let b = base(d.path());
        // A crate's manifest runs the crate whole: a plain `-p` group each.
        for n in ["a", "b"] {
            put(
                d.path(),
                &format!("crates/{n}/Cargo.toml"),
                &format!("[package]\nname = \"{n}\"\nversion = \"0.2.0\"\nedition = \"2021\"\n"),
            );
        }
        git_in(d.path(), &["add", "-A"]);
        git_in(d.path(), &["commit", "-q", "-m", "versions"]);
        let (s, note) = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap();
        assert_eq!(s.command, "cargo test -p a -p b", "{}", s.command);
        assert!(note.contains("narrowed to 2 packages in one run"), "{note}");
    }

    #[test]
    fn a_batch_touching_cargo_lock_runs_whole() {
        let d = repo();
        let b = base(d.path());
        commit(d.path(), "Cargo.lock");
        let why = narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).unwrap_err();
        assert!(why.contains("Cargo.lock"), "{why}");
    }

    #[test]
    fn an_empty_union_and_a_suite_without_a_dev_command_run_whole() {
        let d = repo();
        let b = base(d.path());
        assert!(narrow_for_batch(&Definition::empty(), &suite(), d.path(), &b).is_err());
        commit(d.path(), "crates/a/src/lib.rs");
        let mut s = suite();
        s.dev_command = None;
        assert!(narrow_for_batch(&Definition::empty(), &s, d.path(), &b).is_err());
    }

    #[test]
    fn narrowed_suite_drops_the_whole_suites_total() {
        let mut s = SubProgress {
            total: Figure::expected(2356),
            ..SubProgress::default()
        };
        forget_whole_total(&mut s);
        assert_eq!(s.total, Figure::default());
    }

    #[test]
    fn narrowed_suite_keeps_a_reported_total() {
        let mut s = SubProgress {
            total: Figure::reported(337),
            ..SubProgress::default()
        };
        forget_whole_total(&mut s);
        assert_eq!(s.total, Figure::reported(337));
    }
}

#[cfg(test)]
mod batch_cover_tests {
    use super::*;

    fn needs(items: &[(&str, u32)]) -> Needs {
        Needs::of(items)
    }

    /// s943: a run is covered only when the batch's lease really holds its slots.
    #[test]
    fn a_batch_cover_holds_only_what_the_lease_holds() {
        let none = BatchCover::default();
        assert!(
            !none.holds(&needs(&[("test-suite", 1)])),
            "no lease, no cover"
        );
        assert!(!none.holds(&Needs::default()), "no lease: not even nothing");

        let lease = BatchCover {
            owner: None,
            held: Some(needs(&[("test-suite", 2), ("compile", 1)])),
            pool: None,
        };
        assert!(lease.holds(&needs(&[("test-suite", 1)])));
        assert!(lease.holds(&needs(&[("test-suite", 2), ("compile", 1)])));
        assert!(!lease.holds(&needs(&[("test-suite", 3)])), "more than held");
        assert!(!lease.holds(&needs(&[("test-small", 1)])), "another slot");
        assert!(!lease.holds(&Needs {
            exclusive: true,
            ..Default::default()
        }));
    }
}

#[cfg(test)]
mod batch_pool_tests {
    use super::*;

    fn lease_of(b: &Arc<crate::sched::Broker>) -> crate::sched::Lease {
        b.acquire(
            TaskId(1),
            "batch #1",
            mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
            Needs::of(&[("compile", 1), ("gha", 2)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap()
    }

    /// A batch holds runner units while its suites are on GitHub: when one is not, the units go
    /// back (and the next in line gets them) while the lease keeps its slots of this machine.
    #[test]
    fn a_batch_gives_its_runner_units_back_when_a_suite_runs_elsewhere_and_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 2, 1, 0);
        let lease = lease_of(&b);
        let pool = BatchPool::new(&lease).expect("the lease holds runner units");
        let cover = BatchCover {
            owner: None,
            held: Some(Needs::of(&[("compile", 1)])),
            pool: Some(pool),
        };
        let run = cover.of(&Definition::empty(), "unit");
        assert!(run.units_held(), "a run just after the hold has its units");
        assert_eq!(b.used("gha"), 2);
        let waiting = crate::sched::tests::queue_gha(&b, 7);
        assert!(!crate::sched::tests::is_held(&b, waiting));
        // A node or this machine takes the suite: the units are not its.
        run.release_units();
        assert!(!run.units_held());
        assert!(crate::sched::tests::is_held(&b, waiting));
        assert_eq!(b.used("gha"), 1, "only the waiter holds one");
        assert_eq!(b.used("compile"), 1, "the batch keeps its local slot");
        // The next suite sees that its units are gone.
        assert!(!cover.of(&Definition::empty(), "next").units_held());
        // Again gives nothing back twice.
        cover.release();
        assert_eq!(b.used("gha"), 1);
        drop(lease);
        assert_eq!(b.used("compile"), 0);
    }

    /// A lease without runner units has no pool, and a cover without one holds as it was granted.
    #[test]
    fn a_batch_without_runner_units_has_nothing_to_give_back() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 2, 1, 0);
        let lease = b
            .acquire(
                TaskId(1),
                "batch #1",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        assert!(BatchPool::new(&lease).is_none());
        assert!(Cover::default().units_held());
        Cover::default().release_units();
    }
}

#[cfg(test)]
mod raise_total_tests {
    use super::*;

    fn sub(done: u64, total: Figure) -> SubProgress {
        SubProgress {
            name: "core".into(),
            unit: "tests".into(),
            done: Figure::counted(done),
            total,
            jobs: None,
        }
    }

    /// #959: a count past an expected or minimum total raises it; a reported total stays.
    #[test]
    fn a_count_past_an_expected_total_raises_it() {
        let mut s = sub(184, Figure::expected(181));
        raise_total(&mut s);
        assert_eq!((s.total.value, s.total.source), (184, Source::Expected));
        let mut s = sub(10, Figure::minimum(5));
        raise_total(&mut s);
        assert_eq!(s.total.value, 10);
        let mut s = sub(184, Figure::reported(181));
        raise_total(&mut s);
        assert_eq!(s.total.value, 181);
        let mut s = sub(100, Figure::expected(181));
        raise_total(&mut s);
        assert_eq!(s.total.value, 181);
    }
}

#[cfg(test)]
mod narrowed_shard_tests {
    use super::*;
    use crate::scope::Narrow;

    fn suite() -> Suite {
        let mut s = Suite::new(
            "cargo-workspace",
            "cargo test",
            mason_testing::ParserKind::Tap,
        );
        s.shards = 2;
        s.shard_command = Some("python3 -I scripts/test-shard.py -- cargo test".into());
        s.dev_shard_command =
            Some("python3 -I scripts/test-shard.py -- cargo test {tests_for_change}".into());
        s
    }

    fn targets(n: usize) -> Narrow {
        Narrow::Targets((0..n).map(|i| format!("-p c{i} --lib")).collect())
    }

    #[test]
    fn three_targets_split_with_the_shard_script_in_front_of_each_cargo_command() {
        let cmd = dev_shard_for(&suite(), &targets(3)).expect("split");
        for i in 0..3 {
            assert!(cmd.contains(&format!("-p c{i} --lib")), "{cmd}");
        }
        assert_eq!(cmd.matches("test-shard.py").count(), 3, "{cmd}");
        assert!(!cmd.contains('{'), "{cmd}");
    }

    #[test]
    fn a_name_filtered_pick_or_a_suite_without_the_key_stays_on_one_runner() {
        let filtered = Narrow::Targets(vec!["-p a --lib -- some::module".into()]);
        assert_eq!(dev_shard_for(&suite(), &filtered), None);
        let mut s = suite();
        s.dev_shard_command = None;
        assert_eq!(dev_shard_for(&s, &targets(3)), None);
    }

    #[test]
    fn a_step_pick_with_a_lib_filter_splits_and_says_so_only_when_long() {
        let n = Narrow::Targets(vec!["-p a --lib -- a:: b::".into(), "-p b --lib".into()]);
        let m = |a: u64, b: u64| {
            std::collections::BTreeMap::from([("a".to_string(), a), ("b".to_string(), b)])
        };
        let (cmd, note) = dev_shard_noted(&suite(), &n, Some(&m(20 * 60_000, 10 * 60_000)), false);
        assert!(cmd.expect("split").contains("a:: b::"));
        let note = note.expect("note");
        assert!(note.contains("estimated 30 min, over 15"), "{note}");
        let (cmd, note) = dev_shard_noted(&suite(), &n, Some(&m(60_000, 60_000)), false);
        assert!((cmd, note) == (None, None));
        let (cmd, note) = dev_shard_noted(&suite(), &n, None, false);
        assert!((cmd, note) == (None, None));
    }

    #[test]
    fn a_pick_with_a_bin_group_splits_and_says_so_when_long() {
        let n = Narrow::Targets(vec![
            "-p a --bin masond -- x:: y::".into(),
            "-p b --lib".into(),
        ]);
        let m = std::collections::BTreeMap::from([
            ("masond".to_string(), 20 * 60_000),
            ("b".to_string(), 10 * 60_000),
        ]);
        let (cmd, note) = dev_shard_noted(&suite(), &n, Some(&m), false);
        assert!(cmd.expect("split").contains("x:: y::"));
        assert!(note.expect("note").contains("over 15"));
    }

    #[test]
    fn a_filtered_pick_splits_only_when_its_recorded_time_is_over_the_threshold() {
        let filtered = Narrow::Targets(vec![
            "-p a --lib -- some::module".into(),
            "-p b --lib".into(),
            "-p c --lib".into(),
        ]);
        let long = Some(40 * 60 * 1000);
        let cmd = dev_shard_for_long(&suite(), &filtered, long).expect("split");
        assert_eq!(cmd.matches("test-shard.py").count(), 3, "{cmd}");
        assert!(cmd.contains("some::module") && !cmd.contains('{'), "{cmd}");
        assert_eq!(
            dev_shard_for_long(&suite(), &filtered, Some(10 * 60 * 1000)),
            None
        );
        assert_eq!(dev_shard_for_long(&suite(), &filtered, None), None);
        // A pick that already splits does so whatever its time.
        assert!(dev_shard_for_long(&suite(), &targets(2), None).is_some());
    }

    /// The suite as `.mason/mason.toml` defines it: the shard script is named through the gate
    /// scripts' `${MASON_GATES:-.}`, a brace that is no unfilled placeholder.
    fn gated_suite() -> Suite {
        let mut s = suite();
        s.shards = 8;
        s.dev_shard_command = Some(
            "python3 -I \"${MASON_GATES:-.}/scripts/test-shard.py\" -- cargo test {tests_for_change}"
                .into(),
        );
        s
    }

    #[test]
    fn the_rerun_of_a_cut_off_pick_runs_the_rest_and_a_named_hang_forces_a_split_of_its_own() {
        let mut base = gated_suite();
        base.dev_command = Some("cargo test {tests_for_change}".into());
        let mut picked = base.clone();
        picked.narrowed = true;
        picked.command = "cargo test -p a --lib".into();
        let rest = vec!["-p a --lib -- one::".to_string()];
        // A small filtered pick with no recorded time stays on one runner.
        let s = narrow_for_cut_rest(&base, &picked, &rest, &[], None).unwrap();
        assert_eq!(s.command, "cargo test -p a --lib -- one::");
        assert!(s.narrowed && s.dev_shard_command.is_none() && s.isolate.is_empty());
        // With a hang named it is split, and the hang is set apart.
        let hang = vec!["one::slow".to_string()];
        let s = narrow_for_cut_rest(&base, &picked, &rest, &hang, None).unwrap();
        assert!(s
            .dev_shard_command
            .as_deref()
            .is_some_and(|c| c.contains("test-shard.py") && c.contains("-p a --lib")));
        assert_eq!((s.isolate.clone(), s.shards), (hang, 4));
        assert!(narrow_for_cut_rest(&base, &picked, &[], &[], None).is_err());
    }

    #[test]
    fn a_landing_pick_of_a_whole_crate_and_filtered_groups_with_no_time_is_split_and_capped() {
        // The shape of batch 1508: a whole crate and a name-filtered group, no recorded time.
        let n = Narrow::Targets(vec![
            "-p mason-landing".into(),
            "-p mason-daemon --test it -- a:: b::".into(),
        ]);
        let (cmd, note) = dev_shard_noted(&gated_suite(), &n, None, true);
        let cmd = cmd.expect("split");
        assert_eq!(cmd.matches("test-shard.py").count(), 2, "{cmd}");
        assert!(
            note.expect("note")
                .contains("no recorded time and the pick is big"),
            "{cmd}"
        );
        // A task's own check keeps one runner for it, and so does a landing pick that is small.
        assert_eq!(
            dev_shard_noted(&gated_suite(), &n, None, false),
            (None, None)
        );
        let small = Narrow::Targets(vec!["-p mason-store --test store -- a::".into()]);
        assert_eq!(
            dev_shard_noted(&gated_suite(), &small, None, true),
            (None, None)
        );
        // A short recorded time keeps even a big pick on one runner.
        let m = std::collections::BTreeMap::from([("it".to_string(), 60_000)]);
        let (cmd, _) = dev_shard_noted(&gated_suite(), &n, Some(&m), true);
        assert!(cmd.is_none());
    }

    #[test]
    fn a_landing_split_takes_at_most_four_shards_of_the_suites_eight() {
        let mut s = gated_suite();
        cap_landing_shards(&mut s, true);
        assert_eq!(s.shards, 4);
        let mut s = gated_suite();
        cap_landing_shards(&mut s, false);
        assert_eq!(s.shards, 8);
        let mut s = gated_suite();
        s.shards = 3;
        cap_landing_shards(&mut s, true);
        assert_eq!(s.shards, 3);
    }

    #[test]
    fn a_narrowed_shard_command_through_the_gate_scripts_is_a_filled_one() {
        let n = Narrow::Targets(vec!["-p a --lib".into(), "-p b --lib".into()]);
        let mut s = gated_suite();
        s.narrowed = true;
        s.command = "narrowed".into();
        s.dev_shard_command = dev_shard_for(&s, &n);
        let sc = s.dev_shard_command.clone().expect("split");
        assert!(sc.contains("${MASON_GATES"), "{sc}");
        assert!(!crate::remote::unfilled(&sc), "{sc}");
        assert_eq!(crate::remote::jobs_of(Some(&s), "narrowed"), 8);
        assert!(lists_partial(&s));
    }

    #[test]
    fn shard_lists_are_partial_for_a_narrowed_run_and_for_a_command_that_does_not_read_them() {
        let mut s = suite();
        assert!(!lists_partial(&s));
        s.narrowed = true;
        assert!(lists_partial(&s));
        s.narrowed = false;
        s.shard_command = Some("MASON_EXIT_SHARD=1/2 bash x.sh".into());
        assert!(lists_partial(&s));
    }
}

#[cfg(test)]
mod merged_branch_tests {
    use super::merged_branch_commit;
    use std::path::Path;

    fn git(dir: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {o:?}");
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn a_deleted_branch_is_found_by_its_merge_and_t96_does_not_match_t966() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["commit", "-q", "--allow-empty", "-m", "root"]);
        git(d, &["checkout", "-q", "-b", "mason/mason/t966"]);
        git(d, &["commit", "-q", "--allow-empty", "-m", "work"]);
        let work = git(d, &["rev-parse", "HEAD"]);
        git(d, &["checkout", "-q", "main"]);
        git(d, &["commit", "-q", "--allow-empty", "-m", "other"]);
        git(
            d,
            &[
                "merge",
                "-q",
                "--no-ff",
                "mason/mason/t966",
                "-m",
                "Merge branch 'mason/mason/t966'",
            ],
        );
        git(d, &["branch", "-q", "-D", "mason/mason/t966"]);
        assert_eq!(
            merged_branch_commit(d, "mason/mason/t966", "main"),
            Some(work)
        );
        assert_eq!(merged_branch_commit(d, "mason/mason/t96", "main"), None);
    }
}

#[cfg(test)]
mod attempts_tests {
    use super::{
        discard_host, host_is_stale, host_key_file, plan_recovery, read_attempts, run_key_for,
        write_attempts, Plan,
    };

    fn at(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(i, k)| (i.to_string(), k.to_string()))
            .collect()
    }

    #[test]
    fn a_retry_in_flight_for_this_tree_is_attached_and_the_replaced_attempt_is_cancelled() {
        // Attempt 1 (the plain id) was replaced by an environmental retry, which was out when
        // the daemon went: the retry is the one to attach to, the first is cancelled.
        let all = at(&[("t1r1-u-unit", "A"), ("t1r1-u99-unit", "A")]);
        assert_eq!(
            plan_recovery(&all, "A"),
            Plan {
                attach: Some("t1r1-u99-unit".into()),
                cancel: vec!["t1r1-u-unit".into()],
                tree_changed: false,
            }
        );
    }

    #[test]
    fn a_local_host_for_another_tree_or_command_is_not_attached_to() {
        let t = tempfile::tempdir().unwrap();
        let (hosts, logs) = (t.path().join("hosts"), t.path().join("logs"));
        std::fs::create_dir_all(&logs).unwrap();
        let dir = hosts.join("t1r1-u-unit");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("host.kv"), "x=1\n").unwrap();
        std::fs::write(logs.join("t1r1-u-unit.log"), "old").unwrap();
        // No key file: started before keys were kept, so it counts as another tree.
        assert!(host_is_stale(&dir, "A"));
        std::fs::write(host_key_file(&dir), "A").unwrap();
        assert!(
            !host_is_stale(&dir, "A"),
            "the same tree and command attach"
        );
        assert!(host_is_stale(&dir, "B"), "another tree does not");
        // Where git cannot be asked at all the key is empty and nothing is compared.
        assert!(!host_is_stale(&dir, ""));
        discard_host(&hosts, "t1r1-u-unit", &logs);
        assert!(
            !dir.exists(),
            "its directory is gone, so a fresh host starts"
        );
        assert!(!logs.join("t1r1-u-unit.log").exists());
    }

    #[test]
    fn a_run_for_another_tree_is_cancelled_and_nothing_is_attached() {
        let all = at(&[("t1r1-u-unit", "A")]);
        assert_eq!(
            plan_recovery(&all, "B"),
            Plan {
                attach: None,
                cancel: vec!["t1r1-u-unit".into()],
                tree_changed: true,
            }
        );
        // Same tree, nothing replaced: attached, nothing cancelled.
        assert_eq!(
            plan_recovery(&all, "A"),
            Plan {
                attach: Some("t1r1-u-unit".into()),
                cancel: vec![],
                tree_changed: false,
            }
        );
        // A run that has no key on record (an empty one) never matches a real key.
        assert_eq!(plan_recovery(&at(&[("x", "")]), "A").attach, None);
        // An older attempt for the tree and a later one for another: the older one is still
        // the one for this tree, and the later is cancelled.
        let mixed = at(&[("a1", "A"), ("b1", "B")]);
        let p = plan_recovery(&mixed, "A");
        assert_eq!(
            (p.attach.as_deref(), p.cancel),
            (Some("a1"), vec!["b1".to_string()])
        );
    }

    #[test]
    fn attempts_on_record_come_back_in_order_with_their_keys() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("t1r1-u-unit.attempts");
        assert!(read_attempts(&f).is_empty());
        let list = vec![
            ("t1r1-u-unit".to_string(), "k1".to_string()),
            ("t1r1-u99-unit".to_string(), "k2".to_string()),
        ];
        write_attempts(&f, &list);
        assert_eq!(read_attempts(&f), list);
    }

    #[test]
    fn a_directory_that_is_no_worktree_has_no_key_and_a_changed_command_changes_one() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(run_key_for(d.path(), "cargo test"), "");
        let g = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .current_dir(d.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            assert!(o.status.success(), "{o:?}");
        };
        g(&["init", "-q"]);
        std::fs::write(d.path().join("a"), "1").unwrap();
        g(&["add", "a"]);
        g(&["commit", "-q", "-m", "x"]);
        let a = run_key_for(d.path(), "cargo test");
        assert_eq!(a, run_key_for(d.path(), "cargo test"));
        assert_ne!(a, run_key_for(d.path(), "cargo test -p x"));
        std::fs::write(d.path().join("a"), "2").unwrap();
        assert_ne!(a, run_key_for(d.path(), "cargo test"));
    }
}

#[cfg(test)]
mod debt_units_tests {
    use super::*;

    #[test]
    fn a_debt_of_eight_shards_runs_as_four_and_the_lists_are_made_for_four() {
        let mut s = Suite::new(
            "cargo-workspace",
            "cargo test",
            mason_testing::ParserKind::Tap,
        );
        s.shards = 8;
        let mut v = vec![s];
        cap_debt_shards(&mut v, 4);
        assert_eq!(v[0].shards, 4);
        let names: std::collections::BTreeSet<String> = (0..20).map(|i| format!("t{i}")).collect();
        let weights = std::collections::BTreeMap::new();
        let lists = crate::shards::assign(&names, &weights, v[0].shards);
        assert_eq!(lists.len(), 4);
        let mut small = vec![Suite::new("a", "b", mason_testing::ParserKind::Tap)];
        small[0].shards = 2;
        cap_debt_shards(&mut small, 4);
        assert_eq!(small[0].shards, 2, "a smaller suite is not raised");
    }

    #[test]
    fn cargo_only_results_are_read_from_names_and_logs() {
        let names = [
            "cargo-only/s477",
            "a::b",
            "cargo-only/s12",
            "cargo-only/",
            "cargo-only/x y",
        ];
        assert_eq!(cargo_only_passed(names.into_iter()), vec!["s12", "s477"]);
        let log = "test a::b ... ok\ntest cargo-only/s477 ... ok\ntest cargo-only/s9 ... FAILED\n";
        assert_eq!(cargo_only_passed_in(log), vec!["s477"]);
        assert!(cargo_only_passed_in("MASON-CARGO-ONLY s9 FAILED\n").is_empty());
    }

    #[test]
    fn scripts_answered_from_cargo_are_counted_and_said() {
        let names = [
            "s477 (from cargo-workspace)",
            "s1",
            "PASS s2 (from cargo-workspace)",
        ];
        assert_eq!(from_cargo_count(names.into_iter()), 2);
        assert!(from_cargo_note("exit-scripts", 0).is_none());
        let n = from_cargo_note("exit-scripts", 2).unwrap();
        assert!(
            n.contains("2 script(s) answered from the cargo-workspace run"),
            "{n}"
        );
    }

    #[test]
    fn the_cargo_run_is_followed_by_the_cargo_only_scripts_and_keeps_both_statuses() {
        let c = with_cargo_only_for("cargo test -p x -- --report-time mod::", None);
        assert!(
            c.contains("{ cargo test -p x -- --report-time mod::\n}"),
            "{c}"
        );
        assert!(
            c.contains("bash \"${MASON_GATES:-.}/scripts/cargo-only.sh\" run"),
            "{c}"
        );
        assert!(c.ends_with("exit $mason_wrap_co"), "{c}");
        assert!(!c.contains("MASON_EXIT_ONLY"), "{c}");
    }

    #[test]
    fn a_checks_own_scripts_are_given_to_the_cargo_only_helper_alone() {
        let c = with_cargo_only_for(
            "cargo test -p x",
            Some("scripts/exit/s1.sh scripts/exit/s2.sh"),
        );
        // Set for the helper's call, after the cargo run has ended: not for the run's tests.
        let at = c
            .find(
                "MASON_EXIT_ONLY='scripts/exit/s1.sh scripts/exit/s2.sh' MASON_CARGO_ONLY_RUN_LOG",
            )
            .unwrap();
        assert!(at > c.find("{ cargo test -p x\n}").unwrap(), "{c}");
        assert!(!with_cargo_only_for("cargo test -p x", None).contains("MASON_EXIT_ONLY"));
    }

    #[test]
    fn a_test_steps_own_exit_list_replaces_a_list_the_command_has_and_none_is_not_empty() {
        let paths = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = exit_only_paths_command(
            "bash scripts/run-changed-exit-scripts.sh",
            &paths(&["scripts/exit/s1.sh", "scripts/exit/s2.sh"]),
        );
        assert_eq!(
            c,
            "MASON_EXIT_ONLY='scripts/exit/s1.sh scripts/exit/s2.sh' bash scripts/run-changed-exit-scripts.sh"
        );
        // The follow-up and the rerun of a red name their own scripts: one prefix, theirs.
        assert_eq!(
            exit_only_command(&c, &paths(&["s2"])),
            "MASON_EXIT_ONLY='scripts/exit/s2.sh' bash scripts/run-changed-exit-scripts.sh"
        );
        // No script: a name no file has, not an empty list (which the runner reads as "select").
        assert_eq!(
            exit_only_paths_command("bash r.sh", &[]),
            "MASON_EXIT_ONLY='scripts/exit/(none)' bash r.sh"
        );
    }

    #[test]
    fn the_cargo_only_helper_is_run_from_the_gate_directory() {
        let c = with_cargo_only_for("cargo test", None);
        assert!(
            c.contains("bash \"${MASON_GATES:-.}/scripts/cargo-only.sh\" run"),
            "{c}"
        );
        assert!(
            c.contains("[ -f \"${MASON_GATES:-.}/scripts/cargo-only.sh\" ]"),
            "{c}"
        );
    }

    #[test]
    fn a_narrowed_run_of_several_groups_keeps_its_own_status_through_the_wrapper() {
        // The narrowed command sets `mason_rc` itself (scope::expand); the wrapper's own
        // variables must not be the same ones, or every such run read as red.
        let dir = tempfile::tempdir().unwrap();
        for (a, b, status) in [("true", "true", 0), ("true", "(exit 7)", 1)] {
            let cmd = format!(
                "mason_rc=0; ( {a} ) || mason_rc=1; ( {b} ) || mason_rc=1; [ $mason_rc -eq 0 ]"
            );
            let got = std::process::Command::new("/bin/sh")
                .args(["-c", &with_cargo_only_for(&cmd, None)])
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert_eq!(got.code(), Some(status), "{cmd}");
        }
    }

    #[test]
    fn a_project_without_the_cargo_only_helper_keeps_the_cargo_runs_status() {
        let dir = tempfile::tempdir().unwrap();
        for (cmd, status) in [("true", 0), ("(exit 7)", 7)] {
            let got = std::process::Command::new("/bin/sh")
                .args(["-c", &with_cargo_only_for(cmd, None)])
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert_eq!(got.code(), Some(status), "{cmd}");
        }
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
mod narrow_map_tests {
    use super::*;
    use mason_testing::narrow::MapUse;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn the_old_side_of_a_diff_is_what_the_map_is_looked_up_by() {
        let diff = "@@ -10,2 +10,3 @@\n@@ -20 +21 @@\n@@ -30,0 +32,4 @@\n@@ -0,0 +1 @@\n";
        assert_eq!(old_side_lines(diff), [10, 11, 20, 30, 1]);
    }

    #[test]
    fn the_note_says_which_files_the_map_picked_and_why_the_others_fell_back() {
        let uses = BTreeMap::from([
            (
                "a.swift".to_string(),
                MapUse::Mapped(BTreeSet::from(["T".to_string()])),
            ),
            (
                "b.swift".to_string(),
                MapUse::Fallback("stale: changed since the map's commit".into()),
            ),
            (
                "c.swift".to_string(),
                MapUse::Fallback("absent from the map".into()),
            ),
        ]);
        let note = map_note(&uses);
        assert!(note.contains("coverage map"), "{note}");
        assert!(note.contains("1 changed file(s) mapped"), "{note}");
        assert!(note.contains("b.swift: stale"), "{note}");
        assert!(note.contains("c.swift: absent"), "{note}");
        let all = map_note(&BTreeMap::from([(
            "a.swift".to_string(),
            MapUse::Mapped(BTreeSet::new()),
        )]));
        assert!(
            all.contains("coverage map") && !all.contains("fell back"),
            "{all}"
        );
    }

    #[test]
    fn a_map_path_is_under_home_or_the_worktree() {
        let wt = Path::new("/w");
        assert_eq!(narrow_map_path(wt, "m/x.json"), Path::new("/w/m/x.json"));
        if let Some(h) = std::env::var_os("HOME") {
            assert_eq!(
                narrow_map_path(wt, "~/x.json"),
                PathBuf::from(h).join("x.json")
            );
        }
    }
}

#[cfg(test)]
mod not_run_tests {
    use super::split_not_run;

    #[test]
    fn not_run_scripts_are_not_flakes() {
        let (nr, flaky) = split_not_run(vec![
            "s3 (not run: out of time; run the check again to continue)".into(),
            "s4".into(),
        ]);
        assert_eq!(nr.len(), 1);
        assert!(nr[0].starts_with("s3"));
        assert_eq!(flaky, vec!["s4".to_string()]);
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
mod debt_settle_rules {
    use super::*;

    const WHOLE: &str = "full|checks,lint|fast=false|narrow=whole";

    fn detail(notes: &[&str], timed_out: &[&str]) -> String {
        serde_json::json!({"notes": notes, "timed_out": timed_out}).to_string()
    }

    #[test]
    fn a_full_whole_round_that_listed_the_suite_counts() {
        assert_eq!(
            batch_ran_whole(WHOLE, &detail(&[], &[]), "checks"),
            Some(vec![])
        );
    }

    #[test]
    fn a_suite_not_in_the_round_or_a_split_or_the_fast_tier_does_not_count() {
        let d = detail(&[], &[]);
        assert_eq!(batch_ran_whole(WHOLE, &d, "other"), None);
        assert_eq!(
            batch_ran_whole("split|alone=None|checks", &d, "checks"),
            None
        );
        assert_eq!(
            batch_ran_whole("full|checks|fast=true|narrow=whole", &d, "checks"),
            None
        );
    }

    #[test]
    fn a_suite_the_owner_stopped_or_that_timed_out_does_not_count() {
        let stopped = detail(&["checks: skipped by the owner (debt #5)"], &[]);
        assert_eq!(batch_ran_whole(WHOLE, &stopped, "checks"), None);
        let late = detail(&[], &["checks"]);
        assert_eq!(batch_ran_whole(WHOLE, &late, "checks"), None);
        // Another suite's stop note says nothing of this one.
        let other = detail(&["lint: skipped by the owner (debt #5)"], &[]);
        assert!(batch_ran_whole(WHOLE, &other, "checks").is_some());
    }

    #[test]
    fn a_narrowed_round_counts_only_for_a_suite_its_note_says_ran_whole() {
        let f = "full|checks|fast=false|narrow=narrow";
        assert_eq!(batch_ran_whole(f, &detail(&[], &[]), "checks"), None);
        let whole = detail(
            &["checks: the batch runs it whole because the pick is everything"],
            &[],
        );
        assert_eq!(batch_ran_whole(f, &whole, "checks"), Some(vec![]));
    }

    #[test]
    fn known_red_tests_a_round_set_aside_are_returned() {
        let n = detail(
            &["checks: green, 9 tests ran; skipped, known red: a::b, c::d"],
            &[],
        );
        assert_eq!(
            batch_ran_whole(WHOLE, &n, "checks"),
            Some(vec!["a::b".to_string(), "c::d".to_string()])
        );
        assert_eq!(
            note_excused("checks: excused, quarantined: x"),
            vec!["x".to_string()]
        );
    }
}

#[cfg(test)]
mod not_run_split_tests {
    use super::split_unrun_names;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_not_run_lines_are_unfinished() {
        let (ran, not_run) = split_unrun_names(&v(&[
            "s5 (not run: out of time; run the check again to continue)",
            "s6 (not run: out of time; run the check again to continue)",
        ]));
        assert!(ran.is_empty());
        assert_eq!(not_run.len(), 2);
    }

    #[test]
    fn a_real_failure_stays_red_alone() {
        let (ran, not_run) = split_unrun_names(&v(&[
            "s02",
            "s5 (not run: out of time; run the check again to continue)",
        ]));
        assert_eq!(ran, v(&["s02"]));
        assert_eq!(not_run.len(), 1);
    }
}

#[cfg(test)]
mod executed_proof_tests {
    use super::*;
    use mason_testing::Case;

    fn outcomes(o: SuiteOutcome) -> Vec<(String, SuiteOutcome)> {
        vec![(CARGO_SUITE.to_string(), o)]
    }

    #[test]
    fn only_a_whole_proven_cargo_run_answers_for_the_exit_scripts_cargo_lines() {
        assert!(cargo_suite_ran(&outcomes(SuiteOutcome::Proven), true));
        // A narrowed run executed a pick and the smoke set, not every test.
        assert!(!cargo_suite_ran(&outcomes(SuiteOutcome::Proven), false));
        for o in [
            SuiteOutcome::Reused,
            SuiteOutcome::Flaky,
            SuiteOutcome::Excused,
            SuiteOutcome::NotSelected,
            SuiteOutcome::Vacuous,
        ] {
            assert!(!cargo_suite_ran(&outcomes(o), true));
        }
        assert!(!cargo_suite_ran(&[], true));
    }

    #[test]
    fn a_run_is_none_only_when_nothing_ran_and_the_runner_said_so() {
        let empty = Results::new(vec![]);
        assert!(ran_none(&empty, "NONE\n"));
        assert!(!ran_none(&empty, ""), "a silent run stays vacuous");
        let ran = Results::new(vec![Case::pass("s1")]);
        assert!(!ran_none(&ran, "PASS s1\nNONE\n"));
        let credited = Results::new(vec![Case::pass("s1 (cached)").credited()]);
        assert!(!ran_none(&credited, "NONE\n"));
    }

    #[test]
    fn a_none_run_with_zero_counts_is_none_whatever_its_exit_status() {
        // A kill after the runner printed NONE and its zero summary (#2789): nothing was
        // selected, so there is nothing to fail.
        let r = Results::new(vec![]);
        let out = "NONE\nexit-scripts: 0 passed, 0 failed, 0 not run (time budget 5400 s)\n";
        assert!(ran_none(&r, out));
    }

    #[test]
    fn credited_passes_alone_are_reused_not_proof() {
        let cached = Results::new(vec![
            Case::pass("s1 (cached)").credited(),
            Case::pass("s2 (from cargo-workspace)").credited(),
        ]);
        assert!(only_credited(&cached));
        assert!(credit_sources(&cached).contains("cache"));
        assert!(credit_sources(&cached).contains("cargo-workspace"));
        let mixed = Results::new(vec![Case::pass("s1"), Case::pass("s2 (cached)").credited()]);
        assert!(!only_credited(&mixed));
        assert!(!only_credited(&Results::new(vec![])));
    }

    #[test]
    fn a_pick_whose_selected_tests_never_ran_is_vacuous_though_smoke_passed() {
        let selected = vec!["suites::tests::renamed".to_string()];
        let smoke_only = Results::new(vec![Case::pass("smoke::a"), Case::pass("smoke::b")]);
        assert!(!selected_executed(&smoke_only, &selected));
        // An ignored match did not execute either.
        let ignored = Results::new(vec![
            Case::pass("smoke::a"),
            Case::skip("suites::tests::renamed_one"),
        ]);
        assert!(!selected_executed(&ignored, &selected));
        let ran = Results::new(vec![
            Case::pass("smoke::a"),
            Case::pass("suites::tests::renamed_one"),
        ]);
        assert!(selected_executed(&ran, &selected));
        // No names known (a whole target was picked): nothing to check.
        assert!(selected_executed(&smoke_only, &[]));
        // Through the judge: the run is Vacuous, which sends it to the whole-once path.
        let mut s = Suite::new("cargo-workspace", "x", mason_testing::ParserKind::Regex);
        s.pass_regex = Some(r"^PASS (.+)$".into());
        s.narrowed = true;
        s.selected_tests = selected;
        let ran = Ran {
            code: 0,
            signal: 0,
            output: "PASS smoke::a\nPASS smoke::b\n".into(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            ran_ms: None,
            narrowed: true,
            resumed: None,
            step: None,
            ran_on: None,
        };
        let j = judge_ran_with(&s, &ran, Path::new("."), None);
        assert!(
            matches!(j.verdict, Verdict::Vacuous { .. }),
            "{:?}",
            j.verdict
        );
    }

    #[test]
    fn a_run_whose_only_failures_are_starved_for_a_world_is_not_red() {
        let mut s = Suite::new("cargo-workspace", "x", mason_testing::ParserKind::Regex);
        s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
        s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
        let ran = |output: &str| Ran {
            code: 101,
            signal: 0,
            output: output.into(),
            stop: Stop::No,
            timed_out: false,
            stalled: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
        };
        let starved = "test a::ok ... ok\ntest a::d ... FAILED\n\
                       mason-world-timeout 120000 a::d held by: ? (? s)\n";
        let j = judge_ran_with(&s, &ran(starved), Path::new("."), None);
        assert!(
            matches!(j.verdict, Verdict::Vacuous { .. }),
            "{:?}",
            j.verdict
        );
        assert_eq!(j.results.failed_names(), Vec::<String>::new());
        assert!(j.results.starved_note().unwrap().contains("starved"));
        // The holder that hung is the red, and it names itself and not the starved test.
        let hung = format!("{starved}mason-world-hung 600000 a::b killed after 600 s\n");
        let j = judge_ran_with(&s, &ran(&hung), Path::new("."), None);
        match j.verdict {
            Verdict::Red { failures, .. } => assert_eq!(failures, ["world_slot_hung::a::b"]),
            v => panic!("{v:?}"),
        }
        // A real failure stays red.
        let real = format!("{starved}test a::e ... FAILED\n");
        let j = judge_ran_with(&s, &ran(&real), Path::new("."), None);
        match j.verdict {
            Verdict::Red { failures, .. } => assert_eq!(failures, ["a::e"]),
            v => panic!("{v:?}"),
        }
    }
}

#[cfg(test)]
mod landing_exit_tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn exit_suite() -> Suite {
        let mut s = Suite::new(
            "exit-scripts-landing",
            "bash scripts/run-changed-exit-scripts.sh",
            mason_testing::ParserKind::Regex,
        );
        s.min_tests = 3;
        s
    }

    #[test]
    fn an_empty_union_runs_nothing_and_says_so() {
        assert!(landing_exit_scripts(&[], &[]).is_empty());
        let why = narrow_exit_for_landing(&exit_suite(), &[]).unwrap_err();
        assert!(
            why.contains("not run: no exit scripts in the batch"),
            "{why}"
        );
    }

    #[test]
    fn two_members_editing_one_script_name_it_once() {
        let own = v(&[
            "scripts/exit/s2.sh",
            "scripts/exit/s1.sh",
            "scripts/exit/s2.sh",
        ]);
        let red = v(&["scripts/exit/s1.sh", "scripts/exit/s9.sh"]);
        assert_eq!(
            landing_exit_scripts(&own, &red),
            v(&[
                "scripts/exit/s1.sh",
                "scripts/exit/s2.sh",
                "scripts/exit/s9.sh"
            ])
        );
    }

    #[test]
    fn the_narrowed_suite_names_its_scripts_and_records_no_evidence() {
        let (s, _) = narrow_exit_for_landing(&exit_suite(), &v(&["scripts/exit/s1.sh"])).unwrap();
        assert!(s
            .command
            .starts_with("MASON_EXIT_ONLY='scripts/exit/s1.sh' "));
        assert!(s.narrowed);
        assert_eq!(s.min_tests, 1);
    }
}

#[cfg(test)]
mod compiler_errors_block_tests {
    use super::*;

    #[test]
    fn a_swiftpm_compile_failure_shows_its_error_before_the_tail() {
        let mut log = String::from("[1/9] Compiling StarCore\nSources/StarCore/A.swift:12:9: error: expression is 'async' but is not marked with 'await'\n  foo()\n");
        for i in 0..300 {
            log.push_str(&format!("[{i}] Compiling file{i}\n"));
        }
        log.push_str("error: fatalError\n");
        let tail = crate::jobs::tail(&log, 40);
        assert!(!tail.contains("not marked with 'await'"));
        let block = compiler_errors_block(&log, None);
        assert_eq!(block.matches("not marked with 'await'").count(), 1);
        assert!(block.starts_with("Compiler errors:\n"));
        assert!(!block.contains("full log"));
        let cut = compiler_errors_block(&log, Some(Path::new("/logs/x.log")));
        assert!(cut.contains("`/logs/x.log`"));
        assert_eq!(compiler_errors_block("ok\n", None), "");
    }
}

#[cfg(test)]
mod settle_single_flight_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_call_during_a_pass_runs_no_second_pass_but_one_rerun() {
        let me = 0x5e77_0001;
        let passes = Cell::new(0);
        let inner = Cell::new((99, 99));
        let r = single_flight_settle(me, || {
            passes.set(passes.get() + 1);
            if passes.get() == 1 {
                // Asked for while this pass runs: marks dirty, runs nothing itself.
                inner.set(single_flight_settle(me, || {
                    passes.set(passes.get() + 100);
                    (7, 7)
                }));
            }
            (1, 5)
        });
        assert_eq!(inner.get(), (0, 0));
        assert_eq!(passes.get(), 2, "one pass plus exactly one rerun");
        assert_eq!(r, (2, 5));
        // Idle again: the next call runs a pass.
        assert_eq!(single_flight_settle(me, || (3, 4)), (3, 4));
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
mod infra_no_result_tests {
    use super::*;

    #[test]
    fn detached_and_shutdown_are_gone_not_a_red() {
        assert_eq!(host_error(false, "Detached"), HostErr::Gone);
        assert_eq!(host_error(false, "the daemon is stopping"), HostErr::Gone);
        assert_eq!(host_error(true, "anything at all"), HostErr::Gone);
    }

    #[test]
    fn lost_twice_spawn_lease_and_log_errors_are_infrastructure() {
        for e in [
            "the command was lost twice in a row (its host died)",
            "cannot start `cargo test`: no such file",
            "cannot read the command's log /x/y.log: permission denied",
            "lease: no slot",
        ] {
            assert_eq!(host_error(false, e), HostErr::Infra(e.to_string()), "{e}");
        }
    }

    #[test]
    fn an_infrastructure_run_is_no_result_and_names_itself() {
        let SuiteRun::Network { line, .. } = infra_run("host lost", "fb".into()) else {
            panic!("an infrastructure outcome is never a red");
        };
        assert!(line.starts_with(INFRA_MARK));
        assert!(network_reason("cargo", &line).contains("no result (infrastructure)"));
    }

    #[test]
    fn a_host_that_finished_while_the_daemon_was_down_keeps_its_results_file() {
        let t = std::env::temp_dir().join(format!("infra-hosts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        assert!(!results_kept(&t, "r1"));
        std::fs::create_dir_all(t.join("r1")).unwrap();
        std::fs::write(t.join("r1").join("host.kv"), "x").unwrap();
        assert!(results_kept(&t, "r1"));
        assert!(!results_kept(&t, "r2"));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn an_environmental_wait_ends_after_the_bound_on_an_injected_clock() {
        let bound = Duration::from_secs(7200);
        assert!(!env_wait_over(None, 10_000_000, bound));
        assert!(!env_wait_over(Some(1_000), 1_000 + 7_199_999, bound));
        assert!(env_wait_over(Some(1_000), 1_000 + 7_200_000, bound));
    }

    #[test]
    fn a_rerun_that_did_not_run_is_not_a_list_of_failures() {
        assert_ne!(Rerun::Infra("x".into()), Rerun::Ran(vec![]));
        assert_ne!(Rerun::Infra("x".into()), Rerun::Unclear);
    }
}

#[cfg(test)]
mod not_selectable_tests {
    use super::*;

    fn ran(code: i32, timed_out: bool, stop: Stop) -> Ran {
        Ran {
            code,
            signal: 0,
            output: String::new(),
            stop,
            timed_out,
            stalled: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
        }
    }

    #[test]
    fn parser_cases_are_synthetic_and_real_tests_are_not() {
        assert!(is_synthetic_case("world_slot_hung::x"));
        assert!(is_synthetic_case("world_slot_leak::a::b"));
        assert!(!is_synthetic_case("a::world_slot_hung"));
        assert!(!is_synthetic_case("hung::holder"));
    }

    #[test]
    fn a_run_that_ended_by_itself_selected_nothing_but_a_cut_off_one_is_unknown() {
        assert!(ran_clean(&ran(0, false, Stop::No)));
        assert!(!ran_clean(&ran(101, false, Stop::No)));
        assert!(!ran_clean(&ran(0, true, Stop::No)));
        assert!(!ran_clean(&ran(0, false, Stop::Gone)));
    }

    #[test]
    fn zero_selected_is_its_own_answer_not_unknown() {
        assert_ne!(Rerun::NoneSelected, Rerun::Unclear);
        assert!(!matches!(AtBase::NoneSelected, AtBase::Unknown));
    }

    #[test]
    fn the_note_names_the_tests_and_quotes_the_line_that_produced_them() {
        let out = "running 3 tests\nmason-world-hung hung::holder held a world\nok\n";
        let n = not_selectable_note("cargo-workspace", &["world_slot_hung::hung::holder".into()], out);
        assert!(n.contains("not selectable by the rerun"));
        assert!(n.contains("no test of that name ran in the rerun or on develop"));
        assert!(n.contains("world_slot_hung::hung::holder"));
        assert!(n.contains("mason-world-hung hung::holder"));
        assert!(!n.contains("running 3 tests"));
    }
}
