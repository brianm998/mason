// SPDX-License-Identifier: GPL-3.0-or-later

//! Scheduled CI runs (s175, decision 0170): the `ci` kind of `[schedule.<name>]`. Dispatches a
//! slow workflow on the base branch when it matters, follows the run, reruns its failed jobs once
//! and files tasks for the reds and the flakes. Off unless a project's overlay has the schedule.
//! The rules are in `mason_core::ci_schedule`; this is the reading, the filing and the keeping.
//! The followed run is kept in the schedule's row (`schedules.follow`), so a restart loses nothing.

use crate::ci_watch::{emit_task, named_keys, save_logs};
use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use crate::full_causes::Owner;
use crate::schedule::{CiSpec, Spec};
use mason_adapters::github::{ActionsJob, GitHub, WorkflowRun};
use mason_core::ci_schedule::{
    self as rules, Failed, Follow, Group, Kind, Phase, Second, Seen, Step,
};
use mason_core::full_causes::{self, JobLog, Unit};
use mason_core::full_test as full;
use mason_core::*;
use mason_store::{FullTestRow, ScheduleRow};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Lines of a failed job's log kept for its task.
const LOG_LINES: usize = 40;

/// The CI host. The GitHub adapter is one; tests give another.
pub trait Host {
    fn runs(&self, workflow: &str, branch: &str) -> Result<Vec<WorkflowRun>, String>;
    fn dispatch(
        &self,
        workflow: &str,
        git_ref: &str,
        inputs: &[(String, String)],
    ) -> Result<(), String>;
    /// The jobs of a run's latest attempt.
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String>;
    fn log_tail(&self, job: u64) -> Option<String>;
    /// A longer end of the job's log, for finding which tests failed.
    fn log_long(&self, job: u64) -> Option<String> {
        self.log_tail(job)
    }
    /// The whole log as far as it is kept, for the test history (#3750).
    fn log_full(&self, job: u64) -> Option<String> {
        self.log_long(job)
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String>;
    /// Cancel a run that is still going.
    fn cancel_run(&self, run: u64) -> Result<(), String>;
}

impl Host for GitHub {
    fn runs(&self, workflow: &str, branch: &str) -> Result<Vec<WorkflowRun>, String> {
        self.workflow_file_runs(workflow, branch)
            .map_err(|e| e.to_string())
    }
    fn dispatch(
        &self,
        workflow: &str,
        git_ref: &str,
        inputs: &[(String, String)],
    ) -> Result<(), String> {
        self.dispatch_workflow(workflow, git_ref, inputs)
            .map_err(|e| e.to_string())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        self.run_jobs(run).map_err(|e| e.to_string())
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        self.job_log_tail(job, LOG_LINES)
    }
    fn log_long(&self, job: u64) -> Option<String> {
        self.job_log_tail(job, 4000)
    }
    fn log_full(&self, job: u64) -> Option<String> {
        self.job_log_tail(job, 200_000)
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        GitHub::rerun_failed(self, run).map_err(|e| e.to_string())
    }
    fn cancel_run(&self, run: u64) -> Result<(), String> {
        GitHub::cancel_run(self, run).map_err(|e| e.to_string())
    }
}

/// What the decision needs from git.
pub trait Repo {
    fn fetch(&self) -> Result<(), String>;
    /// The tree of the base branch's tip, when the repository can say (#3124).
    fn tree_at_tip(&self) -> Option<String> {
        None
    }
    /// The base branch's tip.
    fn tip(&self) -> Result<String, String>;
    /// A file's text at the tip.
    fn file_at_tip(&self, path: &str) -> Result<String, String>;
    /// Files that differ from `sha` to the tip; `None` if `sha` is not in the repository.
    fn changed_since(&self, sha: &str) -> Option<Vec<String>>;
}

struct Git<'a> {
    d: &'a Daemon,
    p: &'a ProjectCfg,
    pid: ProjectId,
}

impl Repo for Git<'_> {
    fn fetch(&self) -> Result<(), String> {
        self.d.fetch_remote(self.pid)
    }
    fn tip(&self) -> Result<String, String> {
        mason_landing::git::run(&self.p.path, &["rev-parse", &self.p.base_ref()])
            .map(|s| s.trim().to_string())
            .map_err(|e| e.to_string())
    }
    fn tree_at_tip(&self) -> Option<String> {
        let spec = format!("{}^{{tree}}", self.p.base_ref());
        mason_landing::git::run(&self.p.path, &["rev-parse", &spec])
            .map(|s| s.trim().to_string())
            .ok()
    }
    fn file_at_tip(&self, path: &str) -> Result<String, String> {
        mason_landing::git::run(
            &self.p.path,
            &["show", &format!("{}:{path}", self.p.base_ref())],
        )
        .map_err(|e| e.to_string())
    }
    fn changed_since(&self, sha: &str) -> Option<Vec<String>> {
        mason_landing::git::run(
            &self.p.path,
            &["cat-file", "-e", &format!("{sha}^{{commit}}")],
        )
        .ok()?;
        let out = mason_landing::git::run(
            &self.p.path,
            &["diff", "--name-only", sha, &self.p.base_ref()],
        )
        .ok()?;
        Some(out.lines().map(String::from).collect())
    }
}

// ---- the followed run, kept in the schedule's row ------------------------------------------------------------

fn phase_name(p: Phase) -> &'static str {
    match p {
        Phase::Locate => "locate",
        Phase::Await1 => "await1",
        Phase::Await2 => "await2",
    }
}

pub fn encode(f: &Follow) -> String {
    json!({
        "run": f.run_id, "phase": phase_name(f.phase), "at": f.at, "before": f.before,
        "failures": f.failures.iter().map(|x| json!({
            "job": x.job, "conclusion": x.conclusion, "log": x.log, "infra": x.infra,
        })).collect::<Vec<_>>(),
    })
    .to_string()
}

