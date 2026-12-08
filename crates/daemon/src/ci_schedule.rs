// SPDX-License-Identifier: GPL-3.0-or-later

//! Scheduled CI runs (s175, decision 0170): the `ci` kind of `[schedule.<name>]`. Dispatches a
//! slow workflow on the base branch when it matters, follows the run, reruns its failed jobs once
//! and files tasks for the reds and the flakes. Off unless a project's overlay has the schedule.
//! The rules are in `mason_core::ci_schedule`; this is the reading, the filing and the keeping.
//! The followed run is kept in the schedule's row (`schedules.follow`), so a restart loses nothing.

use crate::ci_watch::{emit_task, named_keys, save_logs};
use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use crate::schedule::{CiSpec, Spec};
use mason_adapters::github::{ActionsJob, GitHub, WorkflowRun};
use mason_core::ci_schedule::{
    self as rules, Failed, Follow, Group, Kind, Phase, Second, Seen, Step,
};
use mason_core::full_test as full;
use mason_core::*;
use mason_store::{FullTestRow, ScheduleRow};
use serde_json::{json, Value};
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

/// The local offset from UTC in minutes (`date +%z`); 0 if it cannot be read.
pub(crate) fn local_offset_min() -> i32 {
    let out = std::process::Command::new("/bin/date")
        .arg("+%z")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let t = out.trim();
    if t.len() != 5 {
        return 0;
    }
    let sign = if t.starts_with('-') { -1 } else { 1 };
    match (t[1..3].parse::<i32>(), t[3..5].parse::<i32>()) {
        (Ok(h), Ok(m)) => sign * (h * 60 + m),
        _ => 0,
    }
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

/// Say what stands behind each red job, now: an open task the base-branch CI watch holds for
/// it; an open task or issue naming the job or its group; or, when its log named what failed,
/// every one of those being quarantined, in the known-red ledger with an open fix, or named by
/// the title of an open task or issue. A job with none of these keeps `ticket` empty.
pub(crate) fn ticket_reds(d: &Daemon, pid: ProjectId, jobs: &mut [full::RedJob]) {
    use mason_core::ci_watch as watch;
    let Some(p) = d.project(pid) else {
        return;
    };
    // Open tasks: number and title.
    let open: Vec<(u64, String)> = d
        .world()
        .map(|w| {
            w.tasks
                .values()
                .filter(|t| t.project == pid && !t.state.is_terminal())
                .map(|t| (t.id.0, t.title.clone()))
                .collect()
        })
        .unwrap_or_default();
    let is_open = |t: u64| open.iter().any(|o| o.0 == t);
    let seen = crate::ci_watch::load(d, &p.id).state;
    let issues: Vec<String> = d
        .store
        .tracker_items(&p.id)
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.open)
        .map(|i| i.title)
        .collect();
    let now = crate::daemon::now_ms();
    let ledger = d.store.ledger().unwrap_or_default();
    let behind_test = |sig: &str| -> Option<String> {
        let entry = ledger.iter().find(|e| {
            (e.test == sig || e.test == watch::short(sig))
                && e.expires_at > now
                && (matches!(e.source.as_str(), "owner" | "flaky")
                    || e.fix_task.is_some_and(is_open))
        });
        if let Some(e) = entry {
            return Some(match e.fix_task.filter(|t| is_open(*t)) {
                Some(t) => format!("#{t}"),
                None => format!("quarantine of {}", e.test),
            });
        }
        if let Some((t, _)) = open.iter().find(|(_, title)| watch::mentions(title, sig)) {
            return Some(format!("#{t}"));
        }
        issues
            .iter()
            .any(|title| watch::mentions(title, sig))
            .then(|| "an open issue".to_string())
    };
    for j in jobs {
        let held = seen
            .workflows
            .get(&j.workflow)
            .and_then(|w| w.jobs.get(&j.job))
            .and_then(|s| s.ticket)
            .filter(|t| is_open(*t));
        if let Some(t) = held {
            j.ticket = Some(format!("#{t}"));
            continue;
        }
        let keys = [
            j.key(),
            watch::key(&j.workflow, &j.group),
            watch::group_key(&j.workflow, &j.job),
        ];
        if let Some(named) = named_keys(d, pid, &keys).into_values().next() {
            j.ticket = Some(named.map_or("an open issue".into(), |t| format!("#{t}")));
            continue;
        }
        // The cargo target of the rerun hint (`-p ...`) is not a failure of its own.
        let tests: Vec<&String> = j
            .signatures
            .iter()
            .filter(|s| !s.starts_with('-'))
            .collect();
        let behind: Option<Vec<String>> = tests.iter().map(|s| behind_test(s)).collect();
        j.ticket = behind.filter(|b| !b.is_empty()).map(|mut b| {
            b.sort();
            b.dedup();
            b.join(", ")
        });
    }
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
    }
}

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
    let rows = d
        .store
        .full_tests(&project_name(d, pid), schedule)
        .unwrap_or_default();
    full::decide(
        tip,
        &tested(&rows),
        &|sha| repo.changed_since(sha),
        &|files| !crate::affected::reads_none(files),
        &|ms| when_text(ms, now),
    )
}

