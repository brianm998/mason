// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason check [--explain]` (#2203, decision 2009): the suites MASON's test step would select
//! for a worktree's diff, explained or run, for a person or a session that is not a task.
//!
//! The selection uses the test step's planner with [`When::TestStep`] and describes
//! the changed paths, impact-map globs and definition edits that select each suite. Inside a suite that
//! narrows by the change (`narrow_packages` with a `dev_command`), the narrowing is
//! [`crate::scope::narrow_with`], the coverage selection the test step's package narrowing calls,
//! with the same inputs. Nothing here picks by names or words of its own.
//!
//! A run ([`start`]) places each suite as a check is placed (`hostedcheck` with the suite as its
//! place, no task): a node, GitHub or this Mac, so it works under `[nodes] coordinator_only`. It
//! queues as interactive work, not as a task. Each suite's output is read with the suite's own
//! parser and judged by `mason_testing::verdict::judge`; a suite that did not run is not green.

use crate::daemon::{now_ms, Daemon};
use crate::definition_selection::Impact;
use mason_definition::{Definition, Step, StepType};
use mason_testing::{Selection, Suite, When};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One suite of the test step, as `mason check --explain` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub suite: String,
    /// The test step would run it for this change.
    pub selected: bool,
    /// `path` (the impact map sends a changed path to it), `unmapped` (a path no glob names runs
    /// everything), `definition`, `unreadable` (the diff could not be read), `named` (asked
    /// for with `--suite`), `not-selected` or `not-bound`.
    pub reason: &'static str,
    /// The test step's own words for the choice.
    pub why: String,
    /// The changed paths that select it, each with the impact-map glob that sends it here.
    pub paths: Vec<(String, String)>,
    /// What the coverage narrowing runs inside the suite, when the suite narrows by the change.
    pub coverage: Option<String>,
    /// The test-level pick inside the suite ([`crate::narrowing::explain_json`]): per binary,
    /// whole with the reason or the picked tests with theirs. `None` when the suite does not
    /// narrow by tests.
    pub tests: Option<Value>,
}

/// The test step of `def`, when it runs suites.
pub fn test_step(def: &Definition) -> Option<&Step> {
    def.steps
        .iter()
        .find(|s| s.kind == StepType::Test && !s.suites.is_empty())
}

/// The suites the test step selects for a change to `paths` (`None`: the diff could not be read),
/// each with its reason. `named` (from `--suite`) keeps only those suites, and a named suite runs
/// whatever the map says. The selection is [`crate::suites::plan_for`]'s, unchanged.
pub fn select(
    def: &Definition,
    paths: Option<Vec<String>>,
    named: &[String],
) -> Result<Vec<Pick>, String> {
    select_impact(def, &Impact::paths(paths), named)
}

fn select_impact(def: &Definition, impact: &Impact, named: &[String]) -> Result<Vec<Pick>, String> {
    let step = test_step(def).ok_or_else(|| {
        "the project's definition has no test step with suites, so there is nothing to select"
            .to_string()
    })?;
    if let Some(bad) = named.iter().find(|n| !step.suites.contains(n)) {
        return Err(format!(
            "`{bad}` is not a suite of the test step. Its suites: {}",
            step.suites.join(", ")
        ));
    }
    let t = &def.testing;
    let all = matches!(impact.select(&t.impact, &step.suites), Selection::All);
    let plan = crate::suites::plan_impact(def, step, impact, When::TestStep, named.is_empty());
    let bound: Vec<String> = t
        .bound(When::TestStep)
        .iter()
        .map(|s| s.name.clone())
        .collect();
    let mut out = vec![];
    for sel in plan {
        let name = sel.suite.name.clone();
        if !named.is_empty() && !named.contains(&name) {
            continue;
        }
        let reason = if sel.selected && sel.whole {
            "definition"
        } else if sel.selected {
            match (&impact.paths, all) {
                (None, _) => "unreadable",
                (Some(_), true) => "unmapped",
                (Some(_), false) => "path",
            }
        } else if !named.is_empty() {
            "named"
        } else if !bound.contains(&name) {
            "not-bound"
        } else {
            "not-selected"
        };
        let why = if reason == "named" {
            format!(
                "named with --suite; the test step would not run it ({})",
                sel.why
            )
        } else {
            sel.why.clone()
        };
        let by = if sel.selected && reason == "path" {
            sending_globs(def, &name, impact.paths.as_deref().unwrap_or_default())
        } else {
            vec![]
        };
        out.push(Pick {
            selected: sel.selected || reason == "named",
            suite: name,
            reason,
            why,
            paths: by,
            coverage: None,
            tests: None,
        });
    }
    Ok(out)
}

