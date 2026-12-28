// SPDX-License-Identifier: GPL-3.0-or-later

//! The rolling full test (task 3750, decision 3535): a `kind = "rolling"` schedule runs, in
//! slices of at most an hour on spare GitHub runners, the tests and exit scripts that have no
//! current pass on develop. Every run of a develop commit's own tree counts ([`record_run`],
//! [`record_log`]). The rules are in `mason_core::rolling`; this is git, the store, the runs
//! and the filing.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use crate::schedule::{CiSpec, Spec};
use mason_core::failure_cause::{group, Failure};
use mason_core::full_causes::Unit;
use mason_core::rolling::{self as rules, Id, Load, Record, CARGO, EXIT};
use mason_core::*;
use mason_landing::git;
use mason_testing::{Results, Status, Suite};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The scripts that behave differently on macOS, one `sNNN reason` per line.
pub const MACOS_ONLY: &str = "scripts/exit/macos-only.txt";

/// What its tasks and ledger entries name as the workflow.
const WORKFLOW: &str = "rolling full test";

/// How long a test with no run stays in the list of tests (a deleted one ages out).
const KNOWN_FOR_MS: u64 = 7 * 24 * 3_600_000;

/// The group a suite's results are kept under.
fn group_of(suite: &Suite) -> String {
    let name = suite.name.split('~').next().unwrap_or(&suite.name);
    if crate::suites::is_exit_runner(suite) {
        EXIT.into()
    } else if name == "cargo-workspace" || name == "cargo-unit" {
        CARGO.into()
    } else {
        name.into()
    }
}

fn system_of(suite: &Suite, host: &str) -> &'static str {
    let named = suite.runs_on.as_deref().map(|r| r.contains("macos"));
    let mac = match host {
        "local" => cfg!(target_os = "macos"),
        h if h == crate::placetimes::GITHUB => named.unwrap_or(false),
        // A paired node: a Mac unless the suite names another system.
        _ => named.unwrap_or(true),
    };
    if mac {
        "macos"
    } else {
        "linux"
    }
}

fn script_id(name: &str) -> bool {
    crate::suites::is_script_id(name)
}

/// Keep what a run of `suite` did, when the tree it ran is that of the commit `base` itself.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_run(
    d: &Daemon,
    project: &str,
    suite: &Suite,
    repo: &Path,
    (tree, base): (&str, &str),
    host: &str,
    results: &Results,
    output: &str,
) {
    let own = git::run(repo, &["rev-parse", &format!("{base}^{{tree}}")]);
    if !own.is_ok_and(|t| t.trim() == tree) {
        return;
    }
    let grp = group_of(suite);
    let times = exit_times(output);
    let (mut passes, mut reds) = (vec![], vec![]);
    for c in &results.cases {
        let name = if grp == EXIT {
            let id = crate::suites::exit_id(&c.name);
            if !script_id(id) || c.name.contains("(not run") {
                continue;
            }
            id.to_string()
        } else {
            c.name.clone()
        };
        match &c.status {
            Status::Pass if !c.credited => {
                let ms = c.ms.or_else(|| times.get(&name).copied()).unwrap_or(0);
                passes.push((name, ms));
            }
            Status::Fail(_) => reds.push(name),
            _ => {}
        }
    }
    let system = system_of(suite, host);
    if let Err(e) =
        d.store
            .record_test_history(project, &grp, system, base, &passes, &reds, now_ms())
    {
        tracing::warn!(%e, "cannot keep the test history");
    }
}

/// `MASON-EXIT-TIME sNNN <seconds>` lines, in ms.
fn exit_times(output: &str) -> BTreeMap<String, u64> {
    output
        .lines()
        .filter_map(|l| {
            let mut w = l.split("MASON-EXIT-TIME ").nth(1)?.split_whitespace();
            let id = w.next()?.to_string();
            let secs: u64 = w.next()?.parse().ok()?;
            Some((id, secs.max(1) * 1000))
        })
        .collect()
}

