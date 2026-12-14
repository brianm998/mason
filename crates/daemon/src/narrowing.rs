// SPDX-License-Identifier: GPL-3.0-or-later

//! Measuring test narrowing (#2353): what the selector picks for a diff, test by test
//! (`mason check --explain`), and what it would have picked for every task that landed in a
//! window (`mason narrowing replay`), with the tests it missed.
//!
//! The selector itself is `affected::select_with`, reached through `scope::narrow_explained` and
//! `checkcmd::narrowed_explained` exactly as the test step reaches it. This module only shapes
//! its [`BinPick`]s into reports, finds the landed tasks in git, and compares each pick with the
//! tests that went red afterwards.
//!
//! A *miss* is a test that went red (in the task's own test step before it landed, or in a develop
//! run after) that the coverage map says ran a function of, or opened, a file the task changed,
//! and that the selector did not pick for it.

use crate::affected::BinPick;
use crate::covmap::CoverageMap;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The reason a pick is counted under: the cause the selector gave, without the path in it.
pub fn reason_kind(cause: &str) -> String {
    if cause.contains("reach code naming it") {
        "changed item (by name)".into()
    } else if cause.contains("changed outside its functions") || cause.ends_with("` gone") {
        "changed outside its functions".into()
    } else if cause.starts_with("files they open") {
        "files they open".into()
    } else if cause.contains("does not cover") {
        "not in the coverage map".into()
    } else if cause.starts_with("all of its tests") {
        "all of its tests are picked".into()
    } else if cause.starts_with("too many") {
        "too many to list".into()
    } else if cause.contains("changed") && cause.starts_with('`') {
        "whole package (changed file)".into()
    } else {
        cause.to_string()
    }
}

/// The test-level pick as JSON, for `mason check --explain --json`: per binary either `whole`
/// with the reason, or the picked tests with each one's causes; and counts per reason.
pub fn explain_json(bins: &[BinPick]) -> Value {
    let mut by_reason: BTreeMap<String, usize> = BTreeMap::new();
    let mut whole_reasons: BTreeMap<String, usize> = BTreeMap::new();
    let mut picked = 0usize;
    let mut out = vec![];
    for b in bins {
        match &b.whole {
            Some(w) => {
                *whole_reasons.entry(reason_kind(w)).or_default() += 1;
                out.push(json!({
                    "id": b.id, "total": b.total, "whole": w,
                    "whole_kind": reason_kind(w), "tests": [],
                }));
            }
            None => {
                picked += b.picked;
                let mut own: BTreeMap<String, usize> = BTreeMap::new();
                let tests: Vec<Value> = b
                    .tests
                    .iter()
                    .map(|(t, why)| {
                        for k in why.iter().map(|c| reason_kind(c)).collect::<BTreeSet<_>>() {
                            *own.entry(k).or_default() += 1;
                        }
                        json!({"test": t, "reasons": why})
                    })
                    .collect();
                for (k, n) in &own {
                    *by_reason.entry(k.clone()).or_default() += n;
                }
                out.push(json!({
                    "id": b.id, "total": b.total, "picked": b.picked, "whole": null,
                    "reasons": own, "tests": tests,
                }));
            }
        }
    }
    json!({
        "binaries": out,
        "totals": {
            "binaries": bins.len(),
            "whole": bins.iter().filter(|b| b.whole.is_some()).count(),
            "picked": picked,
            "reasons": by_reason,
            "whole_reasons": whole_reasons,
        },
    })
}

/// The answer when the selector gives no per-binary pick: everything runs, for `why`.
pub fn whole_json(why: &str) -> Value {
    json!({
        "binaries": [],
        "whole_workspace": why,
        "totals": {"binaries": 0, "whole": 0, "picked": 0, "reasons": {}, "whole_reasons": {}},
    })
}

/// How many tests `--explain` lists per binary in words (`--json` lists all).
const LISTED: usize = 40;