/// For each of `paths`, the impact-map glob that sends it to `suite` (the first one, plain or
/// override); paths that do not reach the suite are left out.
fn sending_globs(def: &Definition, suite: &str, paths: &[String]) -> Vec<(String, String)> {
    let im = &def.testing.impact;
    paths
        .iter()
        .filter_map(|p| {
            im.overrides
                .iter()
                .chain(&im.entries)
                .find(|(g, s)| s.iter().any(|x| x == suite) && mason_testing::glob::matches(g, p))
                .map(|(g, _)| (p.clone(), g.clone()))
        })
        .collect()
}

/// [`select`] as JSON, for `mason check --explain --json`.
pub fn picks_json(picks: &[Pick]) -> Value {
    Value::Array(
        picks
            .iter()
            .map(|p| {
                json!({
                    "suite": p.suite,
                    "selected": p.selected,
                    "reason": p.reason,
                    "why": p.why,
                    "paths": p.paths.iter().map(|(path, glob)| json!({"path": path, "glob": glob})).collect::<Vec<_>>(),
                    "coverage": p.coverage,
                    "tests": p.tests,
                })
            })
            .collect(),
    )
}

// ---- the request ------------------------------------------------------------------------------

/// What `mason check` asks for.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// The worktree (any directory in it).
    pub dir: PathBuf,
    /// The base to diff against; the project's base on its remote by default.
    pub base: Option<String>,
    /// Paths to select for in place of the diff.
    pub paths: Vec<String>,
    /// Only these suites (`--suite`).
    pub suites: Vec<String>,
}

