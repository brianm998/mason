// SPDX-License-Identifier: GPL-3.0-or-later

//! What the failures of the newest red full run did since (task 3818). The card of a red full
//! run stays red until each failure the record holds has passed on a develop commit that holds
//! its fix, or on any later one when no fix is owed:
//!
//! - a named test or exit script: a green row of `test_greens`, which every run the daemon ran
//!   and that executed it writes (a known-red rerun, a post-landing run, a full test);
//! - a job whose log names no test: a later green of the same job in a run of the base branch.
//!
//! A known-red rerun made on this Mac writes no `test_greens` row, so it also leaves the names
//! it ran and passed, with the commit, for this card alone ([`note_ledger_passes`]). Nothing
//! else reads them: they are no evidence for landing, a test step or a debt.
//!
//! When a fix lands and a test it covers has no such result and no known-red entry, one is
//! entered, so the known-red rerun runs it once on the tip. An entry can leave the ledger before
//! that rerun ran the test (a coverage wave or a landing lifts it, the owner removes it), and a
//! lift is no result here: the card then enters it again, at most [`MAX_ENTRIES`] times in all
//! for a failure of one red run and no sooner than [`ENTRY_PAUSE_MS`] after the last. A test
//! the rerun finds red stays in the ledger, so it is not entered again.
//!
//! A test or script that owes no fix, has no such result and no known-red entry, and has a
//! later develop commit is also run once on the tip ([`crate::suites::run_once`]), with no
//! entry before it. A pass there counts here, wherever the run was made; a red enters the ledger
//! and gets its fix task the normal way. It counts as asked once that run has answered, so one a
//! restart cut off is made again.
//!
//! The run is never called green: a
//! settled one reads `settled`, and nothing else (release check, update channel, landing) reads
//! this.

use crate::ci_card::FullRun;
use crate::ci_watch::Source;
use crate::daemon::Daemon;
use mason_adapters::github::ActionsRun;
use mason_core::full_causes::Unit;
use mason_core::full_test as full;
use mason_core::{LandedOutcome, ProjectId, State, TaskId};
use mason_landing::git;
use mason_store::Store;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The state of a red full run whose failures all passed later.
pub const SETTLED: &str = "settled";

/// How often the record is looked at again.
const CHECK_MS: u64 = 60_000;

/// How many runs' jobs one look may ask the CI host for.
const RUN_FETCHES: usize = 5;

/// How often the card enters one failure into the known-red ledger. A lift with no pass it can
/// read (a deleted script, a wave that lifts it each time) must not repeat for ever.
const MAX_ENTRIES: u32 = 3;

/// The least time between two entries of one failure: as long as the ledger waits before it
/// tries a fix task's rerun again.
const ENTRY_PAUSE_MS: u64 = 3_600_000;

/// How many commits are kept per test: two reruns may end out of order.
const PASSES_KEPT: usize = 4;

/// The commits each test passed on in a known-red rerun, newest last.
type Passes = BTreeMap<String, Vec<String>>;

fn passes_key(project: &str) -> String {
    format!("ledger_passes:{project}")
}

/// Keep that a known-red rerun ran `names` on `commit` and they passed, for the card of a red
/// full run. Kept in the store, so a restart before the card's next look loses nothing.
pub(crate) fn note_ledger_passes(store: &Store, project: &str, commit: &str, names: &[String]) {
    if names.is_empty() {
        return;
    }
    let (commit, names) = (commit.to_string(), names.to_vec());
    let kept = store.edit_meta(&passes_key(project), move |old| {
        let mut all: Passes = old
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        for n in names {
            let at = all.entry(n).or_default();
            at.retain(|c| *c != commit);
            at.push(commit.clone());
            let over = at.len().saturating_sub(PASSES_KEPT);
            at.drain(..over);
        }
        serde_json::to_string(&all).ok()
    });
    if let Err(e) = kept {
        tracing::warn!(project, "rerun passes not kept: {e}");
    }
}

fn ledger_passes(store: &Store, project: &str) -> Option<Passes> {
    let text = store.meta(&passes_key(project)).ok()?;
    Some(
        text.and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default(),
    )
}