/// The test-level pick in words, one line per binary and per listed test.
pub fn explain_lines(tests: &Value) -> Vec<String> {
    let mut out = vec![];
    if let Some(w) = tests["whole_workspace"].as_str() {
        out.push(format!("         tests: the whole suite runs, {w}"));
        return out;
    }
    for b in tests["binaries"].as_array().into_iter().flatten() {
        let id = b["id"].as_str().unwrap_or("?");
        if let Some(w) = b["whole"].as_str() {
            out.push(format!("         {id}: whole, {w}"));
            continue;
        }
        let reasons: Vec<String> = b["reasons"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, n)| format!("{n} {k}"))
            .collect();
        out.push(format!(
            "         {id}: {} of {} tests ({})",
            b["picked"],
            b["total"],
            reasons.join("; ")
        ));
        let list = b["tests"].as_array().cloned().unwrap_or_default();
        for t in list.iter().take(LISTED) {
            let why: Vec<&str> = t["reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            out.push(format!(
                "           {} <- {}",
                t["test"].as_str().unwrap_or("?"),
                why.join("; ")
            ));
        }
        if list.len() > LISTED {
            out.push(format!(
                "           ... {} more (--json lists them all)",
                list.len() - LISTED
            ));
        }
    }
    let t = &tests["totals"];
    out.push(format!(
        "         tests in all: {} picked in {} binaries, {} run whole",
        t["picked"], t["binaries"], t["whole"]
    ));
    out
}

// ---- the replay ---------------------------------------------------------------------------------

/// A task that landed on the base branch, from its merge commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Landed {
    pub task: u64,
    pub merge: String,
    /// The task branch's tip.
    pub tip: String,
    /// The merge base of the two parents: what the task's diff is taken against.
    pub base: String,
    pub landed_ms: u64,
    pub files: Vec<String>,
}

/// A red test and where it was seen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Red {
    pub source: String,
    pub test: String,
}

/// A test that went red, touched the task's files by the map, and was not picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Miss {
    /// `binary id/test name`.
    pub test: String,
    pub source: String,
}

/// What the selector picks for one landed task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskReplay {
    pub task: u64,
    pub files: usize,
    /// Tests that run: the narrowed binaries' picks plus every test of a binary run whole.
    pub picks: usize,
    /// Of those, what the narrowed binaries pick.
    pub narrowed: usize,
    /// Tests per reason among the narrowed binaries' picks (a test counts under each of its).
    pub by_reason: BTreeMap<String, usize>,
    /// The binaries run whole, with why.
    pub whole_bins: Vec<(String, String)>,
    /// Set when the selector runs everything for the diff.
    pub whole_workspace: Option<String>,
    pub misses: Vec<Miss>,
    pub error: Option<String>,
}

impl TaskReplay {
    pub fn json(&self) -> Value {
        let share: BTreeMap<&String, f64> = self
            .by_reason
            .iter()
            .map(|(k, n)| {
                (
                    k,
                    if self.narrowed == 0 {
                        0.0
                    } else {
                        (*n as f64 / self.narrowed as f64 * 1000.0).round() / 1000.0
                    },
                )
            })
            .collect();
        json!({
            "task": self.task,
            "files": self.files,
            "picks": self.picks,
            "narrowed_picks": self.narrowed,
            "by_reason": self.by_reason,
            "share": share,
            "whole_binaries": self.whole_bins.iter()
                .map(|(i, w)| json!({"id": i, "why": w})).collect::<Vec<_>>(),
            "whole_workspace": self.whole_workspace,
            "misses": self.misses.iter()
                .map(|m| json!({"test": m.test, "source": m.source})).collect::<Vec<_>>(),
            "error": self.error,
        })
    }
}