impl Request {
    pub fn from_json(b: &Value) -> Result<Request, String> {
        let list = |k: &str| -> Vec<String> {
            b[k].as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        };
        let dir = b["dir"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("say which worktree: `dir`")?;
        Ok(Request {
            dir: PathBuf::from(dir),
            base: b["base"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from),
            paths: list("paths"),
            suites: list("suites"),
        })
    }
}

/// What a request resolves to in this daemon: the project, its definition, the worktree's root,
/// the base and the changed paths.
pub struct Resolved {
    pub project: crate::config::ProjectCfg,
    pub def: Arc<Definition>,
    pub wt: PathBuf,
    pub base: String,
    /// `None`: the diff could not be read.
    pub paths: Option<Vec<String>>,
    pub from_diff: bool,
    pub picks: Vec<Pick>,
    coverage_paths: Option<Vec<String>>,
    definition_note: Option<String>,
}

/// Find the project `r.dir` belongs to and select its suites.
pub fn resolve(d: &Daemon, r: &Request) -> Result<Resolved, String> {
    let wt = mason_landing::git::run(&r.dir, &["rev-parse", "--show-toplevel"])
        .map(|s| PathBuf::from(s.trim()))
        .map_err(|_| format!("{} is not in a git worktree", r.dir.display()))?;
    let name = crate::remote::project_of(d, &wt).ok_or_else(|| {
        format!(
            "{} is not a worktree of a registered project (see `mason project list`)",
            wt.display()
        )
    })?;
    let pid = d
        .project_id_by_name(&name)
        .ok_or_else(|| format!("project {name} is not loaded"))?;
    let project = d
        .project(pid)
        .cloned()
        .ok_or_else(|| format!("project {name} is not loaded"))?;
    let def = d.current_def(pid);
    let base = r.base.clone().unwrap_or_else(|| project.base_ref());
    let (paths, from_diff) = if r.paths.is_empty() {
        (crate::suites::worktree_paths(&wt, &base), true)
    } else {
        (Some(r.paths.clone()), false)
    };
    let impact = if from_diff && crate::definition_selection::has_definition(paths.as_deref()) {
        Impact::worktree(&wt, paths.clone(), &base, &d.caps_for(&project))
    } else {
        Impact::paths(paths.clone())
    };
    let definition_note = impact.note();
    let coverage_paths = paths.as_ref().map(|p| impact.coverage_paths(p));
    let mut picks = select_impact(&def, &impact, &r.suites)?;
    if let Some(p) = &coverage_paths {
        for pick in picks.iter_mut().filter(|p| p.selected) {
            if pick.reason == "definition" {
                pick.tests = Some(crate::narrowing::whole_json(&pick.why));
                continue;
            }
            if let Some(s) = def.testing.suite(&pick.suite) {
                match narrowed_explained(d, &project, &def, s, &wt, p, None) {
                    Ok(n) => {
                        pick.tests = Some(crate::narrowing::explain_json(&n.bins));
                        pick.coverage = Some(n.note);
                    }
                    Err(Some(why)) => {
                        pick.tests = Some(crate::narrowing::whole_json(&why));
                    }
                    Err(None) => {}
                }
            }
        }
    }
    Ok(Resolved {
        project,
        def,
        wt,
        base,
        paths,
        from_diff,
        picks,
        coverage_paths,
        definition_note,
    })
}

/// [`Resolved`] as the JSON `--explain` answers with.
pub fn explain_json(r: &Resolved) -> Value {
    json!({
        "project": r.project.id,
        "worktree": r.wt.display().to_string(),
        "base": r.base,
        "paths_from": if r.from_diff { "diff" } else { "--paths" },
        "paths": r.paths,
        "definition": r.definition_note,
        "suites": picks_json(&r.picks),
    })
}

// ---- the coverage narrowing inside a suite ------------------------------------------------------

/// A suite narrowed to what the change reaches.
pub struct Narrowed {
    pub suite: Suite,
    pub note: String,
    /// How each test binary was decided.
    pub bins: Vec<crate::affected::BinPick>,
}

/// The narrowing of a `narrow_packages` suite with a `dev_command` for a change to `paths`: the
/// coverage selection of [`crate::scope::narrow_with`], called as the test step's package
/// narrowing calls it. `None`: the suite runs whole (and the note says so).
pub fn narrowed(
    d: &Daemon,
    project: &crate::config::ProjectCfg,
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    paths: &[String],
) -> Option<Narrowed> {
    narrowed_explained(d, project, def, suite, wt, paths, None).ok()
}

/// [`narrowed`] with how each test binary was decided, and why it gave nothing: `Err(Some(why))`
/// when the suite runs whole for a reason the selector gave, `Err(None)` when it does not narrow.
/// `old_rev` names the tree the paths are compared with (the merge base by default): the replay
/// of a landed task passes its merge base. This is the one path both the test step's narrowing
/// and `mason check --explain` and `mason narrowing replay` take.
pub fn narrowed_explained(
    d: &Daemon,
    project: &crate::config::ProjectCfg,
    def: &Definition,
    suite: &Suite,
    wt: &Path,
    paths: &[String],
    old_rev: Option<&str>,
) -> Result<Narrowed, Option<String>> {
    if !suite.narrow_packages {
        return Err(None);
    }
    let dc = suite.dev_command.as_ref().ok_or(None)?;
    let (paths, _) = crate::suites::split_for_suite(def, suite, paths);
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
    let budget = suite.impact_budget.map(|b| crate::affected::Budget {
        limit_ms: b.as_millis() as u64,
        times: d
            .store
            .test_medians(&project.id, &suite.name, None)
            .unwrap_or_default(),
        failed: Default::default(),
    });
    let tests = crate::scope::wants_tests(dc);
    let own_only = tests && crate::scope::only_new_own_files_in(wt, &paths);
    let (mut n, bins) = crate::scope::narrow_explained(
        wt,
        &paths,
        tests,
        !own_only,
        &named,
        budget.as_ref(),
        true,
        old_rev,
    )
    .map_err(Some)?;
    let widened = crate::suites::fit_narrow(&mut n, |n| crate::suites::narrowed_len(suite, n))
        .map_err(|len| Some(crate::suites::too_long_why(len)))?;
    let mut s = suite.clone();
    s.command = crate::scope::expand(dc, &n, false);
    s.build = suite
        .dev_build
        .as_ref()
        .map(|b| crate::scope::expand(b, &n, true));
    s.min_tests = 1;
    s.narrowed = true;
    let note = format!("coverage: narrowed to {}", n.describe());
    let note = match crate::suites::widened_note(&suite.name, &widened) {
        Some(x) => format!("{note}; {x}"),
        None => note,
    };
    Ok(Narrowed {
        note,
        suite: s,
        bins,
    })
}

// ---- runs -------------------------------------------------------------------------------------

/// One suite's verdict in a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub suite: String,
    /// `green`, `red` or `not run`.
    pub verdict: &'static str,
    /// What the parser found: the tests that passed, or why there is no proof.
    pub proof: String,
    pub failing: Vec<String>,
    /// Where it ran ("on node marmot", "on GitHub Actions", "on this Mac").
    pub place: String,
    pub log: Option<String>,
}