/// Keep what the log of a CI job that ran the develop commit `sha` says: libtest's result lines
/// and the exit-script runner's time and `FAILED:` lines.
pub fn record_log(d: &Daemon, project: &str, sha: &str, job: &str, log: &str) {
    let system = if job.contains("macos") {
        "macos"
    } else {
        "linux"
    };
    let (mut passes, mut reds) = (vec![], vec![]);
    for l in log.lines() {
        let Some(rest) = l.split("test ").nth(1) else {
            continue;
        };
        if let Some((name, after)) = rest.split_once(" ... ") {
            if after.starts_with("ok") {
                let ms = after
                    .split_once('<')
                    .and_then(|(_, t)| t.strip_suffix("s>"))
                    .and_then(|t| t.parse::<f64>().ok())
                    .map_or(0, |s| (s * 1000.0) as u64);
                passes.push((name.to_string(), ms));
            } else if after.starts_with("FAILED") {
                reds.push(name.to_string());
            }
        }
    }
    let failed: BTreeSet<&str> = log
        .lines()
        .filter_map(|l| l.split("FAILED: scripts/exit/").nth(1))
        .filter_map(|r| r.split(".sh").next())
        .collect();
    let exit_passes: Vec<(String, u64)> = exit_times(log)
        .into_iter()
        .filter(|(id, _)| !failed.contains(id.as_str()))
        .collect();
    let exit_reds: Vec<String> = failed.iter().map(|s| s.to_string()).collect();
    for (grp, passes, reds) in [(CARGO, passes, reds), (EXIT, exit_passes, exit_reds)] {
        if let Err(e) =
            d.store
                .record_test_history(project, grp, system, sha, &passes, &reds, now_ms())
        {
            tracing::warn!(%e, "cannot keep the test history");
        }
    }
}

// ---- what changed ---------------------------------------------------------------------------

/// Which of a commit range's files reach what a test covers.
pub trait Coverage {
    /// `files` changed (none of them docs or another path no suite reads): may `id` behave
    /// differently?
    fn changed(&self, id: &Id, files: &[String]) -> bool;
}

/// The two measured maps. What they do not know has changed.
pub struct Maps {
    exit: Option<crate::exitcov::ExitMap>,
    cargo: Option<crate::covmap::CoverageMap>,
    /// Test name -> its keys in the cargo map.
    keys: BTreeMap<String, Vec<String>>,
}

impl Maps {
    pub fn load(now_secs: u64) -> Maps {
        let cargo = crate::covmap::load_fresh(now_secs);
        let mut keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for k in cargo.iter().flat_map(|m| m.test_keys()) {
            if let Some((_, name)) = crate::covmap::split_key(k) {
                keys.entry(name.to_string())
                    .or_default()
                    .push(k.to_string());
            }
        }
        Maps {
            exit: crate::exitcov::load_fresh(now_secs),
            cargo,
            keys,
        }
    }
}

fn builds_all(f: &str) -> bool {
    let name = f.rsplit('/').next().unwrap_or(f);
    matches!(name, "Cargo.toml" | "Cargo.lock" | "build.rs") || f.starts_with(".cargo/")
}

impl Coverage for Maps {
    fn changed(&self, id: &Id, files: &[String]) -> bool {
        if id.group == EXIT {
            let path = format!("scripts/exit/{}.sh", id.name);
            let Some((map, e)) = self
                .exit
                .as_ref()
                .and_then(|m| Some((m, m.scripts.get(&path)?)))
            else {
                return true;
            };
            files.iter().any(|f| {
                let other_script = f
                    .strip_prefix("scripts/exit/")
                    .and_then(|n| n.strip_suffix(".sh"))
                    .is_some_and(script_id);
                *f == path
                    || (!other_script
                        && (builds_all(f)
                            || e.files.contains(f)
                            || e.reads.contains(f)
                            || (f.ends_with(".rs") && !map.knows_file(f))
                            || (!f.ends_with(".rs") && !map.traced)))
            })
        } else {
            let (Some(map), Some(keys)) = (&self.cargo, self.keys.get(&id.name)) else {
                return true;
            };
            files.iter().any(|f| {
                builds_all(f)
                    || (f.ends_with(".rs") && !map.knows(f))
                    || keys.iter().any(|k| {
                        map.reads_of(k).any(|r| r == f)
                            || map.fns_of(k).any(|x| crate::covmap::key_file(x) == f)
                    })
            })
        }
    }
}

/// The range's files, read from git once per commit a test passed on.
struct Changes<'a> {
    repo: &'a Path,
    to: &'a str,
    cover: &'a dyn Coverage,
    seen: BTreeMap<String, Option<Vec<String>>>,
}