/// `p` (0..=1) of `v` by nearest rank; 0 for none.
fn percentile(v: &[usize], p: f64) -> usize {
    if v.is_empty() {
        return 0;
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    let rank = (p * s.len() as f64).ceil() as usize;
    s[rank.clamp(1, s.len()) - 1]
}

/// The totals over the tasks: picks (all, p50, p90 per task), picks per reason, binaries run
/// whole, and misses.
pub fn rollup(tasks: &[TaskReplay]) -> Value {
    let ok: Vec<&TaskReplay> = tasks.iter().filter(|t| t.error.is_none()).collect();
    let per_task: Vec<usize> = ok.iter().map(|t| t.picks).collect();
    let mut by_reason: BTreeMap<String, usize> = BTreeMap::new();
    for t in &ok {
        for (k, n) in &t.by_reason {
            *by_reason.entry(k.clone()).or_default() += n;
        }
    }
    json!({
        "tasks": tasks.len(),
        "replayed": ok.len(),
        "errors": tasks.len() - ok.len(),
        "picks_total": per_task.iter().sum::<usize>(),
        "picks_p50": percentile(&per_task, 0.5),
        "picks_p90": percentile(&per_task, 0.9),
        "picks_by_reason": by_reason,
        "whole_binaries": ok.iter().map(|t| t.whole_bins.len()).sum::<usize>(),
        "whole_workspace_tasks": ok.iter().filter(|t| t.whole_workspace.is_some()).count(),
        "misses": ok.iter().map(|t| t.misses.len()).sum::<usize>(),
        "tasks_with_misses": ok.iter().filter(|t| !t.misses.is_empty()).count(),
    })
}

/// The rollup in one line, for `mason status` and the Tests page.
pub fn rollup_line(r: &Value) -> String {
    format!(
        "{} tasks replayed, {} tests picked (p50 {}, p90 {} per task), {} binaries run whole, {} misses",
        r["replayed"], r["picks_total"], r["picks_p50"], r["picks_p90"], r["whole_binaries"],
        r["misses"]
    )
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    mason_landing::git::run(dir, args).ok()
}

/// The tasks that landed on `base_ref` since `since_s` (unix seconds), newest first, found from
/// their merge commits (`Merge branch 'mason/<project>/t<N>'`) on its first-parent line. A task's
/// diff is the merge base of the merge's two parents to the task's tip.
pub fn landed_tasks(repo: &Path, base_ref: &str, since_s: u64) -> Vec<Landed> {
    // Git reads a huge "N seconds ago" (10 digits) as an absolute timestamp, so for such ages
    // leave the flag out and let the `ct < since_s` filter below decide.
    let ago = since_s_ago(since_s);
    let ago_arg = format!("--since={ago} seconds ago");
    let mut args = vec!["log", "--first-parent", "--merges"];
    if ago < 100_000_000 {
        args.push(&ago_arg);
    }
    args.extend(["--format=%H%x09%P%x09%ct%x09%s", base_ref]);
    let Some(log) = git(repo, &args) else {
        return vec![];
    };
    let mut out = vec![];
    for line in log.lines() {
        let f: Vec<&str> = line.splitn(4, '\t').collect();
        let [merge, parents, ct, subject] = f[..] else {
            continue;
        };
        let ct: u64 = ct.parse().unwrap_or(0);
        if ct < since_s {
            continue;
        }
        let Some(task) = task_of_subject(subject) else {
            continue;
        };
        let ps: Vec<&str> = parents.split_whitespace().collect();
        let [p1, p2] = ps[..] else { continue };
        let Some(base) = git(repo, &["merge-base", p1, p2]).map(|b| b.trim().to_string()) else {
            continue;
        };
        let files: Vec<String> = git(repo, &["diff", "--name-only", &base, p2])
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        out.push(Landed {
            task,
            merge: merge.to_string(),
            tip: p2.to_string(),
            base,
            landed_ms: ct * 1000,
            files,
        });
    }
    out
}

/// Seconds between `since_s` (a unix time) and now, for git's `--since`.
fn since_s_ago(since_s: u64) -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    now.saturating_sub(since_s).max(1)
}

/// The task number of a merge subject like `Merge branch 'mason/mason/t2329'`.
pub fn task_of_subject(subject: &str) -> Option<u64> {
    let rest = subject.strip_prefix("Merge branch '")?;
    let branch = rest.split('\'').next()?;
    branch.rsplit('/').next()?.strip_prefix('t')?.parse().ok()
}

/// Whether a red test's name is the map's test `name` (equal, or the longer path ends with the
/// other after `::`).
fn same_test(red: &str, name: &str) -> bool {
    red == name || red.ends_with(&format!("::{name}")) || name.ends_with(&format!("::{red}"))
}