impl Verdict {
    pub fn json(&self) -> Value {
        json!({
            "suite": self.suite,
            "verdict": self.verdict,
            "proof": self.proof,
            "failing": self.failing,
            "where": self.place,
            "log": self.log,
        })
    }
}

/// Judge one suite's output with its own parser. `passed` is the command's exit.
pub fn judge_output(suite: &Suite, output: &str, results: Option<&str>, passed: bool) -> Verdict {
    use mason_testing::verdict::{judge, Verdict as V};
    let mk = |verdict, proof: String, failing| Verdict {
        suite: suite.name.clone(),
        verdict,
        proof,
        failing,
        place: String::new(),
        log: None,
    };
    if suite.plugin_parser.is_some() {
        return mk(
            if passed { "green" } else { "red" },
            format!(
                "judged by the command's exit only: its parser is the plugin `{}`, which `mason check` does not load",
                suite.plugin_parser.as_deref().unwrap_or("")
            ),
            vec![],
        );
    }
    let text = results.unwrap_or(output);
    let r = match mason_testing::parse::parse(suite.parser, text, suite) {
        Ok(r) => r,
        Err(e) => {
            return mk(
                "red",
                format!("the parser could not read the output: {e}"),
                vec![],
            )
        }
    };
    let exit = Some(if passed { 0 } else { 1 });
    match judge(&r, suite.min_tests, exit) {
        V::Green => {
            let names = r.names();
            let shown: Vec<&str> = names.iter().take(3).map(String::as_str).collect();
            mk(
                "green",
                format!(
                    "{} of {} tests passed ({}{})",
                    r.passed(),
                    r.executed(),
                    shown.join(", "),
                    if names.len() > shown.len() {
                        ", ..."
                    } else {
                        ""
                    }
                ),
                vec![],
            )
        }
        V::Vacuous { executed, needed } => mk(
            "red",
            format!("vacuous: {executed} tests ran, at least {needed} needed"),
            vec![],
        ),
        V::Red { failures, why, .. } => mk(
            "red",
            format!("{why}; {} of {} tests passed", r.passed(), r.executed()),
            failures,
        ),
    }
}

/// A run in this daemon, polled by the CLI.
#[derive(Default)]
pub struct Job {
    lines: Mutex<Vec<String>>,
    verdicts: Mutex<Vec<Verdict>>,
    done: std::sync::atomic::AtomicBool,
}

impl Job {
    fn say(&self, line: impl Into<String>) {
        self.lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(line.into());
    }