impl<'a> Changes<'a> {
    fn new(repo: &'a Path, to: &'a str, cover: &'a dyn Coverage) -> Self {
        Changes {
            repo,
            to,
            cover,
            seen: BTreeMap::new(),
        }
    }

    /// Has `id`'s code changed from `from` to `to`? Yes when `from` is not an earlier commit.
    fn changed(&mut self, id: &Id, from: &str) -> bool {
        if from == self.to {
            return false;
        }
        let (repo, to) = (self.repo, self.to);
        let files = self.seen.entry(from.to_string()).or_insert_with(|| {
            if !git::is_ancestor(repo, from, to) {
                return None;
            }
            let out = git::run(repo, &["diff", "--name-only", from, to]).ok()?;
            Some(
                out.lines()
                    .map(String::from)
                    .filter(|f| !crate::affected::reads_none(std::slice::from_ref(f)))
                    .collect(),
            )
        });
        match files {
            Some(f) => !f.is_empty() && self.cover.changed(id, f),
            None => true,
        }
    }
}

// ---- what there is to test ------------------------------------------------------------------

/// The suites a rolling schedule covers: the ones it names, else the exit scripts and the cargo
/// workspace.
fn suites_of(d: &Daemon, pid: ProjectId, cfg: &CiSpec) -> Vec<Suite> {
    let def = d.current_def(pid);
    if !cfg.suites.is_empty() {
        return cfg
            .suites
            .iter()
            .filter_map(|n| def.testing.suite(n).cloned())
            .collect();
    }
    crate::suites::exit_suite(&def)
        .into_iter()
        .chain(def.testing.suite("cargo-workspace"))
        .cloned()
        .collect()
}

/// Every test there is to run at `tip`, on each system it runs on.
pub fn universe(
    d: &Daemon,
    project: &ProjectCfg,
    suites: &[Suite],
    tip: &str,
    records: &BTreeMap<Id, Record>,
    now: u64,
) -> Vec<Id> {
    let mut out = BTreeSet::new();
    for suite in suites {
        let grp = group_of(suite);
        if grp == EXIT {
            let listed = git::run(
                &project.path,
                &["ls-tree", "--name-only", tip, "scripts/exit/"],
            )
            .unwrap_or_default();
            let mac = git::run(&project.path, &["show", &format!("{tip}:{MACOS_ONLY}")])
                .unwrap_or_default();
            let mac: BTreeSet<&str> = mac
                .lines()
                .filter_map(|l| l.split_whitespace().next())
                .collect();
            for name in listed.lines().filter_map(|p| {
                p.strip_prefix("scripts/exit/")?
                    .strip_suffix(".sh")
                    .filter(|n| script_id(n))
            }) {
                let id = |system: &str| Id {
                    group: EXIT.into(),
                    name: name.into(),
                    system: system.into(),
                };
                out.insert(id("linux"));
                if mac.contains(name) {
                    out.insert(id("macos"));
                }
            }
            continue;
        }
        // Tests whose runs are timed age out when they stop running; a suite that times none
        // keeps every name it has shown.
        let since = now.saturating_sub(KNOWN_FOR_MS);
        let timed: BTreeSet<String> = [suite.name.clone(), format!("{}~rolling", suite.name)]
            .iter()
            .flat_map(|n| {
                d.store
                    .tests_timed_since(&project.id, n, since)
                    .unwrap_or_default()
            })
            .collect();
        if timed.is_empty() {
            out.extend(records.keys().filter(|i| i.group == grp).cloned());
        } else {
            let macos = suite
                .runs_on
                .as_deref()
                .is_some_and(|r| r.contains("macos"));
            out.extend(timed.into_iter().map(|name| Id {
                group: grp.clone(),
                name,
                system: if macos { "macos" } else { "linux" }.into(),
            }));
        }
    }
    out.into_iter().collect()
}

// ---- the pass -------------------------------------------------------------------------------

/// How one slice ended: its group, its tests and what the run said, or why it did not run.
type SliceEnd = Result<(String, Vec<Id>, crate::suites::SliceRun), String>;