/// The map's tests (as `bin/name`) that ran a function of, or opened, one of `files`.
pub fn touching(map: &CoverageMap, files: &[String]) -> BTreeSet<String> {
    let set: BTreeSet<String> = files.iter().cloned().collect();
    let mut out = BTreeSet::new();
    for id in map.bins.keys() {
        let mut names: BTreeSet<&str> = map.tests_in_files(id, &set);
        for f in files {
            names.extend(map.tests_reading(id, f));
        }
        out.extend(names.into_iter().map(|n| crate::covmap::test_key(id, n)));
    }
    out
}

/// The reds that are misses: tests of the map that touched the task's files, were red, and are
/// in neither a picked list nor a binary run whole.
pub fn misses(map: &CoverageMap, files: &[String], bins: &[BinPick], reds: &[Red]) -> Vec<Miss> {
    let touched = touching(map, files);
    let whole: BTreeSet<&str> = bins
        .iter()
        .filter(|b| b.whole.is_some())
        .map(|b| b.id.as_str())
        .collect();
    let picked: BTreeSet<String> = bins
        .iter()
        .flat_map(|b| {
            b.tests
                .iter()
                .map(|(t, _)| crate::covmap::test_key(&b.id, t))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut out: BTreeMap<String, Miss> = BTreeMap::new();
    for key in &touched {
        let Some((id, name)) = crate::covmap::split_key(key) else {
            continue;
        };
        if whole.contains(id) || picked.contains(key) {
            continue;
        }
        if let Some(r) = reds.iter().find(|r| same_test(&r.test, name)) {
            out.entry(key.clone()).or_insert(Miss {
                test: key.clone(),
                source: r.source.clone(),
            });
        }
    }
    out.into_values().collect()
}

/// One task's replay from the selector's answer for its diff. `Err(Some(why))` is "the selector
/// runs everything", `Err(None)` "it could not say".
pub fn analyze(
    task: &Landed,
    map: &CoverageMap,
    picked: Result<Vec<BinPick>, Option<String>>,
    reds: &[Red],
) -> TaskReplay {
    let mut t = TaskReplay {
        task: task.task,
        files: task.files.len(),
        ..Default::default()
    };
    let bins = match picked {
        Ok(b) => b,
        Err(Some(why)) => {
            t.whole_workspace = Some(why);
            t.picks = map.test_count();
            return t;
        }
        Err(None) => {
            t.error = Some("the suite does not narrow by tests".into());
            return t;
        }
    };
    for b in &bins {
        match &b.whole {
            Some(w) => {
                t.whole_bins.push((b.id.clone(), w.clone()));
                t.picks += b.total;
            }
            None => {
                t.narrowed += b.picked;
                t.picks += b.picked;
                for (_, why) in &b.tests {
                    for k in why.iter().map(|c| reason_kind(c)).collect::<BTreeSet<_>>() {
                        *t.by_reason.entry(k).or_default() += 1;
                    }
                }
            }
        }
    }
    t.misses = misses(map, &task.files, &bins, reds);
    t
}

/// The selector for a diff in a checkout of the task's tip: the binaries' picks, or why not.
pub type Select<'a> = dyn Fn(&Path, &Landed) -> Result<Vec<BinPick>, Option<String>> + 'a;

/// Replay `tasks`: check each tip out in a scratch worktree of `repo` under `scratch`, ask
/// `select` and compare with `reds_of`. The scratch worktree is removed after each task.
pub fn replay_tasks(
    repo: &Path,
    scratch: &Path,
    tasks: &[Landed],
    map: &CoverageMap,
    select: &Select,
    reds_of: &dyn Fn(&Landed) -> Vec<Red>,
) -> Vec<TaskReplay> {
    let mut out = vec![];
    for t in tasks {
        let wt: PathBuf = scratch.join(format!("t{}", t.task));
        let _ = std::fs::remove_dir_all(&wt);
        let w = wt.to_string_lossy().to_string();
        let added = git(repo, &["worktree", "add", "--detach", &w, &t.tip]).is_some();
        let r = if added {
            analyze(t, map, select(&wt, t), &reds_of(t))
        } else {
            TaskReplay {
                task: t.task,
                files: t.files.len(),
                error: Some(format!("could not check out {}", t.tip)),
                ..Default::default()
            }
        };
        let _ = git(repo, &["worktree", "remove", "--force", &w]);
        let _ = std::fs::remove_dir_all(&wt);
        out.push(r);
    }
    out
}

/// The report: each task and the rollup.
pub fn report_json(since_s: u64, project: &str, tasks: &[TaskReplay]) -> Value {
    json!({
        "project": project,
        "since": since_s,
        "tasks": tasks.iter().map(TaskReplay::json).collect::<Vec<_>>(),
        "rollup": rollup(tasks),
    })
}

/// The report in words: a line per task, each miss, then the rollup.
pub fn report_lines(report: &Value) -> Vec<String> {
    let mut out = vec![];
    for t in report["tasks"].as_array().into_iter().flatten() {
        if let Some(e) = t["error"].as_str() {
            out.push(format!("#{}: not replayed: {e}", t["task"]));
            continue;
        }
        let reasons: Vec<String> = t["share"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, s)| format!("{k} {:.0}%", s.as_f64().unwrap_or(0.0) * 100.0))
            .collect();
        out.push(format!(
            "#{}: {} tests picked ({}); {} binaries run whole{}",
            t["task"],
            t["picks"],
            if reasons.is_empty() {
                "no narrowed picks".to_string()
            } else {
                reasons.join(", ")
            },
            t["whole_binaries"].as_array().map_or(0, Vec::len),
            t["whole_workspace"]
                .as_str()
                .map(|w| format!("; everything runs: {w}"))
                .unwrap_or_default()
        ));
        for m in t["misses"].as_array().into_iter().flatten() {
            out.push(format!(
                "    MISS {} (red in {})",
                m["test"].as_str().unwrap_or("?"),
                m["source"].as_str().unwrap_or("?")
            ));
        }
    }
    out.push(format!("rollup: {}", rollup_line(&report["rollup"])));
    out
}

// ---- the daemon side ----------------------------------------------------------------------------

use crate::daemon::{now_ms, Daemon};

/// Replay the tasks of `project` (every project with a narrowing test step by default) that
/// landed since `since_s`. The coverage map is the current one.
pub fn replay(d: &Daemon, since_s: u64, project: Option<&str>) -> Result<Value, String> {
    let now = now_ms() / 1000;
    let map = crate::covmap::load_fresh(now)
        .ok_or_else(|| "there is no fresh coverage map to replay against".to_string())?;
    let mut all: Vec<TaskReplay> = vec![];
    let mut names = vec![];
    for (pid, p) in d.projects() {
        if project.is_some_and(|n| n != p.id) {
            continue;
        }
        let def = d.current_def(pid);
        let Some(step) = crate::checkcmd::test_step(&def) else {
            continue;
        };
        let Some(suite) = step
            .suites
            .iter()
            .filter_map(|n| def.testing.suite(n))
            .find(|s| {
                s.narrow_packages
                    && s.dev_command
                        .as_deref()
                        .is_some_and(crate::scope::wants_tests)
            })
        else {
            continue;
        };
        let repo = p.path.clone();
        let tasks = landed_tasks(&repo, &p.base_ref(), since_s);
        let scratch = d.cfg.data_dir.join("narrowing-replay");
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        let baselines = d
            .store
            .baseline_reds_since(since_s * 1000)
            .unwrap_or_default();
        let reds_of = |t: &Landed| -> Vec<Red> {
            let mut v: Vec<Red> = d
                .store
                .task_step_reds(t.task)
                .unwrap_or_default()
                .into_iter()
                .flat_map(|(suite, tests)| {
                    tests.into_iter().map(move |test| Red {
                        source: format!("task #{} test step, suite {suite}", t.task),
                        test,
                    })
                })
                .collect();
            for (at, suite, tests) in &baselines {
                if *at >= t.landed_ms {
                    v.extend(tests.iter().map(|test| Red {
                        source: format!("develop run of {suite}"),
                        test: test.clone(),
                    }));
                }
            }
            v
        };
        let select = |wt: &Path, t: &Landed| {
            crate::checkcmd::narrowed_explained(d, p, &def, suite, wt, &t.files, Some(&t.base))
                .map(|n| n.bins)
        };
        all.extend(replay_tasks(
            &repo, &scratch, &tasks, &map, &select, &reds_of,
        ));
        names.push(p.id.clone());
    }
    if names.is_empty() {
        return Err("no project has a test step that narrows by tests".into());
    }
    Ok(report_json(since_s, &names.join(","), &all))
}

type Slot = std::sync::Arc<std::sync::Mutex<Option<Result<Value, String>>>>;

fn jobs() -> &'static std::sync::Mutex<BTreeMap<u64, Slot>> {
    static JOBS: std::sync::OnceLock<std::sync::Mutex<BTreeMap<u64, Slot>>> =
        std::sync::OnceLock::new();
    JOBS.get_or_init(Default::default)
}