pub fn decode(text: &str) -> Option<Follow> {
    let v: Value = serde_json::from_str(text).ok()?;
    let phase = match v["phase"].as_str()? {
        "locate" => Phase::Locate,
        "await1" => Phase::Await1,
        "await2" => Phase::Await2,
        _ => return None,
    };
    let text_of = |x: &Value| x.as_str().unwrap_or_default().to_string();
    Some(Follow {
        run_id: v["run"].as_u64()?,
        phase,
        at: v["at"].as_u64()?,
        before: v["before"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .collect(),
        failures: v["failures"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| Failed {
                job: text_of(&x["job"]),
                conclusion: text_of(&x["conclusion"]),
                log: text_of(&x["log"]),
                infra: x["infra"].as_str().map(String::from),
            })
            .collect(),
    })
}

/// The followed run as the status shows it, or `None` when nothing is followed.
pub fn follow_view(row: &ScheduleRow) -> Option<Value> {
    let f = decode(&row.follow)?;
    Some(json!({
        "run": (f.run_id != 0).then_some(f.run_id),
        "phase": phase_name(f.phase),
        "since": f.at,
        "waiting_for": match f.phase {
            Phase::Locate => "the dispatched run to appear",
            Phase::Await1 => "the first attempt to finish",
            Phase::Await2 => "the rerun of the failed jobs to finish",
        },
    }))
}

// ---- time ---------------------------------------------------------------------------------------------------

/// The local offset from UTC in minutes now; 0 if it cannot be read.
pub(crate) fn local_offset_min() -> i32 {
    crate::localtime::offset_min()
}

/// Is this `ci` schedule due? A followed run is looked at on every tick; otherwise at its time
/// of day, or every so often.
pub fn is_due(row: &ScheduleRow, spec: &Spec, now: u64) -> bool {
    if !row.follow.is_empty() {
        return true;
    }
    let ci = spec.ci.as_ref();
    match ci.and_then(|c| c.at) {
        Some(at) => rules::due_at(row.last_run, now, at, local_offset_min()),
        // A schedule with only `when_quiet` has no clock of its own.
        None if ci.is_some_and(|c| !c.every && c.when_quiet.is_some()) => false,
        None => mason_core::introspect::due(Some(row.last_run), now, row.every_ms),
    }
}

// ---- the record of full tests ------------------------------------------------------------------

pub(crate) fn tested(rows: &[FullTestRow]) -> Vec<full::Tested> {
    rows.iter()
        .map(|r| full::Tested {
            commit: r.commit.clone(),
            trigger: r.trigger.clone(),
            started_ms: r.started_ms,
            finished_ms: r.finished_ms,
            verdict: r.verdict.clone(),
            red: decode_red(&r.red),
        })
        .collect()
}

// ---- the red jobs of a red full test (s1323) ----------------------------------------------------

fn encode_red(jobs: &[full::RedJob]) -> String {
    let v: Vec<Value> = jobs
        .iter()
        .map(|j| {
            json!({"workflow": j.workflow, "job": j.job, "group": j.group,
                   "signatures": j.signatures})
        })
        .collect();
    json!(v).to_string()
}

/// A row that does not read back has no red jobs, which keeps batches whole.
fn decode_red(text: &str) -> Vec<full::RedJob> {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let s = |x: &Value| x.as_str().unwrap_or_default().to_string();
    v.as_array()
        .into_iter()
        .flatten()
        .map(|j| full::RedJob {
            workflow: s(&j["workflow"]),
            job: s(&j["job"]),
            group: s(&j["group"]),
            signatures: j["signatures"]
                .as_array()
                .into_iter()
                .flatten()
                .map(s)
                .collect(),
            ticket: None,
        })
        .collect()
}

/// A time as the status writes it: `01:00` today, `2026-11-20 01:00` before.
pub fn when_text(ms: u64, now: u64) -> String {
    let off = i64::from(local_offset_min()) * 60_000;
    let local = ms as i64 + off;
    let days = local.div_euclid(86_400_000);
    let mins = local.rem_euclid(86_400_000) / 60_000;
    let hm = format!("{:02}:{:02}", mins / 60, mins % 60);
    if days == (now as i64 + off).div_euclid(86_400_000) {
        return hm;
    }
    // Civil date from days since 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {hm}")
}

fn project_name(d: &Daemon, pid: ProjectId) -> String {
    d.project(pid).map(|p| p.id.clone()).unwrap_or_default()
}

/// End the running full test of a schedule, if one is recorded.
fn finish_full(d: &Daemon, pid: ProjectId, schedule: &str, verdict: &str, link: &str) {
    finish_full_of(d, pid, schedule, "", verdict, link, "");
}

/// The open row to end: the one of `commit` when it is named and has an open row, otherwise
/// the first open one (a record that names no commit, or a run of another commit's row).
fn open_row(rows: &[mason_store::FullTestRow], commit: &str) -> Option<u64> {
    let open = || rows.iter().filter(|r| r.finished_ms == 0);
    if !commit.is_empty() {
        // Rows are newest first; the run being followed belongs to its own commit's row.
        if let Some(r) = open().find(|r| r.commit == commit) {
            return Some(r.id);
        }
    }
    open().next().map(|r| r.id)
}

/// End the running full test of the run's commit (#1719), and keep `why` on its row.
fn finish_full_of(
    d: &Daemon,
    pid: ProjectId,
    schedule: &str,
    commit: &str,
    verdict: &str,
    link: &str,
    why: &str,
) {
    let project = project_name(d, pid);
    let rows = d.store.full_tests(&project, schedule).unwrap_or_default();
    if let Some(id) = open_row(&rows, commit) {
        if !why.is_empty() {
            let _ = d.store.append_full_test_note(id, why);
        }
        let _ = d
            .store
            .finish_full_test(id, crate::daemon::now_ms(), verdict, link);
        if let Some(r) = rows
            .iter()
            .find(|r| r.id == id && r.trigger == full::TESTING_PAUSE)
        {
            crate::testing_pause::full_finished(d, pid, r, verdict);
        }
    }
}

/// Keep what a schedule did on the latest full test of it that a testing pause asked for
/// (the tickets it filed), for the card that names them (#2813).
fn note_testing_pause(d: &Daemon, pid: ProjectId, schedule: &str, what: &str) {
    if what.is_empty() {
        return;
    }
    let rows = d
        .store
        .full_tests(&project_name(d, pid), schedule)
        .unwrap_or_default();
    if let Some(r) = rows.first().filter(|r| r.trigger == full::TESTING_PAUSE) {
        let _ = d.store.append_full_test_note(r.id, what);
    }
}

/// The full test that follows a testing pause where the project has no full-CI schedule:
/// every suite of the batch and clients tiers, whole, on the base tip (never on this Mac when it
/// only coordinates: [`crate::suites::run_whole`] places them).
pub fn run_testing_pause_suites(d: &Arc<Daemon>, project: &ProjectCfg) -> String {
    let Some(pid) = d.project_id_by_name(&project.id) else {
        return "no such project".into();
    };
    let repo = Git { d, p: project, pid };
    let go = Go {
        schedule: TESTING_PAUSE_SCHEDULE,
        trigger: full::TESTING_PAUSE,
        force: true,
    };
    suites_as(
        d,
        pid,
        &CiSpec::default(),
        &repo,
        crate::daemon::now_ms(),
        &go,
    )
}

/// The record name of a testing pause's full test when the project has no full-CI schedule.
pub const TESTING_PAUSE_SCHEDULE: &str = "testing-pause";

/// Keep the red jobs of the running full test of a schedule (of `commit` when named).
fn record_red(d: &Daemon, pid: ProjectId, schedule: &str, commit: &str, red: &[full::RedJob]) {
    let project = project_name(d, pid);
    let rows = d.store.full_tests(&project, schedule).unwrap_or_default();
    if let Some(id) = open_row(&rows, commit) {
        if let Err(e) = d.store.set_full_test_red(id, &encode_red(red)) {
            tracing::warn!(schedule, %e, "cannot keep the red jobs of a full test");
        }
    }
}

/// Keep on the running full test of `commit` that it ended with a warning.
fn note_warning(d: &Daemon, pid: ProjectId, schedule: &str, commit: &str, what: &str) {
    let project = project_name(d, pid);
    let rows = d.store.full_tests(&project, schedule).unwrap_or_default();
    if let Some(id) = open_row(&rows, commit) {
        let _ = d.store.append_full_test_note(id, what);
    }
}

/// The red jobs among `logs` that are only warnings, with the tests each named.
fn warned_jobs(d: &Daemon, pid: ProjectId, logs: &[JobLog]) -> BTreeMap<String, Vec<String>> {
    let project = project_name(d, pid);
    if !crate::test_groups::any_warn(d, &project) {
        return BTreeMap::new();
    }
    let def = d.current_def(pid);
    logs.iter()
        .filter_map(|l| {
            let names = crate::warnred::ci_job_warned(d, &project, &def, &l.job, &l.log)?;
            Some((l.job.clone(), names))
        })
        .collect()
}

/// Whether a red unit of a run is only a warning: it names tests, the whole log of each of its
/// jobs accounts for every failure, and the tests are all in `warn` groups. A job may fail
/// ordinary tests beside them: those are their own cause.
fn unit_warned(d: &Daemon, pid: ProjectId, logs: &[JobLog], u: &Unit) -> bool {
    let project = project_name(d, pid);
    if u.group.is_some() || u.names.is_empty() || !crate::test_groups::any_warn(d, &project) {
        return false;
    }
    let def = d.current_def(pid);
    u.jobs.iter().all(|job| {
        logs.iter().any(|l| {
            l.job == *job
                && crate::warnred::ci_log_names(&l.log).is_some()
                && crate::warnred::ci_names_warned(d, &project, &def, job, &u.names)
        })
    })
}

/// The record says a test is running but nothing is followed (it was lost): it was cut off.
fn cut_off_lost(d: &Daemon, pid: ProjectId, schedule: &str) {
    finish_full_of(
        d,
        pid,
        schedule,
        "",
        full::CUT_OFF,
        "",
        "lost: nothing followed it",
    );
}

/// Whether the newest full test of a `suites` schedule is a nightly with no end on record. When
/// no job of the schedule runs in this daemon, an earlier one took it down: the nightly is due
/// again now, not at its next time of day.
pub fn lost_nightly(rows: &[FullTestRow]) -> bool {
    rows.first()
        .is_some_and(|r| r.finished_ms == 0 && r.trigger == full::NIGHTLY)
}

/// The tip is fully tested, or a full test of it is running, or the changes since the last one
/// select no suite; otherwise a full test is worth starting.
pub fn decide_full(
    d: &Daemon,
    pid: ProjectId,
    schedule: &str,
    tip: &str,
    repo: &dyn Repo,
    now: u64,
) -> full::Decision {
    decide_full_proved(d, pid, schedule, tip, repo, now, &[])
}

/// [`decide_full`], and a tip whose tree a whole run already proved for every one of `suites`
/// (the post-land whole test, a landing's whole run) is not tested again (#3124).
pub fn decide_full_proved(
    d: &Daemon,
    pid: ProjectId,
    schedule: &str,
    tip: &str,
    repo: &dyn Repo,
    now: u64,
    suites: &[String],
) -> full::Decision {
    let rows = d
        .store
        .full_tests(&project_name(d, pid), schedule)
        .unwrap_or_default();
    let record = full::decide(
        tip,
        &tested(&rows),
        &|sha| repo.changed_since(sha),
        &|files| !crate::affected::reads_none(files),
        &|ms| when_text(ms, now),
    );
    if !record.start || suites.is_empty() || rows.iter().any(|r| r.finished_ms == 0) {
        return record;
    }
    let proof = repo.tree_at_tip().and_then(|tree| {
        crate::suites::proved_whole(
            &d.store,
            &project_name(d, pid),
            &d.current_def(pid),
            suites,
            &tree,
        )
    });
    match proof {
        Some(run) => full::Decision {
            start: false,
            reason: format!(
                "the tip {} has the tree a whole run ({run}) already proved for every suite",
                full::short(tip)
            ),
        },
        None => record,
    }
}

/// The least time between two full tests that landing batches ask a schedule for: 6 h. Every
/// landing moves the base tip, so without it each batch behind a red full test dispatches a new
/// full run (36 GitHub jobs). Set per schedule with `request_gap`.
pub const REQUEST_GAP_MS: u64 = 6 * 3_600_000;

// ---- running it ----------------------------------------------------------------------------------------------------

/// Run a `ci` schedule: step the followed run if there is one, else decide and dispatch. Returns
/// what happened and whether the schedule itself ran (a followed run that only moved did not).
pub fn run(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    row: &mut ScheduleRow,
    now: u64,
) -> (String, bool) {
    let Some(ci) = spec.ci.as_ref() else {
        return ("not a ci schedule".into(), true);
    };
    let Some(pid) = d.project_id_by_name(&project.id) else {
        return ("no such project".into(), true);
    };
    let what = format!("schedule `{}`", spec.name);
    let host = match crate::ci_watch::source(project, &what) {
        Ok((gh, _)) => gh,
        Err(e) => return (e, true),
    };
    let repo = Git { d, p: project, pid };
    let mut took = String::new();
    if !row.follow.is_empty() {
        let manual = d
            .intro
            .triggers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&crate::schedule::row_name(&project.id, &spec.name))
            .is_some_and(|(t, _)| t == full::MANUAL);
        if manual {
            if let Some(say) = take_over_outdated(d, pid, ci, &spec.name, &host, &repo, row) {
                took = format!("{say}; ");
            }
        }
    }
    if !row.follow.is_empty() {
        let said = follow(d, pid, ci, &spec.name, &host, &repo, row, now);
        if row.follow.is_empty() {
            d.broker.end_full_run(&row.name);
        }
        return (said, false);
    }
    d.broker.end_full_run(&row.name);
    let (trigger, force) = d
        .intro
        .triggers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&crate::schedule::row_name(&project.id, &spec.name))
        .unwrap_or((full::NIGHTLY.into(), false));
    let go = Go {
        schedule: &spec.name,
        trigger: &trigger,
        force,
    };
    let said = dispatch_as(d, pid, ci, &host, &repo, row, now, &go);
    // A deferred run keeps its slot: the next tick asks again.
    let decided = !said.starts_with(DEFERRED);
    (format!("{took}{said}"), decided)
}

/// A manual run asked while a rerun is followed: when the rerun is of a commit develop has moved
/// past, cancel it and drop the follow, so a run on the current head can be dispatched. A rerun
/// of the current head is left alone. Says what it did, or `None` when it did nothing.
pub fn take_over_outdated(
    d: &Daemon,
    pid: ProjectId,
    ci: &CiSpec,
    name: &str,
    host: &dyn Host,
    repo: &dyn Repo,
    row: &mut ScheduleRow,
) -> Option<String> {
    let f = decode(&row.follow)?;
    if f.phase != Phase::Await2 {
        return None;
    }
    let branch = branch_of(d, pid, ci).ok()?;
    let runs = host.runs(&ci.workflow, &branch).ok()?;
    let run = runs.iter().find(|r| r.id == f.run_id)?;
    repo.fetch().ok()?;
    let tip = repo.tip().ok()?;
    if tip == run.sha {
        return None;
    }
    if run.status != "completed" {
        host.cancel_run(f.run_id).ok()?;
    }
    finish_full(d, pid, name, full::CUT_OFF, "");
    row.follow.clear();
    Some(format!(
        "cancelled the rerun of run {} (commit {} is behind develop's head); dispatching on the current head",
        f.run_id,
        run.sha.chars().take(9).collect::<String>()
    ))
}

// ---- the `suites` kind: MASON's own full test (#783) --------------------------------------------

/// Run a `suites` schedule: every listed suite whole on the base tip, here or on GitHub. The
/// same triggers, record and skip rule as the `ci` kind ([`decide_full`]); the run is the debt
/// payment's per-suite run ([`crate::suites::run_whole`]), judged the same way.
pub fn run_suites(d: &Arc<Daemon>, project: &ProjectCfg, spec: &Spec, now: u64) -> String {
    let Some(ci) = spec.ci.as_ref() else {
        return "not a suites schedule".into();
    };
    let Some(pid) = d.project_id_by_name(&project.id) else {
        return "no such project".into();
    };
    let repo = Git { d, p: project, pid };
    let (trigger, force) = d
        .intro
        .triggers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&crate::schedule::row_name(&project.id, &spec.name))
        .unwrap_or((full::NIGHTLY.into(), false));
    let go = Go {
        schedule: &spec.name,
        trigger: &trigger,
        force,
    };
    suites_as(d, pid, ci, &repo, now, &go)
}