/// Run a `rolling` schedule.
pub fn run(d: &Arc<Daemon>, project: &ProjectCfg, spec: &Spec, now: u64) -> String {
    let Some(cfg) = spec.rolling.as_ref() else {
        return "not a rolling schedule".into();
    };
    let Some(pid) = d.project_id_by_name(&project.id) else {
        return "no such project".into();
    };
    // Spare GitHub runners only: never this Mac.
    if crate::remote::remote_cfg(d, &project.id).is_none() {
        return "not run: the project has no remote runs".into();
    }
    pass(d, pid, &spec.name, cfg, &Maps::load(now / 1000), now)
}

/// One pass: run the most due tests of the tip in slices, file what went red and note whether
/// the tip is fully tested. Says what it did.
pub fn pass(
    d: &Arc<Daemon>,
    pid: ProjectId,
    schedule: &str,
    cfg: &CiSpec,
    cover: &dyn Coverage,
    now: u64,
) -> String {
    let Some(project) = d.project(pid).cloned() else {
        return "no such project".into();
    };
    if let Err(e) = d.fetch_remote(pid) {
        return format!("could not run: {e}");
    }
    let tip = match git::run(&project.path, &["rev-parse", &project.base_ref()]) {
        Ok(t) => t.trim().to_string(),
        Err(e) => return format!("could not run: {e}"),
    };
    let suites = suites_of(d, pid, cfg);
    let before = d.store.test_history(&project.id).unwrap_or_default();
    let all = universe(d, &project, &suites, &tip, &before, now);
    let mut changes = Changes::new(&project.path, &tip, cover);
    let due = rules::order(&all, &before, &tip, now, &mut |i, from| {
        changes.changed(i, from)
    });
    if due.is_empty() {
        note_tested(d, &project.id, &all, &tip, &mut changes, now);
        return format!("nothing due among {} test(s)", all.len());
    }
    let (used, limit, _) = d.broker.gha_use_for_full();
    let load = Load {
        waiting: d.broker.gha_task_waiting() as u32,
        used,
        limit,
    };
    let count = match rules::may_start(load, cfg.max_share) {
        Ok(n) => n,
        Err(why) => return format!("not run: {why}"),
    };
    let slices = rules::slices(&due, &before, rules::SLICE_MS, count as usize);
    let asked: Vec<Id> = slices.iter().flatten().cloned().collect();
    let tried: Vec<(String, String, String)> = asked
        .iter()
        .map(|i| (i.group.clone(), i.name.clone(), i.system.clone()))
        .collect();
    let _ = d.store.note_tests_tried(&project.id, &tried, now);
    let dir = d.cfg.task_dir(0).join(format!("rolling-{}", project.id));
    let results: Vec<SliceEnd> = std::thread::scope(|s| {
        let runs: Vec<_> = slices
            .iter()
            .enumerate()
            .filter_map(|(n, slice)| {
                let grp = slice.first()?.group.clone();
                let suite = suites.iter().find(|x| group_of(x) == grp)?.name.clone();
                let macos = slice[0].system == "macos";
                let names: Vec<String> = slice.iter().map(|i| i.name.clone()).collect();
                let (dir, tip) = (dir.join(n.to_string()), &tip);
                let ids = slice.clone();
                Some(s.spawn(move || {
                    crate::suites::run_slice(
                        d,
                        pid,
                        tip,
                        &suite,
                        macos,
                        &names,
                        Duration::from_millis(rules::SLICE_MS),
                        &dir,
                    )
                    .map(|run| (grp, ids, run))
                }))
            })
            .collect();
        runs.into_iter()
            .map(|r| {
                r.join()
                    .unwrap_or_else(|_| Err("a slice thread failed".into()))
            })
            .collect()
    });
    let mut logs: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut lost = vec![];
    for r in results {
        match r {
            Ok((grp, ids, run)) => {
                if run.flaky {
                    // Red, then green on the rerun: its latest verdict is the pass.
                    passed_on_rerun(d, &project.id, &ids, &tip);
                }
                logs.extend(run.reds.into_iter().map(|(n, log)| ((grp.clone(), n), log)));
            }
            Err(e) => lost.push(e),
        }
    }
    let after = d.store.test_history(&project.id).unwrap_or_default();
    // Red in this pass: a red of the tip that was not on record before the slice.
    let reds: Vec<(Id, String)> = asked
        .iter()
        .filter(|i| {
            after.get(i).is_some_and(|r| {
                !r.passing()
                    && r.red_sha == tip
                    && before.get(i).map_or(0, |b| b.red_ms) != r.red_ms
            })
        })
        .map(|i| {
            let log = logs
                .get(&(i.group.clone(), i.name.clone()))
                .cloned()
                .unwrap_or_default();
            (i.clone(), log)
        })
        .collect();
    // A test that passes alone is nobody's red (#4448).
    let mut alone_notes = vec![];
    let mut passed_alone: Vec<Id> = vec![];
    for suite in &suites {
        let ids: Vec<&Id> = reds
            .iter()
            .map(|r| &r.0)
            .filter(|i| i.group != EXIT && group_of(suite) == i.group)
            .collect();
        if ids.is_empty() {
            continue;
        }
        let names: Vec<String> = ids.iter().map(|i| i.name.clone()).collect();
        let printed: Vec<&str> = reds.iter().map(|r| r.1.as_str()).collect();
        let alone = crate::suites::red_alone::sift(
            d,
            &crate::suites::red_alone::Red {
                project: pid,
                commit: &tip,
                suite: &suite.name,
                tests: &names,
                printed: &printed.join("\n"),
                held: false,
                command: None,
                build: None,
            },
        );
        passed_alone.extend(
            ids.into_iter()
                .filter(|i| alone.passed(&i.name))
                .cloned(),
        );
        if !alone.note.is_empty() {
            alone_notes.push(alone.note);
        }
    }
    passed_on_rerun(d, &project.id, &passed_alone, &tip);
    let reds: Vec<(Id, String)> = reds
        .into_iter()
        .filter(|r| !passed_alone.contains(&r.0))
        .collect();
    let filed = file_reds(d, pid, schedule, cfg, &suites, &tip, &reds, &before);
    note_tested(d, &project.id, &all, &tip, &mut changes, now);
    let mut said = format!(
        "ran {} test(s) in {} slice(s) on {}: {} red",
        asked.len(),
        slices.len(),
        mason_core::full_test::short(&tip),
        reds.len()
    );
    if !filed.is_empty() {
        said += &format!("; filed {}", filed.join(", "));
    }
    if !alone_notes.is_empty() {
        said += &format!("; {}", alone_notes.join("; "));
    }
    if !lost.is_empty() {
        said += &format!("; {} slice(s) not run: {}", lost.len(), lost.join("; "));
    }
    said
}