/// What the card did for one failure whose fix landed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entered {
    /// The fix task. Once the entry is gone, only this may still say which fix a pass needs.
    pub task: u64,
    /// How many known-red entries the card made for it, and when it made the last.
    pub times: u32,
    pub at_ms: u64,
}

impl Entered {
    fn due(&self, now: u64) -> bool {
        self.times == 0
            || (self.times < MAX_ENTRIES && now >= self.at_ms.saturating_add(ENTRY_PAUSE_MS))
    }
}

/// What is kept between looks, for the full run at `url`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub url: String,
    /// The keys of the failures that have passed. Kept: the record of passes is pruned.
    pub passed: BTreeSet<String>,
    /// The tests a rerun was asked for, through a known-red entry or without one. Without one
    /// it is once each; with one, `entered` bounds it.
    pub asked: BTreeSet<String>,
    /// By failure key. Apart from `asked`, whose stored form older daemons read.
    pub entered: BTreeMap<String, Entered>,
    /// The green jobs (`workflow/job`) of the later runs already read, by run id.
    pub jobs: BTreeMap<u64, BTreeSet<String>>,
    /// The line last written, and whether it says every failure passed.
    pub line: String,
    pub settled: bool,
    pub checked_ms: u64,
    /// The last answer about the green rows, asked for again only when it can have changed.
    pub greens: Option<Greens>,
}

/// One answer of [`Store::green_rows_of`], with all it was asked with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Greens {
    names: Vec<String>,
    trees: Vec<String>,
    /// [`Store::green_marker`] of the trees, read before the rows.
    marker: [i64; 4],
    rows: Vec<(String, String)>,
}

impl Progress {
    pub fn encode(&self) -> Value {
        let jobs: serde_json::Map<String, Value> = self
            .jobs
            .iter()
            .map(|(id, v)| (id.to_string(), json!(v)))
            .collect();
        let entered: serde_json::Map<String, Value> = self
            .entered
            .iter()
            .map(|(k, e)| {
                let v = json!({"task": e.task, "times": e.times, "at_ms": e.at_ms});
                (k.clone(), v)
            })
            .collect();
        let greens = self.greens.as_ref().map(
            |g| json!({"names": g.names, "trees": g.trees, "marker": g.marker, "rows": g.rows}),
        );
        json!({"url": self.url, "passed": self.passed, "asked": self.asked, "jobs": jobs,
               "entered": entered, "line": self.line, "settled": self.settled,
               "checked_ms": self.checked_ms, "greens": greens})
    }

    pub fn decode(v: &Value) -> Option<Progress> {
        v.as_object()?;
        let set = |x: &Value| -> BTreeSet<String> {
            x.as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        };
        Some(Progress {
            url: v["url"].as_str().unwrap_or_default().to_string(),
            passed: set(&v["passed"]),
            asked: set(&v["asked"]),
            entered: v["entered"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, x)| {
                    let e = Entered {
                        task: x["task"].as_u64().unwrap_or(0),
                        times: u32::try_from(x["times"].as_u64().unwrap_or(0)).unwrap_or(u32::MAX),
                        at_ms: x["at_ms"].as_u64().unwrap_or(0),
                    };
                    (k.clone(), e)
                })
                .collect(),
            jobs: v["jobs"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(id, x)| Some((id.parse().ok()?, set(x))))
                .collect(),
            line: v["line"].as_str().unwrap_or_default().to_string(),
            settled: v["settled"].as_bool().unwrap_or(false),
            checked_ms: v["checked_ms"].as_u64().unwrap_or(0),
            greens: Greens::decode(&v["greens"]),
        })
    }
}

impl Greens {
    /// `None` for a part that cannot be read: the rows are then asked for again.
    fn decode(v: &Value) -> Option<Greens> {
        let get = |k: &str| v.get(k).cloned();
        Some(Greens {
            names: serde_json::from_value(get("names")?).ok()?,
            trees: serde_json::from_value(get("trees")?).ok()?,
            marker: serde_json::from_value(get("marker")?).ok()?,
            rows: serde_json::from_value(get("rows")?).ok()?,
        })
    }
}