// ---- a full test a batch asks for (s1471) ------------------------------------------------------

/// The full test a batch last asked a schedule for.
#[derive(Clone, Debug)]
pub(crate) struct Asked {
    /// The base tip it was asked for.
    tip: String,
    /// What the schedule last answered; empty before it has.
    said: String,
    /// Not answered yet, or made to wait by the runner limit: the tick asks again.
    waits: bool,
    /// When it was asked (ms); counts toward the gap even while the run is deferred.
    at_ms: u64,
}

/// The least time between two full tests that landing batches ask a schedule for: 6 h. Every
/// landing moves the base tip, so without it each batch behind a red full test dispatches a new
/// full run (36 GitHub jobs). Set per schedule with `request_gap`.
pub const REQUEST_GAP_MS: u64 = 6 * 3_600_000;

/// Whether a batch's request for a full test goes ahead, and if not, why (for the batch note).
///
/// `last_ms` is the latest start or request of a full test of this schedule, whatever became of
/// it: a run that was cancelled or cut off still counts, so cancelling one does not make the
/// next batch ask again. `next_timed_ms` is when the schedule's own timed run is next due.
pub(crate) fn request_gap_refusal(
    last_ms: Option<u64>,
    next_timed_ms: Option<u64>,
    now: u64,
    gap_ms: u64,
) -> Option<String> {
    let gap = span_text(gap_ms);
    let timed = next_timed_ms
        .filter(|n| n.saturating_sub(now) <= gap_ms)
        .map(|n| when_text(n, now));
    if let Some(last) = last_ms.filter(|l| now.saturating_sub(*l) < gap_ms) {
        let next = timed
            .map(|t| format!("; the next is the nightly at {t}"))
            .unwrap_or_default();
        return Some(format!(
            "no new full test is requested: one was requested {} ago (gap {gap}){next}",
            span_text(now.saturating_sub(last)),
        ));
    }
    timed.map(|t| {
        format!(
            "no new full test is requested: the nightly at {t} is within the gap ({gap}) and tests a newer tip"
        )
    })
}