/// Keep a pass for those of `ids` whose latest record is a red of `tip` (a flake).
fn passed_on_rerun(d: &Daemon, project: &str, ids: &[Id], tip: &str) {
    let records = d.store.test_history(project).unwrap_or_default();
    for i in ids {
        if records
            .get(i)
            .is_some_and(|r| !r.passing() && r.red_sha == tip)
        {
            let pass = [(i.name.clone(), 0)];
            // After the red's own millisecond.
            let _ = d.store.record_test_history(
                project,
                &i.group,
                &i.system,
                tip,
                &pass,
                &[],
                now_ms() + 1,
            );
        }
    }
}

fn note_tested(d: &Daemon, project: &str, all: &[Id], tip: &str, changes: &mut Changes, now: u64) {
    let records = d.store.test_history(project).unwrap_or_default();
    if rules::fully_tested(all, &records, tip, &mut |i, from| changes.changed(i, from)) {
        let _ = d.store.put_rolling_tested(project, tip, now);
    }
}

/// The commits between the last pass of the red tests and the red, as a task names them.
fn suspects(repo: &Path, ids: &[&Id], before: &BTreeMap<Id, Record>, tip: &str) -> String {
    let last = ids
        .iter()
        .filter_map(|i| before.get(*i))
        .filter(|r| r.pass_ms > 0)
        .max_by_key(|r| r.pass_ms);
    let Some(last) = last else {
        return "No pass is on record for these, so there is no range of suspects.".into();
    };
    let range = format!("{}..{tip}", last.pass_sha);
    let log = git::run(repo, &["log", "--format=%h %s", "-n", "40", &range])
        .unwrap_or_else(|_| "(the range could not be read here)".into());
    format!(
        "Last passed on {}. The suspects are the commits since, `{range}`:\n\n{}",
        mason_core::full_test::short(&last.pass_sha),
        log.trim()
    )
}

