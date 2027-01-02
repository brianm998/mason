// SPDX-License-Identifier: GPL-3.0-or-later

//! The jobs behind a definition's steps. One job per open step run, resumable:
//! starting it again after a restart finds the work where it was left
//! (worktree, agent session, command host, landing) and carries on.
//!
//! Which step runs, and what follows it, comes from the definition the task is
//! pinned to; where it goes next is decided by `mason_definition::graph::after`,
//! the same function the dry run walks.
//!
//! Crash-injection points used here (see `crate::crash`):
//! `job_started:<State>`, `before_event:<State>`, `accepted_persisted`, `asked_persisted`,
//! `land_after_fetch`, `land_after_fold`, `land_after_ff`, `land_after_push`,
//! `land_before_event`, `land_after_event`.

use crate::config::ProjectCfg;
use crate::config::Provider;
use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::{CheckHandler, CheckRun, CheckScope, ContractHandle, Validator};
use mason_adapter_api::credit::Signing;
use mason_adapter_api::{AgentAdapter, SessionSpec, StepKind};
use mason_adapters::egress::Proxy;
use mason_adapters::hosted::HostLaunch;
use mason_adapters::runner::{
    hold_note, worth_a_stronger_model, FailReason, RunnerConfig, StepEnd, StepReport, StepRunner,
};
use mason_adapters::sandbox::{NetworkPolicy, SandboxPolicy};
use mason_core::*;
use mason_definition::graph::{after, Outcome, Transition};
use mason_definition::layers::{resolve, Resolved, RuntimeOverride};
use mason_definition::validate::contract_kind;
use mason_definition::{Definition, Step, StepType};
use mason_landing::git::{self, CatchUp};
use mason_step_host::client::{collect_to_file_until, ClientError};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod forked;

/// The resources a step holds, shared with its `run_check`, which gives them
/// back while the tests run.
pub type StepLease = Arc<std::sync::Mutex<Option<crate::sched::Lease>>>;

/// How many times a task may be sent back for a conflict with the base before
/// it fails. These do not count against a step's `max_rounds` (s69).
pub(crate) const CONFLICT_ROUNDS: u32 = 5;

/// One line per conflict send-back in the task's directory: `<run>\t<reason>`.
pub(crate) const CONFLICTS_FILE: &str = "conflicts.txt";

/// The step runs recorded in a task directory's [`CONFLICTS_FILE`].
pub(crate) fn conflict_runs(task_dir: &Path) -> Vec<u64> {
    let mut v: Vec<u64> = std::fs::read_to_string(task_dir.join(CONFLICTS_FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split('\t').next()?.trim().parse().ok())
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// A note the owner (or a diagnosis) gave a retry, shown once in the next agent prompt (s250).
pub(crate) const RETRY_NOTE: &str = "retry-note.txt";

/// Read the retry note in `dir` and remove it, so the next round shows it once.
pub(crate) fn take_retry_note(dir: &Path) -> Option<String> {
    let p = dir.join(RETRY_NOTE);
    let note = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    Some(note).filter(|n| !n.trim().is_empty())
}

/// `feedback` with a retry note put in front of it.
pub(crate) fn with_retry_note(feedback: Option<String>, note: Option<String>) -> Option<String> {
    let Some(note) = note else { return feedback };
    let head = format!("A note for this retry: {}", note.trim());
    Some(match feedback {
        Some(f) if !f.trim().is_empty() => format!("{head}\n\n{f}"),
        _ => head,
    })
}

/// The names of the steps of a task's definition, in order.
pub(crate) fn task_step_names(d: &Arc<Daemon>, task: TaskId) -> Vec<String> {
    let Ok(w) = d.world() else { return vec![] };
    let Some(t) = w.tasks.get(&task) else {
        return vec![];
    };
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    def.steps.iter().map(|s| s.name.clone()).collect()
}

/// The name of the first step of `state`'s category in a task's definition.
pub(crate) fn first_step_in(d: &Arc<Daemon>, t: &Task, state: State) -> Option<String> {
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    def.first_in(state).map(|s| s.name.clone())
}

/// Why the next develop round happens: it picks the `fix` or `conflict` prompt pack.
const ROUND_REASON: &str = "round-reason.txt";
/// Every red round's feedback, in order: for the escalated last round, the diagnosis and the
/// owner's session.
const FEEDBACK_HISTORY: &str = "feedback-history.txt";

/// Add one round's entry to the task's feedback history.
fn append_history(dir: &Path, run: u64, step: &str, reason: &str, text: &str) {
    let entry = format!("## After run {run} ({step}): {reason}\n{text}\n\n");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(FEEDBACK_HISTORY))
        .and_then(|mut h| std::io::Write::write_all(&mut h, entry.as_bytes()));
}

/// Keep a red round's feedback in the task folder `dir`: as `feedback.txt` for the next develop
/// round, with why that round happens (written together so the two cannot get out of step), and
/// as one more entry of the history. Done whether the task goes back or fails, so a retry and the
/// diagnosis see the round that used up the last chance.
pub(crate) fn save_feedback(
    dir: &Path,
    run: StepRunId,
    step: &str,
    reason: &str,
    feedback: &str,
    round_reason: &str,
) {
    let _ = std::fs::create_dir_all(dir);
    // Output that went into the feedback may carry a secret (task 2415).
    let feedback = &mason_core::redact::secrets(feedback).0;
    let _ = std::fs::write(dir.join("feedback.txt"), feedback);
    let _ = std::fs::write(dir.join(ROUND_REASON), round_reason);
    append_history(dir, run.0, step, reason, feedback);
}

/// Send a landed task whose change was reverted back to developing (decision 1401), with the
/// red as its feedback. The feedback is written first: the step starts with the event.
pub(crate) fn reopen(d: &Arc<Daemon>, task: TaskId, reason: &str, feedback: &str) -> bool {
    let run = d.world().ok().map_or(0, |w| {
        w.step_runs
            .values()
            .filter(|r| r.task == task)
            .map(|r| r.id.0)
            .max()
            .unwrap_or(0)
    });
    save_feedback(
        &d.task_dir(task),
        StepRunId(run),
        "land",
        reason,
        feedback,
        "fix",
    );
    d.emit(EventKind::Reopened {
        task,
        reason: reason.to_string(),
        to_step: String::new(),
    })
    .map_err(|e| tracing::warn!(task = task.0, "cannot reopen the task: {e}"))
    .is_ok()
}

/// Is the next test round the last one the test step will give (another red would fail the
/// task), after at least one red round? `done`: test rounds that went red so far.
pub(crate) fn last_round_ahead(done: u32, max_rounds: u32) -> bool {
    done >= 1 && done + 1 >= max_rounds
}

/// Everything a job needs to know, read once at the start.
pub struct Ctx {
    pub d: Arc<Daemon>,
    pub task: TaskId,
    pub run: StepRunId,
    /// The step's category.
    pub state: State,
    /// How many times this step has run for the task, this run included.
    pub attempt: u32,
    /// The project as the step started: what must not change mid-step (path, base,
    /// remote). Limits that may change are read through `Ctx::live`.
    pub project: ProjectCfg,
    /// Set once the step has logged that a live limit differs from its start value.
    pub(crate) live_noted: std::sync::atomic::AtomicBool,
    pub project_id: ProjectId,
    pub title: String,
    pub body: String,
    pub trust: TrustSource,
    pub wt: PathBuf,
    pub branch: String,
    pub def: Arc<Definition>,
    pub step: Step,
    /// The step's settings after the five layers (Part 5).
    pub res: Resolved,
    /// The step's resources, handed back the moment it reports its result
    /// (not when its thread winds down), so the next waiter starts at once.
    pub lease: StepLease,
    /// Set when the agent CLI could not be started: nothing is concluded, and the step is
    /// run again once the project's agent resolves (s1287).
    pub(crate) agent_wait: std::sync::atomic::AtomicBool,
    /// The typed cause the raise site named for the failure being concluded (#2095).
    pub(crate) cause: std::sync::Mutex<Option<FailCause>>,
    /// The second of two develop attempts (task 1392): its leases are held beside the step's
    /// own, and it reports no live progress.
    pub(crate) alt: bool,
    /// Tokens its sessions have reported.
    pub(crate) spent: AtomicU64,
    /// The second attempt's session was found again after a daemon restart.
    pub(crate) found_again: AtomicBool,
    /// The model and effort named for a second develop attempt (task 3796).
    pub(crate) own_model: Option<String>,
    pub(crate) own_effort: Option<String>,
    /// What this attempt of a two-attempt round launched.
    pub(crate) ran: Arc<std::sync::Mutex<crate::attempts::Ran>>,
}

impl Ctx {
    /// The adapter this step's sessions run on (task 2195): the chosen account's, so a project
    /// that lists several adapters runs each step on the one its account belongs to; the
    /// project's preferred adapter when the account is not registered.
    pub fn provider(&self) -> Provider {
        project_provider(&self.d, &self.project)
    }

    /// The project's settings as registered now, for limits that are safe to change
    /// mid-step (`test_timeout`, `test_reruns`, `step_timeout`, `tool_timeout`):
    /// a registration reload reaches a step that is already running. Falls back to
    /// the step's own copy if the project is gone. Logs once per step when a live
    /// value differs from the one the step started with.
    pub fn live(&self) -> &ProjectCfg {
        let Some(now) = self.d.project(self.project_id) else {
            return &self.project;
        };
        let p = &self.project;
        if (
            now.test_timeout,
            now.test_reruns,
            now.step_timeout,
            now.tool_timeout,
        ) != (
            p.test_timeout,
            p.test_reruns,
            p.step_timeout,
            p.tool_timeout,
        ) && !self
            .live_noted
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            tracing::info!(
                task = self.task.0,
                run = self.run.0,
                test_timeout_s = ?(p.test_timeout.as_secs(), now.test_timeout.as_secs()),
                test_reruns = ?(p.test_reruns, now.test_reruns),
                step_timeout_s = ?(p.step_timeout.as_secs(), now.step_timeout.as_secs()),
                tool_timeout_s = ?(p.tool_timeout.as_secs(), now.tool_timeout.as_secs()),
                "step now uses project limits changed since it started (was, now)"
            );
        }
        now
    }

    /// Hand the step's resources back and let a waiting task have them.
    pub(crate) fn release_lease(&self) {
        // A request of the agent's for its slot back is withdrawn with the rest.
        if !self.alt && self.d.take_over_own_wait(self.task) {
            self.d.set_parked(self.task, false);
        }
        let l = self.lease.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.d.live.leave_suites(self.task.0);
        if l.is_some() {
            drop(l);
            self.d.admit();
        }
    }

    pub(crate) fn emit(&self, kind: EventKind) -> bool {
        match &kind {
            EventKind::WaitStarted { .. } => wait_note(self.run.0, true),
            EventKind::WaitEnded { .. } => wait_note(self.run.0, false),
            _ => {}
        }
        self.d.emit_for_run(self.task, self.run, kind)
    }

    /// The reason for a step that ran out of time. When more than half of the run was spent
    /// waiting (for a slot, a pause, a hold) the time was not the step's own: the reason says
    /// so, and the failure counts as outside the code (s392).
    ///
    /// Returns the percentage of the run that went to waiting as well.
    pub(crate) fn timeout_reason_and_share(&self) -> (String, u8) {
        let started = self
            .d
            .world()
            .ok()
            .and_then(|w| w.step_runs.get(&self.run).map(|r| r.started_at.0));
        let elapsed = started.map(|s| now_ms().saturating_sub(s)).unwrap_or(0);
        // After a daemon restart the in-memory total starts again at zero; the credit kept
        // in the task folder (s417) still holds the queue time before it.
        let kept = std::fs::read_to_string(self.task_dir().join(credit_file_name(self.run.0)))
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let waited = wait_total(self.run.0).max(kept);
        let pct = if elapsed == 0 {
            0
        } else {
            waited.saturating_mul(100).div_ceil(elapsed).min(100) as u8
        };
        (timeout_text(waited, elapsed), pct)
    }

    /// End the step and let the graph say what follows.
    pub(crate) fn conclude(&self, outcome: Outcome, reason: String, feedback: Option<String>) {
        let round = self.round();
        self.conclude_round(outcome, reason, feedback, round, "fix")
    }

    /// Which round of this step this run is, as `max_rounds` counts them: 1 for
    /// this run plus the earlier runs of the step that ended sent back, since the
    /// last failed, superseded or canceled run (an owner's retry, or explore-anyway),
    /// leaving out the runs that ended in a conflict with the base
    /// ([`Ctx::conflict`]). A green run neither counts nor resets the count. Falls
    /// back to the attempt number when the world cannot be read.
    pub(crate) fn round(&self) -> u32 {
        match self.round_runs() {
            Some(runs) => runs.len() as u32,
            None => self.attempt,
        }
    }

    /// The runs this step's round counts, the current one last: the earlier
    /// sent-back runs of the stretch ([`red_runs_before`]) then this run.
    pub(crate) fn round_runs(&self) -> Option<Vec<u64>> {
        let w = self.d.world().ok()?;
        let conflicts = self.conflict_runs();
        let mut runs = red_runs_before(&w, self.task, self.run.0, &conflicts, &|r: &StepRun| {
            if self.step.name.is_empty() || r.name.is_empty() {
                r.step == self.state
            } else {
                r.name == self.step.name
            }
        });
        runs.push(self.run.0);
        Some(runs)
    }

    /// How many rounds of the test step (the one that sends back to this step) went red in
    /// the stretch, leaving out conflict runs, as `round` counts them.
    /// `None` when no test step sends work back here.
    fn test_rounds_done(&self) -> Option<(u32, u32)> {
        let test = self.def.steps.iter().find(|s| {
            s.kind == StepType::Test && s.on_red.as_deref() == Some(self.step.name.as_str())
        })?;
        let max = self.project.max_test_rounds.or(test.max_rounds)?;
        let w = self.d.world().ok()?;
        let conflicts = self.conflict_runs();
        let done = red_runs_before(&w, self.task, self.run.0, &conflicts, &|r: &StepRun| {
            r.name == test.name
        })
        .len() as u32;
        Some((done, max))
    }

    /// The change conflicts with the base (or with the rest of its landing
    /// batch): back to the step's `on_red`, with the note for the agent, and
    /// not counted as a red round, since the change is not what is wrong. A
    /// task that has conflicted [`CONFLICT_ROUNDS`] times fails, so a base the
    /// agent cannot keep up with still ends.
    pub(crate) fn conflict(&self, reason: String, note: String) {
        let mut past = self.conflict_runs();
        if !past.contains(&self.run.0) {
            if past.len() as u32 >= CONFLICT_ROUNDS {
                return self.fail(format!(
                    "{reason}; still conflicting with the base after {CONFLICT_ROUNDS} merges"
                ));
            }
            let line = format!("{}\t{}\n", self.run.0, reason.replace('\n', " "));
            let path = self.task_dir().join(CONFLICTS_FILE);
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
            past.push(self.run.0);
        }
        // Round 0 is under every limit: a conflict always goes back while there is an `on_red`.
        self.conclude_round(Outcome::Red, reason, Some(note), 0, "conflict")
    }

    /// The step runs that ended in a conflict send-back ([`Ctx::conflict`]).
    pub(crate) fn conflict_runs(&self) -> Vec<u64> {
        conflict_runs(&self.d.task_dir(self.task))
    }

    /// The history the detectors read (Part 14): how this attempt ended, and why.
    pub(crate) fn record_attempt(&self, outcome: Outcome, reason: &str) {
        let _ = self
            .d
            .store
            .record_attempt(&mason_core::introspect::Attempt {
                task: self.task.0,
                project: self.project.id.clone(),
                step: self.step.name.clone(),
                outcome: match outcome {
                    Outcome::Green => "green",
                    Outcome::Red => "red",
                    Outcome::Fail => "fail",
                }
                .into(),
                signature: mason_core::introspect::signature(reason),
                reason: reason.to_string(),
                retry_n: self.attempt,
                at: now_ms(),
            });
    }

    fn conclude_round(
        &self,
        outcome: Outcome,
        reason: String,
        feedback: Option<String>,
        round: u32,
        round_reason: &str,
    ) {
        if outcome == Outcome::Red
            && self.step.kind == StepType::Test
            && self.rerun_on_current(&reason)
        {
            return;
        }
        self.d
            .crash
            .point(&format!("before_event:{:?}", self.state));
        let rounds = self.res.max_rounds.as_ref().map(|a| a.value);
        self.record_attempt(outcome, &reason);
        // Saved only for a red round: a failure with no feedback leaves the earlier files alone.
        let keep = || {
            if let Some(f) = feedback.as_deref().filter(|_| outcome == Outcome::Red) {
                save_feedback(
                    &self.task_dir(),
                    self.run,
                    &self.step.name,
                    &reason,
                    f,
                    round_reason,
                );
            }
        };
        match after(&self.def, &self.step, outcome, round, rounds) {
            Transition::Next { step, state } => {
                // The owner's `--no-review` on a submitted branch: no review step on the way.
                let (step, state) = if crate::submit::skips_review(&self.d, self.task.0) {
                    skip_review(&self.def, step, state)
                } else {
                    (step, state)
                };
                self.emit(EventKind::StepSucceeded {
                    task: self.task,
                    next: Some(Next { step, state }),
                });
            }
            Transition::Land => {
                self.emit(EventKind::StepSucceeded {
                    task: self.task,
                    next: Some(Next {
                        step: String::new(),
                        state: State::Landed,
                    }),
                });
                // What was skipped and asked to run later runs now.
                crate::suites::after_landing(&self.d, self.task);
                // Release plans waiting on this task.
                crate::releases::plans::after_landing(&self.d);
            }
            Transition::SendBack { step } => {
                keep();
                let step = repin_for_send_back(
                    &self.d,
                    self.task,
                    self.run,
                    &self.step.name,
                    outcome,
                    round,
                    rounds,
                    step,
                );
                self.emit(EventKind::SentBack {
                    task: self.task,
                    reason,
                    to_step: step,
                });
            }
            Transition::Fail(why) => {
                // Before the failure shows, so a retry and the diagnosis read this round.
                keep();
                let reason = match (outcome, reason.is_empty()) {
                    (Outcome::Fail, false) => reason,
                    (_, true) => why,
                    (_, false) => format!("{reason}; {why}"),
                };
                // Hand the resources back before the task shows as failed, so nobody
                // can see a failed task still holding its device.
                self.release_lease();
                // A suite that could not reach the network says nothing about the code
                // (#1185): only `fail` carries that reason, never a red.
                let network = outcome == Outcome::Fail
                    && reason.starts_with("suite `")
                    && reason.contains(crate::net::SUITE_REASON);
                let named = self.cause.lock().unwrap_or_else(|e| e.into_inner()).take();
                let cause = if network {
                    Some(FailCause::Network)
                } else if let Some(c) = named {
                    Some(c)
                } else if outcome == Outcome::Red {
                    Some(FailCause::RedRounds)
                } else {
                    // A raise site that names no cause: the text decides (the fallback).
                    FailCause::detect(self.state, &reason)
                };
                let class = Some(cause.map_or(FailClass::Code, |c| c.class()));
                self.emit(EventKind::StepFailed {
                    task: self.task,
                    reason,
                    class,
                    cause,
                });
                // The recovery entry point looks at it from `Daemon::emit` (task 1111): every
                // way into Failed goes through there, this one included.
            }
        }
        self.release_lease();
    }

    /// A red suite that changed on the base since this task was pinned (its table,
    /// or how the step selects it) is not the change's fault, or not yet known to be: run the test
    /// step once more, in this same run (so it is the same round, and
    /// `max_rounds` still bounds it), under the current definition. Returns
    /// whether the step was rerun, in which case it has concluded.
    fn rerun_on_current(&self, reason: &str) -> bool {
        let Some(name) = red_suite_of(reason) else {
            return false;
        };
        let Some(cur) = self.rerun_due(&name) else {
            return false;
        };
        let file = self.task_dir().join(DEF_RERUNS_FILE);
        let seen = std::fs::read_to_string(&file).unwrap_or_default();
        let _ = std::fs::write(&file, format!("{seen}{}\n", self.run.0));
        self.run_again_under(&cur, Some(name.as_str()))
    }

    /// The definition a red of suite `name` is to be rerun under, when it changed that suite
    /// since the pin and this run has not been rerun for that yet.
    pub(crate) fn rerun_due(&self, name: &str) -> Option<Arc<Definition>> {
        let cur = self.d.current_def(self.project_id);
        if cur.hash == self.def.hash
            || cur.step(&self.step.name).is_none()
            || !crate::defs::suite_changed(&self.def, &cur, &self.step.name, name)
        {
            return None;
        }
        let seen = std::fs::read_to_string(self.task_dir().join(DEF_RERUNS_FILE));
        let mine = self.run.0.to_string();
        (!seen.unwrap_or_default().lines().any(|l| l == mine)).then_some(cur)
    }

    /// The step's definition no longer has what it waits for: pin the task to `cur` and run the
    /// step again, in this same run, with the base folded in afresh.
    pub(crate) fn rerun_under(&self, cur: &Definition) {
        let _ = std::fs::remove_file(prepared_record(self));
        self.run_again_under(cur, None);
    }

    /// Returns `false` when the task could not be repinned. `red` names the suite whose red
    /// is being rerun, when there is one: if the base changed how the step selects it, the
    /// red on record is dropped, since the current definition decides alone.
    fn run_again_under(&self, cur: &Definition, red: Option<&str>) -> bool {
        if !self.d.repin_to(self.task, Some(self.run), cur) {
            return false;
        }
        // The red on record would force the suite back into the plan; when the base changed how
        // the step selects it, the current definition decides alone.
        if let Some(name) = red {
            if crate::defs::suite_use_changed(&self.def, cur, &self.step.name, name) {
                if let Err(e) = self.d.store.clear_task_step_red(self.task.0, name) {
                    tracing::warn!(task = self.task.0, suite = %name, "the red could not be dropped: {e}");
                }
            }
        }
        self.release_lease();
        match ctx(&self.d, self.task, self.run) {
            Ok(c) => execute(&c, c.state),
            Err(why) => self.fail(why),
        }
        true
    }

    pub(crate) fn green(&self) {
        self.conclude(Outcome::Green, String::new(), None);
    }

    pub(crate) fn fail(&self, reason: impl Into<String>) {
        self.conclude(Outcome::Fail, reason.into(), None);
    }

    /// Fail the step with a cause named here, where the failure is raised: its class comes from
    /// the cause, whatever the reason's wording (#2095).
    pub(crate) fn fail_cause(&self, cause: FailCause, reason: impl Into<String>) {
        *self.cause.lock().unwrap_or_else(|e| e.into_inner()) = Some(cause);
        self.conclude(Outcome::Fail, reason.into(), None);
    }

    pub(crate) fn task_dir(&self) -> PathBuf {
        let p = self.d.task_dir(self.task);
        let _ = std::fs::create_dir_all(&p);
        p
    }
}

/// Per run: (total ms waited, start of the open wait).
static WAITS: std::sync::Mutex<std::collections::BTreeMap<u64, (u64, Option<u64>)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

pub(crate) fn wait_note(run: u64, start: bool) {
    let now = now_ms();
    let mut m = WAITS.lock().unwrap_or_else(|e| e.into_inner());
    let e = m.entry(run).or_insert((0, None));
    if start {
        e.1.get_or_insert(now);
    } else if let Some(s) = e.1.take() {
        e.0 += now.saturating_sub(s);
    }
}

/// Time the run has spent waiting so far, an open wait included. The entry is dropped.
fn wait_total(run: u64) -> u64 {
    let now = now_ms();
    let mut m = WAITS.lock().unwrap_or_else(|e| e.into_inner());
    match m.remove(&run) {
        Some((t, open)) => t + open.map(|s| now.saturating_sub(s)).unwrap_or(0),
        None => 0,
    }
}

/// The file in the task's folder that keeps a run's queue-wait credit (s417).
fn credit_file_name(run: u64) -> String {
    format!("deadline-credit-r{run}.txt")
}

/// The text of a timeout after `waited` ms of `elapsed` ms spent waiting.
pub(crate) fn timeout_text(waited: u64, elapsed: u64) -> String {
    if elapsed > 0 && waited * 2 > elapsed {
        format!(
            "the step ran out of time, mostly waiting in the queue ({} s of {} s)",
            waited / 1000,
            elapsed / 1000
        )
    } else {
        "the step ran out of time".to_string()
    }
}

/// The note for a develop prompt when the branch changes `.mason/`.
pub const PIPELINE_DEFINITION_NOTE: &str = "Note: your branch changes files under `.mason/`. \
This project's pipeline runs the definition on the base branch, not the one on your branch, so \
those changes cannot affect how your task is built, tested or reviewed (for example a suite you \
add is not run, and `run_check` knows only the base's checks). Changes to `.mason/` need a task of \
their own. Keep them only if this task is about them.";

/// Added when the branch changes an extension folder.
pub const EXTENSION_HASH_NOTE: &str = "Note: an extension you change gets a new content hash, and \
it runs only after the owner runs `mason extension approve` for it once it has landed. The test \
step parses your manifest with the running MASON and is red if it refuses it.";

/// Does any path in a `git diff --name-only` listing lie under `.mason/`?
pub fn touches_pipeline_definition(names: &str) -> bool {
    names.lines().any(|f| f.trim().starts_with(".mason/"))
}

/// Step runs whose red was rerun under a newer definition (one line each).
const DEF_RERUNS_FILE: &str = "def-reruns.txt";

/// The suite a test step's red reason names (`suite `x` is red`, or the same
/// for its build), or `None` for any other red (a gate, a reviewer).
pub fn red_suite_of(reason: &str) -> Option<String> {
    let rest = reason
        .strip_prefix("suite `")
        .or_else(|| reason.strip_prefix("the build of suite `"))?;
    let (name, tail) = rest.split_once('`')?;
    tail.starts_with(" is red").then(|| name.to_string())
}

/// A task goes back to an earlier step: pin it to the project's current
/// definition first, so what runs next is what the base says now (decision
/// 0206). Returns the step to go back to, named in that definition. If the
/// current definition has no such way back, the task keeps its pin.
#[allow(clippy::too_many_arguments)]
fn repin_for_send_back(
    d: &Arc<Daemon>,
    task: TaskId,
    run: StepRunId,
    from_step: &str,
    outcome: Outcome,
    round: u32,
    rounds: Option<u32>,
    back: String,
) -> String {
    let Ok(w) = d.world() else { return back };
    let Some(t) = w.tasks.get(&task) else {
        return back;
    };
    let cur = d.current_def(t.project);
    if cur.hash == t.def {
        return back;
    }
    let Some(step) = cur.step(from_step) else {
        return back;
    };
    let Transition::SendBack { step: to } = after(&cur, step, outcome, round, rounds) else {
        return back;
    };
    if !to.is_empty() && cur.step(&to).is_none() {
        return back;
    }
    if d.repin_to(task, Some(run), &cur) {
        to
    } else {
        back
    }
}

/// A step's settings for a task after the five layers (Part 5).
pub(crate) fn resolved_step(
    d: &Daemon,
    project: &str,
    pid: ProjectId,
    task: TaskId,
    def: &Definition,
    step: &Step,
) -> Result<Resolved, String> {
    let now = now_ms();
    let runtime: Vec<RuntimeOverride> = d
        .store
        .overrides(project, now)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|o| RuntimeOverride {
            key: o.key,
            value: o.value,
            owner: o.owner,
            expires_at: o.expires_at,
        })
        .collect();
    let task_overrides = d.store.task_overrides(task.0).map_err(|e| e.to_string())?;
    resolve(def, step, &d.overlay(pid), &runtime, &task_overrides, now).map_err(|p| {
        p.iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join("; ")
    })
}

pub fn ctx(d: &Arc<Daemon>, task: TaskId, run: StepRunId) -> Result<Ctx, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w.tasks.get(&task).ok_or("the task is gone")?;
    let r = w.step_runs.get(&run).ok_or("the step run is gone")?;
    let mut project = d
        .project(t.project)
        .ok_or("the task's project is not configured")?
        .clone();
    // A move that left the project's pin lasted one restarted session: a later step run goes
    // back to the project's own routing.
    let marker = d.task_dir(task).join(MOVED_OFF_PIN);
    if let Ok(text) = std::fs::read_to_string(&marker) {
        if text.trim() != run.0.to_string() {
            let _ = std::fs::remove_file(&marker);
            d.forget_account(task);
        }
    }
    // The account the provider proxy chose for the task: every session of the step bills to it.
    project.account = d.account_of_task(t);
    let def = d.pinned_def(&t.def).ok_or_else(|| {
        format!(
            "the definition {} this task is pinned to is not in the store",
            t.def
        )
    })?;
    let step = if r.name.is_empty() {
        def.first_in(r.step)
    } else {
        def.step(&r.name)
    }
    .ok_or_else(|| {
        format!(
            "step `{}` is not in the definition this task is pinned to",
            r.name
        )
    })?
    .clone();
    let res = resolved_step(d, &project.id, t.project, task, &def, &step)?;
    Ok(Ctx {
        d: d.clone(),
        task,
        run,
        state: r.step,
        attempt: r.attempt,
        wt: project.worktree(&d.cfg, task.0),
        branch: project.branch(task.0),
        project,
        live_noted: std::sync::atomic::AtomicBool::new(false),
        project_id: t.project,
        title: t.title.clone(),
        body: t.body.clone(),
        trust: t.trust,
        def,
        step,
        res,
        lease: Arc::new(std::sync::Mutex::new(None)),
        agent_wait: Default::default(),
        cause: Default::default(),
        alt: false,
        spent: Default::default(),
        found_again: Default::default(),
        own_model: None,
        own_effort: None,
        ran: Default::default(),
    })
}

pub fn run(d: &Arc<Daemon>, task: TaskId, step: State, run: StepRunId) {
    run_inner(d, task, step, run);
    d.recovered
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&run);
    d.provider_waits.forget(task.0);
    // A task that was the account's probe is not any longer once its job is over.
    crate::holds::task_done(d, task.0);
}

fn run_inner(d: &Arc<Daemon>, task: TaskId, step: State, run: StepRunId) {
    // A test hook (`MASON_PANIC_AT=job`): the job's thread panics, as a pipeline bug would.
    d.crash.panic_point("job");
    while !d.is_shutting_down() {
        let c = match ctx(d, task, run) {
            Ok(c) => c,
            Err(why) => {
                d.emit_for_run(
                    task,
                    run,
                    EventKind::StepFailed {
                        task,
                        reason: why,
                        class: Some(FailClass::Code),
                        cause: Some(FailCause::CodeOther),
                    },
                );
                return;
            }
        };
        execute(&c, step);
        d.live.leave_suites(task.0);
        // Run again from a context of its own, so the registration the owner fixed is used.
        if !c.agent_wait.load(Ordering::SeqCst) || wait_for_agent(&c).is_err() {
            return;
        }
    }
}

/// Wait, holding no lease, while the project's agent CLI cannot be started. Says why in the
/// task's wait. `Err` when the task went away meanwhile.
fn wait_for_agent(c: &Ctx) -> Result<(), ()> {
    c.release_lease();
    let mut announced = false;
    let mut n = 0u32;
    while crate::agentbin::check(&c.d, c.project_id) {
        if !announced {
            announced = true;
            let why = crate::agentbin::why(&c.d, c.project_id).unwrap_or_default();
            if !c.emit(EventKind::WaitStarted {
                task: c.task,
                on: crate::agentbin::wait_sentence(&why),
                class: Some("environment".into()),
            }) {
                return Err(());
            }
        }
        if c.d.wait_for_shutdown(HOLD_POLL) {
            return Err(());
        }
        n += 1;
        if n.is_multiple_of(5) && !still_open(c) {
            return Err(());
        }
    }
    if announced {
        c.emit(EventKind::WaitEnded { task: c.task });
    }
    Ok(())
}

/// Was this step run resumed by `Daemon::recover` and not yet through its first reattach?
fn recovering(c: &Ctx) -> bool {
    c.d.recovered
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&c.run)
}

/// How long ago `Daemon::recover` resumed this run.
fn since_recovered(c: &Ctx) -> Option<Duration> {
    c.d.recovered
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&c.run)
        .map(|t| t.elapsed())
}

/// What a recovered agent step waits for when it has no live session to go back to: the
/// pause, an owner's session (replying, or open in an app) and its LLM session, as a new step does.
/// Ends the recovery.
fn waits_after_recovery(c: &Ctx) -> Result<(), ()> {
    c.d.recovered
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&c.run);
    wait_while_paused(c)?;
    wait_while_owner_holds(c)?;
    // A held account is a provider wait the owner sees and can move, as for a new step.
    get_lease_as(c, !c.alt)
}

/// The session slot of a recovered agent whose live session was found again. It queues like a
/// parked agent coming back (counted by `llm_free` as waiting for its session, so no new
/// admission takes its place), but gives the wait up when a `run_check` begins: the agent was
/// parked on that check and stays parked (no lease) until it answers. A pause or an owner reply
/// does not hold it: a running session is not cut off at the step boundary.
fn lease_after_recovery(c: &Ctx) -> Result<(), ()> {
    if c.d.take_over_own_wait(c.task) {
        c.d.set_parked(c.task, false);
    }
    loop {
        // A recovered session waiting at a held account is a provider wait like any other: it
        // is recorded (so `task move`, the offer and `[llm] move_after` see it after a restart),
        // but a pause does not cut a running session off by itself.
        // A server the owner asked to stop waits for its running sessions, this one included
        // (task 4779).
        if !crate::holds::is_stopping(&c.d, &c.project.account) {
            wait_open_with(c, !c.alt, false)?;
        }
        if !still_open(c) {
            c.release_lease();
            return Err(());
        }
        if c.lease.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            return Ok(());
        }
        let began = || {
            c.d.live
                .has_begun(crate::livework::Kind::Check, c.task.0, c.run.0)
        };
        let account = Some(c.project.account.as_str());
        let needs = crate::sched::needs_of(&c.step.uses, account);
        match acquire_needs_while(c, needs, &|| !began()) {
            Ok(l) => *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l),
            Err(_) if began() && still_open(c) => {
                c.d.set_parked(c.task, true);
                c.d.admit();
                return Ok(());
            }
            Err(_) => return Err(()),
        }
        if !crate::holds::is_stopping(&c.d, &c.project.account)
            && matches!(
                crate::holds::gate(&c.d, &c.project.account, c.task.0),
                crate::holds::Gate::Wait(_)
            )
        {
            c.release_lease();
            continue;
        }
        return Ok(());
    }
}

/// Run the step `c` describes, from waiting out a pause to its verdict.
fn execute(c: &Ctx, step: State) {
    c.d.crash.point(&format!("job_started:{step:?}"));
    // A recovered agent step goes straight to its session: the contract socket is served and the
    // live session reattached before the pause, the owner's reply and the LLM session are waited
    // for (#2086). `run_session` does those waits itself, in the case that finds no session.
    if c.step.kind == StepType::Agent && !c.alt && recovering(c) {
        return agent_job(c);
    }
    // A pause stops work at the step boundary: nothing new starts until it
    // lifts or runs out. (A running step finishes.)
    if let Err(()) = wait_while_paused(c) {
        return;
    }
    // A branch handed over with `mason task submit` that changes a protected path (a workflow
    // included) is judged before its tests run; under `[self] holds = "owner"` it waits for the
    // owner, holding nothing while it waits, and the tests then run the workflows the branch
    // changed (decision 2019).
    // In a `holds = "owner"` project every task gets the same early gate (#2495); landing keeps
    // its own as the last check and passes at once with a matching approval.
    // The head is resolved here, once, and the gate judges that commit (#2381).
    let gate_head =
        || mason_landing::git::rev_parse(&c.project.path, &c.branch).unwrap_or_default();
    // A repay task (#3119) runs what its debt owes and settles the debt by the result.
    if c.step.kind == StepType::Test {
        if let Some(debt) = crate::repay::debt_of(&c.d, c.task.0) {
            return crate::repay::repay_job(c, debt);
        }
    }
    let early = if c.step.kind != StepType::Test {
        None
    } else if crate::submit::is_submitted(&c.d, c.task.0) {
        Some(crate::selfguard::gate_submitted(c, &gate_head()))
    } else if c
        .project
        .self_cfg
        .as_ref()
        .is_some_and(|s| s.holds == crate::config::Holds::Owner)
    {
        Some(crate::selfguard::gate(c, &gate_head()))
    } else if c.project.self_cfg.is_none() && c.project.protect_minimal {
        let head = gate_head();
        let edits_definition =
            crate::suites::changed_paths(&c.project.path, &c.project.base_ref(), &head)
                .is_some_and(|paths| {
                    paths
                        .iter()
                        .any(|p| p == mason_definition::definition_change::PATH)
                });
        edits_definition.then(|| crate::selfguard::gate(c, &head))
    } else {
        None
    };
    if let Some(g) = early {
        match g {
            crate::selfguard::Gate::Gone => return,
            crate::selfguard::Gate::SentBack { reason, feedback } => {
                return c.conclude(Outcome::Red, reason, Some(feedback))
            }
            crate::selfguard::Gate::Go => {}
        }
    }
    // An agent step does not launch while the owner's session about this task is replying, or
    // is open in a provider's app.
    if c.step.kind == StepType::Agent && wait_while_owner_holds(c).is_err() {
        return;
    }
    // Everything the step needs, acquired at once, in rank order across every
    // project. Time spent waiting is outside every timeout below: they all
    // start after this returns. An approval waits for a person, not for the
    // machine, so it takes nothing.
    if c.step.kind == StepType::Agent {
        // A held account starts no new session; the task waits without a lease, or starts
        // on another account when the owner paused this one.
        loop {
            if get_lease_as(c, true).is_err() {
                start_elsewhere(c);
                return;
            }
            // A session handed off while the step queued for its lease holds it too.
            if crate::usersession::hold(&c.d, c.task).is_none() {
                break;
            }
            c.release_lease();
            if wait_while_owner_holds(c).is_err() {
                return;
            }
        }
    } else if c.step.kind != StepType::Approval
        && builds_first(c).is_none()
        && !(c.step.kind == StepType::Test
            && !c.step.suites.is_empty()
            && crate::suites::builds_per_suite(c))
    {
        // A test step with a build queues phase by phase in `command_job`, and one whose
        // suites build or need the whole machine, suite by suite in `suites::run`.
        match acquire(c) {
            Ok(l) => *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l),
            Err(_) => return, // the task was cancelled or retried while it waited
        }
    }
    // A branch's extension manifest is read only from the base once it lands, so the running
    // daemon would meet it for the first time then. Parse it now (never run it) (#1988).
    if c.step.kind == StepType::Test && c.project.self_cfg.is_none() {
        let changed = git::run(
            &c.wt,
            &[
                "diff",
                "--name-only",
                &format!("{}...HEAD", c.project.base_ref()),
            ],
        )
        .unwrap_or_default();
        let bad = crate::plugins::branch_refusals(&c.wt, "HEAD", &changed);
        if !bad.is_empty() {
            let text = format!(
                "{}; the extension's new hash will need `mason extension approve` after landing",
                bad.join("; ")
            );
            return c.conclude(Outcome::Red, text.clone(), Some(text));
        }
    }
    match c.step.kind {
        StepType::Agent => agent_job(c),
        StepType::Test if !c.step.suites.is_empty() => crate::suites::run(c),
        // A gate runs its `command` as a check; `command_job` treats it like a command
        // step (no test-only reuse or conflict probe). Suites on a gate need the
        // test machinery, so they are refused here, not run wrongly.
        StepType::Gate if !c.step.suites.is_empty() => {
            c.fail("a gate step runs its `command`; suites are for test steps".to_string())
        }
        // A test step with no suites runs the project's one command. The CI jobs a landing
        // batch sent the task back for are run first (decision 1329); the suites path runs
        // them last.
        StepType::Test => {
            if crate::batch_jobs::gate(c, &mut vec![]) {
                command_job(c)
            }
        }
        StepType::Command | StepType::Gate => command_job(c),
        StepType::Approval => approval_job(c),
        StepType::Landing => land_job(c),
        StepType::Plugin => crate::plugins::plugin_job(c),
        other => c.fail(format!("step type `{}` cannot run yet", other.name())),
    }
}

/// The variable that tells a command how long its run may last, in seconds, counted from when the
/// command starts (so clock skew between machines does not matter). A suite's runner that can stop
/// early with a clear verdict reads it (scripts/run-changed-exit-scripts.sh); one that ignores it
/// is unaffected.
pub(crate) const RUN_BUDGET_ENV: &str = "MASON_RUN_BUDGET_S";

/// `env` with [`RUN_BUDGET_ENV`] set to `limit`, the limit the daemon holds the run to. A value
/// the caller set already is replaced: the daemon's limit is the one that kills.
pub(crate) fn with_run_budget(
    mut env: Vec<(String, String)>,
    limit: Duration,
) -> Vec<(String, String)> {
    env.retain(|(k, _)| k != RUN_BUDGET_ENV);
    env.push((RUN_BUDGET_ENV.to_string(), limit.as_secs().to_string()));
    env
}

/// The facts a script step or plugin gets about its task, as `MASON_*` variables.
pub(crate) fn step_env_pairs(c: &Ctx) -> Vec<(String, String)> {
    let env = step_env_facts(c);
    match test_step_budget(&c.def, &c.step) {
        Some(limit) => with_run_budget(env, limit),
        None => env,
    }
}

/// The limit a suite's command is held to when its definition names none (`suites.rs`).
const SUITE_LIMIT_DEFAULT: Duration = Duration::from_secs(1800);

/// What a test step's suites may run for, as a run budget: the shortest limit among the step's
/// suites. A suite that reads [`RUN_BUDGET_ENV`] is then never given more time than it has, and
/// one that ignores it is unaffected. `None` for any other step. A suite run through
/// `suites::run_hosted_once` gets its own limit instead, which replaces this value.
pub(crate) fn test_step_budget(
    def: &mason_definition::Definition,
    step: &mason_definition::Step,
) -> Option<Duration> {
    if step.kind != StepType::Test {
        return None;
    }
    step.suites
        .iter()
        .filter_map(|n| def.testing.suite(n))
        .map(|s| s.timeout.unwrap_or(SUITE_LIMIT_DEFAULT))
        .min()
}

fn step_env_facts(c: &Ctx) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = vec![
        ("MASON_TASK".into(), c.task.0.to_string()),
        (
            "MASON_TASK_CACHE".into(),
            crate::taskcache::own_dir(&c.d, c.task.0),
        ),
        ("MASON_TITLE".into(), c.title.clone()),
        ("MASON_PROJECT".into(), c.project.id.clone()),
        ("MASON_WORKTREE".into(), c.wt.to_string_lossy().into_owned()),
        ("MASON_BRANCH".into(), c.branch.clone()),
        ("MASON_BASE".into(), c.project.base_ref()),
        ("MASON_STEP".into(), c.step.name.clone()),
        ("MASON_ATTEMPT".into(), c.attempt.to_string()),
        // What the step already holds from the broker. Here that is the step's own
        // `uses`; each command is told what is leased for it (`command_job` and the
        // suites override this), so a command that would queue for the same class
        // (`mason run --needs`) can tell it need not, and does not wait on itself.
        ("MASON_HELD".into(), held_text(&c.step.uses)),
        (
            "MASON_RESULT_FILE".into(),
            result_file(c).to_string_lossy().into_owned(),
        ),
        (
            "MASON_PROGRESS_FILE".into(),
            progress_file(c).to_string_lossy().into_owned(),
        ),
    ];
    // Nothing unless the project names an `xcode_cache` (decision 1406).
    env.extend(crate::xcodecache::env(&c.d, &c.project, c.task.0, &c.wt));
    env
}

pub(crate) fn step_env(c: &Ctx) -> Value {
    Value::Object(
        step_env_pairs(c)
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect(),
    )
}

/// Where a script step may write its JSON result: `{"passed": bool, "summary": "..."}`.
fn result_file(c: &Ctx) -> PathBuf {
    c.task_dir()
        .join(format!("result-{}-r{}.json", c.step.name, c.run.0))
}

/// Where a script step may append progress, one JSON object per line:
/// `{"done": n, "total": m, "unit": "...", "message": "..."}` (every field optional).
/// A line that is not JSON is the message.
fn progress_file(c: &Ctx) -> PathBuf {
    c.task_dir()
        .join(format!("progress-{}-r{}.jsonl", c.step.name, c.run.0))
}

/// What a script step's result file says. `passed` is optional: without it the exit
/// status decides. An unreadable file is an error, not a pass.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ScriptResult {
    pub passed: Option<bool>,
    pub summary: String,
}

pub(crate) fn read_script_result(text: &str) -> Result<ScriptResult, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("it is not JSON ({e})"))?;
    let o = v.as_object().ok_or("it must be a JSON object")?;
    for k in o.keys() {
        if k != "passed" && k != "summary" && k != "data" {
            return Err(format!("unknown key `{k}`; use passed and summary"));
        }
    }
    let passed = match o.get("passed") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err("`passed` must be true or false".into()),
    };
    let summary = match o.get("summary") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err("`summary` must be a string".into()),
    };
    Ok(ScriptResult { passed, summary })
}

/// Hold a step back while the owner has paused its project (Part 10). The
/// wait is shown on the task; `Err` means the task went away meanwhile.
fn wait_while_paused(c: &Ctx) -> Result<(), ()> {
    use crate::attention::{paused, What};
    let what = if c.step.kind == StepType::Landing {
        What::Landing
    } else {
        What::Step
    };
    let mut announced = false;
    while let Some(p) = paused(&c.d, &c.project.id, what) {
        if !announced {
            announced = true;
            let on = crate::attention::pause_words(&p);
            if !c.emit(EventKind::WaitStarted {
                task: c.task,
                on,
                class: Some("pause".into()),
            }) {
                return Err(());
            }
        }
        if c.d.wait_for_shutdown(Duration::from_millis(200)) || !still_open(c) {
            return Err(());
        }
    }
    if announced {
        c.emit(EventKind::WaitEnded { task: c.task });
    }
    Ok(())
}

/// Hold a landing step while the owner holds its task from landing (task 4179). The task holds
/// no slot or lease and is not in the queue. `Err` means the task went away meanwhile.
fn wait_while_held(c: &Ctx) -> Result<(), ()> {
    let mut waited = false;
    while let Some(h) = crate::landing_hold::of(&c.d, c.task) {
        // Out of the queue, and its queue wait ended, before the hold is shown.
        crate::landing::take(&c.d, c.project_id, c.task);
        let on = h.text();
        let shown =
            c.d.world()
                .ok()
                .is_some_and(|w| w.waits.get(&c.task).is_some_and(|x| x.on == on));
        if !shown
            && !c.emit(EventKind::WaitStarted {
                task: c.task,
                on,
                class: Some(crate::landing_hold::CLASS.into()),
            })
        {
            return Err(());
        }
        waited = true;
        if c.d.wait_for_shutdown(Duration::from_millis(200)) || !still_open(c) {
            return Err(());
        }
    }
    if waited {
        c.emit(EventKind::WaitEnded { task: c.task });
    }
    Ok(())
}

/// Hold an agent step back while an owner session about the task has a turn in flight (s364) or
/// is open in a provider's app (task 4274). The wait is shown on the task; an open session that
/// is idle holds nothing. `Err` means the task went away meanwhile.
fn wait_while_owner_holds(c: &Ctx) -> Result<(), ()> {
    let mut announced = None;
    while let Some((on, class)) = crate::usersession::hold(&c.d, c.task) {
        if announced.as_ref() != Some(&on) {
            announced = Some(on.clone());
            if !c.emit(EventKind::WaitStarted {
                task: c.task,
                on,
                class: Some(class.into()),
            }) {
                return Err(());
            }
        }
        if c.d.wait_for_shutdown(Duration::from_millis(200)) || !still_open(c) {
            return Err(());
        }
    }
    if announced.is_some() {
        c.emit(EventKind::WaitEnded { task: c.task });
    }
    Ok(())
}

/// How often a task waiting on a held account looks again.
const HOLD_POLL: Duration = Duration::from_millis(100);

/// Whether the step is still the task's open run and the daemon is running.
pub(crate) fn step_open(c: &Ctx) -> bool {
    still_open(c)
}

pub(crate) fn still_open(c: &Ctx) -> bool {
    !c.d.is_shutting_down()
        && c.d
            .world()
            .map(|w| w.open_run(c.task) == Some(c.run))
            .unwrap_or(true)
}

/// The text a provider wait shows for a hold: "paused by brian since Sat 03:58", "budget".
fn hold_reason(h: &mason_store::AccountHold) -> String {
    match h.kind.as_str() {
        "manual" if !h.why.is_empty() => h.why.clone(),
        "manual" => "held by the owner".into(),
        "budget" => "budget".into(),
        "outage" => "outage".into(),
        _ => crate::holds::describe_with(h, now_ms(), None),
    }
}

/// Wait while the step's account is held (see `holds`). Says why in the task's
/// wait, and again when the hold changes (see [`crate::holds::wait_changed`]); no lease is held and no time is charged. `Err` when the task
/// went away meanwhile. `movable`: the step has no session here (it is about to start, or resumes
/// after a limit), so every wait at the gate is a provider wait the owner sees and can move,
/// and a pause or owner hold sends it to another account that is accepting (task 2579).
fn wait_open_as(c: &Ctx, movable: bool) -> Result<(), ()> {
    wait_open_with(c, movable, true)
}

/// [`wait_open_as`]. `pause_moves`: under a set `move_after`, a pause (a manual hold) still
/// moves at once (see [`crate::moves::auto`]).
fn wait_open_with(c: &Ctx, movable: bool, pause_moves: bool) -> Result<(), ()> {
    use crate::holds::Gate;
    // The hold the task's wait was last told about; `None` until it is told.
    let mut told: Option<Option<mason_store::AccountHold>> = None;
    let mut began = false;
    let mut n = 0u32;
    loop {
        // Read before the gate words it, so a change in between is told on the next poll;
        // the gate itself may put the first hold.
        let before = crate::holds::hold_of(&c.d, &c.project.account);
        match crate::holds::gate(&c.d, &c.project.account, c.task.0) {
            Gate::Open | Gate::Probe => break,
            Gate::Wait(on) => {
                let hold = before.or_else(|| crate::holds::hold_of(&c.d, &c.project.account));
                let changed = told
                    .as_ref()
                    .is_some_and(|t| crate::holds::wait_changed(t.as_ref(), hold.as_ref()));
                if movable && !c.alt {
                    let have = c.d.provider_waits.get(c.task.0);
                    if have.as_ref().is_none_or(|w| w.account != c.project.account) {
                        if let Some(h) = &hold {
                            c.d.provider_waits.begin(
                                c.task.0,
                                crate::moves::ProviderWait {
                                    account: c.project.account.clone(),
                                    until_ms: h.until_ms,
                                    reason: hold_reason(h),
                                    kind: h.kind.clone(),
                                    since_ms: now_ms(),
                                },
                            );
                            began = true;
                        }
                    }
                    if let Some(h) = hold.as_ref().filter(|_| changed) {
                        c.d.provider_waits.refresh(
                            c.task.0,
                            hold_reason(h),
                            h.kind.clone(),
                            h.until_ms,
                        );
                    }
                    c.d.provider_waits.set_pause_moves(c.task.0, pause_moves);
                    // At once when the wait begins, then on the slow beat below.
                    if n == 0 {
                        crate::moves::auto(&c.d, c.task.0, now_ms());
                    }
                }
                if told.is_none() || changed {
                    told = Some(hold);
                    if !c.emit(EventKind::WaitStarted {
                        task: c.task,
                        on,
                        class: Some("environment".into()),
                    }) {
                        return Err(());
                    }
                }
                // A move asked for ends the wait; the caller starts the step elsewhere.
                if c.d.provider_waits.moving(c.task.0).is_some() {
                    return Err(());
                }
                if c.d.wait_for_shutdown(HOLD_POLL) {
                    return Err(());
                }
                n += 1;
                if n.is_multiple_of(5) {
                    if !still_open(c) {
                        return Err(());
                    }
                    if c.d.provider_waits.beat() {
                        crate::moves::auto(&c.d, c.task.0, now_ms());
                    }
                }
            }
        }
    }
    if began {
        // The account opened before a requested move was taken up: its check is not this
        // task's to make.
        if let Some(to) = c.d.provider_waits.moving(c.task.0) {
            crate::holds::unclaim(&c.d, &to, c.task.0);
        }
        c.d.provider_waits.end(c.task.0);
    }
    if told.is_some() {
        c.emit(EventKind::WaitEnded { task: c.task });
    }
    Ok(())
}

/// A step that has not started a session waited at a gate and was asked to move: record the
/// new account, say so in the task's activity, and have the job start again there.
fn start_elsewhere(c: &Ctx) {
    let Some(to) = c.d.provider_waits.moving(c.task.0) else {
        return;
    };
    let from = c.project.account.clone();
    let why =
        c.d.provider_waits
            .get(c.task.0)
            .map_or_else(|| "its account is held".into(), |w| w.reason);
    let said = format!("moved from {from} ({why}) to {to}");
    c.d.progress_report(c.run, |p, now| p.set_message(&said, now));
    c.d.record_account(c.task, &to);
    crate::moves::record_moved(&c.d, &from, &to);
    tracing::info!(task = c.task.0, %from, %to, "{said}");
    c.d.provider_waits.end(c.task.0);
    c.agent_wait.store(true, Ordering::SeqCst);
}

/// The slot for another session of a step that has started: once its account is open, or `Err`
/// after the step was moved to another account ([`Ctx::agent_wait`] then starts it again
/// there). A hold that begins while the step queues for the slot sends it back to waiting.
fn get_lease(c: &Ctx) -> Result<(), ()> {
    let got = get_lease_as(c, true);
    if !c.alt {
        match c.d.provider_waits.moving(c.task.0) {
            Some(to) if got.is_err() => {
                move_session(c, &c.project.account, &to);
                c.agent_wait.store(true, Ordering::SeqCst);
            }
            // The account opened before the move was taken up.
            Some(to) => crate::holds::unclaim(&c.d, &to, c.task.0),
            None => {}
        }
        c.d.provider_waits.end(c.task.0);
    }
    got
}

/// [`get_lease`]; `movable` as in [`wait_open_as`].
fn get_lease_as(c: &Ctx, movable: bool) -> Result<(), ()> {
    // Given back for a command of the agent's own: the step takes the slot itself now.
    if !c.alt && c.d.take_over_own_wait(c.task) {
        c.d.set_parked(c.task, false);
    }
    loop {
        wait_open_as(c, movable)?;
        // A run that was canceled, retried or superseded starts nothing more (#1528).
        if !still_open(c) {
            c.release_lease();
            return Err(());
        }
        let have = c.lease.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if !have {
            match acquire(c) {
                Ok(l) => *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l),
                Err(_) => return Err(()),
            }
        }
        if matches!(
            crate::holds::gate(&c.d, &c.project.account, c.task.0),
            crate::holds::Gate::Wait(_)
        ) {
            c.release_lease();
            continue;
        }
        return Ok(());
    }
}

/// The gate before every session start in the agent loop, lease held or not. With the
/// slot already held, a hold on the account gives it back and waits in [`get_lease`]
/// (gate first, then lease, then launch); an open account launches at once.
fn relaunch_gate(c: &Ctx) -> Result<(), ()> {
    let have = c.lease.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    if have
        && !matches!(
            crate::holds::gate(&c.d, &c.project.account, c.task.0),
            crate::holds::Gate::Wait(_)
        )
    {
        return Ok(());
    }
    if have {
        c.release_lease();
    }
    get_lease(c)
}

/// Wait for this step's resources (Part 7). Says why in the task's wait, once,
/// and ends the wait when they are granted.
fn acquire(c: &Ctx) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    let account = (c.step.kind == StepType::Agent).then_some(c.project.account.as_str());
    // A definition names what it uses; a name nobody declared gets its
    // definition-given limit (or one slot).
    let mut needs = crate::sched::needs_of(&c.step.uses, account);
    if c.step.kind == StepType::Test && !c.step.suites.is_empty() {
        // The step holds what its suites (and their environments) use.
        let more = crate::suites::needs_for(c);
        needs.exclusive |= more.exclusive;
        for (k, v) in more.amounts {
            let have = needs.amounts.entry(k).or_insert(0);
            *have = (*have).max(v);
        }
    }
    acquire_needs(c, needs)
}

/// Wait for `needs`, ranked as this step's work.
pub(crate) fn acquire_needs(
    c: &Ctx,
    needs: mason_scheduler::Needs,
) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    acquire_needs_while(c, needs, &|| true)
}

/// Like `acquire_needs`, but the wait also ends (`Cancelled`) as soon as `wanted`
/// says no: a suite whose skip arrives while it waits for its slot.
pub(crate) fn acquire_needs_while(
    c: &Ctx,
    needs: mason_scheduler::Needs,
    wanted: &dyn Fn() -> bool,
) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    acquire_needs_as(c, needs, wanted, false, None, None, None, false)
}

/// [`acquire_needs_while`] with how long the work is expected to hold the lease (s385);
/// `beside`: one of several leases the step holds at once (s345), recorded beside the
/// step's own so it never takes the step's place in the broker.
pub(crate) fn acquire_needs_expecting(
    c: &Ctx,
    needs: mason_scheduler::Needs,
    wanted: &dyn Fn() -> bool,
    beside: bool,
    expected_ms: Option<u64>,
    suite: Option<&mason_testing::Suite>,
) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    acquire_needs_as(c, needs, wanted, beside, expected_ms, None, suite, false)
}

/// [`acquire_needs_expecting`] with a `label` that starts the wait text ("small run, est. 70 s").
pub(crate) fn acquire_needs_labeled(
    c: &Ctx,
    needs: mason_scheduler::Needs,
    wanted: &dyn Fn() -> bool,
    beside: bool,
    expected_ms: Option<u64>,
    label: Option<&str>,
    suite: Option<&mason_testing::Suite>,
) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    acquire_needs_as(c, needs, wanted, beside, expected_ms, label, suite, false)
}

/// A slot of this machine for work that runs on it whatever the project's placement says, held
/// beside the step's own lease: a base check's run (decision 1770). Never converted to GitHub
/// runner units, so the heat hold and the slot limits are the ones of the Mac it runs on.
pub(crate) fn acquire_needs_local(
    c: &Ctx,
    needs: mason_scheduler::Needs,
    wanted: &dyn Fn() -> bool,
) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    acquire_needs_as(c, needs, wanted, true, None, Some("base check"), None, true)
}

#[allow(clippy::too_many_arguments)]
fn acquire_needs_as(
    c: &Ctx,
    needs: mason_scheduler::Needs,
    wanted: &dyn Fn() -> bool,
    beside: bool,
    expected_ms: Option<u64>,
    label: Option<&str>,
    suite: Option<&mason_testing::Suite>,
    local: bool,
) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    let d = &c.d;
    // Never in the step's own place: the first attempt holds that.
    let beside = beside || c.alt;
    // A project whose runs go to GitHub holds runner pool units for them, not this machine's
    // slots (#700). A daemon that restarted counted the units of its run still out: they are
    // this step's, and its lease takes them over.
    let mut _waiting = None;
    // Where a suite goes is its own placement, and what it holds is the units of the jobs it
    // starts (#818); only a step with no suite follows the task's mode as a whole.
    let pooled = match suite {
        _ if local => None,
        Some(s) => crate::remote::suite_pool_needs(d, &c.project.id, Some(c.task), &needs, s, true),
        None => crate::remote::pool_needs(d, &c.project.id, &needs, Some(c.task)),
    };
    let needs = match pooled {
        Some(n) => {
            d.broker.take_over_remote(&format!("task {}", c.task.0));
            // On the monitor's GitHub section until a pool unit is granted (#767); a node's unit
            // is not GitHub's.
            _waiting = n
                .amounts
                .keys()
                .any(|k| mason_scheduler::is_gha_pool(k))
                .then(|| {
                    crate::remote_runs::waiting(
                        d,
                        c.task.0,
                        label.unwrap_or("test step"),
                        &format!("#{}", c.task.0),
                    )
                });
            n
        }
        None => needs,
    };
    // Device pools are sized by what the provider lists, never by a default.
    if needs.amounts.keys().any(|n| n.starts_with("device:")) {
        d.targets.declare_all(d);
    }
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:") && !name.starts_with("device:") {
            d.broker
                .declare(name, c.def.resources.get(name).copied().unwrap_or(1));
        }
    }
    let rank = match d.world().ok().and_then(|w| w.tasks.get(&c.task).cloned()) {
        Some(t) => d.rank_for(&t, &c.def, &c.step.name),
        None => return Err(crate::sched::Cancelled),
    };
    let alive = || still_open(c) && wanted();
    if d.is_shutting_down() {
        return Err(crate::sched::Cancelled);
    }
    // A step found again after a restart whose command still runs under its host: the units
    // the daemon counted for that host are this step's lease now, not a second request
    // beside them (#2399). A host that ended meanwhile is not found: the step asks as usual.
    if recovering(c) && !beside {
        if let Some(l) = d.broker.take_over_host(c.task, c.run.0, &needs, rank) {
            return Ok(l);
        }
    }
    let asked = needs.clone();
    // One wait of this request: it ends with the request, and never ends another's.
    let mut wait = crate::stepwait::Waiting::new(d, c.task, c.run, suite.map(|s| s.name.as_str()));
    let mut on_wait = |why: &str| {
        wait.say(
            match label {
                Some(l) => format!("{l}: {}", crate::targets::wait_text(d, &asked, why)),
                None => crate::targets::wait_text(d, &asked, why),
            },
            Some(crate::targets::wait_class(d, &asked, c.task)),
        );
    };
    // A suite waiting for runner units may move to a node's unit while it waits (#1956).
    let hop = suite
        .filter(|_| {
            needs
                .amounts
                .keys()
                .any(|k| mason_scheduler::is_gha_pool(k))
        })
        .map(|s| crate::sched::HopTarget {
            project: c.project.id.clone(),
            task: Some(c.task),
            suite: Arc::new(s.clone()),
        });
    let wait_began = std::time::Instant::now();
    let lease = match hop {
        Some(h) => d.broker.acquire_hopping(
            c.task,
            &format!("#{}", c.task.0),
            rank,
            needs,
            &alive,
            &mut on_wait,
            beside,
            expected_ms,
            h,
        )?,
        None => d.broker.acquire_expecting(
            c.task,
            &format!("#{}", c.task.0),
            rank,
            needs,
            &alive,
            &mut on_wait,
            beside,
            expected_ms,
        )?,
    };
    if wait.is_open() {
        wait.end();
        // How long a wait for this resource usually lasts, for the task health badge (#2206).
        // A gate's wait (heat, CPU, disk) is a deliberate hold, not a queue: not kept.
        let class = crate::targets::wait_class(d, &asked, c.task);
        if !crate::task_badge::is_gate(&class) {
            let _ = d.store.record_wait(
                &c.project.id,
                &class,
                wait_began.elapsed().as_millis() as u64,
                now_ms(),
            );
        }
    }
    Ok(lease)
}

/// What a test step runs: its command, and what builds the tests first, if anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TestCommands {
    /// Run first, holding one `compile` slot.
    pub build: Option<String>,
    /// Then this, holding the test step's `uses` without `compile` (all of
    /// `uses` when there is no build).
    pub test: String,
}

/// The one `compile` slot a build holds.
pub(crate) fn build_uses() -> std::collections::BTreeMap<String, u32> {
    std::collections::BTreeMap::from([(mason_scheduler::COMPILE.to_string(), 1)])
}

/// What a test run holds once its build is done: the test step's `uses`
/// without `compile`. The build compiled; the run that follows only runs.
pub(crate) fn tests_uses(
    uses: &std::collections::BTreeMap<String, u32>,
) -> std::collections::BTreeMap<String, u32> {
    uses.iter()
        .filter(|(k, n)| k.as_str() != mason_scheduler::COMPILE && **n > 0)
        .map(|(k, n)| (k.clone(), *n))
        .collect()
}

/// The resource a scoped `run_check` takes instead of `test-suite`, when the definition declares it.
pub(crate) const TEST_SMALL: &str = "test-small";

/// `uses` for a short run: `test-small` in place of `test-suite` when the definition declares
/// `[resource.test-small]`. Otherwise `uses` unchanged. A scoped `run_check` calls it, and the
/// test step for a narrowed suite whose targets' recorded times are short (s649); full checks
/// and whole runs never do.
pub(crate) fn small_lane(
    def: &Definition,
    mut uses: std::collections::BTreeMap<String, u32>,
) -> std::collections::BTreeMap<String, u32> {
    if !def.resources.contains_key(TEST_SMALL) {
        return uses;
    }
    if let Some(n) = uses.remove("test-suite") {
        uses.insert(TEST_SMALL.to_string(), n);
    }
    uses
}

/// What one suite of a `run_check` asks for, from the test step's `uses` and the suite's own.
/// A suite whose definition writes `uses` without `test-suite` (also `uses = {}`) asks for its
/// own, not the step's `test-suite` and `compile`: a lint does not queue behind a full test run,
/// and one that compiles says so (as in the test step, `suites::run_needs`). Any other suite
/// asks for the step's and its own; `built` (its build held the `compile` slot) drops the
/// step's `compile`.
pub(crate) fn check_uses(
    test_uses: &std::collections::BTreeMap<String, u32>,
    suite: &mason_testing::Suite,
    built: bool,
) -> std::collections::BTreeMap<String, u32> {
    let own_only = suite.uses_declared && !suite.uses.contains_key("test-suite");
    let mut uses = if built || own_only {
        tests_uses(test_uses)
    } else {
        test_uses.clone()
    };
    if own_only {
        uses.remove("test-suite");
    }
    for (k, v) in &suite.uses {
        if !k.starts_with("device:") && !k.starts_with("llm:") {
            let have = uses.entry(k.clone()).or_insert(0);
            *have = (*have).max(*v);
        }
    }
    uses
}

/// `MASON_HELD`: the classes a command already holds, so that one which would
/// queue for the same class (`mason run --needs`) can tell it need not.
pub(crate) fn held_text(uses: &std::collections::BTreeMap<String, u32>) -> String {
    uses.iter()
        .filter(|(_, n)| **n > 0)
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// `MASON_HELD` for a lease: its classes, plus `exclusive` when it holds the machine.
pub(crate) fn held_needs_text(needs: &mason_scheduler::Needs) -> String {
    let mut text = held_text(&needs.amounts);
    if needs.exclusive && !needs.amounts.contains_key("exclusive") {
        if !text.is_empty() {
            text.push(',');
        }
        text.push_str("exclusive");
    }
    text
}

/// Whether `build` already passed on this exact tree in this worktree, so it need not run
/// (and need not queue for a `compile` slot) again.
fn build_reused(
    d: &crate::daemon::Daemon,
    tree: Option<&str>,
    build: &str,
    wt: &std::path::Path,
) -> bool {
    tree.is_some_and(|t| {
        crate::cmdreuse::build_green_for(d, t, &crate::cmdreuse::build_key(build), wt)
    })
}

fn reuse_build(c: &Ctx, build: &str) -> bool {
    if started(c, "build", 0) {
        return false;
    }
    let tree = crate::cmdreuse::content_tree(&c.wt);
    let yes = build_reused(&c.d, tree.as_deref(), build, &c.wt);
    if yes {
        tracing::info!(
            task = c.task.0,
            run = c.run.0,
            "build already passed for this tree; reused"
        );
    }
    yes
}

/// A test step's build, when it has one: its command runs in two phases.
fn builds_first(c: &Ctx) -> Option<String> {
    (c.step.kind == StepType::Test && c.step.suites.is_empty())
        .then(|| c.res.build.as_ref().map(|a| a.value.clone()))
        .flatten()
}

/// The commands of the definition's test step for this project, layered exactly as
/// a test step resolves them: the definition, the project's local overlay, the
/// owner's runtime overrides (`mason config set`) and, for a task, its own
/// overrides. `run_check` and landing's legacy suite use this, so they run the
/// same commands the test step runs.
pub(crate) fn test_commands(
    d: &Daemon,
    def: &mason_definition::Definition,
    pid: ProjectId,
    task: Option<TaskId>,
) -> Option<TestCommands> {
    let step = def.steps.iter().find(|s| s.kind == StepType::Test)?;
    let project = d.project(pid)?;
    let now = now_ms();
    let runtime: Vec<RuntimeOverride> = d
        .store
        .overrides(&project.id, now)
        .unwrap_or_default()
        .into_iter()
        .map(|o| RuntimeOverride {
            key: o.key,
            value: o.value,
            owner: o.owner,
            expires_at: o.expires_at,
        })
        .collect();
    let task_overrides = task
        .and_then(|t| d.store.task_overrides(t.0).ok())
        .unwrap_or_default();
    let r = resolve(def, step, &d.overlay(pid), &runtime, &task_overrides, now).ok()?;
    Some(TestCommands {
        test: r.command?.value,
        build: r.build.map(|a| a.value).filter(|_| step.suites.is_empty()),
    })
}

/// Get the worktree ready: fetch, create it on the task's branch, and bring
/// the branch up to date with the base. Idempotent.
///
/// A conflict with the base is not the task's failure: the merge is aborted,
/// the branch is left as it was, and the conflicting files are returned so
/// the step can hand them to the agent (develop resolves them; the read-only
/// steps go on with the branch as it is). Failing here instead would fail
/// every later step the same way, so no agent could ever resolve it.
pub(crate) fn prepare(c: &Ctx) -> Result<Option<String>, String> {
    prepare_for(c, true)
}

fn prepared_record(c: &Ctx) -> PathBuf {
    c.task_dir().join(format!("prepared-r{}", c.run.0))
}

/// What a run's `prepared-r<run>` record holds: HEAD and tree, one per line.
fn read_prepared(c: &Ctx) -> Option<(String, String)> {
    let t = std::fs::read_to_string(prepared_record(c)).ok()?;
    let mut l = t.lines();
    Some((l.next()?.trim().to_string(), l.next()?.trim().to_string()))
}

fn write_prepared(c: &Ctx) {
    if let (Ok(h), Ok(t)) = (
        git::run(&c.wt, &["rev-parse", "HEAD"]),
        git::run(&c.wt, &["rev-parse", "HEAD^{tree}"]),
    ) {
        let _ = std::fs::write(prepared_record(c), format!("{}\n{}\n", h.trim(), t.trim()));
    }
}

fn say_resumed(c: &Ctx, text: &str) {
    tracing::info!(task = c.task.0, "{text}");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(progress_file(c))
    {
        let _ = writeln!(f, "{}", serde_json::json!({ "message": text }));
    }
}

/// `prepare`, except that a job recovered after a restart keeps its tree: when this run
/// already prepared (its `prepared-r<run>` record exists) the base is not merged again. A
/// test step keeps it only while the worktree still has the recorded tree. `resumable` is
/// false for a later pass of a step in the same job, which merges as a fresh run does.
pub(crate) fn prepare_for(c: &Ctx, resumable: bool) -> Result<Option<String>, String> {
    prepare_xcode_cache(c);
    if resumable {
        if let Some((_, tree)) = read_prepared(c) {
            let now = git::run(&c.wt, &["rev-parse", "HEAD^{tree}"])
                .map(|t| t.trim().to_string())
                .unwrap_or_default();
            if c.step.kind != StepType::Test || now == tree {
                let on = if now.is_empty() { tree } else { now };
                say_resumed(
                    c,
                    &format!("resumed after a restart on {on}; base not merged"),
                );
                wait_out_environment(c, "preparing the worktree", || {
                    let lock = c.d.repo_lock(c.project_id);
                    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    crate::base_verdict::ensure_task_worktree(
                        &c.d, &c.project, c.task, &c.wt, &c.branch,
                    )
                })?;
                crate::worktrees::run_due_setup(c)?;
                return Ok(None);
            }
            say_resumed(
                c,
                &format!(
                    "the worktree no longer has tree {tree} (it is {now}); starting over as a fresh run"
                ),
            );
        }
    }
    // The fetch has a lock of its own: a stalled remote holds up other fetches,
    // not the worktrees, merges and cleanup that take the repository lock.
    // A fetch that fails (the network dropped, the remote is down) decides nothing: the
    // last-known base is still there, and landing folds in the fresh base anyway.
    if let Err(why) = c.d.fetch_remote(c.project_id) {
        let base = c.project.base_ref();
        if git::rev_parse(&c.project.path, &base).is_err() {
            // A fetch that timed out is the network's, not the task's: with nothing to work
            // from, wait it out and fetch again (nothing charged to the task) instead of
            // failing the step, which failed three tasks in a row the same way.
            if why.contains("timed out") {
                let first = std::cell::Cell::new(Some(why.clone()));
                wait_out_environment(c, "fetching the remote", || {
                    let r = match first.take() {
                        Some(w) => Err(w),
                        None => c.d.fetch_remote(c.project_id),
                    };
                    r.map_err(|w| git::GitError {
                        args: vec!["fetch".into(), "--prune".into()],
                        code: None,
                        timed_out: w.contains("timed out"),
                        stderr: w,
                    })
                })
                .map_err(|e| format!("{e} and there is no last-known {base} to work from"))?;
            } else {
                return Err(format!(
                    "fetching the remote failed ({why}) and there is no last-known {base} to work from"
                ));
            }
        }
        tracing::warn!(
            task = c.task.0,
            "fetching the remote failed ({why}); going on from the last-known {base}"
        );
    }
    let conflicts = wait_out_environment(c, "preparing the worktree", || prepare_locked(c))?;
    // A conflict the known resolvers left goes to the short resolver session before it costs a
    // develop round (task 2099); the gate throws its result away unless it is clean.
    let conflicts = match conflicts {
        Some(files) => try_agent_catch_up(c, files)?,
        None => None,
    };
    // A merge that conflicted leaves the setup due: the agent resolves it first.
    if conflicts.is_none() {
        crate::worktrees::run_due_setup(c)?;
    }
    Ok(conflicts)
}

/// Before a step's commands build: the project's Xcode cache is there, and pruned if the disk
/// is under its floor. Nothing without `xcode_cache`.
fn prepare_xcode_cache(c: &Ctx) {
    let env = crate::xcodecache::env(&c.d, &c.project, c.task.0, &c.wt);
    crate::xcodecache::prepare(&c.d, &env);
}

/// The conflict `files` of the base fold, after the resolver session had a go (task 2099):
/// `None` when it merged them, the same files when it did not or the project does not use it.
fn try_agent_catch_up(c: &Ctx, files: String) -> Result<Option<String>, String> {
    let Ok(l) = crate::landing::load_config(&c.d, c.project_id) else {
        return Ok(Some(files));
    };
    let Some(agent) = crate::conflictagent::for_project(&c.d, c.project_id, l.agent_resolver)
    else {
        return Ok(Some(files));
    };
    let base = c.project.base_ref();
    match git::catch_up_agent(&c.wt, &base, &l.json_union, &l.resolve, &agent, c.task.0) {
        Ok(CatchUp::Conflict(f)) => Ok(Some(f.trim().to_string())),
        Ok(_) => {
            write_prepared(c);
            Ok(None)
        }
        Err(e) => {
            tracing::warn!(task = c.task.0, "conflict resolver: {e}");
            let _ = git::run(&c.wt, &["merge", "--abort"]);
            Ok(Some(files))
        }
    }
}

fn prepare_locked(c: &Ctx) -> Result<Option<String>, git::GitError> {
    let lock = c.d.repo_lock(c.project_id);
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let base = c.project.base_ref();
    crate::base_verdict::ensure_task_worktree(&c.d, &c.project, c.task, &c.wt, &c.branch)?;
    // The agent's own cargo builds into the task's directory too, not into `<worktree>/target`.
    // Written before the status check below: `info/exclude` keeps it out of `git status`.
    crate::taskcache::point_cargo_at_task_cache(&c.d, &c.project, c.task.0, &c.wt);
    // Uncommitted changes are an agent's work in progress: a step re-entered after
    // the daemon restarted (a self-update, say) finds its agent's edits not yet
    // committed. Merging the base into them fails ("your local changes would be
    // overwritten") and failed the task; leave the branch as it is, and the next
    // step folds the base in once the work is committed.
    // `--no-optional-locks`: a plain `git status` refreshes the index and takes
    // `index.lock` to do it. An agent still winding down in this worktree (its step
    // just superseded) then fails its own `git commit` on that lock.
    let dirty = git::run(&c.wt, &["--no-optional-locks", "status", "--porcelain"])?;
    if !dirty.trim().is_empty() {
        tracing::info!(
            task = c.task.0,
            "worktree has uncommitted changes; not folding in the base now"
        );
        write_prepared(c);
        return Ok(None);
    }
    // A base tip that does not build is not merged into the branch (#4346). A test step tests
    // what would land, so it takes the real base.
    if c.step.kind != StepType::Test {
        if let Some(tip) = crate::base_verdict::held_back(&c.d, &c.project, c.task) {
            if !git::is_ancestor(&c.wt, &base, "HEAD") {
                say_resumed(
                    c,
                    &format!(
                        "base not merged: {base} does not build at {}",
                        tip.get(..7).unwrap_or(&tip)
                    ),
                );
                write_prepared(c);
                return Ok(None);
            }
        }
    }
    // Known resolvers (#1674) merge the files every task appends to; a project without a
    // `[resolve]` section, or with a landing file that does not load, folds as before.
    let (json, known) = crate::landing::load_config(&c.d, c.project_id)
        .map(|l| (l.json_union, l.resolve))
        .unwrap_or_default();
    // A branch the owner waived at exactly this head keeps its diff: a merge of the base would
    // void the waiver. Landing merges with the base anyway; only a conflict is folded here (#2617).
    if let Ok(head) = git::rev_parse(&c.wt, "HEAD") {
        let waived =
            c.d.store
                .hold(c.task.0)
                .ok()
                .flatten()
                .is_some_and(|h| h.approved_by.is_some() && h.head == head);
        if waived {
            match crate::basefold::would_conflict(&c.wt, &base) {
                Ok(None) | Err(_) => {
                    write_prepared(c);
                    return Ok(None);
                }
                Ok(Some(_)) => {}
            }
        }
    }
    match git::catch_up_with(&c.wt, &base, &json, &known)? {
        CatchUp::Conflict(files) => Ok(Some(files.trim().to_string())),
        _ => {
            write_prepared(c);
            Ok(None)
        }
    }
}

/// Whether a git failure is the environment's (a deadline passed, a lock is held, another
/// worktree is half made) and not a verdict on the task or the repository.
pub(crate) fn environmental(e: &git::GitError) -> bool {
    if e.timed_out {
        return true;
    }
    let s = e.stderr.to_lowercase();
    s.contains("index.lock")
        || s.contains("packed-refs.lock")
        || s.contains("another git process")
        // `git worktree add` reads every linked worktree's admin files, and one that another
        // `git worktree add` has made but not yet written fails the read (#4139).
        || (s.contains("failed to read")
            && s.contains("worktrees/")
            && (s.contains("/commondir") || s.contains("/gitdir")))
        || (s.contains(".lock") && (s.contains("file exists") || s.contains("unable to create")))
}

static ENV_WAIT_LIMIT_MS: AtomicU64 = AtomicU64::new(0);
static ENV_BACKOFF_MS: AtomicU64 = AtomicU64::new(0);

/// Shorten how long a step waits out an environmental git failure, and the first backoff
/// (tests). Zeros restore the defaults: 15 minutes, starting at one second.
pub fn set_env_wait(limit: Duration, first_backoff: Duration) {
    ENV_WAIT_LIMIT_MS.store(limit.as_millis() as u64, Ordering::SeqCst);
    ENV_BACKOFF_MS.store(first_backoff.as_millis() as u64, Ordering::SeqCst);
}

fn env_wait_limit() -> Duration {
    match ENV_WAIT_LIMIT_MS.load(Ordering::SeqCst) {
        0 => Duration::from_secs(15 * 60),
        ms => Duration::from_millis(ms),
    }
}

fn env_backoff() -> Duration {
    match ENV_BACKOFF_MS.load(Ordering::SeqCst) {
        0 => Duration::from_secs(1),
        ms => Duration::from_millis(ms),
    }
}

/// Run `f`; while it fails for environmental reasons (see [`environmental`]) say the step is
/// waiting, back off and try again, for up to 15 minutes. Nothing is charged to the task
/// meanwhile. A real error is returned at once; so is the last one when the time runs out,
/// naming what failed.
pub(crate) fn wait_out_environment<T>(
    c: &Ctx,
    what: &str,
    mut f: impl FnMut() -> Result<T, git::GitError>,
) -> Result<T, String> {
    let started = Instant::now();
    let limit = env_wait_limit();
    let mut delay = env_backoff();
    let mut waited = false;
    loop {
        match f() {
            Ok(v) => {
                if waited {
                    c.emit(EventKind::WaitEnded { task: c.task });
                }
                return Ok(v);
            }
            Err(e) if environmental(&e) => {
                if started.elapsed() >= limit {
                    return Err(format!(
                        "{what}: still failing after {} s of waiting: {e}",
                        started.elapsed().as_secs()
                    ));
                }
                if !waited {
                    waited = true;
                    tracing::warn!(task = c.task.0, "{what}: {e}; waiting");
                    let on = format!("git is busy or not answering ({what}): {e}");
                    if !c.emit(EventKind::WaitStarted {
                        task: c.task,
                        on,
                        class: Some("environment".into()),
                    }) {
                        return Err(format!("{what}: the step was superseded while waiting"));
                    }
                }
                let stopping = c.d.wait_for_shutdown(delay);
                delay = (delay * 2).min(Duration::from_secs(30));
                if stopping || !still_open(c) {
                    return Err(format!("{what}: the step was superseded while waiting"));
                }
            }
            Err(e) => return Err(format!("{what}: {e}")),
        }
    }
}

/// Whether an error of [`wait_out_environment`] says the wait was cut short or ran out (the
/// environment never answered), not that the step itself failed.
pub(crate) fn environment_wait_ended(why: &str) -> bool {
    why.ends_with(": the step was superseded while waiting")
        || why.contains(": still failing after ")
}

/// How often a queued check looks for a fix that reached the base.
const FIX_POLL: Duration = Duration::from_secs(2);

/// How long one tool call of an agent step may take. A develop step's
/// `run_check` runs the whole test command, which is only cut off at
/// `test_timeout`; a shorter tool timeout made the agent give up on a run that
/// was still going (and then run the tests again by hand, doubling the load).
pub(crate) fn tool_timeout_for(kind: StepKind, project: &ProjectCfg) -> Duration {
    match kind {
        StepKind::Develop => project
            .tool_timeout
            .max(project.test_timeout + Duration::from_secs(60)),
        _ => project.tool_timeout,
    }
}

/// The contract of a recovery session that repairs a task's branch (task 1111): a develop
/// step's own `run_check` and the same guards on `submit_change` (protected paths, no weakening
/// edits, a head that is the branch's tip, a clean tree), and nothing else. The repair is not
/// pushed or landed here: the task runs on from a step, which tests and reviews it.
pub(crate) fn repair_contract(c: &Ctx) -> ContractHandle {
    let tests_cmd = test_commands(&c.d, &c.def, c.project_id, Some(c.task));
    let extra = mason_adapter_api::DeadlineExtra::kept_in(
        c.task_dir().join(format!("repair-credit-r{}", c.run.0)),
    );
    let checks = Box::new(TestChecks {
        cmd: tests_cmd,
        wt: c.wt.clone(),
        timeout: c.live().test_timeout,
        slots: CheckSlots::new(c),
        extra,
        id_prefix: format!("t{}r{}-repair-check", c.task.0, c.run.0),
        log_dir: c.task_dir(),
        suites: DevSuites::of(&c.def, c.project.base_ref()),
        diag: DevSuites::of_step(&c.def, c.project.base_ref()),
        task: c.task.0,
        run: c.run.0,
        base_fold: None,
        project: c.project.id.clone(),
        xcode: crate::xcodecache::env(&c.d, &c.project, c.task.0, &c.wt),
        reds: Default::default(),
        last_red: std::sync::Mutex::new(None),
        check_failing: Default::default(),
        replay: Default::default(),
        splitting: Default::default(),
        calls: Arc::new(Calls::at(&c.task_dir(), c.run.0)),
        gating: Default::default(),
    });
    let validator = change_validator(
        c.wt.clone(),
        c.project.base_ref(),
        c.branch.clone(),
        c.d.caps_for(&c.project),
        c.project.self_cfg.as_ref().map(|s| {
            weakening_check(
                c,
                s,
                c.task_dir()
                    .join(format!("weakening-note-repair-r{}.txt", c.run.0)),
            )
        }),
        None,
        crate::contentscan::Source::new(&c.d.cfg.config_dir, &c.project.id),
        Box::new(|| false),
        credit_check(c, &c.task_dir()),
    );
    let contract = ContractHandle::with_validator(StepKind::Develop, checks, Some(validator));
    crate::cifiles::attach(&contract, &c.project, c.task_dir());
    contract
}

/// The co-author check of a session that is about to start in `c`'s worktree (task 4741),
/// its starting tip kept in `dir`.
fn credit_check(c: &Ctx, dir: &std::path::Path) -> Option<crate::commit_credit::Check> {
    let (progress, task) = (progress_file(c), c.task.0);
    let note = Box::new(move |text: &str| {
        tracing::warn!(task, "{text}");
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&progress)
        {
            let _ = writeln!(f, "{}", serde_json::json!({ "message": text }));
        }
    });
    let ran = c.ran.clone();
    let check =
        crate::commit_credit::for_task(&c.d, &c.project, &c.wt, c.task.0, c.run.0, dir, ran, note)?;
    check.begin();
    Some(check)
}

/// The tool-call limit of a develop agent once the step's budget is known. A `run_check`
/// may queue for a slot for as long as the step lives (queue waits are credited to the
/// step's deadline, which the extender lets grow to twice the budget), and only then runs
/// for up to `test_timeout`; the call's limit is fixed when the agent starts, so it must
/// cover both. Before, the queue wait counted against `test_timeout + 60 s` and the agent
/// was cut off while its check was still running (#497).
pub(crate) fn develop_tool_timeout(
    current: Duration,
    budget: Duration,
    test_timeout: Duration,
) -> Duration {
    current
        .max(budget)
        .max(budget * 2 + test_timeout + Duration::from_secs(60))
}

/// What the develop agent is told when its branch does not merge cleanly
/// with the base.
pub(crate) fn conflict_note(base: &str, files: &str) -> String {
    let list: Vec<String> = files
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| format!("- {l}"))
        .collect();
    format!(
        "Your branch no longer merges cleanly with `{base}`. Before anything else, run \
         `git merge {base}` in your worktree, resolve the conflicts so that both your \
         change and the base's change are kept (read what the base changed with \
         `git log -p HEAD..{base} -- <file>`), build, and commit the merge with \
         `git commit -s`. The conflicting files are:\n{}",
        list.join("\n")
    )
}

/// The step after `step` that is not a review: `step` itself when it is none, else the first
/// step on its `next` chain that is not one (the end of the chain keeps the last review).
pub(crate) fn skip_review(def: &Definition, step: String, state: State) -> (String, State) {
    let (mut name, mut st) = (step, state);
    for _ in 0..def.steps.len() {
        if st != State::Review {
            break;
        }
        let Some(next) = def
            .step(&name)
            .and_then(|s| s.next.first())
            .and_then(|n| def.step(n))
        else {
            break;
        };
        name = next.name.clone();
        st = next.category;
    }
    (name, st)
}

pub(crate) fn prepare_worktree_only(c: &Ctx) -> Result<(), String> {
    prepare_xcode_cache(c);
    wait_out_environment(c, "preparing the worktree", || {
        let lock = c.d.repo_lock(c.project_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        crate::base_verdict::ensure_task_worktree(&c.d, &c.project, c.task, &c.wt, &c.branch)
    })?;
    // The agent's own cargo builds into the task's directory too, not into `<worktree>/target`.
    crate::taskcache::point_cargo_at_task_cache(&c.d, &c.project, c.task.0, &c.wt);
    // A new task's directory starts as a clone of the landing area's warm build (off by default).
    crate::taskcache::seed_task_cache(&c.d, &c.project, c.task.0, &c.wt);
    crate::worktrees::run_due_setup(c)
}

/// How long a worktree setup step may take when it has no `budget`.
const SETUP_TIMEOUT: Duration = Duration::from_secs(600);

/// Run the definition's worktree setup steps (s312, [`Definition::worktree_setup`]) in a
/// checkout MASON made for itself: a base profile, a negative control, a debt payment, a
/// ledger run, the landing worktree. A task's worktree got them as steps; without them a
/// project's gitignored artifacts (star's OpenCV) are missing and the build fails for a
/// reason that has nothing to do with the code. Err names the step and its last output.
pub(crate) fn setup_checkout(def: &Definition, wt: &Path) -> Result<(), String> {
    for s in def.worktree_setup() {
        let Some(cmd) = &s.command else { continue };
        let env = [(
            "MASON_WORKTREE".to_string(),
            wt.to_string_lossy().into_owned(),
        )];
        let (ok, out) = run_shell_env(cmd, wt, s.budget.unwrap_or(SETUP_TIMEOUT), &env);
        if !ok {
            return Err(format!(
                "worktree setup step `{}` failed in {}: {}",
                s.name,
                wt.display(),
                out.trim()
            ));
        }
    }
    Ok(())
}

/// [`setup_checkout`] for a detached or integration checkout MASON made for itself, where
/// setup may only leave ignored files behind (s3885). A commit, or a file git does not
/// ignore, is put back with `reset --hard` and `clean -fd` (never `-x`: the ignored files are
/// what setup is for), whether setup passed or not. Never for a task's own worktree: the
/// reset would throw the task's work away.
pub(crate) fn setup_own_checkout(def: &Definition, wt: &Path) -> Result<(), String> {
    if def.worktree_setup().is_empty() {
        return Ok(());
    }
    let head = git::rev_parse(wt, "HEAD").map_err(|e| e.to_string())?;
    let branch = git::run(wt, &["symbolic-ref", "-q", "HEAD"]).ok();
    let done = setup_checkout(def, wt);
    put_back(def, wt, head.trim(), branch.as_deref().map(str::trim));
    done
}

/// Put `wt` back at `head` (on `branch`, or detached) if setup moved it or left files, and
/// say what it left.
fn put_back(def: &Definition, wt: &Path, head: &str, branch: Option<&str>) {
    let now = git::rev_parse(wt, "HEAD").unwrap_or_default();
    let now = now.trim();
    let status = git::run(wt, &["--no-optional-locks", "status", "--porcelain"]);
    let files: Vec<&str> = status
        .as_deref()
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if now == head && status.is_ok() && files.is_empty() {
        return;
    }
    let steps: Vec<&str> = def
        .worktree_setup()
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    let commits = if now == head {
        String::new()
    } else {
        git::run(wt, &["log", "--oneline", "-5", &format!("{head}..{now}")]).unwrap_or_default()
    };
    tracing::warn!(
        "worktree setup step `{}` left more than ignored files in {}, which is put back: \
         HEAD {head} -> {now} [{}]; files [{}]",
        steps.join("`, `"),
        wt.display(),
        commits.trim().replace('\n', "; "),
        files
            .iter()
            .take(10)
            .copied()
            .collect::<Vec<_>>()
            .join("; "),
    );
    // A setup that switched branches is switched back first, so the reset moves no other one.
    let back = if git::run(wt, &["symbolic-ref", "-q", "HEAD"])
        .ok()
        .as_deref()
        .map(str::trim)
        == branch
    {
        Ok(String::new())
    } else if let Some(b) = branch {
        git::run(wt, &["symbolic-ref", "HEAD", b])
    } else {
        git::run(wt, &["update-ref", "--no-deref", "HEAD", head])
    };
    let put = back
        .and_then(|_| git::run(wt, &["reset", "--quiet", "--hard", head]))
        .and_then(|_| git::run(wt, &["clean", "-fd", "--quiet"]));
    if let Err(e) = put {
        tracing::warn!("cannot put {} back after setup: {e}", wt.display());
    }
}

/// Run `sh -c cmd` in `cwd`, giving up after `timeout`. Returns whether it
/// exited 0 and the last lines of its output.
pub fn run_shell(cmd: &str, cwd: &Path, timeout: Duration) -> (bool, String) {
    run_shell_env(cmd, cwd, timeout, &[])
}

/// [`run_shell`] with extra environment variables.
fn run_shell_env(
    cmd: &str,
    cwd: &Path,
    timeout: Duration,
    env: &[(String, String)],
) -> (bool, String) {
    match run_group(cmd, cwd, timeout, env) {
        Ok((ok, text, _)) => (ok, tail(&text, 40)),
        Err(e) => (false, e),
    }
}

/// Like [`run_shell`], but returns the whole capture (the last `TAIL_WINDOW` bytes) and
/// reports a timeout as an error. The command runs in its own process group and the group is
/// killed on timeout, so nothing it started outlives the call.
pub fn run_shell_full(
    cmd: &str,
    cwd: &Path,
    timeout: Duration,
    env: &[(String, String)],
) -> Result<(bool, String), String> {
    match run_group(cmd, cwd, timeout, env)? {
        (_, _, true) => Err(format!("timed out after {}s", timeout.as_secs())),
        (ok, text, false) => Ok((ok, text)),
    }
}

/// Run `cmd` as a process group leader; kill the group at `timeout`. `(exited 0, output,
/// timed out)`.
fn run_group(
    cmd: &str,
    cwd: &Path,
    timeout: Duration,
    env: &[(String, String)],
) -> Result<(bool, String, bool), String> {
    let out = tempfile_path();
    let file = match std::fs::File::create(&out) {
        Ok(f) => f,
        Err(e) => return Err(format!("cannot capture output: {e}")),
    };
    let err = file.try_clone();
    let mut command = mason_platform::shell::shell_command(cmd)?;
    command
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(file)
        .stderr(err.map_or_else(|_| Stdio::null(), Stdio::from));
    let child = mason_platform::process::spawn_group(&mut command);
    let Ok(mut child) = child else {
        let _ = std::fs::remove_file(&out);
        return Err("could not start the command".into());
    };
    let end = Instant::now() + timeout;
    let mut timed_out = false;
    let ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) if Instant::now() >= end => {
                let _ = mason_platform::process::signal_group(
                    child.id(),
                    mason_platform::process::Signal::Kill,
                );
                let _ = child.wait();
                timed_out = true;
                break false;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break false,
        }
    };
    let text = read_tail_lossy(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    Ok((ok, text, timed_out))
}

fn tempfile_path() -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "mason-sh-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ))
}

/// Read a text file, replacing bytes that are not valid UTF-8 with U+FFFD.
/// A missing or unreadable file is an error, as with `read_to_string`.
/// The most of a diff a review prompt carries; past it the reviewer is told to read the files.
const REVIEW_DIFF_MAX: usize = 60_000;

/// The change a review checks, written into its prompt. A review step is read-only (Read,
/// Grep and Glob, no shell), so it cannot run `git diff` itself; on 2026-11-14 two reviews of
/// star #255 refused for that reason and one of #305 approved without seeing the change (s287).
pub(crate) fn review_diff_block(wt: &Path, base_ref: &str) -> String {
    let range = format!("{base_ref}...HEAD");
    let stat = git::run(wt, &["diff", "--stat", &range]);
    let diff = git::run(wt, &["diff", &range]);
    let (Ok(stat), Ok(diff)) = (stat, diff) else {
        return format!(
            "The change could not be read with `git diff {range}`; review the files the plan names, \
             and say in your summary that you could not see the diff."
        );
    };
    if diff.trim().is_empty() {
        return format!(
            "`git diff {range}` is empty: the branch changes nothing against the base."
        );
    }
    let (shown, note) = if diff.len() > REVIEW_DIFF_MAX {
        let mut end = REVIEW_DIFF_MAX;
        while !diff.is_char_boundary(end) {
            end -= 1;
        }
        (
            &diff[..end],
            format!(
                "\nThe diff is {} bytes; the first {end} follow. Read the files listed above for the rest.",
                diff.len()
            ),
        )
    } else {
        (diff.as_str(), String::new())
    };
    format!(
        "This step has no shell, so here is the change (`git diff {range}`):\n\n```\n{}\n```{note}\n\n```diff\n{}\n```",
        stat.trim_end(),
        shown.trim_end()
    )
}

pub fn read_lossy(path: &Path) -> std::io::Result<String> {
    Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned())
}

/// How much of the end of a log `read_tail_lossy` looks at.
pub const TAIL_WINDOW: u64 = 1 << 20;

/// The last `TAIL_WINDOW` bytes of a text file, read lossily. When the file is
/// longer, the partial first line is dropped.
pub fn read_tail_lossy(path: &Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let cut = len > TAIL_WINDOW;
    if cut {
        f.seek(SeekFrom::Start(len - TAIL_WINDOW))?;
    }
    let mut buf = Vec::new();
    f.take(TAIL_WINDOW).read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    if cut {
        if let Some(i) = text.find('\n') {
            return Ok(text[i + 1..].to_string());
        }
    }
    Ok(text.into_owned())
}

pub fn tail(text: &str, lines: usize) -> String {
    let v: Vec<&str> = text.lines().collect();
    v[v.len().saturating_sub(lines)..].join("\n")
}

/// The project's optional classifier: the task body on its stdin, and `clear`
/// on stdout means skip exploring. Anything else, or any failure, means explore.
/// Run `cmd` with `input` on stdin; its stdout if it succeeds within 30 s.
pub fn run_filter(cmd: &str, input: &str) -> Option<String> {
    run_filter_within(cmd, input, Duration::from_secs(30))
}

fn run_filter_within(cmd: &str, input: &str, limit: Duration) -> Option<String> {
    use std::io::{Read, Write};
    let mut child = mason_platform::shell::shell_command(cmd)
        .ok()?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Written on its own thread: a filter that never reads must not hold us before the timeout.
    if let Some(mut sin) = child.stdin.take() {
        let data = input.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = sin.write_all(&data);
        });
    }
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(mut so) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = so.read_to_string(&mut s);
            let _ = tx.send(s);
        });
    }
    let out = match rx.recv_timeout(limit) {
        Ok(s) => s,
        Err(_) => {
            let _ = child.kill();
            return None;
        }
    };
    child.wait().ok().filter(|s| s.success()).map(|_| out)
}

pub fn classify(cmd: &str, body: &str) -> bool {
    classify_within(cmd, body, Duration::from_secs(30))
}

fn classify_within(cmd: &str, body: &str, limit: Duration) -> bool {
    use std::io::{Read, Write};
    let Some(mut child) = mason_platform::shell::shell_command(cmd)
        .ok()
        .and_then(|mut c| {
            c.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        })
    else {
        return false;
    };
    // Written on its own thread: a filter that never reads must not hold us before the timeout.
    if let Some(mut sin) = child.stdin.take() {
        let data = body.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = sin.write_all(&data);
        });
    }
    let mut out = String::new();
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(mut so) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = so.read_to_string(&mut s);
            let _ = tx.send(s);
        });
    }
    match rx.recv_timeout(limit) {
        Ok(s) => out = s,
        Err(_) => {
            let _ = child.kill();
        }
    }
    let ok = child.wait().map(|s| s.success()).unwrap_or(false);
    ok && out.trim().eq_ignore_ascii_case("clear")
}

/// The `run_check` calls of one develop run: which are still going, and what this round's
/// checks used of the runners (#1284). A newer call supersedes the older ones: their queued
/// waits end and their runs are cancelled, so one task never holds units for two checks.
#[derive(Default)]
struct Calls {
    latest: std::sync::atomic::AtomicU64,
    /// Calls begun and not yet answered, by number, with their scope text.
    active: std::sync::Mutex<std::collections::BTreeMap<u64, String>>,
    /// Wall time (ms) that runs held a runner, by suite, over the round.
    used: std::sync::Mutex<std::collections::BTreeMap<String, u64>>,
    /// Runs this round's newer calls cancelled, to be told on the reply.
    cancelled: std::sync::Mutex<Vec<String>>,
    /// Where `used` is kept, so a restart does not lose the round's total.
    file: Option<PathBuf>,
}

/// The file of a develop run's runner time, in the task folder.
fn runner_time_file(dir: &Path, run: u64) -> PathBuf {
    dir.join(format!("runner-time-r{run}.kv"))
}

/// What a round's checks used of the runners, by suite, as saved (empty if none).
fn read_runner_time(dir: &Path, run: u64) -> std::collections::BTreeMap<String, u64> {
    std::fs::read_to_string(runner_time_file(dir, run))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once('\t')?;
            Some((k.to_string(), v.parse().ok()?))
        })
        .collect()
}

thread_local! {
    /// The call this thread is answering: its record and number.
    static MY_CALL: std::cell::RefCell<Option<(Arc<Calls>, u64)>> = const { std::cell::RefCell::new(None) };
}

/// Ends the call on drop: it is no longer active, and the thread is no one's call.
struct CallGuard(Arc<Calls>, u64);

impl Drop for CallGuard {
    fn drop(&mut self) {
        self.0
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.1);
        MY_CALL.with(|c| *c.borrow_mut() = None);
    }
}

impl Calls {
    /// A new call: it becomes the latest. Returns its guard and the older calls it supersedes.
    fn begin(self: &Arc<Self>, scope: String) -> (CallGuard, Vec<String>) {
        // Numbered across all runs: the live list knows a check by it (#3994).
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        self.latest
            .fetch_max(n, std::sync::atomic::Ordering::SeqCst);
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let older = active.values().cloned().collect();
        active.insert(n, scope);
        drop(active);
        MY_CALL.with(|c| *c.borrow_mut() = Some((self.clone(), n)));
        (CallGuard(self.clone(), n), older)
    }

    fn at(dir: &Path, run: u64) -> Calls {
        Calls {
            used: std::sync::Mutex::new(read_runner_time(dir, run)),
            file: Some(runner_time_file(dir, run)),
            ..Default::default()
        }
    }

    fn add_used(&self, suite: &str, ms: u64) {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        *used.entry(suite.to_string()).or_default() += ms;
        if let Some(f) = &self.file {
            let text: String = used.iter().map(|(k, v)| format!("{k}\t{v}\n")).collect();
            let _ = std::fs::write(f, text);
        }
    }

    fn used_total(&self) -> u64 {
        self.used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .sum()
    }
}

/// The number of the call this thread is answering (0: none).
fn call_now() -> u64 {
    MY_CALL.with(|c| c.borrow().as_ref().map_or(0, |(_, n)| *n))
}

/// Has a newer call than this thread's replaced it? Always `None` off a call's own thread.
fn superseded_now() -> Option<&'static str> {
    MY_CALL.with(|c| {
        c.borrow().as_ref().and_then(|(calls, n)| {
            (calls.latest.load(std::sync::atomic::Ordering::SeqCst) != *n)
                .then_some("superseded: a newer check of the same task replaced it")
        })
    })
}

/// "1.5 min" from milliseconds.
fn minutes(ms: u64) -> String {
    format!("{}.{} min", ms / 60_000, (ms % 60_000) / 6_000)
}

/// The runner time a check reply and the develop summary give: this check's and the round's,
/// with the per-suite split.
fn runner_line(this_ms: u64, round: &std::collections::BTreeMap<String, u64>) -> String {
    let total: u64 = round.values().sum();
    let split = round
        .iter()
        .map(|(k, v)| format!("{k} {}", minutes(*v)))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Runner time: this check {}; this round {} in all{}",
        minutes(this_ms),
        minutes(total),
        if split.is_empty() {
            String::new()
        } else {
            format!(" ({split})")
        }
    )
}

/// A `run_check` of one task that cancelled older ones says which.
fn cancelled_line(older: &[String], runs: &[String]) -> Option<String> {
    if older.is_empty() && runs.is_empty() {
        return None;
    }
    let mut parts = vec![];
    if !older.is_empty() {
        parts.push(format!(
            "your earlier check(s) still going ({})",
            older.join("; ")
        ));
    }
    if !runs.is_empty() {
        parts.push(format!("the run(s) {}", runs.join(", ")));
    }
    Some(format!(
        "Cancelled by this check, which replaces them: {}. Their units are freed. Wait for a \
         check's answer before starting another.",
        parts.join(" and ")
    ))
}

/// A `run_check` for the develop step: the only check is the project's tests.
struct TestChecks {
    cmd: Option<TestCommands>,
    wt: PathBuf,
    timeout: Duration,
    slots: CheckSlots,
    /// The step's deadline grows by the time the agent spent queued for a check.
    extra: mason_adapter_api::DeadlineExtra,
    id_prefix: String,
    log_dir: PathBuf,
    /// The test step's suites, when `run_check` runs those (some are bound to
    /// `development`); otherwise it runs the one command.
    suites: Option<DevSuites>,
    /// The test step with every suite it lists, bound to development or not: what a diagnostic
    /// `run_check` (`suite` and `tests`) names its suite from (#2074).
    diag: Option<DevSuites>,
    task: u64,
    run: u64,
    /// A develop step's project and base: before a check the base is folded in when that is
    /// safe (`basefold`). `None` for other steps.
    base_fold: Option<(ProjectId, String)>,
    /// The project's name, for the suites' recorded run times.
    project: String,
    /// What the project's `xcode_cache` adds to a check's environment (decision 1406); empty
    /// without the setting.
    xcode: Vec<(String, String)>,
    /// The known-red tests the last checks failed, and the base merges made for them while a
    /// check was queued (s525).
    reds: crate::fixsync::Reds,
    /// The tests that failed in the last full (or automatically narrowed) run, when it was red
    /// and named them. The next unscoped `run_check` re-runs only these and the changed crates
    /// (s523). `None` after a green run, so the one after that is the full run.
    last_red: std::sync::Mutex<Option<Vec<String>>>,
    /// The tests the check in hand failed, for its history entry.
    check_failing: std::sync::Mutex<Vec<String>>,
    /// The call in hand is the replay of one a restart cut off (#1051).
    replay: std::sync::atomic::AtomicBool,
    /// How many checks now run the cargo suite and `exit-scripts` side by side (#1609): the base is
    /// not merged in under them.
    splitting: std::sync::atomic::AtomicUsize,
    /// The calls in flight and the runner time of this round's checks (#1284).
    calls: Arc<Calls>,
    /// The suites the submit gate is running now (#1670); `None` outside a gate run.
    gating: std::sync::Mutex<Option<Vec<String>>>,
}

/// A command that runs `rerun` (the failing tests) and `dev` (the changed crates) one after the
/// other, and passes only when both do. Both always run, so one failure does not hide the other.
fn both_commands(rerun: &str, dev: &str) -> String {
    format!(
        "( {rerun} ); mason_a=$?; ( {dev} ); mason_b=$?; [ $mason_a -eq 0 ] && [ $mason_b -eq 0 ]"
    )
}

/// How often a check's wait is credited to the step's deadline. Not `sched::CREDIT_EVERY`
/// (30 s): the develop watchdog kills the agent at the deadline plus the credit, so a wait
/// credited only every 30 s is killed at the budget with nothing credited yet (#813).
const CHECK_CREDIT_EVERY: Duration = Duration::from_secs(1);

impl TestChecks {
    /// `wait`, a check queueing for its slots, with its time credited to the deadline (see
    /// [`credit_wait`]). While it waits the agent is idle, so when a known-red test the last
    /// check failed is fixed on the base, the base is merged in (s525). The poller has ended
    /// before this returns: a merge is never half done when the check runs.
    fn queued<T>(&self, wait: impl FnOnce() -> T) -> T {
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let poll = s.spawn(|| {
                let mut last = Instant::now();
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(50));
                    if last.elapsed() >= FIX_POLL && !done.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        last = Instant::now();
                        self.sync_fixed();
                    }
                }
            });
            let guard = SetOnDrop(&done);
            let out = credit_wait(&self.extra, CHECK_CREDIT_EVERY, wait);
            drop(guard);
            let _ = poll.join();
            out
        })
    }

    /// `run`, a check that may go to GitHub. When it does, the agent is idle for all of it: the
    /// wait for a pool unit, for a runner to pick the job up, and the run itself. The whole wait
    /// is credited to the deadline as it goes (so a restart keeps it), as GitHub time, apart
    /// from the slot queue (#799). The hard cap (twice the budget plus the credit) is unchanged.
    fn remote_credited<T>(
        &self,
        spec: &crate::hostedcheck::CheckSpec,
        run: impl FnOnce() -> T,
    ) -> T {
        if !crate::hostedcheck::goes_remote(&self.slots.d, spec) {
            return run();
        }
        let github = crate::hostedcheck::waits_on_github(&self.slots.d, spec);
        self.edit_check(|c, _| c.github = github);
        credit_remote_wait(&self.extra, CHECK_CREDIT_EVERY, run)
    }

    /// Merge the base into the worktree if a test the last check failed has left the ledger.
    fn sync_fixed(&self) {
        if self.splitting.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            return;
        }
        let Some((pid, base)) = &self.base_fold else {
            return;
        };
        if !self.reds.any() || self.held_back(*pid).is_some() {
            return;
        }
        let lock = self.slots.d.repo_lock(*pid);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let store = &self.slots.d.store;
        if let Some(fold) = self.reds.sync(&self.wt, base, &|scope| {
            crate::knownred::known_for(store, scope)
                .into_iter()
                .map(|k| k.test)
                .collect()
        }) {
            tracing::info!(
                task = self.task,
                run = self.run,
                ?fold,
                "run_check: base merged for a fixed test"
            );
        }
    }

    /// The base tip this task's branch must not take in because it does not build (#4346).
    fn held_back(&self, pid: ProjectId) -> Option<String> {
        let d = &self.slots.d;
        let p = d.project(pid)?;
        crate::base_verdict::held_back(d, p, TaskId(self.task))
    }

    /// How many times develop was merged into this worktree while checks ran: by the session's
    /// own sync (s525) and by the red-develop watch (#1023). A check that sees it change while
    /// it waited has a different tree from the one it started with.
    fn merges(&self) -> u64 {
        self.reds.merges() + self.slots.d.store.red_folds(self.task).unwrap_or(0)
    }

    /// Remember which known-red tests the run `id` of `scope` failed, from its whole log.
    fn remember_red(&self, scope: &str, id: &str) {
        let text = read_whole_log(&self.log_dir.join(format!("{id}.log"))).unwrap_or_default();
        // The tests that are not known red: if several tasks fail one, develop may be red
        // (#1023), and if it is fixed these tasks are told.
        if self.base_fold.is_some() {
            let store = &self.slots.d.store;
            let known = crate::knownred::known_for(store, scope);
            let (new, _) = crate::knownred::split(&crate::rerun::failing_names(&text), &known);
            let _ = store.put_red_sightings(self.task, scope, &new, crate::daemon::now_ms());
        }
        let known: Vec<String> = crate::knownred::known_for(&self.slots.d.store, scope)
            .into_iter()
            .map(|k| k.test)
            .collect();
        self.reds
            .saw(scope, &crate::rerun::failing_names(&text), &known);
    }

    /// Move the check in hand to `p`.
    fn phase(&self, p: mason_core::checks::CheckPhase) {
        self.edit_check(|c, now| c.enter(p, now));
    }

    fn edit_check(&self, f: impl FnOnce(&mut mason_core::checks::CheckEntry, u64)) {
        // A newer check's entry is not this call's to change (#3994).
        if superseded_now().is_some() {
            return;
        }
        let open = *self.slots.check.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = open {
            self.slots.d.check_edit(StepRunId(self.run), i, f);
        }
    }

    /// Where the live counts of the check in hand go.
    fn check_progress(
        &self,
        name: &str,
        suite: Option<mason_testing::Suite>,
        gen: u64,
    ) -> Option<crate::hostedcheck::CheckProgress> {
        self.check_progress_of(name, suite, gen, None)
    }

    /// Where the count of a check's build goes: `usual` names the suite whose past builds give
    /// the usual size.
    fn build_progress(&self, usual: &str) -> Option<crate::hostedcheck::CheckProgress> {
        self.check_progress_of(
            mason_core::buildcount::CHECK_SUB,
            None,
            0,
            Some(usual.to_string()),
        )
    }

    fn check_progress_of(
        &self,
        name: &str,
        suite: Option<mason_testing::Suite>,
        gen: u64,
        build: Option<String>,
    ) -> Option<crate::hostedcheck::CheckProgress> {
        if superseded_now().is_some() {
            return None;
        }
        let check = (*self.slots.check.lock().unwrap_or_else(|e| e.into_inner()))?;
        Some(crate::hostedcheck::CheckProgress {
            run: StepRunId(self.run),
            check,
            name: name.to_string(),
            suite,
            watch: (gen != 0).then(|| (self.slots.watch.clone(), gen)),
            build,
        })
    }

    /// How long a build or run of `suite` is expected to take at most, from the test step's
    /// recorded times (s422). A check's build is incremental, so this errs long.
    fn estimate(&self, suite: &str, phase: &str) -> Option<u64> {
        self.slots
            .d
            .store
            .suite_estimate(&self.project, suite, phase)
            .ok()
            .flatten()
    }
}

/// Which suites one pass of `run_suites` owns.
#[derive(Clone, Copy, PartialEq)]
enum Which {
    /// All of them, one after the other.
    All,
    /// The ones that are not `exit-scripts`, beside it (#1609).
    Cargo,
    /// `exit-scripts`, beside the cargo suite.
    Exit,
    /// `exit-scripts` run again after the cargo suite, for the scripts that run left unanswered.
    Again,
    /// Everything but the quick suites that run in lanes of their own, one after the other.
    Heavy,
    /// One lane of the quick suites (no build, neither the cargo suite nor `exit-scripts`): lane
    /// `.0` of `.1` takes every `.1`-th of them. The lanes run at the same time (#3154).
    Lint(usize, usize),
}

/// How many of a check's runs, in lanes of their own, may be out at once until the per-task
/// runner share exists (#3122).
const CHECK_LANES: usize = 4;

/// The quick suites of a develop check that go to GitHub share one runner (#3266): the first lane
/// to reach one runs them all as one bundle and leaves each member's outcome here, with the command
/// it was bundled under (a member whose command changed since runs on its own).
#[derive(Default)]
struct BundleState {
    tried: bool,
    got: std::collections::BTreeMap<
        String,
        (String, Result<crate::hostedcheck::CheckOutcome, String>),
    >,
}

/// What one pass of `run_suites` found.
#[derive(Default)]
struct PartOut {
    /// The check ends with this answer (superseded, cancelled, skipped).
    early: Option<CheckRun>,
    /// Develop was folded in: the check is made again on the new tree.
    restart: bool,
    lines: Vec<String>,
    failed: bool,
    failing: Vec<String>,
    narrowed: Vec<String>,
    auto_narrowed: bool,
    any: bool,
    greens: crate::greenreuse::Greens,
    ran_builds: Vec<String>,
    ran_tests: Vec<String>,
    cargo_ran: bool,
    cargo_passed: Vec<String>,
    /// The `exit-scripts` run that went beside the cargo suite was not answered by it: it runs
    /// again after.
    again: Option<String>,
}

/// What the cargo suite ended with, for the `exit-scripts` run beside it: whether it covered the
/// scripts' cargo tests, and the cargo-only scripts whose tests passed.
#[derive(Default)]
struct CargoGate {
    done: std::sync::Mutex<Option<(bool, Vec<String>)>>,
    cv: std::sync::Condvar,
}

impl CargoGate {
    /// The first answer stays.
    fn publish(&self, ran: bool, passed: Vec<String>) {
        let mut d = self.done.lock().unwrap_or_else(|e| e.into_inner());
        if d.is_none() {
            *d = Some((ran, passed));
        }
        self.cv.notify_all();
    }

    fn wait(&self) -> (bool, Vec<String>) {
        let mut d = self.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(v) = d.as_ref() {
                return v.clone();
            }
            d = self.cv.wait(d).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Opens the gate with "not covered" if the cargo part ends without an answer (a panic).
struct GateGuard<'a>(&'a CargoGate);

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        self.0.publish(false, vec![]);
    }
}

/// What `run_check` needs to pick suites: the test step, and where the base is.
struct DevSuites {
    step: mason_definition::Step,
    base_ref: String,
}

impl DevSuites {
    fn of(def: &mason_definition::Definition, base_ref: String) -> Option<DevSuites> {
        let step = def.steps.iter().find(|s| s.kind == StepType::Test)?;
        let any = def
            .testing
            .bound(mason_testing::When::Development)
            .iter()
            .any(|s| step.suites.contains(&s.name));
        (!step.suites.is_empty() && any).then(|| DevSuites {
            step: step.clone(),
            base_ref,
        })
    }
}

impl DevSuites {
    /// The test step whatever the bindings, for a diagnostic run. `None` without suites.
    fn of_step(def: &mason_definition::Definition, base_ref: String) -> Option<DevSuites> {
        let step = def.steps.iter().find(|s| s.kind == StepType::Test)?;
        (!step.suites.is_empty()).then(|| DevSuites {
            step: step.clone(),
            base_ref,
        })
    }
}

/// The `kind` a diagnostic run (`run_check` with `suite`) goes through `run_suites_as` under.
const DIAG_KIND: &str = "diagnostic";

/// The definition and step view of one diagnostic run: only `suite` runs, at a level of its own
/// bound to development, so the test step's own bindings and selection are never touched. The
/// impact map still has its say, so a path the suite does not read is not run (`Err` names the
/// valid suites when `suite` is not one of the step's, or cannot take filters).
fn diag_view(
    def: &mason_definition::Definition,
    dev: &DevSuites,
    suite: &str,
) -> Result<(Arc<mason_definition::Definition>, DevSuites), String> {
    const LEVEL: &str = "run-check-diagnostic";
    let valid = || dev.step.suites.join(", ");
    if !dev.step.suites.iter().any(|n| n == suite) {
        return Err(format!(
            "no suite {suite:?} in this project's test step. Valid suites: {}.",
            valid()
        ));
    }
    let mut def = def.clone();
    let Some(s) = def.testing.suites.iter_mut().find(|s| s.name == suite) else {
        return Err(format!(
            "no suite {suite:?} in this project's test step. Valid suites: {}.",
            valid()
        ));
    };
    if s.rerun.is_none() {
        return Err(format!(
            "suite {suite:?} has no way to run named tests (no `rerun`), so it cannot run as a \
             diagnostic; a diagnostic run is never a whole suite."
        ));
    }
    s.level = LEVEL.into();
    def.testing.bindings.push(mason_testing::Binding {
        level: LEVEL.into(),
        when: [mason_testing::When::Development].into_iter().collect(),
    });
    let mut step = dev.step.clone();
    step.suites = vec![suite.to_string()];
    Ok((
        Arc::new(def),
        DevSuites {
            step,
            base_ref: dev.base_ref.clone(),
        },
    ))
}

/// The `run_check` names that run the suites bound to them by `check` (the project's own
/// mapping), beside `tests`, the one full check.
const CHECK_NAMES: &[&str] = mason_testing::CHECK_KINDS;

/// The definition and suites list a `build` or `unit` check runs over: only the suites whose
/// `check` key is `kind`, bound to development under a level of their own, so the impact map
/// picks among them and nothing else runs. `None` when the project declares no such suite (the
/// name is then not known to it, as before).
fn check_view(
    def: &mason_definition::Definition,
    dev: &DevSuites,
    kind: &str,
) -> Option<(Arc<mason_definition::Definition>, DevSuites)> {
    const LEVEL: &str = "run-check-active";
    let mut def = def.clone();
    let mut names = vec![];
    for s in def.testing.suites.iter_mut() {
        if s.check.as_deref() == Some(kind) {
            s.level = LEVEL.into();
            names.push(s.name.clone());
        }
    }
    if names.is_empty() {
        return None;
    }
    def.testing.bindings.push(mason_testing::Binding {
        level: LEVEL.into(),
        when: [mason_testing::When::Development].into_iter().collect(),
    });
    let mut step = dev.step.clone();
    step.suites = names;
    Some((
        Arc::new(def),
        DevSuites {
            step,
            base_ref: dev.base_ref.clone(),
        },
    ))
}

/// The name the submit gate asks `TestChecks` for. Not one the agent can ask: `run_check`
/// names are `tests`, the project's check kinds and its CI jobs.
const GATE_CHECK: &str = "submit-gate";

/// The suites the submit gate runs (#1670): exactly the ones the develop step's
/// `submit_gate_suites` names. When it names none: `fmt`, `clippy` and every suite whose `check`
/// key is `build` or `unit`.
fn gate_suites(def: &mason_definition::Definition, step: &mason_definition::Step) -> Vec<String> {
    let listed = &step.submit_gate_suites;
    def.testing
        .suites
        .iter()
        .filter(|s| {
            if listed.is_empty() {
                matches!(s.name.as_str(), "fmt" | "clippy")
                    || matches!(s.check.as_deref(), Some("build" | "unit"))
            } else {
                listed.contains(&s.name)
            }
        })
        .map(|s| s.name.clone())
        .collect()
}

/// The suites this session's submit is checked with (#1670), none when the gate is off: only a
/// first develop attempt's submit is checked, and only on a step with `submit_gate = true`.
fn session_gate(c: &Ctx, kind: StepKind, review_task: bool) -> Vec<String> {
    let on =
        kind == StepKind::Develop && !review_task && !c.alt && c.step.submit_gate == Some(true);
    if on {
        gate_suites(&c.def, &c.step)
    } else {
        vec![]
    }
}

/// The suites the gate runs among `names`, as a view: the test step's own, and the project's
/// `build` and `unit` check suites (#2237; their level is bound to nothing, so the view binds them
/// to development under a level of their own, as `check_view` does). `None` when it has none.
fn gate_view(
    def: &Arc<mason_definition::Definition>,
    dev: &DevSuites,
    names: &[String],
) -> Option<(Arc<mason_definition::Definition>, DevSuites)> {
    const LEVEL: &str = "run-check-gate";
    let mut suites: Vec<String> = dev
        .step
        .suites
        .iter()
        .filter(|s| names.contains(s))
        .cloned()
        .collect();
    let mut def = def.as_ref().clone();
    let mut bound = false;
    for s in def.testing.suites.iter_mut() {
        if matches!(s.check.as_deref(), Some("build" | "unit"))
            && names.contains(&s.name)
            && !suites.contains(&s.name)
        {
            s.level = LEVEL.into();
            suites.push(s.name.clone());
            bound = true;
        }
    }
    if suites.is_empty() {
        return None;
    }
    if bound {
        def.testing.bindings.push(mason_testing::Binding {
            level: LEVEL.into(),
            when: [mason_testing::When::Development].into_iter().collect(),
        });
    }
    let mut step = dev.step.clone();
    step.suites = suites;
    Some((
        Arc::new(def),
        DevSuites {
            step,
            base_ref: dev.base_ref.clone(),
        },
    ))
}

/// What the submit gate decided about a submitted change.
#[derive(Debug, PartialEq, Eq)]
enum GateVerdict {
    /// Green, or nothing to run, or the run was cut off by the environment: let the submit through.
    Pass,
    /// Red: the note for the agent.
    Red(String),
}

/// The submit gate's settings and what it needs to run, for one develop run.
struct SubmitGate {
    checks: Arc<TestChecks>,
    suites: Vec<String>,
    /// Gate reds after which the next submit goes through.
    max_reds: u32,
    reds: std::sync::atomic::AtomicU32,
    /// Where the gate keeps the note of its last red, for the task page.
    note_file: PathBuf,
}

/// The gate reds after which a submit goes through (`submit_gate_reds`, 3 when unset).
fn gate_max_reds(step: &mason_definition::Step) -> u32 {
    step.submit_gate_reds.unwrap_or(3)
}

/// The note a red gate sends back with the refusal.
fn gate_refusal(note: &str, n: u32, max: u32) -> String {
    format!(
        "submit_change was not accepted: the daemon checked your change at the submit gate and          it is red (gate red {n} of {max}). Fix this and call submit_change again. After {max}          reds the next submit goes through and the test step decides.\n{note}"
    )
}

impl SubmitGate {
    /// Check the change as the test step would, by its fast legs. Red returns the check's note
    /// (verdict, failing names, log path, tail); an unanswered or cut-off check passes.
    fn check(&self) -> GateVerdict {
        *self.checks.gating.lock().unwrap_or_else(|e| e.into_inner()) = Some(self.suites.clone());
        let r = self.checks.run_scoped(GATE_CHECK, &CheckScope::default());
        *self.checks.gating.lock().unwrap_or_else(|e| e.into_inner()) = None;
        match r {
            CheckRun::Done {
                passed: false,
                summary,
            } if summary != STEP_OVER => GateVerdict::Red(summary),
            _ => GateVerdict::Pass,
        }
    }

    /// The problems that make `submit_change` fail, or none to let it through.
    fn problems(&self) -> Vec<String> {
        let seen = self.reds.load(std::sync::atomic::Ordering::SeqCst);
        if seen >= self.max_reds {
            tracing::info!(
                task = self.checks.task,
                reds = seen,
                "submit gate: {} reds, the submit goes through",
                seen
            );
            return vec![];
        }
        match self.check() {
            GateVerdict::Pass => vec![],
            GateVerdict::Red(note) => {
                let n = self.reds.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let _ = std::fs::write(&self.note_file, &note);
                vec![gate_refusal(&note, n, self.max_reds)]
            }
        }
    }
}

/// A `rerun` template filled with the filters of a `tests` call. `--exact` stays only when each
/// is a full test path (#3846): with it a bare name or a `module::` prefix runs no test.
fn named_command(template: &str, filters: &[String], wt: &Path) -> String {
    let mut template = template.to_string();
    let mut filters = filters.to_vec();
    if template.contains("--exact ") {
        let u = crate::filtercheck::universe(wt);
        let (exact, names) = crate::filtercheck::for_exact(&filters, &u);
        if !exact {
            template = template.replace("--exact ", "");
        }
        filters = names;
    }
    let words: Vec<String> = filters.iter().map(|n| shell_word(n)).collect();
    template.replace("{tests}", &words.join(" "))
}

/// Wrap `inner` so a `submit_change` that passes it is also checked by the daemon (#1670).
fn submit_gated(inner: Validator, gate: SubmitGate) -> Validator {
    Box::new(move |tool, args| {
        inner(tool, args)?;
        if tool != "submit_change" {
            return Ok(());
        }
        let p = gate.problems();
        if p.is_empty() {
            Ok(())
        } else {
            Err(p)
        }
    })
}

impl TestChecks {
    /// `run_check` on a suites step: the suites bound to `development` that the impact map
    /// selects for the worktree's changes, each after its own build, reported one by one.
    /// `light`: the task's testing is skipped (a fast track, #812). The suites that the change
    /// selects are built, and only the tests the change adds run, by name; nothing else does.
    fn run_suites(&self, dev: &DevSuites, scope: &CheckScope, light: bool) -> CheckRun {
        self.run_suites_as(dev, scope, light, None)
    }

    /// [`Self::run_suites`] for a `run_check` name: `kind` is `build` or `unit`, and then only the
    /// suites whose `check` key names it run, each narrowed to the change, on the small lane. No
    /// other suite runs, and the check keeps no green and no red list for the `tests` check.
    fn run_suites_as(
        &self,
        dev_in: &DevSuites,
        scope: &CheckScope,
        light: bool,
        kind: Option<&str>,
    ) -> CheckRun {
        use std::collections::BTreeMap;
        let over = || CheckRun::Done {
            passed: false,
            summary: STEP_OVER.into(),
        };
        // The run of the early-red watch this call is (#1610); the stop hooks below end it with it.
        let gen = self.slots.watch.current();
        let def = self.slots.def.clone();
        // The submit gate (#1670) runs a few of the test step's suites as an unscoped check does,
        // but starts each from nothing and records its green under its own name.
        let gate_names: Option<Vec<String>> = self
            .gating
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let gating = gate_names.is_some();
        // The `tests` filters are looked up in the worktree before anything queues (#2357): a
        // filter that names no test is answered now, not after a build and a lint.
        if kind.is_none() && !gating && scope.suite.is_none() && !scope.tests.is_empty() {
            let u = crate::filtercheck::universe(&self.wt);
            let mut r = crate::filtercheck::resolve(&scope.tests, &u);
            // A tree with no test the scan can see (a fixture, another language): the names
            // are unknown, not wrong, so they run as before.
            if u.tests.is_empty() {
                let names: Vec<String> = r.unknown.drain(..).map(|(f, _)| f).collect();
                r.cargo.extend(names);
            }
            if !r.exits.is_empty() || !r.unknown.is_empty() {
                let words = r.dropped_text();
                if r.nothing_to_run() {
                    return CheckRun::Done {
                        passed: false,
                        summary: format!(
                            "NOT GREEN: no filter in `tests` names a test, so nothing was queued \
                             or built.\n{words}\nName a test that exists, or call run_check \
                             without `tests`."
                        ),
                    };
                }
                let kept = CheckScope {
                    tests: r.cargo.clone(),
                    ..scope.clone()
                };
                let n = crate::filtercheck::count_matching(&r.cargo, &u);
                let mut out = self.run_suites_as(dev_in, &kept, light, kind);
                let note = format!(
                    "Dropped before queueing (the rest ran, matching {n} known test(s)):\n{words}\n"
                );
                match &mut out {
                    CheckRun::Done { summary, .. } | CheckRun::Running { summary } => {
                        *summary = format!("{note}{summary}");
                    }
                    _ => {}
                }
                return out;
            }
        }
        let (def, dev_own) = match (kind, &gate_names) {
            (Some(DIAG_KIND), _) => {
                match scope.suite.as_deref().map(|n| diag_view(&def, dev_in, n)) {
                    Some(Ok((d, v))) => (d, Some(v)),
                    Some(Err(why)) => {
                        return CheckRun::Done {
                            passed: false,
                            summary: format!("Diagnostic run refused: {why}"),
                        }
                    }
                    None => return CheckRun::Unknown,
                }
            }
            (Some(k), _) => match check_view(&def, dev_in, k) {
                Some((d, v)) => (d, Some(v)),
                None => return CheckRun::Unknown,
            },
            (None, Some(names)) => match gate_view(&def, dev_in, names) {
                Some((d, v)) => (d, Some(v)),
                None => return CheckRun::Unknown,
            },
            (None, None) => (def, None),
        };
        let dev = dev_own.as_ref().unwrap_or(dev_in);
        let light = light && kind.is_none();
        // A diagnostic run is asked for by name: the impact map does not choose it away.
        let diag = kind == Some(DIAG_KIND);
        // An agent's plain `run_check`: never the submit gate, a `build`/`unit` kind or a
        // diagnostic run. It runs the impact pick of the diff on one runner (#3127).
        let develop_check = kind.is_none() && !gating;
        let paths = if diag {
            None
        } else {
            crate::suites::worktree_paths(&self.wt, &dev.base_ref)
        };
        let caps = self
            .slots
            .d
            .project_id_by_name(&self.project)
            .and_then(|id| self.slots.d.project(id))
            .map(|project| self.slots.d.caps_for(project));
        let impact = match &caps {
            Some(caps) if !gating => crate::definition_selection::Impact::worktree(
                &self.wt,
                paths.clone(),
                &dev.base_ref,
                caps,
            ),
            _ => crate::definition_selection::Impact::paths(paths.clone()),
        };
        let sels = crate::suites::plan_impact(
            &def,
            &dev.step,
            &impact,
            mason_testing::When::Development,
            false,
        );
        let delta_impact = |paths: Vec<String>, from: &str, now: &str| match &caps {
            Some(caps) => {
                crate::definition_selection::Impact::between(&self.wt, Some(paths), from, now, caps)
            }
            None => crate::definition_selection::Impact::paths(Some(paths)),
        };
        let branch_paths = paths;
        let paths = branch_paths.as_ref().map(|p| impact.coverage_paths(p));
        let added: Option<crate::newtests::Added> = light
            .then(|| crate::newtests::in_worktree(&self.wt, &dev.base_ref).unwrap_or_default());
        // After a red full run, an unscoped check re-runs the failures and the changed crates.
        let red = self
            .last_red
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .filter(|r| {
                kind.is_none()
                    && !gating
                    && !light
                    && !r.is_empty()
                    && scope.is_empty()
                    && !scope.full
            });
        let tracks = kind.is_none() && !gating && !light && (scope.is_empty() || scope.full);
        // An unscoped check runs what the change affects, not the whole workspace: on
        // 2026-11-18, 87 of 111 develop checks ran every test binary (about 15 minutes each,
        // docs-only changes too) and the queue for the test slots was hours long. `full: true`
        // runs everything; the test step and the landing batch always do.
        let orig_scope = scope;
        // What a suite's last green carries (#1283): an unscoped, `changed` or full check keeps
        // the task's greens; a scoped one (named tests, packages) neither reads nor moves them.
        let use_greens =
            kind.is_none() && !light && scope.tests.is_empty() && scope.packages.is_empty();
        let apply_delta = use_greens && !scope.full;
        let mut greens = if use_greens {
            crate::greenreuse::load(&self.log_dir)
        } else {
            Default::default()
        };
        // The gate proves its suites itself: a green an agent's check left does not stand for it.
        for name in gate_names.iter().flatten() {
            greens.remove(name);
        }
        let now_tree = use_greens
            .then(|| crate::greenreuse::worktree_tree(&self.wt))
            .flatten();
        let greens_before = greens.clone();
        let by_default =
            (kind.is_some() || !light) && red.is_none() && scope.is_empty() && !scope.full;
        let defaulted = CheckScope {
            changed: true,
            ..scope.clone()
        };
        // What `full: true` means for the cargo suite in a develop check: what the change affects.
        let narrowed_scope = CheckScope {
            changed: true,
            full: false,
            ..scope.clone()
        };
        let scope: &CheckScope = if by_default { &defaulted } else { scope };
        let project_test = self.cmd.as_ref().map(|c| c.test.as_str());
        // The tree is read when a spec is made: a merge while a check waited changes it.
        let spec = |prefix: String, cmd: &str, uses: &BTreeMap<String, u32>, limit: Duration| {
            crate::hostedcheck::CheckSpec {
                id_prefix: prefix,
                log_dir: self.log_dir.clone(),
                cmd: cmd.to_string(),
                build: None,
                cwd: self.wt.clone(),
                // MASON_TASK_CACHE: a runner that keeps its passes between checks of the same
                // tree (the exit-scripts runner) finds them here; a landing check has no task
                // and gets none. MASON_EXIT_CACHE=1 lets the exit-scripts runner use it: only an
                // agent's check sets it, so a test step's verdict never counts cached passes.
                env: [
                    ("MASON_HELD".to_string(), held_text(uses)),
                    (
                        "MASON_TASK_CACHE".to_string(),
                        crate::taskcache::own_dir(&self.slots.d, self.task),
                    ),
                    ("MASON_EXIT_CACHE".to_string(), "1".to_string()),
                ]
                .into_iter()
                .chain(self.xcode.clone())
                .collect(),
                limit,
                tree: crate::hostedcheck::tree_key(&self.wt),
                holds: uses.clone(),
                label: format!("#{} check", self.task),
                stop: Some(self.slots.run_over(gen)),
                place: None,
                global: false,
                // The submit gate and the test step decide by a run of their own.
                reuse_delivered: !scope.fresh && !gating,
            }
        };
        let exit_runs = sels
            .iter()
            .any(|s| s.selected && crate::suites::runs_changed_exit_scripts(&s.suite));
        // A develop check runs only the exit scripts of its own change and those that were red for
        // the task (decision 1709); the coverage selection is the test step's and the landing
        // batch's. Decided here, in the code that runs an agent's `run_check`, and put on the
        // suite's command below: the test step never comes through here. `full: true` asks for
        // the wider run and keeps it. `None`: not a check of that kind, or the branch's files are
        // not known, and the suite keeps its own selection.
        let check_exits: Option<crate::exitcov::Selection> =
            (exit_runs && kind.is_none() && !light && !orig_scope.full)
                .then(|| {
                    paths.as_ref().map(|b| {
                        let (own, red) =
                            crate::greenreuse::exit_scripts_for_check(&self.wt, b, &self.log_dir);
                        crate::exitcov::check_selection(&own, &red)
                    })
                })
                .flatten();
        // The quick suites a check can request beside the rest: selected, no build of their own
        // to share, neither the cargo suite nor the exit scripts. Each has its place among them.
        let lint_pos: Vec<Option<usize>> = {
            let mut n = 0;
            sels.iter()
                .map(|s| {
                    let lint = s.selected
                        && s.suite.build.is_none()
                        && s.suite.name != crate::suites::CARGO_SUITE
                        && !crate::suites::runs_changed_exit_scripts(&s.suite);
                    lint.then(|| {
                        n += 1;
                        n - 1
                    })
                })
                .collect()
        };
        let lint_n = lint_pos.iter().flatten().count();
        let bundle_state: std::sync::Mutex<BundleState> =
            std::sync::Mutex::new(BundleState::default());
        // One pass over the suites a part owns: all of them, or the cargo side or the exit side
        // when `run_check` runs the two at the same time (#1609).
        let part = |which: Which,
                    beside: bool,
                    record: bool,
                    init: (bool, Vec<String>),
                    gate: Option<&CargoGate>|
         -> PartOut {
            let mut lines: Vec<String> = vec![];
            let mut failed = false;
            let mut built: Vec<(String, bool)> = vec![];
            let mut any = false;
            let mut ran_builds: Vec<String> = vec![];
            let mut ran_tests: Vec<String> = vec![];
            let mut touched: BTreeMap<(bool, String), Result<crate::scope::Narrow, String>> =
                BTreeMap::new();
            let mut narrowed: Vec<String> = vec![];
            let mut failing: Vec<String> = vec![];
            let mut auto_narrowed = false;
            let mut greens = greens_before.clone();
            let mut again: Option<String> = None;
            // Set once the cargo suite has run in this check: the exit scripts after it leave out
            // their own cargo-test parts (#1291). Not for a run of named tests only, nor a fast
            // track: neither runs what those parts would.
            let (mut cargo_ran, mut cargo_passed) = init;
            for (si, sel) in sels.iter().enumerate() {
                let is_exit = crate::suites::runs_changed_exit_scripts(&sel.suite);
                let lint = lint_pos.get(si).copied().flatten();
                let owns = match which {
                    Which::All => true,
                    Which::Cargo => !is_exit && lint.is_none(),
                    Which::Heavy => lint.is_none(),
                    Which::Lint(lane, lanes) => lint.is_some_and(|p| p % lanes == lane),
                    Which::Exit => is_exit,
                    Which::Again => is_exit && sel.selected,
                };
                if !owns {
                    continue;
                }

                if !sel.selected {
                    lines.push(format!("{}: not run, {}", sel.suite.name, sel.why));
                    continue;
                }
                // A newer call replaced this one: it starts no more suites (#1284).
                if superseded_now().is_some() {
                    return PartOut {
                        early: Some(over()),
                        cargo_ran,
                        cargo_passed,
                        ..PartOut::default()
                    };
                }
                // Ended early by the agent: no further suite starts (#1610).
                if let Some(r) = self.ended_early(gen) {
                    return PartOut {
                        early: Some(r),
                        cargo_ran,
                        cargo_passed,
                        ..PartOut::default()
                    };
                }
                any = true;
                let name = sel.suite.name.clone();
                let mut suite = match crate::suites::with_project_test(&sel.suite, project_test) {
                    Ok(s) => s,
                    Err(why) => {
                        failed = true;
                        lines.push(format!("{name}: FAILED, {why}"));
                        continue;
                    }
                };
                // The suite's last green (#1283): what changed since its tree, and what failed since.
                let green = greens.get(&name).cloned();
                let delta: Option<Vec<String>> =
                    match (apply_delta, &green, &now_tree, &branch_paths) {
                        (true, Some(g), Some(now), Some(branch)) => {
                            crate::greenreuse::changed_since(&self.wt, &g.tree, now, branch)
                        }
                        _ => None,
                    };
                let exit_suite = crate::suites::runs_changed_exit_scripts(&suite);
                // The exit suite of a check has a short list of its own and keeps no green: a green
                // of a few scripts must not stand for the suite (1709).
                let whole = sel.whole
                    && orig_scope.tests.is_empty()
                    && orig_scope.packages.is_empty()
                    && kind.is_none()
                    && !light
                    && crate::checkscope::may_run_whole(&name, develop_check);
                if whole {
                    lines.push(sel.why.clone());
                }
                let check_mine: Option<&crate::exitcov::Selection> =
                    check_exits.as_ref().filter(|_| exit_suite && !whole);
                if check_mine.is_some() {
                    greens.remove(&name);
                }
                let from_green = green
                    .clone()
                    .filter(|_| !whole && delta.is_some() && check_mine.is_none());
                if let Some(sel) = check_mine {
                    lines.push(crate::exitcov::check_words(sel));
                    if sel.picked.is_empty() {
                        continue;
                    }
                }
                // Where the check has no short list of its own (full, fast track, a kind, unknown
                // branch files) the suite keeps the runner's selection; the same selection is made
                // here first, so an empty one is not dispatched and a short one gets only the
                // shards it needs (decision 2753). A decision error keeps the old behaviour.
                let mut coord_exits: Option<Vec<String>> = None;
                if exit_suite
                    && check_exits.is_none()
                    && !suite.command.starts_with("MASON_EXIT_ONLY=")
                {
                    let map = crate::exitcov::load_fresh(crate::exitcov::now_secs());
                    if let Ok(csel) =
                        crate::exitcov::decide_local(&self.wt, &dev.base_ref, map.as_ref())
                    {
                        match exit_check_plan(&csel) {
                            ExitCheckPlan::Skip => {
                                lines.push(format!("{name}: {EXIT_NO_SCRIPT}"));
                                continue;
                            }
                            ExitCheckPlan::Run(v) if !whole && !light => coord_exits = Some(v),
                            _ => {}
                        }
                    }
                }
                let mut exit_handled = false;
                let exit_picked: Option<Vec<String>> = check_mine
                    .map(|s| s.picked.keys().cloned().collect())
                    .or(coord_exits);
                if let (Some(g), Some(d), Some(now)) = (&from_green, &delta, &now_tree) {
                    let impact = delta_impact(d.clone(), &g.tree, now);
                    let selected = crate::suites::plan_impact(
                        &def,
                        &dev.step,
                        &impact,
                        mason_testing::When::Development,
                        false,
                    )
                    .iter()
                    .any(|s| s.suite.name == name && s.selected);
                    // The exit suite of a check has no green (above), so it has no scripts of
                    // its own to weigh here.
                    let carry = crate::greenreuse::plan(selected, &g.failed, false)
                        == crate::greenreuse::Plan::Carry;
                    if carry {
                        lines.push(crate::greenreuse::carried_line(
                            &name,
                            g,
                            &format!("{} file(s) changed since, none selects it", d.len()),
                        ));
                        if let (Some(now), Some(m)) = (&now_tree, greens.get_mut(&name)) {
                            m.tree = now.clone();
                        }
                        continue;
                    }
                    lines.push(format!(
                        "{name}: green since {} carried; this ran what {} file(s) changed since                          it select{}",
                        g.from,
                        d.len(),
                        if g.failed.is_empty() {
                            String::new()
                        } else {
                            format!(", and {} that failed since", g.failed.len())
                        }
                    ));
                }
                // Only the paths this suite may read narrow it; the rest go to other suites.
                let kept: Option<Vec<String>> = delta
                    .as_ref()
                    .or(paths.as_ref())
                    .map(|p| crate::suites::split_for_suite(&def, &sel.suite, p).0);
                // With a green, the failed names since it are what the suite re-runs; without one,
                // the last red run's.
                let red: Option<Vec<String>> = match &from_green {
                    Some(g) => (!g.failed.is_empty()).then(|| g.failed.clone()),
                    None => red.clone(),
                };
                let scope: &CheckScope = if from_green.is_some()
                    && red.is_none()
                    && orig_scope.is_empty()
                    && !orig_scope.full
                {
                    &defaulted
                } else if from_green.is_some() {
                    orig_scope
                } else {
                    scope
                };
                let scope: &CheckScope =
                    if scope.full && !crate::checkscope::may_run_whole(&name, develop_check) {
                        &narrowed_scope
                    } else {
                        scope
                    };
                let limit = suite.timeout.unwrap_or(self.timeout).min(self.timeout);
                // The one function that decides where runs go (#698) is asked for this suite.
                // A run beside the cargo suite starts with its answer still to come: the cargo-only
                // scripts are deferred to that run (#1582).
                // A cargo run beside answers for the scripts' own cargo lines only when it is the
                // whole suite: one that narrows (it has a dev command and the scope is not full)
                // does not (#2374).
                let cargo_beside_whole = orig_scope.full
                    || sels
                        .iter()
                        .find(|s| s.suite.name == crate::suites::CARGO_SUITE)
                        .is_none_or(|s| s.suite.dev_command.is_none());
                let tests_ran = cargo_ran || (beside && is_exit && cargo_beside_whole);
                let defers = beside && is_exit;
                let passed_here = cargo_passed.join(" ");
                // With a check's own short list, the cargo suite's cargo-only extras are for those
                // scripts, and for none when the check has no script to run (1709).
                let feeds_scripts = !light
                    && exit_runs
                    && name == crate::suites::CARGO_SUITE
                    && check_exits.as_ref().is_none_or(|c| !c.picked.is_empty());
                let placed = |mut s: crate::hostedcheck::CheckSpec,
                              suite: &mason_testing::Suite| {
                    // Under a skip the check is the only run of the added scripts: a script too
                    // slow for it stays a failure.
                    if !light && crate::suites::runs_changed_exit_scripts(suite) {
                        s.env
                            .push((crate::suites::EXIT_IN_CHECK_ENV.into(), "1".into()));
                        if tests_ran {
                            s.env
                                .push((crate::suites::TESTS_ALREADY_RAN_ENV.into(), "1".into()));
                            if !passed_here.is_empty() {
                                s.env.push((
                                    crate::suites::CARGO_ONLY_PASSED_ENV.into(),
                                    passed_here.clone(),
                                ));
                            }
                        }
                        if defers {
                            s.env
                                .push((crate::suites::CARGO_ONLY_DEFER_ENV.into(), "1".into()));
                        }
                    }
                    if feeds_scripts {
                        s.env
                            .push((crate::suites::CARGO_ONLY_EXTRAS_ENV.into(), "1".into()));
                    }
                    s.place = Some((Some(TaskId(self.task)), Box::new(suite.clone())));
                    // A skip while it waits or runs ends it (#873), and so does the end of the
                    // check itself (#1610): its run elsewhere must not go on.
                    // Not for a call made under a skip: that one runs the build and the new tests
                    // by design (#812) and must not be ended by the skip it started under.
                    if !light {
                        let skipped = self.skip_stop(&suite.name);
                        s.stop = Some(match s.stop.take() {
                            Some(over) => Arc::new(move || skipped().or_else(|| over())),
                            None => skipped,
                        });
                    }
                    s
                };
                let before = suite.command.clone();
                let mut split_kept = false;
                // The project's test groups: a develop check runs the picked tests of a `develop`
                // group, those the change adds or edits, those named and those red for the task.
                // A diagnostic run is asked for by name and is not filtered.
                let mut left_some = false;
                let groups_apply = !diag
                    && suite
                        .dev_command
                        .as_deref()
                        .is_some_and(crate::scope::wants_tests)
                    && crate::test_groups::groups_of(&self.slots.d, &self.project).is_some();
                // `len` is the longest command made of a pick: the list left out is shortened to
                // fit it, and one that cannot be leaves nothing out; the pick itself still stands.
                let grouped =
                    |n: crate::scope::Narrow,
                     suite: &mason_testing::Suite,
                     len: &dyn Fn(&crate::scope::Narrow) -> usize| {
                        let crate::scope::Narrow::Targets(picked) = &n else {
                            return (n, None);
                        };
                        let pkgs = groups_apply
                            .then(|| crate::group_run::packages_of(&self.wt))
                            .flatten();
                        let Some(pkgs) = pkgs else {
                            return (n, None);
                        };
                        let known = crate::filtercheck::universe(&self.wt).tests;
                        let mut forced = crate::group_run::changed_tests(&self.wt, &dev.base_ref);
                        forced.extend(red.iter().flatten().cloned());
                        forced.extend(
                            self.slots
                                .d
                                .store
                                .task_step_reds(self.task)
                                .unwrap_or_default()
                                .into_iter()
                                .flat_map(|(_, names)| names),
                        );
                        forced.extend(
                            known
                                .iter()
                                .filter(|k| orig_scope.tests.iter().any(|f| k.full.contains(f)))
                                .map(|k| k.full.clone()),
                        );
                        let mut suites = vec![suite.name.clone()];
                        // A light check suite's tests are mostly timed under the whole suite.
                        if suite.check.is_some() {
                            suites.push(crate::suites::CARGO_SUITE.to_string());
                        }
                        let mut plan = crate::group_run::Plan {
                            d: &self.slots.d,
                            project: &self.project,
                            suites,
                            step: mason_core::test_groups::Step::Develop,
                            forced,
                            credited: Default::default(),
                        };
                        let built = crate::group_run::fit_left_out(
                            &mut plan,
                            |p| {
                                let f = crate::group_run::apply(p, &pkgs, &known, picked);
                                (crate::scope::Narrow::Targets(f.lines.clone()), f)
                            },
                            |n| len(n) <= crate::suites::NARROWED_COMMAND_MAX_BYTES,
                        );
                        match built {
                            Some((filtered, f)) if !f.left.is_empty() => (filtered, Some(f)),
                            _ => (n, None),
                        }
                    };
                // What a changed path can be named in: the commands that run and build the suite.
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
                // Only a run filtered to named tests is reliably short. Narrowing by change or by
                // package, and the re-run after a red (which adds the changed crates), can select a
                // whole integration binary: on 2026-11-18 two such runs of the daemon's `it` held
                // the small lane for 80 minutes beside the one test-suite slot the owner allowed.
                let mut small = false;
                if let Some(v) = &exit_picked {
                    suite.command = light_exit_command(&suite.command, v);
                    split_kept = keep_exit_split(&mut suite, v);
                    exit_handled = true;
                }
                // Only this develop-phase check narrows. The test step runs `command` whole.
                if exit_handled || whole {
                } else if let Some(names) = &red {
                    if let (Some(t), Some(dc)) = (suite.rerun.clone(), suite.dev_command.clone()) {
                        let tests_mode = crate::scope::wants_tests(&dc);
                        let pk = touched
                            .entry((tests_mode, name.clone()))
                            .or_insert_with(|| {
                                kept.as_deref().map_or(Err("no paths".to_string()), |p| {
                                    crate::scope::narrow_for_fine(
                                        &self.wt, p, tests_mode, false, &named,
                                    )
                                })
                            })
                            .clone();
                        if let Ok(pk) = pk {
                            let tests = names
                                .iter()
                                .map(|n| shell_word(n))
                                .collect::<Vec<_>>()
                                .join(" ");
                            let by_name = t.replace("{tests}", &tests);
                            // The two runs are one command, and one argument.
                            let len = |n: &crate::scope::Narrow| {
                                let dev = crate::scope::expand(&dc, n, false);
                                both_commands(&by_name, &dev)
                                    .len()
                                    .max(crate::suites::narrowed_len(&suite, n))
                            };
                            let (mut pk, f) = grouped(pk, &suite, &len);
                            if let Some(f) = &f {
                                left_some = true;
                                narrowed.push(format!("{name}: {}", f.note()));
                            }
                            // Nothing of the change's pick is left: the reds run by name.
                            if f.is_some_and(|f| f.nothing()) {
                                suite.command = by_name;
                                auto_narrowed = true;
                            } else {
                                let fit = crate::suites::fit_narrow(&mut pk, len);
                                match fit {
                                    Ok(widened) => {
                                        narrowed
                                            .extend(crate::suites::widened_note(&name, &widened));
                                        suite.command = both_commands(
                                            &by_name,
                                            &crate::scope::expand(&dc, &pk, false),
                                        );
                                        if let Some(db) = &suite.dev_build {
                                            suite.build = Some(crate::scope::expand(db, &pk, true));
                                        }
                                        auto_narrowed = true;
                                    }
                                    Err(len) => lines.push(format!(
                                        "{name}: runs whole because {}",
                                        crate::suites::too_long_why(len)
                                    )),
                                }
                            }
                        } else if from_green.is_some()
                            && kept.as_deref().is_some_and(|k| k.is_empty())
                        {
                            // Nothing changed since the green that this suite reads: only what
                            // failed since runs again.
                            let tests = names
                                .iter()
                                .map(|n| shell_word(n))
                                .collect::<Vec<_>>()
                                .join(" ");
                            suite.command = t.replace("{tests}", &tests);
                            small = true;
                            narrowed.push(format!(
                                "{name}: only the {} test(s) that failed since its green",
                                names.len()
                            ));
                        }
                    }
                } else if !scope.is_empty() {
                    let mut groups_said: Option<crate::group_run::Filtered> = None;
                    let mut widened: Vec<String> = vec![];
                    let mut narrow = |scope: &CheckScope,
                                      tests_mode: bool|
                     -> Result<crate::scope::Narrow, String> {
                        use crate::scope::Narrow;
                        let changed = if scope.changed || scope.packages.is_empty() {
                            touched
                                .entry((tests_mode, name.clone()))
                                .or_insert_with(|| {
                                    kept.as_deref().map_or(Err("no paths".to_string()), |p| {
                                        if kind == Some("unit") {
                                            crate::scope::unit_narrow(&self.wt, p)
                                        } else {
                                            crate::scope::narrow_for_fine(
                                                &self.wt, p, tests_mode, false, &named,
                                            )
                                        }
                                    })
                                })
                                .clone()
                        } else {
                            Err("no change to narrow by".to_string())
                        };
                        // Only the change's own pick is filtered: named packages run whole.
                        let changed = changed.map(|n| match suite.dev_command.as_deref() {
                            Some(_) if tests_mode => {
                                let len = |n: &crate::scope::Narrow| {
                                    crate::suites::narrowed_len(&suite, n)
                                };
                                let (n, f) = grouped(n, &suite, &len);
                                if let Some(f) = f {
                                    groups_said = Some(f);
                                }
                                n
                            }
                            _ => n,
                        });
                        if scope.packages.is_empty() {
                            return changed;
                        }
                        // Packages the agent names run beside what the change affects: whole, but
                        // only their unit targets in a `unit` check (#3855).
                        if !tests_mode {
                            return Ok(Narrow::Packages(scope.packages.clone()));
                        }
                        let mut groups = match changed {
                            Ok(Narrow::Targets(t)) => t,
                            _ => vec![],
                        };
                        let pkgs = (kind == Some("unit"))
                            .then(|| workspace_targets(&self.wt))
                            .flatten();
                        for own in named_package_groups(pkgs.as_deref(), &scope.packages) {
                            if !groups.contains(&own) {
                                groups.push(own);
                            }
                        }
                        Ok(Narrow::Targets(groups))
                    };
                    // A change no test of this suite reads (docs, markdown, exit scripts) runs none
                    // of it here; the test step still runs it whole.
                    if scope.changed
                        && scope.tests.is_empty()
                        && scope.packages.is_empty()
                        && (kind.is_some()
                            || suite
                                .dev_command
                                .as_deref()
                                .is_some_and(crate::scope::wants_tests))
                        && kept
                            .as_deref()
                            .is_some_and(|k| k.is_empty() || crate::affected::reads_none(k))
                    {
                        lines.push(format!(
                            "{name}: not run, none of its tests reads what you changed (docs, \
                         markdown, exit scripts); the test step runs it whole"
                        ));
                        continue;
                    }
                    if let (false, Some(t)) = (scope.tests.is_empty(), &suite.rerun) {
                        small = true;
                        suite.command = named_command(t, &scope.tests, &self.wt);
                        narrowed.push(format!(
                            "{name}: only tests matching {}",
                            scope.tests.join(", ")
                        ));
                    } else if let (true, Some(dc)) = (
                        scope.changed || !scope.packages.is_empty(),
                        suite.dev_command.clone(),
                    ) {
                        let picked =
                            narrow(scope, crate::scope::wants_tests(&dc)).and_then(|mut n| {
                                widened = crate::suites::fit_narrow(&mut n, |n| {
                                    crate::suites::narrowed_len(&suite, n)
                                })
                                .map_err(crate::suites::too_long_why)?;
                                Ok(n)
                            });
                        match picked {
                            Ok(n) => {
                                narrowed.extend(crate::suites::widened_note(&name, &widened));
                                if let Some(f) = &groups_said {
                                    left_some = true;
                                    narrowed.push(format!("{name}: {}", f.note()));
                                }
                                // Every picked test is left out: not run, which is neither a
                                // pass of them nor a failure.
                                if matches!(&n, crate::scope::Narrow::Targets(t) if t.is_empty()) {
                                    lines.push(format!(
                                        "{name}: not run, nothing in this step's groups; {}",
                                        groups_said.as_ref().map_or_else(String::new, |f| f.note())
                                    ));
                                    continue;
                                }
                                suite.command = crate::scope::expand(&dc, &n, false);
                                // A pick with name filters splits too when its recorded time is
                                // long (#1278).
                                let est = match &n {
                                    crate::scope::Narrow::Targets(g) => self
                                        .slots
                                        .d
                                        .store
                                        .target_medians(&self.project, &suite.name)
                                        .ok()
                                        .and_then(|m| crate::targettimes::upper_estimate_ms(g, &m)),
                                    _ => None,
                                };
                                // A `build` or `unit` check is not split: it runs whole on one host
                                // with a warm build (#1677).
                                suite.dev_shard_command = if kind.is_some() {
                                    None
                                } else {
                                    crate::suites::dev_shard_for_long(&suite, &n, est)
                                };
                                // Split across the suite's runners on GitHub (#880, #873).
                                if suite.dev_shard_command.is_some() && suite.shards > 1 {
                                    suite.narrowed = true;
                                    split_kept = true;
                                    narrowed.push(format!(
                                        "{name}: split across {} runners",
                                        suite.shards
                                    ));
                                }
                                if let Some(db) = &suite.dev_build {
                                    suite.build = Some(crate::scope::expand(db, &n, true));
                                }
                                narrowed.push(match &n {
                                    // The groups' lines name every test they leave out.
                                    crate::scope::Narrow::Targets(t) if left_some => {
                                        format!("{name}: {} test groups of your change", t.len())
                                    }
                                    n => format!("{name}: {}", n.describe()),
                                });
                                // How a directory target's modules were picked (#656).
                                if kind.is_none() && crate::scope::wants_tests(&dc) {
                                    if let Some((_, notes)) = kept.as_deref().and_then(|p| {
                                        crate::scope::narrow_noted_fine(
                                            &self.wt, p, true, false, &named,
                                        )
                                        .ok()
                                    }) {
                                        narrowed.extend(
                                            notes.into_iter().map(|n| format!("{name}: {n}")),
                                        );
                                    }
                                }
                            }
                            Err(why) => lines.push(format!("{name}: runs whole because {why}")),
                        }
                    } else {
                        lines.push(format!(
                            "{name}: cannot be narrowed that way, so it runs whole"
                        ));
                    }
                }
                // A fast track runs the build, and then only the tests the change adds, by name.
                let mut build_only = false;
                if let Some(a) = &added {
                    let names = a.names();
                    let named_run = suite
                        .rerun
                        .as_deref()
                        .filter(|t| !names.is_empty() && t.contains("{tests}"))
                        .map(|t| {
                            // Names from a diff are bare fn names, not full test paths.
                            t.replace("--exact ", "").replace(
                                "{tests}",
                                &names
                                    .iter()
                                    .map(|n| shell_word(n))
                                    .collect::<Vec<_>>()
                                    .join(" "),
                            )
                        });
                    if let Some(cmd) = named_run {
                        suite.command = cmd;
                        small = true;
                        ran_tests.extend(names.iter().map(|n| format!("test {n}")));
                    } else if !a.exits.is_empty()
                        && suite.command.contains("run-changed-exit-scripts")
                    {
                        // Only the scripts the change adds or edits: left alone, the runner's selector
                        // also picks every script that names a changed path (about 160 for #1234's
                        // one-script change on 2026-11-27, 70 minutes on four runners).
                        suite.command = light_exit_command(&suite.command, &a.exits);
                        split_kept = keep_exit_split(&mut suite, &a.exits);
                        ran_tests.extend(a.exits.iter().map(|e| format!("exit script {e}")));
                    } else if suite.build.is_some() {
                        build_only = true;
                    } else {
                        lines.push(format!(
                            "{name}: not run, the fast track runs only a build and the tests \
                         your change adds"
                        ));
                        continue;
                    }
                }
                // A develop check never runs the cargo suite whole: left with its own command, it
                // would (#3127). The test step runs it whole.
                if !crate::checkscope::may_run_whole(&name, develop_check)
                    && suite.dev_command.is_some()
                    && suite.command == before
                    && added.is_none()
                {
                    lines.push(format!(
                        "{name}: not run, a check never runs it whole and nothing narrowed it; \
                         the test step runs it whole"
                    ));
                    continue;
                }
                // A `build` or `unit` check is short by construction: the small lane, narrowed or not.
                if kind.is_some() {
                    small = true;
                    suite.shards = 0;
                }
                // A command that is not the suite's own is not what its `shard_command` runs: one
                // runner, unless the narrowing above split it for itself (#873).
                if suite.command != before && !split_kept {
                    if suite.shards > 1 {
                        narrowed.push(format!(
                            "{name}: runs whole because its command is narrowed to named tests, \
                         not the suite's own selection"
                        ));
                    }
                    suite.shards = 0;
                }
                // A develop check takes one runner, never a shard set (#3127).
                if develop_check && suite.shards > 1 {
                    narrowed.push(format!("{name}: one runner, not {} shards", suite.shards));
                }
                suite.shards = crate::checkscope::shards_for(suite.shards, develop_check);
                if develop_check {
                    suite.dev_shard_command = None;
                }
                let covers_scripts = name == crate::suites::CARGO_SUITE && !light && !small;
                // The cargo-only exit scripts' cargo tests run with this suite's (#1281).
                if feeds_scripts && !small {
                    let only = check_exits
                        .as_ref()
                        .map(|c| c.picked.keys().cloned().collect::<Vec<_>>().join(" "));
                    suite.command =
                        crate::suites::with_cargo_only_for(&suite.command, only.as_deref());
                }
                let mut uses = check_uses(&self.slots.test_uses, &suite, suite.build.is_some());
                // A run filtered to named tests is short: it takes the small lane when the definition
                // declares one, so it does not queue behind a full run.
                if (small && suite.command != before) || kind.is_some() {
                    uses = small_lane(&def, uses);
                }
                // On GitHub or a node the build is the first part of the suite's own run: a second
                // runner shares no target directory and would compile everything again (#1276).
                let mut folded: Option<String> = None;
                if let Some(b) = &suite.build {
                    let known = built.iter().find(|(c, _)| c == b).map(|(_, ok)| *ok);
                    let ok = match known {
                        Some(ok) => {
                            if !ok {
                                lines.push(format!("{name}: FAILED, the build it shares failed"));
                            }
                            ok
                        }
                        None if !build_only && {
                            let probe = placed(
                                spec(
                                    format!("{}-{name}", self.id_prefix),
                                    &suite.command,
                                    &uses,
                                    limit,
                                ),
                                &suite,
                            );
                            let b0 = spec(
                                format!("{}-{name}-build", self.id_prefix),
                                b,
                                &build_uses(),
                                limit,
                            );
                            !crate::hostedcheck::pending(&self.slots.d, &placed(b0, &suite))
                                && crate::hostedcheck::goes_remote(&self.slots.d, &probe)
                        } =>
                        {
                            folded = Some(b.clone());
                            true
                        }
                        None => {
                            let bspec = placed(
                                spec(
                                    format!("{}-{name}-build", self.id_prefix),
                                    b,
                                    &build_uses(),
                                    limit,
                                ),
                                &suite,
                            );
                            let want = want_of(&self.slots.d, &bspec);
                            self.phase(mason_core::checks::CheckPhase::Waiting);
                            let merges = self.merges();
                            let swapped = self.queued(|| {
                                self.slots.swap_for(
                                    want,
                                    &bspec.id_prefix,
                                    &build_uses(),
                                    self.estimate(&name, "build"),
                                )
                            });
                            let Ok(lease) = swapped else {
                                return PartOut {
                                    early: Some(over()),
                                    cargo_ran,
                                    cargo_passed,
                                    ..PartOut::default()
                                };
                            };
                            let bspec = if self.merges() == merges {
                                bspec
                            } else {
                                placed(
                                    spec(
                                        format!("{}-{name}-build", self.id_prefix),
                                        b,
                                        &build_uses(),
                                        limit,
                                    ),
                                    &suite,
                                )
                            };
                            self.phase(mason_core::checks::CheckPhase::Building);
                            let grant = grant_of(lease);
                            let began = Instant::now();
                            let bpr = self.build_progress(&name);
                            // A run that waits again at its place (#822) waits inside this call.
                            let res = self.remote_credited(&bspec, || {
                                crate::hostedcheck::run_with(
                                    &self.slots.d,
                                    &bspec,
                                    bpr.as_ref(),
                                    &grant,
                                )
                            });
                            drop(grant);
                            self.calls
                                .add_used(&name, began.elapsed().as_millis() as u64);
                            if let Some(r) = self.ended_early(gen) {
                                return PartOut {
                                    early: Some(r),
                                    cargo_ran,
                                    cargo_passed,
                                    ..PartOut::default()
                                };
                            }
                            if matches!(&res, Ok(o) if o.stopped.is_some()) {
                                if let Some(r) = self.skipped_run(&name) {
                                    return PartOut {
                                        early: Some(r),
                                        cargo_ran,
                                        cargo_passed,
                                        ..PartOut::default()
                                    };
                                }
                            }
                            // develop was folded in under the build: made again on the new tree.
                            if stopped_by_fold(&res) {
                                return PartOut {
                                    restart: true,
                                    cargo_ran,
                                    cargo_passed,
                                    ..PartOut::default()
                                };
                            }
                            let ok = matches!(&res, Ok(o) if o.passed);
                            if !ok {
                                lines.push(match &res {
                                    Ok(o) => format!(
                                        "{name}: FAILED, its build {}. Last output:\n{}",
                                        if o.timed_out { "timed out" } else { "failed" },
                                        o.output
                                    ),
                                    Err(e) => {
                                        format!("{name}: FAILED, its build gave no result: {e}")
                                    }
                                });
                            }
                            built.push((b.clone(), ok));
                            ok
                        }
                    };
                    if !ok {
                        failed = true;
                        // Its red is reported here.
                        cargo_ran |= covers_scripts;
                        continue;
                    }
                    if light && folded.is_none() {
                        ran_builds.push(format!("build of {name}"));
                    }
                }
                if build_only {
                    lines.push(format!(
                        "{name}: built; your change adds no test of this suite to run"
                    ));
                    continue;
                }
                let with_build = |mut s: crate::hostedcheck::CheckSpec| {
                    s.build = folded.clone();
                    s
                };
                let rspec = with_build(placed(
                    spec(
                        format!("{}-{name}", self.id_prefix),
                        &suite.command,
                        &uses,
                        limit,
                    ),
                    &suite,
                ));
                // Under test groups a local run's passes are kept for the testing step, when the
                // worktree is the same before and after it.
                let tree_before = (!diag
                    && crate::test_groups::groups_of(&self.slots.d, &self.project).is_some())
                .then(|| crate::greenreuse::worktree_tree(&self.wt))
                .flatten();
                // The quick suites of a develop check that go to GitHub are one run (#3266).
                let mut bundled: Option<Result<crate::hostedcheck::CheckOutcome, String>> = None;
                if develop_check
                    && !light
                    && !diag
                    && lint_n >= 2
                    && folded.is_none()
                    && matches!(which, Which::Lint(..))
                    && crate::hostedcheck::pool_units(&self.slots.d, &rspec).is_some()
                {
                    let mut st = bundle_state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.tried {
                        st.tried = true;
                        let mut members: Vec<(
                            crate::checkbundle::QuickCheck,
                            mason_testing::Suite,
                        )> = vec![];
                        for (j, s2) in sels.iter().enumerate() {
                            if lint_pos.get(j).copied().flatten().is_none() {
                                continue;
                            }
                            let Ok(s2) = crate::suites::with_project_test(&s2.suite, project_test)
                            else {
                                continue;
                            };
                            let probe = placed(
                                spec(
                                    format!("{}-{}", self.id_prefix, s2.name),
                                    &s2.command,
                                    &BTreeMap::new(),
                                    limit,
                                ),
                                &s2,
                            );
                            if crate::hostedcheck::pool_units(&self.slots.d, &probe).is_none() {
                                continue;
                            }
                            members.push((
                                crate::checkbundle::QuickCheck {
                                    task: self.task,
                                    suite: s2.name.clone(),
                                    cmd: s2.command.clone(),
                                    est_secs: self.estimate(&s2.name, "run").unwrap_or(0) / 1000,
                                },
                                s2,
                            ));
                        }
                        let quick: Vec<crate::checkbundle::QuickCheck> =
                            members.iter().map(|(q, _)| q.clone()).collect();
                        if let Some(b) = crate::checkbundle::plan(&quick).0.into_iter().next() {
                            let first = members
                                .iter()
                                .find(|(q, _)| q.suite == b.checks[0].suite)
                                .map(|(_, s)| s.clone())
                                .unwrap_or_else(|| suite.clone());
                            let make = || {
                                crate::checkbundle::spec_of(
                                    placed(
                                        spec(
                                            format!("{}-bundle", self.id_prefix),
                                            "",
                                            &b.units(),
                                            limit,
                                        ),
                                        &first,
                                    ),
                                    &b,
                                )
                            };
                            let bspec = make();
                            {
                                let live = if self.slots.beside {
                                    "alt-bundle"
                                } else {
                                    "bundle"
                                };
                                let ids = crate::hostedcheck::cancel_superseded(
                                    &self.slots.d,
                                    self.task,
                                    live,
                                    &bspec,
                                );
                                self.calls
                                    .cancelled
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .extend(ids);
                            }
                            let want = want_of(&self.slots.d, &bspec);
                            self.phase(mason_core::checks::CheckPhase::Waiting);
                            let merges = self.merges();
                            let swapped = self.queued(|| {
                                self.slots
                                    .swap_for(want, &bspec.id_prefix, &b.units(), None)
                            });
                            let Ok(lease) = swapped else {
                                return PartOut {
                                    early: Some(over()),
                                    cargo_ran,
                                    cargo_passed,
                                    ..PartOut::default()
                                };
                            };
                            let bspec = if self.merges() == merges {
                                bspec
                            } else {
                                make()
                            };
                            self.phase(mason_core::checks::CheckPhase::Running);
                            let pr = self.check_progress(
                                &format!(
                                    "check {}",
                                    b.checks
                                        .iter()
                                        .map(|c| c.suite.as_str())
                                        .collect::<Vec<_>>()
                                        .join("+")
                                ),
                                None,
                                gen,
                            );
                            let grant = grant_of(lease);
                            let began = Instant::now();
                            let res = self.remote_credited(&bspec, || {
                                crate::hostedcheck::run_with(
                                    &self.slots.d,
                                    &bspec,
                                    pr.as_ref(),
                                    &grant,
                                )
                            });
                            drop(grant);
                            self.calls
                                .add_used("bundle", began.elapsed().as_millis() as u64);
                            for (member, r) in
                                crate::checkbundle::member_outcomes(&b, &self.log_dir, &res)
                            {
                                if let Some(c) = b.checks.iter().find(|c| c.suite == member) {
                                    st.got.insert(member, (c.cmd.clone(), r));
                                }
                            }
                        }
                    }
                    if let Some((cmd, r)) = st.got.remove(&name) {
                        if cmd == suite.command {
                            bundled = Some(r);
                        }
                    }
                }
                // A check on this Mac that is cut, or lost, keeps what passed ([`Keep`]).
                let mut keep = tree_before.as_ref().and_then(|tree| {
                    let known: Vec<String> = crate::knownred::known_for(&self.slots.d.store, &name)
                        .into_iter()
                        .map(|k| k.test)
                        .collect();
                    crate::suites::keep_passes(
                        &self.slots.d,
                        &self.project,
                        &def,
                        &suite,
                        &[],
                        self.task,
                        tree,
                        None,
                        &self.wt,
                        &known,
                        &format!("{}-{name}", self.id_prefix),
                        true,
                    )
                });
                let began = Instant::now();
                let (res, rspec) = if let Some(r) = bundled {
                    self.phase(mason_core::checks::CheckPhase::Running);
                    (r, rspec)
                } else {
                    // Older runs of this suite that are not this run are cancelled before this one
                    // queues, so their units are free for it (#1284).
                    {
                        // The second attempt's runs are listed apart (`alt-<suite>`, from their ids),
                        // so neither attempt cancels the other's.
                        let live = if self.slots.beside {
                            format!("alt-{name}")
                        } else {
                            name.clone()
                        };
                        let ids = crate::hostedcheck::cancel_superseded(
                            &self.slots.d,
                            self.task,
                            &live,
                            &rspec,
                        );
                        self.calls
                            .cancelled
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .extend(ids);
                    }
                    let want = want_of(&self.slots.d, &rspec);
                    self.phase(mason_core::checks::CheckPhase::Waiting);
                    let merges = self.merges();
                    let swapped = self.queued(|| {
                        self.slots.swap_for(
                            want,
                            &rspec.id_prefix,
                            &uses,
                            self.estimate(&name, "run"),
                        )
                    });
                    let Ok(lease) = swapped else {
                        return PartOut {
                            early: Some(over()),
                            cargo_ran,
                            cargo_passed,
                            ..PartOut::default()
                        };
                    };
                    let rspec = if self.merges() == merges {
                        rspec
                    } else {
                        with_build(placed(
                            spec(
                                format!("{}-{name}", self.id_prefix),
                                &suite.command,
                                &uses,
                                limit,
                            ),
                            &suite,
                        ))
                    };
                    self.phase(mason_core::checks::CheckPhase::Running);
                    let usual = self.estimate(&name, "run").unwrap_or(0);
                    self.edit_check(|c, _| c.usual_ms = usual);
                    let pr =
                        self.check_progress(&format!("check {name}"), Some(suite.clone()), gen);
                    let grant = grant_of(lease);
                    let res = self.remote_credited(&rspec, || {
                        crate::hostedcheck::run_with(&self.slots.d, &rspec, pr.as_ref(), &grant)
                    });
                    drop(grant);
                    (res, rspec)
                };
                self.calls
                    .add_used(&name, began.elapsed().as_millis() as u64);
                if let (Some(keep), Ok(o)) = (keep.as_mut(), &res) {
                    if o.stopped.is_none() && !o.timed_out {
                        keep.done();
                    }
                }
                drop(keep);
                // Ended early by the agent: unfinished, so no green, no red sighting, no proof.
                if let Some(r) = self.ended_early(gen) {
                    return PartOut {
                        early: Some(r),
                        cargo_ran,
                        cargo_passed,
                        ..PartOut::default()
                    };
                }
                // The owner skipped testing while it waited or ran: the same answer as a call made
                // after the skip (#873).
                if matches!(&res, Ok(o) if o.stopped.is_some()) {
                    if let Some(r) = self.skipped_run(&name) {
                        return PartOut {
                            early: Some(r),
                            cargo_ran,
                            cargo_passed,
                            ..PartOut::default()
                        };
                    }
                }
                // develop was folded in under a run that began before it: that answer is about the
                // old tree, so it is dropped and the check is made again on the new one (#1023). The
                // agent sees one result.
                if stopped_by_fold(&res) {
                    return PartOut {
                        restart: true,
                        cargo_ran,
                        cargo_passed,
                        ..PartOut::default()
                    };
                }
                if let Ok(crate::hostedcheck::CheckOutcome {
                    reused: Some(r), ..
                }) = &res
                {
                    lines.push(format!(
                        "{name}: same tree and command as the check you ran at {} (run {r}): its \
                         result is shown again, nothing was run. Pass fresh: true to run it again.",
                        std::fs::metadata(self.log_dir.join(format!("{r}.log")))
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map_or_else(
                                || "an earlier call".to_string(),
                                |d| {
                                    let s = d.as_secs() % 86400;
                                    format!("{:02}:{:02}:{:02} UTC", s / 3600, s / 60 % 60, s % 60)
                                }
                            )
                    ));
                }
                // A red build inside the run reads as the separate build did.
                if let (Some(_), Ok(o)) = (&folded, &res) {
                    if !o.passed && o.phase.as_deref() == Some("build") {
                        failed = true;
                        cargo_ran |= covers_scripts;
                        lines.push(format!(
                            "{name}: FAILED, its build {}. Last output:\n{}",
                            if o.timed_out { "timed out" } else { "failed" },
                            o.output
                        ));
                        continue;
                    }
                }
                // A scoped run in which the suite ran no test proves nothing (#1258).
                let ran_nothing = matches!(&res, Ok(o) if o.passed)
                    && narrowed.iter().any(|n| n.starts_with(&format!("{name}:")))
                    && matches!(&res, Ok(o) if crate::rerun::ran_no_tests(
                    &read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                        .unwrap_or_else(|| o.full.clone())));
                if ran_nothing {
                    failed = true;
                    lines.push(format!(
                        "{name}: NOT GREEN: the scope matched no test, so the suite ran 0 tests. \
                     Name a test or package that exists."
                    ));
                    continue;
                }
                // Only a whole run answers for the scripts' own cargo lines (#2374).
                let ran_narrowed =
                    suite.narrowed || narrowed.iter().any(|n| n.starts_with(&format!("{name}:")));
                cargo_ran |= covers_scripts && res.is_ok() && !ran_narrowed;
                if let (true, Ok(o)) = (covers_scripts, &res) {
                    let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                        .unwrap_or_else(|| o.full.clone());
                    cargo_passed = crate::suites::cargo_only_passed_in(&text);
                }
                let too_slow = res
                    .as_ref()
                    .ok()
                    .filter(|_| crate::suites::runs_changed_exit_scripts(&suite))
                    .and_then(|o| {
                        let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                            .unwrap_or_else(|| o.full.clone());
                        crate::suites::too_slow_note(&name, &text)
                    });
                if let (true, Ok(o)) = (crate::suites::runs_changed_exit_scripts(&suite), &res) {
                    let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                        .unwrap_or_else(|| o.full.clone());
                    let n = crate::suites::from_cargo_count(text.lines());
                    lines.extend(crate::suites::from_cargo_note(&name, n));
                }
                // A run beside the cargo suite is settled against that run's answer. Scripts it
                // deferred that the cargo run did not pass, or a cargo run that did not cover them,
                // leave it unanswered: it is run again after the cargo suite, and it is neither a
                // pass nor a green until then (#1609).
                if let (true, Some(g), Ok(o)) = (defers, gate, &res) {
                    if o.passed {
                        let (ran, passes) = g.wait();
                        let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                            .unwrap_or_else(|| o.full.clone());
                        let left = crate::suites::unanswered_in_log(&text, &passes);
                        if !ran || !left.is_empty() {
                            again = Some(name.clone());
                            // The run after takes a number of its own, not this run's result.
                            crate::hostedcheck::release(&rspec, &o.id);
                            lines.push(format!(
                            "{name}: ran beside {}; {} of its scripts were not answered by that run, so {name} \
                             runs again after {}. Nothing is carried or recorded from this run.",
                            crate::suites::CARGO_SUITE,
                            if ran { left.len().to_string() } else { "some".into() },
                            crate::suites::CARGO_SUITE
                        ));
                            lines.extend(too_slow);
                            continue;
                        }
                    }
                }
                // What this run proved about its tests is evidence for the test step on this
                // tree (decision 2890). A local run, a diagnostic one and one that did not finish
                // record nothing.
                if let (false, Ok(o)) = (diag, &res) {
                    if o.stopped.is_none()
                        && o.reused.is_none()
                        && o.phase.as_deref() != Some("build")
                    {
                        let host = if crate::hostedcheck::pool_units(&self.slots.d, &rspec)
                            .is_some()
                        {
                            crate::placetimes::GITHUB
                        } else if crate::hostedcheck::node_units(&self.slots.d, &rspec).is_some() {
                            "node"
                        } else {
                            "local"
                        };
                        let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                            .unwrap_or_else(|| o.full.clone());
                        let known: Vec<String> =
                            crate::knownred::known_for(&self.slots.d.store, &name)
                                .into_iter()
                                .map(|k| k.test)
                                .collect();
                        crate::suites::record_check_evidence(
                            &self.slots.d.store,
                            &self.project,
                            &def,
                            &suite,
                            self.task,
                            &rspec.tree,
                            &o.id,
                            host,
                            o.passed && !o.timed_out,
                            &text,
                            &rspec.env,
                            &known,
                            !ran_narrowed,
                            &self.wt,
                        );
                        if let Some(tree) = tree_before.filter(|t| {
                            host == "local"
                                && !o.timed_out
                                && crate::greenreuse::worktree_tree(&self.wt).as_ref() == Some(t)
                        }) {
                            crate::suites::record_develop_passes(
                                &self.slots.d.store,
                                &self.project,
                                &def,
                                &suite,
                                self.task,
                                &tree,
                                &o.id,
                                o.passed,
                                &text,
                                &rspec.env,
                                &known,
                                &self.wt,
                            );
                        }
                    }
                }
                match &res {
                    Ok(o) if o.passed => {
                        // A pass over what changed since the green (or over the branch's whole
                        // selection) is a green of the whole tree; a re-run after a red with no
                        // green behind it is not (#1283).
                        // The test step reuses the gate's green of a suite, so a gate run
                        // that left tests out records none.
                        if let (true, Some(now)) = (
                            use_greens && record && check_mine.is_none() && !(gating && left_some),
                            &now_tree,
                        ) {
                            if from_green.is_some() || red.is_none() {
                                greens.insert(
                                    name.clone(),
                                    crate::greenreuse::Green {
                                        tree: now.clone(),
                                        from: if gating {
                                            format!("{}{}", crate::greenreuse::GATE_PREFIX, o.id)
                                        } else {
                                            o.id.clone()
                                        },
                                        failed: vec![],
                                    },
                                );
                            }
                        }
                        if check_mine.is_some() {
                            crate::greenreuse::save_check_exit_red(&self.log_dir, &[]);
                        }
                        // A diagnostic green says nothing about the suite's red sightings.
                        if !diag {
                            self.reds.passed(&name);
                            let _ = self
                                .slots
                                .d
                                .store
                                .clear_red_sightings(self.task, &name, None);
                        }
                    }
                    Ok(o) => {
                        if !diag {
                            self.remember_red(&name, &o.id);
                        }
                        if check_mine.is_some() {
                            let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                                .unwrap_or_else(|| o.full.clone());
                            crate::greenreuse::save_check_exit_red(
                                &self.log_dir,
                                &crate::greenreuse::failed_exit_names(&text),
                            );
                        }
                        // The names that failed stay with the green until a run passes them. A
                        // failure with no name to keep drops the green: the next run starts from the
                        // base again.
                        if use_greens && greens.contains_key(&name) {
                            let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                                .unwrap_or_else(|| o.full.clone());
                            let names = if exit_suite {
                                crate::greenreuse::failed_exit_names(&text)
                            } else {
                                crate::rerun::failing_names(&text)
                            };
                            if names.is_empty() {
                                greens.remove(&name);
                            } else if let Some(g) = greens.get_mut(&name) {
                                g.failed.extend(names);
                                g.failed.sort();
                                g.failed.dedup();
                            }
                        }
                    }
                    Err(_) => {}
                }
                match res {
                    Ok(o) if o.passed => {
                        lines.push(format!(
                            "{name}: passed ({}){}",
                            crate::hostedcheck::where_ran(&self.slots.d, &rspec),
                            waited_again_note(&o.output)
                        ));
                        // A diagnostic run is for its output: the passing tests' prints too.
                        if diag {
                            lines.push(format!("{name}: output:\n{}", o.output));
                        }
                    }
                    Ok(o) => {
                        failed = true;
                        {
                            let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                                .unwrap_or_else(|| o.full.clone());
                            failing.extend(crate::rerun::failing_names(&text));
                        }
                        if let Some(a) = &added {
                            let text = read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                                .unwrap_or_else(|| o.full.clone());
                            let bad = crate::newtests::failing_among(a, &text);
                            if !bad.is_empty() {
                                lines.push(format!(
                                    "{name}: the test(s) your change adds failed: {}",
                                    bad.join(", ")
                                ));
                            }
                        }
                        let whole_text =
                            read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                                .unwrap_or_else(|| o.full.clone());
                        lines.push(format!(
                            "{name}: FAILED{}.\n{}Last output:\n{}",
                            if o.timed_out { " (timed out)" } else { "" },
                            crate::rerun::failure_digest(&whole_text),
                            o.output
                        ));
                        if let Some(h) = known_header(&self.slots.d, &self.log_dir, &o.id, &name) {
                            lines.push(format!("{name}: {h}"));
                        }
                    }
                    Err(e) => {
                        failed = true;
                        if crate::hostedcheck::is_outage(&e) {
                            // Two runs on GitHub gave no result: this says nothing about the code
                            // (#873), so it is not "FAILED".
                            lines.push(format!("{name}: {e}. Run the check again."));
                        } else {
                            lines.push(format!("{name}: FAILED, no result: {e}"));
                        }
                    }
                }
                lines.extend(too_slow);
            }
            PartOut {
                early: None,
                restart: false,
                lines,
                failed,
                failing,
                narrowed,
                auto_narrowed,
                any,
                greens,
                ran_builds,
                ran_tests,
                cargo_ran,
                cargo_passed,
                again,
            }
        };
        // `exit-scripts` goes beside the cargo suite in an unscoped or full check, as in the test
        // step (#1582); named tests, packages and the fast track do not split. A cargo suite that
        // this check carries from its green does not run, so there is nothing to go beside.
        let cargo_carried = || -> bool {
            let name = crate::suites::CARGO_SUITE;
            let (true, Some(g), Some(now), Some(branch)) =
                (apply_delta, greens.get(name), &now_tree, &branch_paths)
            else {
                return false;
            };
            let Some(d) = crate::greenreuse::changed_since(&self.wt, &g.tree, now, branch) else {
                return false;
            };
            if impact.whole(name) {
                return false;
            }
            let delta = delta_impact(d, &g.tree, now);
            let selected = crate::suites::plan_impact(
                &def,
                &dev.step,
                &delta,
                mason_testing::When::Development,
                false,
            )
            .iter()
            .any(|s| s.suite.name == name && s.selected);
            crate::greenreuse::plan(selected, &g.failed, false) == crate::greenreuse::Plan::Carry
        };
        let split = !light
            && (orig_scope.is_empty() || orig_scope.full)
            && exit_runs
            && sels
                .iter()
                .any(|s| s.selected && s.suite.name == crate::suites::CARGO_SUITE)
            && !cargo_carried();
        let mut outs: Vec<PartOut> = vec![];
        // The quick suites go in lanes beside the rest, at most `CHECK_LANES` runs in all.
        let heavy = if split {
            2
        } else {
            usize::from(
                sels.iter()
                    .zip(&lint_pos)
                    .any(|(s, l)| s.selected && l.is_none()),
            )
        };
        let lint_lanes = lint_n.min(CHECK_LANES.saturating_sub(heavy).max(1));
        if split || lint_n > 0 {
            let gate = CargoGate::default();
            let call = MY_CALL.with(|c| c.borrow().clone());
            // No merge of the base while one part waits and the other runs.
            self.splitting
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let partr = &part;
            let (c, e, lints) = std::thread::scope(|sc| {
                let lint_hs: Vec<_> = (0..if lint_n > 0 { lint_lanes } else { 0 })
                    .map(|lane| {
                        let call = call.clone();
                        sc.spawn(move || {
                            MY_CALL.with(|m| *m.borrow_mut() = call);
                            partr(
                                Which::Lint(lane, lint_lanes),
                                false,
                                true,
                                (false, vec![]),
                                None,
                            )
                        })
                    })
                    .collect();
                let (c, e) = if split {
                    let h = sc.spawn(|| {
                        // Superseded is read per thread: this one answers the same call.
                        MY_CALL.with(|m| *m.borrow_mut() = call.clone());
                        let guard = GateGuard(&gate);
                        let o = part(Which::Cargo, false, true, (false, vec![]), None);
                        gate.publish(o.cargo_ran, o.cargo_passed.clone());
                        drop(guard);
                        o
                    });
                    let e = part(Which::Exit, true, true, (false, vec![]), Some(&gate));
                    (h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)), e)
                } else {
                    (
                        part(Which::Heavy, false, true, (false, vec![]), None),
                        PartOut::default(),
                    )
                };
                let lints: Vec<PartOut> = lint_hs
                    .into_iter()
                    .map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
                    .collect();
                (c, e, lints)
            });
            self.splitting
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            let (mut c, mut e, mut lints) = (c, e, lints);
            if let Some(r) = c
                .early
                .take()
                .or_else(|| e.early.take())
                .or_else(|| lints.iter_mut().find_map(|l| l.early.take()))
            {
                return self.answer_early(r);
            }
            if c.restart || e.restart || lints.iter().any(|l| l.restart) {
                return self.run_suites_as(dev_in, orig_scope, light, kind);
            }
            let again = e.again.is_some().then(|| {
                part(
                    Which::Again,
                    false,
                    false,
                    (c.cargo_ran, c.cargo_passed.clone()),
                    None,
                )
            });
            outs.push(c);
            if split {
                outs.push(e);
            }
            outs.extend(lints);
            if let Some(mut a) = again {
                if let Some(r) = a.early.take() {
                    return self.answer_early(r);
                }
                if a.restart {
                    return self.run_suites_as(dev_in, orig_scope, light, kind);
                }
                outs.push(a);
            }
        } else {
            let mut o = part(Which::All, false, true, (false, vec![]), None);
            if let Some(r) = o.early.take() {
                return self.answer_early(r);
            }
            if o.restart {
                return self.run_suites_as(dev_in, orig_scope, light, kind);
            }
            outs.push(o);
        }
        let mut lines: Vec<String> = vec![];
        let mut failed = false;
        let mut failing: Vec<String> = vec![];
        let mut narrowed: Vec<String> = vec![];
        let mut auto_narrowed = false;
        let mut any = false;
        let mut ran_builds: Vec<String> = vec![];
        let mut ran_tests: Vec<String> = vec![];
        for o in outs {
            // The exit-scripts line of a check is said once, though a run that goes again says it twice.
            for l in o.lines {
                if !lines.contains(&l) || !l.starts_with("exit-scripts: ") {
                    lines.push(l);
                }
            }
            failed |= o.failed;
            failing.extend(o.failing);
            narrowed.extend(o.narrowed);
            auto_narrowed |= o.auto_narrowed;
            any |= o.any;
            ran_builds.extend(o.ran_builds);
            ran_tests.extend(o.ran_tests);
            // Each part changes only its own suites' greens: apply what differs from the start.
            let keys: std::collections::BTreeSet<String> = greens_before
                .keys()
                .chain(o.greens.keys())
                .cloned()
                .collect();
            for k in keys {
                if o.greens.get(&k) != greens_before.get(&k) {
                    match o.greens.get(&k) {
                        Some(g) => {
                            greens.insert(k, g.clone());
                        }
                        None => {
                            greens.remove(&k);
                        }
                    }
                }
            }
        }
        self.slots.take_agent_slot_back();
        if use_greens && greens != greens_before {
            crate::greenreuse::save(&self.log_dir, &greens);
        }
        if !any {
            lines.insert(
                0,
                "No suite is selected for your changes, so none ran.".into(),
            );
        }
        {
            let mut shown = failing.clone();
            shown.sort();
            shown.dedup();
            *self.check_failing.lock().unwrap_or_else(|e| e.into_inner()) = shown;
        }
        if tracks {
            failing.sort();
            failing.dedup();
            let red = (failed && !failing.is_empty()).then(|| failing.clone());
            save_last_red(&self.log_dir, self.task, self.run, red.as_deref());
            *self.last_red.lock().unwrap_or_else(|e| e.into_inner()) = red;
            // A develop step's full runs are recorded, so one that goes in circles is seen
            // (s511), and gets a fresh-eyes diagnosis when it does (task 1269).
            if self.base_fold.is_some() {
                let d = &self.slots.d;
                let _ = d
                    .store
                    .put_check_run(self.task, self.run, now_ms(), !failed, &failing);
                if let Some(circle) = crate::circling::of_task(d, TaskId(self.task)) {
                    crate::repeatred::on_circling(
                        d,
                        TaskId(self.task),
                        StepRunId(self.run),
                        circle.tests,
                    );
                }
            }
        }
        if auto_narrowed {
            let n = red.as_ref().map_or(0, |r| r.len());
            lines.push(format!(
                "Your last run was red, so this re-ran the {n} tests that failed and the \
                 crates you changed. Run one unscoped run_check before you submit; it runs \
                 what your change affects, as the test step does."
            ));
        }
        if !narrowed.is_empty() && by_default {
            lines.push(format!(
                "Ran what your change affects ({}). The test step narrows the same way; the \
                 landing batch runs the whole workspace. Use full: true only if you changed \
                 something this narrowing cannot see.",
                narrowed.join("; ")
            ));
        } else if !narrowed.is_empty() {
            lines.push(format!(
                "Scoped ({}): this green covers only those tests. The test step runs what your \
                 change affects; run one unscoped run_check before you submit.",
                narrowed.join("; ")
            ));
        }
        if diag {
            lines.push(
                "Diagnostic run: only the named tests of this one suite ran, so this result is \
                 not a green of the test step, landing or any debt. The test step still runs \
                 this suite by its own selection."
                    .into(),
            );
        }
        if scope.full {
            lines.push(match &scope.why {
                Some(w) => format!("Full run (why: {w})."),
                None => "Full run. Next time give a reason with `why`; the test step runs what \
                         your change affects, so everything is rarely needed."
                    .to_string(),
            });
        }
        if light {
            lines.push(format!(
                "Fast track: ran {}; and {}. Nothing else was built or run.",
                if ran_builds.is_empty() {
                    "no build".to_string()
                } else {
                    ran_builds.join(", ")
                },
                if ran_tests.is_empty() {
                    "no test (your change adds none)".to_string()
                } else {
                    format!("only the tests your change adds: {}", ran_tests.join(", "))
                }
            ));
        }
        CheckRun::Done {
            passed: !failed,
            summary: lines.join("\n"),
        }
    }
}

/// Where the tests a run's last unscoped check failed are kept. A restart must not forget them:
/// they decide the command of the next unscoped check, so a replayed call would otherwise run a
/// different one and start its suites again (#1244).
fn last_red_file(log_dir: &Path, task: u64, run: u64) -> PathBuf {
    log_dir.join(format!("t{task}r{run}.lastred"))
}

fn save_last_red(log_dir: &Path, task: u64, run: u64, red: Option<&[String]>) {
    let path = last_red_file(log_dir, task, run);
    match red {
        Some(names) => {
            let _ = std::fs::write(path, serde_json::json!(names).to_string());
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn load_last_red(log_dir: &Path, task: u64, run: u64) -> Option<Vec<String>> {
    serde_json::from_str(&std::fs::read_to_string(last_red_file(log_dir, task, run)).ok()?).ok()
}

#[cfg(test)]
mod last_red_tests {
    use super::*;

    #[test]
    fn the_last_red_tests_of_a_run_are_read_back_until_a_green_run() {
        let d = tempfile::tempdir().unwrap();
        let names = vec!["a::b".to_string(), "c d".to_string()];
        save_last_red(d.path(), 1, 2, Some(&names));
        assert_eq!(load_last_red(d.path(), 1, 2), Some(names));
        assert_eq!(load_last_red(d.path(), 1, 3), None);
        save_last_red(d.path(), 1, 2, None);
        assert_eq!(load_last_red(d.path(), 1, 2), None);
    }
}

/// The workspace's packages and their targets in `wt`; `None` when cargo cannot say.
fn workspace_targets(wt: &std::path::Path) -> Option<Vec<crate::affected::Pkg>> {
    let out = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--offline",
        ])
        .current_dir(wt)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let meta = serde_json::from_slice(&out.stdout).ok()?;
    crate::affected::packages(&meta, &std::fs::canonicalize(wt).ok()?)
}

/// The `cargo test` argument groups for the packages a check names. `unit_pkgs` is given for a
/// `unit` check: each package then runs its unit targets only (`--lib`, or `--bins` without a
/// library), since a plain `-p` also runs integration and doc tests. A package with neither, or
/// one the list does not have, stays whole.
fn named_package_groups(
    unit_pkgs: Option<&[crate::affected::Pkg]>,
    names: &[String],
) -> Vec<String> {
    names
        .iter()
        .flat_map(|name| {
            let unit = unit_pkgs.map_or_else(Vec::new, |pkgs| {
                crate::affected::own_unit_groups(pkgs, std::slice::from_ref(name), &[])
            });
            if unit.is_empty() {
                vec![format!("-p {name}")]
            } else {
                unit
            }
        })
        .collect()
}

/// What a check asked to run, in words: "full", "changed packages", "2 packages", "tests: a, b".
fn scope_text(s: &CheckScope) -> String {
    if let Some(suite) = &s.suite {
        format!("diagnostic {suite}, tests: {}", s.tests.join(", "))
    } else if !s.tests.is_empty() {
        format!("tests: {}", s.tests.join(", "))
    } else if !s.packages.is_empty() {
        format!("{} packages", s.packages.len())
    } else if s.changed {
        "changed packages".to_string()
    } else {
        match &s.why {
            Some(w) if s.full => format!("full (why: {w})"),
            _ => "full".to_string(),
        }
    }
}

/// A header for `run_check`'s output naming the failing tests that are known red (not the
/// agent's to fix) and their fixes: read from the whole log of the run `id`, `scope` being
/// the suite or test step the ledger keeps them under.
fn known_header(d: &Daemon, log_dir: &Path, id: &str, scope: &str) -> Option<String> {
    let text = read_whole_log(&log_dir.join(format!("{id}.log")))?;
    let known = crate::knownred::known_for(&d.store, scope);
    let develop = d.store.latest_baseline(scope).ok().flatten();
    let parts: Vec<String> = [
        crate::knownred::header(&text, &known),
        crate::knownred::red_on_develop_header(&text, develop.as_ref(), &known),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// A name from a validated scope (letters, digits, `_ : . - /`), quoted all the same.
fn shell_word(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The exit-scripts command of a fast-track check: `MASON_EXIT_ONLY` names the scripts the
/// change adds or edits, so scripts/run-changed-exit-scripts.sh runs those and skips its selector.
fn light_exit_command(command: &str, exits: &[String]) -> String {
    format!("MASON_EXIT_ONLY={} {command}", shell_word(&exits.join(" ")))
}

/// An exit-scripts command with a `MASON_EXIT_ONLY` prefix is still the suite's own selection:
/// every shard's runner selects the same scripts and keeps its own share (`MASON_EXIT_SHARD`).
/// Gives the shard command the same prefix and keeps the suite's shards, so the check goes out
/// as one job per shard and not as one whole run (#1542). False when the suite has no split.
fn keep_exit_split(suite: &mut mason_testing::Suite, exits: &[String]) -> bool {
    // One shard per script, never more than the suite has (decision 2753).
    suite.shards = crate::suites::exit_shards(suite.shards, exits.len());
    if suite.shards <= 1 {
        return false;
    }
    match suite.shard_command.as_deref() {
        Some(sc) => {
            suite.shard_command = Some(light_exit_command(sc, exits));
            true
        }
        None => false,
    }
}

/// What the daemon says when a check's exit selection is empty and nothing is dispatched.
const EXIT_NO_SCRIPT: &str = "exit-scripts: no script selected, not run";

/// What a check does with the exit scripts the daemon selects for it on the coordinator.
#[derive(Debug, PartialEq, Eq)]
enum ExitCheckPlan {
    /// No script: the suite is not dispatched ("not selected", no evidence, no green).
    Skip,
    /// Every script runs: the runner keeps its own selection.
    Whole,
    /// Exactly these scripts.
    Run(Vec<String>),
}

fn exit_check_plan(sel: &crate::exitcov::Selection) -> ExitCheckPlan {
    if sel.all.is_some() {
        ExitCheckPlan::Whole
    } else if sel.picked.is_empty() {
        ExitCheckPlan::Skip
    } else {
        ExitCheckPlan::Run(sel.picked.keys().cloned().collect())
    }
}

impl CheckHandler for TestChecks {
    fn run(&self, name: &str) -> CheckRun {
        self.run_scoped(name, &CheckScope::default())
    }

    fn run_scoped(&self, name: &str, scope: &CheckScope) -> CheckRun {
        // A call with an id holds its finished suites until the agent has the answer, so a
        // replay of it (after a takeover) takes them instead of running them again (#1051).
        let _inflight = crate::update_plan::check_started(scope.call.is_some());
        let _hold = scope
            .call
            .as_ref()
            .map(|_| crate::hostedcheck::hold_results(self.task, self.run));
        let before = (name == "tests")
            .then(|| scope.call.as_deref().and_then(|c| self.known_call(c)))
            .flatten();
        self.replay
            .store(before.is_some(), std::sync::atomic::Ordering::SeqCst);
        if name == "tests" && scope.call.is_some() {
            crate::takeover_cost::check_call(&self.slots.d, before.is_some());
        }
        let note = match (&self.base_fold, name == "tests", before) {
            // The same call again: it runs on the tree it began on. The base is not folded
            // in (that would be a new tree, and every suite would run again), and the answer
            // says if the base has moved since.
            (Some((_, base)), true, Some(first)) => {
                let moved = !mason_landing::git::is_ancestor(&self.wt, base, "HEAD");
                let mut parts: Vec<String> =
                    Some(first).filter(|f| !f.is_empty()).into_iter().collect();
                if moved {
                    parts.push(format!(
                        "`{base}` has moved since this check began. It ran on your branch as it \
                         was when you called it, so what finished before the restart was kept. \
                         The next run_check merges `{base}` first if that is safe."
                    ));
                }
                (!parts.is_empty()).then(|| parts.join("\n\n"))
            }
            (Some((pid, base)), true, None) => {
                let _waiting = self
                    .slots
                    .d
                    .check_trace
                    .wait(self.task, "the base to be merged in");
                let fold = {
                    let broken = self.held_back(*pid);
                    let lock = self.slots.d.repo_lock(*pid);
                    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    crate::basefold::before_check(
                        &self.wt,
                        base,
                        broken,
                        scope.merge_base,
                        crate::basefold::FOLD_AFTER_COMMITS,
                    )
                };
                if matches!(fold, crate::basefold::BaseFold::Merged(_)) {
                    crate::takeover_cost::check_fold(&self.slots.d);
                }
                if !matches!(fold, crate::basefold::BaseFold::Current) {
                    tracing::info!(
                        task = self.task,
                        run = self.run,
                        ?fold,
                        "run_check: base fold"
                    );
                }
                let tip = mason_landing::git::run(&self.wt, &["rev-parse", base])
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let in_a_row = crate::basefold::record_fold(
                    &self.slots.d.task_dir(mason_core::TaskId(self.task)),
                    self.run,
                    &fold,
                    &tip,
                );
                let note = crate::basefold::note_bounded(base, &fold, in_a_row);
                if let Some(c) = &scope.call {
                    self.remember_call(c, note.as_deref().unwrap_or(""));
                }
                note
            }
            _ => None,
        };
        let mut r = self.check(name, scope);
        // What was merged while the check waited, told on its result (s525).
        let mut notes: Vec<String> = note.into_iter().collect();
        notes.extend(self.reds.take_notes());
        // What the red-develop watch found while the check waited or ran (#1023).
        notes.extend(
            self.slots
                .d
                .store
                .take_red_notes(self.task)
                .unwrap_or_default(),
        );
        if let (false, CheckRun::Done { passed, summary }) = (notes.is_empty(), &r) {
            r = CheckRun::Done {
                passed: *passed,
                summary: format!("{}\n\n{summary}", notes.join("\n\n")),
            };
        }
        r
    }

    fn answered(&self, name: &str, _scope: &CheckScope) {
        if name == "tests" || CHECK_NAMES.contains(&name) {
            crate::hostedcheck::answered(self.task, self.run);
        }
    }
}

impl TestChecks {
    fn call_file(&self) -> PathBuf {
        self.log_dir
            .join(format!("t{}r{}.call", self.task, self.run))
    }

    /// Is `call` the call this run's last `run_check` began with? Then it is a replay, and
    /// this is what its first run told the agent about the base fold.
    fn known_call(&self, call: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.call_file()).ok()?;
        let (id, note) = text.split_once('\n')?;
        (id == call).then(|| note.to_string())
    }

    /// Record the call and the fold note, for a replay of it.
    fn remember_call(&self, call: &str, note: &str) {
        let _ = std::fs::write(self.call_file(), format!("{call}\n{note}"));
    }

    /// The open debt that skips this task's test step, if the owner skipped it: the
    /// agent's own checks then run nothing either (s264).
    fn skipped_by_owner(&self) -> Option<u64> {
        let step = self.slots.test_step.as_deref()?;
        crate::suites::skip_for(&self.slots.d, TaskId(self.task), "", step)
    }

    /// A function that says whether the owner skipped testing for this task's suite `suite`
    /// (or its step, or all of it): `Some(note)` stops a check that waits or runs (#873).
    fn skip_stop(&self, suite: &str) -> crate::hostedcheck::StopFn {
        let (d, task, step) = (
            self.slots.d.clone(),
            TaskId(self.task),
            self.slots.test_step.clone(),
        );
        let suite = suite.to_string();
        // Also stopped when the red-develop watch folds develop in under the run (#1023).
        let folds = d.store.red_folds(task.0).unwrap_or(0);
        Arc::new(move || {
            let skipped = step.as_deref().and_then(|step| {
                crate::suites::skip_for(&d, task, &suite, step)
                    .map(|debt| format!("skipped by the owner (debt #{debt})"))
            });
            skipped.or_else(|| {
                (d.store.red_folds(task.0).unwrap_or(folds) != folds)
                    .then(|| FOLDED_STOP.to_string())
            })
        })
    }

    /// The answer of a run the agent ended early (#1610): red and unfinished. It is not
    /// written as a green, a red sighting or a known red, and no further suite starts.
    fn ended_early(&self, gen: u64) -> Option<CheckRun> {
        if !self.slots.watch.ended(gen) {
            return None;
        }
        Some(CheckRun::Done {
            passed: false,
            summary: crate::earlyred::ENDED.into(),
        })
    }

    /// The "Not run: skipped by the owner" answer when `suite` is skipped now.
    fn skipped_run(&self, suite: &str) -> Option<CheckRun> {
        let step = self.slots.test_step.as_deref()?;
        let debt = crate::suites::skip_for(&self.slots.d, TaskId(self.task), suite, step)?;
        Some(CheckRun::Done {
            passed: true,
            summary: not_run_skipped(debt, true, "The skip arrived while the check ran."),
        })
    }

    /// The answer of a check whose parts ended early, with the agent's slot taken back first as
    /// at the end of a check. Called once, after the lanes have joined: a lane that queued for
    /// the slot itself would queue beside the others. A step that is over takes none.
    fn answer_early(&self, r: CheckRun) -> CheckRun {
        if !matches!(&r, CheckRun::Done { summary, .. } if summary == STEP_OVER) {
            self.slots.take_agent_slot_back();
        }
        r
    }

    /// Conflict markers the agent's work adds to the base, as a failed check. Read from the
    /// text, so it needs no slot and answers even where testing is skipped.
    fn markers_refusal(&self) -> Option<CheckRun> {
        let (_, base) = self.base_fold.as_ref()?;
        let found = crate::markers::added_in_worktree(&self.wt, base).ok()?;
        (!found.is_empty()).then(|| CheckRun::Done {
            passed: false,
            summary: crate::markers::refusal(&found),
        })
    }

    /// Secrets and banned words the agent's work adds, as a failed check; like the markers,
    /// read from the text.
    fn content_refusal(&self) -> Option<CheckRun> {
        let (_, base) = self.base_fold.as_ref()?;
        let source = crate::contentscan::Source::new(&self.slots.d.cfg.config_dir, &self.project);
        let found = crate::contentscan::added_in_worktree(&source.rules(), &self.wt, base).ok()?;
        (!found.hits.is_empty()).then(|| CheckRun::Done {
            passed: false,
            summary: crate::contentscan::refusal(&found.hits),
        })
    }

    fn check(&self, name: &str, scope: &CheckScope) -> CheckRun {
        // This call is the newest: older calls of the task stop waiting and their runs are
        // cancelled (#1284). A replay after a restart is the same call, not a newer one.
        let (_call, older) = self.calls.begin(scope_text(scope));
        let older = if self.replay.load(std::sync::atomic::Ordering::SeqCst) {
            vec![]
        } else {
            older
        };
        let used_before = self.calls.used_total();
        crate::xcodecache::prepare(&self.slots.d, &self.xcode);
        let mut out = self.check_one(name, scope);
        if let Some(why) = superseded_now() {
            out = CheckRun::Done {
                passed: false,
                summary: format!("Cancelled, {why}."),
            };
        }
        let runs = std::mem::take(
            &mut *self
                .calls
                .cancelled
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let line = cancelled_line(&older, &runs);
        let used = self.calls.used_total();
        let ran = self
            .calls
            .used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match out {
            CheckRun::Done { passed, summary }
                if (name == "tests" || CHECK_NAMES.contains(&name)) && summary != STEP_OVER =>
            {
                let mut tail = vec![];
                tail.extend(line);
                if used > 0 {
                    tail.push(runner_line(used - used_before, &ran));
                }
                CheckRun::Done {
                    passed,
                    summary: if tail.is_empty() {
                        summary
                    } else {
                        format!("{summary}\n\n{}", tail.join("\n"))
                    },
                }
            }
            out => out,
        }
    }

    fn check_one(&self, name: &str, scope: &CheckScope) -> CheckRun {
        // On 2026-11-13 the owner skipped testing for every active task to drain the queue,
        // but their agents kept queueing `run_check` for compile slots. A skip before the
        // check, or one that ends its wait for a slot (`CheckSlots::acquire`), is answered
        // with what happened, not run. Conflict markers are answered first: with testing
        // skipped, a merge the agent resolved badly is not built or read by anything else.
        if name == "tests" && scope.suite.is_none() {
            if let Some(refusal) = self.markers_refusal().or_else(|| self.content_refusal()) {
                return refusal;
            }
        }
        // A skip does not make the change unchecked (#812): the build and the tests the change
        // adds still run, and a red of either is the agent's to fix before it submits.
        let light = (name == "tests" && scope.suite.is_none())
            .then(|| self.skipped_by_owner())
            .flatten();
        self.slots
            .light
            .store(light.is_some(), std::sync::atomic::Ordering::SeqCst);
        // The call is one entry of the round's check history, from the wait to the result.
        let entry = self
            .slots
            .d
            .check_begin(StepRunId(self.run), &scope_text(scope));
        *self.slots.check.lock().unwrap_or_else(|e| e.into_inner()) = Some(entry);
        // Counts for a takeover once it has begun to run (`swap_for`), until it ends (#1329).
        let number = call_now();
        self.slots.d.live.enter_check(
            number,
            self.task,
            self.run,
            &scope_text(scope),
            crate::daemon::now_ms(),
        );
        struct Leave<'a>(&'a Daemon, u64);
        impl Drop for Leave<'_> {
            fn drop(&mut self) {
                self.0.live.leave_check(self.1);
            }
        }
        let live = Leave(&self.slots.d, number);
        self.check_failing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let out = self.check_replaced(name, scope, light);
        // The fast-track flag, the entry and the failing list are shared: once a newer check
        // has replaced this one they are its own (#3994).
        let replaced = superseded_now().is_some();
        if !replaced {
            self.slots
                .light
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
        let out = match (light, out) {
            (Some(debt), CheckRun::Done { passed, summary }) if summary != STEP_OVER => {
                CheckRun::Done {
                    passed,
                    summary: not_run_skipped(debt, passed, &summary),
                }
            }
            (_, out) => out,
        };
        let mut open = self.slots.check.lock().unwrap_or_else(|e| e.into_inner());
        if *open == Some(entry) {
            *open = None;
        }
        drop(open);
        let failing = if replaced {
            vec![]
        } else {
            std::mem::take(&mut *self.check_failing.lock().unwrap_or_else(|e| e.into_inner()))
        };
        // Off the live list before its entry says it is over.
        drop(live);
        let result = match &out {
            CheckRun::Done { passed: true, .. } => "green",
            CheckRun::Done { summary, .. } if summary == STEP_OVER => "ended",
            _ => "red",
        };
        self.slots
            .d
            .check_edit(StepRunId(self.run), entry, |c, now| {
                c.finish(result, &failing, now)
            });
        out
    }

    /// `run_check` with `suite` and `tests` (#2074): one suite of the test step, whatever its
    /// level, runs with those filters where the suite is placed, on the agent's tree. Refused
    /// without filters (the contract does that too), for a name that is not `tests`, and for a
    /// suite the step does not list (the answer names the valid ones).
    fn run_diagnostic(&self, name: &str, scope: &CheckScope) -> CheckRun {
        let refuse = |why: String| CheckRun::Done {
            passed: false,
            summary: format!("Diagnostic run refused: {why}"),
        };
        if name != "tests" {
            return refuse(
                "a diagnostic run is `run_check` named `tests` with `suite` and `tests`.".into(),
            );
        }
        if scope.tests.is_empty() {
            return refuse(
                "it needs `tests`, 1 to 20 filters; it is not a way to run a suite whole.".into(),
            );
        }
        match &self.diag {
            Some(dev) => self.run_suites_as(dev, scope, false, Some(DIAG_KIND)),
            None => refuse("this project's test step has no suites.".into()),
        }
    }

    fn check_replaced(&self, name: &str, scope: &CheckScope, light: Option<u64>) -> CheckRun {
        let r = self.check_unskipped(name, scope, light.is_some());
        // Only a check whose wait was ended is replaced; one that ran keeps its result.
        let ended = matches!(&r, CheckRun::Done { passed: false, summary } if summary == STEP_OVER);
        match (
            name == "tests" && ended && light.is_none(),
            self.skipped_by_owner(),
        ) {
            (true, Some(debt)) => {
                // A skip that ended the wait left the agent without its slot.
                if self
                    .slots
                    .lease
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_none()
                {
                    self.slots.take_agent_slot_back();
                }
                CheckRun::Done {
                    passed: true,
                    summary: not_run_skipped(
                        debt,
                        true,
                        "The skip arrived while the check waited.",
                    ),
                }
            }
            _ => r,
        }
    }

    /// `run_check` named for a CI job the landing batch sent this task back for (decision
    /// 1329): the project's CI runs on the task's commit, and the check passes when that job
    /// does. `None` for any other name.
    fn ci_job_check(&self, name: &str) -> Option<CheckRun> {
        let d = &self.slots.d;
        let owed = crate::batch_jobs::owed(&d.task_dir(TaskId(self.task)));
        if !owed.iter().any(|j| j == name) {
            return None;
        }
        let Some(p) = self
            .base_fold
            .as_ref()
            .and_then(|(pid, _)| d.project(*pid).cloned())
        else {
            return Some(CheckRun::Done {
                passed: false,
                summary: "the project is not known here".into(),
            });
        };
        self.edit_check(|c, _| c.github = true);
        let _waiting = d.check_trace.wait(self.task, "a CI job on GitHub");
        let proof = credit_remote_wait(&self.extra, CHECK_CREDIT_EVERY, || {
            crate::batch_jobs::prove(
                d,
                &p,
                &self.wt,
                TaskId(self.task),
                &[name.to_string()],
                "check",
                &|t| d.progress_message(StepRunId(self.run), t),
            )
        });
        use crate::batch_jobs::Proof;
        Some(match proof {
            Proof::Green(summary) => CheckRun::Done {
                passed: true,
                summary,
            },
            Proof::Red(summary) | Proof::Unknown(summary) => CheckRun::Done {
                passed: false,
                summary,
            },
        })
    }

    fn check_unskipped(&self, name: &str, scope: &CheckScope, light: bool) -> CheckRun {
        if scope.suite.is_some() {
            return self.run_diagnostic(name, scope);
        }
        if name != "tests" {
            if let Some(r) = self.ci_job_check(name) {
                return r;
            }
        }
        if CHECK_NAMES.contains(&name) {
            return match &self.suites {
                Some(dev) => self.run_suites_as(dev, scope, false, Some(name)),
                None => CheckRun::Unknown,
            };
        }
        if name == GATE_CHECK {
            return match &self.suites {
                Some(dev) => self.run_suites(dev, &CheckScope::default(), false),
                None => CheckRun::Unknown,
            };
        }
        if name == "tests" {
            if let Some(dev) = &self.suites {
                // Under a skip the agent's own narrowing is not used: the run is fixed.
                let scope = if light { &CheckScope::default() } else { scope };
                return self.run_suites(dev, scope, light);
            }
        }
        let (true, Some(cmds)) = (name == "tests", &self.cmd) else {
            return CheckRun::Unknown;
        };
        // No suites: the one command has no way to narrow, so it runs whole, and a green of
        // it is the full command's green (the reuse below is of that only).
        let whole = if scope.is_empty() {
            ""
        } else {
            "Scope ignored: this project has no suite that can narrow, so the whole command ran.\n"
        };
        let over = || CheckRun::Done {
            passed: false,
            summary: STEP_OVER.into(),
        };
        // The exact content tree and command already went green (here, in the test step or in
        // landing's re-test): the answer is that result, and nothing runs.
        let key = crate::cmdreuse::command_key(cmds.build.as_deref(), &cmds.test);
        let mut ctree = crate::cmdreuse::content_tree(&self.wt);
        if let Some(src) = ctree
            .as_deref()
            .and_then(|t| crate::cmdreuse::green_for(&self.slots.d, t, &key))
        {
            return CheckRun::Done {
                passed: true,
                summary: format!(
                    "Green for this exact tree and command already ({src}); the tests were not run again."
                ),
            };
        }
        // Under a step host, so that a restarted daemon finds the run again.
        // Read when a spec is made: a merge while a check waited changes the tree.
        let spec = |prefix: String, cmd: &str, uses: &std::collections::BTreeMap<String, u32>| {
            crate::hostedcheck::CheckSpec {
                id_prefix: prefix,
                log_dir: self.log_dir.clone(),
                cmd: cmd.to_string(),
                build: None,
                cwd: self.wt.clone(),
                env: [("MASON_HELD".to_string(), held_text(uses))]
                    .into_iter()
                    .chain(self.xcode.clone())
                    .collect(),
                limit: self.timeout,
                tree: crate::hostedcheck::tree_key(&self.wt),
                holds: uses.clone(),
                label: format!("#{} check", self.task),
                stop: Some(self.slots.run_over(0)),
                place: None,
                global: true,
                reuse_delivered: false,
            }
        };
        let merges = self.merges();
        // On GitHub the build is part of the same run as the tests (#771): a second runner
        // starts from nothing and would compile everything again.
        let mut folded: Option<String> = None;
        // A build first, holding one `compile` slot; the tests then hold the
        // rest of what the test step uses.
        let uses = match &cmds.build {
            None => self.slots.test_uses.clone(),
            Some(build) if build_reused(&self.slots.d, ctree.as_deref(), build, &self.wt) => {
                tracing::info!(wt = %self.wt.display(), "build already passed for this tree; reused");
                tests_uses(&self.slots.test_uses)
            }
            Some(build)
                if {
                    let t = spec(self.id_prefix.clone(), &cmds.test, &self.slots.test_uses);
                    let b = spec(format!("{}build", self.id_prefix), build, &build_uses());
                    !crate::hostedcheck::pending(&self.slots.d, &b)
                        && crate::hostedcheck::goes_remote(&self.slots.d, &t)
                } =>
            {
                folded = Some(build.clone());
                tests_uses(&self.slots.test_uses)
            }
            Some(build) => {
                let bspec = spec(format!("{}build", self.id_prefix), build, &build_uses());
                let want = want_of(&self.slots.d, &bspec);
                self.phase(mason_core::checks::CheckPhase::Waiting);
                let swapped = self.queued(|| {
                    self.slots
                        .swap_for(want, &bspec.id_prefix, &build_uses(), None)
                });
                let Ok(lease) = swapped else {
                    return over();
                };
                let bspec = if self.merges() == merges {
                    bspec
                } else {
                    ctree = crate::cmdreuse::content_tree(&self.wt);
                    spec(format!("{}build", self.id_prefix), build, &build_uses())
                };
                self.phase(mason_core::checks::CheckPhase::Building);
                let grant = grant_of(lease);
                let bpr = self.build_progress("tests");
                // A run that waits again at its place (#822) waits inside this call.
                let res = self.remote_credited(&bspec, || {
                    crate::hostedcheck::run_with(&self.slots.d, &bspec, bpr.as_ref(), &grant)
                });
                drop(grant);
                if let Some(t) = ctree.as_deref() {
                    let bk = crate::cmdreuse::build_key(build);
                    match &res {
                        Ok(o) if o.passed => {
                            crate::cmdreuse::record_build_green(&self.slots.d, t, &bk, &self.wt)
                        }
                        _ => crate::cmdreuse::record_build_red(&self.slots.d, t, &bk, &self.wt),
                    }
                }
                match res {
                    Ok(o) if o.passed => {}
                    Ok(o) => {
                        self.slots.take_agent_slot_back();
                        return CheckRun::Done {
                            passed: false,
                            summary: if o.timed_out {
                                format!(
                                    "Building the tests did not finish within {} s and was stopped. Last output:\n{}",
                                    self.timeout.as_secs(),
                                    o.output
                                )
                            } else {
                                format!("Building the tests failed. Last output:\n{}", o.output)
                            },
                        };
                    }
                    Err(e) => {
                        self.slots.take_agent_slot_back();
                        return CheckRun::Done {
                            passed: false,
                            summary: format!("Building the tests did not give a result: {e}"),
                        };
                    }
                }
                tests_uses(&self.slots.test_uses)
            }
        };
        if light {
            // The tests of a project without suites cannot be told apart by name here.
            self.slots.take_agent_slot_back();
            return CheckRun::Done {
                passed: true,
                summary: "Built; this project has no suites to pick the tests your change adds."
                    .into(),
            };
        }
        let with_build = |mut s: crate::hostedcheck::CheckSpec| {
            s.build = folded.clone();
            s
        };
        let tspec = with_build(spec(self.id_prefix.clone(), &cmds.test, &uses));

        // The same call sent again after a restart attaches to the run already
        // going (or takes its result) at once: it starts nothing, so it does not
        // queue behind other work for a slot the run it joins already took.
        let want = want_of(&self.slots.d, &tspec);
        let swapped = self.queued(|| self.slots.swap_for(want, &tspec.id_prefix, &uses, None));
        let Ok(test_lease) = swapped else {
            return over();
        };
        let grant = grant_of(test_lease);
        let tspec = if self.merges() == merges {
            tspec
        } else {
            ctree = crate::cmdreuse::content_tree(&self.wt);
            with_build(spec(self.id_prefix.clone(), &cmds.test, &uses))
        };
        self.phase(mason_core::checks::CheckPhase::Running);
        let pr = self.check_progress("check tests", None, 0);
        let began = Instant::now();
        let res = self.remote_credited(&tspec, || {
            crate::hostedcheck::run_with(&self.slots.d, &tspec, pr.as_ref(), &grant)
        });
        drop(grant);
        self.calls
            .add_used("tests", began.elapsed().as_millis() as u64);
        self.slots.take_agent_slot_back();
        if stopped_by_fold(&res) {
            return self.check_unskipped(name, scope, light);
        }
        // The build ran inside this run: what it says of the build is recorded for the tree.
        if let (Some(build), Ok(o), Some(t)) = (&folded, &res, &ctree) {
            let bk = crate::cmdreuse::build_key(build);
            if o.passed || o.phase.as_deref() == Some("run") {
                crate::cmdreuse::record_build_green(&self.slots.d, t, &bk, &self.wt);
            } else if o.phase.as_deref() == Some("build") {
                crate::cmdreuse::record_build_red(&self.slots.d, t, &bk, &self.wt);
            }
        }
        if let (Ok(o), Some(t)) = (&res, &ctree) {
            if o.passed {
                let src = format!("run_check of task #{}, run {}", self.task, self.run);
                crate::cmdreuse::record_green(&self.slots.d, t, &key, &src);
            }
        }
        let step = self.slots.test_step.as_deref().unwrap_or("test");
        match &res {
            Ok(o) if o.passed => self.reds.passed(step),
            Ok(o) => self.remember_red(step, &o.id),
            Err(_) => {}
        }
        // A red build of a folded run reads as the separate build did.
        if let (Some(_), Ok(o)) = (&folded, &res) {
            if !o.passed && o.phase.as_deref() == Some("build") {
                return CheckRun::Done {
                    passed: false,
                    summary: if o.timed_out {
                        format!(
                            "Building the tests did not finish within {} s and was stopped. Last output:\n{}",
                            self.timeout.as_secs(),
                            o.output
                        )
                    } else {
                        format!("Building the tests failed. Last output:\n{}", o.output)
                    },
                };
            }
        }
        let header = match &res {
            Ok(o) if !o.passed => known_header(&self.slots.d, &self.log_dir, &o.id, step)
                .map(|h| format!("{h}\n\n"))
                .unwrap_or_default(),
            _ => String::new(),
        };
        match res {
            Ok(o) => CheckRun::Done {
                passed: o.passed,
                summary: header
                    + &{
                        let digest = if o.passed {
                            String::new()
                        } else {
                            crate::rerun::failure_digest(
                                &read_whole_log(&self.log_dir.join(format!("{}.log", o.id)))
                                    .unwrap_or_else(|| o.full.clone()),
                            )
                        };
                        if o.timed_out {
                            format!(
                                "The tests did not finish within {} s and were stopped. {digest}Last output:\n{}",
                                self.timeout.as_secs(),
                                o.output
                            )
                        } else {
                            format!("{whole}{digest}Last output:\n{}", o.output)
                        }
                    },
            },
            Err(e) => CheckRun::Done {
                passed: false,
                summary: format!("The check did not give a result: {e}"),
            },
        }
    }
}

/// The agent session slot (`llm:<provider>` of the project's account) for a read-only session
/// outside the graph, a diagnosis (s250): the same units an agent step of the same model takes,
/// without `compile` or `test-suite`. It waits like any other request, and is given back when
/// the lease is dropped.
pub(crate) fn acquire_llm(c: &Ctx) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    acquire_llm_on(c, &c.project.account)
}

/// [`acquire_llm`] for a session on `account`.
pub(crate) fn acquire_llm_on(
    c: &Ctx,
    account: &str,
) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    let d = &c.d;
    let t = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&c.task).cloned())
        .ok_or(crate::sched::Cancelled)?;
    let needs = crate::sched::needs_of(&std::collections::BTreeMap::new(), Some(account));
    let rank = d.rank_for(&t, &c.def, &c.step.name);
    // The wait ends when the task is closed or has gone on too long (#2922); the caller then
    // leaves a "no session started" row or skips the session.
    d.broker.acquire(
        c.task,
        &format!("#{} diagnosis", c.task.0),
        rank,
        needs,
        &crate::fallback::slot_alive(d, c.task),
        &mut |_why| {},
    )
}

/// What `run_check` holds while it runs. The agent does nothing but wait for a
/// check, so its LLM session slot goes to a task that can use it, and the check
/// queues for what the test step `uses`, as the test step does. The time spent
/// in that queue is outside the check's timeout.
/// Run `wait` (a `run_check` queueing for its slots), adding the time it takes to `extra`
/// every `every` while it waits and the rest when it returns (s417). Before, the whole wait
/// was added at the end, so a daemon restart during a long wait lost all of it.
fn credit_wait<T>(
    extra: &mason_adapter_api::DeadlineExtra,
    every: Duration,
    wait: impl FnOnce() -> T,
) -> T {
    credit_wait_with(&|d| extra.add(d), every, wait)
}

/// Sets a flag when dropped, also on unwind: a scoped ticker watching the flag ends when the
/// work it ticks for panics, so the panic reaches the job's `catch_unwind` (#2926).
pub(crate) struct SetOnDrop<'a>(pub(crate) &'a std::sync::atomic::AtomicBool);

impl Drop for SetOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

fn credit_wait_with<T>(
    add: &(dyn Fn(Duration) + Sync),
    every: Duration,
    wait: impl FnOnce() -> T,
) -> T {
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        let ticker = s.spawn(|| {
            let mut last = Instant::now();
            let nap = every.clamp(Duration::from_millis(10), Duration::from_millis(500));
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(nap);
                if last.elapsed() >= every {
                    add(last.elapsed());
                    last = Instant::now();
                }
            }
            last
        });
        let guard = SetOnDrop(&done);
        let out = wait();
        drop(guard);
        let last = ticker.join().unwrap_or_else(|_| Instant::now());
        add(last.elapsed());
        out
    })
}

/// [`credit_wait`] for time spent on GitHub: added to the deadline's GitHub part too.
fn credit_remote_wait<T>(
    extra: &mason_adapter_api::DeadlineExtra,
    every: Duration,
    wait: impl FnOnce() -> T,
) -> T {
    credit_wait_with(&|d| extra.add_remote(d), every, wait)
}

/// The stop note of a check that ran on a tree from before develop was folded in (#1023).
const ENDED_STOP: &str = "stopped: ended early after a failure, by a call on a changed tree";
const FOLDED_STOP: &str = "stopped: develop was merged into your branch while the check ran";

/// Was this run stopped because the red-develop watch folded develop in under it?
fn stopped_by_fold(res: &Result<crate::hostedcheck::CheckOutcome, String>) -> bool {
    matches!(res, Ok(o) if o.stopped.as_deref() == Some(FOLDED_STOP))
}

/// What a passing check's line says of a run that waited again at its place in line (#822):
/// the retry notes lead the output, and their number is how often it waited.
fn waited_again_note(output: &str) -> String {
    let n = output
        .lines()
        .take_while(|l| l.starts_with('('))
        .filter(|l| l.contains("waiting again at its place in line"))
        .count();
    match n {
        0 => String::new(),
        1 => "; GitHub gave no result once, so the run waited again at its place in line".into(),
        n => format!(
            "; GitHub gave no result {n} times, so the run waited again at its place in line each time"
        ),
    }
}

/// The note a check's stop hook gives (#823): `Some` once the task's open run is no longer the
/// check's own (`open` is `Some(false)`); `None` while it is open or the world cannot be read.
fn run_over_note(open: Option<bool>, task: u64) -> Option<String> {
    (open == Some(false))
        .then(|| format!("cancelled (#{task}): its step ended or the task was skipped"))
}

struct CheckSlots {
    d: Arc<Daemon>,
    task: TaskId,
    run: StepRunId,
    def: Arc<Definition>,
    step: String,
    account: String,
    agent_uses: std::collections::BTreeMap<String, u32>,
    /// The test step's `uses`, without device pools: a check runs no suite.
    test_uses: std::collections::BTreeMap<String, u32>,
    /// The test step's name: a check queues as the test step's work, which it
    /// is, not as the develop step's. Ranked as develop it came after every test
    /// and landing of every other task, and waited hours for a slot.
    test_step: Option<String>,
    lease: StepLease,
    /// The entry of the check history that a queue for slots belongs to, while one is going.
    check: std::sync::Mutex<Option<usize>>,
    /// A fast-track check is going (the testing is skipped, #812): the skip does not end its wait.
    light: std::sync::atomic::AtomicBool,
    /// The second develop attempt's (task 1392): its leases never take the step's place.
    beside: bool,
    /// No agent waits for the check (an attempt's verdict): no session slot is taken back.
    no_agent: bool,
    /// Failures seen while a check runs, and runs ended early (#1610).
    watch: Arc<crate::earlyred::Watch>,
}

impl CheckSlots {
    /// A stop hook for the agent's checks (#823): fires once the task's open run is no longer
    /// this run (the step ended, or the task was skipped, cancelled or landed), so a check on
    /// GitHub is cancelled then and not left holding a runner until a restart.
    fn run_over(&self, gen: u64) -> crate::hostedcheck::StopFn {
        let (d, task, run) = (self.d.clone(), self.task, self.run);
        let watch = self.watch.clone();
        // The folds of the red-develop watch when this run was set up: one more means develop was
        // merged into the tree under a run that started before it (#1023), so the run is stopped
        // and made again on the folded tree.
        let folds = d.store.red_folds(task.0).unwrap_or(0);
        std::sync::Arc::new(move || {
            run_over_note(
                d.world().map(|w| w.open_run(task) == Some(run)).ok(),
                task.0,
            )
            .or_else(|| {
                (d.store.red_folds(task.0).unwrap_or(folds) != folds)
                    .then(|| FOLDED_STOP.to_string())
            })
            .or_else(|| watch.ended(gen).then(|| ENDED_STOP.to_string()))
        })
    }

    fn new(c: &Ctx) -> CheckSlots {
        let test = c.def.steps.iter().find(|s| s.kind == StepType::Test);
        let test_uses = test
            .map(|s| s.uses.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, n)| *n > 0 && !k.starts_with("device:") && !k.starts_with("llm:"))
            .collect();
        CheckSlots {
            d: c.d.clone(),
            task: c.task,
            run: c.run,
            def: c.def.clone(),
            step: c.step.name.clone(),
            account: c.project.account.clone(),
            agent_uses: c.step.uses.clone(),
            test_uses,
            test_step: test.map(|s| s.name.clone()),
            lease: c.lease.clone(),
            check: Default::default(),
            light: Default::default(),
            beside: c.alt,
            no_agent: false,
            watch: Default::default(),
        }
    }

    fn acquire(
        &self,
        needs: mason_scheduler::Needs,
        as_step: &str,
        end_on_skip: bool,
        expected_ms: Option<u64>,
        leave: Option<&dyn Fn() -> bool>,
        once: bool,
    ) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
        let d = &self.d;
        let t = d
            .world()
            .ok()
            .and_then(|w| w.tasks.get(&self.task).cloned())
            .ok_or(crate::sched::Cancelled)?;
        // A check goes after a landing and before a test step for runner units; with local
        // slots it still ranks as the agent's step (s262).
        let rank = d.rank_for(&t, &self.def, as_step).check();
        let (d2, task, run) = (d.clone(), self.task, self.run);
        // A newer call of the same task ends this wait (#1284): the call is read here, on its thread.
        let newer = MY_CALL.with(|c| c.borrow().clone());
        let test_step = self
            .test_step
            .clone()
            .filter(|_| end_on_skip && !self.light.load(std::sync::atomic::Ordering::SeqCst));
        // A skip of the task's test step ends a check's wait too: the check then says so.
        let wanted = move || {
            !d2.is_shutting_down()
                && newer.as_ref().is_none_or(|(calls, n)| {
                    calls.latest.load(std::sync::atomic::Ordering::SeqCst) == *n
                })
                && d2
                    .world()
                    .map(|w| w.open_run(task) == Some(run))
                    .unwrap_or(true)
                && test_step
                    .as_deref()
                    .is_none_or(|s| crate::suites::skip_for(&d2, task, "", s).is_none())
        };
        // `leave` ends the wait without the run being over: the caller has a better place to
        // wait. Asked only while the run is still wanted, so a skip is never read as a move.
        let alive = || wanted() && !leave.is_some_and(|f| f());
        // The wait shows on the task, as a step's does: a check that queued
        // used to leave the task reading "running" for hours.
        let asked = needs.clone();
        // With how long it is expected to hold the slots, a check may run while the machine
        // drains for an exclusive request, if it will be done in time (s385, s422).
        // A check waiting for runner units says so in its label, for `mason resources`.
        let label = if asked
            .amounts
            .keys()
            .any(|k| mason_scheduler::is_gha_pool(k))
        {
            format!("#{} check", self.task)
        } else {
            format!("#{}", self.task)
        };
        if once {
            return if self.beside {
                d.broker.try_acquire_beside(self.task, &label, rank, needs)
            } else {
                d.broker
                    .try_acquire_expecting(self.task, &label, rank, needs, expected_ms)
            };
        }
        let mut wait = crate::stepwait::Waiting::new(d, task, run, None);
        let lease = d.broker.acquire_expecting(
            self.task,
            &label,
            rank,
            needs,
            &alive,
            &mut |why| {
                let text = crate::targets::wait_text(d, &asked, why);
                // The check in hand shows the same wait text as the task does.
                let open = *self.check.lock().unwrap_or_else(|e| e.into_inner());
                if let (true, Some(i)) = (end_on_skip, open) {
                    let t = text.clone();
                    d.check_edit(run, i, move |c, now| {
                        c.enter(mason_core::checks::CheckPhase::Waiting, now);
                        c.wait = t;
                    });
                }
                wait.say(text, Some(crate::targets::wait_class(d, &asked, task)));
            },
            self.beside,
            expected_ms,
        );
        wait.end();
        lease
    }

    /// Give the agent's slot back (if it still holds it) and queue for what `want` says: the
    /// slots of `uses` (what the tests use, or a build's `compile` slot) for a run here, the
    /// runner units for a run that goes to GitHub (#818), or nothing for a run that attaches
    /// to one already out.
    fn swap_for(
        &self,
        want: Want,
        run_prefix: &str,
        uses: &std::collections::BTreeMap<String, u32>,
        expected_ms: Option<u64>,
    ) -> Result<Option<crate::sched::Lease>, crate::sched::Cancelled> {
        let want_place = match &want {
            Want::Nothing | Want::Pool(_) | Want::PoolOrNode(..) => Some("GitHub".to_string()),
            Want::Node(u) => u.keys().next().cloned(),
            Want::Slots => None,
        };
        let (queue, pool, node, hop) = match want {
            Want::Nothing => (false, None, None, None),
            Want::Slots => (true, None, None, None),
            Want::Pool(u) => (true, Some(u), None, None),
            Want::PoolOrNode(u, h) => (true, Some(u), None, Some(h)),
            Want::Node(u) => (true, None, Some(u), None),
        };
        // A slot given back for a command of the agent's own stays given back: the check's now.
        let away = !self.beside && self.d.take_over_own_wait(self.task);
        let held = self.lease.lock().unwrap_or_else(|e| e.into_inner()).take();
        if held.is_some() || away {
            // Parked on a check: the session is free for others while it waits (#765). The
            // task is not parked while its first attempt may still hold a session.
            if !self.beside {
                self.d.set_parked(self.task, true);
            }
            drop(held);
            self.d.admit();
        }
        // The door of a takeover (#1329): a check that has not begun waits while one drains,
        // before it queues; a later phase of one that has begun goes on.
        let number = call_now();
        if !self.d.live.check_has_begun(number) {
            let d = &self.d;
            // One expected to end inside the drain's own wait starts all the same.
            let expected = d
                .landing
                .draining()
                .then(|| crate::drainfill::typical_check(d, self.task))
                .flatten();
            let door = crate::takeover_cost::door_enter("check", self.task.0);
            let waiting = d
                .check_trace
                .wait(self.task.0, "a daemon takeover to drain");
            let (ok, held) = crate::livework::Live::hold_new_timed(
                &|| d.landing.holds_work(expected),
                &|| {
                    d.world()
                        .map(|w| w.open_run(self.task) == Some(self.run))
                        .unwrap_or(true)
                },
                &crate::daemon::now_ms,
                &|| std::thread::sleep(std::time::Duration::from_millis(200)),
            );
            drop(waiting);
            crate::takeover_cost::door_leave(door, held);
            if !ok {
                return Err(crate::sched::Cancelled);
            }
            let place = match &want_place {
                Some(p) => p.clone(),
                None => "here".to_string(),
            };
            d.live.begin_check(number, &place, crate::daemon::now_ms());
        }
        if !queue || (pool.is_none() && uses.is_empty()) {
            return Ok(None);
        }
        // A check bound for GitHub takes no slot of this machine, but it waits here for its
        // runner units and is pushed once they are granted. A daemon that restarted counted the
        // units of this check's run still out: they are its own, and its lease takes them over.
        let pooled: std::collections::BTreeMap<String, u32>;
        // A check bound for GitHub asks for 1 to N runner units and splits into what it is given.
        let flexible = pool.is_some();
        let uses = match (pool, node) {
            (Some(units), _) => {
                pooled = units;
                self.d
                    .broker
                    .take_over_remote_where(&|k| run_of_prefix(k, run_prefix));
                &pooled
            }
            // Bound for a node: its one unit there, none of this machine's slots.
            (None, Some(units)) => {
                pooled = units;
                &pooled
            }
            (None, None) => uses,
        };
        for name in uses.keys() {
            self.d
                .broker
                .declare(name, self.def.resources.get(name).copied().unwrap_or(1));
        }
        // A check shares its task's place in every queue (#1273): the rank orders by the task's
        // priority and start, so the step it is ranked as does not matter. It is still ranked
        // as the agent's own step; the wait is added back to the agent's deadline (`extra`).
        let needs = crate::sched::needs_of(uses, None);
        let needs = if flexible { needs.flexible() } else { needs };
        let rank_step = check_rank_step(&self.step, self.test_step.as_deref());
        let Some(hop) = hop else {
            return self
                .acquire(needs, rank_step, true, expected_ms, None, false)
                .map(Some);
        };
        // Placed on GitHub, but a node may have had no room when it queued: while it waits for
        // runner units it takes a node's free unit instead, and holds that.
        pool_or_node(
            &*hop,
            HOP_EVERY,
            |leave| {
                self.acquire(
                    needs.clone(),
                    rank_step,
                    true,
                    expected_ms,
                    Some(leave),
                    false,
                )
            },
            |units| {
                for name in units.keys() {
                    self.d
                        .broker
                        .declare(name, self.def.resources.get(name).copied().unwrap_or(1));
                }
                self.acquire(
                    crate::sched::needs_of(&units, None),
                    rank_step,
                    true,
                    expected_ms,
                    None,
                    true,
                )
            },
        )
        .map(Some)
    }

    /// The agent waits on a check again (a second call that attaches to the run still going):
    /// its slot goes back, as at the start of a check. Nothing if it holds none.
    fn give_agent_slot_back(&self) {
        if self.no_agent {
            return;
        }
        let held = self.lease.lock().unwrap_or_else(|e| e.into_inner()).take();
        if held.is_some() {
            if !self.beside {
                self.d.set_parked(self.task, true);
            }
            drop(held);
            self.d.admit();
        }
    }

    /// The agent's slot for a short turn that renews its prompt cache (#1525): queued for like
    /// any session, but for no longer than `budget`, since a turn that starts after the cache
    /// has lapsed renews nothing. False: not in time, and the agent holds none.
    fn retake_within(&self, budget: Duration) -> bool {
        if self.no_agent
            || self
                .lease
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
        {
            return true;
        }
        if !self.beside {
            self.d.set_parked(self.task, false);
        }
        self.d.admit();
        let began = std::time::Instant::now();
        let out_of_time = move || began.elapsed() >= budget;
        let needs = crate::sched::needs_of(&self.agent_uses, Some(&self.account));
        match self.acquire(needs, &self.step, false, None, Some(&out_of_time), false) {
            Ok(l) => {
                *self.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
                true
            }
            Err(_) => {
                if !self.beside {
                    self.d.set_parked(self.task, true);
                }
                false
            }
        }
    }

    /// Queue for the agent's slot again, before the agent is told the result.
    fn take_agent_slot_back(&self) {
        // A replaced check queues for no slot: the newer one takes it back at its end (#3994).
        if self.no_agent || superseded_now().is_some() {
            return;
        }
        // Already holds one (an interim turn took it while the check went on).
        if self
            .lease
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return;
        }
        let _waiting = self
            .d
            .check_trace
            .wait(self.task.0, "the agent's session slot");
        if !self.beside {
            self.d.take_over_own_wait(self.task);
        }
        // No longer parked: from here the task counts as waiting for its session, which
        // keeps a new admission from taking it.
        self.d.set_parked(self.task, false);
        self.d.admit();
        // Many agents returning together take their slots a few at a time (#1526). The wait
        // ends with the step, a newer check of the task or the daemon.
        self.d.pace_resume(self.task, &|| {
            !self.d.is_shutting_down()
                && superseded_now().is_none()
                && self
                    .d
                    .world()
                    .map(|w| w.open_run(self.task) == Some(self.run))
                    .unwrap_or(true)
        });
        let needs = crate::sched::needs_of(&self.agent_uses, Some(&self.account));
        if let Ok(l) = self.acquire(needs, &self.step, false, None, None, false) {
            *self.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
        }
    }
}

/// The agent's slot of a develop run's checks, as the long-wait wrapper takes and gives it.
struct SlotHandle(Arc<TestChecks>);

impl crate::longwait::AgentSlot for SlotHandle {
    fn give_back(&self) {
        self.0.slots.give_agent_slot_back();
    }

    fn retake_within(&self, budget: Duration) -> bool {
        self.0.slots.retake_within(budget)
    }
}

/// What the long wait's watchdog and interim answer see of a develop run's check (#4812).
struct CheckProbe(Arc<TestChecks>);

impl crate::longwait::Probe for CheckProbe {
    fn begin(&self) {
        self.0.slots.d.check_trace.begin(self.0.task);
    }

    fn standing(&self) -> crate::longwait::Standing {
        use crate::longwait::Standing;
        let (d, task) = (&self.0.slots.d, self.0.task);
        let seen = d.check_trace.look(task);
        let now = crate::daemon::now_ms();
        if seen.running {
            return Standing::Running {
                for_ms: now.saturating_sub(seen.first_ms.unwrap_or(now)),
            };
        }
        let broker = d.broker.task_standing(TaskId(task));
        if let Some(q) = broker.queued {
            return Standing::Queued {
                class: q.class,
                place: q.place,
                for_ms: now.saturating_sub(q.since_ms),
                why: q.why,
                ran: seen.first_ms.is_some(),
            };
        }
        match seen.waiting {
            Some(on) => Standing::Waiting { on: on.into() },
            None if !broker.held.is_empty() => Standing::Holding,
            None => Standing::Nothing,
        }
    }

    fn holds(&self) -> String {
        let broker = self.0.slots.d.broker.task_standing(TaskId(self.0.task));
        let list = |v: &[String]| match v.is_empty() {
            true => "nothing".to_string(),
            false => v.join(", "),
        };
        format!(
            "leases held: {}; requests waiting: {}",
            list(&broker.held),
            list(&broker.waiting)
        )
    }

    fn abandon(&self) {
        let (task, run) = (TaskId(self.0.task), StepRunId(self.0.run));
        crate::stepwait::clear(&self.0.slots.d, task, run);
    }
}

/// What a check's phase asks the broker for before it runs (#818).
pub enum Want {
    /// Attaches to a run of the same tree already out: nothing.
    Nothing,
    /// Runs here: the slots it uses.
    Slots,
    /// Goes to GitHub: these runner units, and no slot of this machine.
    Pool(std::collections::BTreeMap<String, u32>),
    /// Goes to GitHub, but a node may take it while it waits for those units: if one has room
    /// for it (the suite and project may use nodes) it holds that node's unit instead, and no
    /// runner unit.
    PoolOrNode(
        std::collections::BTreeMap<String, u32>,
        crate::hostedcheck::NodeHop,
    ),
    /// Goes to a node: that node's unit, and no slot of this machine. Nothing here waits on the
    /// `test-suite` limit or the CPU and heat holds; a run the node gives back asks for its local
    /// slots then (`remote::fallback_lease_under`).
    Node(std::collections::BTreeMap<String, u32>),
}

impl Want {
    /// What the check asks the broker for when the slots it would use here are `uses`: those
    /// slots for a run here, only runner or node units for a run that leaves this machine, and
    /// nothing for one that attaches to a run already out.
    pub fn asks(
        &self,
        uses: &std::collections::BTreeMap<String, u32>,
    ) -> std::collections::BTreeMap<String, u32> {
        match self {
            Want::Nothing => Default::default(),
            Want::Slots => uses.clone(),
            Want::Pool(u) | Want::PoolOrNode(u, _) | Want::Node(u) => u.clone(),
        }
    }
}

/// What `spec` asks for: nothing if it attaches to a pending run, the runner units of its jobs
/// if it goes to GitHub, else its local slots.
pub fn want_of(d: &Arc<Daemon>, spec: &crate::hostedcheck::CheckSpec) -> Want {
    // A run already dispatched is followed, not queued for: its units stay counted (#1957).
    if crate::hostedcheck::pending(d, spec) || crate::hostedcheck::out_run_recorded(spec) {
        Want::Nothing
    } else if let Some(u) = crate::hostedcheck::pool_units(d, spec) {
        match crate::hostedcheck::node_hop(d, spec) {
            Some(h) => Want::PoolOrNode(u, h),
            None => Want::Pool(u),
        }
    } else if let Some(u) = crate::hostedcheck::node_units(d, spec) {
        Want::Node(u)
    } else if crate::place::coordinator_only(d) {
        // A check nothing can place yet holds nothing of this Mac; it waits and says why.
        Want::Nothing
    } else {
        Want::Slots
    }
}

/// How often a check waiting for runner units looks for a node with room.
pub(crate) const HOP_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// A check queued for GitHub waits for runner units, and moves to a node when one has room.
/// `wait_pool` waits for the runner units; it is handed a `leave` function that ends the wait
/// (as a cancelled one) once `hop` names a node unit, looked at most every `every`. `try_node`
/// takes that unit if it is still free. A unit that someone else took first sends the check back
/// to waiting for runners. Any other end of the wait is the caller's to hear: the run is over.
pub fn pool_or_node<L>(
    hop: &dyn Fn() -> Option<std::collections::BTreeMap<String, u32>>,
    every: std::time::Duration,
    mut wait_pool: impl FnMut(&dyn Fn() -> bool) -> Result<L, crate::sched::Cancelled>,
    mut try_node: impl FnMut(
        std::collections::BTreeMap<String, u32>,
    ) -> Result<L, crate::sched::Cancelled>,
) -> Result<L, crate::sched::Cancelled> {
    loop {
        let found: std::cell::RefCell<Option<std::collections::BTreeMap<String, u32>>> =
            Default::default();
        let looked: std::cell::Cell<Option<std::time::Instant>> = Default::default();
        let leave = || {
            if found.borrow().is_some() {
                return true;
            }
            if looked.get().is_some_and(|t| t.elapsed() < every) {
                return false;
            }
            looked.set(Some(std::time::Instant::now()));
            let units = hop();
            let some = units.is_some();
            *found.borrow_mut() = units;
            some
        };
        match wait_pool(&leave) {
            Ok(l) => return Ok(l),
            Err(e) => match found.take() {
                None => return Err(e),
                Some(units) => {
                    if let Ok(l) = try_node(units) {
                        return Ok(l);
                    }
                }
            },
        }
    }
}

/// The grant a check pushes with: its lease, or nothing new when it attaches to a run out.
fn grant_of(lease: Option<crate::sched::Lease>) -> crate::remote::Grant {
    lease.map_or_else(crate::remote::Grant::attached, crate::remote::Grant::of)
}

/// Is `key` the id of a run numbered after `prefix` (`t5r7-check` then `t5r7-check0`)?
pub(crate) fn run_of_prefix(key: &str, prefix: &str) -> bool {
    !prefix.is_empty()
        && key
            .strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The step a `run_check` is ranked as: the agent's own, never the test step it
/// runs the commands of (see `CheckSlots::swap_for`).
fn check_rank_step<'a>(agent_step: &'a str, _test_step: Option<&'a str>) -> &'a str {
    agent_step
}

/// What a check says when its wait for a slot was ended.
const STEP_OVER: &str = "The step is over; the check did not run.";

/// What a `run_check` says when the owner skipped the task's testing (s264, #812). The skip
/// does not skip the change's own build or the tests it adds: `ran` says what those found.
fn not_run_skipped(debt: u64, passed: bool, ran: &str) -> String {
    format!(
        "Not run: the owner skipped testing for this task (debt #{debt}), so the rest of the \
         suite was not run; only the build and the tests your change adds are checked here \
         ({}).\n{ran}\n\
         A green says nothing about the rest, and you are the only full check your change gets \
         before landing builds the batch. Reread each file where you merged or resolved a \
         conflict (a conflict marker left in one is refused) and check that each call you touched \
         still matches what it calls on the base. Then finish it and submit.",
        if passed { "green" } else { "RED: fix it first" }
    )
}

/// Asked at submission time: is this the analyst's task? Asked then, not when the step starts,
/// because the schedule row that says so is written just after the task is filed.
type IsAnalyst = Box<dyn Fn() -> bool + Send + Sync>;

/// Proof before acceptance: the submitted commit really is the tip of the
/// task's branch, the tree is clean, the branch has work in it, and if the
/// change edits the pipeline's own definition, the new one is valid. (The
/// definition that judges *this* task is the pinned one, never the edited one:
/// a change cannot relax the gates it is judged by.)
///
/// The analyst's task is told to commit nothing and to leave its findings in
/// [`crate::introspect::ANALYST_FILE`], and its branch is never merged: for it alone, that
/// untracked file does not make the tree dirty and a branch with no commits is accepted.
#[allow(clippy::too_many_arguments)]
fn change_validator(
    wt: PathBuf,
    base_ref: String,
    branch: String,
    caps: mason_definition::Capabilities,
    weakening: Option<WeakeningCheck>,
    planned: Option<PlannedChange>,
    content: crate::contentscan::Source,
    is_analyst: IsAnalyst,
    credit: Option<crate::commit_credit::Check>,
) -> Validator {
    let warned = std::sync::atomic::AtomicBool::new(false);
    Box::new(move |tool, args| {
        if tool != "submit_change" {
            return Ok(());
        }
        let mut problems = vec![];
        let analyst = is_analyst();
        let head = args["head"].as_str().unwrap_or_default();
        let tip = git::rev_parse(&wt, "HEAD").unwrap_or_default();
        match git::rev_parse(&wt, head) {
            Err(_) => problems.push(format!("head: {head:?} is not a commit in this repository")),
            Ok(h) if h != tip => problems.push(format!(
                "head: {head} is not the tip of your branch ({branch} is at {}); commit your work and submit the hash from `git rev-parse HEAD`",
                &tip[..tip.len().min(12)]
            )),
            Ok(_) => {}
        }
        let mut dirty =
            git::run(&wt, &["--no-optional-locks", "status", "--porcelain"]).unwrap_or_default();
        if analyst {
            let findings = format!("?? {}", crate::introspect::ANALYST_FILE);
            dirty = dirty
                .lines()
                .filter(|l| *l != findings)
                .collect::<Vec<_>>()
                .join("\n");
        }
        if !dirty.trim().is_empty() {
            problems.push(format!(
                "the tree has uncommitted changes; commit or discard them:\n{}",
                tail(&dirty, 10)
            ));
        }
        match git::commits_ahead(&wt, &base_ref, "HEAD") {
            Ok(0) if !analyst => problems.push(format!(
                "the branch has no commits beyond {base_ref}; there is nothing to submit"
            )),
            Err(e) => problems.push(format!("cannot compare with {base_ref}: {e}")),
            Ok(_) => {}
        }
        let changed = git::run(&wt, &["diff", "--name-only", &format!("{base_ref}...HEAD")])
            .unwrap_or_default();
        if changed.lines().any(|f| f == ".mason/mason.toml") {
            if let Ok(text) = git::run(&wt, &["show", "HEAD:.mason/mason.toml"]) {
                let bad = match mason_definition::parse_with(
                    &text,
                    mason_definition::Plugins::Named(&caps.plugin_names()),
                ) {
                    Err(e) => e,
                    Ok(def) => mason_definition::validate(&def, &caps),
                };
                for p in bad {
                    problems.push(format!(
                        "your change edits .mason/mason.toml, and the new definition is invalid ({p}); it takes effect only after landing, so it must be valid first"
                    ));
                }
            }
        }
        // Raw conflict markers are never a valid change, whatever is tested (or not): the
        // owner may have skipped testing, and then nothing else would look. Every project.
        if let Ok(found) = crate::markers::added_since(&wt, &base_ref, "HEAD") {
            if !found.is_empty() {
                problems.push(crate::markers::refusal(&found));
            }
        }
        // Landing's dropped-lines audit, now: a merge of the base that lost a landed line is
        // refused with the lines, so the agent fixes it in this round (s1338). Lines the
        // submission lists under `removes` are on purpose.
        if !analyst {
            let removes: Vec<mason_landing::audit::Removal> = args["removes"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|r| {
                            Some(mason_landing::audit::Removal {
                                file: r["file"].as_str()?.to_string(),
                                line: r["line"].as_str()?.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Ok(dropped) = crate::landing::dropped_in_branch(&wt, &base_ref, "HEAD", &removes)
            {
                if !dropped.is_empty() {
                    problems.push(mason_landing::audit::feedback(&dropped));
                }
            }
        }
        // Nor is a secret or an owner-banned word.
        if let Ok(found) = crate::contentscan::added_since(&content.rules(), &wt, &base_ref, "HEAD")
        {
            if !found.hits.is_empty() {
                problems.push(crate::contentscan::refusal(&found.hits));
            }
        }
        // The scan landing runs, now, before the test step. Where the project sends a
        // weakening back to development, the submission is refused with each finding; where
        // it holds for the owner, the submission is accepted and the findings are kept as a
        // note (landing holds it).
        if let Some(w) = &weakening {
            if let Ok((found, notes)) =
                crate::selfguard::submission_scan(&wt, &base_ref, &w.base, "HEAD")
            {
                let waived = !found.is_empty()
                    && w.holds == crate::config::Holds::Review
                    && w.waived.as_ref().is_some_and(|f| {
                        crate::selfguard::submission_hash(&wt, &base_ref, &w.base, "HEAD")
                            .is_ok_and(|h| f(&h, &found))
                    });
                // The reviewer judges a finding at once, before the agent may ask the owner
                // (#2940): approved, its waiver is recorded and the submission accepted;
                // otherwise the submission is refused with its concerns.
                let mut objection = None;
                let mut approved = false;
                if !found.is_empty() && !waived {
                    if let Some(rv) = &w.review {
                        if let Ok(ch) = crate::selfguard::change_in(&wt, &base_ref, &w.base, "HEAD")
                        {
                            match rv(&ch, &found, &tip) {
                                crate::trustreview::Judged::Approved(r) => {
                                    approved = true;
                                    let list: Vec<String> = found
                                        .iter()
                                        .map(crate::selfguard::describe_finding)
                                        .collect();
                                    let _ = std::fs::write(
                                        &w.note_file,
                                        format!(
                                            "Findings the reviewer ({}) approved: {}\n{}\n",
                                            r.model,
                                            r.summary.replace('\n', " "),
                                            list.join("\n")
                                        ),
                                    );
                                }
                                crate::trustreview::Judged::Refused(text) => {
                                    let _ =
                                        std::fs::write(w.note_file.with_extension("review"), &text);
                                    objection = Some(text);
                                }
                                crate::trustreview::Judged::Unavailable(_) => {}
                            }
                        }
                    }
                }
                if approved {
                    // Accepted: the waiver is recorded (as the owner's would be) and landing
                    // finds the hold approved by the reviewer.
                } else if waived {
                    // The owner waived exactly this diff (#1600): accepted, findings kept.
                    let list: Vec<String> = found
                        .iter()
                        .map(crate::selfguard::describe_finding)
                        .collect();
                    let _ = std::fs::write(
                        &w.note_file,
                        format!("Findings the owner waived:\n{}\n", list.join("\n")),
                    );
                } else if !found.is_empty() {
                    match (&objection, w.holds) {
                        (Some(text), _) => {
                            for f in &found {
                                problems.push(format!(
                                    "the change weakens a check, which MASON does not land: {}. The trust reviewer objects: {text}. Restore the check, or reach the same goal without weakening it. If the task itself calls for this removal, ask the owner with the question key `weakening` and quote the reviewer's concerns and recommendation in the card; they can waive these findings (a waiver covers exactly the removals it listed: a merge from the base or a commit that adds no new or larger removal keeps it, a new or larger removal needs a new answer)",
                                    crate::selfguard::describe_finding(f)
                                ));
                            }
                        }
                        (None, crate::config::Holds::Review) => {
                            for f in &found {
                                problems.push(format!(
                                    "the change weakens a check, which MASON does not land: {}. Restore it, or reach the same goal without weakening it. If the task itself calls for this removal, ask the owner with the question key `weakening`; they can waive these findings (a waiver covers exactly the removals it listed: a merge from the base or a commit that adds no new or larger removal keeps it, a new or larger removal needs a new answer)",
                                    crate::selfguard::describe_finding(f)
                                ));
                            }
                        }
                        (None, crate::config::Holds::Owner) => {
                            let list: Vec<String> = found
                                .iter()
                                .map(crate::selfguard::describe_finding)
                                .collect();
                            let _ = std::fs::write(
                                &w.note_file,
                                format!(
                                    "Findings the owner will be asked about at landing:\n{}\n",
                                    list.join("\n")
                                ),
                            );
                        }
                    }
                }
                let _ = notes; // lines in files the change adds: not a finding
            }
        }
        // Each commit of the session credits the model that wrote it (task 4741).
        if let Some(check) = credit.as_ref().filter(|_| !analyst) {
            problems.extend(check.problem());
        }
        // A diff with no source in it (#812): a fast-tracked task landed twice with only tests
        // and docs because its code edits did not apply, and nothing else compared the plan with
        // the diff. Refused once with the files the plan names; a note saying why lets it through.
        if let Some(pl) = &planned {
            let files: Vec<&str> = changed.lines().collect();
            let wanted = crate::newtests::planned_sources(&pl.plan);
            let touched = wanted.iter().any(|w| files.contains(&w.as_str()));
            let any_source = files.iter().any(|f| crate::newtests::is_source_path(f));
            if !wanted.is_empty() && !touched && !any_source {
                let note = args["notes"].as_str().unwrap_or("").trim().to_string();
                let first = !warned.swap(true, std::sync::atomic::Ordering::SeqCst);
                if note.is_empty() && first {
                    problems.push(format!(
                        "the plan names these source files, and your change touches none of them (it changes only tests, docs or scripts): {}. Check that your edits were really applied (`git diff {base_ref}...HEAD --stat`). If this is right, submit again with a note saying why.",
                        wanted.join(", ")
                    ));
                } else if !note.is_empty() {
                    tracing::warn!(branch = %branch, "submitted with no planned source file changed: {note}");
                    let _ = std::fs::write(
                        &pl.note_file,
                        format!(
                            "Submitted although none of the planned source files changed ({}).\nThe agent's note: {note}\n",
                            wanted.join(", ")
                        ),
                    );
                }
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    })
}

/// What `submit_change` compares the diff with: the task's plan, and where a note kept for
/// the owner goes.
struct PlannedChange {
    plan: String,
    note_file: PathBuf,
}

/// Wrap `inner` so a `submit_change` whose head tree was red on the test step for this
/// command, and has not changed since, is refused with the failing tests and the run.
/// The path a finding's `file` names: `tools.rs:472`, `a/b.rs:3-9` and `a/b.rs (line 3)` all
/// give the part before the line. `None` for a path that leaves the repository.
fn finding_path(file: &str) -> Option<&str> {
    let p = file
        .trim()
        .split(|c: char| c == ':' || c == '#' || c.is_whitespace())
        .next()
        .unwrap_or("");
    (!p.is_empty() && !p.starts_with('/') && !p.split('/').any(|c| c == "..")).then_some(p)
}

/// The review contract's check of a finding's `quote` (task 1133): it must be in the diff
/// against the base, in the named file at the branch head, or in the task text or the plan.
/// A quote not found is refused with where the contract looked, and the reviewer fixes it
/// in the same session.
fn review_validator(wt: PathBuf, base_ref: String, task_text: String) -> Validator {
    Box::new(move |tool, args| {
        if tool != "submit_review" {
            return Ok(());
        }
        let diff = git::run(&wt, &["diff", &format!("{base_ref}...HEAD")]).unwrap_or_default();
        let mut problems = vec![];
        for (i, f) in args["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(q) = f["quote"].as_str() else {
                continue;
            };
            let mut m = vec![
                (format!("the diff against {base_ref}"), diff.clone()),
                ("the task text and plan".to_string(), task_text.clone()),
            ];
            if let Some(path) = f["file"].as_str().and_then(finding_path) {
                if let Ok(t) = git::run(&wt, &["show", &format!("HEAD:{path}")]) {
                    m.insert(1, (format!("{path} at the branch head"), t));
                }
            }
            if let Err(why) = mason_adapter_api::contract::check_quote(q, &m) {
                problems.push(format!("findings[{i}].quote: {why}"));
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    })
}

fn refuse_known_red(inner: Validator, d: Arc<Daemon>, wt: PathBuf, key: String) -> Validator {
    Box::new(move |tool, args| {
        let mut problems = inner(tool, args).err().unwrap_or_default();
        if tool == "submit_change" {
            if let Ok(tree) = git::run(&wt, &["rev-parse", "HEAD^{tree}"]) {
                if let Some(why) = crate::cmdreuse::known_red(&d, tree.trim(), &key) {
                    problems.push(why);
                }
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    })
}

/// What `submit_change` needs to run the weakening scan: the project's base branch, and what
/// its `[self] holds` says to do with a finding.
struct WeakeningCheck {
    base: String,
    holds: crate::config::Holds,
    note_file: PathBuf,
    /// Has the owner waived the weakening findings of the diff with this hash (#1600)?
    waived: Option<Waived>,
    /// The trust reviewer, asked before the agent is refused or may ask the owner (#2940).
    review: Option<WeakReview>,
}

/// Asked with the submitted change, its findings and the head: the reviewer's verdict. On an
/// approval it has already recorded the waiver.
type WeakReview = Arc<
    dyn Fn(
            &crate::selfguard::Change,
            &[crate::protect::Finding],
            &str,
        ) -> crate::trustreview::Judged
        + Send
        + Sync,
>;

/// What `submit_change` checks of a weakening for this task: the project's base, what its
/// `[self] holds` says, the owner's waiver, and (under `review = "agent"`) the trust reviewer.
fn weakening_check(c: &Ctx, s: &crate::config::SelfCfg, note_file: PathBuf) -> WeakeningCheck {
    let review = (s.review == crate::config::ReviewBy::Agent).then(|| -> WeakReview {
        let subject = crate::trustreview::Subject::of(c);
        let (model, protect, task) = (s.review_model.clone(), s.protect.clone(), c.task);
        Arc::new(move |change, found, head| {
            let inspected = crate::protect::inspect_changed(&change.files, &change.diff, &protect);
            let judged = crate::trustreview::judge(
                &subject,
                &inspected,
                &change.files,
                &change.diff,
                head,
                &change.range,
                model.as_deref(),
            );
            if let crate::trustreview::Judged::Approved(r) = &judged {
                let hash = crate::protect::diff_hash(&change.diff);
                crate::selfguard::record_reviewer_waiver(&subject.d, task, head, &hash, found, r);
            }
            judged
        })
    });
    WeakeningCheck {
        base: c.project.base.clone(),
        holds: s.holds,
        note_file,
        waived: Some(waiver_of(&c.d, c.task)),
        review,
    }
}

/// Asked with the hash of the submitted diff and its findings: does an owner-approved waiver
/// cover them (the same diff, or every finding listed in the waiver, #2794)?
type Waived = Arc<dyn Fn(&str, &[crate::protect::Finding]) -> bool + Send + Sync>;

/// The waiver lookup for a task: the owner-approved hold for the same diff hash.
fn waiver_of(d: &Arc<Daemon>, task: TaskId) -> Waived {
    let d = d.clone();
    Arc::new(move |hash, found| {
        crate::selfguard::waiver_covers(&d, task, hash)
            || crate::selfguard::waiver_covers_findings(&d, task, found)
    })
}

/// The adapter the project's routed account runs on; the project's preferred adapter when the
/// account is not registered.
pub(crate) fn project_provider(d: &Daemon, project: &crate::config::ProjectCfg) -> Provider {
    provider_in(d.accounts.iter(), project)
}

fn provider_in<'a>(
    mut accounts: impl Iterator<Item = &'a crate::providers::Account>,
    project: &crate::config::ProjectCfg,
) -> Provider {
    accounts
        .find(|a| a.name == project.account)
        .map_or_else(|| project.agent().provider, |a| a.adapter)
}

/// The agent settings and tier mapping for a session that runs on the project's routed account
/// (task 2919): the provider is the account's, and the project's ladder (which names the
/// preferred adapter's models) is cleared when the account's adapter differs.
pub(crate) fn session_agent_for(
    d: &Daemon,
    project: &crate::config::ProjectCfg,
) -> (crate::config::AgentCfg, crate::tiermap::Effective) {
    session_agent_in(d.accounts.iter(), &d.cfg.config_dir, project)
}

pub(crate) fn session_agent_in<'a>(
    accounts: impl Iterator<Item = &'a crate::providers::Account>,
    config_dir: &std::path::Path,
    project: &crate::config::ProjectCfg,
) -> (crate::config::AgentCfg, crate::tiermap::Effective) {
    let mut agent = project.agent();
    let provider = provider_in(accounts, project);
    if provider != agent.provider {
        agent.ladder.clear();
        agent.provider = provider;
    }
    let eff = crate::tiermap::effective(config_dir, provider, &project.overlay_text);
    (agent, eff)
}

/// Drop the model of `res` that names another provider's model (task 2961). A model from the
/// definition, a step, the project or the overlay names a model of the project's preferred
/// provider, so it goes when the step runs on another provider's account; an owner's (runtime
/// or task) model goes when its name belongs to another provider's family. The mapping of the
/// step's provider decides then. Returns the note for the launch row's `model_from`.
pub(crate) fn drop_foreign_model(
    res: &mason_definition::layers::Resolved,
    preferred: Provider,
    step: Provider,
) -> (mason_definition::layers::Resolved, Option<String>) {
    use mason_definition::layers::Source;
    let Some(a) = &res.model else {
        return (res.clone(), None);
    };
    let owner = matches!(a.source, Source::Runtime { .. } | Source::Task);
    let family = mason_adapter_api::foreign_model(step.name(), &a.value);
    let drop = if owner {
        family.is_some()
    } else {
        preferred != step
    };
    if !drop {
        return (res.clone(), None);
    }
    let names = family.unwrap_or_else(|| preferred.name());
    let note = format!(
        "{} names a {names} model; {} used its mapping",
        a.value,
        step.name()
    );
    let mut out = res.clone();
    out.model = None;
    (out, Some(note))
}

/// [`session_agent_for`] for a step's context.
pub(crate) fn session_agent(c: &Ctx) -> (crate::config::AgentCfg, crate::tiermap::Effective) {
    session_agent_for(&c.d, &c.project)
}

/// The agent CLI for this project's provider, under the step host and, if the
/// project asks for one, an OS sandbox.
pub(crate) fn adapter(c: &Ctx) -> Box<dyn AgentAdapter> {
    adapter_in(c, &c.project)
}

/// [`adapter`] for a side session on the account `project` names (task 4593).
pub(crate) fn adapter_in(c: &Ctx, project: &ProjectCfg) -> Box<dyn AgentAdapter> {
    let dir = c.task_dir();
    // A second develop attempt (task 1392) has a proxy and so a remembered port of its own.
    let ports = if c.alt {
        forked::alt_dir(c)
    } else {
        dir.clone()
    };
    let log = EgressLog {
        log: dir.join(EGRESS_LOG),
        step: &c.step.name,
        port_file: Some(ports.join(EGRESS_PORT)),
    };
    adapter_logged(
        &c.d,
        project,
        &c.wt,
        log,
        Some((&project.account, project_provider(&c.d, project))),
        Some(c.task.0),
    )
}

/// The connections the network allowlist refused (s1413): in a task's directory for its
/// steps, in the data directory for every other session.
const EGRESS_LOG: &str = "egress.jsonl";
/// The port a task's allowlist proxy last listened on.
const EGRESS_PORT: &str = "egress.port";

/// The refused connections of a task's steps, as the task page lists them.
pub(crate) fn blocked_connections(task_dir: &std::path::Path) -> Vec<String> {
    mason_adapters::egress::blocked(&task_dir.join(EGRESS_LOG))
}

/// Where a session's refused connections go.
struct EgressLog<'a> {
    log: PathBuf,
    step: &'a str,
    /// Remembers the port, so a session found again after a daemon restart, whose sandbox
    /// still allows only the old one, gets its proxy back.
    port_file: Option<PathBuf>,
}

/// Start the allowlist proxy and point the sandbox at it. If it cannot start, the policy
/// says so and the sandbox refuses to run anything: never an open network.
fn open_egress(
    hosts: Vec<String>,
    at: EgressLog,
    sockets: PathBuf,
    policy: &mut SandboxPolicy,
) -> Option<Arc<Proxy>> {
    let preferred = at
        .port_file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| t.trim().parse().ok());
    // The profile names real paths, so the directory has to exist first.
    let _ = std::fs::create_dir_all(&sockets);
    match Proxy::start(hosts, &at.log, at.step, preferred) {
        Ok(proxy) => {
            if let Some(f) = &at.port_file {
                let _ = f.parent().map(std::fs::create_dir_all);
                if let Err(e) = std::fs::write(f, proxy.port().to_string()) {
                    tracing::warn!("the network proxy's port could not be kept: {e}");
                }
            }
            policy.network = NetworkPolicy::Proxy {
                port: proxy.port(),
                sockets: vec![mason_adapters::sandbox::canon(&sockets)],
            };
            Some(Arc::new(proxy))
        }
        Err(e) => {
            policy.network = NetworkPolicy::Unavailable(format!(
                "the network allowlist's proxy could not start: {e}"
            ));
            None
        }
    }
}

/// [`open_egress`] for a command the daemon runs (s3934): refused connections are logged
/// under `dir`.
pub(crate) fn open_command_egress(
    hosts: Vec<String>,
    dir: &std::path::Path,
    port_file: PathBuf,
    sockets: PathBuf,
    policy: &mut SandboxPolicy,
) -> Option<Arc<Proxy>> {
    let log = EgressLog {
        log: dir.join(EGRESS_LOG),
        step: "command",
        port_file: Some(port_file),
    };
    open_egress(hosts, log, sockets, policy)
}

/// The same for a session that is not a step of the graph (an owner session, s364).
pub(crate) fn adapter_for(
    d: &Daemon,
    project: &ProjectCfg,
    wt: &std::path::Path,
) -> Box<dyn AgentAdapter> {
    let log = EgressLog {
        log: d.cfg.data_dir.join(EGRESS_LOG),
        step: "session",
        port_file: None,
    };
    // The account's adapter, which may not be the project's preferred one (task 4593).
    let on = (project.account.as_str(), project_provider(d, project));
    adapter_logged(d, project, wt, log, Some(on), None)
}

/// The same, on an account the owner chose for the chat (task 1621): that account's adapter
/// and billing instead of the project's.
pub(crate) fn adapter_for_account(
    d: &Daemon,
    project: &ProjectCfg,
    wt: &std::path::Path,
    account: &str,
    provider: Provider,
) -> Box<dyn AgentAdapter> {
    let log = EgressLog {
        log: d.cfg.data_dir.join(EGRESS_LOG),
        step: "session",
        port_file: None,
    };
    adapter_logged(d, project, wt, log, Some((account, provider)), None)
}

/// The adapter name and capabilities of a provider.
/// What the prompt of a `kind` session gets for the instruction files and skills its CLI does not
/// read itself, from the base commit and never from the worktree (decisions 1617, 2313).
pub fn foreign_block(
    project: &crate::config::ProjectCfg,
    provider: Provider,
    kind: StepKind,
    copy: &Path,
) -> Option<String> {
    let adapter: Box<dyn AgentAdapter> = (crate::adapter_registry::desc(provider).bare)();
    let mut caps = adapter.capabilities();
    caps.reads_instructions = adapter.reads_instructions_for(kind);
    let skills = crate::skills::load(project);
    crate::prompts::foreign_blocks(project, &caps, &skills, copy)
}

pub(crate) fn provider_caps_of(p: Provider) -> (&'static str, mason_adapter_api::AgentCaps) {
    let a: Box<dyn AgentAdapter> = (crate::adapter_registry::desc(p).bare)();
    (a.name(), a.capabilities())
}

fn adapter_logged(
    d: &Daemon,
    project: &ProjectCfg,
    wt: &std::path::Path,
    log: EgressLog,
    chosen: Option<(&str, Provider)>,
    task: Option<u64>,
) -> Box<dyn AgentAdapter> {
    let agent = project.agent();
    let account_name = chosen.map_or(project.account.as_str(), |c| c.0);
    let provider = chosen.map_or(agent.provider, |c| c.1);
    let host = HostLaunch {
        host_bin: d.cfg.host_bin.clone(),
        root: d.cfg.hosts_dir(),
        heartbeat: d.cfg.heartbeat,
        linger: Duration::from_secs(600),
    };
    let others: Vec<PathBuf> = d.projects().values().map(|p| p.path.clone()).collect();
    let mut sandbox = crate::sandboxing::agent_policy(
        &d.cfg,
        project,
        wt,
        &crate::sandboxing::Step {
            task,
            home: std::env::var_os("HOME").map(PathBuf::from),
            other_checkouts: others,
            agent_bin: d
                .project_id_by_name(&project.id)
                .and_then(|pid| crate::agentbin::borrowed(d, pid, provider)),
        },
    );
    let acct = d.accounts.iter().find(|a| a.name == account_name);
    let local = acct
        .and_then(|a| crate::localmodel::place(d, a))
        .and_then(|p| p.ok());
    // A local model's host:port joins this session's allowlist, and nothing else does.
    let egress = agent
        .network_allow
        .clone()
        .map(|hosts| {
            crate::localmodel::allowlist(hosts, local.as_ref().map(|p| p.endpoint.as_str()))
        })
        .zip(sandbox.as_mut())
        .and_then(|(hosts, p)| open_egress(hosts, log, d.cfg.sockets_dir(), p));
    let skills =
        crate::adapter_registry::desc(provider)
            .skills
            .then(|| mason_adapters::skills::Skills {
                // From the base commit, never the worktree (s1153).
                project: crate::skills::load(project),
                user: !agent.user_skills_off,
            });
    // The definition is the base commit's too, so a task cannot change what its own edits
    // are checked with (s1427).
    let edit_checks = d
        .project_id_by_name(&project.id)
        .map(|p| d.current_def(p).edit_check.clone())
        .unwrap_or_default();
    let session_env = acct.map(|a| a.session_env()).unwrap_or_default();
    let signing = match acct.and_then(|a| a.co_author.clone()) {
        _ if agent.commit_credit_off => Signing::Off,
        Some(c) => Signing::As(c),
        None => Signing::Own,
    };
    let built = (crate::adapter_registry::desc(provider).build)(&crate::adapter_registry::Build {
        signing,
        project,
        account: account_name,
        mcp_bin: d.cfg.mcp_bin.clone(),
        state_dir: d.cfg.agent_state_dir(),
        config_dir: d.cfg.config_dir.clone(),
        host: Some(host),
        sandbox,
        egress,
        skills,
        user_memory: agent.user_memory,
        edit_checks,
        env_file: session_env.0,
        api_key_only: d
            .accounts
            .iter()
            .any(|a| a.name == project.account && a.session_env().1),
        local_endpoint: local
            .as_ref()
            .map(|p| crate::localmodel::base_url(&p.endpoint)),
        bin: d
            .project_id_by_name(&project.id)
            .and_then(|pid| crate::agentbin::borrowed(d, pid, provider)),
    });
    match acct.and_then(|a| a.uncredited()) {
        Some(why) => Box::new(Refused { inner: built, why }),
        None => built,
    }
}

/// The adapter of an account that takes no session (task 4741): it says why instead of
/// starting one. A session already running is still followed.
struct Refused {
    inner: Box<dyn AgentAdapter>,
    why: String,
}

impl AgentAdapter for Refused {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn capabilities(&self) -> mason_adapter_api::AgentCaps {
        self.inner.capabilities()
    }
    fn reads_instructions_for(&self, step: StepKind) -> Vec<String> {
        self.inner.reads_instructions_for(step)
    }
    fn usage_model(
        &self,
        billing: mason_adapter_api::usage::BillingKind,
    ) -> mason_adapter_api::usage::UsageModel {
        self.inner.usage_model(billing)
    }
    fn probe_usage(
        &self,
        billing: mason_adapter_api::usage::BillingKind,
    ) -> Result<Option<mason_adapter_api::usage::UsageSnapshot>, mason_adapter_api::AdapterError>
    {
        self.inner.probe_usage(billing)
    }
    fn start(
        &self,
        _spec: SessionSpec,
    ) -> Result<Box<dyn mason_adapter_api::SessionHandle>, mason_adapter_api::AdapterError> {
        Err(mason_adapter_api::AdapterError::Other(self.why.clone()))
    }
    fn resume(
        &self,
        _id: &str,
        _note: String,
        _spec: SessionSpec,
    ) -> Result<Box<dyn mason_adapter_api::SessionHandle>, mason_adapter_api::AdapterError> {
        Err(mason_adapter_api::AdapterError::Other(self.why.clone()))
    }
    fn reattach(
        &self,
        run_key: &str,
        spec: SessionSpec,
    ) -> Result<Option<Box<dyn mason_adapter_api::SessionHandle>>, mason_adapter_api::AdapterError>
    {
        self.inner.reattach(run_key, spec)
    }
}

/// The pack files to try, in order, for an agent step: its own `prompt` file (no fallback
/// past it), else for a develop round sent back for a reason that reason's pack
/// (`fix`, `conflict`, `ci-fix`) and then `develop`, else the kind's pack.
fn pack_candidates(step_prompt: Option<&str>, kind: &str, reason: Option<&str>) -> Vec<String> {
    if let Some(f) = step_prompt {
        return vec![f.to_string()];
    }
    let mut v = vec![];
    if kind == "develop" {
        if let Some(r) = reason
            .map(str::trim)
            .filter(|r| matches!(*r, "fix" | "conflict" | "ci-fix"))
        {
            v.push(format!("{r}.md"));
        }
    }
    v.push(format!("{kind}.md"));
    v
}

/// Is a develop round only about a conflict (with the base, the batch, or dropped lines)? The
/// merge conflicts now (`conflicts_now`) or the last send-back was a conflict; no other
/// feedback came with it and the owner left no note.
fn conflict_only_round(
    conflicts_now: bool,
    prior_reason: Option<&str>,
    prior_blank: bool,
    no_note: bool,
) -> bool {
    let prior_conflict = prior_reason.is_some_and(|r| r.trim() == "conflict");
    no_note && (prior_conflict || (conflicts_now && prior_blank))
}

fn agent_job(c: &Ctx) {
    let Some(kind) = contract_kind(c.state) else {
        return c.fail(format!(
            "an agent step cannot be in the {:?} category",
            c.state
        ));
    };
    // The task's budget (task 2171): at a limit no further session starts.
    if crate::task_budget::hold_if_over(c) {
        return;
    }
    let conflicts = match prepare(c) {
        Ok(conflicts) => conflicts,
        Err(why) => return c.fail(why),
    };
    let dir = c.task_dir();
    let plan: Option<Value> = std::fs::read_to_string(dir.join("plan.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let mut feedback = std::fs::read_to_string(dir.join("feedback.txt")).ok();
    // Whether this round is only about a conflict: nothing but the conflict's own feedback (or
    // none yet, when the merge conflicts now) and no owner note (s1338).
    let prior_reason = feedback
        .as_ref()
        .and_then(|_| std::fs::read_to_string(dir.join(ROUND_REASON)).ok());
    let prior_blank = feedback.as_deref().is_none_or(|f| f.trim().is_empty());
    let one_shot = take_retry_note(&dir);
    let conflict_only = conflict_only_round(
        conflicts.is_some(),
        prior_reason.as_deref(),
        prior_blank,
        one_shot.is_none(),
    );
    let note_shown = one_shot.is_some();
    // A launch that never happens must not use the note up (s1287).
    let unshown = one_shot.clone();
    let keep_note = || {
        if let Some(n) = &unshown {
            let _ = std::fs::write(dir.join(RETRY_NOTE), n);
        }
    };
    // The default explore prompt has no place for feedback, so it takes the note by itself.
    let explore_note = with_retry_note(None, one_shot.clone());
    feedback = with_retry_note(feedback, one_shot);
    if let Some(files) = &conflicts {
        if kind == StepKind::Develop {
            let note = conflict_note(&c.project.base_ref(), files);
            feedback = Some(match feedback {
                Some(f) if !f.trim().is_empty() => format!("{note}\n\n{f}"),
                _ => note,
            });
        }
    }
    // The last round the test step will give runs on the stronger model, in a fresh session that
    // is shown every earlier round's feedback (s251).
    let escalate_to: Option<String> = if kind == StepKind::Develop {
        let agent = c.project.agent();
        // The escalation model names a model of the preferred adapter: a step on another
        // adapter's account has none.
        let own = c.provider() == agent.provider;
        match (agent.escalate_model.filter(|_| own), c.test_rounds_done()) {
            (Some(m), Some((done, max))) if last_round_ahead(done, max) => Some(m),
            _ => None,
        }
    } else {
        None
    };
    if escalate_to.is_some() {
        if let Ok(h) = std::fs::read_to_string(dir.join(FEEDBACK_HISTORY)) {
            if !h.trim().is_empty() {
                let note = format!(
                    "This is your last round: another red test round fails the task. This session starts fresh; the feedback of every earlier round follows.\n\n{h}"
                );
                feedback = Some(match feedback {
                    Some(f) if !f.trim().is_empty() => format!("{f}\n\n{note}"),
                    _ => note,
                });
            }
        }
    }
    // Four send-backs in all, or two for one reason: the round starts with a diagnosis note
    // (task 1288). Rounds are still allowed.
    if kind == StepKind::Develop {
        if let Some(note) = crate::roundbudget::note(&crate::roundbudget::of_task(&dir)) {
            feedback = Some(match feedback {
                Some(f) if !f.trim().is_empty() => format!("{note}\n{f}"),
                _ => note,
            });
        }
    }
    let decisions = std::fs::read_to_string(dir.join("decisions.txt"))
        .ok()
        .map(|t| crate::attention::trim_decisions(&t));
    // The pipeline review's task: its facts go into the worktree now, it takes no numbers,
    // and its submission is the result file, with nothing committed.
    let review_task = kind == StepKind::Develop
        && crate::introspect::is_analyst_task(&c.d, c.task, &c.project.id);
    if review_task {
        if let Err(why) = crate::review::write_facts(&c.d, c.task, &c.wt) {
            return c.fail(format!("the review's facts could not be written: {why}"));
        }
    }
    // What earlier rounds tried and gave up, for the next developer and the reviewer (#1128).
    let tried = matches!(kind, StepKind::Develop | StepKind::Review)
        .then(|| crate::prompts::tried_block(&crate::tried::rounds(&dir)))
        .flatten();
    // How the change was built, per file, for the reviewer (#1130).
    let tried = match (
        tried,
        (kind == StepKind::Review)
            .then(|| crate::prompts::edits_block(&dir))
            .flatten(),
    ) {
        (Some(t), Some(e)) => Some(format!("{t}\n\n{e}")),
        (t, e) => t.or(e),
    };
    let pack_name = match kind {
        StepKind::Develop => "develop",
        StepKind::Review => "review",
        StepKind::Explore => "explore",
        // A diagnosis session is run by `diagnose`, not as a step of the graph.
        StepKind::Diagnose => "diagnose",
        StepKind::Validate => "validate",
        StepKind::Chat => "chat",
        StepKind::Health => "health",
        StepKind::Triage => "triage",
        StepKind::TrustReview => "triage",
        StepKind::Critique => "critique",
        StepKind::Steps | StepKind::PipelineReview => "chat",
        StepKind::LandingFix => "chat",
        StepKind::Refine => "refine",
        StepKind::Judge => "judge",
        StepKind::Challenge => "challenge",
        StepKind::Errand => "triage",
        StepKind::ReleaseSetup
        | StepKind::CiSetup
        | StepKind::NewProject
        | StepKind::NewProjectPlan
        | StepKind::OwnerActionHelp
        | StepKind::OwnerHelp => "chat",
    };
    // Only while the feedback it was written with is still there.
    let round_reason = if conflicts.is_some() {
        Some("conflict".to_string())
    } else if dir.join("feedback.txt").exists() {
        std::fs::read_to_string(dir.join(ROUND_REASON)).ok()
    } else {
        None
    };
    // A conflict round mixed with another reason gets the normal prompt.
    let round_reason = round_reason.filter(|r| r.trim() != "conflict" || conflict_only);
    let candidates = pack_candidates(c.step.prompt.as_deref(), pack_name, round_reason.as_deref());
    let mut found: Option<String> = None;
    let mut used = None;
    for (i, name) in candidates.iter().enumerate() {
        match crate::prompts::load_pack_file(&c.project, name) {
            Ok(text) => {
                used = Some((name.clone(), mason_adapter_api::card::hash(&text)));
                found = Some(text);
                break;
            }
            // The step's own file is required: running the built-in prompt instead would
            // be a different job.
            Err(why) if i == 0 && c.step.prompt.is_some() => {
                return c.fail(format!(
                    "step `{}` prompt file .mason/prompts/{name}: {why}",
                    c.step.name
                ));
            }
            Err(_) => {}
        }
    }
    if kind == StepKind::Review {
        crate::reviewcap::note_pack(&dir, used.as_ref());
    }
    let fence = crate::prompts::Fence::random();
    let gate_names = session_gate(c, kind, review_task);
    let prompt = if let Some(pack) = found {
        crate::prompts::from_pack(
            &pack,
            &crate::prompts::PackVars {
                number: c.task.0,
                title: &c.title,
                body: &c.body,
                trust: c.trust,
                project: &c.project,
                plan: plan.as_ref(),
                feedback: feedback.as_deref(),
                tried: tried.as_deref(),
                review: kind == StepKind::Review,
                fence: &fence,
            },
        )
    } else {
        match kind {
            StepKind::Develop if conflict_only && !review_task => crate::prompts::conflict_prompt(
                c.task.0,
                &c.title,
                &c.project,
                feedback.as_deref().unwrap_or_default(),
                &fence,
            ),
            StepKind::Develop => crate::prompts::develop_prompt(
                c.task.0,
                &c.title,
                &c.body,
                c.trust,
                &c.project,
                plan.as_ref(),
                crate::prompts::Earlier {
                    feedback: feedback.as_deref(),
                    tried: tried.as_deref(),
                },
                &gate_names,
                &fence,
            ),
            StepKind::Review => {
                let prompt = crate::prompts::review_prompt(
                    c.task.0,
                    &c.title,
                    &c.body,
                    c.trust,
                    &c.project,
                    plan.as_ref(),
                    &fence,
                );
                match &tried {
                    Some(block) => format!("{prompt}\n\n{block}"),
                    None => prompt,
                }
            }
            StepKind::Explore => {
                let p = crate::prompts::explore_prompt(
                    c.task.0, &c.title, &c.body, c.trust, &c.project, &fence,
                );
                match &explore_note {
                    Some(n) => format!("{p}\n\n{n}"),
                    None => p,
                }
            }
            StepKind::Diagnose
            | StepKind::Validate
            | StepKind::Chat
            | StepKind::Health
            | StepKind::Triage
            | StepKind::TrustReview
            | StepKind::Critique
            | StepKind::Refine
            | StepKind::Judge
            | StepKind::Challenge
            | StepKind::Errand
            | StepKind::Steps
            | StepKind::ReleaseSetup
            | StepKind::CiSetup
            | StepKind::NewProject
            | StepKind::NewProjectPlan
            | StepKind::OwnerActionHelp
            | StepKind::OwnerHelp
            | StepKind::LandingFix
            | StepKind::PipelineReview => String::new(),
        }
    };

    // Why the plan critic sent the last plan back (task 1382).
    let prompt = match crate::critic::explore_block(&dir) {
        Some(b) if kind == StepKind::Explore => format!("{prompt}\n\n{b}"),
        _ => prompt,
    };

    // The owner's notes on this task's retries override the task text (task 988). The develop
    // round that just got the one-shot note already has it in its feedback.
    let prompt = match crate::ownernotes::block(&dir) {
        Some(b) if kind == StepKind::Review || (kind == StepKind::Develop && !note_shown) => {
            format!("{prompt}\n\n{b}")
        }
        _ => prompt,
    };

    // What the owner has already told this project (#5060).
    let prompt = match crate::questiononce::block(&c.d, &c.project.id) {
        Some(b) if matches!(kind, StepKind::Explore | StepKind::Develop) => {
            format!("{prompt}\n\n{b}")
        }
        _ => prompt,
    };

    // The files the owner attached to the task (task 4940). Every session of these steps runs
    // on this machine (a local step host), so the paths are there to read.
    let prompt = match crate::attachments::block(&dir) {
        Some(b)
            if matches!(
                kind,
                StepKind::Explore | StepKind::Develop | StepKind::Review
            ) =>
        {
            format!("{prompt}\n\n{b}")
        }
        _ => prompt,
    };

    // A refined brief the owner approved is the plan, and the owner's: the issue above stays
    // outside text (#1749).
    let prompt = match crate::prompts::approved_brief_block(&dir) {
        Some(b) if matches!(kind, StepKind::Develop | StepKind::Review) => {
            format!("{prompt}\n\n{b}")
        }
        _ => prompt,
    };

    // From round 2 on, the earlier rounds' findings as data, beside the owner notes (task 1135).
    let prompt = match crate::reviewrounds::prompt_block(&dir) {
        Some(b) if kind == StepKind::Review => format!("{prompt}\n\n{b}"),
        _ => prompt,
    };

    // The acceptance criteria with develop's report, for review (task 1136).
    let prompt = if kind == StepKind::Review {
        let change: Option<Value> = std::fs::read_to_string(dir.join("change.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        match crate::criteria::block(plan.as_ref(), change.as_ref()) {
            Some(b) => format!("{prompt}\n\n{b}"),
            None => prompt,
        }
    } else {
        prompt
    };

    // The minor findings of an approval, for the develop round that follows one, if any does.
    let prompt = match crate::reviewfindings::pending_advice(&dir) {
        Some(a) if kind == StepKind::Develop => format!("{prompt}\n\n{a}"),
        _ => prompt,
    };

    // The CI logs and artifacts already in the task's folder (task 1466).
    let prompt = match crate::cifiles::prompt_block(&dir) {
        Some(b) if matches!(kind, StepKind::Develop | StepKind::Explore) => {
            format!("{prompt}\n\n{b}")
        }
        _ => prompt,
    };
    let prompt = if matches!(kind, StepKind::Develop | StepKind::Explore) {
        format!("{prompt}\n\n{}", crate::cifiles::LOOKUP_HINT)
    } else {
        prompt
    };
    let prompt = match crate::agentrun::prompt_block(&c.def.agent_runs) {
        Some(b) if kind == StepKind::Develop => format!("{prompt}\n\n{b}"),
        _ => prompt,
    };
    let prompt = match crate::agentscript::prompt_block(&c.def.agent_scripts) {
        Some(b) if kind == StepKind::Develop => format!("{prompt}\n\n{b}"),
        _ => prompt,
    };

    // The numbers MASON reserved for this task (a task claimed before numbers existed gets
    // them now), stated as facts in every explore and develop prompt. A review is told the
    // ones already stored, so it does not take those files for unrequested ones; it
    // reserves nothing.
    let prompt = if kind == StepKind::Review {
        let prompt = format!(
            "{prompt}\n\n{}",
            review_diff_block(&c.wt, &c.project.base_ref())
        );
        // Base lines the merge replaced in place are the reviewer's to settle (s395).
        let prompt = match crate::landing::replaced_for_review(c) {
            Some(block) => format!("{prompt}\n\n{block}"),
            None => prompt,
        };
        let numbers = c.d.world().ok().and_then(|w| {
            let t = w.tasks.get(&c.task)?;
            Some(crate::numbers::review_block(&c.d.numbers_of(t)))
        });
        match numbers.filter(|b| !b.is_empty()) {
            Some(block) => format!("{prompt}\n\n{block}"),
            None => prompt,
        }
    } else if review_task {
        prompt
    } else {
        // A base that cannot be read right now is waited for; it must not look like
        // a base with no numbered files.
        if let Err(why) = wait_out_environment(c, "reading the base's numbered files", || {
            crate::numbers::base_paths(&c.project)
        }) {
            return c.fail(why);
        }
        match c.d.ensure_numbers(c.task) {
            Ok(m) => format!("{prompt}\n\n{}", crate::numbers::prompt_block(&m)),
            Err(why) => return c.fail(format!("no numbers could be reserved: {why}")),
        }
    };

    let prompt = match decisions.filter(|t| !t.trim().is_empty()) {
        Some(d) => format!(
            "{prompt}\n\nThe owner has already answered these questions of yours; do not ask them again:\n{}",
            d.trim_end()
        ),
        None => prompt,
    };

    // On an ordinary project the pipeline runs the base's definition, not the branch's
    // (decision 0206): say so to a task that has touched `.mason/`.
    let prompt = if kind == StepKind::Develop && c.project.self_cfg.is_none() {
        let changed = git::run(
            &c.wt,
            &[
                "diff",
                "--name-only",
                &format!("{}...HEAD", c.project.base_ref()),
            ],
        )
        .unwrap_or_default();
        if touches_pipeline_definition(&changed) {
            let ext = if crate::plugins::changed_extensions(&changed).is_empty() {
                String::new()
            } else {
                format!("\n\n{EXTENSION_HASH_NOTE}")
            };
            format!("{prompt}\n\n{PIPELINE_DEFINITION_NOTE}{ext}")
        } else {
            prompt
        }
    } else {
        prompt
    };

    // With the task's checks on GitHub, the agent's own shell refuses test runs (#704).
    // The shims are POSIX sh scripts: never on Windows (#704, #743).
    // With `[nodes] coordinator_only`, every such agent's shell refuses builds as well.
    let shims_on = cfg!(unix)
        && std::env::var("MASON_REMOTE_SHIM").as_deref() != Ok("off")
        && matches!(kind, StepKind::Develop | StepKind::Review);
    let coordinator_only = shims_on && c.d.nodes.cfg(&c.d.cfg.config_dir).coordinator_only;
    let remote_shims = coordinator_only
        || (shims_on && crate::place::task_checks_on_github(&c.d, &c.project.id, c.task.0));
    // The end of the prompt depends on the provider: a second develop attempt may run on
    // another one (task 3796).
    let finish_prompt = |provider: Provider| {
        // An adapter whose CLI reads neither the project's instruction file nor its skills
        // gets them in the prompt (decision 1617).
        let mut out = prompt.clone();
        if matches!(
            kind,
            StepKind::Develop | StepKind::Review | StepKind::Explore
        ) || mason_adapters::claude::reads_user_settings_only(kind)
        {
            if let Some(b) = foreign_block(&c.project, provider, kind, &dir.join("skills")) {
                out = format!("{out}\n\n{b}");
            }
        }
        // How to wait for a command of its own (decision 1485).
        if kind == StepKind::Develop && !review_task {
            out = format!("{out}\n\n{}", crate::ownwait::PROMPT_LINE);
        }
        if remote_shims && kind == StepKind::Develop {
            let line = if coordinator_only {
                crate::agentshim::PROMPT_LINE_COORDINATOR
            } else {
                crate::agentshim::PROMPT_LINE
            };
            out = format!("{out}\n\n{line}");
        }
        out
    };
    let own_prompt = finish_prompt(c.provider());

    // Ends what the step's sessions and their checks left, whichever way the step ends.
    struct StopCrediting<'a>(&'a Ctx);
    impl Drop for StopCrediting<'_> {
        fn drop(&mut self) {
            // Before the commands are closed: their end must not ask for a slot.
            self.0.d.end_own_wait(self.0.task);
            self.0.d.broker.stop_crediting_waits(self.0.task);
            end_run_leases(&self.0.d, self.0.task);
            // A check that ended without handing the session back leaves no parked mark (#765).
            self.0.d.set_parked(self.0.task, false);
            crate::hostedcheck::cancel_task(&self.0.d, self.0.task.0);
        }
    }
    let _credit = StopCrediting(c);
    let input = SessionInput {
        kind,
        prompt: &own_prompt,
        escalate_to: escalate_to.as_deref(),
        review_task,
        plan: plan.as_ref(),
        remote_shims,
        coordinator_only,
        keep_note: &keep_note,
        parks: true,
    };
    // After a repeated red, two attempts beside each other (task 1392; off by default). Not
    // for a round about a conflict. A round that already began as two, or already chose, goes
    // on as that after a restart, whatever the settings and the base say by then.
    if kind == StepKind::Develop && c.state == State::Developing && !review_task {
        if let Some(choice) = crate::attempts::choice(&dir, c.run.0) {
            return forked::finish(c, kind, choice, None);
        }
        let resumed = forked::started(c);
        if resumed || (conflicts.is_none() && forked::wanted(c, &dir)) {
            // Two attempts start new sessions: the waits a recovered step skipped come first.
            // A resumed round leaves them to the session that finds no live one.
            if !resumed && recovering(c) && waits_after_recovery(c).is_err() {
                return;
            }
            if let Some(alt) = forked::open(c) {
                let prompt_b = finish_prompt(alt.provider());
                return forked::run(c, alt, &input, &prompt_b, resumed);
            }
        }
    }
    let Some(done) = run_session(c, &input, &dir) else {
        return;
    };
    conclude_session(c, kind, done, &dir);
}

/// Conclude the step with how its session ended.
fn conclude_session(c: &Ctx, kind: StepKind, done: Session, dir: &Path) {
    // Stopped at the task's budget: not a failure. The session's tokens are recorded; the task
    // waits on the budget card. A review cannot ask, so its step ends and the next
    // question-capable start is held.
    if let Some(hit) = done.budget {
        if !matches!(
            done.report.end,
            StepEnd::Accepted { .. } | StepEnd::Asked { .. }
        ) && !crate::task_budget::hold_after_stop(c, hit)
        {
            return c.fail(format!(
                "stopped: the task's budget was reached ({}: {} of {})",
                hit.0, hit.1, hit.2
            ));
        }
        if !matches!(
            done.report.end,
            StepEnd::Accepted { .. } | StepEnd::Asked { .. }
        ) {
            return;
        }
    }
    match done.timeout {
        Some(note) => {
            if kind == StepKind::Develop {
                crate::critic::measure(c, "timeout");
            }
            c.fail(note)
        }
        None => finish_agent(c, done.report, dir),
    }
}

/// What one agent session of a step is started with.
#[derive(Clone, Copy)]
struct SessionInput<'a> {
    kind: StepKind,
    prompt: &'a str,
    escalate_to: Option<&'a str>,
    review_task: bool,
    plan: Option<&'a Value>,
    remote_shims: bool,
    /// `[nodes] coordinator_only`: the shims refuse builds too.
    coordinator_only: bool,
    /// Puts the one-shot retry note back when no session was launched.
    keep_note: &'a (dyn Fn() + Sync),
    /// May the session give its slot back while it waits on a command of its own? Not with
    /// two attempts, which share the task's commands (decision 1485).
    parks: bool,
}

/// How a session ended: its report, and the step's failure when it ran out of time.
struct Session {
    report: StepReport,
    timeout: Option<String>,
    /// The session was stopped at a task-budget limit (task 2416).
    budget: Option<crate::task_budget::Hit>,
}

/// The name of a session's socket and hosts: one per step run, and one more for a second
/// attempt.
fn session_key(c: &Ctx) -> String {
    let alt = if c.alt { "-alt" } else { "" };
    // A step moved to another account starts its sessions under a key of its own (task 1645).
    let moved = crate::moves::moves_done(&c.d.task_dir(c.task));
    let moved = if moved > 0 {
        format!("m{moved}")
    } else {
        String::new()
    };
    format!("t{}r{}{moved}{alt}", c.task.0, c.run.0)
}

/// What a session's `run_check` runs, with its records kept in `dir`.
fn test_checks(c: &Ctx, dir: &Path, extra: mason_adapter_api::DeadlineExtra) -> TestChecks {
    let alt = if c.alt { "-alt" } else { "" };
    TestChecks {
        // The command of the test step, layered exactly as the test step itself resolves it
        // (runtime and task overrides included).
        cmd: test_commands(&c.d, &c.def, c.project_id, Some(c.task)),
        wt: c.wt.clone(),
        timeout: c.live().test_timeout,
        slots: CheckSlots::new(c),
        extra,
        id_prefix: format!("t{}r{}-check{alt}", c.task.0, c.run.0),
        log_dir: dir.to_path_buf(),
        suites: DevSuites::of(&c.def, c.project.base_ref()),
        diag: DevSuites::of_step(&c.def, c.project.base_ref()),
        task: c.task.0,
        run: c.run.0,
        base_fold: None,
        project: c.project.id.clone(),
        xcode: crate::xcodecache::env(&c.d, &c.project, c.task.0, &c.wt),
        reds: Default::default(),
        last_red: std::sync::Mutex::new(load_last_red(dir, c.task.0, c.run.0)),
        check_failing: Default::default(),
        replay: Default::default(),
        splitting: Default::default(),
        calls: Arc::new(Calls::at(dir, c.run.0)),
        gating: Default::default(),
    }
}

/// Run one agent session to its end: the contract, the launch (or the session found again),
/// holds, lost hosts and the retry ladder. `dir` holds its records: the task's folder, or a
/// second attempt's own. `None` when there is nothing to conclude.
fn run_session(c: &Ctx, input: &SessionInput, dir: &Path) -> Option<Session> {
    let SessionInput {
        kind,
        prompt,
        escalate_to,
        review_task,
        plan,
        remote_shims,
        coordinator_only,
        keep_note,
        parks,
    } = *input;
    let plan: Option<Value> = plan.cloned();
    let dir = dir.to_path_buf();
    let key = session_key(c);
    // `run_check` runs the project's tests.
    let tests_cmd = test_commands(&c.d, &c.def, c.project_id, Some(c.task));
    let reuse_key = tests_cmd
        .as_ref()
        .map(|t| crate::cmdreuse::command_key(t.build.as_deref(), &t.test));
    // Kept in the task's folder per run, so a re-attach after a daemon restart keeps what
    // was credited before it (s417).
    let deadline_extra =
        mason_adapter_api::DeadlineExtra::kept_in(dir.join(credit_file_name(c.run.0)));
    // The agent's own `mason run` commands that wait in the queue add to it too (s363),
    // until this step ends.
    if !c.alt {
        c.d.broker.credit_waits_to(c.task, deadline_extra.clone());
    }
    // This session's waits on its own commands; the task's is the first attempt's.
    let own = own_wait_of(c, deadline_extra.clone(), parks);
    if !c.alt {
        c.d.set_own_wait(c.task, own.clone());
    }
    let mut checks = test_checks(c, &dir, deadline_extra.clone());
    checks.base_fold = (kind == StepKind::Develop).then(|| (c.project_id, c.project.base_ref()));
    // A long wait renews the agent's prompt cache or continues in a fresh session (#1525).
    let (gate, checks): (Option<SubmitGate>, Box<dyn CheckHandler>) = if c.alt {
        (None, Box::new(checks))
    } else {
        let checks = Arc::new(checks);
        let suites = session_gate(c, kind, review_task);
        let gate = (!suites.is_empty()).then(|| SubmitGate {
            checks: checks.clone(),
            suites,
            max_reds: gate_max_reds(&c.step),
            reds: Default::default(),
            note_file: dir.join(format!("submit-gate-r{}.txt", c.run.0)),
        });
        let wt = c.wt.clone();
        let early = crate::earlyred::Early {
            watch: checks.slots.watch.clone(),
            tree: Arc::new(move || crate::hostedcheck::tree_key(&wt)),
        };
        let time: Arc<dyn crate::longwait::Time> = Arc::new(crate::longwait::RealTime::default());
        let facts = crate::longwait::facts(c.run.0);
        // Before any reattach, so that a restarted daemon knows when the last turn was.
        facts.keep_in(
            dir.join(format!("cache-turn-r{}.json", c.run.0)),
            time.clone(),
        );
        let long = crate::longwait::LongWait::new(
            checks.clone(),
            Arc::new(SlotHandle(checks.clone())),
            facts,
            crate::longwait::Policy::default(),
            time,
            Some(early),
        );
        let boxed: Box<dyn CheckHandler> =
            Box::new(long.with_probe(c.task.0, Arc::new(CheckProbe(checks))));
        (gate, boxed)
    };
    let validator = (kind == StepKind::Develop && !review_task).then(|| {
        let (d, task, project) = (c.d.clone(), c.task, c.project.id.clone());
        change_validator(
            c.wt.clone(),
            c.project.base_ref(),
            c.branch.clone(),
            c.d.caps_for(&c.project),
            c.project.self_cfg.as_ref().map(|s| {
                weakening_check(c, s, dir.join(format!("weakening-note-r{}.txt", c.run.0)))
            }),
            Some(PlannedChange {
                plan: {
                    let mut text = c.body.clone();
                    if let Some(p) = &plan {
                        text.push('\n');
                        text.push_str(&p.to_string().replace("\\n", "\n"));
                    }
                    text
                },
                note_file: dir.join(format!("source-free-note-r{}.txt", c.run.0)),
            }),
            crate::contentscan::Source::new(&c.d.cfg.config_dir, &c.project.id),
            Box::new(move || crate::introspect::is_analyst_task(&d, task, &project)),
            credit_check(c, &dir),
        )
    });
    let validator = validator.or_else(|| {
        (kind == StepKind::Review).then(|| -> Validator {
            let mut text = format!("{}\n{}", c.title, c.body);
            if let Some(p) = &plan {
                text.push('\n');
                text.push_str(&p.to_string().replace("\\n", "\n"));
            }
            let quotes = review_validator(c.wt.clone(), c.project.base_ref(), text);
            // A review from round 2 on answers the earlier findings and keeps to the line rule
            // (task 1135).
            let (dir, wt) = (dir.clone(), c.wt.clone());
            Box::new(move |tool, args| {
                let mut p = quotes(tool, args).err().unwrap_or_default();
                if tool == "submit_review" {
                    let all = crate::reviewrounds::rounds(&dir);
                    let last = all.last().and_then(|r| r["head"].as_str()).unwrap_or("");
                    let diff = (!last.is_empty())
                        .then(|| git::run(&wt, &["diff", "-U0", last, "HEAD"]).ok())
                        .flatten();
                    p.extend(crate::reviewrounds::problems(&all, args, diff.as_deref()));
                }
                if p.is_empty() {
                    Ok(())
                } else {
                    Err(p)
                }
            })
        })
    });
    // Each acceptance criterion is reported on by develop and graded by review (task 1136).
    let validator = validator.map(|inner| -> Validator {
        let (plan, dir) = (plan.clone(), dir.clone());
        Box::new(move |tool, args| {
            let mut p = inner(tool, args).err().unwrap_or_default();
            if let Some(plan) = &plan {
                if tool == "submit_change" {
                    p.extend(crate::criteria::change_problems(plan, args));
                } else if tool == "submit_review" {
                    let change: Value = std::fs::read_to_string(dir.join("change.json"))
                        .ok()
                        .and_then(|t| serde_json::from_str(&t).ok())
                        .unwrap_or_default();
                    p.extend(crate::criteria::review_problems(plan, &change, args));
                }
            }
            if p.is_empty() {
                Ok(())
            } else {
                Err(p)
            }
        })
    });
    // A head whose tree was red on the test step, unchanged since, is not submitted again.
    let validator = match (validator, reuse_key) {
        (Some(v), Some(key)) => Some(refuse_known_red(v, c.d.clone(), c.wt.clone(), key)),
        (v, _) => v,
    };
    let validator = match (validator, gate) {
        (Some(v), Some(g)) => Some(submit_gated(v, g)),
        (v, _) => v,
    };
    let validator = match validator {
        None if review_task => Some(crate::review::validator(c.wt.clone())),
        v => v,
    };
    let contract = ContractHandle::with_validator(kind, checks, validator);
    if let Some(tools) = &c.step.tools {
        contract.restrict_tools(tools.clone());
    }
    // A decision card that does not fit gets a cheap rewrite if the project
    // has one; otherwise (or if that fails) the contract rebuilds it.
    if let Some(cmd) = c.project.card_rewriter.clone() {
        contract.set_ask_rewriter(Box::new(move |card, problems| {
            let input = serde_json::json!({"card": card, "problems": problems}).to_string();
            let out = run_filter(&cmd, &input)?;
            serde_json::from_str(out.trim()).ok()
        }));
    }
    // An accepted submission is made durable before the agent is told, so a
    // daemon that dies before recording the step's result still knows it.
    let accepted_file = dir.join(format!("accepted-r{}.json", c.run.0));
    if let Some(v) = std::fs::read_to_string(&accepted_file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        contract.restore_accepted(v["tool"].as_str().unwrap_or_default(), v["args"].clone());
    }
    // A question is made durable in the same way (task 4257): the agent ends its turn after
    // asking, so a daemon that restarts before recording it must still find it.
    let asked_file = dir.join(format!("asked-r{}.json", c.run.0));
    if let Some(card) = std::fs::read_to_string(&asked_file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        contract.restore_asked(card);
    }
    {
        let (path, d) = (asked_file, c.d.clone());
        contract.set_on_ask(Box::new(move |card| {
            let Some(card) = card else {
                let _ = std::fs::remove_file(&path);
                return;
            };
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, card.to_string()).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
            d.crash.point("asked_persisted");
        }));
    }
    // The answer given to each call id of this run, so a call the agent's bridge sends again
    // after a takeover is answered the same and not applied twice (#2087).
    contract.set_replay_file(&dir.join(format!("replies-r{}.jsonl", c.run.0)));
    {
        let (path, d) = (accepted_file.clone(), c.d.clone());
        contract.set_on_accept(Box::new(move |tool, args| {
            let tmp = path.with_extension("tmp");
            let body = serde_json::json!({"tool": tool, "args": args}).to_string();
            if std::fs::write(&tmp, body).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
            d.crash.point("accepted_persisted");
        }));
    }
    // The write-time rules, from the base commit (s1152): `mason hook edit` asks here.
    if !kind.read_only() {
        let rules = crate::rules::Checker::new(
            &c.project.path,
            &c.project.base_ref(),
            &c.wt,
            &c.task_dir(),
            c.run.0,
            &c.step.name,
        );
        contract.set_on_edit(Arc::new(move |input| rules.answer(input)));
    }
    // CI logs and artifacts, fetched by MASON into the task's folder (task 1466).
    crate::cifiles::attach(&contract, &c.project, c.task_dir());
    // The listed workflows a develop agent may start on its branch (task 4303).
    if kind == StepKind::Develop && !review_task && !c.alt {
        crate::agentrun::attach(&contract, workflow_request(c), script_request(c));
    }
    // MASON's own state, for the read-only kinds that have no Bash (task 1495).
    crate::statetools::attach_in(&contract, &c.d, &c.wt);
    // After `attach_in`, which sets the same steps hook without a task and would replace this one:
    // a node step naming the task's branch gets the branch pushed.
    crate::ownersteps::attach_hosts_for(&contract, &c.d, Some(c.task));
    {
        // Kept as the call is accepted, so a round that then fails leaves its notes.
        let (dir, run, step) = (dir.clone(), c.run.0, c.step.name.clone());
        contract.set_on_tried(Box::new(move |list| {
            crate::tried::keep(&dir, run, &step, list)
        }));
    }
    if let Err(e) = contract.serve_session(&c.d, &c.d.cfg.sockets_dir().join(format!("{key}.sock")))
    {
        let why = format!("cannot serve the step contract: {e}");
        if c.alt {
            tracing::warn!(task = c.task.0, "second attempt: {why}");
        } else {
            c.fail(why);
        }
        return None;
    }
    let socket_up_ms = crate::daemon::now_ms();
    {
        let (d, task) = (c.d.clone(), c.task.0);
        contract.set_on_unavailable(Box::new(move |calls, down_ms| {
            crate::takeover_cost::tool_errors(&d, task, calls, down_ms)
        }));
    }
    if !c.alt {
        if let Some(down) = since_recovered(c) {
            tracing::info!(
                task = c.task.0,
                run = c.run.0,
                socket_down_ms = down.as_millis() as u64,
                "recovered agent: contract socket served again"
            );
        }
    }

    let adapter = adapter(c);
    let mut spec = SessionSpec::new(kind, prompt, &c.wt);
    spec.deadline_extra = deadline_extra;
    // The chosen account's adapter runs the step; the project's ladder names the preferred
    // adapter's models, so another adapter starts from its own tier mapping alone (task 2195).
    // Both providers go through the mapping: the requested tier and level
    // become the real model and effort, unless something names them outright.
    let (agent, eff) = session_agent(c);
    let step_provider = agent.provider;
    for p in &eff.problems {
        tracing::warn!(project = %c.project.id, "{p}");
    }
    let (res, foreign_note) = drop_foreign_model(&c.res, c.project.agent().provider, step_provider);
    let mut launched = mason_definition::tiers::launch(&res, &eff.mapping, &agent.ladder);
    if let Some(n) = foreign_note {
        tracing::warn!(task = c.task.0, "{n}");
        launched.model_from = n;
    }
    // What the project names for a second develop attempt wins (task 3796).
    if let Some(m) = &c.own_model {
        launched.model = Some(m.clone());
        launched.model_from = "attempt_b_model".into();
    }
    if let Some(e) = &c.own_effort {
        launched.effort = Some(e.clone());
        launched.effort_from = "attempt_b_effort".into();
    }
    // One of two attempts of a round keeps what it launched apart from the other's.
    let attempt = forked::started(c).then_some(if c.alt { "b" } else { "a" });
    if review_task {
        crate::review::pin_effort(&c.d, c.task, &c.step.name, &mut launched);
    }
    let rec = LaunchRec {
        launched: &launched,
        provider: crate::tiermap::name(step_provider),
        max: agent.max_retries,
        tries: std::cell::Cell::new(0),
        moved_from: std::cell::RefCell::new(String::new()),
        escalated: std::cell::Cell::new(false),
        attempt,
    };
    spec.model = launched.model.clone();
    // The account's own model and endpoint (task 1631): the model unless something
    // (a step, the project, the task) names one outright.
    if let Some(a) = c.d.accounts.iter().find(|a| a.name == c.project.account) {
        if res.model.is_none() && c.own_model.is_none() {
            if let Some(m) = &a.model {
                spec.model = Some(m.clone());
            } else if a.is_node_model() {
                // A node-hosted account without a model uses the one the node serves.
                if let Some(Ok(p)) = crate::localmodel::place(&c.d, a) {
                    spec.model = Some(p.model);
                }
            }
        }
    }
    // A local model has one model: the escalation never names another.
    let local_account =
        c.d.accounts.iter().any(|a| {
            a.name == c.project.account && (a.local_model().is_some() || a.is_node_model())
        });
    // The escalation names a model of the project's provider, and a model named for the
    // second attempt wins over it.
    if let Some(m) = escalate_to
        .filter(|_| !local_account)
        .filter(|_| c.own_model.is_none())
        .filter(|_| !c.alt || step_provider == c.project.agent().provider)
        .filter(|m| spec.model.as_deref() != Some(*m))
    {
        *rec.moved_from.borrow_mut() = spec.model.clone().unwrap_or_default();
        rec.escalated.set(true);
        spec.model = Some(m.to_string());
    }
    spec.effort = launched.effort.clone();
    if let Some(name) = attempt {
        // The other attempt's launch row is in the same run: update this one's only.
        let (d, run, ran, dir) = (c.d.clone(), c.run.0, c.ran.clone(), c.task_dir());
        let alt = c.alt;
        spec.on_model = Some(Arc::new(move |m| {
            if !alt {
                crate::longwait::facts(run).set_model(m);
            }
            let mut r = ran.lock().unwrap_or_else(|e| e.into_inner());
            r.reported = m.to_string();
            crate::attempts::save_ran(&dir, run, name, &r);
            let _ = d
                .store
                .set_reported_model_of(run, &r.provider, &r.asked, &r.effort, m);
        }));
    } else {
        let (d, run) = (c.d.clone(), c.run.0);
        spec.on_model = Some(Arc::new(move |m| {
            // A long check wait prices a cache read by the session's model.
            crate::longwait::facts(run).set_model(m);
            let _ = d.store.set_reported_model(run, m);
        }));
    }
    {
        let (d, acct, task) = (c.d.clone(), c.project.account.clone(), c.task.0);
        spec.on_live = Some(Arc::new(move || crate::holds::probe_ok(&d, &acct, task)));
    }
    spec.env = c.project.agent_env.clone();
    // The account's endpoint (task 1631), after the project's own environment so the account wins.
    if let Some(e) =
        c.d.accounts
            .iter()
            .find(|a| a.name == c.project.account)
            .and_then(|a| a.endpoint.as_ref())
    {
        let var = crate::adapter_registry::desc(step_provider).endpoint_env;
        spec.env.retain(|(k, _)| k != var);
        spec.env.push((var.to_string(), e.clone()));
    }
    if remote_shims {
        crate::agentshim::apply(&mut spec.env, &c.d.cfg.data_dir, coordinator_only);
    }
    // Only when the owner set a collector: the session exports its own spans and token counts
    // into this task's trace (s1417).
    if step_provider == Provider::Claude {
        let who = crate::telemetry::Session {
            task: c.task,
            run: c.run,
            project: &c.project.id,
            step: &c.step.name,
        };
        crate::telemetry::agent_env(&c.d, &mut spec.env, &who);
    }
    // Whoever the agent runs `mason run` for: it ranks the request as this
    // task's pipeline work. Set last so a project's agent_env cannot name
    // another task.
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    spec.env.push(("MASON_TASK".into(), c.task.0.to_string()));
    // The agent's credential (#2378): a token for this run, valid while the run is live. The
    // `mason` CLI presents it in place of the owner secret, so the agent acts as an agent.
    crate::principal::put_token(&mut spec.env, &c.d, c.run.0);
    spec.env.retain(|(k, _)| k != "MASON_TASK_CACHE");
    spec.env.push((
        "MASON_TASK_CACHE".into(),
        crate::taskcache::own_dir(&c.d, c.task.0),
    ));
    spec.tool_timeout = tool_timeout_for(kind, c.live());
    let budget = c
        .res
        .budget
        .as_ref()
        .map_or(c.live().step_timeout, |a| a.value);
    spec.deadline = Some(budget);
    // The host counts the limit from when it started, so what was credited and granted
    // before a daemon restart is read back and kept on disk (s401).
    let extra_file = dir.join(format!("deadline-extra-r{}.kv", c.run.0));
    let on_disk = crate::deadline::load(&spec.deadline_extra, &extra_file);
    // A develop agent that keeps committing or producing output gets more time, up to
    // twice the budget (s401); it ends with the step.
    let seen = Arc::new(Seen::default());
    let started = Instant::now();
    // What the step had already run when this process began watching it: the extender counts
    // from the launch, as the host's limit does, not from this daemon's start (#800).
    let already = {
        let launched =
            c.d.world()
                .ok()
                .and_then(|w| w.step_runs.get(&c.run).map(|r| r.started_at.0));
        launch_elapsed(launched, now_ms(), c.d.started_ms, started)
            .0
            .saturating_sub(started.elapsed())
    };
    let _extender = Some(()).map(|()| {
        let stop = Arc::new(AtomicBool::new(false));
        let (stop2, seen2, extra, wt) = (
            stop.clone(),
            seen.clone(),
            spec.deadline_extra.clone(),
            c.wt.clone(),
        );
        let head = move || git::run(&wt, &["rev-parse", "HEAD"]).unwrap_or_default();
        let mut ext = (kind == StepKind::Develop).then(|| {
            crate::deadline::Extender::new(
                budget,
                Duration::from_secs(120).min(budget / 4),
                head(),
                seen.count(),
            )
            .resume(Duration::from_millis(on_disk.1))
        });
        let mut last = on_disk;
        std::thread::spawn(move || {
            let every = crate::deadline::SAVE_EVERY;
            let mut wrote_at = Instant::now();
            while !stop2.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_secs(1));
                if let Some(e) = ext.as_mut() {
                    e.tick(already + started.elapsed(), &extra, &head, seen2.count());
                }
                last = crate::deadline::save_throttled(
                    &extra,
                    &extra_file,
                    last,
                    &mut wrote_at,
                    every,
                    false,
                );
            }
            // The last value is on disk when the step ends.
            crate::deadline::save_throttled(&extra, &extra_file, last, &mut wrote_at, every, true);
        });
        struct StopExtending(Arc<AtomicBool>);
        impl Drop for StopExtending {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        StopExtending(stop)
    });
    if kind == StepKind::Develop {
        spec.tool_timeout = develop_tool_timeout(
            spec.tool_timeout,
            spec.deadline.unwrap_or_default(),
            c.project.test_timeout,
        );
    }
    spec.run_key = Some(key.clone());
    spec.tools = c.step.tools.clone();
    // The run's live record and its silence note are the first attempt's.
    spec.idle = Some(mason_adapter_api::IdlePolicy {
        alert_after: c.project.agent_idle_alert,
        stop_after: c.project.agent_idle_stop,
        waiting: Some(idle_wait(c.d.clone(), own.clone())),
        report: {
            let (d, run, task, step) = (c.d.clone(), c.run.0, c.task.0, c.step.name.clone());
            let alt = c.alt;
            Arc::new(move |ms| {
                if alt {
                    crate::attempts::live_update(&d, task, run, |l| l.silent_ms = ms);
                    return;
                }
                let mut m = d.silent.lock().unwrap_or_else(|e| e.into_inner());
                match ms {
                    Some(silent_ms) => {
                        m.insert(
                            run,
                            crate::daemon::SilentAgent {
                                task,
                                step: step.clone(),
                                silent_ms,
                            },
                        );
                    }
                    None => {
                        m.remove(&run);
                    }
                }
            })
        },
    });
    {
        let (d, run) = (c.d.clone(), c.run);
        let seen = seen.clone();
        let alt = c.alt;
        spec.progress = Some(Arc::new(move |stream, off, bytes| {
            seen.touch();
            if !alt {
                d.progress_observe(run, stream, off, bytes)
            }
        }));
    }
    // The task's budget, enforced while the session runs (task 2416): alt sessions count too.
    let budget_guard = crate::task_budget::Guard::for_task(&c.d, c.task);
    {
        let (d, run, alt, task) = (c.d.clone(), c.run, c.alt, c.task.0);
        let guard = budget_guard.clone();
        let api = c.d.accounts.iter().any(|a| {
            a.name == c.project.account && matches!(a.billing, crate::providers::Billing::Api)
        });
        spec.on_tokens = Some(Arc::new(move |stream, t| {
            guard.watch(&d, stream, t);
            if alt {
                let used = [t.input, t.output, t.cache_read, t.cache_create];
                let used = used.iter().flatten().sum();
                crate::attempts::live_update(&d, task, run.0, |l| {
                    l.streams.insert(stream.to_string(), used);
                });
                return;
            }
            d.progress_tokens(
                run,
                stream,
                mason_core::progress::Tokens {
                    input: t.input,
                    output: t.output,
                    cache_read: t.cache_read,
                    cache_write: t.cache_create,
                    // Spend belongs to an api account (decision 0043).
                    cost_nano_usd: t
                        .cost_usd
                        .filter(|_| api)
                        .map(mason_core::progress::Tokens::cost_nano),
                },
            )
        }));
    }
    // The agent's counts, todo list and tool calls reach the live record as they happen.
    if !c.alt {
        c.d.progress_agent(c.run);
        let (d, run) = (c.d.clone(), c.run);
        contract.set_on_progress(Arc::new(move |r| d.progress_agent_report(run, r)));
    }
    {
        let (d, run) = (c.d.clone(), c.run);
        let run_task = c.task.0;
        let seen = seen.clone();
        let task_dir = dir.clone();
        let alt = c.alt;
        let account = c.project.account.clone();
        // What the last session of this task had in its context is not this one's.
        if !alt {
            d.local_live.forget_context(run_task);
        }
        spec.on_agent_event = Some(Arc::new(move |ev| {
            seen.touch();
            if let mason_adapter_api::AgentEvent::Context { used, .. } = ev {
                if !alt {
                    d.local_live.note_context(run_task, &account, *used);
                }
            }
            if let mason_adapter_api::AgentEvent::Text(t) = ev {
                if !alt {
                    d.provider_waits.note_text(run_task, t);
                }
            }
            if let mason_adapter_api::AgentEvent::Skill { name } = ev {
                crate::skills::record(&task_dir, run.0, name);
            }
            crate::edits::record(&task_dir, run.0, ev);
            crate::toolerrors::record(&task_dir.join(crate::toolerrors::FILE), run.0, ev);
            if !alt {
                d.progress_agent_event(run, ev);
                // What a resume after a long wait wrote and read (#1525), and a session's
                // first turn.
                if let Some(rec) = crate::longwait::facts(run.0).observe(ev) {
                    crate::longwait::record_resume(&task_dir, run.0, &rec);
                }
            }
        }));
    }
    // Wired before any reattach, so a session found again sees what was already accepted.
    spec.accepted = contract.flag();
    spec.contract = Some(contract.clone());
    let shutdown = c.d.shutdown.clone();
    spec.detach = Some(Arc::new(move || shutdown.stopped()));

    let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
    let recovered = if c.alt {
        c.found_again.load(Ordering::SeqCst)
    } else {
        c.d.recovered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&c.run)
            .is_some()
    };
    let first = match adapter.reattach(&key, spec.clone()) {
        Ok(Some(mut h)) => {
            // A second attempt takes its slot back beside the first's. Its session is running,
            // so a held account does not stop it.
            if recovered && c.alt {
                forked::alt_lease(c, &|| still_open(c));
            }
            if recovered && !c.alt && lease_after_recovery(c).is_err() {
                // Moved while it waited at its account's limit: the recovered session is
                // stopped and the step starts again on the other account, in the same worktree,
                // with the hand-off note.
                if let Some(to) = c.d.provider_waits.moving(c.task.0) {
                    h.cancel();
                    move_session(c, &c.project.account, &to);
                    c.agent_wait.store(true, Ordering::SeqCst);
                    c.d.provider_waits.end(c.task.0);
                }
                contract.shutdown();
                return None;
            }
            // The session found again keeps the model and effort it was launched
            // with, whatever the provider file says now; one reattach row is
            // written only when this run has no record at all.
            let before = c.d.store.launches(c.run.0).unwrap_or_default();
            let kept = attempt.and_then(|n| crate::attempts::ran(&c.task_dir(), c.run.0, n));
            if let Some(r) = kept {
                spec.model = Some(r.asked.clone()).filter(|m| !m.is_empty());
                spec.effort = Some(r.effort.clone()).filter(|m| !m.is_empty());
                *c.ran.lock().unwrap_or_else(|e| e.into_inner()) = r;
            } else {
                match before.iter().rev().find(|r| r.kind != "retry") {
                    Some(r) => {
                        spec.model = Some(r.model.clone()).filter(|m| !m.is_empty());
                        spec.effort = Some(r.effort.clone()).filter(|m| !m.is_empty());
                    }
                    None => rec.write(c, "reattach", &spec),
                }
            }
            if !c.alt {
                crate::takeover_cost::recovered(&c.d, c.task.0, c.run.0, socket_up_ms);
            }
            // The turn that ended to wait for a workflow run is found again as that wait.
            if !c.alt && crate::agentrun::waiting(&c.d, c.task.0, c.run.0) {
                contract.restore_suspended(mason_adapter_api::contract::WORKFLOW_WAIT);
            }
            runner.adopt(h, spec.clone(), &contract)
        }
        _ => {
            // No live session to go back to: a launch, after the waits a new step has.
            if recovered && !c.alt && waits_after_recovery(c).is_err() {
                start_elsewhere(c);
                contract.shutdown();
                return None;
            }
            // Looked at now, not when the task was claimed (s1287).
            if crate::agentbin::check(&c.d, c.project_id) {
                keep_note();
                c.agent_wait.store(true, Ordering::SeqCst);
                contract.shutdown();
                return None;
            }
            rec.write(c, "launch", &spec);
            runner.run(spec.clone(), &contract)
        }
    };
    if c.d.is_shutting_down() {
        contract.shutdown();
        return None;
    }
    let Some(mut report) = settle_all(c, &runner, first, &spec, &contract, &rec, &budget_guard)
    else {
        if c.agent_wait.load(Ordering::SeqCst) {
            keep_note();
        }
        if c.agent_wait.load(Ordering::SeqCst) || c.d.is_shutting_down() {
            contract.shutdown();
        }
        return None;
    };
    record_usage(c, &spec, &report);
    // A lost host whose work was accepted is not replaced, so what it left running is
    // stopped here.
    if report.after_accept.is_some() {
        let root = c.d.cfg.hosts_dir();
        for id in mason_adapters::hosted::lost_invocations(&root, &session_key(c)) {
            mason_step_host::registry::reap_dir_by(
                &root.join(id),
                "daemon: reaping a lost host whose work was accepted",
            );
        }
    }

    // The retry ladder: a step that ended with no result, or whose agent
    // crashed, is tried again from a fresh session on the next model up. Not
    // after a timeout (more model would not be more time), a hold (a wait) or a
    // question (the owner's turn). An empty ladder never retries.
    let mut tries = 0;
    while tries < agent.max_retries
        && budget_guard.tripped().is_none()
        && worth_a_stronger_model(&report.end)
    {
        let Some(next) = mason_definition::builtin::next_up(&agent.ladder, spec.model.as_deref())
        else {
            break;
        };
        tries += 1;
        *rec.moved_from.borrow_mut() = spec.model.clone().unwrap_or_default();
        spec.model = Some(next.to_string());
        spec.run_key = Some(format!("{key}u{tries}"));
        rec.tries.set(tries);
        // Held meanwhile: wait for the account before another session starts.
        if get_lease(c).is_err() {
            if c.agent_wait.load(Ordering::SeqCst) {
                contract.shutdown();
            }
            return None;
        }
        rec.write(c, "retry", &spec);
        let again = runner.run(spec.clone(), &contract);
        let Some(r) = settle_all(c, &runner, again, &spec, &contract, &rec, &budget_guard) else {
            if c.agent_wait.load(Ordering::SeqCst) {
                keep_note();
                contract.shutdown();
            }
            return None;
        };
        record_usage(c, &spec, &r);
        report = r;
    }
    contract.shutdown();
    if matches!(report.end, StepEnd::Failed(FailReason::Timeout)) {
        let commits = git::run(
            &c.wt,
            &[
                "rev-list",
                "--count",
                &format!("{}..HEAD", c.project.base_ref()),
            ],
        )
        .ok()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
        // From the step's recorded launch, not from this process: a daemon that restarted
        // during the step started `started` again (#799).
        let launched =
            c.d.world()
                .ok()
                .and_then(|w| w.step_runs.get(&c.run).map(|r| r.started_at.0));
        let (elapsed, restarted) = launch_elapsed(launched, now_ms(), c.d.started_ms, started);
        let mut note = crate::deadline::timeout_note(
            budget,
            elapsed,
            restarted,
            &spec.deadline_extra,
            seen.silent_for(),
            commits,
        );
        if let Some(r) = own.last() {
            note = format!("{note}; {}", crate::ownwait::stop_note(&r));
        }
        tracing::warn!(task = c.task.0, run = c.run.0, "{note}");
        return Some(Session {
            report,
            timeout: Some(note),
            budget: None,
        });
    }
    Some(Session {
        report,
        timeout: None,
        budget: budget_guard.tripped(),
    })
}

/// The time since the step's launch (`launched_ms`, from its recorded start), and whether the
/// daemon started after it. Without a record, the time since `started` in this process.
fn launch_elapsed(
    launched_ms: Option<u64>,
    now_ms: u64,
    daemon_started_ms: u64,
    started: Instant,
) -> (Duration, bool) {
    match launched_ms {
        Some(l) if l > 0 => (
            Duration::from_millis(now_ms.saturating_sub(l)),
            daemon_started_ms > l,
        ),
        _ => (started.elapsed(), false),
    }
}

/// The session slot of an agent step that may give it back for a command of its own: taken
/// back through the queue at the step's own rank, the wait added to its deadline.
fn own_wait_of(
    c: &Ctx,
    extra: mason_adapter_api::DeadlineExtra,
    parks: bool,
) -> Arc<crate::ownwait::OwnWait> {
    let slots = CheckSlots::new(c);
    let lease = c.lease.clone();
    crate::ownwait::OwnWait::new(
        c.task,
        lease,
        parks.then_some(c.d.cfg.agent_run_park_after),
        Box::new(move |wanted| {
            let needs = crate::sched::needs_of(&slots.agent_uses, Some(&slots.account));
            let leave = || !wanted();
            credit_wait(&extra, CHECK_CREDIT_EVERY, || {
                slots
                    .acquire(needs, &slots.step, false, None, Some(&leave), false)
                    .ok()
            })
        }),
    )
}

/// What the idle watcher asks of an agent step's own commands.
fn idle_wait(d: Arc<Daemon>, own: Arc<crate::ownwait::OwnWait>) -> mason_adapter_api::IdleWait {
    let park = d.cfg.agent_run_park_after;
    let last = own.clone();
    mason_adapter_api::IdleWait {
        every: (park / 4).clamp(Duration::from_millis(20), Duration::from_secs(1)),
        look: Arc::new(move |l| own.tick(&d, l.output, l.busy, l.quiet)),
        note: Arc::new(move || last.last().map(|r| crate::ownwait::stop_note(&r))),
    }
}

/// What the agent has produced: a count of chunks and events, and when the last came.
#[derive(Default)]
struct Seen {
    n: AtomicU64,
    last_ms: AtomicU64,
    first_ms: AtomicU64,
}

impl Seen {
    fn touch(&self) {
        self.n.fetch_add(1, Ordering::SeqCst);
        self.last_ms.store(now_ms(), Ordering::SeqCst);
    }
    fn count(&self) -> u64 {
        self.n.load(Ordering::SeqCst)
    }
    fn silent_for(&self) -> Duration {
        let last = self.last_ms.load(Ordering::SeqCst);
        let from = if last == 0 {
            self.first_ms.load(Ordering::SeqCst)
        } else {
            last
        };
        Duration::from_millis(now_ms().saturating_sub(from))
    }
}

/// What the daemon writes down each time an agent step starts a session.
struct LaunchRec<'a> {
    launched: &'a mason_definition::tiers::Launch,
    provider: &'static str,
    max: u32,
    tries: std::cell::Cell<u32>,
    moved_from: std::cell::RefCell<String>,
    /// The model was raised for the task's last test round (s251).
    escalated: std::cell::Cell<bool>,
    /// `a` or `b` in a round of two develop attempts.
    attempt: Option<&'static str>,
}

impl LaunchRec<'_> {
    /// Append a launch row: what was asked for, and what `spec` really passes to the CLI.
    fn write(&self, c: &Ctx, kind: &str, spec: &SessionSpec) {
        let l = self.launched;
        let retried = self.tries.get() > 0;
        let row = mason_store::LaunchRow {
            run: c.run.0,
            task: c.task.0,
            step: c.step.name.clone(),
            kind: kind.into(),
            tier: l.tier.map(|t| t.name().to_string()).unwrap_or_default(),
            level: l.level.name().to_string(),
            req_model: l.mapped.model.clone().unwrap_or_default(),
            req_effort: l.mapped.effort.clone().unwrap_or_default(),
            model: crate::provider_stats::own_model(self.provider, spec.model.as_deref())
                .unwrap_or_default()
                .into(),
            effort: spec.effort.clone().unwrap_or_default(),
            provider: self.provider.into(),
            model_from: if retried {
                "the retry ladder".into()
            } else if self.escalated.get() {
                "escalated for the last round (escalate_model)".into()
            } else {
                l.model_from.clone()
            },
            effort_from: l.effort_from.clone(),
            retry_n: self.tries.get(),
            retry_max: self.max,
            moved_up_from: self.moved_from.borrow().clone(),
            overridden: l.overridden,
            at_ms: now_ms(),
            ..Default::default()
        };
        if let Some(name) = self.attempt {
            let mut ran = c.ran.lock().unwrap_or_else(|e| e.into_inner());
            *ran = crate::attempts::Ran {
                account: c.project.account.clone(),
                provider: row.provider.clone(),
                asked: row.model.clone(),
                reported: String::new(),
                effort: row.effort.clone(),
            };
            crate::attempts::save_ran(&c.task_dir(), c.run.0, name, &ran);
        }
        if let Err(e) = c.d.store.record_launch(row) {
            tracing::warn!(task = c.task.0, "cannot record the launch: {e}");
        }
    }
}

/// Keep what the attempt reported: the provider's limits as the latest for the
/// account, and the tokens and cost against project, task, step and model.
pub(crate) fn record_usage(c: &Ctx, spec: &SessionSpec, report: &StepReport) {
    record_usage_on(c, &c.project.account, spec, report);
}

/// [`record_usage`] for a session that ran on `account`.
pub(crate) fn record_usage_on(c: &Ctx, account: &str, spec: &SessionSpec, report: &StepReport) {
    let t = &report.tokens;
    let used = [t.input, t.output, t.cache_read, t.cache_create];
    c.spent
        .fetch_add(used.iter().flatten().sum(), Ordering::SeqCst);
    if let Some(u) = &report.usage {
        crate::usage::record_snapshot(&c.d, account, u);
    }
    if let Some((asked, used, _)) = report.effort_retries.first() {
        crate::effort_refusal::note(account, asked, used);
        crate::attention::sync_alerts(&c.d);
    }
    if let Some(key) = &spec.run_key {
        // The model as this session reported it, else as the run's launch row has it, else the
        // one asked for.
        let reported = report.model.clone().or_else(|| {
            // The run's last launch row may be the other attempt's.
            if forked::started(c) {
                let ran = c.ran.lock().unwrap_or_else(|e| e.into_inner());
                return Some(ran.reported.clone()).filter(|m| !m.is_empty());
            }
            c.d.store
                .launches(c.run.0)
                .ok()
                .and_then(|l| l.last().map(|r| r.reported_model.clone()))
                .filter(|m| !m.is_empty())
        });
        let adapter =
            c.d.accounts
                .iter()
                .find(|a| a.name == account)
                .map(|a| crate::providers::adapter_name(a.adapter))
                .unwrap_or_default();
        let who = crate::usage::Attempt {
            key,
            task: c.task.0,
            project: &c.project.id,
            step: &c.step.name,
            account,
            model: reported.as_deref().or(spec.model.as_deref()),
            adapter,
            elapsed_ms: report.elapsed_ms,
        };
        // Each CLI run apart (task 2182): a session resumed or continued afresh under this
        // key adds to what it already recorded, and a run followed again replaces itself.
        if report.runs.is_empty() {
            crate::usage::record_tokens(&c.d, &who, &report.tokens);
        } else {
            crate::usage::record_runs(&c.d, &who, &report.runs);
        }
        let session = report.session_id.as_deref().unwrap_or_default();
        crate::context::record(&c.d, &who, c.run.0, session, &report.context);
    }
}

/// `note`, for a resumed session, followed by the task's attached files when one was added
/// since this run started (task 4940): the prompt it holds does not name it.
fn with_new_attachments(c: &Ctx, kind: StepKind, note: String) -> String {
    let started =
        c.d.world()
            .ok()
            .and_then(|w| w.step_runs.get(&c.run).map(|r| r.started_at.0));
    let takes = matches!(
        kind,
        StepKind::Explore | StepKind::Develop | StepKind::Review
    );
    match started.and_then(|at| crate::attachments::block_since(&c.task_dir(), at)) {
        Some(b) if takes => format!("{note}\n\n{b}"),
        _ => note,
    }
}

/// A provider hold is a wait, never a failure: show it, wait, resume. `None`
/// when the task went away while waiting.
fn settle_holds(
    c: &Ctx,
    runner: &StepRunner,
    mut report: StepReport,
    spec: &SessionSpec,
    contract: &ContractHandle,
    rec: &LaunchRec,
) -> Option<StepReport> {
    while let StepEnd::Hold(reason) = &report.end {
        let account = &c.project.account;
        // The snapshot first: it may carry the reset the text lacks.
        if let Some(u) = &report.usage {
            crate::usage::record_snapshot(&c.d, account, u);
        }
        // The account is held, not just this task; if this was the probe it is
        // refused and backs off further.
        crate::holds::observe_end(&c.d, account, c.task.0, reason);
        crate::holds::session_ended(&c.d, account, c.task.0, true);
        // A usage limit is shown as the wait it is, with when it should pass (task 1645).
        if !c.alt
            && matches!(
                reason,
                mason_adapters::runner::HoldReason::UsageLimit { .. }
            )
        {
            c.d.provider_waits.begin(
                c.task.0,
                crate::moves::ProviderWait {
                    account: account.clone(),
                    until_ms: crate::holds::hold_of(&c.d, account).and_then(|h| h.until_ms),
                    reason: "usage limit".into(),
                    kind: "limit".into(),
                    since_ms: now_ms(),
                },
            );
        }
        // The session slot goes back while the account waits.
        c.release_lease();
        // Moved (by the owner or by itself): the step starts again on another account, in
        // the same worktree, from `run_inner`'s loop.
        if get_lease(c).is_err() {
            return None;
        }
        // No session id (an auth or credits failure printed only to stderr): there is nothing
        // to resume, so the step starts fresh, as `settle_all` does.
        if report.session_id.is_none() {
            record_usage(c, spec, &report);
            rec.write(c, "launch", spec);
            contract.clear_pending();
            report = runner.run(spec.clone(), contract);
        } else {
            rec.write(c, "resume", spec);
            let note = with_new_attachments(c, spec.step, hold_note());
            report = runner.resume(report, note, spec.clone(), contract);
        }
    }
    let account = &c.project.account;
    // The work was accepted, so there is nothing to wait for; a limit or an outage the
    // session ran into after that still holds the account.
    if let Some(end) = &report.after_accept {
        tracing::warn!(
            task = c.task.0,
            run = c.run.0,
            "accepted, though the session then ended badly: {}",
            end.how
        );
        if !c.alt {
            let said = format!("accepted; afterwards {}", end.how);
            c.d.progress_report(c.run, |p, now| p.set_message(&said, now));
        }
    }
    let held = report.hold();
    if let Some(reason) = held {
        if let Some(u) = &report.usage {
            crate::usage::record_snapshot(&c.d, account, u);
        }
        crate::holds::observe_end(&c.d, account, c.task.0, reason);
    }
    crate::holds::session_ended(&c.d, account, c.task.0, held.is_some());
    Some(report)
}

/// Marks the step run whose restarted session left the project's pin (decision 2907): holds
/// that run's id. A later step run of the task does not inherit the other account.
const MOVED_OFF_PIN: &str = "moved-off-pin";

/// End the wait at `from`'s limit and make the step start again on `to` (task 1645): the
/// handoff note goes in as the step's one-shot note, the new account is recorded for the task,
/// and later sessions use a key of their own.
fn move_session(c: &Ctx, from: &str, to: &str) {
    let dir = c.task_dir();
    let plan = std::fs::read_to_string(dir.join("plan.json")).ok();
    let diff = git::run(&c.wt, &["diff", &c.project.base_ref()]).unwrap_or_default();
    let (progress, messages) = {
        let mut lines = vec![];
        if let Some(p) = c.d.progress_of(c.run.0) {
            if !p.message.is_empty() {
                lines.push(p.message.clone());
            }
            lines.extend(p.todo.iter().map(|t| format!("[{}] {}", t.status, t.text)));
        }
        (lines, c.d.provider_waits.take_texts(c.task.0))
    };
    // The owner's move sets aside the project's pin and agent list: say which, and mark the
    // step run so its later steps go back to the project's routing (see `ctx`).
    let left = c.d.world().ok().and_then(|w| {
        let t = w.tasks.get(&c.task)?;
        let acct = c.d.accounts.iter().find(|a| a.name == to)?;
        crate::moves::left_text(&c.d.proxy_request(t), to, acct.adapter)
    });
    if left.is_some() {
        let _ = std::fs::write(dir.join(MOVED_OFF_PIN), c.run.0.to_string());
    }
    let why =
        c.d.provider_waits
            .get(c.task.0)
            .map_or_else(|| "its account is held".into(), |w| w.reason);
    let note = crate::moves::handoff_note(&crate::moves::Handoff {
        left: left.as_deref(),
        from,
        to,
        why: &why,
        task: c.task.0,
        title: &c.title,
        body: &c.body,
        plan: plan.as_deref(),
        diff: &diff,
        progress: &progress,
        messages: &messages,
    });
    let earlier = std::fs::read_to_string(dir.join(RETRY_NOTE)).unwrap_or_default();
    let note = if earlier.trim().is_empty() {
        note
    } else {
        format!("{}\n\n{note}", earlier.trim())
    };
    let _ = std::fs::write(dir.join(RETRY_NOTE), note);
    crate::moves::count_move(&dir);
    c.d.record_account(c.task, to);
    crate::moves::record_moved(&c.d, from, to);
    let said = format!("moved from {from} ({why}) to {to}");
    c.d.progress_report(c.run, |p, now| p.set_message(&said, now));
    tracing::info!(task = c.task.0, %from, %to, "{said}");
}

/// Does this crash say the session's transcript is gone, so it cannot be resumed?
fn transcript_gone(detail: &str) -> bool {
    let d = detail.to_lowercase();
    [
        "no conversation found",
        "no rollout found",
        "session not found",
        "could not find session",
    ]
    .iter()
    .any(|m| d.contains(m))
}

/// The CLI was stopped from outside (SIGTERM, status 143; or SIGKILL, 137) before it
/// gave a result: a restart or a reaper, not something the agent did.
/// How many times one step run is started again after its CLI was signaled. A daemon
/// restart or a reaper can hit the same step more than once in a row.
const MAX_SIGNALED_RETRIES: usize = 3;

fn cli_was_signaled(detail: &str) -> bool {
    detail.contains("the CLI exited with status 143 and no result")
        || detail.contains("the CLI exited with status 137 and no result")
        || detail.contains("the CLI was killed and gave no result")
}

/// The failure cause of an agent crash, from its detail. A killed or silent CLI and a lost
/// event stream are not the code's: they end as "no result" or a lost host, which are retried
/// (the 2026-12-15 audit: an unknown never ends as a red charged to the change).
fn crash_cause(detail: &str) -> FailCause {
    if detail.contains(mason_core::AGENT_UNREACHABLE) {
        FailCause::ApiUnreachable
    } else if (detail.starts_with("the CLI exited with status") && detail.contains("and no result"))
        || detail.starts_with("the CLI was killed and gave no result")
    {
        FailCause::NoResult
    } else if detail.contains("stream ended without Finished")
        || detail.contains("event stream lost")
    {
        FailCause::HostLost
    } else {
        FailCause::AgentError
    }
}

/// The prompt of a fresh session that carries on after the conversation outgrew the context.
fn overflow_brief(prompt: &str, changed: &str) -> String {
    format!(
        "{prompt}\n\n## Continuing in a new session\n\nYour earlier session grew past the \
         model's context window, so this session carries on from here with an empty \
         conversation. Everything you committed is in the worktree.\n\nWhat was changed (`git \
         log` and `git status` of the worktree):\n{changed}\n\nCarry on: finish what is \
         left, keeping your reads short, and submit when the change is complete."
    )
}

/// Holds, then lost hosts, until the step has an end that is neither. A lost host
/// (or one that never came up) is not a failure: it is recorded, the lease taken
/// again, and the step continued, with `resume` and a note when the journal gave a
/// session id and from the start when not. At most [`hl::MAX_AGENT_RESTARTS`] times
/// per step run, counted from the invocation directories so a daemon restart does
/// not reset it; one more loss ends the step, naming them all. A resume whose
/// transcript is gone starts fresh, once. `None` when the task went away meanwhile.
fn settle_all(
    c: &Ctx,
    runner: &StepRunner,
    first: StepReport,
    spec: &SessionSpec,
    contract: &ContractHandle,
    rec: &LaunchRec,
    budget: &crate::task_budget::Guard,
) -> Option<StepReport> {
    use crate::hostloss as hl;
    let root = c.d.cfg.hosts_dir();
    let base = session_key(c);
    let describe = |id: &str| -> (String, u64) {
        if let Some(note) = mason_adapters::hosted::silent_stop(&root.join(id)) {
            return (note, now_ms());
        }
        match mason_step_host::registry::lost_report(&root.join(id)) {
            Ok(r) => (r.to_string(), if r.at_ms > 0 { r.at_ms } else { now_ms() }),
            Err(_) => (format!("host {id} never came up"), now_ms()),
        }
    };
    let mut report = settle_holds(c, runner, first, spec, contract, rec)?;
    let mut resumed = false;
    let mut fresh_after_gone = false;
    let mut overflowed = false;
    let mut silent = false;
    let mut signaled_retries = 0usize;
    // How long this step run has waited for its API to be reachable, in all (#1257).
    let mut api_waited = Duration::ZERO;
    let mut api_waits = 0usize;
    let mut api_lost = false;
    // Lost invocations before a resumed session that reached its own end: they are
    // not counted toward the restart budget again (s399).
    let mut forgiven = 0usize;
    let mut lost_at = now_ms();
    // The prompt of a fresh session that continues after a long check.
    let mut brief: Option<String> = None;
    // What a lost session's commands were waiting on, for the note that continues it.
    let mut queued_note: Option<String> = None;
    // What a workflow run the session ended its turn on came to (task 4303).
    let mut workflow_note: Option<String> = None;
    loop {
        // Stopped at the task's budget (task 2416): the loss is the stop's, not a failure to
        // restart from.
        if budget.tripped().is_some() {
            return Some(report);
        }
        // The CLI never ran (s1287): not an attempt, not a failure, nothing to retry. The
        // project is held, and the step waits for it (`run_inner`).
        if let Some(said) = crate::agentbin::could_not_start(&report.end) {
            crate::agentbin::launch_failed(&c.d, c.project_id, said);
            c.agent_wait.store(true, Ordering::SeqCst);
            return None;
        }
        let fresh = match &report.end {
            // The agent's turn was ended for a long check (#1525): when it is done, a new
            // session carries on with a brief, not the whole transcript read again.
            StepEnd::Suspended { check_id } if check_id == "fresh" => {
                let facts = crate::longwait::facts(c.run.0);
                let Some(done) = facts.await_fresh(&|| still_open(c)) else {
                    c.release_lease();
                    return None;
                };
                let changed = git::run(
                    &c.wt,
                    &[
                        "log",
                        "--oneline",
                        &format!("{}..HEAD", c.project.base_ref()),
                    ],
                )
                .unwrap_or_default()
                    + &git::run(&c.wt, &["status", "--short"]).unwrap_or_default();
                brief = Some(crate::longwait::brief(&spec.prompt, &changed, &done));
                true
            }
            // The agent started a listed workflow and ended its turn (task 4303): wait for
            // the run without a session or a slot, then resume with what it came to.
            StepEnd::Suspended { check_id }
                if check_id == mason_adapter_api::contract::WORKFLOW_WAIT =>
            {
                c.release_lease();
                let script = crate::agentrun::pending_script(&c.d, c.task.0);
                let (on, class) = if script {
                    ("a script run the agent started", "environment")
                } else {
                    ("a workflow run the agent started", "ci")
                };
                c.emit(EventKind::WaitStarted {
                    task: c.task,
                    on: on.into(),
                    class: Some(class.into()),
                });
                let began = Instant::now();
                // A script run holds a slot of its own class while it goes, so that nothing
                // landing needs waits behind hours of it.
                let _slot = match script.then(|| script_slot(c)) {
                    Some(Ok(lease)) => Some(lease),
                    Some(Err(_)) => return None,
                    None => None,
                };
                let note = crate::agentrun::await_result(
                    &c.d,
                    &c.project,
                    c.task.0,
                    &c.task_dir(),
                    &c.wt,
                    &|| still_open(c),
                )?;
                spec.deadline_extra.add_remote(began.elapsed());
                c.emit(EventKind::WaitEnded { task: c.task });
                if get_lease(c).is_err() {
                    return None;
                }
                crate::agentrun::delivered(&c.d, c.task.0);
                if report.session_id.is_none() {
                    brief = Some(format!("{}\n\n{note}", spec.prompt));
                    true
                } else {
                    workflow_note = Some(note);
                    false
                }
            }
            StepEnd::Failed(FailReason::HostLost { detail }) => {
                let lost = mason_adapters::hosted::lost_invocations(&root, &base);
                let newest = lost.last().cloned().unwrap_or_else(|| base.clone());
                let (text, at) = describe(&newest);
                lost_at = at;
                let text = if lost.is_empty() {
                    detail.clone()
                } else {
                    text
                };
                // A host the daemon's own restart took is not the task's failure: it
                // is recorded but not counted toward the restart budget.
                // A host lost together with other tasks' hosts (a mass kill) is
                // treated the same way. A hard cap still ends a run that keeps
                // losing hosts.
                let counted = lost
                    .iter()
                    .skip(forgiven)
                    .filter(|id| {
                        let r = mason_step_host::registry::lost_report(&root.join(id));
                        !r.is_ok_and(|r| hl::is_restart_loss(&root, r.last_heartbeat_ms, r.at_ms))
                            && !mason_adapters::hosted::lost_with_others(&root, id)
                    })
                    .count();
                let restart =
                    counted <= hl::MAX_AGENT_RESTARTS && lost.len() <= hl::MAX_AGENT_RESTARTS * 4;
                hl::record_as(&c.d, Some(c.run), &c.step.name, &newest, at, text, restart);
                if !restart {
                    let all: Vec<String> = lost.iter().map(|id| describe(id).0).collect();
                    report.end = StepEnd::Failed(FailReason::HostLost {
                        detail: hl::agent_lost(&all),
                    });
                    return Some(report);
                }
                // Its queued commands go with it; the same commands keep their places in line.
                if !c.alt && c.d.session_keeps_places(c.task) {
                    queued_note = c.d.broker.keep_places(c.task).first().map(|r| {
                        format!(
                            "When the session stopped, {}. Run the same command again: it keeps \
                             its place in line.",
                            crate::ownwait::stop_note(r)
                        )
                    });
                }
                // Only what is verifiably the recorded process: the CLI the dead
                // host left running must not work beside its replacement.
                tracing::warn!(host = %newest, "reaping a lost host before its replacement");
                mason_step_host::registry::reap_dir_by(
                    &root.join(&newest),
                    "daemon: reaping a lost host",
                );
                silent = mason_adapters::hosted::silent_stop(&root.join(&newest)).is_some();
                c.release_lease();
                if get_lease(c).is_err() {
                    return None;
                }
                report.session_id.is_none()
            }
            StepEnd::Failed(FailReason::Crash { detail })
                if resumed && !fresh_after_gone && transcript_gone(detail) =>
            {
                fresh_after_gone = true;
                true
            }
            StepEnd::Failed(FailReason::Crash { detail })
                if !overflowed && detail.starts_with(mason_adapters::claude::CONTEXT_OVERFLOW) =>
            {
                // The conversation is too long to go on: a new session with a brief, once.
                overflowed = true;
                let changed = git::run(
                    &c.wt,
                    &[
                        "log",
                        "--oneline",
                        &format!("{}..HEAD", c.project.base_ref()),
                    ],
                )
                .unwrap_or_default()
                    + &git::run(&c.wt, &["status", "--short"]).unwrap_or_default();
                brief = Some(overflow_brief(&spec.prompt, &changed));
                true
            }
            StepEnd::Failed(FailReason::Crash { detail })
                if signaled_retries < MAX_SIGNALED_RETRIES && cli_was_signaled(detail) =>
            {
                signaled_retries += 1;
                report.session_id.is_none()
            }
            StepEnd::Failed(FailReason::Crash { detail })
                if crate::net::agent_unreachable(detail) =>
            {
                // The network, not the agent: noted for the one outage alert, then waited out
                // and resumed. It uses up no round, no failure and no automatic retry.
                c.d.net.note(now_ms(), c.task.0);
                let cfg = &c.d.cfg;
                let wait = cfg
                    .network_backoff
                    .get(api_waits)
                    .or(cfg.network_backoff.last())
                    .copied()
                    .unwrap_or(Duration::from_secs(10));
                if api_waited >= cfg.network_agent_hold {
                    let detail = format!(
                        "{} after waiting {} s: {detail}",
                        mason_core::AGENT_UNREACHABLE,
                        api_waited.as_secs()
                    );
                    report.end = StepEnd::Failed(FailReason::Crash { detail });
                    return Some(report);
                }
                tracing::warn!(
                    task = c.task.0,
                    "the agent could not reach its API, resuming in {} s: {detail}",
                    wait.as_secs()
                );
                let note = format!(
                    "the network failed ({}); waiting {} s before resuming",
                    detail.chars().take(120).collect::<String>(),
                    wait.as_secs()
                );
                c.d.progress_report(c.run, |p, now| p.set_message(&note, now));
                c.release_lease();
                if c.d.wait_for_shutdown(wait) {
                    return None;
                }
                api_waited += wait;
                api_waits += 1;
                api_lost = true;
                if get_lease(c).is_err() {
                    return None;
                }
                report.session_id.is_none()
            }
            _ => return Some(report),
        };
        // Every branch above may lead here without a lease check (a signaled CLI keeps
        // its lease): a run that is no longer open starts no session, and its slot goes
        // back at once. A stop the daemon asked for looks like an outside signal, so
        // this is also what keeps it from being retried (#1528).
        if !still_open(c) {
            c.release_lease();
            return None;
        }
        // A session that ended while its slot was given back for a command takes one first.
        // A held lease does not skip the hold gate: a pause that began while the task was
        // parked still stops this launch (#2604).
        if relaunch_gate(c).is_err() {
            return None;
        }
        if fresh {
            // What the lost session used is kept; the new one starts its own totals.
            record_usage(c, spec, &report);
            rec.write(c, "launch", spec);
            contract.clear_pending();
            let mut next = spec.clone();
            if let Some(b) = brief.take() {
                next.prompt = with_new_attachments(c, spec.step, b);
            }
            report = runner.run(next, contract);
            resumed = false;
        } else {
            rec.write(c, "resume", spec);
            let note = if let Some(n) = workflow_note.take() {
                n
            } else if std::mem::take(&mut api_lost) {
                "The network was down and your last request could not reach the API. Nothing you \
                 committed is gone. Continue the step where you were, and finish it."
                    .to_string()
            } else if std::mem::take(&mut silent) {
                hl::silent_note()
            } else {
                hl::interrupted_note(lost_at)
            };
            let note = match queued_note.take() {
                Some(q) => format!("{note} {q}"),
                None => note,
            };
            let note = with_new_attachments(c, spec.step, note);
            report = runner.resume(report, note, spec.clone(), contract);
            resumed = true;
        }
        report = settle_holds(c, runner, report, spec, contract, rec)?;
        if resumed && !matches!(report.end, StepEnd::Failed(FailReason::HostLost { .. })) {
            forgiven = mason_adapters::hosted::lost_invocations(&root, &base).len();
        }
    }
}

fn finish_agent(c: &Ctx, report: StepReport, dir: &Path) {
    // What the agent noticed outside its task (Part 13): filed before the step's own result
    // is recorded, so a proposal that blocks the task is already a task when it waits.
    if !report.proposals.is_empty() {
        crate::proposals::file_from_report(&c.d, c.task, c.project_id, &report.proposals, dir);
    }
    let asked = match &report.end {
        StepEnd::Asked { question } => Some(question.clone()),
        _ => None,
    };
    // The pipeline review's findings (Part 14), read from the file it wrote in its worktree. Its
    // result is the findings: a readable file ends the task here, with no test, review or
    // land (its branch is never merged, so any commit it made is dropped); a missing or
    // unreadable one sends it back to develop.
    let analyst_done = c.state == State::Developing
        && matches!(&report.end, StepEnd::Accepted { tool, .. } if tool != "submit_close")
        && match crate::introspect::ingest_analyst(&c.d, c.task, &c.project.id, &c.wt, dir) {
            crate::introspect::Ingest::Done => true,
            crate::introspect::Ingest::NotAnalyst => false,
            crate::introspect::Ingest::Missing => {
                c.conclude(
                    Outcome::Red,
                    "no review result".into(),
                    Some(format!(
                        "There is no {} in the root of your worktree. Write it as the task says.",
                        crate::introspect::ANALYST_FILE
                    )),
                );
                c.release_lease();
                return;
            }
            crate::introspect::Ingest::Unreadable(e) => {
                c.conclude(
                    Outcome::Red,
                    "review result unreadable".into(),
                    Some(format!(
                        "{} could not be read: {e}. Write it again as the task says.",
                        crate::introspect::ANALYST_FILE
                    )),
                );
                c.release_lease();
                return;
            }
        };
    if analyst_done {
        let _ = std::fs::remove_file(dir.join("feedback.txt"));
        c.emit(EventKind::ClosedNoChange {
            task: c.task,
            reason: "review result ingested; the findings are filed".into(),
        });
    } else {
        finish_agent_inner(c, report, dir);
    }
    // Triage (off unless the project turns it on) only records what it would do; the
    // question is the owner's either way.
    if let Some(q) = asked {
        let ask = mason_adapter_api::card::Card::from_json(&q)
            .map(|card| card.ask)
            .unwrap_or_else(|| q.as_str().unwrap_or_default().to_string());
        crate::introspect::triage_question(&c.d, &c.project, c.task, &ask);
    }
    // Asked, or the agent gave up: either way the session is free now.
    c.release_lease();
}

/// Add the reviewer's `removes` to the developer's, which landing's audit reads.
pub(crate) fn add_removals(dir: &Path, extra: &serde_json::Value) {
    let Some(extra) = extra.as_array().filter(|a| !a.is_empty()) else {
        return;
    };
    let mut v: serde_json::Value = std::fs::read_to_string(dir.join("change.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let Some(obj) = v.as_object_mut() else { return };
    let list = obj
        .entry("removes")
        .or_insert_with(|| serde_json::json!([]));
    if let Some(list) = list.as_array_mut() {
        list.extend(extra.iter().cloned());
        let _ = std::fs::write(dir.join("change.json"), v.to_string());
    }
}

fn finish_agent_inner(c: &Ctx, report: StepReport, dir: &Path) {
    let task = c.task;
    // The critic's prediction against what the develop run took (task 1382).
    if c.state == State::Developing {
        match &report.end {
            StepEnd::Accepted { tool, .. } if tool == "submit_change" => {
                crate::critic::measure(c, "submitted")
            }
            StepEnd::Failed(_) => crate::critic::measure(c, "failed"),
            _ => {}
        }
    }
    match report.end {
        // An explorer found nothing to build: the owner gets a window to veto the close (s254).
        StepEnd::Accepted { tool, submission } if tool == "submit_close" => {
            crate::closer::ask(c, &submission);
        }
        StepEnd::Accepted { submission, .. } => {
            match c.state {
                State::Exploring => {
                    let _ = std::fs::write(dir.join("plan.json"), submission.to_string());
                }
                State::Developing => {
                    // What landing's dropped-line audit reads: the lines removed on purpose.
                    let _ = std::fs::write(dir.join("change.json"), submission.to_string());
                    let _ = std::fs::remove_file(dir.join("feedback.txt"));
                    crate::reviewfindings::advice_given(dir);
                    // The cause a flaky test's fix names (decision 4575).
                    crate::autoquarantine::note_cause(
                        &c.d,
                        task.0,
                        &c.wt,
                        &c.project.base_ref(),
                    );
                    // What this round's checks used of the runners, kept with the step's record.
                    let used = read_runner_time(dir, c.run.0);
                    if !used.is_empty() {
                        append_history(
                            dir,
                            c.run.0,
                            &c.step.name,
                            crate::roundbudget::RUNNER_TIME,
                            &runner_line(0, &used).replace("this check 0.0 min; ", ""),
                        );
                    }
                }
                _ => {}
            }
            // A `changes` verdict is checked by a read-only session before it sends the task back
            // (task 1134); what it does not confirm becomes a minor note.
            let plan: Option<serde_json::Value> = std::fs::read_to_string(dir.join("plan.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            let mut submission = submission;
            if c.state == State::Review {
                let change: Option<serde_json::Value> =
                    std::fs::read_to_string(dir.join("change.json"))
                        .ok()
                        .and_then(|t| serde_json::from_str(&t).ok());
                submission = crate::criteria::apply_review(plan.as_ref(), change.as_ref(), submission);
            }
            // Whether the reviewer asked for changes, whatever validation makes of it.
            let asked_changes = c.state == State::Review && submission["verdict"] == "changes";
            if c.state == State::Review && submission["verdict"] == "changes" {
                match crate::validate::run(c, plan.as_ref(), &submission) {
                    crate::validate::Outcome::Stands => {}
                    crate::validate::Outcome::Changes(s) | crate::validate::Outcome::Overruled(s) => {
                        submission = s
                    }
                }
            }
            // An approval that settles replaced base lines declares them as the task's removals.
            if c.state == State::Review && submission["verdict"] == "approve" {
                add_removals(dir, &submission["removes"]);
                // An earlier round's findings are answered: no later develop round gets them.
                let _ = std::fs::remove_file(dir.join("feedback.txt"));
            }
            if c.state == State::Review {
                crate::reviewfindings::keep(dir, c.run.0, &submission["findings"]);
                let head = git::run(&c.wt, &["rev-parse", "HEAD"]).unwrap_or_default();
                crate::reviewrounds::record(dir, c.run.0, head.trim(), &submission);
            }
            // A reviewer who asks for changes is red, not an error.
            if c.state == State::Review && submission["verdict"] == "changes" {
                let feedback = crate::reviewfindings::changes_feedback(
                    submission["summary"].as_str().unwrap_or(""),
                    &submission["findings"],
                );
                let reason = "the reviewer asked for changes";
                // On the last round the owner decides; the task does not fail (task 1381).
                if crate::reviewcap::at_cap(c) {
                    return crate::reviewcap::raise(c, dir, &submission, reason, &feedback);
                }
                return c.conclude(Outcome::Red, reason.into(), Some(feedback));
            }
            if c.state == State::Review {
                // Approved, with advice: kept in the history and for a later develop round.
                if let Some(advice) = crate::reviewfindings::advice(&submission["findings"]) {
                    crate::reviewfindings::keep_advice(dir, &advice);
                    append_history(dir, c.run.0, &c.step.name, crate::roundbudget::ADVICE, &advice);
                }
                // On the last round, what validation left as minor is filed as proposals.
                if asked_changes && crate::reviewcap::at_cap(c) {
                    crate::reviewcap::minor_only(c, dir, &submission);
                }
            }
            // A plan's size is checked before develop starts (task 1382): it may be split, or
            // sent back to exploring.
            if c.state == State::Exploring && crate::critic::after_explore(c, &submission) {
                return;
            }
            c.green();
        }
        StepEnd::ExplorationRequested { reason }
            if matches!(c.state, State::Exploring | State::Developing)
                && hold_behind_named(c, task, &reason) =>
        {
            // Parked in the queue behind the unlanded task; the return is not counted (#2672).
        }
        StepEnd::ExplorationRequested { reason } => match c.def.first_in(State::Exploring) {
            Some(_)
                if c.d
                    .world()
                    .ok()
                    .and_then(|w| w.tasks.get(&task).map(|t| t.explore_returns))
                    .unwrap_or(0)
                    >= mason_core::MAX_EXPLORE_RETURNS =>
            {
                c.fail(format!(
                    "the agent asked to go back to exploring ({reason}) again, after {} returns already: \
                     the task is not converging, so it stops here",
                    mason_core::MAX_EXPLORE_RETURNS
                ))
            }
            Some(first) => {
                c.d.crash.point(&format!("before_event:{:?}", c.state));
                c.emit(EventKind::ExplorationRequested { task, reason, to_step: first.name.clone() });
            }
            None => c.fail(format!("the agent asked to go back to exploring ({reason}), but this definition has no exploring step")),
        },
        StepEnd::Asked { question } => {
            // `question` is already a decision card that fits (the contract
            // rewrote it if it did not). Asked again about something the owner
            // already answered, it is acknowledged, not asked: no loops.
            let mut card = mason_adapter_api::card::Card::from_json(&question)
                .unwrap_or_else(|| mason_adapter_api::card::fallback(&question, &[]));
            c.d.crash.point(&format!("before_event:{:?}", c.state));
            let mut earlier = crate::attention::earlier_answer(&c.d, task, &card.key);
            // A weakening waiver covers one diff hash. An earlier answer to this card cannot
            // be acknowledged once the branch has moved on: the owner is asked afresh (#2617).
            if earlier.is_some() && card.key == "weakening" {
                if let Some(why) = stale_weakening_why(c) {
                    card.why = why;
                    earlier = None;
                }
            }
            // The reviewer already approved this diff (#2940): there is nothing for the owner to
            // decide, so the question is acknowledged, not asked. After an objection the card
            // carries the reviewer's words and recommendation.
            if card.key == "weakening" {
                if reviewer_approved_head(c) {
                    earlier.get_or_insert_with(|| {
                        "the trust reviewer approved this change, so no waiver is needed".to_string()
                    });
                } else if let Some(text) = reviewer_objection(c) {
                    card.why = format!("{} The trust reviewer's view: {text}", card.why);
                }
            }
            // Asked a second time after being acknowledged once, the agent is not getting
            // anywhere: the owner is told, and the task waits (task 2170).
            if let Some(prev) = earlier.as_deref() {
                if crate::attention::acks_since_answer(&c.d, task, &card.key) >= MAX_ACKS {
                    card = reasked_card(&card, prev, &dir_feedback(c, task));
                    earlier = None;
                }
            }
            // MASON may offer to start the run the card asks the owner to start (task 4638).
            if earlier.is_none() && !c.alt {
                crate::agentrun::offer_grant(&workflow_request(c), &mut card);
            }
            // A card that only asks the owner to run or check something is tried first
            // (#5061). It changes `card` only by adding what was tried.
            let errand = match earlier {
                None if !c.alt => crate::errand::before_asking(c, &mut card),
                _ => None,
            };
            if !still_open(c) {
                return;
            }
            crate::movedcard::record(&c.d, task, &mason_adapter_api::card::hash(&card.to_text()));
            // Asked once per project (#5060): a project fact answers it, or it joins the open
            // card that already asks it.
            let gate = crate::questiononce::gate();
            let fact = match earlier {
                Some(_) => None,
                None => crate::questiononce::fact_for(&c.d, task, &card),
            };
            if earlier.is_none() && fact.is_none() {
                crate::questiononce::join_open(&c.d, task, &card);
            }
            let recorded = c.emit(EventKind::QuestionAsked { task, question: card.to_text() });
            drop(gate);
            // Recorded, or refused for good: a stored question must not return.
            let _ = std::fs::remove_file(dir.join(format!("asked-r{}.json", c.run.0)));
            if !recorded {
                // Refused (a review step may not ask): the step must not stay open with no job.
                return c.fail(format!(
                    "the agent asked the owner a question from a step that cannot ask ({:?}): {}",
                    c.state, card.ask
                ));
            }
            if let Some(fact) = &fact {
                crate::questiononce::answer_with_fact(&c.d, task, fact);
            } else if let Some(done) = errand {
                crate::errand::answer(&c.d, task, &card, &done);
            }
            if let Some(prev) = earlier {
                let w = c.d.world().ok();
                let decision = w.as_ref().and_then(|w| w.tasks.get(&task)).and_then(|t| t.decision);
                if let Some(decision) = decision {
                    let answer = format!("{}{}", crate::attention::ACK_PREFIX, crate::attention::strip_ack(&prev));
                    let step = c.def.first_in(State::Developing).map(|s| s.name.clone()).unwrap_or_default();
                    crate::attention::remember(&c.d, task, &card.ask, &answer);
                    let _ = c.d.emit(EventKind::Answered { task, decision, answer, step });
                    crate::attention::intervene(&c.d, "acknowledged", Some(task), "pipeline", &card.key, "the same question was already answered");
                }
            }
        }
        // A long check is not used yet; if one appears, say so.
        StepEnd::Suspended { check_id } => c.fail(format!("unexpected suspended check {check_id}")),
        StepEnd::Failed(why) => {
            let (reason, cause) = match why {
                FailReason::NoResult { nudges } => (
                    format!("the agent ended its turn {} times without submitting", nudges + 1),
                    FailCause::AgentError,
                ),
                FailReason::Timeout => {
                    let (r, pct) = c.timeout_reason_and_share();
                    (r, FailCause::Timeout { queue_pct: pct })
                }
                FailReason::Crash { detail } => {
                    let cause = crash_cause(&detail);
                    (format!("the agent failed: {detail}"), cause)
                }
                // Restarted until it could not be (see `settle_all`); the text names the losses.
                FailReason::HostLost { detail } => (detail, FailCause::HostLost),
                FailReason::HostRefusal { detail } => (
                    format!("environment problem, not the task's fault: {detail}"),
                    FailCause::HostRefusal,
                ),
            };
            c.fail_cause(cause, reason);
        }
        StepEnd::Hold(_) => {} // handled by the caller's loop
    }
}

/// A command or test step: run `command` in the worktree under a step host, so
/// a daemon restart does not lose the run. Exit 0 is green.
///
/// A test step first brings the branch up to date with the base, so it tests
/// what would land and picks up fixes that reached the base while it waited
/// (a conflict sends it back to develop, where the agent is told to merge).
/// A red test run is run again up to `test_reruns` times: green on a rerun is
/// green, recorded as a flake; red every time is red.
fn command_job(c: &Ctx) {
    let Some(cmd) = c.res.command.as_ref().map(|a| a.value.clone()) else {
        return c.fail("this step has no command: set `command` on the step, or `test` in the project's local overlay");
    };
    let is_test = c.step.kind == StepType::Test;
    if is_test {
        match prepare(c) {
            Ok(None) => {}
            Ok(Some(files)) => {
                let note = conflict_note(&c.project.base_ref(), &files);
                return c.conflict(
                    format!(
                        "the branch conflicts with {} in: {}",
                        c.project.base_ref(),
                        files.replace('\n', ", ")
                    ),
                    note,
                );
            }
            Err(why) => return c.fail(why),
        }
    } else if let Err(why) = prepare_worktree_only(c) {
        return c.fail(why);
    }
    let _own = crate::commit_credit::OwnCommits::watch(&c.wt, &c.task_dir(), c.run.0);
    let suffix = if is_test { "test" } else { "cmd" };
    let what = format!("`{}`", c.step.name);
    // The folded tree already went green for this command (a `run_check`, an earlier test
    // step, landing's re-test): nothing new to prove. Exact tree and exact command only.
    let reuse = is_test.then(|| {
        (
            crate::cmdreuse::content_tree(&c.wt),
            crate::cmdreuse::command_key(builds_first(c).as_deref(), &cmd),
        )
    });
    if let Some((Some(tree), key)) = &reuse {
        if let Some(src) = crate::cmdreuse::green_for(&c.d, tree, key) {
            let note =
                format!("green for this exact tree already ({src}); {what} did not run again");
            tracing::info!(task = c.task.0, run = c.run.0, "{note}");
            let _ = std::fs::write(
                c.task_dir().join(format!("{suffix}-r{}.reused", c.run.0)),
                &note,
            );
            c.d.progress_report(c.run, |p, now| {
                p.apply_report(
                    &mason_core::progress::Report {
                        message: Some(note.clone()),
                        ..Default::default()
                    },
                    now,
                )
            });
            return c.green();
        }
    }
    let record = |green: bool, names: &[String]| {
        if let Some((Some(tree), key)) = &reuse {
            let src = format!("test step of task #{}, run {}", c.task.0, c.run.0);
            if green {
                crate::cmdreuse::record_green(&c.d, tree, key, &src);
            } else {
                crate::cmdreuse::record_red(&c.d, tree, key, &src, names);
            }
        }
    };
    // A test step with a build builds first, holding one `compile` slot, and
    // lets it go before the tests run: they hold what the step uses without
    // `compile`, so a long test run leaves the build slot to the next task.
    // Placement says this test step leaves the coordinator (a node, or GitHub): its build and
    // its command go out as one run, and nothing of it runs here (#1237).
    let placed = is_test && placed_test(c);
    let mut placed_build: Option<String> = None;
    let held = if placed {
        match placed_hold(c, &cmd) {
            Some((held, build)) => {
                placed_build = build;
                held
            }
            None => return,
        }
    } else {
        match builds_first(c) {
            None => c.step.uses.clone(),
            Some(build) => {
                let uses = build_uses();
                let reused = reuse_build(c, &build);
                if !reused && !started(c, "build", 0) {
                    match acquire_needs(c, crate::sched::needs_of(&uses, None)) {
                        Ok(l) => *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l),
                        Err(_) => return,
                    }
                }
                if !reused {
                    let built =
                        run_command_once(c, &build, "build", 0, &uses, &format!("{what}'s build"));
                    c.release_lease();
                    if let Some(t) = crate::cmdreuse::content_tree(&c.wt) {
                        let bk = crate::cmdreuse::build_key(&build);
                        if matches!(
                            &built,
                            Ok(CommandRun {
                                verdict: RunVerdict::Green,
                                ..
                            })
                        ) {
                            crate::cmdreuse::record_build_green(&c.d, &t, &bk, &c.wt);
                        } else {
                            crate::cmdreuse::record_build_red(&c.d, &t, &bk, &c.wt);
                        }
                    }
                    match built {
                        Err(why) => return c.fail(why),
                        Ok(CommandRun {
                            verdict:
                                RunVerdict::Red {
                                    reason, feedback, ..
                                },
                            ..
                        }) => return c.conclude(Outcome::Red, reason, Some(feedback)),
                        Ok(_) => {}
                    }
                }
                let uses = tests_uses(&c.step.uses);
                let needs = crate::sched::needs_of(&uses, None);
                if (needs.exclusive || !needs.amounts.is_empty()) && !started(c, suffix, 0) {
                    match acquire_needs(c, needs) {
                        Ok(l) => *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l),
                        Err(_) => return,
                    }
                }
                uses
            }
        }
    };
    let reruns = if is_test { c.live().test_reruns } else { 0 };
    let filter = c.project.rerun_filter.as_deref();
    let mut earlier: Vec<String> = vec![];
    // The tests that failed in every run so far (None: the first run's names were not
    // readable, or a later red's were not, so nothing is compared and a rerun runs it all),
    // and every test that failed in any run.
    let mut persistent: Option<Vec<String>> = None;
    let mut seen: Vec<String> = vec![];
    let mut this_cmd = cmd.clone();
    // Set when a filtered rerun ran none of the tests it was given: run it all.
    let mut filter_off = false;
    for k in 0..=reruns {
        let ran = if placed {
            run_placed(c, &this_cmd, placed_build.as_deref(), suffix, k, &what)
        } else {
            run_command_once(c, &this_cmd, suffix, k, &held, &what)
        };
        let run = match ran {
            Ok(r) => r,
            // A daemon that is stopping says nothing of the step: it is run again after.
            Err(_) if placed && c.d.is_shutting_down() => return,
            Err(why) => return c.fail(why),
        };
        let log = run.log.clone();
        match run.verdict {
            RunVerdict::Green => {
                if this_cmd != cmd {
                    let out = read_whole_log(&log).unwrap_or_default();
                    let names = persistent.clone().unwrap_or_default();
                    if !crate::rerun::ran_them(&out, &names) {
                        // It exited green without running what failed: nothing is proved.
                        earlier.push(format!(
                            "run {}: the filtered rerun ran none of {}",
                            k + 1,
                            names.join(", ")
                        ));
                        if k < reruns {
                            filter_off = true;
                            this_cmd = cmd.clone();
                            continue;
                        }
                        return c.conclude(
                            Outcome::Red,
                            format!(
                                "{what} failed ({} runs, the filtered rerun ran none of the failed tests)",
                                k + 1
                            ),
                            Some(format!(
                                "{what} was red, and the rerun with `rerun_filter` ran none of the failing tests ({}), so it proved nothing:\n{}",
                                names.join(", "),
                                earlier.join("\n")
                            )),
                        );
                    }
                }
                let _ = std::fs::remove_file(c.task_dir().join("feedback.txt"));
                if k > 0 {
                    record_flaky(c, &seen, &[]);
                    let note = format!(
                        "`{}` was red, then green when run again (a flaky test, not this change):\n{}",
                        c.step.name,
                        earlier.join("\n")
                    );
                    tracing::warn!(task = c.task.0, run = c.run.0, "{note}");
                    let _ = std::fs::write(
                        c.task_dir().join(format!("{suffix}-r{}.flaky", c.run.0)),
                        &note,
                    );
                }
                // Only the whole command's green counts: a filtered rerun proved less.
                if this_cmd == cmd {
                    record(true, &[]);
                }
                return c.green();
            }
            // Red by its exit status alone: worth running again, and worth reading.
            RunVerdict::Red {
                reason,
                feedback,
                rerun: true,
            } => {
                let names = crate::rerun::failing_names(&read_whole_log(&log).unwrap_or_default());
                let last_names = names.clone();
                if k == 0 {
                    if !names.is_empty() {
                        persistent = Some(names.clone());
                    }
                } else if names.is_empty() {
                    persistent = None;
                } else if let Some(p) = persistent.as_mut() {
                    p.retain(|n| names.contains(n));
                }
                if persistent.is_some() {
                    for n in names {
                        if !seen.contains(&n) {
                            seen.push(n);
                        }
                    }
                }
                // No test failed in two runs: a flake, not this change.
                if persistent.as_ref().is_some_and(|p| p.is_empty()) {
                    let _ = std::fs::remove_file(c.task_dir().join("feedback.txt"));
                    record_flaky(c, &seen, &[]);
                    earlier.push(format!("run {}: {reason}\n{feedback}", k + 1));
                    let note = format!(
                        "`{}` was red, but no test failed in two runs (flaky, not this change): {}\n{}",
                        c.step.name,
                        seen.join(", "),
                        earlier.join("\n")
                    );
                    tracing::warn!(task = c.task.0, run = c.run.0, "{note}");
                    let _ = std::fs::write(
                        c.task_dir().join(format!("{suffix}-r{}.flaky", c.run.0)),
                        &note,
                    );
                    return c.green();
                }
                if k < reruns {
                    earlier.push(format!("run {}: {reason}\n{feedback}", k + 1));
                    this_cmd = if filter_off {
                        cmd.clone()
                    } else {
                        crate::rerun::command(&cmd, filter, persistent.as_deref().unwrap_or(&[]))
                    };
                    use std::io::Write as _;
                    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&log) {
                        let _ = writeln!(
                            f,
                            "\n== MASON: red ({reason}); running {} again ({} of {reruns}) to tell a flaky test from a broken change",
                            if this_cmd == cmd {
                                "it"
                            } else {
                                "only the failed tests"
                            },
                            k + 1
                        );
                    }
                    continue;
                }
                // Red on every run: a test in the known-red ledger, or one that also fails at
                // the merge base, is not this change's (s177, s281). Each is told apart on its
                // own: only the others fail the step.
                let mut not_yours: Vec<String> = vec![];
                // Tests excused above (by the ledger or the base), and those that are left.
                let mut excused_names: Vec<String> = vec![];
                let mut rest_new: Vec<String> = vec![];
                let mut exhausted_why: Option<String> = None;
                if is_test {
                    if let Some(p) = persistent.as_ref().filter(|p| !p.is_empty()) {
                        // A quarantine excuses by name; a base-red entry only while the test
                        // fails as it records, and never the fix task's own test (#3566).
                        let text = std::fs::read_to_string(&log).unwrap_or_default();
                        let errors: Vec<(String, String)> = p
                            .iter()
                            .map(|t| (t.clone(), crate::suites::libtest_error(&text, t)))
                            .collect();
                        let own = crate::basecheck::own_tests(&c.d.store, &c.step.name, c.task.0);
                        let mut known = crate::knownred::excusing(
                            crate::knownred::known_at(&c.d.store, &c.step.name, ""),
                            &errors,
                        );
                        known.retain(|k| k.base_error.is_none() || !own.contains(&k.test));
                        let (mut rest, hit) = crate::knownred::split(p, &known);
                        not_yours.extend(crate::knownred::lines(&hit));
                        excused_names.extend(hit.iter().map(|k| k.test.clone()));
                        if !not_yours.is_empty() {
                            let _ = std::fs::write(
                                c.task_dir()
                                    .join(format!("{suffix}-r{}-known.excused", c.run.0)),
                                not_yours.join("\n"),
                            );
                        }
                        if !rest.is_empty() {
                            // Only what really failed goes to the base, and a command that
                            // runs exit scripts goes there by script id (decision 1770).
                            let mut notes: Vec<String> = vec![];
                            match crate::basecheck::base_plan(&cmd, filter, filter_off, &rest) {
                                crate::basecheck::BasePlan::Skip(why) => notes.push(why),
                                crate::basecheck::BasePlan::Run {
                                    cmd: base_cmd,
                                    tests,
                                } => {
                                    if let Some(e) = crate::basecheck::excuse(
                                        c,
                                        suffix,
                                        builds_first(c).as_deref(),
                                        &base_cmd,
                                        &tests,
                                        &|t| {
                                            let one = crate::basecheck::base_command(
                                                &cmd,
                                                filter,
                                                filter_off,
                                                &[t.to_string()],
                                            );
                                            (one != cmd).then_some(one)
                                        },
                                        &mut notes,
                                    ) {
                                        rest.retain(|t| !e.tests.contains(t));
                                        excused_names.extend(e.tests);
                                        not_yours.extend(e.lines);
                                    }
                                }
                            }
                            if !notes.is_empty() {
                                use std::io::Write as _;
                                if let Ok(mut f) =
                                    std::fs::OpenOptions::new().append(true).open(&log)
                                {
                                    for n in &notes {
                                        let _ = writeln!(f, "\n== MASON: base check: {n}");
                                    }
                                }
                            }
                        }
                        rest_new = rest.clone();
                        if rest.is_empty() && !not_yours.is_empty() {
                            let note = format!(
                                "`{}` was red, but every test that failed on every run is not this change's (known red, or also failing at the merge base; excused):\n{}",
                                c.step.name,
                                not_yours.join("\n")
                            );
                            record_flaky(c, &seen, p);
                            let _ = std::fs::remove_file(c.task_dir().join("feedback.txt"));
                            tracing::warn!(task = c.task.0, run = c.run.0, "{note}");
                            use std::io::Write as _;
                            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&log) {
                                let _ = writeln!(f, "\n== MASON: {note}");
                            }
                            return c.green();
                        }
                    }
                }
                // What failed on every run and is still the change's (s282): kept for the last
                // round, counted across tasks, and on the last round run at the merge base.
                if is_test && !rest_new.is_empty() {
                    crate::exhausted::record_round(c, &rest_new);
                    let repeated = crate::exhausted::record_persistent(c, &c.step.name, &rest_new);
                    let build = builds_first(c);
                    let cmd_for =
                        |t: &[String]| crate::basecheck::base_command(&cmd, filter, filter_off, t);
                    if !crate::exhausted::is_last_round(c) && !repeated.is_empty() {
                        // Failing in many tasks is not proof: known red only if red at the
                        // base too (s416).
                        crate::exhausted::repeated_at_base(
                            c,
                            &c.step.name,
                            build.as_deref(),
                            &cmd_for,
                            &repeated,
                        );
                    }
                    if crate::exhausted::is_last_round(c) {
                        let ex = crate::exhausted::on_last_round(
                            c,
                            &c.step.name,
                            build.as_deref(),
                            &cmd_for,
                            &rest_new,
                        );
                        exhausted_why = ex.why;
                        if !ex.excused.is_empty() {
                            excused_names.extend(ex.excused);
                            not_yours.extend(ex.lines);
                            let left: Vec<&String> = last_names
                                .iter()
                                .filter(|t| !excused_names.contains(t))
                                .collect();
                            if left.is_empty() && exhausted_why.is_none() {
                                let note = format!(
                                    "`{}` was still red on the last round, but what failed every time is red at the merge base too (now in the known-red ledger, fix filed); the step goes on:\n{}",
                                    c.step.name,
                                    not_yours.join("\n")
                                );
                                record_flaky(c, &seen, &excused_names);
                                let _ = std::fs::remove_file(c.task_dir().join("feedback.txt"));
                                tracing::warn!(task = c.task.0, run = c.run.0, "{note}");
                                use std::io::Write as _;
                                if let Ok(mut f) =
                                    std::fs::OpenOptions::new().append(true).open(&log)
                                {
                                    let _ = writeln!(f, "\n== MASON: {note}");
                                }
                                return c.green();
                            }
                        }
                    }
                }
                // Red on every run, by exit status, with the failing tests named: this tree is
                // known red. (A timeout, a signal or a red with no names read is never recorded.)
                if let Some(p) = persistent.as_ref().filter(|p| !p.is_empty()) {
                    record(false, p);
                }
                // The same red as the round before: a fresh-eyes note for the next develop round
                // (task 1269). Not on the last round, which has none after it. A red whose tests
                // were not read breaks the chain.
                if is_test {
                    if !rest_new.is_empty() && !crate::exhausted::is_last_round(c) {
                        crate::repeatred::on_test_red(&c.d, c.task, c.run, &rest_new);
                    } else {
                        crate::repeatred::keep_last_red(&c.task_dir(), &rest_new);
                    }
                }
                let (reason, feedback) = match &persistent {
                    Some(p) if k > 0 => {
                        record_flaky(c, &seen, p);
                        (
                            format!(
                                "{reason} ({} runs; failed every time: {})",
                                k + 1,
                                p.join(", ")
                            ),
                            format!(
                                "{feedback}\n\nThese tests failed on all {} runs: {}",
                                k + 1,
                                p.join(", ")
                            ),
                        )
                    }
                    _ if k > 0 => (
                        format!("{reason} ({} runs, red every time)", k + 1),
                        format!("{feedback}\n\nIt was red on all {} runs.", k + 1),
                    ),
                    _ => (reason, feedback),
                };
                let feedback = if not_yours.is_empty() {
                    feedback
                } else {
                    format!(
                        "{feedback}\n\nNot yours (do not work on these; the others above are yours):\n{}",
                        not_yours.join("\n")
                    )
                };
                let reason = match &exhausted_why {
                    Some(w) => format!("{reason}; {w}"),
                    None => reason,
                };
                let feedback = match &exhausted_why {
                    Some(w) => format!("{feedback}\n\nChecked at the base: {w}"),
                    None => feedback,
                };
                return c.conclude(Outcome::Red, reason, Some(feedback));
            }
            RunVerdict::Red {
                reason, feedback, ..
            } => {
                let (reason, feedback) = if k > 0 {
                    (
                        format!("{reason} ({} runs, red every time)", k + 1),
                        format!("{feedback}\n\nIt was red on all {} runs.", k + 1),
                    )
                } else {
                    (reason, feedback)
                };
                return c.conclude(Outcome::Red, reason, Some(feedback));
            }
        }
    }
}

/// A test step's whole log as text, if it is small enough to read: a log cut short could
/// hide a failing name, and a name that is not seen must not make a flake.
fn read_whole_log(path: &Path) -> Option<String> {
    let len = std::fs::metadata(path).ok()?.len();
    if len > 32 << 20 {
        return None;
    }
    std::fs::read(path)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Record each of `tests` that failed in some run but not in every run (`except`) as a
/// flake, as the suites path does; the step's name stands for the suite.
fn record_flaky(c: &Ctx, tests: &[String], except: &[String]) {
    for t in tests.iter().filter(|t| !except.contains(t)) {
        let _ = c.d.store.record_flaky_in(
            &c.step.name,
            t,
            c.task.0,
            c.d.task_project_name(c.task).as_deref(),
            crate::daemon::now_ms(),
            false,
        );
    }
    let flaked: Vec<String> = tests
        .iter()
        .filter(|t| !except.contains(t))
        .cloned()
        .collect();
    crate::autoquarantine::consider(&c.d, c.project_id, &c.step.name, &flaked);
}

enum RunVerdict {
    Green,
    /// `rerun`: red only by its exit status (not a timeout, a signal or a
    /// script's own verdict), so running it again may tell a flake apart.
    Red {
        reason: String,
        feedback: String,
        rerun: bool,
    },
}

struct CommandRun {
    verdict: RunVerdict,
    log: PathBuf,
}

/// The name part of the `k`th run of a step's command: "" for the first.
fn again(k: u32) -> String {
    if k == 0 {
        String::new()
    } else {
        format!("-again{k}")
    }
}

/// Why one hosted run did not give a result.
enum Unfinished {
    /// The host was lost with no exit record: nothing was judged. Boxed: the report is large.
    Lost(Box<mason_step_host::registry::LostReport>),
    Other(String),
}

impl From<String> for Unfinished {
    fn from(s: String) -> Self {
        Unfinished::Other(s)
    }
}

/// The test step as a suite, for placement alone: its name and what it uses, none of a
/// suite's own settings. Placement then asks what it asks of any check of this task, and a
/// step that uses `exclusive` stays here by the rule every run answers to.
pub(crate) fn placed_suite(c: &Ctx) -> mason_testing::Suite {
    let mut s = mason_testing::Suite::new(&c.step.name, "", mason_testing::ParserKind::Junit);
    s.uses = c.step.uses.clone();
    s
}

/// Does placement send this test step (one without suites: its `build`, then its `test`
/// command) off the coordinator, to a node or to GitHub? The task's own `run_on` first, then
/// the project's mode and the global switch, as every other run of the project asks (#1237).
fn placed_test(c: &Ctx) -> bool {
    c.step.kind == StepType::Test
        && c.step.suites.is_empty()
        && crate::remote::executor_for(
            &c.d,
            &c.project.id,
            crate::remote::Kind::Check,
            Some((Some(c.task), &placed_suite(c))),
        )
        .is_off_machine()
}

/// The run of a placed test step, in the shape every placed check has: the one function
/// that decides where runs go sends it, and a node or GitHub that gives no result is waited
/// for, not judged (`hostedcheck`).
fn placed_spec(
    c: &Ctx,
    cmd: &str,
    build: Option<&str>,
    held: &std::collections::BTreeMap<String, u32>,
) -> crate::hostedcheck::CheckSpec {
    let mut env = step_env_pairs(c);
    for (k, v) in env.iter_mut() {
        if k == "MASON_HELD" {
            *v = held_text(held);
        }
    }
    let (d, task, run) = (c.d.clone(), c.task, c.run);
    crate::hostedcheck::CheckSpec {
        id_prefix: format!("t{}r{}-test", c.task.0, c.run.0),
        log_dir: c.task_dir(),
        cmd: cmd.to_string(),
        build: build.map(str::to_string),
        cwd: c.wt.clone(),
        env,
        limit: c
            .res
            .budget
            .as_ref()
            .map_or(c.live().test_timeout, |a| a.value),
        tree: crate::hostedcheck::tree_key(&c.wt),
        holds: held.clone(),
        label: format!("#{} {}", c.task.0, c.step.name),
        // The step's run was ended (cancelled, retried): nobody collects the result.
        stop: Some(Arc::new(move || match d.world() {
            Ok(w) if w.open_run(task) != Some(run) => Some("the step's run ended".to_string()),
            _ => None,
        })),
        place: Some((Some(c.task), Box::new(placed_suite(c)))),
        global: false,
        reuse_delivered: false,
    }
}

/// What a placed test step holds before it runs, and the build that goes out with it. Its
/// lease asks for the node's unit or GitHub's runner units, never this machine's slots; a run
/// already out after a restart is attached to and asks for nothing. `None`: the step ended
/// while it waited.
fn placed_hold(
    c: &Ctx,
    cmd: &str,
) -> Option<(std::collections::BTreeMap<String, u32>, Option<String>)> {
    let build = builds_first(c).filter(|b| !reuse_build(c, b));
    let held = c.step.uses.clone();
    let have = c.lease.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    if !have {
        let spec = placed_spec(c, cmd, build.as_deref(), &held);
        if !crate::hostedcheck::pending(&c.d, &spec) {
            match acquire(c) {
                Ok(l) => *c.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l),
                Err(_) => return None,
            }
        }
    }
    Some((held, build))
}

/// One run of a placed test step's command (with its build, when it has one that was not
/// reused) on a node or GitHub, judged as the local run is: green by its exit, red with its
/// output, a timeout red. A run that gave no result because the node or GitHub could not
/// is waited out and run again, and past the limit is an error, never a red (#1237).
fn run_placed(
    c: &Ctx,
    cmd: &str,
    build: Option<&str>,
    suffix: &str,
    k: u32,
    what: &str,
) -> Result<CommandRun, String> {
    let spec = placed_spec(c, cmd, build, &c.step.uses);
    let grant = match c.lease.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(l) => crate::remote::Grant::borrowed(Some(l.giver()), l.units()),
        None => crate::remote::Grant::attached(),
    };
    let pr = crate::hostedcheck::CheckProgress {
        run: c.run,
        // No entry of a develop check history: this is a step, its counts are the step's.
        check: usize::MAX,
        name: c.step.name.clone(),
        suite: None,
        watch: None,
        build: None,
    };
    let said = |t: &str| c.d.progress_report(c.run, |p, now| p.set_message(t, now));
    let where_it_ran = crate::hostedcheck::where_ran(&c.d, &spec);
    said(&format!("{what} runs {where_it_ran}"));
    const GIVE_UP_S: u64 = 30 * 60;
    let (mut waited, mut nap) = (0u64, 30u64);
    let o = loop {
        match crate::hostedcheck::run_with(&c.d, &spec, Some(&pr), &grant) {
            Ok(o) => break o,
            Err(e)
                if crate::hostedcheck::is_outage(&e)
                    && waited < GIVE_UP_S
                    && !c.d.is_shutting_down() =>
            {
                said(&format!(
                    "{what}: {} (waited {waited} s)",
                    e.trim_start_matches(crate::hostedcheck::OUTAGE_PREFIX)
                ));
                if c.d.wait_for_shutdown(Duration::from_secs(nap)) {
                    return Err("the daemon is stopping".into());
                }
                waited += nap;
                nap = (nap * 2).min(300);
            }
            Err(e) => return Err(e),
        }
    };
    if o.stopped.is_some() {
        return Err("the step's run ended while its command ran".into());
    }
    // The log where the local run puts it, and where it ran.
    let log = c
        .task_dir()
        .join(format!("{suffix}-r{}{}.log", c.run.0, again(k)));
    let src = spec.log_dir.join(format!("{}.log", o.id));
    if std::fs::copy(&src, &log).is_err() {
        let _ = std::fs::write(&log, &o.full);
    }
    crate::redactfile::file_or_note(&log);
    let ran = o
        .output
        .lines()
        .next()
        .filter(|l| l.starts_with('(') && l.ends_with(')'))
        .map_or_else(
            || "on this Mac".to_string(),
            |l| l.trim_matches(|ch| ch == '(' || ch == ')').to_string(),
        );
    // Where a red ran is where its base check runs (task 2013). A node's red is kept by
    // `node_exec`; GitHub's and this Mac's here.
    if !o.passed && !o.timed_out {
        let left = o.output.lines().next().is_some_and(|l| l.starts_with('('));
        crate::basecheck::note_red_place(
            &c.task_dir(),
            c.run.0,
            &c.step.name,
            left && where_it_ran.starts_with("on GitHub"),
        );
    }
    let note = format!("{what} ran ({ran})");
    let _ = std::fs::write(
        c.task_dir()
            .join(format!("{suffix}-r{}{}.ran", c.run.0, again(k))),
        &note,
    );
    said(&note);
    c.d.progress_catch_up(c.run, &again(k), &log);
    // What it says of the build is recorded for the tree, as `run_check`'s is.
    if let (Some(b), Some(t)) = (build, crate::cmdreuse::content_tree(&c.wt)) {
        let bk = crate::cmdreuse::build_key(b);
        if o.passed || o.phase.as_deref() == Some("run") {
            crate::cmdreuse::record_build_green(&c.d, &t, &bk, &c.wt);
        } else if o.phase.as_deref() == Some("build") {
            crate::cmdreuse::record_build_red(&c.d, &t, &bk, &c.wt);
        }
    }
    let output = tail(&o.full, 60);
    let verdict = if o.passed {
        RunVerdict::Green
    } else if o.timed_out {
        let why = format!("timed out after {} s", spec.limit.as_secs());
        RunVerdict::Red {
            reason: format!("{what} failed ({why})"),
            feedback: format!("{what} failed ({why}). Last output:\n{output}"),
            rerun: false,
        }
    } else if build.is_some() && o.phase.as_deref() == Some("build") {
        RunVerdict::Red {
            reason: format!("{what}'s build failed"),
            feedback: format!("{what}'s build failed. Last output:\n{output}"),
            rerun: false,
        }
    } else {
        RunVerdict::Red {
            reason: format!("{what} failed ({ran})"),
            feedback: format!("{what} failed ({ran}). Last output:\n{output}"),
            rerun: true,
        }
    };
    Ok(CommandRun { verdict, log })
}

/// Run the command once (the `k`th time). If its host is lost before the command
/// finished, run it once more on a fresh host (id ends `-host1`) and judge that
/// run; a second loss in a row fails the step and names both. A restarted daemon
/// finds the run already started, on whichever host it was.
/// Has the `k`th run of `suffix` already started (a daemon that restarted
/// finds it)? Collecting it starts nothing, so it has nothing to queue for.
fn started(c: &Ctx, suffix: &str, k: u32) -> bool {
    let id = format!("t{}r{}-{suffix}{}", c.task.0, c.run.0, again(k));
    c.d.cfg.hosts_dir().join(id).join("host.kv").exists()
}

/// [`mason_step_host::client::drop_foreign_log`], said in the daemon's log. A failure is left to
/// the collection that follows, which meets the same file and reports it.
pub(crate) fn drop_foreign_log(host_dir: &Path, log: &Path, exit: &Path) {
    if matches!(
        mason_step_host::client::drop_foreign_log(host_dir, log, exit),
        Ok(true)
    ) {
        tracing::info!(log = %log.display(), "removed a log an earlier run left under this name");
    }
}

/// Stop what a step whose host died left running (only what that host recorded).
pub(crate) fn reap_lost(dir: &Path) {
    mason_step_host::registry::reap_leftovers(dir, mason_step_host::registry::LEFTOVER_GRACE);
}

/// One run of a step's command, `what` in what it says (`` `test` ``, or
/// `` `test`'s build ``), told that it holds `held`.
fn run_command_once(
    c: &Ctx,
    cmd: &str,
    suffix: &str,
    k: u32,
    held: &std::collections::BTreeMap<String, u32>,
    what: &str,
) -> Result<CommandRun, String> {
    use crate::hostloss as hl;
    let id = format!("t{}r{}-{suffix}{}", c.task.0, c.run.0, again(k));
    let hosts = c.d.cfg.hosts_dir();
    let rerun = hl::rerun_id(&id);
    let mut first = None;
    let mut host = 0;
    if hosts.join(&rerun).join("host.kv").exists() {
        host = 1;
        first = mason_step_host::registry::lost_report(&hosts.join(&id)).ok();
    }
    loop {
        match run_command_on(c, cmd, suffix, k, host, held, what) {
            Ok(r) => return Ok(r),
            Err(Unfinished::Other(e)) => return Err(e),
            Err(Unfinished::Lost(rep)) if host == 0 => {
                hl::record(&c.d, Some(c.run), &c.step.name, &rep, true);
                let note = format!(
                    "\n== MASON: the step host was lost ({rep}); running `{}` again on a fresh host. A lost host is not a result: only the completed re-run is judged.\n",
                    c.step.name
                );
                let log = c
                    .task_dir()
                    .join(format!("{suffix}-r{}{}.log", c.run.0, again(k)));
                use std::io::Write as _;
                if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&log) {
                    let _ = f.write_all(note.as_bytes());
                }
                first = Some(*rep);
                host = 1;
            }
            Err(Unfinished::Lost(rep)) => {
                hl::record(&c.d, Some(c.run), &c.step.name, &rep, false);
                return Err(match first {
                    Some(f) => hl::both(&f, &rep),
                    None => hl::lost_text(&rep),
                });
            }
        }
    }
}

/// The command as it runs when `pty` is set: on macOS under `script`, which gives it a
/// pseudo-terminal for stdout and stderr (so `xctest` writes line by line) and passes
/// its exit status through. Elsewhere, or without `pty`, the command unchanged.
pub(crate) fn pty_wrap(pty: bool, cmd: &str) -> String {
    if pty && cfg!(target_os = "macos") {
        format!("script -q /dev/null sh -c '{}'", cmd.replace('\'', "'\\''"))
    } else {
        cmd.to_string()
    }
}

/// Stop the host in `hdir` when its command has run `limit` (minutes the shed held it stopped
/// are not charged), unless `done` is set first. The host's own start is the origin, so it
/// does not matter when this is called, nor by whom: a recovered host's watchdog starts before
/// its job has a lease (#2399), and the job's own sees the host already stopped.
pub(crate) fn watch_limit(hdir: &Path, limit: Duration, done: Arc<AtomicBool>) {
    let hdir = hdir.to_path_buf();
    std::thread::spawn(move || {
        let mut end = Instant::now() + mason_step_host::registry::remaining_limit(limit, &hdir);
        let mut credited = mason_step_host::registry::paused_ms(&hdir);
        loop {
            let mut naps = 0u32;
            while Instant::now() < end {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                naps += 1;
                // A host that ended or was lost needs no stopping.
                if naps >= 50
                    && !matches!(
                        mason_step_host::registry::status_of(&hdir),
                        Ok(s) if s.state == mason_step_host::registry::HostState::Running
                    )
                {
                    return;
                }
                if naps >= 50 {
                    naps = 0;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            // Minutes the shed held the command stopped for heat are not charged.
            let more = mason_step_host::registry::new_pause_credit(&hdir, &mut credited);
            if more.is_zero() {
                break;
            }
            end += more;
        }
        mason_step_host::client::stop_or_reap(&hdir, 1000, "daemon");
    });
}

/// One run of the command on host number `host` (0 the first, 1 the fresh one),
/// or collect the run a restarted daemon finds already started.
fn run_command_on(
    c: &Ctx,
    cmd: &str,
    suffix: &str,
    k: u32,
    host: u32,
    held: &std::collections::BTreeMap<String, u32>,
    what: &str,
) -> Result<CommandRun, Unfinished> {
    let hsuf = if host == 0 { "" } else { "-host1" };
    let id = format!("t{}r{}-{suffix}{}{hsuf}", c.task.0, c.run.0, again(k));
    let hosts = c.d.cfg.hosts_dir();
    let dir = hosts.join(&id);
    // Listed as running here until this returns (#1155).
    let _running = crate::running::start(
        &hosts,
        crate::running::Run {
            id: id.clone(),
            project: c.project.id.clone(),
            task: Some(c.task.0),
            kind: crate::running::Kind::Suite,
            name: c.step.name.clone(),
            host: crate::running::Host::Local,
            since_ms: mason_step_host::registry::HostInfo::read(&dir)
                .map_or_else(|_| crate::daemon::now_ms(), |i| i.started_ms),
            url: String::new(),
        },
    );
    let limit = c
        .res
        .budget
        .as_ref()
        .map_or(c.live().test_timeout, |a| a.value);
    // Held until the command ends; opened again when a restarted daemon collects it.
    let egress =
        crate::sandboxing::command_egress(&c.d, &c.project, Some(c.task.0), &id, &c.task_dir());
    if !dir.join("host.kv").exists() {
        let _ = std::fs::remove_file(result_file(c));
        let _ = std::fs::remove_file(progress_file(c));
        let mut env = step_env_pairs(c);
        for (k, v) in env.iter_mut() {
            if k == "MASON_HELD" {
                *v = held_text(held);
            }
        }
        // Built from an allow-list: no `SSH_AUTH_SOCK` or token of the daemon's (s2923).
        let mut env = crate::runenv::from_process(
            &env,
            &crate::runenv::needs_of_suites(
                c.step.suites.iter().filter_map(|n| c.def.testing.suite(n)),
            ),
        );
        let argv = vec![
            mason_platform::shell::shell_program()?
                .display()
                .to_string(),
            "-c".into(),
            pty_wrap(c.step.pty, cmd),
        ];
        let argv = crate::sandboxing::confine(
            &c.d,
            Some(&c.project),
            &c.wt,
            argv,
            &mut env,
            Some(&egress),
        )?;
        let o = SpawnOptions {
            host_bin: c.d.cfg.host_bin.clone(),
            root: hosts.clone(),
            id: id.clone(),
            cmd: argv,
            cwd: Some(c.wt.clone()),
            env,
            clear_env: true,
            stdin: None,
            linger: Duration::from_secs(600),
            heartbeat: c.d.cfg.heartbeat,
            agent: false,
        };
        let started = crate::hostloss::spawn_retrying(
            || spawn_host(&o),
            |e| {
                crate::hostloss::record_as(
                    &c.d,
                    Some(c.run),
                    &c.step.name,
                    &id,
                    crate::daemon::now_ms(),
                    format!("host {id} never came up: {e}"),
                    true,
                )
            },
            Duration::from_secs(30),
        );
        if let Err(e) = started {
            return Err(format!("cannot start the command: {e}").into());
        }
        // What the command holds, so a daemon that starts while it runs counts it and hands
        // it to this step again (#2399).
        crate::hostholds::write(&crate::hostholds::HostHold {
            dir: dir.clone(),
            label: format!("#{} {}", c.task.0, c.step.name),
            uses: held.clone(),
            task: Some(c.task.0),
            run: Some(c.run.0),
            step: Some(c.step.name.clone()),
            limit_s: Some(limit.as_secs()),
            ..Default::default()
        });
    }
    // Stop the run if it takes too long.
    let done = Arc::new(AtomicBool::new(false));
    watch_limit(&dir, limit, done.clone());
    let name = format!("{suffix}-r{}{}{hsuf}", c.run.0, again(k));
    let log = c.task_dir().join(format!("{name}.log"));
    let exit = c.task_dir().join(format!("{name}.exit"));
    // Before anything reads the log: one an earlier run left under this name is not this host's.
    drop_foreign_log(&dir, &log, &exit);
    // Silence, judged on the whole tree: continue what is stopped, kill what is stuck.
    let stall = crate::watch::Watch::start(
        &c.d,
        &id,
        log.clone(),
        crate::watch::Thresholds::new(c.project.cont_after, c.project.kill_after)
            .with_dump(c.project.dump_after),
        {
            let (d, run, what) = (c.d.clone(), c.run, c.step.name.clone());
            move |text| {
                let text = format!("{what}: {text}");
                d.progress_report(run, |p, now| p.set_message(&text, now))
            }
        },
    );
    // Lines and bytes of the output, counted as they arrive. A run found again after a
    // restart first counts what its log holds beyond what the stored record had.
    // Each run of the command is its own stream, since each log starts at 0.
    let phase = if suffix == "build" { "build" } else { "" };
    let stream = format!("{phase}{}{hsuf}", again(k));
    if c.step.pty {
        c.d.progress_terminal(c.run, &stream);
    }
    c.d.progress_catch_up(c.run, &stream, &log);
    // What the command says about itself in `MASON_PROGRESS_FILE`, as it says it.
    let _tail = {
        let (d, run) = (c.d.clone(), c.run);
        crate::progress::FileTail::start(progress_file(c), move |r| {
            d.progress_report(run, |p, now| p.apply_report(&r, now))
        })
    };
    let result = collect_to_file_until(
        &dir,
        &log,
        &exit,
        &mut |off, b| c.d.progress_observe(c.run, &stream, off, b),
        Some(&|| c.d.is_shutting_down()),
    );
    done.store(true, Ordering::SeqCst);
    if matches!(result, Err(ClientError::Detached)) {
        return Err("the daemon is stopping".to_string().into());
    }
    // The writer has closed the log: take the secrets out of it before anything reads it
    // again (the feedback below quotes its tail). Task 2415.
    crate::redactfile::file_or_note(&log);
    let rec = match result {
        Ok(r) => r,
        Err(ClientError::HostLost { .. }) => {
            // The report first: it says whether the child outlived its host.
            let rep = mason_step_host::registry::lost_report(&dir);
            reap_lost(&dir);
            return Err(match rep {
                Ok(rep) => Unfinished::Lost(Box::new(rep)),
                Err(_) => Unfinished::Other("the command was lost (its host died)".into()),
            });
        }
        Err(e) => return Err(format!("cannot collect the command's result: {e}").into()),
    };
    if let Some(stop) = mason_step_host::memory::Stop::of_step(&dir) {
        return Err(format!("{what} was {}", stop.text()).into());
    }
    // The stacks of a run that wrote nothing for a while, for a red one's feedback.
    let stacks = stall.as_ref().and_then(|w| w.stacks()).unwrap_or_default();
    if let Some(why) = stall.as_ref().and_then(|w| w.stalled()) {
        let output = tail(&read_tail_lossy(&log).unwrap_or_default(), 60);
        return Ok(CommandRun {
            verdict: RunVerdict::Red {
                reason: format!("{what} failed ({why})"),
                feedback: format!("{what} failed ({why}). {stacks}Last output:\n{output}"),
                rerun: false,
            },
            log,
        });
    }
    // A script may say more than its exit status in a JSON result file.
    let script = match std::fs::read_to_string(result_file(c)) {
        Ok(t) => match read_script_result(&t) {
            Ok(r) => Some(r),
            Err(e) => {
                return Err(format!("{what} wrote a result file that cannot be used: {e}").into())
            }
        },
        Err(_) => None,
    };
    let exited_ok = rec.code == 0 && rec.signal == 0;
    if let Some(r) = &script {
        if !r.summary.is_empty() {
            let _ = std::fs::write(c.task_dir().join(format!("{name}.result")), &r.summary);
        }
        if r.passed == Some(false) {
            let why = if r.summary.is_empty() {
                "reported a failure".to_string()
            } else {
                r.summary.clone()
            };
            return Ok(CommandRun {
                verdict: RunVerdict::Red {
                    reason: format!("{what} failed: {why}"),
                    feedback: format!("{what} failed: {why}\n{stacks}"),
                    rerun: false,
                },
                log,
            });
        }
    }
    let said_pass = script.as_ref().is_some_and(|r| r.passed == Some(true));
    if (exited_ok || said_pass) && rec.signal == 0 {
        return Ok(CommandRun {
            verdict: RunVerdict::Green,
            log,
        });
    }
    let output = tail(&read_tail_lossy(&log).unwrap_or_default(), 60);
    let how = if rec.signal != 0 {
        format!("killed by signal {}", rec.signal)
    } else {
        format!("exit status {}", rec.code)
    };
    Ok(CommandRun {
        verdict: RunVerdict::Red {
            reason: format!("{what} failed ({how})"),
            feedback: format!("{what} failed ({how}). {stacks}Last output:\n{output}"),
            rerun: rec.signal == 0,
        },
        log,
    })
}

/// An approval step waits for the owner. The run stays open, holding no slot,
/// until `mason task approve` or `reject` ends it.
fn approval_job(c: &Ctx) {
    let waiting = Activity::Waiting(WaitReason::On(APPROVAL_WAIT.into()));
    let already =
        c.d.world()
            .ok()
            .is_some_and(|w| w.tasks.get(&c.task).is_some_and(|t| t.activity == waiting));
    if !already
        && !c.emit(EventKind::WaitStarted {
            task: c.task,
            on: APPROVAL_WAIT.into(),
            class: Some("approval".into()),
        })
    {
        return;
    }
    // What the step waits on, and since when (its start), for the monitor to show.
    c.d.progress_report(c.run, |p, now| p.set_message("waiting for the owner", now));
    while !c.d.wait_for_shutdown(Duration::from_millis(250)) {
        match c.d.world() {
            Ok(w) if w.open_run(c.task) == Some(c.run) => {}
            _ => return, // approved, rejected, cancelled or retried
        }
    }
}

fn land_job(c: &Ctx) {
    if let Err(why) = prepare_worktree_only(c) {
        return c.fail(why);
    }
    let verdict = 'held: loop {
        // Before the branch head is read, so the self-guard judges it as it is on release.
        if wait_while_held(c).is_err() {
            return;
        }
        // MASON's own repository: a change that weakens a check goes back to development, and
        // one that touches its gates is recorded (`[self] holds = "owner"` makes either wait for
        // the owner), by the running version's rules, before it may join the queue.
        // One commit from the gate to the pin: the branch is resolved once, here (#2381).
        let head = match mason_landing::git::rev_parse(&c.project.path, &c.branch) {
            Ok(h) => h,
            Err(e) => return c.fail(format!("cannot resolve branch {}: {e}", c.branch)),
        };
        match crate::selfguard::gate(c, &head) {
            crate::selfguard::Gate::Gone => return,
            crate::selfguard::Gate::SentBack { reason, feedback } => {
                return c.conclude(Outcome::Red, reason, Some(feedback))
            }
            crate::selfguard::Gate::Go => {}
        }
        // An improvement of MASON's own code without write access: the branch goes to the owner's
        // fork, not to the repository (Part 13).
        if let Ok(Some(row)) = c.d.store.proposal(c.task.0) {
            if row.access == "fork" {
                if crate::landing_hold::of(&c.d, c.task).is_some() {
                    continue 'held;
                }
                return crate::improve::land_on_fork(c, &row);
            }
        }
        // Landing is batched per project: join the queue and wait for the verdict.
        loop {
            let Some(v) = crate::landing::submit_and_wait(c, &head) else {
                return; // approved, rejected, cancelled or retried while waiting
            };
            if matches!(v, crate::landing::Verdict::OwnerHold) {
                continue 'held;
            }
            if matches!(v, crate::landing::Verdict::Held) {
                // The host refused the push's credentials: landing is held for the project. The
                // task stays here, and joins the queue again once the owner has chosen a key.
                if wait_while_paused(c).is_err() {
                    return;
                }
                // Or the batch held its conflict resolution for the owner (task 2393).
                if matches!(
                    crate::selfguard::wait_for_resolution_hold(c, &head),
                    crate::selfguard::Gate::Gone
                ) {
                    return;
                }
                continue;
            }
            if let crate::landing::Verdict::Waiting(why) = &v {
                // The environment gave no answer: the task stays in landing, shows why, and
                // submits again after a pause. Nothing is charged to it.
                if !c.emit(EventKind::WaitStarted {
                    task: c.task,
                    on: format!("waiting for the environment: {why}"),
                    class: Some("environment".into()),
                }) {
                    return;
                }
                let until = Instant::now() + c.d.cfg.env_retry.max(Duration::from_secs(1));
                while Instant::now() < until {
                    if c.d.wait_for_shutdown(Duration::from_millis(200)) || !still_open(c) {
                        return;
                    }
                }
                c.emit(EventKind::WaitEnded { task: c.task });
                continue;
            }
            break 'held v;
        }
    };
    match verdict {
        crate::landing::Verdict::Landed | crate::landing::Verdict::FixedForward(_) => {
            c.d.crash.point("land_before_event");
            if let crate::landing::Verdict::FixedForward(head) = verdict {
                c.conclude(
                    Outcome::Green,
                    format!("batch was fixed forward by commit {head}"),
                    None,
                );
            } else {
                c.green();
            }
            c.d.crash.point("land_after_event");
            cleanup(&c.d, c.task, true);
            // The base branch just moved, perhaps including this project's own definition.
            let _ = c.d.reload_definition(c.project_id);
        }
        crate::landing::Verdict::SentBack { reason, feedback } => {
            if reason.starts_with(mason_landing::audit::REASON_PREFIX) {
                let round = c.round();
                c.conclude_round(Outcome::Red, reason, Some(feedback), round, "conflict")
            } else {
                c.conclude(Outcome::Red, reason, Some(feedback))
            }
        }
        crate::landing::Verdict::Conflict { reason, feedback } => c.conflict(reason, feedback),
        crate::landing::Verdict::Failed(why) => {
            // A configuration landing refuses is about the code; everything else landing could
            // not do (push, fetch, auth, CI service) is outside it.
            let cause = if why.starts_with("landing is not configured") {
                FailCause::CodeOther
            } else {
                FailCause::LandingService
            };
            c.fail_cause(cause, format!("landing failed: {why}"))
        }
        crate::landing::Verdict::BaseRed(why) => {
            c.fail_cause(FailCause::BaseRed, format!("landing failed: {why}"))
        }
        crate::landing::Verdict::Tampered(why) => {
            c.fail_cause(FailCause::Tampered, format!("landing failed: {why}"))
        }
        crate::landing::Verdict::Held
        | crate::landing::Verdict::Waiting(_)
        | crate::landing::Verdict::OwnerHold => {}
    }
}

/// The runs of a step that `max_rounds` counts before run `before`: those of the step
/// (`same`) that ended sent back, after the last failed, superseded or canceled run of
/// the task, leaving out conflict runs. One list for the round, the last-round check
/// and approval steps, so they cannot drift apart.
pub(crate) fn red_runs_before(
    w: &mason_engine::World,
    task: TaskId,
    before: u64,
    conflicts: &[u64],
    same: &dyn Fn(&StepRun) -> bool,
) -> Vec<u64> {
    let mut runs: Vec<&StepRun> = w
        .step_runs
        .values()
        .filter(|r| r.task == task && r.id.0 < before)
        .collect();
    runs.sort_by_key(|r| r.id.0);
    let restart = runs
        .iter()
        .rev()
        .find(|r| {
            matches!(
                r.outcome,
                Some(StepOutcome::Failed | StepOutcome::Superseded | StepOutcome::Canceled)
            )
        })
        .map_or(0, |r| r.id.0);
    runs.iter()
        .filter(|r| r.id.0 > restart && same(r))
        .filter(|r| !conflicts.contains(&r.id.0))
        .filter(|r| matches!(r.outcome, Some(StepOutcome::SentBack)))
        .map(|r| r.id.0)
        .collect()
}

/// The owner approves or rejects the approval step a task is waiting in.
/// Approving goes where the graph says; rejecting is red (back to development
/// if the step has `on_red`, otherwise the task fails).
pub fn conclude_approval(
    d: &Arc<Daemon>,
    task: TaskId,
    outcome: Outcome,
    reason: &str,
) -> Result<(), String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w
        .tasks
        .get(&task)
        .ok_or_else(|| format!("no task #{}", task.0))?;
    let run = w
        .open_run(task)
        .ok_or_else(|| format!("task #{} is not in a step ({:?})", task.0, t.state))?;
    let r = &w.step_runs[&run];
    let def = d
        .pinned_def(&t.def)
        .ok_or("the task's definition is not in the store")?;
    let step = if r.name.is_empty() {
        def.first_in(r.step)
    } else {
        def.step(&r.name)
    }
    .ok_or("the step is not in the definition")?;
    if step.kind != StepType::Approval {
        return Err(format!(
            "task #{} is in step `{}` ({}), which is not waiting for approval",
            task.0,
            step.name,
            step.kind.name()
        ));
    }
    let keep = || {
        if outcome == Outcome::Red {
            save_feedback(
                &d.task_dir(task),
                run,
                &step.name,
                &format!("rejected by the owner: {reason}"),
                &format!("The owner rejected the work at `{}`: {reason}", step.name),
                "fix",
            );
        }
    };
    let round = {
        let conflicts = conflict_runs(&d.task_dir(task));
        let same = |x: &StepRun| {
            if r.name.is_empty() || x.name.is_empty() {
                x.step == r.step
            } else {
                x.name == r.name
            }
        };
        red_runs_before(&w, task, run.0, &conflicts, &same).len() as u32 + 1
    };
    let kind = match after(&def, step, outcome, round, step.max_rounds) {
        Transition::Next { step, state } => EventKind::StepSucceeded {
            task,
            next: Some(Next { step, state }),
        },
        Transition::Land => EventKind::StepSucceeded {
            task,
            next: Some(Next {
                step: String::new(),
                state: State::Landed,
            }),
        },
        Transition::SendBack { step: back } => {
            keep();
            let back = repin_for_send_back(
                d,
                task,
                run,
                &step.name,
                outcome,
                round,
                step.max_rounds,
                back,
            );
            EventKind::SentBack {
                task,
                reason: format!("rejected by the owner: {reason}"),
                to_step: back,
            }
        }
        Transition::Fail(why) => {
            keep();
            EventKind::StepFailed {
                task,
                reason: format!("{}{reason} ({why})", crate::recovery::REJECTED_PREFIX),
                class: Some(FailClass::Code),
                cause: Some(FailCause::Review),
            }
        }
    };
    if d.emit_for_run(task, run, kind) {
        Ok(())
    } else {
        Err("the step ended while you were deciding".into())
    }
}

/// Remove a task's worktree and, if asked, its branch. Safe to repeat.
pub fn cleanup(d: &Arc<Daemon>, task: TaskId, delete_branch: bool) {
    let Ok(w) = d.world() else { return };
    let Some(t) = w.tasks.get(&task) else { return };
    let Some(p) = d.project(t.project) else {
        return;
    };
    let landed = t.state == State::Landed;
    crate::place::forget_task(task.0);
    // The owner's retry notes end with the task (task 988).
    if landed || t.state == State::Canceled {
        crate::ownernotes::clear(&d.task_dir(task));
    }
    // The CI files fetched for it go with the task (task 1466).
    if landed || t.state == State::Canceled {
        crate::cifiles::remove(&d.task_dir(task));
    }
    // Attached files go only when it lands: a canceled task can be revived.
    if landed {
        crate::attachments::clear(&d.task_dir(task));
    }
    // So do the reds a landing round left for its next test step.
    if landed || t.state == State::Canceled {
        let _ = d.store.clear_task_step_reds(task.0);
    }
    {
        let lock = d.repo_lock(t.project);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let wt = p.worktree(&d.cfg, task.0);
        git::remove_worktree(&p.path, &wt);
        if delete_branch {
            let b = p.branch(task.0);
            if git::branch_exists(&p.path, &b) {
                let _ = git::run(&p.path, &["branch", "-D", &b]);
            }
        }
    }
    // The task's build directory goes only when it landed (the others can be revived), and on
    // a thread of its own, outside the lock: deleting gigabytes takes a while (s78).
    if landed {
        crate::taskcache::remove_in_background(d, p, task.0);
    }
    // The directory MASON owns (`MASON_TASK_CACHE`) goes when the task lands or is canceled.
    if landed || t.state == State::Canceled {
        crate::taskcache::remove_own_in_background(d, task.0);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn named_packages_run_only_their_unit_targets_in_a_unit_check() {
        let pkg = |name: &str, lib: Option<&str>, bins: &[&str]| crate::affected::Pkg {
            name: name.into(),
            dir: format!("crates/{name}"),
            deps: vec![],
            lib: lib.map(String::from),
            bins: bins.iter().map(|b| b.to_string()).collect(),
            tests: vec![],
        };
        let pkgs = [
            pkg("both", Some("both"), &["both"]),
            pkg("tool", None, &["tool"]),
            pkg("only-tests", None, &[]),
        ];
        let names: Vec<String> = ["tool", "both", "only-tests", "unknown"]
            .map(String::from)
            .into();
        assert_eq!(
            super::named_package_groups(Some(&pkgs), &names),
            [
                "-p tool --bins",
                "-p both --lib",
                "-p only-tests",
                "-p unknown"
            ]
        );
        // Any other check runs a named package whole.
        assert_eq!(
            super::named_package_groups(None, &names),
            ["-p tool", "-p both", "-p only-tests", "-p unknown"]
        );
    }

    #[test]
    fn a_definition_model_of_the_preferred_provider_is_dropped_on_another_providers_account() {
        use mason_definition::layers::{Attr, Resolved, Source};
        let res = Resolved {
            model: Some(Attr {
                value: "sonnet".into(),
                source: Source::Project,
            }),
            ..Default::default()
        };
        let (out, note) = super::drop_foreign_model(
            &res,
            crate::config::Provider::Claude,
            crate::config::Provider::Codex,
        );
        assert!(out.model.is_none());
        assert_eq!(
            note.as_deref(),
            Some("sonnet names a claude model; codex used its mapping")
        );
        // On the preferred provider's own account it stays.
        let (out, note) = super::drop_foreign_model(
            &res,
            crate::config::Provider::Claude,
            crate::config::Provider::Claude,
        );
        assert_eq!(out.model.as_ref().map(|a| a.value.as_str()), Some("sonnet"));
        assert!(note.is_none());
    }

    #[test]
    fn an_owner_model_override_of_another_provider_is_dropped_with_a_note() {
        use mason_definition::layers::{Attr, Resolved, Source};
        let res = |m: &str| Resolved {
            model: Some(Attr {
                value: m.into(),
                source: Source::Task,
            }),
            ..Default::default()
        };
        let (out, note) = super::drop_foreign_model(
            &res("opus"),
            crate::config::Provider::Codex,
            crate::config::Provider::Codex,
        );
        assert!(out.model.is_none());
        assert!(note.unwrap().contains("opus names a claude model"));
        // The step provider's own name, or one in neither family, stays.
        for m in ["gpt-5-codex", "my-local-model"] {
            let (out, note) = super::drop_foreign_model(
                &res(m),
                crate::config::Provider::Claude,
                crate::config::Provider::Codex,
            );
            assert_eq!(out.model.as_ref().map(|a| a.value.as_str()), Some(m));
            assert!(note.is_none());
        }
    }

    use mason_core::{State, StepOutcome, StepRun, StepRunId, TaskId, Timestamp};

    #[cfg(unix)]
    #[test]
    fn a_filter_that_never_reads_ends_at_the_timeout() {
        let big = "x".repeat(8 << 20);
        let lim = std::time::Duration::from_millis(500);
        assert_eq!(super::run_filter_within("sleep 30", &big, lim), None);
        assert!(!super::classify_within("sleep 30", &big, lim));
    }

    #[test]
    fn a_fast_track_exit_check_names_only_the_scripts_the_change_adds() {
        let cmd = super::light_exit_command(
            "bash scripts/run-changed-exit-scripts.sh",
            &["scripts/exit/s1.sh".into(), "scripts/exit/s2.sh".into()],
        );
        assert_eq!(
            cmd,
            "MASON_EXIT_ONLY='scripts/exit/s1.sh scripts/exit/s2.sh' \
             bash scripts/run-changed-exit-scripts.sh"
        );
    }

    #[test]
    fn a_prefixed_exit_command_keeps_its_shards_and_prefixes_the_shard_command() {
        let mut suite = mason_testing::Suite::new(
            "exit-scripts",
            "bash scripts/run-changed-exit-scripts.sh",
            mason_testing::ParserKind::Regex,
        );
        suite.shards = 4;
        suite.shard_command = Some(
            "MASON_EXIT_SHARD=$MASON_SHARD/$MASON_SHARDS bash scripts/run-changed-exit-scripts.sh"
                .into(),
        );
        let five: Vec<String> = (0..5).map(|i| format!("scripts/exit/s{i}.sh")).collect();
        assert!(super::keep_exit_split(&mut suite, &five));
        assert_eq!(suite.shards, 4);
        assert!(suite
            .shard_command
            .as_deref()
            .unwrap()
            .starts_with("MASON_EXIT_ONLY="));
        let mut whole = mason_testing::Suite::new("x", "true", mason_testing::ParserKind::Regex);
        assert!(!super::keep_exit_split(
            &mut whole,
            &["scripts/exit/s1.sh".into()]
        ));
    }

    #[test]
    fn an_exit_split_has_one_shard_per_script() {
        let mut suite = mason_testing::Suite::new(
            "exit-scripts",
            "bash scripts/run-changed-exit-scripts.sh",
            mason_testing::ParserKind::Regex,
        );
        suite.shards = 4;
        suite.shard_command = Some("bash scripts/run-changed-exit-scripts.sh".into());
        assert!(!super::keep_exit_split(
            &mut suite,
            &["scripts/exit/s1.sh".into()]
        ));
        assert_eq!(suite.shards, 1);
        let five: Vec<String> = (0..5).map(|i| format!("scripts/exit/s{i}.sh")).collect();
        suite.shards = 4;
        assert!(super::keep_exit_split(&mut suite, &five));
        assert_eq!(suite.shards, 4);
    }

    #[test]
    fn an_exit_check_plan_skips_only_an_empty_selection() {
        use super::ExitCheckPlan;
        let mut sel = crate::exitcov::Selection::default();
        assert_eq!(super::exit_check_plan(&sel), ExitCheckPlan::Skip);
        sel.picked.insert("scripts/exit/s1.sh".into(), "why".into());
        assert_eq!(
            super::exit_check_plan(&sel),
            ExitCheckPlan::Run(vec!["scripts/exit/s1.sh".into()])
        );
        let all = crate::exitcov::Selection {
            all: Some("map missing".into()),
            ..Default::default()
        };
        assert_eq!(super::exit_check_plan(&all), ExitCheckPlan::Whole);
    }

    /// A world with one task's runs: `(name, outcome)` in order, ids from 1.
    fn world_of(runs: &[(&str, Option<StepOutcome>)]) -> mason_engine::World {
        let mut w = mason_engine::World::new();
        for (i, (name, outcome)) in runs.iter().enumerate() {
            let id = StepRunId(i as u64 + 1);
            w.step_runs.insert(
                id,
                StepRun {
                    id,
                    task: TaskId(1),
                    step: State::Review,
                    name: name.to_string(),
                    attempt: i as u32 + 1,
                    started_at: Timestamp(0),
                    outcome: *outcome,
                },
            );
        }
        w
    }

    /// The round of the run after `runs`, for the step `name`.
    fn round_after(runs: &[(&str, Option<StepOutcome>)], name: &str, conflicts: &[u64]) -> u32 {
        let w = world_of(runs);
        let before = runs.len() as u64 + 1;
        super::red_runs_before(&w, TaskId(1), before, conflicts, &|r: &StepRun| {
            r.name == name
        })
        .len() as u32
            + 1
    }

    use StepOutcome::{Canceled, Failed, SentBack, Succeeded, Superseded};

    #[test]
    fn green_runs_do_not_spend_a_step_s_rounds() {
        // review approved, landing sent back, review (first red): round 1 of 2.
        let runs = [
            ("review", Some(Succeeded)),
            ("landing", Some(SentBack)),
            ("develop", Some(Succeeded)),
        ];
        assert_eq!(round_after(&runs, "review", &[]), 1);
        // Superseded runs end the stretch; green runs stay out of the count.
        let runs = [
            ("review", Some(Succeeded)),
            ("landing", Some(Superseded)),
            ("review", Some(Succeeded)),
            ("landing", Some(SentBack)),
            ("review", Some(SentBack)),
        ];
        assert_eq!(round_after(&runs, "review", &[]), 2);
    }

    #[test]
    fn reds_add_up_with_or_without_a_green_run_between_them() {
        let two = [("review", Some(SentBack)), ("review", Some(SentBack))];
        assert_eq!(round_after(&two, "review", &[]), 3);
        let gap = [
            ("review", Some(SentBack)),
            ("review", Some(Succeeded)),
            ("landing", Some(SentBack)),
            ("review", Some(SentBack)),
        ];
        assert_eq!(round_after(&gap, "review", &[]), 3);
    }

    #[test]
    fn conflict_runs_do_not_count_and_a_failed_run_gives_the_rounds_back() {
        let runs = [("test", Some(SentBack)), ("test", Some(SentBack))];
        assert_eq!(round_after(&runs, "test", &[1]), 2);
        let retried = [
            ("test", Some(SentBack)),
            ("test", Some(Failed)),
            ("test", Some(Canceled)),
        ];
        assert_eq!(round_after(&retried, "test", &[]), 1);
    }

    #[test]
    fn an_approval_step_counts_only_its_rejections() {
        let runs = [
            ("approve", Some(Succeeded)),
            ("landing", Some(SentBack)),
            ("develop", Some(Succeeded)),
        ];
        assert_eq!(round_after(&runs, "approve", &[]), 1);
    }

    #[test]
    fn a_run_is_given_its_limit_as_its_budget() {
        let env = vec![
            ("MASON_HELD".to_string(), "".to_string()),
            (super::RUN_BUDGET_ENV.to_string(), "7".to_string()),
        ];
        let env = super::with_run_budget(env, std::time::Duration::from_secs(5400));
        let get = |k: &str| {
            env.iter()
                .filter(|(n, _)| n == k)
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(get("MASON_RUN_BUDGET_S"), vec!["5400"]);
        assert_eq!(get("MASON_HELD"), vec![""]);
    }

    #[test]
    fn a_remote_run_spec_carries_the_budget_of_its_limit() {
        let spec = crate::remote::spec_for(
            "p",
            "t1r1-check",
            None,
            "true",
            std::time::Duration::from_secs(5400),
            &[("A".to_string(), "b".to_string())],
            "ubuntu",
            "",
        );
        assert!(spec
            .env
            .contains(&("MASON_RUN_BUDGET_S".to_string(), "5400".to_string())));
        assert!(spec.env.contains(&("A".to_string(), "b".to_string())));
    }

    #[test]
    fn a_test_step_budget_is_its_shortest_suite_limit_and_other_steps_have_none() {
        let mut def = mason_definition::Definition::empty();
        let mk = |name: &str, t: Option<u64>| {
            let mut s = mason_testing::Suite::new(name, "true", mason_testing::ParserKind::Regex);
            s.timeout = t.map(std::time::Duration::from_secs);
            s
        };
        def.testing.suites = vec![mk("a", Some(3600)), mk("b", None), mk("c", Some(900))];
        let mut step = mason_definition::Step::new(
            "test",
            mason_definition::StepType::Test,
            mason_core::State::Testing,
        );
        step.suites = vec!["a".into(), "b".into()];
        assert_eq!(
            super::test_step_budget(&def, &step),
            Some(std::time::Duration::from_secs(1800))
        );
        step.suites = vec!["a".into(), "c".into()];
        assert_eq!(
            super::test_step_budget(&def, &step),
            Some(std::time::Duration::from_secs(900))
        );
        step.kind = mason_definition::StepType::Command;
        assert_eq!(super::test_step_budget(&def, &step), None);
    }

    #[test]
    fn a_check_is_told_to_stop_once_its_run_is_no_longer_the_open_one() {
        assert!(super::run_over_note(Some(false), 7).is_some());
        assert!(super::run_over_note(Some(true), 7).is_none());
        assert!(super::run_over_note(None, 7).is_none());
    }

    #[test]
    fn pack_candidates_prefer_the_step_file_then_the_round_then_the_kind() {
        use super::pack_candidates as pc;
        assert_eq!(pc(Some("sec.md"), "develop", Some("fix")), vec!["sec.md"]);
        assert_eq!(
            pc(None, "develop", Some("fix")),
            vec!["fix.md", "develop.md"]
        );
        assert_eq!(
            pc(None, "develop", Some("conflict\n")),
            vec!["conflict.md", "develop.md"]
        );
        assert_eq!(
            pc(None, "develop", Some("ci-fix")),
            vec!["ci-fix.md", "develop.md"]
        );
        assert_eq!(pc(None, "develop", Some("other")), vec!["develop.md"]);
        assert_eq!(pc(None, "develop", None), vec!["develop.md"]);
        assert_eq!(pc(None, "review", Some("fix")), vec!["review.md"]);
    }

    use super::*;

    // ---- s250: the retry note ------------------------------------------------------------

    #[test]
    fn a_retry_note_reaches_the_next_prompt_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(RETRY_NOTE), "use the fixture").unwrap();
        let first = with_retry_note(Some("old feedback".into()), take_retry_note(dir.path()));
        let first = first.unwrap();
        assert!(
            first.starts_with("A note for this retry: use the fixture"),
            "{first}"
        );
        assert!(first.contains("old feedback"));
        // The second round does not see it.
        assert_eq!(
            with_retry_note(Some("old feedback".into()), take_retry_note(dir.path())),
            Some("old feedback".to_string())
        );
        assert_eq!(with_retry_note(None, None), None);
    }

    // ---- s251: the last round -------------------------------------------------------------

    #[test]
    fn the_last_round_is_the_one_before_another_red_would_fail_the_task() {
        // Three test rounds: rounds 1 and 2 are not it, the develop run before test round 3 is.
        assert!(!last_round_ahead(0, 3));
        assert!(!last_round_ahead(1, 3));
        assert!(last_round_ahead(2, 3));
        assert!(last_round_ahead(3, 3));
        // One round only: the first run is never "escalated", there is no earlier feedback.
        assert!(!last_round_ahead(0, 1));
        assert!(last_round_ahead(1, 1));
        assert!(last_round_ahead(1, 2));
        assert!(!last_round_ahead(0, 2));
    }

    // ---- s248: the small lane for scoped checks ------------------------------------------

    fn uses_of(pairs: &[(&str, u32)]) -> std::collections::BTreeMap<String, u32> {
        pairs.iter().map(|(k, n)| (k.to_string(), *n)).collect()
    }

    #[test]
    fn a_check_wait_is_credited_while_it_waits() {
        // s417: credit reaches the deadline before the wait ends, not only after it.
        let extra = mason_adapter_api::DeadlineExtra::default();
        let seen = credit_wait(&extra, Duration::ZERO, || {
            while extra.get().is_zero() {
                std::thread::sleep(Duration::from_millis(5));
            }
            extra.get()
        });
        assert!(!seen.is_zero());
        assert!(extra.get() >= seen);
    }

    #[test]
    fn a_remote_wait_is_credited_as_waiting_on_github() {
        // #799: the wait for a pool unit, for a runner and for the run goes to the deadline
        // as it goes, in the queue credit and in its GitHub part.
        let extra = mason_adapter_api::DeadlineExtra::default();
        let seen = credit_remote_wait(&extra, Duration::ZERO, || {
            while extra.waited().is_zero() {
                std::thread::sleep(Duration::from_millis(5));
            }
            extra.waited()
        });
        assert!(!seen.is_zero());
        assert!(extra.waited() >= seen);
        assert_eq!(extra.remote(), extra.waited());
        // The slot queue's credit is not GitHub time.
        let before = extra.remote();
        credit_wait(&extra, Duration::ZERO, || {
            while extra.waited() <= before {
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        assert_eq!(extra.remote(), before);
        assert!(extra.waited() > extra.remote());
    }

    #[test]
    fn a_check_wait_is_credited_before_it_ends() {
        // #813: credit reaches the deadline while the wait is still going. The wait blocks
        // until the credit has been added; a regressed cadence fails the guard, not hangs.
        let extra = mason_adapter_api::DeadlineExtra::default();
        let seen = credit_remote_wait(&extra, CHECK_CREDIT_EVERY, || {
            for _ in 0..6000 {
                if !extra.waited().is_zero() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        });
        assert!(seen, "no credit reached the deadline while the wait ran");
    }

    #[test]
    fn elapsed_time_counts_from_the_launch_not_the_daemon_start() {
        let (e, restarted) = launch_elapsed(
            Some(1_000),
            4 * 3_600_000 + 1_000,
            3_000_000,
            Instant::now(),
        );
        assert_eq!(e, Duration::from_secs(4 * 3600));
        assert!(restarted);
        let (e, restarted) = launch_elapsed(Some(1_000), 61_000, 500, Instant::now());
        assert_eq!(e, Duration::from_secs(60));
        assert!(!restarted);
        let (_, restarted) = launch_elapsed(None, 61_000, 500, Instant::now());
        assert!(!restarted);
    }

    fn def_with(extra: &str) -> Definition {
        let text = format!(
            "schema = 1\nstart = \"develop\"\n{extra}\n[step.develop]\ntype = \"agent\"\n\
             category = \"developing\"\nagent = \"deep\"\nnext = \"test\"\n\
             [step.test]\ntype = \"test\"\ncategory = \"testing\"\nuses = {{ test-suite = 1 }}\n\
             next = \"land\"\n[step.land]\ntype = \"landing\"\ncategory = \"landing\"\n"
        );
        mason_definition::parse(&text).unwrap_or_else(|p| panic!("{p:?}"))
    }

    #[test]
    fn a_scoped_check_takes_test_small_when_declared() {
        let def = def_with("[resource.test-suite]\ncount = 2\n[resource.test-small]\ncount = 2\n");
        let u = small_lane(&def, uses_of(&[("test-suite", 1)]));
        assert_eq!(u, uses_of(&[("test-small", 1)]));
        // Other classes are untouched.
        let u = small_lane(&def, uses_of(&[("test-suite", 1), ("disk", 3)]));
        assert_eq!(u, uses_of(&[("test-small", 1), ("disk", 3)]));
    }

    #[test]
    fn a_scoped_check_keeps_test_suite_without_a_small_lane() {
        let def = def_with("[resource.test-suite]\ncount = 2\n");
        let u = small_lane(&def, uses_of(&[("test-suite", 1)]));
        assert_eq!(u, uses_of(&[("test-suite", 1)]));
    }

    fn check_suite(uses: Option<&[(&str, u32)]>) -> mason_testing::Suite {
        let mut s = mason_testing::Suite::new("s", "x", mason_testing::ParserKind::Tap);
        if let Some(u) = uses {
            s.uses = uses_of(u);
            s.uses_declared = true;
        }
        s
    }

    #[test]
    fn a_checks_suite_asks_for_what_it_declares() {
        let step = uses_of(&[("compile", 1), ("test-suite", 1), ("disk", 1)]);
        let ask = |u, built| check_uses(&step, &check_suite(u), built);
        // Declared empty or compile-only: neither the step's test-suite nor its compile.
        assert_eq!(ask(Some(&[]), false), uses_of(&[("disk", 1)]));
        assert_eq!(
            ask(Some(&[("compile", 1)]), false),
            uses_of(&[("compile", 1), ("disk", 1)])
        );
        // A test-suite declarer is as before, with and without a build of its own.
        assert_eq!(ask(Some(&[("test-suite", 1)]), false), step);
        assert_eq!(
            ask(Some(&[("test-suite", 1)]), true),
            uses_of(&[("test-suite", 1), ("disk", 1)])
        );
        // Undeclared falls back to the step's.
        assert_eq!(ask(None, false), step);
        assert_eq!(ask(None, true), uses_of(&[("test-suite", 1), ("disk", 1)]));
    }

    #[test]
    fn an_explicit_empty_uses_is_declared_and_a_missing_one_is_not() {
        let def = def_with(
            "[suite.empty]\ncommand = \"x\"\nparser = \"tap\"\nuses = {}\n\
             [suite.silent]\ncommand = \"x\"\nparser = \"tap\"\n",
        );
        let declared = |n: &str| {
            let s = def.testing.suites.iter().find(|s| s.name == n);
            s.unwrap_or_else(|| panic!("no suite {n}")).uses_declared
        };
        assert!(declared("empty"));
        assert!(!declared("silent"));
    }

    #[test]
    fn a_check_ranks_by_its_tasks_start_not_by_how_far_along_the_task_is() {
        // #1273: an older task's develop check goes ahead of a younger task's test step, and a
        // higher-priority younger task goes ahead of both.
        let def = mason_definition::parse::parse(
            "schema = 1\nstart = \"develop\"\n\n[step.develop]\ntype = \"agent\"\n\
             category = \"developing\"\nnext = \"test\"\n\n[step.test]\ntype = \"test\"\n\
             category = \"testing\"\nnext = \"land\"\n\n[step.land]\ntype = \"landing\"\n\
             category = \"landing\"\n",
        )
        .unwrap();
        let steps = |s: &str| mason_definition::graph::steps_remaining(&def, s);
        let check = check_rank_step("develop", Some("test"));
        assert_eq!(check, "develop");
        let develop_check = mason_scheduler::Rank::new(false, steps(check), 2, 100, 1, false);
        let test_step = mason_scheduler::Rank::new(false, steps("test"), 2, 900, 2, false);
        assert!(
            develop_check < test_step,
            "the older task goes first: {develop_check:?} vs {test_step:?}"
        );
        let high = mason_scheduler::Rank::new(false, steps("test"), 1, 900, 3, false);
        assert!(high < develop_check);
    }

    // ---- Task 180: the weakening scan at submit_change -----------------------------------

    fn sh(dir: &Path, args: &[&str]) {
        let o = mason_landing::git::command()
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    /// A repo whose `main` holds `scripts/run.sh`, and a branch that appends `line` to it.
    fn submit_with(
        line: &str,
        holds: Option<crate::config::Holds>,
    ) -> (Result<(), Vec<String>>, PathBuf) {
        let dir = tempfile::tempdir().unwrap().keep();
        sh(&dir, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("scripts/run.sh"), "echo hi\n").unwrap();
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-qm", "init"]);
        sh(&dir, &["checkout", "-q", "-b", "work"]);
        std::fs::write(
            dir.join("scripts/run.sh"),
            format!("echo hi\n{line}\n").replace("@OT@", concat!("|", "| true")),
        )
        .unwrap();
        sh(&dir, &["commit", "-qam", "work"]);
        let head = git::rev_parse(&dir, "HEAD").unwrap();
        let note = dir.join("note.txt");
        let v = change_validator(
            dir.clone(),
            "main".into(),
            "work".into(),
            mason_definition::Capabilities::now(),
            holds.map(|holds| WeakeningCheck {
                base: "main".into(),
                holds,
                note_file: note.clone(),
                waived: None,
                review: None,
            }),
            None,
            Default::default(),
            Box::new(|| false),
            None,
        );
        (v("submit_change", &serde_json::json!({"head": head})), note)
    }

    #[test]
    fn only_the_analyst_may_submit_no_commit_and_only_its_findings_file_may_be_left_over() {
        let dir = tempfile::tempdir().unwrap().keep();
        sh(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README"), "x\n").unwrap();
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-qm", "init"]);
        sh(&dir, &["checkout", "-q", "-b", "work"]);
        let head = git::rev_parse(&dir, "HEAD").unwrap();
        std::fs::write(dir.join(crate::introspect::ANALYST_FILE), "{}").unwrap();
        let submit = |analyst: bool| {
            change_validator(
                dir.clone(),
                "main".into(),
                "work".into(),
                mason_definition::Capabilities::now(),
                None,
                None,
                Default::default(),
                Box::new(move || analyst),
                None,
            )("submit_change", &serde_json::json!({"head": head}))
        };
        assert_eq!(submit(true), Ok(()));
        let other = submit(false).unwrap_err().join("\n");
        assert!(other.contains("uncommitted changes"), "{other}");
        assert!(other.contains("no commits beyond main"), "{other}");
        // Any other leftover is still refused, the analyst's included.
        std::fs::write(dir.join("stray.txt"), "x\n").unwrap();
        let refused = submit(true).unwrap_err().join("\n");
        assert!(refused.contains("stray.txt"), "{refused}");
        assert!(!refused.contains("no commits"), "{refused}");
    }

    #[test]
    fn a_diff_with_none_of_the_planned_source_files_is_refused_once_and_accepted_with_a_note() {
        let dir = tempfile::tempdir().unwrap().keep();
        sh(&dir, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(dir.join("crates/x/src")).unwrap();
        std::fs::write(dir.join("crates/x/src/a.rs"), "fn a() {}\n").unwrap();
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-qm", "init"]);
        sh(&dir, &["checkout", "-q", "-b", "work"]);
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("tests/it.rs"), "#[test]\nfn t() {}\n").unwrap();
        std::fs::write(dir.join("docs/n.md"), "note\n").unwrap();
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-qm", "tests and docs only"]);
        let head = git::rev_parse(&dir, "HEAD").unwrap();
        // Outside the repository, as in production (the task dir): a note written into the
        // worktree is an untracked file, and the next submit refuses the dirty tree.
        let note = tempfile::tempdir().unwrap().keep().join("source-free.txt");
        let v = change_validator(
            dir.clone(),
            "main".into(),
            "work".into(),
            mason_definition::Capabilities::now(),
            None,
            Some(PlannedChange {
                plan: "Problem.\n\n**Change**\n1. Edit `crates/x/src/a.rs`.\n".into(),
                note_file: note.clone(),
            }),
            Default::default(),
            Box::new(|| false),
            None,
        );
        let first = v("submit_change", &serde_json::json!({"head": head}));
        let problems = first.unwrap_err();
        assert!(
            problems.iter().any(|p| p.contains("crates/x/src/a.rs")),
            "{problems:?}"
        );
        let with_note = v(
            "submit_change",
            &serde_json::json!({"head": head, "notes": "the code already did this"}),
        );
        assert!(with_note.is_ok(), "{with_note:?}");
        let kept = std::fs::read_to_string(&note).unwrap();
        assert!(kept.contains("the code already did this"), "{kept}");
        // Refused once only: a second bare submit goes through.
        assert!(v("submit_change", &serde_json::json!({"head": head})).is_ok());
    }

    #[test]
    fn submit_refuses_a_branch_that_adds_a_token_and_says_where() {
        // Put together here, so this file holds no token.
        let token = format!("ghp_{}", "c3".repeat(18));
        let (r, _) = submit_with(&format!("export GH={token}"), None);
        let problems = r.unwrap_err();
        assert!(
            problems
                .iter()
                .any(|p| p.contains("scripts/run.sh:2") && p.contains("GitHub token")),
            "{problems:?}"
        );
        assert!(!problems.join(" ").contains(&token), "{problems:?}");
        let (r, _) = submit_with(&format!("export GH={token} # mason:allow-secret"), None);
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn submit_refuses_a_weakening_where_the_project_sends_it_back() {
        let (r, _) = submit_with("cargo test @OT@", Some(crate::config::Holds::Review));
        let problems = r.unwrap_err();
        assert!(
            problems
                .iter()
                .any(|p| p.contains("scripts/run.sh:2") && p.contains("broadened-skip")),
            "{problems:?}"
        );
        // Closures and counters are not findings.
        let (r, _) = submit_with("n=$(grep -c x f) @OT@", Some(crate::config::Holds::Review));
        assert!(r.is_ok(), "{r:?}");
        // A project that is not self-hosting is not scanned.
        let (r, _) = submit_with("cargo test @OT@", None);
        assert!(r.is_ok());
    }

    #[test]
    fn an_owner_waiver_clears_the_refusal_for_that_diff_only() {
        let dir = tempfile::tempdir().unwrap().keep();
        sh(&dir, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("scripts/run.sh"), "echo hi\n").unwrap();
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-qm", "init"]);
        sh(&dir, &["checkout", "-q", "-b", "work"]);
        let weaker = |n: u32| {
            std::fs::write(
                dir.join("scripts/run.sh"),
                format!("echo hi\ncargo test @OT@\necho {n}\n")
                    .replace("@OT@", concat!("|", "| true")),
            )
            .unwrap();
            sh(&dir, &["commit", "-qam", "work"]);
            git::rev_parse(&dir, "HEAD").unwrap()
        };
        let waived: Arc<std::sync::Mutex<Option<String>>> = Default::default();
        let note = dir.join("note.txt");
        let w = waived.clone();
        let v = change_validator(
            dir.clone(),
            "main".into(),
            "work".into(),
            mason_definition::Capabilities::now(),
            Some(WeakeningCheck {
                base: "main".into(),
                holds: crate::config::Holds::Review,
                note_file: note.clone(),
                waived: Some(Arc::new(move |h, _| {
                    w.lock().unwrap().as_deref() == Some(h)
                })),
                review: None,
            }),
            None,
            Default::default(),
            Box::new(|| false),
            None,
        );
        let head = weaker(1);
        assert!(v("submit_change", &serde_json::json!({"head": head})).is_err());
        // The owner waives this diff.
        *waived.lock().unwrap() =
            Some(crate::selfguard::submission_hash(&dir, "main", "main", "work").unwrap());
        assert_eq!(
            v("submit_change", &serde_json::json!({"head": head})),
            Ok(())
        );
        let text = std::fs::read_to_string(&note).unwrap();
        assert!(
            text.contains("waived") && text.contains("scripts/run.sh:2"),
            "{text}"
        );
        // One more commit is a new diff: refused again.
        let head = weaker(2);
        assert!(v("submit_change", &serde_json::json!({"head": head})).is_err());
    }

    #[test]
    fn submit_accepts_a_weakening_with_a_note_where_the_owner_holds() {
        let (r, note) = submit_with("cargo test @OT@", Some(crate::config::Holds::Owner));
        assert!(r.is_ok(), "{r:?}");
        let text = std::fs::read_to_string(note).unwrap();
        assert!(text.contains("scripts/run.sh:2"), "{text}");
    }

    /// `main` adds `base_line` to `f.txt` after the branch point; the branch merges main and
    /// resolves with `merged`. Returns the submit result (with `removes`).
    fn submit_merge(merged: &str, removes: serde_json::Value) -> Result<(), Vec<String>> {
        let dir = tempfile::tempdir().unwrap().keep();
        sh(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("f.txt"), "one\ntwo\n").unwrap();
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-qm", "init"]);
        sh(&dir, &["checkout", "-q", "-b", "work"]);
        std::fs::write(dir.join("f.txt"), "one\ntwo\nmine\n").unwrap();
        sh(&dir, &["commit", "-qam", "work"]);
        sh(&dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("f.txt"), "one\ntwo\nlanded line\n").unwrap();
        sh(&dir, &["commit", "-qam", "landed"]);
        sh(&dir, &["checkout", "-q", "work"]);
        let o = mason_landing::git::command()
            .arg("-C")
            .arg(&dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["merge", "main", "-m", "merge"])
            .output()
            .unwrap();
        assert!(!o.status.success(), "the merge must conflict");
        std::fs::write(dir.join("f.txt"), merged).unwrap();
        sh(&dir, &["commit", "-qam", "resolve"]);
        let head = git::rev_parse(&dir, "HEAD").unwrap();
        let v = change_validator(
            dir.clone(),
            "main".into(),
            "work".into(),
            mason_definition::Capabilities::now(),
            None,
            None,
            Default::default(),
            Box::new(|| false),
            None,
        );
        v(
            "submit_change",
            &serde_json::json!({"head": head, "removes": removes}),
        )
    }

    #[test]
    fn submit_refuses_a_merge_that_drops_a_landed_line_and_names_it() {
        let r = submit_merge("one\ntwo\nmine\n", serde_json::json!([]));
        let problems = r.unwrap_err();
        assert!(
            problems.iter().any(|p| p.contains("f.txt: landed line")),
            "{problems:?}"
        );
        let r = submit_merge(
            "one\ntwo\nmine\n",
            serde_json::json!([{"file": "f.txt", "line": "landed line", "reason": "mine replaces it"}]),
        );
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn submit_accepts_a_merge_that_keeps_both_sides() {
        let r = submit_merge("one\ntwo\nlanded line\nmine\n", serde_json::json!([]));
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn a_conflict_round_is_conflict_only_unless_mixed() {
        // The merge conflicts now, nothing else came with it.
        assert!(conflict_only_round(true, None, true, true));
        // The last send-back was a conflict (or dropped lines).
        assert!(conflict_only_round(false, Some("conflict"), false, true));
        // A test failure's feedback is still there: mixed.
        assert!(!conflict_only_round(true, Some("fix"), false, true));
        // A plain fix round.
        assert!(!conflict_only_round(false, Some("fix"), false, true));
        assert!(!conflict_only_round(false, None, true, true));
        // An owner's note makes it mixed.
        assert!(!conflict_only_round(true, None, true, false));
    }

    #[test]
    fn submit_refuses_conflict_markers_whatever_the_project() {
        // Built from repeated characters, so this file holds no marker line itself.
        let text = format!(
            "{} HEAD\nmine\n{}\ntheirs\n{} origin/develop",
            "<".repeat(7),
            "=".repeat(7),
            ">".repeat(7)
        );
        // A project with no weakening scan is refused all the same, and so is one with it.
        for holds in [None, Some(crate::config::Holds::Review)] {
            let (r, _) = submit_with(&text, holds);
            let problems = r.unwrap_err();
            assert!(
                problems
                    .iter()
                    .any(|p| p.contains("conflict markers") && p.contains("scripts/run.sh:2")),
                "{problems:?}"
            );
        }
        // Text that only mentions them, mid-line, is not a marker.
        let (r, _) = submit_with("echo 'a <<<<<<< in the middle of a line'", None);
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn without_pty_the_command_is_unchanged() {
        for cmd in ["swift test", "echo 'a b'; exit 3", ""] {
            assert_eq!(pty_wrap(false, cmd), cmd);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn with_pty_the_command_runs_under_script_with_its_own_exit_code() {
        assert_eq!(
            pty_wrap(true, "echo 'hi'"),
            "script -q /dev/null sh -c 'echo '\\''hi'\\'''"
        );
        let run = |cmd: &str| {
            mason_platform::shell::shell_command(&pty_wrap(true, cmd))
                .unwrap()
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap()
        };
        let o = run("echo 'it works'; exit 3");
        assert_eq!(o.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&o.stdout).contains("it works"));
        assert_eq!(run("exit 0").status.code(), Some(0));
    }

    /// What the step host does to a stopped run: SIGTERM to the command's process
    /// group. `script` starts the command in a session of its own, so this checks that
    /// the command is gone anyway.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_stopped_pty_run_leaves_no_command_behind() {
        use std::os::unix::process::CommandExt;
        let dir = std::env::temp_dir().join(format!("mason-pty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pidf = dir.join("pid");
        let cmd = format!(
            "echo $$ > {p}.tmp; mv {p}.tmp {p}; sleep 300",
            p = pidf.display()
        );
        let mut child = mason_platform::shell::shell_command(&pty_wrap(true, &cmd))
            .unwrap()
            .stdin(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = loop {
            if let Ok(t) = std::fs::read_to_string(&pidf) {
                break t.trim().parse::<i32>().unwrap();
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let pg = nix::unistd::Pid::from_raw(child.id() as i32);
        let _ = nix::sys::signal::killpg(pg, nix::sys::signal::Signal::SIGTERM);
        let _ = child.wait();
        let alive =
            |pid: i32| nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok();
        let t0 = Instant::now();
        while alive(pid) && t0.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let left = alive(pid);
        if left {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!left, "the command outlived its stopped run");
    }

    #[cfg(unix)]
    #[test]
    fn run_shell_full_kills_the_whole_group_on_timeout() {
        let dir = std::env::temp_dir().join(format!("mason-full-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cmd = "sleep 1000 & echo $! > pidfile; wait";
        let r = run_shell_full(cmd, &dir, Duration::from_secs(3), &[]);
        assert!(r.is_err(), "{r:?}");
        let pid: i32 = std::fs::read_to_string(dir.join("pidfile"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive =
            |pid: i32| nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok();
        let t0 = Instant::now();
        while alive(pid) && t0.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let left = alive(pid);
        if left {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!left, "the background child outlived the timeout");
    }

    #[test]
    fn run_shell_full_returns_the_whole_output() {
        let dir = std::env::temp_dir();
        let (ok, text) =
            run_shell_full("seq 1 100; exit 3", &dir, Duration::from_secs(60), &[]).unwrap();
        assert!(!ok);
        assert_eq!(text.lines().count(), 100);
    }

    #[test]
    fn locks_and_deadlines_are_environmental_real_errors_are_not() {
        let e = |stderr: &str, timed_out: bool| git::GitError {
            args: vec!["merge".into()],
            code: Some(128),
            stderr: stderr.into(),
            timed_out,
        };
        assert!(environmental(&e("", true)));
        assert!(environmental(&e(
            "fatal: Unable to create '/r/.git/index.lock': File exists.",
            false
        )));
        assert!(environmental(&e(
            "error: cannot lock ref: Unable to create 'packed-refs.lock': File exists",
            false
        )));
        for file in ["commondir", "gitdir"] {
            assert!(environmental(&e(
                &format!("fatal: failed to read .git/worktrees/w/{file}: Undefined error: 0"),
                false
            )));
        }
        assert!(!environmental(&e(
            "fatal: failed to read .git/config",
            false
        )));
        assert!(!environmental(&e("fatal: not a git repository", false)));
        assert!(!environmental(&e(
            "error: pathspec 'x' did not match",
            false
        )));
    }

    #[test]
    fn run_shell_returns_the_tail_of_output_with_a_bad_byte() {
        let dir = tempfile::tempdir().unwrap();
        let (ok, out) = run_shell(
            "printf 'first\\n\\377bad\\nlast line\\n'; exit 1",
            dir.path(),
            Duration::from_secs(20),
        );
        assert!(!ok);
        assert!(
            out.contains("last line") && out.contains("first"),
            "{out:?}"
        );
    }

    #[test]
    fn the_tail_reader_keeps_only_the_last_window() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("big");
        let mut data = b"head\n".to_vec();
        data.extend(std::iter::repeat_n(b'x', 2 << 20));
        data.extend(b"\n\xffend\n");
        std::fs::write(&p, &data).unwrap();
        let t = read_tail_lossy(&p).unwrap();
        assert!(t.len() as u64 <= TAIL_WINDOW && t.ends_with("end\n") && !t.starts_with("head"));
        assert!(read_lossy(&p).unwrap().starts_with("head"));
    }

    #[test]
    fn a_script_steps_result_file_sets_passed_and_summary() {
        let r = read_script_result(r#"{"passed": false, "summary": "3 rows differ"}"#).unwrap();
        assert_eq!(
            r,
            ScriptResult {
                passed: Some(false),
                summary: "3 rows differ".into()
            }
        );
        // Without `passed` the exit status decides.
        let r = read_script_result(r#"{"summary": "ran"}"#).unwrap();
        assert_eq!((r.passed, r.summary.as_str()), (None, "ran"));
        for bad in [
            "not json",
            "[]",
            r#"{"passed": "yes"}"#,
            r#"{"summary": 3}"#,
            r#"{"pased": true}"#,
        ] {
            assert!(read_script_result(bad).is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod signaled_tests {
    use super::{cli_was_signaled, crash_cause, overflow_brief};
    use mason_core::FailCause;

    #[test]
    fn transient_agent_failures_are_outside_causes_and_retried() {
        let killed = "the CLI was killed and gave no result; stderr: ";
        assert!(cli_was_signaled(killed));
        assert_eq!(crash_cause(killed), FailCause::NoResult);
        assert_eq!(
            crash_cause("stream ended without Finished"),
            FailCause::HostLost
        );
        assert_eq!(crash_cause("event stream lost"), FailCause::HostLost);
        assert_eq!(crash_cause("bad request"), FailCause::AgentError);
        for c in [FailCause::NoResult, FailCause::HostLost] {
            assert_eq!(c.class(), mason_core::FailClass::Outside);
        }
    }

    #[test]
    fn the_overflow_brief_keeps_the_prompt_and_the_changes() {
        let b = overflow_brief("PROMPT", "abc commit");
        assert!(b.starts_with("PROMPT") && b.contains("abc commit"));
    }

    #[test]
    fn a_sigterm_exit_is_signaled_and_a_plain_failure_is_not() {
        assert!(cli_was_signaled(
            "the CLI exited with status 143 and no result; stderr: "
        ));
        assert!(!cli_was_signaled(
            "the CLI exited with status 2 and no result; stderr: boom"
        ));
    }
}

#[cfg(test)]
mod review_diff_tests {
    #[test]
    fn develop_tool_timeout_covers_the_queue_wait_and_the_whole_check() {
        let m = |n: u64| Duration::from_secs(n * 60);
        // 30 min budget, 50 min tests: a check queued for the step's whole extended life
        // (60 min) and then run to its limit still fits in one tool call.
        let limit = develop_tool_timeout(m(10), m(30), m(50));
        assert!(limit >= m(60) + m(50) + Duration::from_secs(60));
        // Never below what it was, or the step's budget.
        assert!(develop_tool_timeout(m(500), m(30), m(50)) >= m(500));
        assert!(develop_tool_timeout(m(10), m(30), Duration::ZERO) >= m(30));
    }

    use super::*;

    fn git(cwd: &Path, args: &[&str]) {
        git::run(cwd, args).unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    }

    #[test]
    fn a_review_prompt_carries_the_change_and_cuts_a_long_one() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        git(wt, &["init", "-q", "-b", "main"]);
        std::fs::write(wt.join("README"), "base\n").unwrap();
        git(wt, &["add", "-A"]);
        git(
            wt,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "base",
            ],
        );
        git(wt, &["checkout", "-q", "-b", "task"]);
        // Nothing changed yet: the reviewer is told so.
        assert!(review_diff_block(wt, "main").contains("is empty"));
        std::fs::write(wt.join("hello.txt"), "hello reviewer\n").unwrap();
        git(wt, &["add", "-A"]);
        git(
            wt,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "change",
            ],
        );
        let block = review_diff_block(wt, "main");
        assert!(block.contains("git diff main...HEAD"), "{block}");
        assert!(block.contains("hello.txt | 1 +"), "{block}");
        assert!(block.contains("+hello reviewer"), "{block}");
        assert!(!block.contains("first"), "a short diff is whole: {block}");
        // A diff past the limit is cut, and the reviewer is told where the rest is.
        std::fs::write(wt.join("big.txt"), "x".repeat(REVIEW_DIFF_MAX * 2)).unwrap();
        git(wt, &["add", "-A"]);
        git(
            wt,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "big",
            ],
        );
        let block = review_diff_block(wt, "main");
        assert!(block.len() < REVIEW_DIFF_MAX + 2_000, "{}", block.len());
        assert!(block.contains("big.txt") && block.contains("Read the files listed above"));
        // A base that does not exist is said plainly, not shown as an empty change.
        assert!(review_diff_block(wt, "nope").contains("could not be read"));
    }
}

/// The agent step of `task` ended: close the `mason run` requests it left (s688). Why: nobody
/// is left to read what they would run, and a waiting one holds a place in the queue (a grant
/// to it would run a command for a step that is over). A waiting request is dropped now; a
/// granted one has its command sent SIGTERM, then SIGKILL after a grace period, and its units
/// are released. Only leases linked to this task are looked at: a person's `mason run`, another
/// pipeline's request and other tasks' are never touched.
pub fn end_run_leases(d: &Arc<Daemon>, task: TaskId) {
    for l in d.broker.close_task_leases(task) {
        if !l.held {
            tracing::warn!(
                task = task.0, lease = l.id, label = %l.label, waited_s = l.ms / 1000,
                "closed a waiting `mason run` request: its task's step has ended"
            );
            continue;
        }
        tracing::warn!(
            task = task.0, lease = l.id, label = %l.label, held_s = l.ms / 1000,
            "stopping a `mason run` command: its task's step has ended"
        );
        let d = d.clone();
        std::thread::spawn(move || {
            crate::abandon::stop_command(l.pid, crate::abandon::grace(), || {
                !d.broker.lease_holds(l.id)
            });
            d.broker.lease_close(l.id);
        });
    }
}

/// Stop the task `mason run` commands (and, when `[order] person_run_hold_max_s` is set, a
/// person's) that have held `compile` or `test-suite` units too long
/// while others wait (#1955). TERM, then KILL after the grace period, as [`end_run_leases`]
/// does; the units are released and the client prints why. Returns what was stopped.
pub fn stop_overlong_runs(d: &Arc<Daemon>, now_ms: u64) -> Vec<crate::sched::RunStop> {
    let stops = d.broker.overlong_task_runs(now_ms);
    for s in &stops {
        let who = s.waiting.join(", ");
        let cmd = s.label.split('`').nth(1).unwrap_or(&s.label).to_string();
        tracing::warn!(
            task = ?s.task, lease = s.id, label = %s.label, held_min = s.held_min,
            waiting = %who,
            "stopped `{cmd}` after {} min: {who} were waiting", s.held_min
        );
        let (d, id, pid) = (d.clone(), s.id, s.pid);
        std::thread::spawn(move || {
            crate::abandon::stop_command(pid, crate::abandon::grace(), || {
                !d.broker.lease_holds(id)
            });
            d.broker.lease_close(id);
            let _ = d.broker.take_stopped(id);
        });
    }
    stops
}

#[cfg(test)]
mod waited_again_tests {
    use super::waited_again_note;

    #[test]
    fn a_passing_check_says_how_often_its_run_waited_again() {
        let note =
            "(no result from run 1 on GitHub (x); waiting again at its place in line (time 1))\n";
        let two = format!("{note}{note}(ran on GitHub)\ntest a ... ok\n");
        assert!(waited_again_note(&two).contains("2 times"));
        assert!(waited_again_note(&format!("{note}ok\n")).contains("once"));
        // Only the lines MASON put first count, not what the tests printed.
        assert_eq!(waited_again_note(&format!("ok\n{note}")), "");
    }
}

#[cfg(test)]
mod pool_or_node_tests {
    use super::pool_or_node;
    use crate::sched::Cancelled;
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn node_unit() -> BTreeMap<String, u32> {
        BTreeMap::from([("node:n1".to_string(), 1)])
    }

    /// A wait for runner units that ends only when told to leave.
    fn waits_until_told(leave: &dyn Fn() -> bool) -> Result<&'static str, Cancelled> {
        while !leave() {
            std::thread::yield_now();
        }
        Err(Cancelled)
    }

    #[test]
    fn a_check_that_finds_a_node_with_room_while_it_waits_takes_the_nodes_unit() {
        let room = Cell::new(false);
        let waits = Cell::new(0);
        let got = pool_or_node(
            &|| room.get().then(node_unit),
            Duration::ZERO,
            |leave| {
                waits.set(waits.get() + 1);
                // The node frees up while the check waits for a runner.
                let seen = Cell::new(0);
                let wrapped = || {
                    seen.set(seen.get() + 1);
                    if seen.get() == 3 {
                        room.set(true);
                    }
                    leave()
                };
                waits_until_told(&wrapped)
            },
            |units| {
                assert_eq!(units, node_unit());
                Ok("node")
            },
        );
        assert_eq!(got, Ok("node"));
        assert_eq!(waits.get(), 1);
    }

    #[test]
    fn a_runner_grant_is_kept_and_the_node_is_never_asked_for() {
        let got = pool_or_node(
            &|| panic!("a granted check looks at no node"),
            Duration::ZERO,
            |_| Ok("runner"),
            |_| panic!("no node unit is taken"),
        );
        assert_eq!(got, Ok("runner"));
    }

    #[test]
    fn a_node_unit_someone_else_took_first_sends_the_check_back_to_wait_for_a_runner() {
        let waits = Cell::new(0);
        let tries = Cell::new(0);
        let got = pool_or_node(
            &|| Some(node_unit()),
            Duration::ZERO,
            |leave| {
                waits.set(waits.get() + 1);
                if waits.get() == 1 {
                    waits_until_told(leave)
                } else {
                    Ok("runner")
                }
            },
            |_| {
                tries.set(tries.get() + 1);
                Err(Cancelled)
            },
        );
        assert_eq!(got, Ok("runner"));
        assert_eq!((waits.get(), tries.get()), (2, 1));
    }

    #[test]
    fn a_wait_that_ends_for_another_reason_is_the_runs_end_not_a_move() {
        let got: Result<&str, Cancelled> = pool_or_node(
            &|| None,
            Duration::ZERO,
            |_| Err(Cancelled),
            |_| panic!("no node had room"),
        );
        assert_eq!(got, Err(Cancelled));
    }
}

#[cfg(test)]
mod superseded_check_tests {
    use super::*;

    #[test]
    fn a_newer_call_supersedes_the_older_one_and_names_it() {
        let calls = Arc::new(Calls::default());
        let (first, older) = calls.begin("full".into());
        assert!(older.is_empty());
        assert!(superseded_now().is_none());
        // The second call begins on another thread, as an agent's second tool call would.
        let c2 = calls.clone();
        let older2 = std::thread::spawn(move || {
            let (_g, older) = c2.begin("tests: a".into());
            older
        })
        .join()
        .unwrap();
        assert_eq!(older2, vec!["full".to_string()]);
        // Back on the first call's thread: it was replaced.
        assert!(superseded_now().is_some());
        drop(first);
        assert!(superseded_now().is_none());
    }

    #[test]
    fn a_finished_call_is_not_superseded_by_the_next() {
        let calls = Arc::new(Calls::default());
        drop(calls.begin("full".into()).0);
        let (_g, older) = calls.begin("changed packages".into());
        assert!(older.is_empty());
        assert!(superseded_now().is_none());
    }

    #[test]
    fn runner_time_is_summed_by_suite_and_kept() {
        let dir = std::env::temp_dir().join(format!("mason-rt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let calls = Calls::at(&dir, 7);
        calls.add_used("cargo-workspace", 90_000);
        calls.add_used("exit-scripts", 30_000);
        calls.add_used("cargo-workspace", 30_000);
        assert_eq!(calls.used_total(), 150_000);
        let again = Calls::at(&dir, 7);
        assert_eq!(again.used_total(), 150_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_reply_lines_give_minutes_and_the_cancelled() {
        let mut round = std::collections::BTreeMap::new();
        round.insert("cargo-workspace".to_string(), 120_000);
        round.insert("exit-scripts".to_string(), 60_000);
        let line = runner_line(60_000, &round);
        assert!(line.contains("this check 1.0 min"), "{line}");
        assert!(line.contains("this round 3.0 min"), "{line}");
        assert!(
            line.contains("cargo-workspace 2.0 min, exit-scripts 1.0 min"),
            "{line}"
        );
        assert!(cancelled_line(&[], &[]).is_none());
        let said = cancelled_line(
            &["full".to_string()],
            &["t1r2-check-cargo-workspace0".to_string()],
        )
        .unwrap();
        assert!(
            said.contains("full") && said.contains("t1r2-check-cargo-workspace0"),
            "{said}"
        );
    }
}

#[cfg(test)]
mod check_view_tests {
    use super::*;

    fn dev() -> DevSuites {
        let mut step =
            mason_definition::Step::new("test", StepType::Test, mason_core::State::Testing);
        step.suites = vec!["full".into()];
        DevSuites {
            step,
            base_ref: "origin/develop".into(),
        }
    }

    fn def(kinds: &[(&str, Option<&str>)]) -> mason_definition::Definition {
        let mut d = mason_definition::Definition::empty();
        for (n, k) in kinds {
            let mut s = mason_testing::Suite::new(n, "true", mason_testing::ParserKind::Tap);
            s.check = k.map(String::from);
            d.testing.suites.push(s);
        }
        d
    }

    #[test]
    fn a_kind_runs_only_the_suites_that_name_it() {
        let d = def(&[("full", None), ("b", Some("build")), ("u", Some("unit"))]);
        let (_, v) = check_view(&d, &dev(), "build").unwrap();
        assert_eq!(v.step.suites, vec!["b".to_string()]);
        let (_, v) = check_view(&d, &dev(), "unit").unwrap();
        assert_eq!(v.step.suites, vec!["u".to_string()]);
    }

    #[test]
    fn a_project_with_no_mapping_has_no_such_check() {
        let d = def(&[("full", None)]);
        assert!(check_view(&d, &dev(), "build").is_none());
        assert!(check_view(&d, &dev(), "unit").is_none());
    }
}

/// The unit of `agent-script` a script run holds (`[resource.agent-script]`, one by default).
pub(crate) fn script_slot(c: &Ctx) -> Result<crate::sched::Lease, crate::sched::Cancelled> {
    let slot = crate::agentscript::SLOT;
    c.d.broker
        .declare(slot, c.def.resources.get(slot).copied().unwrap_or(1));
    let task = c.d.world().ok().and_then(|w| w.tasks.get(&c.task).cloned());
    let task = task.ok_or(crate::sched::Cancelled)?;
    let uses = std::collections::BTreeMap::from([(slot.to_string(), 1)]);
    c.d.broker.acquire(
        c.task,
        &format!("#{} script", c.task.0),
        c.d.rank_for(&task, &c.def, &c.step.name),
        crate::sched::needs_of(&uses, None),
        &|| still_open(c),
        &mut |_why| {},
    )
}

/// What this step run may run with `run_script`.
pub(crate) fn script_request(c: &Ctx) -> crate::agentscript::Request {
    crate::agentscript::Request {
        d: c.d.clone(),
        project: c.project.clone(),
        scripts: c.def.agent_scripts.clone(),
        task: c.task.0,
        run: c.run.0,
        trust: c.trust,
        wt: c.wt.clone(),
    }
}

/// What this step run may start with `run_workflow`.
pub(crate) fn workflow_request(c: &Ctx) -> crate::agentrun::Request {
    crate::agentrun::Request {
        d: c.d.clone(),
        project: c.project.clone(),
        listed: c.def.agent_runs.clone(),
        task: c.task.0,
        run: c.run.0,
        trust: c.trust,
        wt: c.wt.clone(),
    }
}

/// Acknowledgements of one question allowed after the owner's answer; the next one holds the task.
const MAX_ACKS: u32 = 1;

fn dir_feedback(c: &Ctx, task: TaskId) -> String {
    std::fs::read_to_string(c.d.cfg.task_dir(task.0).join("feedback.txt")).unwrap_or_default()
}

/// Did the trust reviewer approve the diff of this task's branch (#2940)?
fn reviewer_approved_head(c: &Ctx) -> bool {
    c.project.self_cfg.as_ref().is_some()
        && git::rev_parse(&c.project.path, &c.branch)
            .ok()
            .and_then(|head| {
                crate::selfguard::submission_hash(
                    &c.project.path,
                    &c.project.base_ref(),
                    &c.project.base,
                    &head,
                )
                .ok()
            })
            .is_some_and(|hash| crate::selfguard::reviewer_approved(&c.d, c.task, &hash))
}

/// What the trust reviewer objected to at this step's last submission, if it did.
fn reviewer_objection(c: &Ctx) -> Option<String> {
    let dir = c.task_dir();
    let mut found = None;
    for r in (1..=c.run.0).rev().take(50) {
        let f = dir.join(format!("weakening-note-r{r}.review"));
        if let Ok(t) = std::fs::read_to_string(&f) {
            found = Some(t.trim().to_string());
            break;
        }
    }
    found.filter(|t| !t.is_empty())
}

/// For a `weakening` question of a self-hosting project: `Some(why)` when no owner waiver covers
/// the branch's current head and diff hash (the earlier answer can no longer take effect),
/// naming the waived diff and what was added since. `None` when a waiver covers it, or the
/// project has no weakening rules (then nothing is waived and the earlier answer stands).
fn stale_weakening_why(c: &Ctx) -> Option<String> {
    c.project.self_cfg.as_ref()?;
    let head = git::rev_parse(&c.project.path, &c.branch).ok()?;
    let hash = crate::selfguard::submission_hash(
        &c.project.path,
        &c.project.base_ref(),
        &c.project.base,
        &head,
    )
    .ok()?;
    if crate::selfguard::waiver_covers_at(&c.d, c.task, &head, &hash) {
        return None;
    }
    if let Ok((found, _)) = crate::selfguard::submission_scan(
        &c.project.path,
        &c.project.base_ref(),
        &c.project.base,
        &head,
    ) {
        if crate::selfguard::waiver_covers_findings(&c.d, c.task, &found) {
            return None;
        }
    }
    let hold =
        c.d.store
            .hold(c.task.0)
            .ok()
            .flatten()
            .filter(|h| h.approved_by.is_some());
    Some(match hold {
        Some(h) => {
            let count = |extra: &[&str]| -> u64 {
                let range = format!("{}..{}", h.head, head);
                let mut a = vec!["rev-list", "--count"];
                a.extend_from_slice(extra);
                a.push(&range);
                git::run(&c.project.path, &a)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0)
            };
            let (all, merges) = (count(&[]), count(&["--merges"]));
            format!(
                "Your earlier waiver was for diff {} and the branch has changed since ({all} commits added, {merges} of them merges from the base), so it no longer covers the diff. The new diff {hash} needs a new waiver.",
                h.diff_hash
            )
        }
        None => format!("No waiver covers the branch's current diff {hash}, so the earlier answer cannot take effect. It needs a waiver."),
    })
}

/// The card for a question the agent keeps asking after the owner answered it.
fn reasked_card(
    card: &mason_adapter_api::card::Card,
    prev: &str,
    feedback: &str,
) -> mason_adapter_api::card::Card {
    use mason_adapter_api::card::{Card, CardOption, Origin};
    let answer = crate::attention::strip_ack(prev);
    let short = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let evidence: Vec<String> = feedback
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(8)
        .map(|l| short(l, 200))
        .collect();
    let option = |label: &str, recommended| CardOption {
        label: label.into(),
        recommended,
        ..Default::default()
    };
    Card {
        ask: short(
            &format!(
                "The agent asked '{}' again after your answer '{}'; the answer did not unblock it. What now?",
                short(&card.ask, 120),
                short(answer, 120)
            ),
            200,
        ),
        why: "The agent was sent your answer twice and asked again; the task stops here instead of looping.".into(),
        options: vec![
            option("Answer differently, saying what the agent must do", true),
            option("Let the agent try again with your answer", false),
        ],
        evidence,
        links: vec![],
        key: "reasked".into(),
        origin: Origin::Agent,
        problems: vec![],
        multi_select: false,
    }
}

/// An agent that asks to go back to exploring because a task of the same project has not landed
/// yet: the task waits behind it instead (#2672). True when the hold was emitted.
fn hold_behind_named(c: &Ctx, task: TaskId, reason: &str) -> bool {
    let Ok(w) = c.d.world() else { return false };
    let Some(t) = w.tasks.get(&task) else {
        return false;
    };
    let mut ids = crate::afterhint::after_ids(reason);
    for n in crate::afterhint::body_hint(&t.body) {
        if reason.contains(&n.to_string()) && !ids.contains(&n) {
            ids.push(n);
        }
    }
    let skip: Vec<TaskId> = std::iter::once(task)
        .chain(t.blockers.iter().copied())
        .collect();
    let Some(blocker) = crate::afterhint::unlanded(&w, t.project, &ids, &skip)
        .first()
        .copied()
    else {
        return false;
    };
    drop(w);
    c.emit(EventKind::HeldBehind {
        task,
        blocker,
        reason: reason.to_string(),
    })
}

#[cfg(test)]
mod session_agent_tests {
    use super::*;

    fn project(account: &str) -> crate::config::ProjectCfg {
        let mut p = crate::config::parse_project(
            "p",
            "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\nladder=[\"a\",\"b\"]\n\
             agents=[\"claude\",\"codex\"]\nagents_ack=[\"codex-without-guard-hook\"]\n",
        )
        .unwrap();
        p.account = account.into();
        p
    }

    fn accounts() -> Vec<crate::providers::Account> {
        crate::providers::parse_providers(
            "[provider.cl]\nadapter = \"claude\"\nbilling = \"free\"\n\
             [provider.cx]\nadapter = \"codex\"\nbilling = \"free\"\n",
        )
        .unwrap()
    }

    #[test]
    fn a_codex_routed_task_gets_codex_models_and_an_empty_ladder() {
        let acc = accounts();
        let dir = std::env::temp_dir();
        let (agent, eff) = session_agent_in(acc.iter(), &dir, &project("cx"));
        assert_eq!(agent.provider, Provider::Codex);
        assert!(agent.ladder.is_empty());
        let p = project("cx");
        for text in [
            crate::diagnose::session_spec("t", &dir, &p, &eff, agent.provider).0,
            crate::diagnose::repeat_session_spec("t", &dir, &p, &eff, agent.provider).0,
        ] {
            let m = text.model.unwrap_or_default();
            assert!(!m.contains("opus") && !m.contains("sonnet"), "{m}");
        }
        let deep = eff.mapping.entry(
            mason_definition::tiers::Tier::Deep,
            mason_definition::tiers::Level::default(),
        );
        assert!(!deep.model.unwrap_or_default().contains("opus"));
    }

    #[test]
    fn a_task_on_the_preferred_provider_keeps_the_projects_ladder() {
        let acc = accounts();
        let (agent, _) = session_agent_in(acc.iter(), &std::env::temp_dir(), &project("cl"));
        assert_eq!(agent.provider, Provider::Claude);
        assert_eq!(agent.ladder, vec!["a".to_string(), "b".to_string()]);
        // An account that is not registered falls back to the project's own adapter.
        let (agent, _) = session_agent_in(acc.iter(), &std::env::temp_dir(), &project("zz"));
        assert_eq!(agent.provider, Provider::Claude);
        assert_eq!(agent.ladder.len(), 2);
    }
}

#[cfg(test)]
mod panic_guard_tests {
    use super::*;

    #[test]
    fn a_panic_in_a_credited_wait_ends_its_ticker_and_reaches_the_caller() {
        let extra = mason_adapter_api::DeadlineExtra::default();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            credit_wait(&extra, Duration::from_millis(10), || -> () {
                panic!("injected panic in a wait")
            })
        }));
        // Reaching this line is the point: the scope joined its ticker.
        assert!(r.is_err());
    }

    #[test]
    fn set_on_drop_sets_its_flag_when_the_body_unwinds() {
        let flag = std::sync::atomic::AtomicBool::new(false);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = SetOnDrop(&flag);
            panic!("injected panic");
        }));
        assert!(r.is_err());
        assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    }
}