/// Decide with the record, run the suites, write the verdict, file what went red or flaked.
pub fn suites_as(
    d: &Arc<Daemon>,
    pid: ProjectId,
    ci: &CiSpec,
    repo: &dyn Repo,
    now: u64,
    asked: &Go,
) -> String {
    use crate::suites::WholeState;
    let go = || -> Result<String, String> {
        repo.fetch()?;
        let project = project_name(d, pid);
        let rows = d
            .store
            .full_tests(&project, asked.schedule)
            .unwrap_or_default();
        // A nightly an earlier daemon left running goes on at its own commit, on its own row.
        let resumed = rows.first().filter(|r| {
            lost_nightly(&rows) && crate::suites::full_run_survives(d, &project, &r.commit)
        });
        let trigger = resumed.map_or(asked.trigger, |_| full::NIGHTLY);
        let started_ms = resumed.map_or(now, |r| r.started_ms);
        let tip = match resumed {
            Some(r) => r.commit.clone(),
            None => {
                let tip = repo.tip()?;
                // Nothing else runs from an earlier daemon, so a row still open was cut off
                // by a restart.
                cut_off_lost(d, pid, asked.schedule);
                let record =
                    decide_full_proved(d, pid, asked.schedule, &tip, repo, now, &ci.suites);
                if !record.start && !asked.force {
                    return Ok(format!("not run: {}", record.reason));
                }
                let _ = d.store.add_full_test(&FullTestRow {
                    project: project.clone(),
                    schedule: asked.schedule.to_string(),
                    commit: tip.clone(),
                    trigger: trigger.to_string(),
                    started_ms: now,
                    ..Default::default()
                });
                tip
            }
        };
        // Under test groups the nightly is what times every test and sorts the groups again, so
        // a suite some other run (a CI job) proved green at this commit still runs.
        let timing =
            trigger == full::NIGHTLY && crate::test_groups::groups_of(d, &project).is_some();
        // A run that goes on does not repeat what it already proved green.
        let force = asked.force || (timing && resumed.is_none());
        let rank = if timing {
            crate::suites::WholeRank::Landing
        } else {
            crate::suites::WholeRank::Below
        };
        // How long the last run of this schedule that ended took.
        let took = rows
            .iter()
            .find(|r| r.verdict == full::GREEN || r.verdict == full::RED)
            .map(|r| r.finished_ms.saturating_sub(r.started_ms));
        let running = std::cell::OnceCell::new();
        let res = crate::suites::run_whole_told(
            d,
            pid,
            &ci.suites,
            &tip,
            force,
            rank,
            &|| !d.is_shutting_down(),
            &|| {
                running.get_or_init(|| {
                    crate::update_plan::scheduled_run_started(
                        d,
                        crate::update_plan::ScheduledRun {
                            project: project.clone(),
                            schedule: asked.schedule.to_string(),
                            commit: tip.clone(),
                            since_ms: crate::daemon::now_ms(),
                            ends_ms: took.map(|t| started_ms.saturating_add(t)),
                        },
                    )
                });
            },
        );
        // A stopping daemon took the run down with it: a red here is no verdict. The row stays
        // open, which is what starts the nightly again in the next daemon ([`lost_nightly`]).
        let green = res.as_ref().is_ok_and(|w| !w.red());
        if trigger == full::NIGHTLY && !green && d.is_shutting_down() {
            return Ok("cut off by a restart; it starts again with the next daemon".into());
        }
        let whole = match res {
            Ok(w) => w,
            Err(e) => {
                finish_full(d, pid, asked.schedule, full::CUT_OFF, "");
                return Err(e);
            }
        };
        let verdict = if whole.red() { full::RED } else { full::GREEN };
        // The range names the last green before this commit, so it is read before the row ends.
        let range = range_note(d, pid, asked.schedule, &whole.tip);
        let warnings: Vec<&str> = whole
            .suites
            .iter()
            .filter(|s| s.state == WholeState::Warned)
            .map(|s| s.note.as_str())
            .collect();
        if !warnings.is_empty() {
            note_warning(d, pid, asked.schedule, &whole.tip, &warnings.join("; "));
        }
        finish_full(d, pid, asked.schedule, verdict, "");
        let base = d.project(pid).map(|p| p.base.clone()).unwrap_or_default();
        let mut filed = vec![];
        for s in &whole.suites {
            let (what, priority) = match s.state {
                WholeState::Red => ("red", red_priority(d, pid)),
                WholeState::Flaky => ("flaky", Priority::Low),
                _ => continue,
            };
            let key = format!("suite `{}` {what} on {base}", s.name);
            if !named_keys(d, pid, std::slice::from_ref(&key)).is_empty() {
                filed.push(format!("{} {what} (already named by an open task)", s.name));
                continue;
            }
            let failing = if s.failing.is_empty() {
                String::new()
            } else {
                format!("\n\nFailing: {}.", s.failing.join(", "))
            };
            let body = format!(
                "The scheduled full test `{}` ran suite `{}` whole on `{base}` at {} and it was {what} (a red test is rerun once before it counts; a flake passed on that rerun).{failing}\n\n{}\n\n{range}\n\nFiled by the schedule `{}`.",
                asked.schedule,
                s.name,
                whole.tip,
                s.note,
                asked.schedule,
            );
            match emit_task(d, pid, key, body, priority, false) {
                Ok(Some(t)) => filed.push(format!("#{t} ({} {what})", s.name)),
                _ => filed.push(format!("{} {what} (could not file)", s.name)),
            }
        }
        note_testing_pause(d, pid, asked.schedule, &filed.join(", "));
        let counts = |st: WholeState| whole.suites.iter().filter(|s| s.state == st).count();
        Ok(format!(
            "ran {} suite(s) on {}: {verdict} ({} green, {} already green, {} flaky, {} excused, {} red){}{}",
            whole.suites.len(),
            full::short(&whole.tip),
            counts(WholeState::Green),
            counts(WholeState::AlreadyGreen),
            counts(WholeState::Flaky),
            counts(WholeState::Excused),
            counts(WholeState::Red),
            if warnings.is_empty() {
                String::new()
            } else {
                format!("; {}", warnings.join("; "))
            },
            if filed.is_empty() {
                String::new()
            } else {
                format!("; filed {}", filed.join(", "))
            }
        ))
    };
    go().unwrap_or_else(|e| format!("could not run: {e}"))
}

/// Why and how a full test is being asked for.
pub struct Go<'a> {
    pub schedule: &'a str,
    /// `nightly`, `quiet` or `manual`.
    pub trigger: &'a str,
    /// Start whatever the record says.
    pub force: bool,
}

fn branch_of(d: &Daemon, pid: ProjectId, ci: &CiSpec) -> Result<String, String> {
    let p = d.project(pid).ok_or("no such project")?;
    Ok(ci.git_ref.clone().unwrap_or_else(|| p.base.clone()))
}

fn infos(runs: &[WorkflowRun]) -> Vec<rules::RunInfo> {
    runs.iter()
        .map(|r| rules::RunInfo {
            id: r.id,
            sha: r.sha.clone(),
            created_ms: r.created_ms,
            completed: r.status == "completed",
            conclusion: r.conclusion.clone(),
            event: r.event.clone(),
            title: r.title.clone(),
            attempt: r.attempt,
        })
        .collect()
}

/// Decide, and dispatch when it is worth a run. Starts following the new run. The schedule's
/// own timer asked: the trigger is `nightly`.
pub fn dispatch(
    d: &Arc<Daemon>,
    pid: ProjectId,
    ci: &CiSpec,
    host: &dyn Host,
    repo: &dyn Repo,
    row: &mut ScheduleRow,
    now: u64,
) -> String {
    let name = row.name.rsplit('/').next().unwrap_or("").to_string();
    let go = Go {
        schedule: &name,
        trigger: full::NIGHTLY,
        force: false,
    };
    dispatch_as(d, pid, ci, host, repo, row, now, &go)
}

/// What a deferred full-CI dispatch says first (s1218).
const DEFERRED: &str = "deferred: ";

/// Whether a non-forced full-CI run should wait (s1218): task work waits for GitHub runner
/// units, or the `gha` pool is used beyond `share_pct` percent of `limit`. `None` means start.
/// A run already dispatched cannot be capped; this only decides when it starts.
pub fn full_start_deferred(
    used: u32,
    limit: u32,
    share_pct: u32,
    task_waiting: u32,
) -> Option<String> {
    if task_waiting > 0 {
        return Some(format!(
            "{task_waiting} task request(s) wait for GitHub runner units"
        ));
    }
    if u64::from(used) * 100 > u64::from(limit) * u64::from(share_pct) {
        return Some(format!(
            "{used} of {limit} gha units are in use, above the full-CI share of {share_pct}%"
        ));
    }
    None
}

/// How a due full test is let go (`max_defer`).
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    /// Nothing holds it.
    Now,
    /// Something holds it, but it has been deferred for `max_defer` (the milliseconds since it
    /// was due): it starts anyway.
    Late(u64),
    /// Wait; the schedule asks again on the next tick.
    Defer(String),
}

/// [`full_start_deferred`] with a latest start: a run due at `due` (ms) that `max_defer` ms have
/// passed since is no longer deferred. With `max_defer` or `due` unset the deferral is unchanged.
pub fn full_start_gate(
    used: u32,
    limit: u32,
    share_pct: u32,
    task_waiting: u32,
    max_defer: Option<u64>,
    due: Option<u64>,
    now: u64,
) -> Start {
    let Some(why) = full_start_deferred(used, limit, share_pct, task_waiting) else {
        return Start::Now;
    };
    match (max_defer, due) {
        (Some(m), Some(due)) if now.saturating_sub(due) >= m => Start::Late(now - due),
        _ => Start::Defer(why),
    }
}

/// The latest start a full test with an `at` time gets when it sets no `max_defer`: 3 hours.
pub const DEFAULT_MAX_DEFER_MS: u64 = 3 * 3_600_000;

/// When a timed full-CI schedule fell due: its latest time of day, or its last run plus its
/// period. `None` for a schedule with only `when_quiet`, which has no clock.
fn due_since(ci: &CiSpec, row: &ScheduleRow, now: u64) -> Option<u64> {
    match ci.at {
        Some(at) => {
            let t = mason_core::ci_schedule::latest_start(now, at, local_offset_min());
            Some(t.max(0) as u64)
        }
        None if ci.every || ci.when_quiet.is_none() => {
            Some(row.last_run.saturating_add(row.every_ms))
        }
        None => None,
    }
}

/// The local time of day of `ms` since the epoch, "04:00".
fn clock_text(ms: u64) -> String {
    let min = (ms / 60_000) as i64 + i64::from(local_offset_min());
    let m = min.rem_euclid(1440);
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// "4 h" or "35 min": a span for a status line.
fn span_text(ms: u64) -> String {
    if ms >= 3_600_000 {
        format!("{} h", ms / 3_600_000)
    } else {
        format!("{} min", ms / 60_000)
    }
}

/// Why a full run goes without its macOS legs (#1655): a task request waits for `gha-macos`,
/// or the pool is already full (`cap`: its limit or the account's macOS ceiling, the lower). `None`: the legs may run.
pub fn macos_left_out(used: u32, cap: u32, task_waiting: u32) -> Option<String> {
    if task_waiting > 0 || used >= cap {
        return Some("macOS legs left out: a task waits for a macOS runner".to_string());
    }
    None
}

/// The inputs a full run is dispatched with: the configured ones, plus `max_runners` (#1280)
/// unless the schedule sets that input itself, plus `max_macos_runners` (#1655): the schedule's
/// own, else half of the account's macOS ceiling (at least 1). `macos_off` sends `macos=false`.
fn dispatch_inputs(ci: &CiSpec, macos_ceiling: u32, macos_off: bool) -> Vec<(String, String)> {
    let mut v = ci.inputs.clone();
    if !v.iter().any(|(k, _)| k == "max_runners") {
        v.push(("max_runners".to_string(), ci.max_runners.to_string()));
    }
    if !v.iter().any(|(k, _)| k == "max_macos_runners") {
        let n = ci.max_macos_runners.unwrap_or((macos_ceiling / 2).max(1));
        v.push(("max_macos_runners".to_string(), n.to_string()));
    }
    if macos_off {
        v.retain(|(k, _)| k != "macos");
        v.push(("macos".to_string(), "false".to_string()));
    } else if !v.iter().any(|(k, _)| k == "macos") {
        v.push(("macos".to_string(), "true".to_string()));
    }
    v
}

/// The most runners one full run may use: `share_pct` percent of the `gha` pool, at least 1.
/// `None` when the pool has no limit to take a share of.
pub fn full_runner_cap(limit: u32, share_pct: u32) -> Option<u32> {
    if limit == 0 {
        return None;
    }
    let n = u64::from(limit) * u64::from(share_pct.min(100)) / 100;
    Some((n as u32).max(1))
}

/// Bound the `max_runners` input to `cap` (#2499), so a started run cannot exceed its share of
/// the pool, whatever the schedule asked for. Returns the value sent.
fn cap_max_runners(inputs: &mut [(String, String)], cap: Option<u32>) -> u32 {
    let mut sent = 0;
    for (_, v) in inputs.iter_mut().filter(|(k, _)| k == "max_runners") {
        let asked = v.parse::<u32>().unwrap_or(u32::MAX);
        sent = cap.map_or(asked, |c| asked.min(c));
        *v = sent.to_string();
    }
    sent
}

/// [`dispatch`] with the trigger named. Both triggers and the manual one come through here, so
/// one rule decides: the record of full tests first, then what the CI host knows.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_as(
    d: &Arc<Daemon>,
    pid: ProjectId,
    ci: &CiSpec,
    host: &dyn Host,
    repo: &dyn Repo,
    row: &mut ScheduleRow,
    now: u64,
    asked: &Go,
) -> String {
    let mut go = || -> Result<String, String> {
        // Before anything is read from GitHub, and past `max_defer` too: a run dispatched now
        // would queue ahead of that task and be cancelled again (#3714).
        if let Some(waited) = tasks_overdue(d, now).filter(|_| !asked.force) {
            return Ok(format!(
                "{DEFERRED}a task request has waited {} for GitHub runner units",
                span_text(waited)
            ));
        }
        let branch = branch_of(d, pid, ci)?;
        repo.fetch()?;
        let tip = repo.tip()?;
        // Nothing is followed (the caller followed first), so a row still running was lost.
        cut_off_lost(d, pid, asked.schedule);
        let record = decide_full(d, pid, asked.schedule, &tip, repo, now);
        if !record.start && !asked.force {
            return Ok(format!("not dispatched: {}", record.reason));
        }
        let globs = match (&ci.paths_from, ci.paths.is_empty()) {
            (Some(f), _) => Some(
                rules::relevant_globs(&repo.file_at_tip(f)?).map_err(|e| format!("{e} in {f}"))?,
            ),
            (None, false) => Some(ci.paths.clone()),
            (None, true) => None,
        };
        let runs = host.runs(&ci.workflow, &branch)?;
        let decision = rules::decide(
            &infos(&runs),
            &ci.run_name,
            &tip,
            globs.as_deref(),
            &|sha| repo.changed_since(sha),
        );
        if !decision.dispatch && !asked.force {
            return Ok(format!("not dispatched: {}", decision.reason));
        }
        let mut late = None;
        if !asked.force {
            let (used, limit, share) = d.broker.gha_use_for_full();
            let due = (asked.trigger == full::NIGHTLY)
                .then(|| due_since(ci, row, now))
                .flatten();
            match full_start_gate(
                used,
                limit,
                share,
                d.broker.gha_task_waiting() as u32,
                ci.max_defer_ms,
                due,
                now,
            ) {
                Start::Now => {}
                Start::Late(ms) => late = Some(ms),
                Start::Defer(why) => {
                    let by = match (ci.max_defer_ms, due) {
                        (Some(m), Some(due)) => format!(
                            "; starts by {} at the latest",
                            clock_text(due.saturating_add(m))
                        ),
                        _ => String::new(),
                    };
                    return Ok(format!("{DEFERRED}{why}{by}"));
                }
            }
        }
        let (m_used, m_limit, m_ceiling, m_waiting) = d.broker.gha_macos_use();
        let left_out = macos_left_out(m_used, m_limit.min(m_ceiling), m_waiting);
        let mut inputs = dispatch_inputs(ci, m_ceiling, left_out.is_some());
        let (_, limit, share) = d.broker.gha_use();
        let cap = cap_max_runners(&mut inputs, full_runner_cap(limit, share));
        // Size the shards by the measured times, when the workflow takes them (#3750).
        let takes = repo
            .file_at_tip(&format!(".github/workflows/{}", ci.workflow))
            .is_ok_and(|w| w.contains("exit_weights:"));
        if takes {
            let weights = crate::rolling::weights_input(d, &project_name(d, pid));
            if !weights.is_empty() {
                inputs.push(("exit_weights".to_string(), weights));
            }
        }
        host.dispatch(&ci.workflow, &branch, &inputs)?;
        d.broker.note_full_run(&row.name, cap, now);
        let _ = d.store.add_full_test(&FullTestRow {
            project: project_name(d, pid),
            schedule: asked.schedule.to_string(),
            commit: tip.clone(),
            trigger: asked.trigger.to_string(),
            started_ms: now,
            note: left_out.clone().unwrap_or_default(),
            ..Default::default()
        });
        row.follow = encode(&Follow {
            run_id: 0,
            phase: Phase::Locate,
            at: now,
            before: runs.iter().map(|r| r.id).collect(),
            failures: vec![],
        });
        Ok(format!(
            "dispatched {} on {branch} ({}){}: {}",
            ci.workflow,
            asked.trigger,
            late.map_or(String::new(), |ms| format!(
                "; started after {} of deferral, max_runners capped to {cap}",
                span_text(ms)
            )),
            if decision.dispatch {
                decision.reason
            } else {
                format!("forced; {}", decision.reason)
            }
        ))
    };
    go().unwrap_or_else(|e| format!("could not dispatch: {e}"))
}