    /// The lines from `since` on, the verdicts so far and whether the run is over.
    pub fn poll(&self, since: usize) -> Value {
        let lines = self.lines.lock().unwrap_or_else(|e| e.into_inner());
        let verdicts = self.verdicts.lock().unwrap_or_else(|e| e.into_inner());
        let done = self.done.load(std::sync::atomic::Ordering::SeqCst);
        let passed = done && verdicts.iter().all(|v| v.verdict == "green");
        json!({
            "lines": lines.iter().skip(since).collect::<Vec<_>>(),
            "next": lines.len(),
            "done": done,
            "passed": passed,
            "verdicts": verdicts.iter().map(Verdict::json).collect::<Vec<_>>(),
        })
    }
}

fn jobs() -> &'static Mutex<BTreeMap<u64, Arc<Job>>> {
    static J: std::sync::OnceLock<Mutex<BTreeMap<u64, Arc<Job>>>> = std::sync::OnceLock::new();
    J.get_or_init(Default::default)
}

/// The run `id`, while this daemon has it.
pub fn job(id: u64) -> Option<Arc<Job>> {
    jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
}

/// Start running the selected suites of `r` in the background: the run's id and the selection.
pub fn start(d: &Arc<Daemon>, r: Resolved) -> (u64, Value) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let job = Arc::new(Job::default());
    {
        let mut m = jobs().lock().unwrap_or_else(|e| e.into_inner());
        // A finished run is kept for its last poll; the oldest go once there are many.
        while m.len() >= 64 {
            let Some(first) = m.keys().next().copied() else {
                break;
            };
            m.remove(&first);
        }
        m.insert(id, job.clone());
    }
    let explain = explain_json(&r);
    let d = d.clone();
    std::thread::spawn(move || {
        run_all(&d, &r, id, &job);
        job.done.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    (id, explain)
}

fn run_all(d: &Arc<Daemon>, r: &Resolved, id: u64, job: &Job) {
    let chosen: Vec<&Pick> = r.picks.iter().filter(|p| p.selected).collect();
    if chosen.is_empty() {
        job.say("No suite is selected for this change: nothing to run.");
        return;
    }
    let test = d
        .project_id_by_name(&r.project.id)
        .and_then(|pid| crate::jobs::test_commands(d, &r.def, pid, None))
        .map(|t| t.test);
    for p in chosen {
        let Some(suite) = r.def.testing.suite(&p.suite) else {
            let why = "this suite has no command in the project's trusted definition".to_string();
            job.say(format!("{}: {why}", p.suite));
            push(job, not_run(&p.suite, why));
            continue;
        };
        let suite = match crate::suites::with_project_test(suite, test.as_deref()) {
            Ok(s) => s,
            Err(why) => {
                job.say(format!("{}: {why}", p.suite));
                push(job, not_run(&p.suite, why));
                continue;
            }
        };
        let narrowed = r
            .coverage_paths
            .as_deref()
            .filter(|_| p.reason != "definition")
            .and_then(|paths| narrowed(d, &r.project, &r.def, &suite, &r.wt, paths));
        let suite = match narrowed {
            Some(n) => {
                job.say(format!("{}: {}", p.suite, n.note));
                n.suite
            }
            None => suite,
        };
        if p.reason == "definition" {
            job.say(format!(
                "{}: running the trusted definition's whole command ({})",
                p.suite, p.why
            ));
        } else {
            job.say(format!("{}: running", p.suite));
        }
        let v = run_one(d, r, id, &suite);
        job.say(format!(
            "{}: {} {}: {}",
            v.suite, v.verdict, v.place, v.proof
        ));
        push(job, v);
    }
}

fn push(job: &Job, v: Verdict) {
    job.verdicts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(v);
}

fn not_run(suite: &str, why: String) -> Verdict {
    Verdict {
        suite: suite.to_string(),
        verdict: "not run",
        proof: why,
        failing: vec![],
        place: String::new(),
        log: None,
    }
}

/// Run one suite where placement puts it, holding what it needs as interactive work.
fn run_one(d: &Arc<Daemon>, r: &Resolved, id: u64, suite: &Suite) -> Verdict {
    let cmd = match &suite.build {
        Some(b) => format!("( {b} ) && ( {} )", suite.command),
        None => suite.command.clone(),
    };
    let log_dir = d.cfg.data_dir.join("checks").join(id.to_string());
    if let Some(f) = &suite.results_file {
        crate::suites::remove_results(&r.wt, f);
    }
    let label = format!("interactive mason check {} ({})", suite.name, r.project.id);
    let mut spec = crate::hostedcheck::CheckSpec {
        id_prefix: format!("check{id}-{}-", suite.name),
        log_dir: log_dir.clone(),
        cmd,
        build: None,
        cwd: r.wt.clone(),
        env: vec![],
        limit: suite.timeout.unwrap_or(r.project.test_timeout),
        tree: crate::hostedcheck::tree_key(&r.wt),
        stop: Some(Arc::new({
            let d = d.clone();
            move || {
                d.is_shutting_down()
                    .then(|| "the daemon is stopping".to_string())
            }
        })),
        holds: Default::default(),
        label: label.clone(),
        place: Some((None, Box::new(crate::hostedcheck::without_build(suite)))),
        global: false,
        reuse_delivered: false,
    };
    let place = crate::hostedcheck::where_ran(d, &spec);
    // As redwatch does: a run for GitHub holds runner units, one for a node that node's unit,
    // and one here the suite's own slots (its build's `compile` too).
    let pending = crate::hostedcheck::pending(d, &spec);
    let remote_units = if pending {
        Some(Default::default())
    } else {
        crate::hostedcheck::pool_units(d, &spec)
            .or_else(|| crate::hostedcheck::node_units(d, &spec))
    };
    let mut uses = crate::suites::suite_uses(&r.def, suite);
    if suite.build.is_some() {
        *uses
            .entry(mason_scheduler::COMPILE.to_string())
            .or_insert(0) += 1;
    }
    let local = remote_units.is_none();
    let ask = remote_units.unwrap_or_else(|| uses.clone());
    let lease = match lease(d, &r.project.id, &ask, &label) {
        Ok(l) => l,
        Err(why) => return not_run(&suite.name, why),
    };
    let (_slots, grant) = if local {
        (lease, crate::remote::Grant::attached())
    } else {
        (
            None,
            lease.map_or_else(crate::remote::Grant::attached, crate::remote::Grant::of),
        )
    };
    spec.holds = if local { uses } else { Default::default() };
    let o = crate::hostedcheck::run(d, &spec, &grant);
    drop(grant);
    let mut v = match o {
        Err(e) => not_run(&suite.name, e),
        Ok(o) if o.stopped.is_some() => not_run(&suite.name, o.stopped.unwrap_or_default()),
        Ok(o) if o.timed_out => {
            let mut v = not_run(&suite.name, "it hit its time limit".to_string());
            v.log = Some(log_dir.join(format!("{}.log", o.id)).display().to_string());
            v
        }
        Ok(o) => {
            let results = suite
                .results_file
                .as_ref()
                .and_then(|f| std::fs::read_to_string(r.wt.join(f)).ok());
            let mut v = judge_output(suite, &o.full, results.as_deref(), o.passed);
            v.log = Some(log_dir.join(format!("{}.log", o.id)).display().to_string());
            v
        }
    };
    v.place = place;
    v
}

/// What a `mason check` run holds, asked of the broker as a person's interactive work: ahead of
/// pipeline work, never as a task. `Ok(None)`: nothing to hold.
fn lease(
    d: &Arc<Daemon>,
    project: &str,
    uses: &BTreeMap<String, u32>,
    label: &str,
) -> Result<Option<crate::sched::Lease>, String> {
    let needs = crate::sched::needs_of(uses, None);
    if !needs.exclusive && needs.amounts.is_empty() {
        return Ok(None);
    }
    let def = d.project_id_by_name(project).map(|p| d.current_def(p));
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:") && !name.starts_with("device:") {
            let units = def
                .as_ref()
                .and_then(|def| def.resources.get(name).copied())
                .unwrap_or(1);
            d.broker.declare(name, units);
        }
    }
    let rank = mason_scheduler::Rank::new(true, 0, 0, now_ms(), 0, false);
    let alive = || !d.is_shutting_down();
    d.broker
        .acquire_beside(
            mason_core::TaskId(0),
            label,
            rank,
            needs,
            &alive,
            &mut |_| {},
        )
        .map(Some)
        .map_err(|_| format!("{label}: the wait for slots was ended"))
}