/// The green rows of `names` on the trees of the `later` commits, from `kept` while the names,
/// the trees and the rows of those trees are as they were.
fn green_rows(
    store: &Store,
    project: &str,
    names: &[String],
    later: &[(String, String)],
    kept: &mut Option<Greens>,
) -> Option<Vec<(String, String)>> {
    let trees: BTreeSet<&String> = later.iter().map(|(_, t)| t).collect();
    let trees: Vec<String> = trees.into_iter().cloned().collect();
    if names.is_empty() || trees.is_empty() {
        return Some(vec![]);
    }
    // Before the rows: a row written between the two reads shows in the next marker.
    let marker = store.green_marker(project, &trees).ok()?;
    if let Some(k) = kept {
        if k.marker == marker && k.names == names && k.trees == trees {
            return Some(k.rows.clone());
        }
    }
    let rows = store.green_rows_of(project, names, &trees).ok()?;
    *kept = Some(Greens {
        names: names.to_vec(),
        trees,
        marker,
        rows: rows.clone(),
    });
    Some(rows)
}

/// One failure of the run: a named test or script, or a job that names none.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Failure {
    /// The test or script name; `workflow/job` for a job.
    name: String,
    test: bool,
    script: bool,
    workflow: String,
    job: String,
}

impl Failure {
    fn key(&self) -> String {
        if self.test {
            self.name.clone()
        } else {
            format!("job:{}", self.name)
        }
    }
}

/// The failures the record's red jobs hold, each once.
fn failures(red: &[full::RedJob]) -> Vec<Failure> {
    let mut out: BTreeMap<String, Failure> = BTreeMap::new();
    for j in red {
        let mut named = false;
        for s in &j.signatures {
            let script = s
                .strip_prefix("scripts/exit/")
                .and_then(|r| r.strip_suffix(".sh"));
            let name = match script {
                Some(id) => id,
                // Cargo targets, reasons and compiler errors are no test names.
                None if full::cargo_test_name(s) => s,
                None => continue,
            };
            named = true;
            let f = Failure {
                name: name.to_string(),
                test: true,
                script: script.is_some(),
                workflow: j.workflow.clone(),
                job: j.job.clone(),
            };
            out.entry(f.key()).or_insert(f);
        }
        if !named {
            let f = Failure {
                name: j.key(),
                test: false,
                script: false,
                workflow: j.workflow.clone(),
                job: j.job.clone(),
            };
            out.entry(f.key()).or_insert(f);
        }
    }
    out.into_values().collect()
}

/// What a failure's fix asks of the commit a pass is on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Needs {
    /// No fix is owed: any later commit.
    Nothing,
    /// The fix task has not landed, or its merge cannot be found: no commit will do yet.
    Pending,
    /// The commit must hold this merge.
    Holds(u64, String),
}

struct Look<'a> {
    d: &'a Daemon,
    project: String,
    repo: std::path::PathBuf,
    /// The develop commits after the run's own, newest first, as `(commit, tree)`.
    later: Vec<(String, String)>,
    /// `(commit, merged task)` of the range.
    merges: Vec<(String, u64)>,
    /// Every commit of the range.
    range: BTreeSet<String>,
    holds: BTreeMap<(String, String), bool>,
}