/// `1 h 40 min`, `35 min`, `6 h`.
fn span_text(ms: u64) -> String {
    let min = ms / 60_000;
    match (min / 60, min % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The next time of day `at_min` (minutes after local midnight) strictly after `now`, in ms.
pub(crate) fn next_timed_run(now: u64, at_min: u32, tz_min: i32) -> u64 {
    let latest = mason_core::ci_schedule::latest_start(now, at_min, tz_min);
    (latest + 86_400_000) as u64
}

/// Ask the project's full-test schedule (the first with a trigger) for a run of the base tip
/// now, at most once per tip, and say where that stands, for the batch's note. The schedule
/// decides as it does for its own triggers, not forced: its record of full tests, the CI host's
/// runs, the runner share (#1280, s1218) and, for `suites`, the place below every task. `None`
/// when the project has no such schedule or its base cannot be read. Does not wait for the run.
pub fn request_full(d: &Arc<Daemon>, project: &ProjectCfg) -> Option<String> {
    let specs = project.schedules();
    let spec = specs.iter().find(|s| {
        s.ci.as_ref()
            .is_some_and(|c| c.at.is_some() || c.when_quiet.is_some())
    })?;
    let pid = d.project_id_by_name(&project.id)?;
    let tip = Git { d, p: project, pid }.tip().ok()?;
    let short = full::short(&tip);
    let key = crate::schedule::row_name(&project.id, &spec.name);
    // Held to the end, so two batches asking at once ask once.
    let mut asked = d.intro.asked.lock().unwrap_or_else(|e| e.into_inner());
    for s in specs.iter().filter(|s| s.ci.is_some()) {
        let rows = d.store.full_tests(&project.id, &s.name).unwrap_or_default();
        // A row still open that nothing runs or follows was lost: the schedule cuts it off.
        let name = crate::schedule::row_name(&project.id, &s.name);
        let live = crate::introspect::job_runs(d, &name)
            || d.store
                .schedule(&name)
                .ok()
                .flatten()
                .is_some_and(|row| !row.follow.is_empty());
        let counts = |r: &&FullTestRow| r.finished_ms > 0 || live;
        if let Some(r) = rows.iter().filter(counts).find(|r| r.commit == tip) {
            return Some(if r.finished_ms == 0 {
                format!(
                    "a full test of the base tip {short} is running (schedule `{}`, trigger {})",
                    s.name, r.trigger
                )
            } else {
                format!(
                    "the full test of the base tip {short} ended {} (schedule `{}`); no other is requested for this tip",
                    r.verdict, s.name
                )
            });
        }
        if let Some(r) = rows.iter().find(|r| r.finished_ms == 0 && live) {
            return Some(format!(
                "no new full test is requested: one of {} is running (schedule `{}`)",
                full::short(&r.commit),
                s.name
            ));
        }
    }
    if let Some(a) = asked.get(&key).filter(|a| a.tip == tip) {
        let said = if a.said.is_empty() {
            "not answered yet"
        } else {
            &a.said
        };
        return Some(format!(
            "a full test of the base tip {short} was already requested from schedule `{}`{}: {said}",
            spec.name,
            if a.waits { " and waits" } else { "" }
        ));
    }
    // One full test per gap, not one per landing: the last start or request counts whatever
    // became of it, and so does the schedule's own timed run when it is due within the gap.
    let ci = spec.ci.as_ref();
    let gap_ms = ci.map_or(REQUEST_GAP_MS, |c| c.request_gap_ms);
    let now = crate::daemon::now_ms();
    let last = specs
        .iter()
        .filter(|s| s.ci.is_some())
        .filter_map(|s| d.store.full_tests(&project.id, &s.name).ok())
        .flatten()
        .map(|r| r.started_ms)
        .chain(asked.get(&key).map(|a| a.at_ms))
        .max();
    let next_timed = ci
        .and_then(|c| c.at)
        .map(|at| next_timed_run(now, at, local_offset_min()));
    if let Some(why) = request_gap_refusal(last, next_timed, now, gap_ms) {
        return Some(why);
    }
    asked.insert(
        key,
        Asked {
            tip: tip.clone(),
            said: String::new(),
            waits: true,
            at_ms: now,
        },
    );
    drop(asked);
    crate::introspect::start_requested(d, &project.id, &spec.name);
    Some(format!(
        "requested a full test of the base tip {short} from schedule `{}`: starting now, within the schedule's runner and debt limits",
        spec.name
    ))
}

/// Should the tick ask this schedule again for a batch's request? Not while the runner limit
/// that deferred it still holds, so waiting costs no call to the CI host.
pub(crate) fn request_waits(d: &Daemon, name: &str) -> bool {
    let deferred = match d
        .intro
        .asked
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
    {
        Some(a) if a.waits => a.said.starts_with(DEFERRED),
        _ => return false,
    };
    if !deferred {
        return true;
    }
    let (used, limit, share) = d.broker.gha_use();
    full_start_deferred(used, limit, share, d.broker.gha_task_waiting() as u32).is_none()
}

/// The schedule `name` ran and answered `said`: a deferred run leaves the request waiting,
/// anything else ends it.
pub(crate) fn request_answered(d: &Daemon, name: &str, said: &str) {
    let mut asked = d.intro.asked.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(a) = asked.get_mut(name).filter(|a| a.waits) {
        a.said = said.to_string();
        a.waits = said.starts_with(DEFERRED);
    }
}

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
        return (
            follow(d, pid, ci, &spec.name, &host, &repo, row, now),
            false,
        );
    }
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
        let tip = repo.tip()?;
        // Nothing runs from an earlier daemon, so a row still open was cut off by a restart.
        cut_off_lost(d, pid, asked.schedule);
        let record = decide_full(d, pid, asked.schedule, &tip, repo, now);
        if !record.start && !asked.force {
            return Ok(format!("not run: {}", record.reason));
        }
        let project = project_name(d, pid);
        let _ = d.store.add_full_test(&FullTestRow {
            project,
            schedule: asked.schedule.to_string(),
            commit: tip.clone(),
            trigger: asked.trigger.to_string(),
            started_ms: now,
            ..Default::default()
        });
        let whole = match crate::suites::run_whole(d, pid, &ci.suites, &tip, asked.force, &|| {
            !d.is_shutting_down()
        }) {
            Ok(w) => w,
            Err(e) => {
                finish_full(d, pid, asked.schedule, full::CUT_OFF, "");
                return Err(e);
            }
        };
        let verdict = if whole.red() { full::RED } else { full::GREEN };
        // The range names the last green before this commit, so it is read before the row ends.
        let range = range_note(d, pid, asked.schedule, &whole.tip);
        finish_full(d, pid, asked.schedule, verdict, "");
        let base = d.project(pid).map(|p| p.base.clone()).unwrap_or_default();
        let mut filed = vec![];
        for s in &whole.suites {
            let (what, priority) = match s.state {
                WholeState::Red => ("red", Priority::Normal),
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
        let counts = |st: WholeState| whole.suites.iter().filter(|s| s.state == st).count();
        Ok(format!(
            "ran {} suite(s) on {}: {verdict} ({} green, {} already green, {} flaky, {} excused, {} red){}",
            whole.suites.len(),
            full::short(&whole.tip),
            counts(WholeState::Green),
            counts(WholeState::AlreadyGreen),
            counts(WholeState::Flaky),
            counts(WholeState::Excused),
            counts(WholeState::Red),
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
        if !asked.force {
            let (used, limit, share) = d.broker.gha_use();
            if let Some(why) =
                full_start_deferred(used, limit, share, d.broker.gha_task_waiting() as u32)
            {
                return Ok(format!("{DEFERRED}{why}"));
            }
        }
        let (m_used, m_limit, m_ceiling, m_waiting) = d.broker.gha_macos_use();
        let left_out = macos_left_out(m_used, m_limit.min(m_ceiling), m_waiting);
        host.dispatch(
            &ci.workflow,
            &branch,
            &dispatch_inputs(ci, m_ceiling, left_out.is_some()),
        )?;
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
            "dispatched {} on {branch} ({}): {}",
            ci.workflow,
            asked.trigger,
            if decision.dispatch {
                decision.reason
            } else {
                format!("forced; {}", decision.reason)
            }
        ))
    };
    go().unwrap_or_else(|e| format!("could not dispatch: {e}"))
}

fn is_green(c: &str) -> bool {
    matches!(c, "success" | "neutral" | "skipped")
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
        (Step::Wait, _) => {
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
            let outdated = repo.fetch().is_ok() && repo.tip().is_ok_and(|t| t != r.sha);
            match check(host, &mut f, outdated, &r.workflow, &ci.group_by) {
                Ok(Checked::Rerunning(say)) => {
                    row.follow = encode(&f);
                    return say;
                }
                Ok(Checked::Superseded(say, red)) => {
                    // Not rerun and nothing filed, but the run did find these jobs red at
                    // its own commit: that is a finished red full test (#1719).
                    record_red(d, pid, name, &r.sha, &red);
                    finish_full_of(
                        d,
                        pid,
                        name,
                        &r.sha,
                        full::RED,
                        &r.url,
                        "first attempt red; develop had moved on, so not rerun",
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
            match classify_and_file(d, pid, ci, name, host, &f, r, &branch) {
                Ok((say, verdict, red)) => {
                    // Before the row ends, so a finished red is never seen without its jobs.
                    record_red(d, pid, name, &r.sha, &red);
                    finish_full_of(d, pid, name, &r.sha, verdict, &r.url, "");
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
        // schedule dispatches on the current head at its next chance.
        let red_jobs = red
            .iter()
            .map(|j| {
                let log = host.log_long(j.id).unwrap_or_default();
                full::RedJob {
                    workflow: workflow.to_string(),
                    job: j.name.clone(),
                    group: group_by.split(&j.name).1,
                    signatures: full::red_signatures(&log),
                    ticket: None,
                }
            })
            .collect();
        return Ok(Checked::Superseded(
            format!(
                "run {}: {} job(s) failed, but develop has moved past its commit; superseded, recorded red, not rerun, nothing filed",
                f.run_id,
                red.len()
            ),
            red_jobs,
        ));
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
                infra: mason_adapters::ci_infra::judge(&conclusion, true, log.as_deref(), &[]),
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
    /// Red at an old commit: what to say, and the red jobs.
    Superseded(String, Vec<full::RedJob>),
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

fn title_of(workflow: &str, g: &Group, base: &str) -> String {
    let what = match g.kind {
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

fn body_of(name: &str, workflow: &str, g: &Group, run: &WorkflowRun, base: &str) -> String {
    let keys: Vec<String> = g
        .legs
        .iter()
        .map(|l| format!("- `{}`", mason_core::ci_watch::key(workflow, &l.job)))
        .collect();
    let (what, tail_of, which) = match g.kind {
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
        "`{}` {what}.\n\nJobs:\n{}\n\nRun: {}\nCommit: {}\nBranch: `{base}`\n\nLog tail of {which}:\n\n{tail_of}\n\nFiled by the scheduled CI run `{name}`.",
        mason_core::ci_watch::key(workflow, &g.group),
        keys.join("\n"),
        run.url,
        run.sha,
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
            full::RedJob {
                workflow: workflow.to_string(),
                job: l.job.clone(),
                group: g.group.clone(),
                signatures: full::red_signatures(&log),
                ticket: None,
            }
        })
        .collect();
    let keys_of = |g: &Group| -> Vec<String> {
        let mut k: Vec<String> = g
            .legs
            .iter()
            .map(|l| mason_core::ci_watch::key(workflow, &l.job))
            .collect();
        k.push(mason_core::ci_watch::key(workflow, &g.group));
        k
    };
    let all: Vec<String> = grouped.groups.iter().flat_map(keys_of).collect();
    let named = named_keys(d, pid, &all);
    let sel = rules::select(grouped.groups.clone(), ci.max_tickets, &|g| {
        keys_of(g).iter().any(|k| named.contains_key(k))
    });
    let range = range_note(d, pid, name, &run.sha);
    let mut filed = vec![];
    let mut failed = vec![];
    for g in &sel.file {
        let priority = match g.kind {
            Kind::Red => Priority::Normal,
            Kind::Flaky => Priority::Low,
        };
        match emit_task(
            d,
            pid,
            title_of(workflow, g, base),
            format!("{}\n\n{range}", body_of(name, workflow, g, run, base)),
            priority,
            false,
        ) {
            Ok(Some(t)) => {
                // A red's task starts with the failed jobs' whole logs (task 1466).
                if g.kind == Kind::Red {
                    let red: Vec<(String, u64, u64)> = g
                        .legs
                        .iter()
                        .filter_map(|l| {
                            let j = jobs.iter().find(|j| j.name == l.job)?;
                            Some((format!("{workflow}/{}", l.job), run.id, j.id))
                        })
                        .collect();
                    save_logs(d, pid, Some(t), &red);
                }
                filed.push(format!(
                    "#{t} ({} {})",
                    if g.kind == Kind::Red { "red" } else { "flaky" },
                    g.group
                ))
            }
            Ok(None) => failed.push(g.group.clone()),
            Err(e) => {
                tracing::warn!(schedule = name, %e, "could not file a task for a scheduled CI run");
                failed.push(g.group.clone());
            }
        }
    }
    let mut parts = vec![format!(
        "run {}: {}",
        f.run_id,
        if filed.is_empty() {
            "nothing filed".to_string()
        } else {
            format!("filed {}", filed.join(", "))
        }
    )];
    if !sel.covered.is_empty() {
        parts.push(format!(
            "already named by an open task or issue: {}",
            sel.covered
                .iter()
                .map(|g| g.group.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !sel.left.is_empty() {
        parts.push(format!(
            "over the cap of {}, left unfiled: {}",
            ci.max_tickets,
            sel.left
                .iter()
                .map(|g| g.group.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !failed.is_empty() {
        parts.push(format!("could not file: {}", failed.join(", ")));
    }
    if grouped.infra + grouped.unfinished > 0 {
        parts.push(format!(
            "{} job(s) cancelled, infrastructure or unfinished, not filed",
            grouped.infra + grouped.unfinished
        ));
    }
    let verdict = if grouped.groups.iter().any(|g| g.kind == Kind::Red) {
        full::RED
    } else if grouped.groups.is_empty() && grouped.infra + grouped.unfinished > 0 {
        full::CUT_OFF
    } else {
        full::GREEN
    };
    Ok((parts.join("; "), verdict, red_jobs))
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
    format!(
        "Since the last green full test ({} at {}): {count} commit(s), `{range}`.\nTasks landed in it whose changes select suites: {}.\nLanded in it with only docs or other paths no suite reads: {}.",
        full::short(&green.commit),
        when_text(green.finished_ms, crate::daemon::now_ms()),
        if selecting.is_empty() { "none found".into() } else { list(&selecting) },
        if quiet.is_empty() { "none".into() } else { list(&quiet) },
    )
}

// ---- showing the record ----------------------------------------------------------------------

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
    line += &format!("; next: {next}");
    json!({
        "project": project.id,
        "schedule": spec.name,
        "line": line,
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
    if row.kind != "ci" && row.kind != "suites" {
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
                .map(|spec| full_view(d, pc, &spec))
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
            }
        }
    }
    out
}

#[cfg(test)]
mod share_tests {
    use super::full_start_deferred;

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

    const H: u64 = 3_600_000;
    const GAP: u64 = REQUEST_GAP_MS;

    #[test]
    fn a_request_inside_the_gap_is_refused_and_says_when_the_last_one_was() {
        let now = 100 * H;
        let why = request_gap_refusal(Some(now - H - 40 * 60_000), None, now, GAP).unwrap();
        assert!(
            why.starts_with(
                "no new full test is requested: one was requested 1 h 40 min ago (gap 6 h)"
            ),
            "{why}"
        );
    }

    #[test]
    fn a_cancelled_run_inside_the_gap_still_counts() {
        // The row of a cancelled run keeps its start; the verdict plays no part.
        let now = 100 * H;
        assert!(request_gap_refusal(Some(now - 30 * 60_000), None, now, GAP).is_some());
    }

    #[test]
    fn a_request_after_the_gap_goes_ahead() {
        let now = 100 * H;
        assert_eq!(request_gap_refusal(Some(now - GAP), None, now, GAP), None);
        assert_eq!(request_gap_refusal(None, None, now, GAP), None);
        // A nightly further off than the gap does not hold it back.
        assert_eq!(
            request_gap_refusal(None, Some(now + GAP + 1), now, GAP),
            None
        );
    }

    #[test]
    fn a_nightly_due_within_the_gap_refuses() {
        let now = 100 * H;
        let why = request_gap_refusal(None, Some(now + 2 * H), now, GAP).unwrap();
        assert!(
            why.starts_with("no new full test is requested: the nightly at "),
            "{why}"
        );
        let both = request_gap_refusal(Some(now - H), Some(now + 2 * H), now, GAP).unwrap();
        assert!(both.contains("; the next is the nightly at "), "{both}");
    }

    #[test]
    fn the_next_timed_run_is_after_now() {
        let now = 100 * H + 12_345;
        for at in [0, 60, 13 * 60, 23 * 60 + 59] {
            let n = next_timed_run(now, at, 0);
            assert!(n > now && n - now <= 24 * H, "{at}: {n}");
        }
        // 01:00 UTC on day 4 is 96 h + 1 h.
        assert_eq!(next_timed_run(96 * H, 60, 0), 97 * H);
        assert_eq!(next_timed_run(97 * H, 60, 0), 121 * H);
    }
}