/// One fix task per cause for the reds, and their ledger entries. A cause an open task already
/// names files nothing. The slice's run already reran each failed test once.
#[allow(clippy::too_many_arguments)]
fn file_reds(
    d: &Arc<Daemon>,
    pid: ProjectId,
    schedule: &str,
    cfg: &CiSpec,
    suites: &[Suite],
    tip: &str,
    reds: &[(Id, String)],
    before: &BTreeMap<Id, Record>,
) -> Vec<String> {
    let Some(p) = d.project(pid).cloned() else {
        return vec![];
    };
    let mut failures: BTreeMap<String, String> = BTreeMap::new();
    for (i, log) in reds {
        failures
            .entry(i.name.clone())
            .or_insert_with(|| log.clone());
    }
    let failures: Vec<Failure> = failures
        .into_iter()
        .map(|(name, log)| Failure { name, log })
        .collect();
    let run = crate::full_causes::Run {
        workflow: WORKFLOW,
        url: "",
        sha: tip,
        base: &p.base,
        schedule,
        rerun: true,
    };
    let mut filed = vec![];
    for c in group(&failures) {
        let of = |n: &String| reds.iter().find(|(i, _)| &i.name == n).map(|(i, _)| i);
        let jobs: BTreeSet<String> = c
            .names
            .iter()
            .filter_map(of)
            .filter_map(|i| suites.iter().find(|s| group_of(s) == i.group))
            .map(|s| s.name.clone())
            .collect();
        let unit = Unit {
            scripts: c
                .names
                .iter()
                .filter(|n| of(n).is_some_and(|i| i.group == EXIT))
                .cloned()
                .collect(),
            key: c.key,
            line: c.line,
            names: c.names,
            log: c.log,
            jobs: jobs.into_iter().collect(),
            group: None,
        };
        let enter = |u: &Unit, name: &str, task: u64| {
            crate::full_causes::enter(d, pid, &p.id, u, name, task, tip);
        };
        let whole = unit.clone();
        let (rest, owned) = match crate::full_causes::owner(d, pid, &p.id, WORKFLOW, unit) {
            crate::full_causes::Owner::Covered(owned) => (None, owned),
            crate::full_causes::Owner::Open(rest, owned) => (Some(rest), owned),
        };
        for (n, t) in &owned {
            enter(&whole, n, *t);
        }
        let Some(rest) = rest else { continue };
        if filed.len() >= cfg.max_tickets {
            continue;
        }
        let ids: Vec<&Id> = rest.names.iter().filter_map(of).collect();
        let (title, body) = run.cause(&rest, &suspects(&p.path, &ids, before, tip));
        let priority = crate::ci_schedule::red_priority(d, pid);
        match crate::ci_watch::emit_task(d, pid, title, body, priority, false) {
            Ok(Some(t)) => {
                for n in &rest.names {
                    enter(&rest, n, t);
                }
                filed.push(format!("#{t}"));
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(%e, "could not file a task for the rolling full test"),
        }
    }
    filed
}

// ---- showing it ------------------------------------------------------------------------------

/// What `mason status`, `mason schedule list` and the monitor show for a rolling schedule.
pub fn view(d: &Daemon, project: &ProjectCfg, spec: &Spec) -> Value {
    let (Some(cfg), Some(pid)) = (spec.rolling.as_ref(), d.project_id_by_name(&project.id)) else {
        return Value::Null;
    };
    let now = now_ms();
    let records = d.store.test_history(&project.id).unwrap_or_default();
    let all = universe(
        d,
        project,
        &suites_of(d, pid, cfg),
        &project.base_ref(),
        &records,
        now,
    );
    let (oldest, never) = rules::ages(&all, &records, now);
    let oldest_h = oldest.map(|ms| ms / 3_600_000);
    let line = format!(
        "rolling full test: {} test(s); oldest result {}; {never} without a result",
        all.len(),
        oldest_h.map_or("none".into(), |h| format!("{h} h old")),
    );
    json!({
        "project": project.id,
        "schedule": spec.name,
        "line": line,
        "tests": all.len(),
        "oldest_ms": oldest,
        "never": never,
    })
}

/// The exit-script times kept for `project`, as the full run's `exit_weights` input.
pub fn weights_input(d: &Daemon, project: &str) -> String {
    rules::weights_input(&d.store.test_history(project).unwrap_or_default())
}