impl Look<'_> {
    /// Whether commit `c` is a later develop commit that satisfies `needs`.
    fn good(&mut self, c: &str, needs: &Needs) -> bool {
        match needs {
            Needs::Pending => false,
            Needs::Nothing => true,
            Needs::Holds(_, merge) => {
                let repo = &self.repo;
                *self
                    .holds
                    .entry((merge.clone(), c.to_string()))
                    .or_insert_with(|| {
                        git::run(repo, &["merge-base", "--is-ancestor", merge, c]).is_ok()
                    })
            }
        }
    }

    /// Whether `ledger` holds an entry for `name` that a new one would not replace: a base-red
    /// one, expired or not (its rerun is still owed), or a quarantine in force.
    fn entry_stands(&self, ledger: &[mason_store::LedgerRow], name: &str, now: u64) -> bool {
        ledger.iter().any(|r| {
            r.test == name
                && (r.project.is_empty() || r.project == self.project)
                && (r.source == "base" || r.expires_at > now)
        })
    }

    /// Whether the known-red ledger holds the test `name`.
    fn held(&self, name: &str) -> bool {
        self.d
            .store
            .ledger()
            .unwrap_or_default()
            .iter()
            .any(|r| r.test == name && (r.project.is_empty() || r.project == self.project))
    }

    /// The task that fixes `f`: the known-red ledger's, else the newest task filed from this
    /// run that lists it.
    fn fix_task(&self, pid: ProjectId, f: &Failure, url: &str) -> Option<u64> {
        let ledger = self.d.store.ledger().unwrap_or_default();
        let held = ledger
            .iter()
            .filter(|r| f.test && r.test == f.name)
            .filter(|r| r.project.is_empty() || r.project == self.project)
            .filter_map(|r| r.fix_task)
            .max();
        if held.is_some() {
            return held;
        }
        let from_run = format!("Run: {url}\n");
        let listed = format!("- `{}`", f.name);
        let w = self.d.world().ok()?;
        w.tasks
            .values()
            .filter(|t| t.project == pid)
            .filter(|t| t.body.contains(&from_run) && t.body.contains(&listed))
            .map(|t| t.id.0)
            .max()
    }

    fn needs(&self, task: Option<u64>) -> Needs {
        let Some(n) = task else {
            return Needs::Nothing;
        };
        let Ok(w) = self.d.world() else {
            return Needs::Pending;
        };
        let Some(t) = w.tasks.get(&TaskId(n)) else {
            return Needs::Nothing;
        };
        match (t.state, t.landed) {
            (State::Canceled, _) | (State::Landed, Some(LandedOutcome::ClosedNoChange)) => {
                Needs::Nothing
            }
            (State::Landed, _) => self
                .merges
                .iter()
                .find(|(_, m)| *m == n)
                .map_or(Needs::Pending, |(c, _)| Needs::Holds(n, c.clone())),
            _ => Needs::Pending,
        }
    }
}

/// The task a merge subject of `p` landed.
fn merged_task(p: &crate::config::ProjectCfg, subject: &str) -> Option<u64> {
    let branch = subject.strip_prefix("Merge branch '")?.split('\'').next()?;
    let n = branch.rsplit('/').next()?.strip_prefix('t')?.parse().ok()?;
    (p.branch(n) == branch).then_some(n)
}

/// Look at the red full run `f` and write on it what is left of its failures. A run whose red
/// jobs are not on record is left as it is.
pub fn judge(
    d: &Arc<Daemon>,
    pid: ProjectId,
    src: &dyn Source,
    runs: &[ActionsRun],
    f: &mut FullRun,
    progress: &mut Option<Progress>,
    now: u64,
) {
    if progress.as_ref().is_none_or(|p| p.url != f.url) {
        *progress = Some(Progress {
            url: f.url.clone(),
            ..Progress::default()
        });
    }
    let Some(p) = progress.as_mut() else {
        return;
    };
    let fresh = p.checked_ms != 0 && now < p.checked_ms.saturating_add(CHECK_MS);
    if !p.settled && !fresh && look(d, pid, src, runs, f, p, now).is_some() {
        p.checked_ms = now;
    }
    f.line = p.line.clone();
    if p.settled {
        f.state = SETTLED.into();
    }
}