/// The exit scripts a log says never ran: the `FAIL sNNN (not run: out of time; ...)` lines, and
/// the scripts of a `MASON-EXIT-PLAN` line (what a shard of `scripts/run-exit-scripts.sh` was to
/// run) that have no `sNNN: N s` line (the runner prints one when a script ends), which is what a
/// job GitHub cut off at its time limit leaves.
pub fn not_run_scripts(log: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut plan: Vec<String> = vec![];
    let mut done: Vec<String> = vec![];
    for l in log.lines() {
        if l.contains("not run: out of time") {
            if let Some(id) = l
                .split("FAIL ")
                .nth(1)
                .and_then(|r| r.split_whitespace().next())
            {
                out.push(id.to_string());
            }
        } else if let Some(r) = l.split("MASON-EXIT-PLAN ").nth(1) {
            plan.extend(r.split_whitespace().map(String::from));
        } else {
            let t: Vec<&str> = l.split_whitespace().collect();
            for w in t.windows(3) {
                if let (Some(id), true, true) = (
                    w[0].strip_suffix(':'),
                    w[1].chars().all(|c| c.is_ascii_digit()) && !w[1].is_empty(),
                    w[2] == "s",
                ) {
                    if id.starts_with('s') {
                        done.push(id.to_string());
                    }
                }
            }
        }
    }
    out.extend(plan.into_iter().filter(|p| !done.contains(p)));
    out
}

/// The cards of full tests that ended without a verdict (#2898), as `(key, kind, text)`: one
/// needs_you card for the latest cut-off run of each full-CI schedule (naming the exit scripts
/// that never ran), and one failed alert when the run before it was cut off too. A testing
/// pause's own run has its card in [`crate::testing_pause::alerts`]; a run somebody cancelled
/// is not one.
pub fn cut_off_alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for proj in d.projects().values() {
        for spec in proj.schedules() {
            if spec.kind == "ci" {
                let rows = d.store.full_tests(&proj.id, &spec.name).unwrap_or_default();
                out.extend(cut_off_cards(&proj.id, &spec.name, &rows));
            }
        }
    }
    out
}

/// The cards for one schedule's rows (newest first); see [`cut_off_alerts`].
pub fn cut_off_cards(
    project: &str,
    schedule: &str,
    rows: &[mason_store::FullTestRow],
) -> Vec<(String, String, String)> {
    let rows: Vec<&mason_store::FullTestRow> = rows
        .iter()
        .filter(|r| {
            r.finished_ms != 0 && !r.note.starts_with("cancelled") && !r.note.contains(YIELDED)
        })
        .collect();
    let Some(last) = rows.first() else {
        return vec![];
    };
    if last.verdict != full::CUT_OFF || last.trigger == full::TESTING_PAUSE {
        return vec![];
    }
    let what = if last.note.trim().is_empty() {
        "no detail was kept".to_string()
    } else {
        last.note.trim().to_string()
    };
    let mut out = vec![(
        format!("full-cut-off:{}", last.id),
        "needs_you".to_string(),
        format!(
            "{project}/{schedule}: the full test of {} was cut off and gave no verdict: {what}",
            full::short(&last.commit)
        ),
    )];
    if rows
        .get(1)
        .is_some_and(|r| r.verdict == full::CUT_OFF && r.trigger != full::TESTING_PAUSE)
    {
        out.push((
            format!("full-cut-off-twice:{project}/{schedule}"),
            "failed".to_string(),
            format!(
                "{project}/{schedule}: two full tests in a row were cut off; the backstop gives no verdict"
            ),
        ));
    }
    out
}

fn is_green(c: &str) -> bool {
    matches!(c, "success" | "neutral" | "skipped")
}

/// A job GitHub stopped or never ran (a cancel, the job time limit, a skip): the run did not
/// finish it, so it is not a red job. A run whose only non-green jobs are these is cut off.
fn is_cut(c: &str) -> bool {
    matches!(c, "cancelled" | "timed_out" | "skipped")
}

/// The priority of a task filed for a red the schedule found. MASON's own project files them
/// urgent: a red full test holds nothing, so priority is what gets the fix done first (and a
/// `green:` update channel waits for it). Tasks of other projects keep `Normal`.
pub(crate) fn red_priority(d: &Daemon, pid: ProjectId) -> Priority {
    if d.project(pid).is_some_and(crate::selfguard::is_self) {
        Priority::Urgent
    } else {
        Priority::Normal
    }
}

/// How long a task's request for GitHub runner units may wait before a full-CI run that no runner
/// has picked up is cancelled to let it pass, and no other is started (#3714).
pub const YIELD_AFTER_MS: u64 = 3_600_000;

/// What the row of a full test cancelled for waiting task work says; not a cut-off to raise.
const YIELDED: &str = "cancelled: it had no runner and a task request had waited";

/// Why task work is held back so long that no full-CI run should stand in its way, if it is.
fn tasks_overdue(d: &Daemon, now: u64) -> Option<u64> {
    let waited = d.broker.gha_task_oldest_wait_ms(now);
    (waited >= YIELD_AFTER_MS).then_some(waited)
}

/// Has no runner taken any job of this run? A run that lost no work by being cancelled: GitHub
/// has it waiting, and its jobs are all unstarted (or were skipped, which runs nothing).
fn no_runner_yet(status: &str, jobs: &[ActionsJob]) -> bool {
    matches!(status, "queued" | "pending" | "waiting" | "requested")
        && jobs.iter().all(|j| {
            j.status != "in_progress"
                && (j.status != "completed" || j.conclusion.as_deref() == Some("skipped"))
        })
}

/// Leave the schedule due, so the ticks ask again for the run that was cancelled.
fn due_again(ci: &CiSpec, row: &mut ScheduleRow, now: u64) {
    row.last_run = match ci.at {
        Some(at) => {
            let t = mason_core::ci_schedule::latest_start(now, at, local_offset_min());
            (t.max(1) as u64) - 1
        }
        None => now.saturating_sub(row.every_ms),
    };
}

/// Cancel the followed run when task work has waited [`YIELD_AFTER_MS`] for the runners and
/// GitHub has given the run none yet (#3714). Only a first attempt of a run the schedule started
/// itself: a rerun's cancel would lose the first attempt's failures, and a run somebody asked
/// for could not be asked for again. Says what it did.
#[allow(clippy::too_many_arguments)]
fn yield_to_tasks(
    d: &Daemon,
    pid: ProjectId,
    ci: &CiSpec,
    name: &str,
    host: &dyn Host,
    run: &WorkflowRun,
    row: &mut ScheduleRow,
    now: u64,
) -> Option<String> {
    let waited = tasks_overdue(d, now)?;
    let asked_for = d
        .store
        .full_tests(&project_name(d, pid), name)
        .unwrap_or_default()
        .iter()
        .find(|r| r.finished_ms == 0)
        .is_some_and(|r| r.trigger == full::MANUAL || r.trigger == full::TESTING_PAUSE);
    if asked_for || !no_runner_yet(&run.status, &host.jobs(run.id).ok()?) {
        return None;
    }
    host.cancel_run(run.id).ok()?;
    let why = format!("{YIELDED} {}", span_text(waited));
    finish_full_of(d, pid, name, &run.sha, full::CUT_OFF, "", &why);
    row.follow.clear();
    due_again(ci, row, now);
    Some(format!(
        "cancelled run {}: no runner had taken it and a task request had waited {}; it is dispatched again when none has waited {}",
        run.id,
        span_text(waited),
        span_text(YIELD_AFTER_MS)
    ))
}