/// Start a replay on its own thread (it takes minutes, longer than a call may wait); its id.
pub fn start(d: &std::sync::Arc<Daemon>, since_s: u64, project: Option<String>) -> u64 {
    let slot: Slot = Default::default();
    let id = now_ms();
    jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, slot.clone());
    let d = d.clone();
    let _ = std::thread::Builder::new()
        .name("narrowing-replay-run".into())
        .spawn(move || {
            let r = replay(&d, since_s, project.as_deref());
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        });
    id
}

/// `{done: false}` while the replay runs, then `{done: true, report}` or `{done: true, error}`.
pub fn poll(id: u64) -> Option<Value> {
    let slot = jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)?
        .clone();
    let r = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Some(match r {
        None => json!({"done": false}),
        Some(Ok(report)) => json!({"done": true, "report": report}),
        Some(Err(e)) => json!({"done": true, "error": e}),
    })
}

/// Where the last daily rollup is kept.
fn rollup_file(d: &Daemon) -> PathBuf {
    d.cfg.data_dir.join("narrowing-rollup.json")
}

/// The last daily rollup in one line, with how old it is, for `mason status`.
pub fn status_line(d: &Daemon) -> Option<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(rollup_file(d)).ok()?).ok()?;
    Some(format!(
        "yesterday's test narrowing replay: {}",
        rollup_line(&v["report"]["rollup"])
    ))
}