fn look(
    d: &Arc<Daemon>,
    pid: ProjectId,
    src: &dyn Source,
    runs: &[ActionsRun],
    f: &FullRun,
    p: &mut Progress,
    now: u64,
) -> Option<()> {
    let cfg = d.project(pid)?;
    let rows = d.store.red_full_tests_of(&cfg.id, &f.sha).ok()?;
    let rows: Vec<_> = rows.into_iter().filter(|r| !r.red.is_empty()).collect();
    let row = rows
        .iter()
        .find(|r| r.link == f.url)
        .or_else(|| rows.first())?;
    let red = crate::ci_schedule::tested(std::slice::from_ref(row))
        .pop()?
        .red;
    let all = failures(&red);
    if all.is_empty() {
        return None;
    }
    let base = cfg.base_ref();
    let range = format!("{}..{base}", f.sha);
    let lines = |args: &[&str]| -> Option<Vec<(String, String)>> {
        Some(
            git::run(&cfg.path, args)
                .ok()?
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        )
    };
    let all_commits = lines(&["log", "--format=%H%x09%s", &range])?;
    let mut look = Look {
        d,
        project: cfg.id.clone(),
        repo: cfg.path.clone(),
        later: lines(&["log", "--first-parent", "--format=%H%x09%T", &range])?,
        range: all_commits.iter().map(|(c, _)| c.clone()).collect(),
        merges: all_commits
            .into_iter()
            .filter_map(|(c, s)| Some((c, merged_task(cfg, &s)?)))
            .collect(),
        holds: BTreeMap::new(),
    };
    let open: Vec<(&Failure, Needs)> = all
        .iter()
        .filter(|x| !p.passed.contains(&x.key()))
        .map(|x| {
            let task = look
                .fix_task(pid, x, &f.url)
                .or_else(|| p.entered.get(&x.key()).map(|e| e.task));
            (x, look.needs(task))
        })
        .collect();

    let names: Vec<String> = open
        .iter()
        .filter(|(x, _)| x.test)
        .map(|(x, _)| x.name.clone())
        .collect();
    // Read before the passes: a rerun notes its pass before it lifts the entry, so an entry
    // missing here has its pass in what is read next.
    let ledger = d.store.ledger().ok()?;
    let greens = green_rows(&d.store, &cfg.id, &names, &look.later, &mut p.greens)?;
    let reruns = ledger_passes(&d.store, &cfg.id)?;
    read_jobs(src, runs, f, &mut look, &open, p);

    let mut rerun = false;
    let mut unowed: Vec<&Failure> = vec![];
    for (x, needs) in &open {
        let commits: Vec<String> = if x.test {
            let trees: BTreeSet<&str> = greens
                .iter()
                .filter(|(_, n)| *n == x.name)
                .map(|(t, _)| t.as_str())
                .collect();
            // A rerun's commit was the base's tip then; a later merge may have left it off
            // the first-parent line, so it is looked up in the whole range.
            let rerun = reruns.get(&x.name).into_iter().flatten();
            look.later
                .iter()
                .filter(|(_, t)| trees.contains(t.as_str()))
                .map(|(c, _)| c)
                .chain(rerun.filter(|c| look.range.contains(*c)))
                .cloned()
                .collect()
        } else {
            runs.iter()
                .filter(|r| p.jobs.get(&r.id).is_some_and(|j| j.contains(&x.name)))
                .map(|r| r.sha.clone())
                .collect()
        };
        if commits.iter().any(|c| look.good(c, needs)) {
            p.passed.insert(x.key());
            continue;
        }
        match needs {
            Needs::Holds(task, _) if x.test => {
                p.asked.insert(x.key());
                let e = p.entered.entry(x.key()).or_default();
                e.task = *task;
                let gone = !look.entry_stands(&ledger, &x.name, now);
                if gone && e.due(now) && enter(&look, pid, x, *task, &f.sha, now) {
                    e.times += 1;
                    e.at_ms = now;
                    rerun = true;
                    tracing::info!(
                        test = %x.name,
                        task = *task,
                        times = e.times,
                        "entered into the known-red ledger for the card of a red full run"
                    );
                }
            }
            Needs::Nothing if x.test && !p.asked.contains(&x.key()) => unowed.push(x),
            _ => {}
        }
    }
    if !look.later.is_empty() {
        rerun_unowed(&look, d, pid, &unowed, f, p, now);
    }
    if rerun {
        crate::suites::resume_owed_reruns(d);
    }

    let total = all.len();
    let left = all.iter().filter(|x| !p.passed.contains(&x.key())).count();
    let short = |s: &str| s.get(..7).unwrap_or(s).to_string();
    if left > 0 {
        p.line = format!(
            "Full run on {}: {left} of {total} failures left",
            short(&f.sha)
        );
        return Some(());
    }
    let untested = not_tested(src, runs, f, &red)?;
    let tip = git::run(&cfg.path, &["rev-parse", &base]).ok()?;
    p.line = format!(
        "Full run on {} was red; all {total} failures now pass on {}",
        short(&f.sha),
        short(tip.trim())
    );
    match untested {
        0 => {}
        1 => p.line.push_str("; 1 job was not tested"),
        n => p.line.push_str(&format!("; {n} jobs were not tested")),
    }
    p.settled = true;
    tracing::info!(project = %cfg.id, now, "{}", p.line);
    Some(())
}