/// How often the CLI asks for a run's progress.
pub const POLL_EVERY: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests {
    use super::*;

    const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["rust", "swift", "late"]
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.rust]
command = "true"
parser = "tap"
min_tests = 1
level = "unit"

[suite.swift]
command = "true"
parser = "tap"
min_tests = 1
level = "unit"

[suite.late]
command = "true"
parser = "tap"
min_tests = 1
level = "nightly"

[binding.unit]
when = ["development", "test_step"]

[impact]
"src/**" = ["rust", "late"]
"ios/**" = ["swift"]
"docs/**" = []
"#;

    fn def() -> Definition {
        mason_definition::parse(DEF).expect("definition parses")
    }

    fn selected(p: &[Pick]) -> Vec<&str> {
        p.iter()
            .filter(|p| p.selected)
            .map(|p| p.suite.as_str())
            .collect()
    }

    /// The selection is the test step's: for every change, the suites `select` lists as selected
    /// are exactly those `suites::plan_for` selects for the test step.
    #[test]
    fn the_selection_is_the_test_steps() {
        let def = def();
        let step = test_step(&def).unwrap();
        for paths in [
            Some(vec!["src/a.rs".to_string()]),
            Some(vec!["ios/A.swift".to_string()]),
            Some(vec!["docs/x.md".to_string()]),
            Some(vec!["README".to_string()]),
            Some(vec![]),
            None,
        ] {
            let mine = select(&def, paths.clone(), &[]).unwrap();
            let theirs: Vec<String> =
                crate::suites::plan_for(&def, step, paths.clone(), When::TestStep)
                    .into_iter()
                    .filter(|s| s.selected)
                    .map(|s| s.suite.name)
                    .collect();
            assert_eq!(selected(&mine), theirs, "{paths:?}");
        }
    }

    #[test]
    fn each_pick_says_why() {
        let def = def();
        let p = select(&def, Some(vec!["src/a.rs".into()]), &[]).unwrap();
        let rust = p.iter().find(|p| p.suite == "rust").unwrap();
        assert_eq!(rust.reason, "path");
        assert_eq!(rust.paths, vec![("src/a.rs".into(), "src/**".into())]);
        let swift = p.iter().find(|p| p.suite == "swift").unwrap();
        assert_eq!(swift.reason, "not-selected");
        let late = p.iter().find(|p| p.suite == "late").unwrap();
        assert_eq!(late.reason, "not-bound");
        assert!(!late.selected);
        let all = select(&def, Some(vec!["README".into()]), &[]).unwrap();
        assert!(all
            .iter()
            .any(|p| p.reason == "unmapped" && p.why.contains("README")));
    }

    #[test]
    fn a_named_suite_runs_and_an_unknown_one_is_refused() {
        let def = def();
        let p = select(&def, Some(vec!["src/a.rs".into()]), &["swift".into()]).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].reason, "named");
        assert!(p[0].selected);
        let e = select(&def, Some(vec![]), &["nope".into()]).unwrap_err();
        assert!(e.contains("rust, swift, late"), "{e}");
    }

    #[test]
    fn output_is_judged_by_the_suites_parser() {
        let def = def();
        let s = def.testing.suite("rust").unwrap();
        let g = judge_output(s, "1..2\nok 1 a\nok 2 b\n", None, true);
        assert_eq!(g.verdict, "green", "{g:?}");
        assert!(g.proof.starts_with("2 of 2 tests passed"), "{}", g.proof);
        let r = judge_output(s, "1..2\nok 1 a\nnot ok 2 b\n", None, false);
        assert_eq!(r.verdict, "red");
        assert_eq!(r.failing, vec!["b".to_string()]);
        // A green exit with no test found proves nothing.
        let v = judge_output(s, "nothing\n", None, true);
        assert_eq!(v.verdict, "red");
        assert!(v.proof.starts_with("vacuous"), "{}", v.proof);
    }
}