/// Replay the last day once a day, when nothing is running, and keep the rollup.
pub fn spawn(d: &std::sync::Arc<Daemon>) {
    if d.cfg.debt_interval.is_zero() {
        return;
    }
    crate::bg::spawn_loop(d, "narrowing-replay", move |weak| {
        crate::bg::sleep(std::time::Duration::from_secs(3600));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        let file = rollup_file(&d);
        let age_ms = std::fs::metadata(&file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map_or(u64::MAX, |e| e.as_millis() as u64);
        if age_ms >= 24 * 3600 * 1000 && d.job_count() == 0 {
            let since = now_ms() / 1000 - 24 * 3600;
            if let Ok(report) = replay(&d, since, None) {
                let _ = std::fs::write(
                    &file,
                    json!({"at_ms": now_ms(), "report": report}).to_string(),
                );
            }
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::affected::{select_with, Old, Pick, Pkg};
    use crate::covtext::{fn_hashes, residue_hash};

    const FILE: &str = "crates/p/src/lib.rs";
    const BASE: &str =
        "pub fn one() -> u8 {\n    1\n}\npub fn two() -> u8 {\n    2\n}\npub fn three() -> u8 {\n    3\n}\n";

    fn git_in(dir: &Path, args: &[&str]) {
        let st = std::process::Command::new("git")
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
            .env("GIT_COMMITTER_DATE", "1700000000 +0000")
            .env("GIT_AUTHOR_DATE", "1700000000 +0000")
            .output()
            .unwrap();
        assert!(
            st.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&st.stderr)
        );
    }

    /// A repository with the base file and two merged tasks: #11 edits `one`, #12 edits `two`.
    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        git_in(r, &["init", "-q", "-b", "main"]);
        let f = r.join(FILE);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, BASE).unwrap();
        git_in(r, &["add", "-A"]);
        git_in(r, &["commit", "-qm", "base"]);
        git_in(r, &["tag", "base"]);
        for (task, from, to) in [(11, "    1\n", "    10\n"), (12, "    2\n", "    20\n")] {
            let b = format!("mason/p/t{task}");
            git_in(r, &["checkout", "-q", "-b", &b, "base"]);
            let now = std::fs::read_to_string(&f).unwrap();
            std::fs::write(&f, now.replacen(from, to, 1)).unwrap();
            git_in(r, &["commit", "-qam", "work"]);
            git_in(r, &["checkout", "-q", "main"]);
            git_in(
                r,
                &[
                    "merge",
                    "-q",
                    "--no-ff",
                    "-m",
                    &format!("Merge branch '{b}'"),
                    &b,
                ],
            );
        }
        d
    }

    fn map() -> CoverageMap {
        let mut m = CoverageMap::new("abcdef0", 1);
        m.bins.insert("p/lib".into(), String::new());
        let hashes = fn_hashes(BASE);
        for (test, f) in [("t_one", "one"), ("t_two", "two"), ("t_three", "three")] {
            let k = crate::covmap::fn_key(FILE, f);
            m.fn_hashes.insert(k.clone(), hashes[f]);
            m.insert_test("p/lib", test, &BTreeSet::from([k]), &BTreeSet::new());
        }
        m.file_hashes.insert(FILE.into(), residue_hash(BASE));
        m
    }

    /// The real selector over the fixture's one package; the tip is read from the checkout and
    /// the old text from the task's merge base.
    fn select(
        repo: &Path,
        map: &CoverageMap,
    ) -> impl Fn(&Path, &Landed) -> Result<Vec<BinPick>, Option<String>> {
        let repo = repo.to_path_buf();
        let map = map.clone();
        move |wt: &Path, t: &Landed| {
            let pkg = Pkg {
                name: "p".into(),
                dir: "crates/p".into(),
                lib: Some("p".into()),
                ..Default::default()
            };
            let read = |p: &str| std::fs::read_to_string(wt.join(p)).ok();
            let old = |p: &str| match git(&repo, &["show", &format!("{}:{p}", t.base)]) {
                Some(s) => Old::Text(s),
                None => Old::Absent,
            };
            let files = vec![FILE.to_string()];
            match select_with(
                &[pkg],
                &t.files,
                &files,
                &read,
                &old,
                "cargo test",
                Some(&map),
                None,
                true,
            ) {
                Pick::All { because } => Err(Some(because)),
                Pick::Some(g) => Ok(g.values().flat_map(|g| g.picks.clone()).collect()),
            }
        }
    }

    #[test]
    fn merge_subjects_name_the_task() {
        assert_eq!(
            task_of_subject("Merge branch 'mason/mason/t2329'"),
            Some(2329)
        );
        assert_eq!(
            task_of_subject("Merge remote-tracking branch 'origin/develop'"),
            None
        );
        assert_eq!(task_of_subject("Merge branch 'feature'"), None);
    }

    #[test]
    fn landed_tasks_come_from_the_merge_commits_with_their_own_diff() {
        let r = repo();
        let t = landed_tasks(r.path(), "main", 0);
        assert_eq!(t.iter().map(|t| t.task).collect::<Vec<_>>(), vec![12, 11]);
        assert!(t.iter().all(|t| t.files == vec![FILE.to_string()]));
    }

    #[test]
    fn a_replay_lists_the_pick_by_function_and_a_red_test_it_missed() {
        let r = repo();
        let m = map();
        let tasks = landed_tasks(r.path(), "main", 0);
        let scratch = tempfile::tempdir().unwrap();
        let sel = select(r.path(), &m);
        // t_three went red in a develop run after both landed; the tasks changed other functions
        // of the file it ran a function of.
        let reds = |_: &Landed| {
            vec![Red {
                source: "develop run of tests".into(),
                test: "t_three".into(),
            }]
        };
        let out = replay_tasks(r.path(), scratch.path(), &tasks, &m, &sel, &reds);
        let by = |n: u64| out.iter().find(|t| t.task == n).unwrap();
        let (one, two) = (by(11), by(12));
        assert_eq!(one.error, None);
        assert_eq!(one.narrowed, 1, "{one:?}");
        assert!(one.by_reason.contains_key("changed functions"), "{one:?}");
        assert_eq!(two.narrowed, 1, "{two:?}");
        for t in [one, two] {
            assert_eq!(
                t.misses,
                vec![Miss {
                    test: "p/lib/t_three".into(),
                    source: "develop run of tests".into()
                }]
            );
        }
        let roll = rollup(&out);
        assert_eq!(roll["tasks"], 2);
        assert_eq!(roll["picks_total"], 2);
        assert_eq!(roll["picks_p50"], 1);
        assert_eq!(roll["picks_p90"], 1);
        assert_eq!(roll["misses"], 2);
        assert_eq!(roll["picks_by_reason"]["changed functions"], 2);
        let lines = report_lines(&report_json(0, "p", &out));
        assert!(
            lines.iter().any(|l| l.contains("MISS p/lib/t_three")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_red_test_the_pick_holds_is_no_miss_and_an_untouched_one_neither() {
        let m = map();
        let bin = BinPick {
            id: "p/lib".into(),
            total: 3,
            picked: 1,
            tests: vec![("t_one".into(), vec!["changed functions".into()])],
            ..Default::default()
        };
        let reds = [
            Red {
                source: "x".into(),
                test: "t_one".into(),
            },
            Red {
                source: "x".into(),
                test: "elsewhere".into(),
            },
        ];
        assert!(misses(&m, &[FILE.to_string()], &[bin], &reds).is_empty());
    }

    #[test]
    fn explain_json_gives_each_test_its_reasons_and_counts_per_reason() {
        let bins = vec![
            BinPick {
                id: "p/lib".into(),
                total: 3,
                picked: 2,
                causes: vec![],
                whole: None,
                folded: None,
                ambient: vec![],
                tests: vec![
                    ("t_one".into(), vec!["changed functions".into()]),
                    (
                        "t_two".into(),
                        vec![
                            "changed functions".into(),
                            "`crates/p/src/lib.rs` changed outside its functions".into(),
                        ],
                    ),
                ],
            },
            BinPick {
                id: "q/lib".into(),
                total: 9,
                whole: Some("the coverage map does not cover it".into()),
                ..Default::default()
            },
        ];
        let v = explain_json(&bins);
        let b = &v["binaries"][0];
        assert_eq!(b["id"], "p/lib");
        assert_eq!(b["tests"][0]["test"], "t_one");
        assert_eq!(b["tests"][0]["reasons"][0], "changed functions");
        assert_eq!(
            b["tests"][1]["reasons"][1],
            "`crates/p/src/lib.rs` changed outside its functions"
        );
        assert_eq!(b["reasons"]["changed functions"], 2);
        assert_eq!(b["reasons"]["changed outside its functions"], 1);
        assert_eq!(
            v["binaries"][1]["whole"],
            "the coverage map does not cover it"
        );
        assert_eq!(v["totals"]["whole_reasons"]["not in the coverage map"], 1);
        assert_eq!(v["totals"]["picked"], 2);
        let lines = explain_lines(&v);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("t_two <- changed functions; ")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("q/lib: whole")),
            "{lines:?}"
        );
    }

    #[test]
    fn the_selector_gives_each_picked_test_its_causes() {
        let r = repo();
        let m = map();
        let t = &landed_tasks(r.path(), "main", 0)[1];
        assert_eq!(t.task, 11);
        let wt = tempfile::tempdir().unwrap();
        git_in(
            r.path(),
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &wt.path().join("w").to_string_lossy(),
                &t.tip,
            ],
        );
        let picked = select(r.path(), &m)(&wt.path().join("w"), t).unwrap();
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].tests[0].0, "t_one");
        assert!(
            picked[0].tests[0]
                .1
                .iter()
                .any(|c| c == "changed functions"),
            "{picked:?}"
        );
    }
}