/// Read the jobs of later runs that may hold a green of a failed job, each run once.
fn read_jobs(
    src: &dyn Source,
    runs: &[ActionsRun],
    f: &FullRun,
    look: &mut Look<'_>,
    open: &[(&Failure, Needs)],
    p: &mut Progress,
) {
    let jobs: Vec<&(&Failure, Needs)> = open.iter().filter(|(x, _)| !x.test).collect();
    let mut fetched = 0;
    let mut newest: Vec<&ActionsRun> = runs
        .iter()
        .filter(|r| r.conclusion.is_some() && r.created_ms > f.since_ms)
        .collect();
    newest.sort_by_key(|r| std::cmp::Reverse(r.created_ms));
    for r in newest {
        if fetched >= RUN_FETCHES {
            break;
        }
        if p.jobs.contains_key(&r.id) || !look.later.iter().any(|(c, _)| *c == r.sha) {
            continue;
        }
        let wanted = jobs
            .iter()
            .any(|(x, needs)| x.workflow == r.workflow && look.good(&r.sha, needs));
        if !wanted {
            continue;
        }
        fetched += 1;
        let Ok(seen) = src.jobs(r.id) else {
            continue;
        };
        let green = seen
            .iter()
            .filter(|j| j.conclusion.as_deref() == Some("success"))
            .filter(|j| jobs.iter().any(|(x, _)| x.job == j.name))
            .map(|j| mason_core::ci_watch::key(&r.workflow, &j.name))
            .collect();
        p.jobs.insert(r.id, green);
    }
}

/// Ask for the one run of the failures that owe no fix. One the ledger holds, or an open task
/// names, is left to that.
fn rerun_unowed(
    look: &Look<'_>,
    d: &Arc<Daemon>,
    pid: ProjectId,
    unowed: &[&Failure],
    f: &FullRun,
    p: &mut Progress,
    now: u64,
) {
    let open = crate::full_causes::open_tasks(d, pid);
    let wanted: Vec<(String, String)> = unowed
        .iter()
        .filter(|x| !look.held(&x.name))
        .filter(|x| {
            crate::full_causes::task_of_name(d, &look.project, &open, &x.name).is_none()
        })
        .filter_map(|x| {
            let jobs = std::slice::from_ref(&x.job);
            let suite = crate::full_causes::suite_of(d, pid, x.script, jobs)?;
            Some((suite, x.name.clone()))
        })
        .collect();
    // A failure that owes no fix and is a test has its name as its key.
    let had = crate::suites::run_once(d, pid, &f.url, &wanted, now);
    p.asked.extend(had.answered);
    p.passed.extend(had.passed);
}

/// Enter a test of a landed fix into the known-red ledger when it holds none, so the ledger's
/// rerun runs it once on the tip. Returns whether it did.
fn enter(
    look: &Look<'_>,
    pid: ProjectId,
    x: &Failure,
    task: u64,
    commit: &str,
    now: u64,
) -> bool {
    // Read again: one may have been entered since the look began.
    let Ok(ledger) = look.d.store.ledger() else {
        return false;
    };
    if look.entry_stands(&ledger, &x.name, now) {
        return false;
    }
    let unit = Unit {
        key: String::new(),
        line: String::new(),
        names: vec![x.name.clone()],
        scripts: x.script.then(|| x.name.clone()).into_iter().collect(),
        log: String::new(),
        jobs: vec![x.job.clone()],
        group: None,
    };
    crate::full_causes::enter(look.d, pid, &look.project, &unit, &x.name, task, commit);
    true
}

/// The jobs of the run that were cut off or never ran: not green, and not among its failures.
fn not_tested(
    src: &dyn Source,
    runs: &[ActionsRun],
    f: &FullRun,
    red: &[full::RedJob],
) -> Option<usize> {
    let Some(run) = runs.iter().find(|r| r.url == f.url) else {
        return Some(0);
    };
    let jobs = src.jobs(run.id).ok()?;
    Some(
        jobs.iter()
            .filter(|j| {
                !matches!(
                    j.conclusion.as_deref(),
                    Some("success" | "skipped" | "neutral")
                )
            })
            .filter(|j| !red.iter().any(|r| r.job == j.name))
            .count(),
    )
}