/// Move the followed run one step. Nothing here waits: the next tick looks again.
#[allow(clippy::too_many_arguments)]
pub fn follow(
    d: &Arc<Daemon>,
    pid: ProjectId,
    ci: &CiSpec,
    name: &str,
    host: &dyn Host,
    repo: &dyn Repo,
    row: &mut ScheduleRow,
    now: u64,
) -> String {
    let Some(mut f) = decode(&row.follow) else {
        row.follow.clear();
        return "the followed run's state could not be read; dropped".into();
    };
    let branch = match branch_of(d, pid, ci) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let runs = match host.runs(&ci.workflow, &branch) {
        Ok(r) => r,
        Err(e) => return format!("could not look at the runs: {e}"),
    };
    if f.phase == Phase::Locate {
        let new = runs
            .iter()
            .filter(|r| !f.before.contains(&r.id) && r.event == "workflow_dispatch")
            .filter(|r| ci.run_name.is_empty() || r.title == ci.run_name)
            .max_by_key(|r| r.id);
        if let Some(r) = new {
            f.run_id = r.id;
            f.phase = Phase::Await1;
        }
    }
    let run = (f.phase != Phase::Locate)
        .then(|| runs.iter().find(|r| r.id == f.run_id))
        .flatten();
    let seen = run.map(|r| Seen {
        completed: r.status == "completed",
        attempt: r.attempt,
    });
    let say = match (rules::step(&f, seen, now), run) {
        (Step::Wait, waiting) => {
            if let Some(r) = waiting.filter(|_| f.phase == Phase::Await1) {
                if let Some(say) = yield_to_tasks(d, pid, ci, name, host, r, row, now) {
                    return say;
                }
            }
            row.follow = encode(&f);
            return match f.phase {
                Phase::Locate => "waiting for the dispatched run to appear".into(),
                _ => format!("following run {}", f.run_id),
            };
        }
        (Step::Drop, _) => {
            finish_full(d, pid, name, full::CUT_OFF, "");
            format!("dropped run {}: it did not finish in time", f.run_id)
        }
        (Step::ByHand, _) => {
            finish_full(d, pid, name, full::CUT_OFF, "");
            format!(
                "run {} was rerun by hand; not classified (its first attempt's failures are gone)",
                f.run_id
            )
        }
        (Step::Check, Some(r)) if r.conclusion.as_deref() == Some("cancelled") => {
            // Someone cancelled the run (a job cut off at its time limit leaves the run
            // `failure`, not `cancelled`): nothing failed, so nothing is rerun or filed.
            finish_full_of(d, pid, name, &r.sha, full::CUT_OFF, "", "cancelled");
            format!("run {} was cancelled; not rerun, nothing filed", f.run_id)
        }
        (Step::Check, Some(r)) => {
            record_jobs(d, pid, host, f.run_id, &r.sha);
            let outdated = repo.fetch().is_ok() && repo.tip().is_ok_and(|t| t != r.sha);
            match check(host, &mut f, outdated, &r.workflow, &ci.group_by) {
                Ok(Checked::Rerunning(say)) => {
                    row.follow = encode(&f);
                    return say;
                }
                Ok(Checked::Superseded {
                    say,
                    red,
                    jobs,
                    grouped,
                    logs,
                    never,
                }) => {
                    // Not rerun, but the run did find these jobs red at its own commit: that
                    // is a finished red full test (#1719), and its reds get their tasks (named
                    // jobs are skipped like on every other path) so the hold has a fix to wait on.
                    let warned = warned_jobs(d, pid, &logs);
                    let all_warned =
                        !red.is_empty() && red.iter().all(|j| warned.contains_key(&j.job));
                    // A test that passes alone is nobody's red (#4448).
                    let alone = crate::suites::red_alone::sift_logs(d, pid, &r.sha, &logs);
                    let all_passed = !red.is_empty()
                        && red
                            .iter()
                            .all(|j| alone.cleared.contains(&j.job) || warned.contains_key(&j.job));
                    let red: Vec<full::RedJob> = red
                        .into_iter()
                        .filter(|j| !warned.contains_key(&j.job) && !alone.cleared.contains(&j.job))
                        .collect();
                    record_red(d, pid, name, &r.sha, &red);
                    let mut parts =
                        file_groups(d, pid, ci, name, r, &jobs, &grouped, &logs, &branch, false);
                    parts.extend(note_never_run(d, pid, never));
                    if !alone.note.is_empty() {
                        parts.push(alone.note.clone());
                    }
                    let (verdict, why) = if all_passed && !all_warned {
                        (
                            full::GREEN,
                            "tests failed under load and passed alone; develop had moved on",
                        )
                    } else if all_warned {
                        (
                            full::GREEN,
                            "only warnings; develop had moved on, so not rerun",
                        )
                    } else {
                        (
                            full::RED,
                            "first attempt red; develop had moved on, so not rerun",
                        )
                    };
                    finish_full_of(d, pid, name, &r.sha, verdict, &r.url, why);
                    format!("{say}; {}", parts.join("; "))
                }
                Ok(Checked::Cut { say, never }) => {
                    let say = match note_never_run(d, pid, never) {
                        Some(n) => format!("{say}; {n}"),
                        None => say,
                    };
                    // Only cancelled or timed-out jobs: nothing failed, so nothing is red.
                    finish_full_of(
                        d,
                        pid,
                        name,
                        &r.sha,
                        full::CUT_OFF,
                        "",
                        "jobs cancelled or timed out; none failed",
                    );
                    say
                }
                Ok(Checked::Green) => {
                    finish_full(
                        d,
                        pid,
                        name,
                        full::GREEN,
                        run.map_or("", |r| r.url.as_str()),
                    );
                    format!("run {} is green", f.run_id)
                }
                Err(e) => {
                    // Not asked again until it answers; give up when it never does.
                    if now.saturating_sub(f.at) > rules::GIVE_UP_MS {
                        finish_full_of(d, pid, name, &r.sha, full::CUT_OFF, "", "given up");
                        row.follow.clear();
                        return format!("dropped run {}: {e}", f.run_id);
                    }
                    row.follow = encode(&f);
                    return format!("run {}: {e}; will try again", f.run_id);
                }
            }
        }
        (Step::Classify, Some(r)) => {
            record_jobs(d, pid, host, f.run_id, &r.sha);
            match classify_and_file(d, pid, ci, name, host, &f, r, &branch) {
                Ok((say, verdict, red)) => {
                    // Before the row ends, so a finished red is never seen without its jobs.
                    record_red(d, pid, name, &r.sha, &red);
                    let why = if verdict == full::CUT_OFF {
                        format!("cut off: {say}")
                    } else {
                        String::new()
                    };
                    finish_full_of(d, pid, name, &r.sha, verdict, &r.url, &why);
                    note_testing_pause(d, pid, name, &say);
                    say
                }
                Err(e) => {
                    if now.saturating_sub(f.at) > rules::GIVE_UP_MS {
                        finish_full_of(d, pid, name, &r.sha, full::CUT_OFF, "", "given up");
                        row.follow.clear();
                        return format!("dropped run {}: {e}", f.run_id);
                    }
                    row.follow = encode(&f);
                    return format!("run {}: {e}; will try again", f.run_id);
                }
            }
        }
        (Step::Check | Step::Classify, None) => {
            row.follow = encode(&f);
            return "waiting".into();
        }
    };
    row.follow.clear();
    say
}

/// Keep what the test jobs of a finished full run did, for the rolling full test (#3750).
/// Only for a project that has one: it reads whole logs.
fn record_jobs(d: &Daemon, pid: ProjectId, host: &dyn Host, run: u64, sha: &str) {
    let Some(p) = d.project(pid) else { return };
    if !p.schedules().iter().any(|s| s.rolling.is_some()) {
        return;
    }
    for j in host.jobs(run).unwrap_or_default() {
        if j.name.starts_with("test") || j.name.starts_with("exit-scripts") {
            if let Some(log) = host.log_full(j.id) {
                crate::rolling::record_log(d, &p.id, sha, &j.name, &log);
            }
        }
    }
}

/// The first attempt finished. `Ok(None)` when it was green; otherwise the failures are taken
/// (the rerun replaces them) and the failed jobs rerun.
fn check(
    host: &dyn Host,
    f: &mut Follow,
    outdated: bool,
    workflow: &str,
    group_by: &rules::GroupBy,
) -> Result<Checked, String> {
    let jobs = host.jobs(f.run_id)?;
    let red: Vec<&ActionsJob> = jobs
        .iter()
        .filter(|j| j.conclusion.as_deref().is_some_and(|c| !is_green(c)))
        .collect();
    if red.is_empty() {
        return Ok(Checked::Green);
    }
    if outdated {
        // Develop has moved on: a rerun would spend runners on code that may be fixed. The
        // schedule dispatches on the current head at its next chance. Jobs GitHub cut off
        // (cancelled, time limit) did not fail, so only the others are red.
        let (cut, real): (Vec<&ActionsJob>, Vec<&ActionsJob>) = red
            .iter()
            .partition(|j| j.conclusion.as_deref().is_some_and(is_cut));
        if real.is_empty() {
            return Ok(Checked::Cut {
                say: format!(
                    "run {}: {} job(s) cancelled or timed out, none failed; cut off, not rerun, nothing filed",
                    f.run_id,
                    cut.len()
                ),
                never: never_run(host, &cut),
            });
        }
        let mut red_jobs = vec![];
        let mut judged = vec![];
        let mut logs = vec![];
        let never = never_run(host, &red);
        for j in &real {
            let log = host.log_long(j.id).unwrap_or_default();
            logs.push(JobLog {
                job: j.name.clone(),
                group: group_by.split(&j.name).1,
                log: log.clone(),
            });
            red_jobs.push(full::RedJob {
                workflow: workflow.to_string(),
                job: j.name.clone(),
                group: group_by.split(&j.name).1,
                signatures: full::red_signatures(&log),
                ticket: None,
            });
            let tail = host.log_tail(j.id).unwrap_or_default();
            judged.push(rules::Judged {
                job: j.name.clone(),
                outcome: rules::Outcome::Red,
                first_log: tail.clone(),
                second_log: tail,
            });
        }
        let mut grouped = rules::group(&judged, group_by);
        grouped.infra = cut.len();
        return Ok(Checked::Superseded {
            say: format!(
                "run {}: {} job(s) failed{}, but develop has moved past its commit; superseded, recorded red, not rerun",
                f.run_id,
                real.len(),
                if cut.is_empty() {
                    String::new()
                } else {
                    format!(" and {} were cancelled or timed out", cut.len())
                }
            ),
            red: red_jobs,
            jobs,
            grouped,
            logs,
            never,
        });
    }
    f.failures = red
        .iter()
        .map(|j| {
            let conclusion = j.conclusion.clone().unwrap_or_default();
            let log = j
                .conclusion
                .as_deref()
                .filter(|c| *c == "failure")
                .and_then(|_| host.log_tail(j.id));
            Failed {
                infra: mason_adapters::ci_infra::judge(
                    &conclusion,
                    true,
                    log.as_deref(),
                    &[],
                    false,
                ),
                log: log.unwrap_or_default(),
                job: j.name.clone(),
                conclusion,
            }
        })
        .collect();
    host.rerun_failed(f.run_id)?;
    f.phase = Phase::Await2;
    Ok(Checked::Rerunning(format!(
        "run {}: {} job(s) failed; rerunning them once",
        f.run_id,
        f.failures.len()
    )))
}

/// What looking at a finished first attempt found.
enum Checked {
    Green,
    Rerunning(String),
    /// Red at an old commit, not rerun: what to say, the red jobs, and the jobs and groups to
    /// file tasks for.
    Superseded {
        say: String,
        red: Vec<full::RedJob>,
        jobs: Vec<ActionsJob>,
        grouped: rules::Grouped,
        /// The whole logs of the red jobs.
        logs: Vec<JobLog>,
        /// The exit scripts no job ran.
        never: Vec<String>,
    },
    /// Nothing failed: every non-green job was cancelled or timed out.
    Cut {
        say: String,
        never: Vec<String>,
    },
}

fn fence(s: &str) -> String {
    // Never close the task's own fence.
    s.replace("```", "'''")
}

fn tails(legs: &[rules::Leg], second: bool) -> String {
    legs.iter()
        .map(|l| {
            let log = if second { &l.second_log } else { &l.first_log };
            let log = if log.trim().is_empty() {
                "(no log available)"
            } else {
                log
            };
            format!("### {}\n```\n{}\n```", l.job, fence(log))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn title_of(workflow: &str, g: &Group, base: &str, rerun: bool) -> String {
    let what = match g.kind {
        Kind::Red if !rerun => "red",
        Kind::Red => "red twice",
        Kind::Flaky => "flaky",
    };
    let keys: Vec<String> = g
        .legs
        .iter()
        .map(|l| mason_core::ci_watch::key(workflow, &l.job))
        .collect();
    let full = format!("{} {what} on {base}", keys.join(", "));
    if full.chars().count() <= 110 {
        full
    } else {
        format!(
            "{} {what} on {base} ({} legs)",
            mason_core::ci_watch::key(workflow, &g.group),
            g.legs.len()
        )
    }
}

fn body_of(
    name: &str,
    workflow: &str,
    g: &Group,
    run: &WorkflowRun,
    base: &str,
    rerun: bool,
) -> String {
    let keys: Vec<String> = g
        .legs
        .iter()
        .map(|l| format!("- `{}`", mason_core::ci_watch::key(workflow, &l.job)))
        .collect();
    let (what, tail_of, which) = match g.kind {
        Kind::Red if !rerun => (
            "failed on its first attempt; develop had moved past the run's commit, so it was not rerun. Check that the failure is still there on the current head before fixing it",
            tails(&g.legs, false),
            "the failed first attempt",
        ),
        Kind::Red => (
            "failed on the first attempt and again when its failed jobs were rerun once, so it is not a one-off",
            tails(&g.legs, true),
            "the rerun",
        ),
        Kind::Flaky => (
            "failed on the first attempt and passed when its failed jobs were rerun once, so it is flaky. Find the cause (a race, a fixed sleep, a timeout too tight for the runner, state shared between tests) and fix it; a retry or a longer timeout alone is not a fix",
            tails(&g.legs, false),
            "the failed first attempt",
        ),
    };
    format!(
        "`{}` {what}.\n\nJobs:\n{}\n\nRun: {}\nCommit: {}\nBranch: `{base}`\n\nLog tail of {which}:\n\n{tail_of}\n\n{}\nFiled by the scheduled CI run `{name}`.",
        mason_core::ci_watch::key(workflow, &g.group),
        keys.join("\n"),
        run.url,
        run.sha,
        crate::closer::FILED_FOR_RED,
    )
}

/// The rerun finished: judge each failed job, then file by group.
#[allow(clippy::too_many_arguments)]
fn classify_and_file(
    d: &Arc<Daemon>,
    pid: ProjectId,
    ci: &CiSpec,
    name: &str,
    host: &dyn Host,
    f: &Follow,
    run: &WorkflowRun,
    base: &str,
) -> Result<(String, &'static str, Vec<full::RedJob>), String> {
    let jobs = host.jobs(f.run_id)?;
    let second: Vec<Second> = f
        .failures
        .iter()
        .filter_map(|x| {
            let j = jobs.iter().find(|j| j.name == x.job)?;
            let c = j.conclusion.clone();
            let red = c.as_deref().is_some_and(|c| !is_green(c));
            let log = (c.as_deref() == Some("failure"))
                .then(|| host.log_tail(j.id))
                .flatten();
            Some(Second {
                job: j.name.clone(),
                done: c.is_some(),
                infra: red
                    .then(|| {
                        mason_adapters::ci_infra::judge(
                            c.as_deref().unwrap_or(""),
                            true,
                            log.as_deref(),
                            &[],
                            false,
                        )
                    })
                    .flatten(),
                conclusion: c,
                log: log.unwrap_or_default(),
            })
        })
        .collect();
    let judged = rules::classify(&f.failures, &second);
    let grouped = rules::group(&judged, &ci.group_by);
    let workflow = run.workflow.as_str();
    let mut logs: Vec<JobLog> = vec![];
    let red_jobs: Vec<full::RedJob> = grouped
        .groups
        .iter()
        .filter(|g| g.kind == Kind::Red)
        .flat_map(|g| g.legs.iter().map(move |l| (g, l)))
        .map(|(g, l)| {
            let log = jobs
                .iter()
                .find(|j| j.name == l.job)
                .and_then(|j| host.log_long(j.id))
                .unwrap_or_default();
            logs.push(JobLog {
                job: l.job.clone(),
                group: g.group.clone(),
                log: log.clone(),
            });
            full::RedJob {
                workflow: workflow.to_string(),
                job: l.job.clone(),
                group: g.group.clone(),
                signatures: full::red_signatures(&log),
                ticket: None,
            }
        })
        .collect();
    // A test that passes alone is nobody's red (#4448).
    let alone = crate::suites::red_alone::sift_logs(d, pid, &run.sha, &logs);
    let mut parts = file_groups(d, pid, ci, name, run, &jobs, &grouped, &logs, base, true);
    if !alone.note.is_empty() {
        parts.push(alone.note.clone());
    }
    if grouped.infra + grouped.unfinished > 0 {
        parts.push(format!(
            "{} job(s) cancelled, infrastructure or unfinished, not filed",
            grouped.infra + grouped.unfinished
        ));
    }
    // A job that only failed `warn` group tests is not red, and no hold waits on it.
    let warned = warned_jobs(d, pid, &logs);
    let red_jobs: Vec<full::RedJob> = red_jobs
        .into_iter()
        .filter(|r| !warned.contains_key(&r.job) && !alone.cleared.contains(&r.job))
        .collect();
    let real_red = grouped
        .groups
        .iter()
        .filter(|g| g.kind == Kind::Red)
        .any(|g| {
            g.legs
                .iter()
                .any(|l| !warned.contains_key(&l.job) && !alone.cleared.contains(&l.job))
        });
    let verdict = if real_red {
        full::RED
    } else if grouped.groups.is_empty() && grouped.infra + grouped.unfinished > 0 {
        full::CUT_OFF
    } else {
        full::GREEN
    };
    // A job GitHub stopped gives no verdict on its scripts, whatever the run's (#2898).
    let unfinished: Vec<&ActionsJob> = jobs
        .iter()
        .filter(|j| j.conclusion.as_deref().is_some_and(|c| !is_green(c)))
        .collect();
    parts.extend(note_never_run(d, pid, never_run(host, &unfinished)));
    Ok((parts.join("; "), verdict, red_jobs))
}

/// The exit scripts the logs of `jobs` say never ran.
fn never_run(host: &dyn Host, jobs: &[&ActionsJob]) -> Vec<String> {
    let mut never: Vec<String> = jobs
        .iter()
        .flat_map(|j| not_run_scripts(&host.log_long(j.id).unwrap_or_default()))
        .collect();
    never.sort();
    never.dedup();
    never
}

/// Keep the scripts that never ran, for the next coverage pass to run first, and name them.
fn note_never_run(d: &Daemon, pid: ProjectId, never: Vec<String>) -> Option<String> {
    if never.is_empty() {
        return None;
    }
    crate::exitcov_reds::note_never_run(d, &project_name(d, pid), &never);
    Some(format!(
        "{} exit script(s) never ran: {}",
        never.len(),
        never.join(", ")
    ))
}

fn counted(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// One task to file for a red or a flake.
struct Filing {
    title: String,
    body: String,
    priority: Priority,
    /// The units it owns (none for a flake).
    units: Vec<Unit>,
    jobs: Vec<String>,
    /// What the status says of it.
    says: String,
}

/// File the tasks of a run and say what happened, one part per line of the schedule's status:
/// reds by cause (largest first, the causes over the cap in one last task), then flaky job
/// groups while the cap allows. What an open task already names is not filed again. Reds that
/// failed twice (`rerun`) enter the known-red ledger with their task.
#[allow(clippy::too_many_arguments)]
fn file_groups(
    d: &Arc<Daemon>,
    pid: ProjectId,
    ci: &CiSpec,
    name: &str,
    run: &WorkflowRun,
    jobs: &[ActionsJob],
    grouped: &rules::Grouped,
    logs: &[JobLog],
    base: &str,
    rerun: bool,
) -> Vec<String> {
    let workflow = run.workflow.as_str();
    let project = project_name(d, pid);
    let range = range_note(d, pid, name, &run.sha);
    let cause_run = crate::full_causes::Run {
        workflow,
        url: &run.url,
        sha: &run.sha,
        base,
        schedule: name,
        rerun,
    };
    let green = d
        .store
        .full_tests(&project, name)
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.verdict == full::GREEN && r.commit != run.sha)
        .map(|r| r.commit)
        .unwrap_or_default();
    let ledger = |u: &Unit, n: &str, t: u64| {
        if rerun {
            crate::full_causes::enter(d, pid, &project, u, n, t, &run.sha);
        }
    };

    let mut covered = vec![];
    let mut red = vec![];
    let (warned, units): (Vec<Unit>, Vec<Unit>) = full_causes::units(logs)
        .into_iter()
        .partition(|u| unit_warned(d, pid, logs, u));
    let warning = (!warned.is_empty()).then(|| {
        let names: Vec<&str> = warned
            .iter()
            .flat_map(|u| u.names.iter().map(String::as_str))
            .collect();
        crate::warnred::note(&names)
    });
    if let Some(w) = &warning {
        note_warning(d, pid, name, &run.sha, w);
    }
    let alone = crate::suites::red_alone::sift_logs(d, pid, &run.sha, logs);
    for mut u in units {
        // The tests that passed alone are nobody's (#4448).
        let named = !u.names.is_empty();
        u.names.retain(|n| !alone.passed.contains(n));
        if named && u.names.is_empty() {
            continue;
        }
        let called = u
            .group
            .clone()
            .unwrap_or_else(|| u.names.first().cloned().unwrap_or_default());
        let whole = u.clone();
        match crate::full_causes::owner(d, pid, &project, workflow, u) {
            Owner::Covered(owned) => {
                for (n, t) in &owned {
                    ledger(&whole, n, *t);
                }
                covered.push(called);
            }
            Owner::Open(rest, owned) => {
                for (n, t) in &owned {
                    ledger(&whole, n, *t);
                }
                red.push(rest);
            }
        }
    }

    // A cap of 0 files nothing, as it always did.
    let cap = ci.max_tickets;
    let mut left: Vec<String> = vec![];
    if cap == 0 {
        left.extend(
            red.drain(..)
                .map(|u| u.group.unwrap_or_else(|| u.names.join(", "))),
        );
    }
    let rest = if red.len() > cap {
        red.split_off(cap - 1)
    } else {
        vec![]
    };
    let priority = red_priority(d, pid);
    let mut filings = vec![];
    for u in red {
        let (title, body) = match &u.group {
            // A job that names no test: the task it always got.
            Some(g) => {
                let legs = grouped
                    .groups
                    .iter()
                    .filter(|x| x.kind == Kind::Red && &x.group == g)
                    .flat_map(|x| &x.legs)
                    .filter(|l| u.jobs.contains(&l.job))
                    .cloned()
                    .collect();
                let group = Group {
                    kind: Kind::Red,
                    group: g.clone(),
                    legs,
                };
                (
                    title_of(workflow, &group, base, rerun),
                    format!(
                        "{}\n\n{range}\n\n{}",
                        body_of(name, workflow, &group, run, base, rerun),
                        crate::full_causes::marker(&u)
                    ),
                )
            }
            None => cause_run.cause(&u, &range),
        };
        let line =
            crate::full_causes::harness_line(d, pid, std::slice::from_ref(&u), &run.sha, &green);
        let says = match &u.group {
            Some(g) => format!("red {g}: 1 cause, no test named"),
            None => format!("red: 1 cause, {}", counted(u.names.len(), "test")),
        };
        filings.push(Filing {
            title,
            body: format!("{line}{body}"),
            priority,
            jobs: u.jobs.clone(),
            units: vec![u],
            says,
        });
    }
    if !rest.is_empty() {
        let (title, body) = cause_run.rest(&rest, &range);
        let line = crate::full_causes::harness_line(d, pid, &rest, &run.sha, &green);
        let tests = rest.iter().map(|u| u.names.len()).sum();
        filings.push(Filing {
            title,
            body: format!("{line}{body}"),
            priority,
            jobs: rest.iter().flat_map(|u| u.jobs.clone()).collect(),
            says: format!(
                "red: {}, {}",
                counted(rest.len(), "cause"),
                counted(tests, "test")
            ),
            units: rest,
        });
    }

    let keys_of = |g: &Group| -> Vec<String> {
        let mut k: Vec<String> = g
            .legs
            .iter()
            .map(|l| mason_core::ci_watch::key(workflow, &l.job))
            .collect();
        k.push(mason_core::ci_watch::key(workflow, &g.group));
        k
    };
    let flaky: Vec<Group> = grouped
        .groups
        .iter()
        .filter(|g| g.kind == Kind::Flaky)
        .cloned()
        .collect();
    let all: Vec<String> = flaky.iter().flat_map(keys_of).collect();
    let named = named_keys(d, pid, &all);
    let sel = rules::select(flaky, ci.max_tickets.saturating_sub(filings.len()), &|g| {
        keys_of(g).iter().any(|k| named.contains_key(k))
    });
    // The suspects of each red filing: the open debts of the range whose changes reach its failing
    // tests (the maps are read once, here).
    let changes = if filings.iter().any(|f| !f.units.is_empty()) {
        range_debt_changes(d, pid, name, &run.sha)
    } else {
        vec![]
    };
    let (cov, exit) = match changes.is_empty() {
        true => (None, None),
        false => crate::nightly_suspects::load_maps(crate::daemon::now_ms() / 1000),
    };
    covered.extend(sel.covered.iter().map(|g| g.group.clone()));
    for g in &sel.file {
        filings.push(Filing {
            title: title_of(workflow, g, base, rerun),
            body: format!(
                "{}\n\n{range}",
                body_of(name, workflow, g, run, base, rerun)
            ),
            priority: Priority::Low,
            units: vec![],
            jobs: g.legs.iter().map(|l| l.job.clone()).collect(),
            says: format!("flaky {}", g.group),
        });
    }

    let mut filed = vec![];
    let mut failed = vec![];
    for mut f in filings {
        if !f.units.is_empty() {
            let mut red: Vec<String> = f
                .units
                .iter()
                .flat_map(|u| {
                    u.names.iter().map(|n| match u.scripts.contains(n) {
                        true => format!("scripts/exit/{n}.sh"),
                        false => n.clone(),
                    })
                })
                .collect();
            red.sort();
            red.dedup();
            let top = crate::nightly_suspects::render(&crate::nightly_suspects::suspects(
                &red,
                &changes,
                cov.as_ref(),
                exit.as_ref(),
            ));
            if !top.is_empty() {
                f.body = format!("{top}\n\n{}", f.body);
            }
        }
        match emit_task(d, pid, f.title, f.body, f.priority, false) {
            Ok(Some(t)) => {
                // A red's task starts with the failed jobs' whole logs (task 1466).
                if !f.units.is_empty() {
                    let logs: Vec<(String, u64, u64)> = f
                        .jobs
                        .iter()
                        .filter_map(|x| {
                            let j = jobs.iter().find(|j| &j.name == x)?;
                            Some((format!("{workflow}/{x}"), run.id, j.id))
                        })
                        .collect();
                    save_logs(d, pid, Some(t), &logs);
                }
                for u in &f.units {
                    for n in &u.names {
                        ledger(u, n, t);
                    }
                }
                filed.push(format!("#{t} ({})", f.says))
            }
            Ok(None) => failed.push(f.says),
            Err(e) => {
                tracing::warn!(schedule = name, %e, "could not file a task for a scheduled CI run");
                failed.push(f.says);
            }
        }
    }
    let mut parts = vec![format!(
        "run {}: {}",
        run.id,
        if filed.is_empty() {
            "nothing filed".to_string()
        } else {
            format!("filed {}", filed.join(", "))
        }
    )];
    if !covered.is_empty() {
        parts.push(format!(
            "already named by an open task or issue: {}",
            covered.join(", ")
        ));
    }
    left.extend(sel.left.iter().map(|g| g.group.clone()));
    if !left.is_empty() {
        parts.push(format!(
            "over the cap of {cap}, left unfiled: {}",
            left.join(", ")
        ));
    }
    if !failed.is_empty() {
        parts.push(format!("could not file: {}", failed.join(", ")));
    }
    parts.extend(warning);
    parts
}

/// The open debts of tasks landed since the last green full test, each with the files its task
/// changed (best effort: empty when the range cannot be read).
fn range_debt_changes(
    d: &Daemon,
    pid: ProjectId,
    schedule: &str,
    sha: &str,
) -> Vec<crate::nightly_suspects::DebtChange> {
    let Some(p) = d.project(pid) else {
        return vec![];
    };
    let project = project_name(d, pid);
    let rows = d.store.full_tests(&project, schedule).unwrap_or_default();
    let Some(green) = rows
        .iter()
        .find(|r| r.verdict == full::GREEN && r.commit != sha)
    else {
        return vec![];
    };
    let debts: Vec<_> = d
        .store
        .debts(None, true)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.project == project)
        .collect();
    if debts.is_empty() {
        return vec![];
    }
    let range = format!("{}..{sha}", green.commit);
    let git = |args: &[&str]| mason_landing::git::run(&p.path, args).map_err(|e| e.to_string());
    let Ok(merges) = git(&["log", "--merges", "--format=%H\t%s", &range]) else {
        return vec![];
    };
    let mut pairs: Vec<(u64, Vec<String>)> = vec![];
    for line in merges.lines() {
        let Some((hash, subject)) = line.split_once('\t') else {
            continue;
        };
        // Only the branch merged in names the task: "origin/develop into mason/p/tN" brings in
        // other tasks' files.
        let merged = subject.split(" into ").next().unwrap_or_default();
        let tasks = full::tasks_in(&[merged.to_string()]);
        let Some(t) = tasks.first() else { continue };
        if !debts.iter().any(|r| r.task == *t) {
            continue;
        }
        let files = git(&["diff", "--name-only", &format!("{hash}^1"), hash])
            .map(|o| o.lines().map(String::from).collect::<Vec<_>>())
            .unwrap_or_default();
        pairs.push((*t, files));
    }
    let files = crate::nightly_suspects::by_task(&pairs);
    debts
        .into_iter()
        .filter_map(|r| {
            Some(crate::nightly_suspects::DebtChange {
                task: r.task,
                debt: r.id,
                scope: r.scope,
                files: files.get(&r.task)?.clone(),
            })
        })
        .collect()
}

/// For a red ticket: the commits since the last green full test and the tasks landed in them
/// whose changes select suites, so the developer starts from a short list. Best effort: a
/// repository that cannot answer says so instead of failing the filing.
fn range_note(d: &Daemon, pid: ProjectId, schedule: &str, sha: &str) -> String {
    let Some(p) = d.project(pid) else {
        return String::new();
    };
    let rows = d
        .store
        .full_tests(&project_name(d, pid), schedule)
        .unwrap_or_default();
    let Some(green) = rows
        .iter()
        .find(|r| r.verdict == full::GREEN && r.commit != sha)
    else {
        return "Since the last green full test: none is on record, so there is no range to name."
            .into();
    };
    let range = format!("{}..{sha}", green.commit);
    let git = |args: &[&str]| mason_landing::git::run(&p.path, args).map_err(|e| e.to_string());
    let count = git(&["rev-list", "--count", &range]).map(|s| s.trim().to_string());
    let merges = git(&["log", "--merges", "--format=%H\t%s", &range]);
    let (Ok(count), Ok(merges)) = (count, merges) else {
        return format!(
            "Since the last green full test {} the range {range} could not be read here.",
            full::short(&green.commit)
        );
    };
    let mut selecting = vec![];
    let mut quiet = vec![];
    for line in merges.lines() {
        let Some((hash, subject)) = line.split_once('\t') else {
            continue;
        };
        let tasks = full::tasks_in(&[subject.to_string()]);
        let Some(t) = tasks.first() else { continue };
        let files = git(&["diff", "--name-only", &format!("{hash}^1"), hash])
            .map(|o| o.lines().map(String::from).collect::<Vec<_>>())
            .unwrap_or_default();
        if crate::affected::reads_none(&files) {
            quiet.push(*t);
        } else {
            selecting.push(*t);
        }
    }
    let list = |v: &[u64]| {
        v.iter()
            .take(30)
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    // Landing leaves suites to this run when it did not run them again (the base moved under a
    // verified batch): those tasks are the first suspects.
    let project = project_name(d, pid);
    let mut owed: Vec<String> = d
        .store
        .debts(None, true)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.project == project && r.reason.starts_with(crate::suites::OWED_TO_FULL_TEST))
        .map(|r| format!("#{} ({})", r.task, r.scope))
        .collect();
    owed.truncate(30);
    format!(
        "Since the last green full test ({} at {}): {count} commit(s), `{range}`.\nTasks landed in it whose changes select suites: {}.\nLanded in it with only docs or other paths no suite reads: {}.\nLanded with suites owed to this run (the base moved under their batch, so landing built and linted but did not run them again): {}.",
        full::short(&green.commit),
        when_text(green.finished_ms, crate::daemon::now_ms()),
        if selecting.is_empty() { "none found".into() } else { list(&selecting) },
        if quiet.is_empty() { "none".into() } else { list(&quiet) },
        if owed.is_empty() { "none".into() } else { owed.join(", ") },
    )
}

// ---- showing the record ----------------------------------------------------------------------

/// The open tasks of `project` that the full test `schedule` filed for its reds, by number.
fn open_fixes(d: &Daemon, project: &str, schedule: &str) -> Vec<u64> {
    let Some(pid) = d.project_id_by_name(project) else {
        return vec![];
    };
    let Ok(w) = d.world() else {
        return vec![];
    };
    let marks = fix_marks(schedule);
    let mut ids: Vec<u64> = w
        .tasks
        .values()
        .filter(|t| t.project == pid && !t.state.is_terminal())
        .filter(|t| marks.iter().any(|m| t.body.contains(m.as_str())))
        .map(|t| t.id.0)
        .collect();
    ids.sort_unstable();
    ids
}

/// The fix tasks of the red full tests of `project`, in any state: for each schedule whose last
/// finished full test is red, what it filed since its last green one. Flaky tasks are no fix of
/// the red. The record is the one the filing leaves: the task's body names its schedule.
pub(crate) fn red_run_fixes(d: &Daemon, project: &str) -> Vec<u64> {
    let Some(pid) = d.project_id_by_name(project) else {
        return vec![];
    };
    let (Some(p), Ok(w)) = (d.project(pid), d.world()) else {
        return vec![];
    };
    let mut ids = vec![];
    for spec in p.schedules() {
        if spec.kind != "ci" && spec.kind != "suites" {
            continue;
        }
        let rows = d.store.full_tests(&p.id, &spec.name).unwrap_or_default();
        let mut done = rows
            .iter()
            .filter(|r| r.finished_ms != 0 && (r.verdict == full::GREEN || r.verdict == full::RED));
        if done.next().is_none_or(|r| r.verdict != full::RED) {
            continue;
        }
        let since = done
            .find(|r| r.verdict == full::GREEN)
            .map_or(0, |r| r.started_ms);
        let marks = fix_marks(&spec.name);
        ids.extend(
            w.tasks
                .values()
                .filter(|t| t.project == pid && t.enqueued_at.0 >= since)
                .filter(|t| !t.title.contains(" flaky on "))
                .filter(|t| marks.iter().any(|m| t.body.contains(m.as_str())))
                .map(|t| t.id.0),
        );
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// The jobs whose failed first attempt a followed run of `project` is running again.
pub(crate) fn rerunning_jobs(d: &Daemon, project: &str) -> Vec<String> {
    let Some(p) = d.project_id_by_name(project).and_then(|i| d.project(i)) else {
        return vec![];
    };
    p.schedules()
        .iter()
        .filter_map(|spec| {
            let name = crate::schedule::row_name(&p.id, &spec.name);
            decode(&d.store.schedule(&name).ok()??.follow)
        })
        .filter(|f| f.phase == Phase::Await2)
        .flat_map(|f| f.failures.into_iter().map(|x| x.job))
        .collect()
}

/// The last line of a body a schedule's red files.
fn fix_marks(schedule: &str) -> [String; 2] {
    [
        format!("Filed by the schedule `{schedule}`."),
        format!("Filed by the scheduled CI run `{schedule}`."),
    ]
}

/// What `mason status`, `mason schedule list` and the monitor show for one full-test schedule.
pub fn full_view(d: &Daemon, project: &ProjectCfg, spec: &Spec) -> Value {
    let now = crate::daemon::now_ms();
    let Some(ci) = spec.ci.as_ref() else {
        return Value::Null;
    };
    let rows = d
        .store
        .full_tests(&project.id, &spec.name)
        .unwrap_or_default();
    let last = rows
        .iter()
        .find(|r| r.finished_ms != 0 && (r.verdict == full::GREEN || r.verdict == full::RED));
    let running = rows.iter().find(|r| r.finished_ms == 0);
    let git = |args: &[&str]| mason_landing::git::run(&project.path, args).ok();
    let base = project.base_ref();
    let (commits, tasks) = match last {
        Some(l) => {
            let range = format!("{}..{base}", l.commit);
            (
                git(&["rev-list", "--count", &range]).and_then(|s| s.trim().parse::<u64>().ok()),
                git(&["log", "--format=%s", &range]).map(|o| {
                    full::tasks_in(&o.lines().map(String::from).collect::<Vec<_>>()).len()
                }),
            )
        }
        None => (None, None),
    };
    let name = crate::schedule::row_name(&project.id, &spec.name);
    let quiet_min = ci.when_quiet.and_then(|_| {
        d.intro
            .quiet
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&name)
            .and_then(|t| t.quiet_min(now))
    });
    let next = full::next_text(ci.at, ci.when_quiet, quiet_min);
    let mut line = match last {
        Some(l) => format!(
            "last full test: {} at {} {} ({}); {} commit(s), {} task(s) landed since",
            full::short(&l.commit),
            when_text(l.finished_ms, now),
            l.verdict,
            l.trigger,
            commits.map_or("?".into(), |n| n.to_string()),
            tasks.map_or("?".into(), |n| n.to_string()),
        ),
        None => "last full test: none on record".to_string(),
    };
    if let Some(r) = running {
        line += &format!(
            "; running now: {} ({}) since {}",
            full::short(&r.commit),
            r.trigger,
            when_text(r.started_ms, now)
        );
    }
    // A red full test stops nothing (#3744): it is shown here with the tasks that fix it.
    let open_fixes = match last {
        Some(l) if l.verdict == full::RED => open_fixes(d, &project.id, &spec.name),
        _ => vec![],
    };
    if !open_fixes.is_empty() {
        let ids: Vec<String> = open_fixes.iter().map(|t| format!("#{t}")).collect();
        line += &format!("; open fix tasks: {}", ids.join(", "));
    }
    line += &format!("; next: {next}");
    json!({
        "project": project.id,
        "schedule": spec.name,
        "line": line,
        "open_fixes": open_fixes,
        "next": next,
        "last": last.map(|l| json!({
            "commit": l.commit, "finished_ms": l.finished_ms, "verdict": l.verdict,
            "trigger": l.trigger, "link": l.link,
        })),
        "running": running.map(|r| json!({
            "commit": r.commit, "started_ms": r.started_ms, "trigger": r.trigger,
        })),
        "commits_since": commits,
        "tasks_since": tasks,
        "quiet_min": quiet_min,
    })
}

/// [`full_view`] for a schedule row (`project/name`); null for anything else.
pub fn full_view_of_row(d: &Daemon, row: &ScheduleRow) -> Value {
    if !["ci", "suites", "rolling"].contains(&row.kind.as_str()) {
        return Value::Null;
    }
    let Some((p, s)) = row.name.split_once('/') else {
        return Value::Null;
    };
    d.project_id_by_name(p)
        .and_then(|pid| d.project(pid))
        .and_then(|pc| {
            pc.schedules()
                .into_iter()
                .find(|x| x.name == s)
                .map(|spec| match spec.kind.as_str() {
                    "rolling" => crate::rolling::view(d, pc, &spec),
                    _ => full_view(d, pc, &spec),
                })
        })
        .unwrap_or(Value::Null)
}

/// Every full-test schedule's view, for `mason status`.
pub fn full_views(d: &Daemon) -> Vec<Value> {
    let mut out = vec![];
    for p in d.projects().values() {
        for spec in p.schedules() {
            if spec.kind == "ci" || spec.kind == "suites" {
                out.push(full_view(d, p, &spec));
            } else if spec.kind == "rolling" {
                out.push(crate::rolling::view(d, p, &spec));
            }
        }
    }
    out
}

#[cfg(test)]
mod cut_off_tests {
    use super::{cut_off_cards, not_run_scripts};
    use mason_store::FullTestRow;

    fn row(id: u64, verdict: &str, note: &str) -> FullTestRow {
        FullTestRow {
            id,
            commit: "abcdef123456".into(),
            trigger: "nightly".into(),
            started_ms: 1,
            finished_ms: 2,
            verdict: verdict.into(),
            note: note.into(),
            ..Default::default()
        }
    }

    #[test]
    fn one_cut_off_run_raises_one_card_and_two_in_a_row_an_alert() {
        let one = [row(
            2,
            "cut off",
            "cut off: 3 exit script(s) never ran: s1, s2, s3",
        )];
        let c = cut_off_cards("p", "nightly", &one);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].1, "needs_you");
        assert!(c[0].2.contains("s1, s2, s3"), "{}", c[0].2);
        let two = [one[0].clone(), row(1, "cut off", "")];
        let c = cut_off_cards("p", "nightly", &two);
        assert_eq!(
            c.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(),
            ["needs_you", "failed"]
        );
        // A verdict after it, a cancel and a green one raise nothing.
        assert!(cut_off_cards(
            "p",
            "nightly",
            &[row(3, "green", ""), row(2, "cut off", "")]
        )
        .is_empty());
        let cancelled = [row(3, "cut off", "cancelled"), row(2, "green", "")];
        assert!(cut_off_cards("p", "nightly", &cancelled).is_empty());
    }

    #[test]
    fn the_scripts_that_never_ran_are_read_from_the_log() {
        let log = "s12: 40 s\nFAIL s301 (not run: out of time; 5 s left)\nFAIL s7 (exit 1)\nFAIL s302 (not run: out of time; 5 s left)\n";
        assert_eq!(not_run_scripts(log), vec!["s301", "s302"]);
        // A job cut at its time limit: the plan names three, two finished.
        let cut = "2026-12-15T01:00:00Z MASON-EXIT-PLAN s1 s2 s3 \n== scripts/exit/s1.sh\ns1: 5 s\nMASON-EXIT-TIME s1 5\ns2: 70 s\n== scripts/exit/s3.sh\n";
        assert_eq!(not_run_scripts(cut), vec!["s3"]);
    }
}

#[cfg(test)]
mod share_tests {
    use super::{full_start_deferred, full_start_gate, Start};

    const H: u64 = 3_600_000;

    #[test]
    fn without_max_defer_the_deferral_is_unchanged() {
        let g = full_start_gate(0, 16, 50, 3, None, Some(0), 100 * H);
        assert!(matches!(g, Start::Defer(_)), "{g:?}");
        // No due time (a quiet-only schedule): never forced.
        let g = full_start_gate(0, 16, 50, 3, Some(4 * H), None, 100 * H);
        assert!(matches!(g, Start::Defer(_)), "{g:?}");
        assert_eq!(full_start_gate(0, 16, 50, 0, None, None, 0), Start::Now);
    }

    #[test]
    fn an_at_schedule_without_max_defer_starts_three_hours_after_it_fell_due() {
        let m = Some(super::DEFAULT_MAX_DEFER_MS);
        let due = Some(H);
        let g = full_start_gate(14, 20, 50, 0, m, due, 3 * H + H - 1);
        assert!(matches!(g, Start::Defer(_)), "{g:?}");
        let g = full_start_gate(14, 20, 50, 0, m, due, 4 * H);
        assert_eq!(g, Start::Late(3 * H));
    }

    #[test]
    fn an_explicit_max_defer_overrides_the_default() {
        let due = Some(H);
        let g = full_start_gate(14, 20, 50, 0, Some(5 * H), due, 4 * H);
        assert!(matches!(g, Start::Defer(_)), "{g:?}");
        let g = full_start_gate(14, 20, 50, 0, Some(5 * H), due, 6 * H);
        assert_eq!(g, Start::Late(5 * H));
    }

    #[test]
    fn a_when_quiet_schedule_without_max_defer_still_waits() {
        let g = full_start_gate(14, 20, 50, 0, None, None, 1000 * H);
        assert!(matches!(g, Start::Defer(_)), "{g:?}");
    }

    #[test]
    fn a_run_deferred_for_max_defer_starts_late() {
        let due = Some(10 * H);
        let g = full_start_gate(0, 16, 50, 3, Some(4 * H), due, 13 * H);
        assert!(matches!(g, Start::Defer(_)), "{g:?}");
        let g = full_start_gate(0, 16, 50, 3, Some(4 * H), due, 14 * H + 5);
        assert_eq!(g, Start::Late(4 * H + 5));
        // The pool over its share is deferred, and overridden, the same way.
        let g = full_start_gate(12, 16, 50, 0, Some(4 * H), due, 20 * H);
        assert_eq!(g, Start::Late(10 * H));
        // Nothing holding it: it starts now, not late.
        assert_eq!(
            full_start_gate(0, 16, 50, 0, Some(4 * H), due, 20 * H),
            Start::Now
        );
    }

    #[test]
    fn waiting_task_work_defers() {
        assert!(full_start_deferred(0, 16, 50, 1).is_some());
    }

    #[test]
    fn use_over_the_share_defers_and_at_the_share_starts() {
        assert!(full_start_deferred(9, 16, 50, 0).is_some());
        assert!(full_start_deferred(8, 16, 50, 0).is_none());
    }

    #[test]
    fn idle_pool_with_no_waiters_starts() {
        assert!(full_start_deferred(0, 16, 50, 0).is_none());
    }

    #[test]
    fn a_zero_limit_starts_only_when_nothing_is_used() {
        assert!(full_start_deferred(0, 0, 50, 0).is_none());
        assert!(full_start_deferred(1, 0, 50, 0).is_some());
    }
}

#[cfg(test)]
mod max_runners_tests {
    use super::*;

    #[test]
    fn a_started_run_is_bounded_to_its_share_of_the_pool() {
        assert_eq!(full_runner_cap(18, 50), Some(9));
        assert_eq!(full_runner_cap(18, 0), Some(1));
        assert_eq!(full_runner_cap(0, 50), None);
        let mut v = vec![("max_runners".to_string(), "14".to_string())];
        assert_eq!(cap_max_runners(&mut v, Some(9)), 9);
        assert_eq!(v[0].1, "9");
        let mut v = vec![("max_runners".to_string(), "4".to_string())];
        assert_eq!(cap_max_runners(&mut v, Some(9)), 4, "a smaller ask stays");
        assert_eq!(cap_max_runners(&mut v, None), 4);
    }

    #[test]
    fn the_dispatch_carries_max_runners() {
        let ci = CiSpec {
            max_runners: 4,
            ..Default::default()
        };
        assert_eq!(
            dispatch_inputs(&ci, 4, false),
            vec![
                ("max_runners".to_string(), "4".to_string()),
                ("max_macos_runners".to_string(), "2".to_string()),
                ("macos".to_string(), "true".to_string())
            ]
        );
        let own = CiSpec {
            inputs: vec![("max_runners".into(), "9".into())],
            ..Default::default()
        };
        assert_eq!(
            dispatch_inputs(&own, 4, false),
            vec![
                ("max_runners".to_string(), "9".to_string()),
                ("max_macos_runners".to_string(), "2".to_string()),
                ("macos".to_string(), "true".to_string())
            ]
        );
    }

    fn get<'a>(v: &'a [(String, String)], k: &str) -> Option<&'a str> {
        v.iter().find(|(n, _)| n == k).map(|(_, x)| x.as_str())
    }

    #[test]
    fn max_macos_runners_comes_from_the_schedule_else_half_the_ceiling() {
        let set = CiSpec {
            max_macos_runners: Some(3),
            ..Default::default()
        };
        assert_eq!(
            get(&dispatch_inputs(&set, 4, false), "max_macos_runners"),
            Some("3")
        );
        let unset = CiSpec::default();
        assert_eq!(
            get(&dispatch_inputs(&unset, 4, false), "max_macos_runners"),
            Some("2")
        );
        assert_eq!(
            get(&dispatch_inputs(&unset, 5, false), "max_macos_runners"),
            Some("2")
        );
        assert_eq!(
            get(&dispatch_inputs(&unset, 1, false), "max_macos_runners"),
            Some("1")
        );
        assert_eq!(
            get(&dispatch_inputs(&unset, 0, false), "max_macos_runners"),
            Some("1")
        );
    }

    #[test]
    fn a_waiting_macos_request_or_a_full_pool_sends_macos_false() {
        let ci = CiSpec {
            inputs: vec![("macos".into(), "true".into())],
            ..Default::default()
        };
        assert!(macos_left_out(0, 4, 1).is_some_and(|w| w.contains("a task waits")));
        assert!(macos_left_out(4, 4, 0).is_some());
        assert!(macos_left_out(1, 4, 0).is_none());
        let off = dispatch_inputs(&ci, 4, true);
        assert_eq!(get(&off, "macos"), Some("false"));
        assert_eq!(off.iter().filter(|(k, _)| k == "macos").count(), 1);
        let on = dispatch_inputs(&CiSpec::default(), 4, false);
        assert_eq!(get(&on, "macos"), Some("true"));
    }
}
