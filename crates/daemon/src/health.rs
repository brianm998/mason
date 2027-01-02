// SPDX-License-Identifier: GPL-3.0-or-later

//! Pipeline self-correction (s432, decision 0425): a scheduled health check, and a health
//! session that proposes or makes fixes.
//!
//! **The check.** Facts are gathered here, off the broker's mutex (the world, the published wait
//! snapshot, the store, the process table and one timed file create), and judged by the pure
//! `mason_core::health::judge`. It runs on its own loop every `[health] interval_m` minutes
//! (default 30; 0: off) and on demand (`mason health`). Every check is stored.
//!
//! **The session.** A finding not handled within the cooldown starts one owner session of kind
//! `health`, with no task, in a read-only checkout of MASON's own project at its base. At most
//! one at a time; never while the provider account is held for usage. It ends with
//! `submit_health`: `false_alarm`, `acted` (only [`HEALTH_ACTIONS`](mason_adapter_api::contract::HEALTH_ACTIONS),
//! each logged as an intervention), `proposed` (one proposal per solution through
//! `proposals::file`), `needs_owner` or `direct_fix`. A session never waits for the owner
//! (decision 4806): a decision is filed as an ordinary card on a proposed task ([`file_card`])
//! and the session ends.
//!
//! **The direct fix** is for one case: nothing can land for MASON's own project. The daemon
//! decides that itself (`mason_core::health::cannot_land`). The session then gets a writable
//! worktree on `claude/health-<id>`; a change to a protected path waits for the owner as
//! always, and the daemon pushes nothing and lands nothing by a side road: the finished branch
//! is handed to the owner with such a card.

use crate::attention::What;
use crate::contract_token::ServeSession;
use crate::cpu::CpuSource;
use crate::daemon::{now_ms, Daemon};
use crate::downtime::{age_up, down_within, Entry};
use mason_adapter_api::contract::HEALTH_ACTIONS;
use mason_adapter_api::{AgentEvent, SessionSpec, StepKind};
use mason_adapters::runner::{RunnerConfig, StepEnd, StepRunner};
use mason_core::health::{self, Facts, FailedFact, Finding, Limits, TaskFact};
use mason_core::*;
use mason_store::PauseRow;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// The session kind.
pub const KIND: &str = "health";
/// Who the interventions of a health session are recorded under.
pub const WHO: &str = "health";
const DAY_MS: u64 = 86_400_000;
/// A batch that changed phase or reported a run within this long is still moving.
const BATCH_MOVING_MS: u64 = 60 * 60_000;

/// How long the unfinished batch that lists land step `t` has been quiet: since its last phase
/// row or its runs' last report. `None` when no such batch exists.
fn batch_quiet_ms(d: &Daemon, t: &Task, downs: &[Entry], now: u64) -> Option<u64> {
    let p = d.project(t.project)?;
    let b = d
        .store
        .batches(Some(p.id.as_str()), 50)
        .unwrap_or_default()
        .into_iter()
        .find(|b| {
            b.finished_at.is_none() && b.tasks.split(',').any(|x| x.trim().parse() == Ok(t.id.0))
        })?;
    Some(quiet_of(d, p.id.as_str(), &b, downs, now))
}

/// Since batch `b` last progressed or changed phase.
fn quiet_of(
    d: &Daemon,
    project: &str,
    b: &mason_store::BatchRow,
    downs: &[Entry],
    now: u64,
) -> u64 {
    let entered = d
        .store
        .batch_phase_rows(b.id)
        .unwrap_or_default()
        .last()
        .map_or(b.at, |r| r.at);
    let members: Vec<u64> = b
        .tasks
        .split(',')
        .filter_map(|x| x.trim().parse().ok())
        .collect();
    let live = crate::batch_progress::collect(d, project, b.id, &members, entered, &[]);
    age_up(downs, live.last_progress_ms.max(entered), now)
}

/// The unfinished batches of each project with a landing task, each with those tasks
/// (`landing` is (project, task)).
fn open_batches(
    d: &Daemon,
    landing: &[(String, u64)],
    downs: &[Entry],
    now: u64,
) -> Vec<health::OpenBatchFact> {
    let projects: std::collections::BTreeSet<&str> =
        landing.iter().map(|(p, _)| p.as_str()).collect();
    let mut out = Vec::new();
    for project in projects {
        let tasks: Vec<u64> = landing
            .iter()
            .filter(|(p, _)| p == project)
            .map(|(_, id)| *id)
            .collect();
        for b in d.store.batches(Some(project), 50).unwrap_or_default() {
            if b.finished_at.is_none() {
                out.push(health::OpenBatchFact {
                    batch: b.id,
                    quiet_ms: quiet_of(d, project, &b, downs, now),
                    tasks: tasks.clone(),
                });
            }
        }
    }
    out
}

/// Silence of a land step: its own, or the batch's when that is shorter.
fn batch_silence(quiet: Option<u64>, own: u64) -> u64 {
    quiet.map_or(own, |q| q.min(own))
}

fn batch_moving(quiet: Option<u64>) -> bool {
    quiet.is_some_and(|q| q < BATCH_MOVING_MS)
}

// ---- facts -----------------------------------------------------------------------------------

/// Whether every holder in `ids` is alive and has held for less than its measured time. False
/// for no holders, and for one whose process or measured time MASON does not know.
fn live_in_time(slots: &[crate::sched::SlotHolding], ids: &[u64]) -> bool {
    !ids.is_empty()
        && ids.iter().all(|id| {
            slots.iter().any(|h| {
                h.id == *id
                    && h.expected_ms.is_some_and(|e| h.held_ms < e)
                    && (h.daemon_held
                        || (h.pid != 0 && mason_step_host::registry::pid_alive(h.pid)))
            })
        })
}

/// One timed file create in the data directory, in milliseconds: a disk that stalls shows here.
fn disk_probe_ms(d: &Daemon) -> u64 {
    let f = d
        .cfg
        .data_dir
        .join(format!(".mason-health-probe-{}", std::process::id()));
    d.mark_work("disk-probe");
    let t = std::time::Instant::now();
    if std::fs::write(&f, b"x").is_ok() {
        let _ = std::fs::remove_file(&f);
    }
    t.elapsed().as_millis() as u64
}

/// A failure's signature: its first line without digits, hashes and paths' noise.
pub fn signature(failure: &str) -> String {
    let line = failure.lines().next().unwrap_or("").to_lowercase();
    let s: String = mask_hashes(&line)
        .chars()
        .map(|c| if c.is_ascii_digit() { '#' } else { c })
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.chars().take(80).collect()
}

/// `line` with every run of 7 or more hex characters that holds a digit (a commit hash) put as
/// one `#`: a retried landing pushes a new merge commit, and the same failure must keep its
/// signature (s2278).
fn mask_hashes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.len() >= 7 && run.chars().any(|c| c.is_ascii_digit()) {
            out.push('#');
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in line.chars() {
        if c.is_ascii_hexdigit() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// How long a step has been silent. The daemon's own idle note is never life. With a job, an
/// answered poll counts (`alive_ms`); with none, only a real change does, so a host that answers
/// but runs nothing is not kept looking alive. Time masond was down is not silence.
pub(crate) fn silence_ms(
    progress: &[mason_core::progress::Progress],
    running: bool,
    in_state_ms: u64,
    downs: &[Entry],
    now: u64,
) -> u64 {
    crate::never_polled::life_ms(progress, running).map_or(in_state_ms, |at| age_up(downs, at, now))
}

#[cfg(test)]
mod silence_tests {
    use super::*;

    fn rec(message: &str, updated: u64, checked: u64) -> mason_core::progress::Progress {
        mason_core::progress::Progress {
            message: message.into(),
            updated_at_ms: updated,
            checked_at_ms: checked,
            ..Default::default()
        }
    }

    #[test]
    fn silence_ignores_the_idle_note() {
        let p = [rec(
            "no job running for test; step open 5 min",
            999_000,
            999_000,
        )];
        assert_eq!(silence_ms(&p, false, 50_000, &[], 1_000_000), 50_000);
    }

    #[test]
    fn silence_ignores_poll_heartbeat_without_a_job() {
        let p = [rec("compiling", 400_000, 940_000)];
        assert_eq!(silence_ms(&p, false, 9_999_999, &[], 1_000_000), 600_000);
    }

    #[test]
    fn silence_with_a_job_uses_the_poll() {
        let p = [rec("compiling", 400_000, 940_000)];
        assert_eq!(silence_ms(&p, true, 9_999_999, &[], 1_000_000), 60_000);
    }

    #[test]
    fn silence_counts_real_progress_without_a_job() {
        let p = [
            rec("no job running for test; step open 5 min", 990_000, 990_000),
            rec("real", 900_000, 900_000),
        ];
        assert_eq!(silence_ms(&p, false, 9_999_999, &[], 1_000_000), 100_000);
    }
}

#[cfg(test)]
mod signature_tests {
    use super::*;

    #[test]
    fn a_commit_hash_does_not_change_a_failures_signature() {
        let a = signature("git push origin ab3d516306384eb8c609f4036d540c2956b5d415:refs/heads/main failed (Some(1))");
        let b = signature("git push origin 0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f:refs/heads/main failed (Some(1))");
        assert_eq!(a, b);
        assert_eq!(
            signature("job deadbeef never got a runner"),
            "job deadbeef never got a runner"
        );
        assert_ne!(signature("push failed"), signature("fetch failed"));
    }
}

/// The CPU percentage and where it came from: the configured source, else the
/// test config `cpu_file`, else the load average.
fn load_reading(
    cpu: Option<&dyn CpuSource>,
    cpu_file: Option<std::path::PathBuf>,
) -> (Option<u32>, Option<&'static str>) {
    match (cpu, cpu_file) {
        (Some(c), _) => {
            let (p, s) = c.reading();
            (p, Some(s))
        }
        (None, Some(f)) => {
            let p = crate::cpu::FileCpu(f).busy_pct();
            (p, p.map(|_| "file"))
        }
        (None, None) => {
            let p = crate::cpu::read_loadavg();
            (p, p.map(|_| "loadavg"))
        }
    }
}

/// A batch CI's progress time, only when it started at or after the landing state was entered
/// (a CI from an earlier round is not this landing's).
pub fn ci_progress_since(c: &crate::batch_ci::CiNow, entered_ms: u64) -> u64 {
    if c.started_ms >= entered_ms {
        c.progress_ms
    } else {
        0
    }
}

/// When the last pause that held `project`'s landing ended: the newest of the expired rows
/// and of the lifted pauses the store noted, global ones included.
fn landing_pause_end(d: &Daemon, expired: &[PauseRow], project: &str) -> Option<u64> {
    let expired_end = expired
        .iter()
        .filter(|p| {
            crate::attention::paused_in(std::slice::from_ref(*p), project, What::Landing).is_some()
        })
        .map(|p| p.expires_at);
    let lifted_end = ["", project]
        .into_iter()
        .filter_map(|p| d.store.landing_pause_ended(p).ok());
    expired_end.chain(lifted_end).max().filter(|end| *end > 0)
}

/// The approval a step parked for a gated diff waits for (selfguard `wait_for_owner`): a test
/// step before its tests, or a landing.
fn hold_text(state: State, head: &str, reasons: &str) -> Option<String> {
    let before = match state {
        State::Testing => " before its tests",
        State::Landing => "",
        _ => return None,
    };
    let head = mason_core::full_test::short(head);
    Some(format!("{head}{before}: {reasons}"))
}

#[cfg(test)]
mod hold_text_tests {
    use super::*;

    #[test]
    fn only_a_test_or_land_step_names_its_approval() {
        let text = |s| hold_text(s, "303921c98a0f", "touches .mason");
        assert_eq!(
            text(State::Testing).as_deref(),
            Some("303921c98a before its tests: touches .mason")
        );
        assert_eq!(
            text(State::Landing).as_deref(),
            Some("303921c98a: touches .mason")
        );
        assert_eq!(text(State::Developing), None);
    }
}

/// A land batch in `verifying` or `red` is running its suites (same phases as the monitor's
/// batch phase); its step host is silent for long by design.
fn suites_running(state: State, phase: &str) -> bool {
    state == State::Landing && matches!(phase, "verifying" | "red")
}

#[cfg(test)]
mod suites_running_tests {
    use super::*;

    #[test]
    fn only_a_landing_in_verifying_or_red_runs_suites() {
        assert!(suites_running(State::Landing, "verifying"));
        assert!(suites_running(State::Landing, "red"));
        for p in ["merged", "promoting", "forming"] {
            assert!(!suites_running(State::Landing, p));
        }
        assert!(!suites_running(State::Testing, "verifying"));
    }
}

#[cfg(test)]
mod ci_progress_tests {
    use super::*;

    #[test]
    fn only_a_ci_started_in_this_landing_state_counts() {
        let c = crate::batch_ci::CiNow {
            started_ms: 5_000,
            progress_ms: 900,
            ..Default::default()
        };
        assert_eq!(ci_progress_since(&c, 5_000), 900);
        assert_eq!(ci_progress_since(&c, 4_000), 900);
        assert_eq!(ci_progress_since(&c, 5_001), 0);
    }
}

/// Everything the judgement needs. Takes no broker lock: the wait reasons are the published
/// snapshot.
pub fn gather(d: &Arc<Daemon>, now: u64) -> Facts {
    let mut x = Facts {
        cpu_gate_held_ms: d.broker.cpu_gate_held_ms(),
        ..Default::default()
    };
    let Ok(w) = d.world() else { return x };
    let ix = crate::views::RunIndex::of_world(&w);
    let waits = d.broker.waits_snapshot();
    let holders = d.broker.waits_holders();
    let run_waits = d.broker.run_waits_snapshot();
    let slots = d.broker.slot_view(now).0;
    x.slot_holders = d
        .broker
        .non_task_holds(now)
        .into_iter()
        .map(|h| health::SlotHolder {
            label: h.label,
            pid: h.pid,
            held_ms: h.held_ms,
            units: h.units.into_iter().collect(),
        })
        .collect();
    let diagnoses = d.store.diagnoses(None).unwrap_or_default();
    // Every pause row, expired ones too, read once per pass.
    let pauses = d.store.pauses(0).unwrap_or_default();
    let (live_pauses, expired_pauses): (Vec<_>, Vec<_>) =
        pauses.into_iter().partition(|p| p.expires_at > now);
    let self_pid = crate::proposals::self_project(d).map(|(p, _)| p);
    // Every age below that a stuck rule judges leaves out the time masond was down.
    let downs = crate::downtime::entries(&d.cfg.data_dir);
    let mut landing_ids: Vec<(String, u64)> = Vec::new();
    let mut landing_failed = 0;
    let mut landed = 0;
    // The wait events since the oldest running step entered its state, for `capacity_wait_ms`.
    let wait_events = w
        .tasks
        .values()
        .filter(|t| t.state.is_step())
        .map(|t| t.state_entered_at.0)
        .min()
        .map_or_else(Vec::new, |from| {
            d.store.wait_events_since(from).unwrap_or_default()
        });
    for t in w.tasks.values() {
        // Waiting for the project's agent CLI: its own notice says so (s1287), and no session
        // could look into it.
        if crate::agentbin::is_waiting(d, t) {
            continue;
        }
        // Held from landing by the owner (task 4179): neither stuck nor slow.
        // A step held for the owner's session in an app is not stuck either (task 4274).
        if w.waits.get(&t.id).is_some_and(|x| {
            [
                crate::landing_hold::CLASS,
                crate::usersession::APP_HOLD_CLASS,
            ]
            .contains(&x.class_name().as_ref())
        }) {
            continue;
        }
        let in_state = age_up(&downs, t.state_entered_at.0, now);
        // "In the last day" is a span of the calendar, downtime included.
        let entered_ago = now.saturating_sub(t.state_entered_at.0);
        let last_start = ix.last_start_of(t.id);
        let wait = waits.get(&t.id).cloned();
        let hf = holders
            .get(&t.id)
            .and_then(|(since, depth, position, check, ids)| {
                health::holder_fact(since, now, *depth, *position, *check).map(|mut h| {
                    h.live_in_time = live_in_time(&slots, ids);
                    h
                })
            });
        let since_run = age_up(&downs, t.state_entered_at.0.max(last_start), now);
        // A wait beside the step's own lease (a base check's slot) is not in the broker's task
        // snapshot: the task's open wait holds it. Its age leaves out downtime, as every age does.
        let beside = (wait.is_none() && t.state.is_step())
            .then(|| w.waits.get(&t.id))
            .flatten()
            .filter(|x| health::is_capacity_wait(&x.on, x.class.as_deref()))
            .map(|x| (x.on.clone(), age_up(&downs, x.since.0, now)));
        // Its agent's own `mason run` in the queue (decision 4019): the task's wait too.
        let run_wait = (wait.is_none() && t.state.is_step())
            .then(|| run_waits.get(&t.id))
            .flatten()
            .map(|(on, since)| (on.clone(), age_up(&downs, *since, now)));
        if run_wait.is_some() {
            x.run_waits.push(t.id.0);
        }
        let beside = run_wait.or(beside);
        match t.state {
            State::Queued => {
                // An owner-action task waits on the owner, not on a slot: it is never "queued, nothing started".
                if t.blockers.is_empty()
                    && !t.paused
                    && wait.is_none()
                    && !w.owner_actions.contains_key(&t.id)
                {
                    x.queued += 1;
                    x.queued_oldest_ms = x.queued_oldest_ms.max(in_state);
                }
            }
            State::Landed if Some(t.project) == self_pid => {
                if entered_ago < DAY_MS {
                    landed += 1;
                }
            }
            State::Failed => {
                let class_code = t.failure_class == Some(FailClass::Code);
                let wants = class_code && d.project(t.project).is_some_and(|p| p.diagnose);
                let failure = t.failure.clone().unwrap_or_default();
                if Some(t.project) == self_pid
                    && entered_ago < DAY_MS
                    && failure.to_lowercase().contains("land")
                {
                    landing_failed += 1;
                }
                x.failed.push(FailedFact {
                    task: t.id.0,
                    signature: signature(&failure),
                    failed_ms: in_state,
                    // A recovery row that says why it waited (or what it decided) is an agent's
                    // answer: not "undiagnosed".
                    undiagnosed: wants
                        && !diagnoses
                            .iter()
                            .any(|r| r.task == t.id.0 && r.failed_at == t.state_entered_at.0)
                        && !crate::recovery::explained(d, t.id.0, t.state_entered_at.0),
                    handed_off_ms: crate::fallback::handed_off_since(
                        d,
                        t.id.0,
                        t.state_entered_at.0,
                    )
                    .map_or(0, |at| now.saturating_sub(at)),
                });
            }
            _ => {}
        }
        if t.state.is_step() {
            if t.state == State::Landing {
                if let Some(p) = d.project(t.project) {
                    landing_ids.push((p.id.to_string(), t.id.0));
                }
            }
            let running = d.has_job_for_task(t.id);
            if running {
                x.running += 1;
            }
            let silent = silence_ms(&d.progress_of_task(t.id), running, in_state, &downs, now);
            // A wait on a live GitHub run posts no progress.
            let silent =
                crate::remote_runs::remote_quiet_ms(&d.cfg.hosts_dir(), t.id.0, silent, now);
            // A host queued for a lease is judged by overloaded:slots and
            // stuck:wait:N, not as silent.
            let batch_quiet = (t.state == State::Landing)
                .then(|| batch_quiet_ms(d, t, &downs, now))
                .flatten();
            // Parked for the owner's approval of a workflow edit: in the broker's line or in
            // the task's activity.
            let workflow_approval = wait
                .as_deref()
                .and_then(health::workflow_approval_wait)
                .or_else(|| match &t.activity {
                    Activity::Waiting(WaitReason::On(on)) => health::workflow_approval_wait(on),
                    _ => None,
                });
            if running
                && silent > 0
                && wait.is_none()
                && beside.is_none()
                && !batch_moving(batch_quiet)
            {
                x.silent_hosts
                    .push((t.id.0, batch_silence(batch_quiet, silent)));
                let restarts = crate::never_polled::silent_restarts(d, t.id.0, now);
                if restarts > 0 {
                    x.silent_restarts.push((t.id.0, restarts as u64));
                }
            }
            // Held for the owner's approval: the same test as views.rs `pending_hold`.
            let pending = d
                .store
                .hold(t.id.0)
                .ok()
                .flatten()
                .filter(|h| h.approved_by.is_none());
            let held = pending.is_some();
            let hold_on = pending.and_then(|h| hold_text(t.state, &h.head, &h.reasons));
            let runs = d.store.check_runs(t.id.0).unwrap_or_default();
            let attempt = w
                .step_runs
                .values()
                .filter(|r| r.task == t.id)
                .max_by_key(|r| (r.started_at.0, r.id.0))
                .map_or(0, |r| r.attempt);
            x.rounds.push(health::RoundFact {
                task: t.id.0,
                rounds: runs.len() as u32,
                attempt,
                last_checks: runs
                    .iter()
                    .rev()
                    .take(3)
                    .rev()
                    .map(|(_, green, tests)| {
                        if *green {
                            "green".to_string()
                        } else {
                            format!("red ({} failing)", tests.len())
                        }
                    })
                    .collect(),
                remote: crate::remote_runs::open_of(&d.cfg.hosts_dir(), t.id.0, now),
                stale_polls: crate::remote_runs::polled_stale_of(&d.cfg.hosts_dir(), t.id.0, now)
                    .into_iter()
                    .map(|(id, _, age)| (id, age))
                    .collect(),
                replaced_polls: crate::remote_runs::replaced_polls_of(
                    &d.cfg.hosts_dir(),
                    t.id.0,
                    now,
                ),
            });
            // A landing's CI time in which jobs completed; only a CI started in this landing
            // state counts.
            let ci_progress_ms = if t.state == State::Landing {
                crate::restartguard::batch_of(d, t)
                    .id
                    .and_then(|b| d.landing.ci.get(b))
                    .map_or(0, |c| ci_progress_since(&c, t.state_entered_at.0))
            } else {
                0
            };
            // Queued behind another batch, or held by a takeover drain or the network: it
            // posts no progress, and the landing findings judge the queue.
            let queued_to_land = t.state == State::Landing
                && (crate::restartguard::batch_of(d, t).id.is_none()
                    || d.landing.draining()
                    || d.landing.offline(t.project));
            let suites_running =
                suites_running(t.state, &crate::restartguard::batch_of(d, t).phase);
            let landing_of = (t.state == State::Landing)
                .then(|| d.project(t.project))
                .flatten();
            let paused = landing_of.as_ref().is_some_and(|p| {
                crate::attention::paused_in(&live_pauses, &p.id, What::Landing).is_some()
            });
            let pause_ended_ago_ms = landing_of
                .as_ref()
                .and_then(|p| landing_pause_end(d, &expired_pauses, &p.id))
                .map(|end| age_up(&downs, end, now));
            x.tasks.push(TaskFact {
                id: t.id.0,
                queued_to_land,
                queue_held: t.state == State::Landing
                    && (d.landing.draining() || d.landing.offline(t.project) || paused),
                pause_ended_ago_ms,
                suites_running,
                state: mason_store::state_name(t.state).to_string(),
                is_step: true,
                in_state_ms: in_state,
                typical_hi_ms: ix.typical_hi(t.project, &t.step),
                silent_ms: silent,
                waiting: wait.clone().map(|r| (r, since_run)).or(beside),
                holders: hf.clone(),
                held,
                pool_wait: crate::remote_runs::pool_waiting(&d.cfg.hosts_dir(), t.id.0),
                pool_only_wait: crate::remote_runs::pool_only_waiting(&d.cfg.hosts_dir(), t.id.0),
                grant_wait: d
                    .progress_of_task(t.id)
                    .iter()
                    .max_by_key(|p| p.updated_at_ms)
                    .is_some_and(|p| p.message.contains(crate::remote::GRANT_WAIT_MARK)),
                capacity_wait_ms: health::capacity_wait_ms(
                    &wait_events,
                    t.id,
                    &w.step_runs
                        .values()
                        .filter(|r| r.task == t.id)
                        .map(|r| r.started_at.0)
                        .collect::<Vec<_>>(),
                    t.state_entered_at.0,
                    now,
                    &|from, to| down_within(&downs, from, to),
                ),
                ci_progress_ms,
                provider_pause: match &t.activity {
                    Activity::Waiting(WaitReason::On(on))
                        if health::provider_pause_of(on).is_some() =>
                    {
                        Some(on.clone())
                    }
                    _ => None,
                },
                hold_on: hold_on.clone(),
                base_red: match &t.activity {
                    Activity::Waiting(WaitReason::On(on)) => health::base_red_wait(on),
                    _ => None,
                },
                never_starts: wait
                    .as_deref()
                    .filter(|w| w.contains("can never start here"))
                    .map(|w| w[w.find("can never start here").unwrap_or(0)..].to_string()),
                workflow_approval,
            });
        } else if t.state == State::Queued {
            if let Some(r) = wait.clone() {
                x.tasks.push(TaskFact {
                    id: t.id.0,
                    state: "queued".into(),
                    is_step: false,
                    in_state_ms: in_state,
                    typical_hi_ms: None,
                    silent_ms: in_state,
                    waiting: Some((r, in_state)),
                    holders: hf.clone(),
                    pool_wait: false,
                    pool_only_wait: false,
                    grant_wait: false,
                    capacity_wait_ms: 0,
                    held: false,
                    queued_to_land: false,
                    queue_held: false,
                    pause_ended_ago_ms: None,
                    suites_running: false,
                    ci_progress_ms: 0,
                    provider_pause: None,
                    hold_on: None,
                    base_red: None,
                    never_starts: None,
                    workflow_approval: None,
                });
            }
        }
        // An urgent task holding a GitHub pool unit: a full pool behind it is saturation (s2310).
        if t.priority == Priority::Urgent {
            if let Some(since) = crate::remote_runs::on_github_of(&d.cfg.hosts_dir(), t.id.0) {
                x.pool_urgent.push((t.id.0, now.saturating_sub(since)));
            }
        }
        // Only a task that could be in line: a finished one waits for nothing (s4967).
        let in_line = t.state == State::Queued || t.state.is_step();
        if let Some(r) = wait.filter(|_| in_line) {
            let ms = if t.state.is_step() {
                since_run
            } else {
                in_state
            };
            x.slot_waits.push((t.id.0, r, ms));
        }
    }
    x.open_batches = open_batches(d, &landing_ids, &downs, now);
    // Free slots: nothing that could start is waiting on a resource, and nothing runs.
    x.free_slots = x.running == 0 && waits.is_empty();
    x.paused = !live_pauses.is_empty();
    x.landing_failed = landing_failed;
    x.landed = landed;
    // Pending diagnoses that still need the owner.
    for r in diagnoses.iter().filter(|r| r.status == "pending") {
        let task_failed = w
            .tasks
            .get(&TaskId(r.task))
            .is_some_and(|t| t.state == State::Failed);
        if task_failed {
            x.pending_diagnoses
                .push((r.id, r.task, now.saturating_sub(r.at_ms)));
            if let Some((c, _)) = crate::diagnose::row_card(r) {
                x.pending_diagnosis_asks
                    .push((r.id, crate::owner_wait::step_text(&c)));
            }
        }
    }
    for f in d.store.freezes().unwrap_or_default() {
        x.red.push((
            format!("landing:{}", f.project),
            now.saturating_sub(f.since),
        ));
        x.freezes.push(mason_core::health::FreezeFact {
            tasks: landing_ids
                .iter()
                .filter(|(p, _)| *p == f.project)
                .map(|(_, id)| *id)
                .collect(),
            project: f.project.clone(),
            reason: f.reason.clone(),
            fix_task: f.fix_task,
            since_ms: f.since,
        });
    }
    // Overload.
    x.load_assumed = d
        .cfg
        .cpu
        .as_ref()
        .is_some_and(|c| c.source() == "assumed-busy");
    (x.load_pct, x.load_source) =
        load_reading(d.cfg.cpu.as_deref(), crate::testcfg::path("cpu_file"));
    x.load_assumed = x.load_assumed || x.load_source == Some("assumed-busy");
    x.mem_free_mb = crate::sched::measure_free_memory_mb();
    x.stall_ms = disk_probe_ms(d);
    // The launch list is process-wide; tests turn this knob off so they don't read each other's.
    let launching = if d.cfg.launch_frozen_alert {
        mason_step_host::launcher::launching_under(&d.cfg.hosts_dir())
    } else {
        Vec::new()
    };
    x.frozen_launches = launching
        .iter()
        .map(|l| {
            (
                crate::sweep::parse_host_id(&l.id).map(|(t, _)| t),
                // Live state of this process: judged by the wall clock, whatever `now` is.
                now_ms().saturating_sub(l.since_ms),
            )
        })
        .collect();
    let limits = &d.cfg.health.limits;
    let frozen = x
        .frozen_launches
        .iter()
        .any(|(_, ms)| *ms > limits.frozen_launch_ms);
    if frozen {
        x.syspolicyd_down = crate::attention::syspolicyd_running() == Some(false);
    }
    x.launch_blocked = frozen;
    x.off_bundle = crate::stable_app::off_bundle(&d.cfg);
    // Compiles stuck in the kernel (a build directory too big to list), from one process table.
    if let Ok(o) = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,stat=,etime=,time=,command="])
        .output()
    {
        x.procs = health::parse_ps(&String::from_utf8_lossy(&o.stdout))
            .into_iter()
            .filter(|p| p.state.contains('U'))
            .collect();
    }
    // The daemon: restarts, late loops and a failing self-update, from what earlier checks logged.
    let rows = d
        .store
        .health_since(
            &[
                "start",
                "planned",
                "stopped",
                "cancelled",
                "late",
                "update_failed",
                "update_ok",
            ],
            now.saturating_sub(DAY_MS),
        )
        .unwrap_or_default();
    let seq: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
    x.restarts = health::unplanned_starts(&seq);
    x.late_loops = rows.iter().filter(|r| r.kind == "late").count() as u32;
    x.late_work = "none".into();
    for r in rows.iter().filter(|r| r.kind == "late") {
        let (_, worst, work) = parse_late_detail(&r.detail);
        if worst > x.late_worst_ms {
            x.late_worst_ms = worst;
            x.late_work = work;
            (x.late_load, x.late_marks) = parse_late_context(&r.detail);
        }
    }
    let mut fails = 0;
    for r in rows.iter().filter(|r| r.kind.starts_with("update_")) {
        fails = if r.kind == "update_failed" {
            fails + 1
        } else {
            0
        };
    }
    let failing_now = d
        .update_status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == "failed";
    x.update_failures = if failing_now { fails.max(1) } else { 0 };
    x.update_blocked = failing_now && x.update_failures >= limits.update_failures;
    x.slow_pages = d.slow_views.slow_pages(now);
    x
}

/// The facts as they are now, judged.
pub fn report(d: &Arc<Daemon>, now: u64) -> (Facts, Vec<Finding>) {
    let facts = gather(d, now);
    let findings = health::judge(&facts, &d.cfg.health.limits);
    (facts, findings)
}

pub fn finding_json(f: &Finding) -> Value {
    json!({
        "key": f.key, "category": f.category, "severity": f.severity.name(),
        "summary": f.summary, "evidence": f.evidence,
    })
}

// ---- the check -------------------------------------------------------------------------------

/// What one tick did.
#[derive(Debug, Default)]
pub struct Tick {
    pub findings: Vec<Finding>,
    /// Findings not handled within the cooldown.
    pub fresh: Vec<String>,
    /// The session this tick started.
    pub session: Option<u64>,
    /// Why no session started, when there were fresh findings.
    pub held_back: String,
}

/// The tasks that current `stuck` findings name (warnings and worse; a note says the holders are
/// progressing), with the finding's summary. A key ends in the task number (`stuck:long:12`).
pub fn stuck_tasks(findings: &[Finding]) -> std::collections::BTreeMap<u64, String> {
    let mut out = std::collections::BTreeMap::new();
    for f in findings {
        if f.category != "stuck" || f.severity == health::Severity::Note {
            continue;
        }
        if let Some(id) = f.key.rsplit(':').next().and_then(|n| n.parse::<u64>().ok()) {
            out.entry(id).or_insert_with(|| f.summary.clone());
        }
    }
    out
}

/// The open health session, if any.
pub fn open_session(d: &Daemon) -> Option<mason_store::owner_sessions::OwnerSessionRow> {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|s| s.kind == KIND)
}

/// The health session that is working now. An `open` one is a chat the owner took up again and
/// holds nothing back; only a working one does (s1175).
pub fn working_session(d: &Daemon) -> Option<mason_store::owner_sessions::OwnerSessionRow> {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|s| s.kind == KIND && s.state == "working")
}

/// Whether the task a finding key names (`...:<task>`) has an open diagnosis or cause card.
pub fn has_open_card(d: &Daemon, key: &str) -> bool {
    let Some(n) = key.rsplit(':').next().and_then(|n| n.parse::<u64>().ok()) else {
        return false;
    };
    let Ok(w) = d.world() else { return false };
    w.tasks
        .get(&TaskId(n))
        .is_some_and(|t| crate::diagnose::pending_card(d, t).is_some())
}

/// The finding about diagnoses that wait for the owner on their own cards.
const PENDING_DIAGNOSIS: &str = "failures:pending-diagnosis";

/// Whether a finding already has its own owner card or alert, so a health session has nothing to
/// ask the owner about it.
fn with_owner(d: &Daemon, f: &Finding) -> bool {
    f.key == PENDING_DIAGNOSIS
        || f.key.starts_with("proposed:")
        || f.key.starts_with("wait-owner:")
        || has_open_card(d, &f.key)
        || health_cards(d).iter().any(|c| c.keys.contains(&f.key))
}

/// A health card the owner has not answered: its task and the findings it is about.
struct HealthCard {
    task: u64,
    keys: Vec<String>,
}

fn health_cards(d: &Daemon) -> Vec<HealthCard> {
    let Ok(w) = d.world() else { return vec![] };
    d.store
        .diagnoses(None)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.status == "pending")
        .filter(|r| {
            w.tasks
                .get(&TaskId(r.task))
                .is_some_and(|t| t.state == State::Proposed)
        })
        .filter_map(|r| {
            let a: Value = serde_json::from_str(&r.args).ok()?;
            (a["kind"] == KIND).then(|| HealthCard {
                task: r.task,
                keys: a["keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|k| k.as_str().map(String::from))
                    .collect(),
            })
        })
        .collect()
}

/// Whether the step task `t` waits for an approval only the owner gives: of a held change (the
/// same test as views.rs `pending_hold`), or of the workflow edit a suite waits for (task 4260).
fn waits_for_approval(d: &Daemon, t: &Task) -> bool {
    if !t.state.is_step() {
        return false;
    }
    let held = d
        .store
        .hold(t.id.0)
        .ok()
        .flatten()
        .is_some_and(|h| h.approved_by.is_none());
    held || matches!(&t.activity, Activity::Waiting(WaitReason::On(on))
        if on.contains(crate::place::WAITS_FOR_WORKFLOW_APPROVAL))
}

/// The numbers of what already waits for the owner: the failed tasks whose diagnosis card is
/// pending and those diagnoses' ids, and the tasks that wait for an approval.
fn carded_numbers(d: &Daemon) -> std::collections::BTreeSet<u64> {
    let mut out = std::collections::BTreeSet::new();
    let Ok(w) = d.world() else { return out };
    for r in d
        .store
        .diagnoses(None)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.status == "pending" && crate::diagnose::row_card(r).is_some())
    {
        if w.tasks
            .get(&TaskId(r.task))
            .is_some_and(|t| t.state == State::Failed)
        {
            out.insert(r.id);
            out.insert(r.task);
        }
    }
    out.extend(health_cards(d).iter().map(|c| c.task));
    out.extend(
        w.tasks
            .values()
            .filter(|t| waits_for_approval(d, t))
            .map(|t| t.id.0),
    );
    out
}

/// The `#N` numbers a question names.
fn hash_numbers(text: &str) -> Vec<u64> {
    text.split('#')
        .skip(1)
        .filter_map(|p| {
            let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().ok()
        })
        .collect()
}

/// Whether a question names only diagnoses or tasks that already wait for the owner.
fn only_carded(d: &Daemon, question: &str) -> bool {
    let nums = hash_numbers(question);
    if nums.is_empty() {
        return false;
    }
    let carded = carded_numbers(d);
    nums.iter().all(|n| carded.contains(n))
}

/// One check at `now`. Callable directly: tests drive it with a time of their own.
pub fn tick(d: &Arc<Daemon>, now: u64) -> Tick {
    let (_facts, findings) = report(d, now);
    *d.health_stuck.lock().unwrap_or_else(|e| e.into_inner()) = stuck_tasks(&findings);
    note_late_loop(d, now);
    note_update(d, now);
    let keys: Vec<&str> = findings.iter().map(|f| f.key.as_str()).collect();
    let _ = d.store.add_health(
        "check",
        "",
        None,
        &json!({"findings": keys}).to_string(),
        now,
    );
    let limits = &d.cfg.health.limits;
    let since = now.saturating_sub(limits.cooldown_ms);
    let handled: Vec<(String, u64)> = d
        .store
        .health_since(&["handled"], since)
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.key, r.at_ms))
        .chain(
            crate::health_repeat::unanswered_keys(d, &findings, now)
                .into_iter()
                .map(|k| (k, now)),
        )
        // A finding whose health card still waits is not asked about again.
        .chain(
            health_cards(d)
                .into_iter()
                .flat_map(|c| c.keys)
                .map(|k| (k, now)),
        )
        .collect();
    // A finding about a task that already has an open diagnosis or cause card is that card's
    // to settle: the session is not asked to raise it again (task 2098).
    let handled: Vec<(String, u64)> = handled
        .into_iter()
        .chain(
            findings
                .iter()
                .filter(|f| has_open_card(d, &f.key))
                .map(|f| (f.key.clone(), now)),
        )
        .collect();
    // A task that is stuck on its own gets its own agent once its finding has stood a whole
    // cooldown (task 1111); the pipeline-wide session below still sees the finding.
    let stuck: Vec<String> = findings
        .iter()
        .filter(|f| {
            crate::recovery::STUCK_PREFIX
                .iter()
                .any(|p| f.key.starts_with(p))
        })
        .map(|f| f.key.clone())
        .collect();
    crate::recovery::restart_lost(d);
    crate::recovery::retry_no_session(d, now_ms());
    crate::recovery::on_findings(d, &stuck, now, limits.cooldown_ms);
    // A failed task that has no diagnosis and no recovery row for longer than a cooldown is a bug
    // of the recovery entry point, not of the task.
    if findings.iter().any(|f| f.key == "failures:undiagnosed")
        && d.store
            .health_since(&["recovery_bug"], now.saturating_sub(limits.cooldown_ms))
            .unwrap_or_default()
            .is_empty()
    {
        let _ = d.store.add_health("recovery_bug", "", None, "", now);
        d.record_bug(
            "recovery_undiagnosed",
            "a failed task has had neither a diagnosis nor a recovery decision for over the limit",
        );
    }
    // The diagnosis card is the owner's channel for `failures:pending-diagnosis`: the finding
    // only re-raises that alert, so it never opens a session by itself (task 3017).
    let handled: Vec<(String, u64)> = handled
        .into_iter()
        .chain(
            findings
                .iter()
                .filter(|f| f.key == PENDING_DIAGNOSIS)
                .map(|f| (f.key.clone(), now)),
        )
        .collect();
    let fresh = health::fresh(&findings, &handled, now, limits.cooldown_ms);
    let mut out = Tick {
        fresh: fresh.iter().map(|f| f.key.clone()).collect(),
        findings,
        ..Default::default()
    };
    if fresh.is_empty() {
        return out;
    }
    if working_session(d).is_some() {
        out.held_back = "a health session is working".into();
        return out;
    }
    let Some((_, project)) = crate::proposals::self_project(d) else {
        out.held_back = "no project of MASON's own is registered".into();
        return out;
    };
    // Held only when no other account would take the session either (task 4593).
    let account = crate::sidepick::pick(d, project, true).account;
    if crate::holds::hold_of(d, &account).is_some() {
        out.held_back = "the provider account is held".into();
        return out;
    }
    let severe = health::severe(&fresh);
    let prompt = prompt(d, &out.findings, &fresh, now);
    let Ok(sid) = d.store.add_owner_session(None, KIND, &account, WHO, now) else {
        return out;
    };
    let _ = d.store.set_owner_session_state(sid, "working", now);
    for f in &fresh {
        let _ = d
            .store
            .add_health("handled", &f.key, Some(sid), &f.summary, now);
        let _ = d.store.add_health(
            "evidence",
            &f.key,
            Some(sid),
            &crate::health_repeat::finding_text(f),
            now,
        );
    }
    let _ = d.store.add_health(
        "session",
        "",
        Some(sid),
        &json!({"keys": out.fresh, "severe": severe}).to_string(),
        now,
    );
    let _ = d.store.add_owner_message(
        sid,
        "tool",
        &format!("health check: {}", out.fresh.join(", ")),
        now,
    );
    crate::attention::intervene(d, "health_session", None, WHO, &out.fresh.join(", "), "");
    let _ = project;
    d.poke();
    out.session = Some(sid);
    let d2 = d.clone();
    let _ = std::thread::Builder::new()
        .name(format!("health-{sid}"))
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_session(&d2, sid, &prompt, severe, now)
            }));
            if r.is_err() {
                let _ = d2.store.add_owner_message(
                    sid,
                    "tool",
                    "the health session failed inside the daemon",
                    now_ms(),
                );
                end_session(&d2, sid);
            }
        });
    out
}

/// A `late` row's detail: `<count> worst_ms=<ms> work=<label> load=<pct|none>
/// marks=<label,label|none> class=<user-interactive|default>`.
pub fn late_detail(
    count: u64,
    worst_ms: u64,
    work: &str,
    load_pct: Option<u32>,
    marks: &[&str],
    class: &str,
) -> String {
    let load = load_pct.map_or_else(|| "none".to_string(), |p| p.to_string());
    let marks = if marks.is_empty() {
        "none".to_string()
    } else {
        marks.join(",").replace(' ', "_")
    };
    format!(
        "{count} worst_ms={worst_ms} work={} load={load} marks={marks} class={class}",
        work.replace(' ', "_")
    )
}

/// The load and marked labels of a `late` row. A row without them is load unknown, no marks.
pub fn parse_late_context(s: &str) -> (Option<u32>, Vec<String>) {
    let (mut load, mut marks) = (None, Vec::new());
    for t in s.split_whitespace() {
        if let Some(v) = t.strip_prefix("load=") {
            load = v.parse().ok();
        } else if let Some(v) = t.strip_prefix("marks=") {
            if v != "none" {
                marks = v.split(',').map(str::to_string).collect();
            }
        }
    }
    (load, marks)
}

/// Read a `late` row's detail as (count, worst ms, label). A bare count is worst 0, label `none`.
pub fn parse_late_detail(s: &str) -> (u64, u64, String) {
    let mut it = s.split_whitespace();
    let count = it.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let (mut worst, mut work) = (0, "none".to_string());
    for t in it {
        if let Some(v) = t.strip_prefix("worst_ms=") {
            worst = v.parse().unwrap_or(0);
        } else if let Some(v) = t.strip_prefix("work=") {
            work = v.to_string();
        }
    }
    (count, worst, work)
}

/// A late event loop since the last check is one `late` row.
pub fn note_late_loop(d: &Daemon, now: u64) {
    let (n, _) = d.stall_stats();
    let last: u64 = d
        .store
        .health_since(&["stalls"], 0)
        .unwrap_or_default()
        .last()
        .and_then(|r| r.detail.parse().ok())
        .unwrap_or(0);
    let w = d.take_late_window();
    if n > last {
        let _ = d.store.add_health(
            "late",
            "",
            None,
            &late_detail(
                n - last,
                w.worst_ms,
                w.work,
                w.load_pct,
                &w.marks,
                crate::loop_priority::loop_class(),
            ),
            now,
        );
    }
    if n != last {
        let _ = d.store.add_health("stalls", "", None, &n.to_string(), now);
    }
}

/// How much of a failed update's error a row keeps.
const UPDATE_ERROR_CHARS: usize = 500;

/// The phase a failed update was in. [`crate::update::Status`] says only `failed` by then,
/// so this reads the milestones its log passed, latest stage first (a self-test's own lines
/// come after the `testing` milestone and cannot move it back).
fn failed_phase(log: &[String]) -> &'static str {
    let any = |starts: &[&str]| log.iter().any(|l| starts.iter().any(|s| l.starts_with(s)));
    if any(&["taking over: "]) {
        "taking over"
    } else if any(&["backing up the database"]) {
        "testing"
    } else if any(&["building ", "downloading and verifying release "]) {
        "building"
    } else if log.iter().any(|l| !l.starts_with("failed: ")) {
        "fetching"
    } else {
        "unknown"
    }
}

/// The self-update's failure, once per check while it lasts, with what was tried and why it
/// failed; its recovery ends the run and names the build. One row per check, not per distinct
/// failure: `gather` counts the rows against `limits.update_failures`.
fn note_update(d: &Daemon, now: u64) {
    let status = d
        .update_status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let last = d
        .store
        .health_since(&["update_failed", "update_ok"], 0)
        .unwrap_or_default()
        .last()
        .map(|r| r.kind.clone());
    if status.phase == "failed" {
        let error: String = status
            .error
            .unwrap_or_default()
            .chars()
            .take(UPDATE_ERROR_CHARS)
            .collect();
        let detail = json!({
            "target": status.target,
            "phase": failed_phase(&status.log),
            "error": error,
        });
        let _ = d
            .store
            .add_health("update_failed", "", None, &detail.to_string(), now);
    } else if last.as_deref() == Some("update_failed") {
        // After a takeover the new daemon's status names no target: it is the one running.
        let target = status.target.or_else(|| d.cfg.runtime_sha.clone());
        let detail = json!({"target": target});
        let _ = d
            .store
            .add_health("update_ok", "", None, &detail.to_string(), now);
    }
}

/// Record a daemon start, and run the loop.
pub fn on_start(d: &Arc<Daemon>) {
    // The row before this start says how the last daemon ended: a takeover (`planned`), a
    // stop it was told to make (`stopped`), or neither.
    let previous = d
        .store
        .health_since(&["start", "planned", "stopped"], 0)
        .ok()
        .and_then(|v| v.last().map(|r| r.kind.clone()));
    crate::takeover_cost::served(d, previous.as_deref());
    let _ = d.store.add_health("start", "", None, "", now_ms());
    // One-shot: flaky rows a dead shard left (task 3433); harmless to repeat.
    crate::massflake::cleanup(d, crate::massflake::MASS_FLAKE);
    // A session that was running when the daemon stopped did not finish: end it.
    for s in d.store.open_owner_sessions().unwrap_or_default() {
        if s.kind == KIND && s.adapter_session.is_empty() && s.turns == 0 {
            let _ = d.store.add_owner_message(
                s.id,
                "tool",
                "the daemon restarted before the session finished",
                now_ms(),
            );
            end_session(d, s.id);
        }
    }
    end_waiting_sessions(d);
    // A recovery session the last daemon took with it starts again (task 2069).
    crate::recovery::restart_lost(d);
    crate::recovery::retry_no_session(d, now_ms());
    let every = d.cfg.health.interval_m;
    if every == 0 {
        return;
    }
    let mut last = now_ms();
    crate::bg::spawn_loop(d, "health", move |weak| {
        crate::bg::sleep(Duration::from_secs(30));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        let now = now_ms();
        if now.saturating_sub(last) >= every.saturating_mul(60_000) {
            last = now;
            tick(&d, now);
        }
        true
    });
}

/// End each health session a daemon before decision 4806 kept open for the owner. One the owner
/// has written in is a chat, and stays.
fn end_waiting_sessions(d: &Arc<Daemon>) {
    for s in d.store.open_owner_sessions().unwrap_or_default() {
        if s.kind != KIND || s.state != "open" || s.turns == 0 {
            continue;
        }
        let wrote = d
            .store
            .owner_messages(s.id, 0)
            .unwrap_or_default()
            .iter()
            .any(|m| m.role == "owner");
        if !wrote {
            let _ = d.store.add_owner_message(
                s.id,
                "tool",
                "a health session no longer waits for the owner: ended",
                now_ms(),
            );
            end_session(d, s.id);
        }
    }
}

// ---- the session -----------------------------------------------------------------------------

/// The directory a session's checkout lives in.
pub fn checkout_dir(d: &Daemon, sid: u64) -> std::path::PathBuf {
    d.cfg.data_dir.join("health").join(sid.to_string())
}

/// The first message: the report, then the events behind each finding.
pub fn prompt(d: &Arc<Daemon>, all: &[Finding], fresh: &[Finding], now: u64) -> String {
    let mut s = String::from(
        "You are MASON's pipeline health session. The scheduled health check found problems \
         with the pipeline itself. Work out what is wrong and whether it can be fixed. You are in \
         a read-only checkout of MASON's own repository at its base; you may read logs, run \
         `mason` read commands and read the store, and you may not change files. If Bash is \
         disabled in your session, the read-only tools `task_state` (a task's steps, last check \
         results with the failing tests, open remote and node runs with poll ages), \
         `batch_state` (phases, notes, the output tail of a batch's logs), `node_state` and \
         `slot_state` (who holds and who waits for each slot, with pids and commands) read \
         MASON's live state with no side effects: read the state with them before asking the \
         owner to confirm it.\n\n\
         End with exactly one call of `submit_health`, choosing one or more of: `false_alarm` \
         (why the finding was wrong; if a threshold is wrong, add a proposal to change it), \
         `acted` (an operational fix through these owner-safe actions only: ",
    );
    s.push_str(&HEALTH_ACTIONS.join(", "));
    s.push_str(
        "), `proposed` (every possible solution, one entry each, with evidence naming files; the \
         default for anything that needs a code change), `needs_owner` (only the owner can \
         decide; the recommendation first; MASON files it as a card and your session ends, so \
         never wait for an answer) or `direct_fix` (only when nothing can land for \
         MASON's own project; the daemon decides that, not you).\n\n# The report\n",
    );
    let (carded, own): (Vec<&Finding>, Vec<&Finding>) = all.iter().partition(|f| with_owner(d, f));
    for f in own {
        s.push_str(&format!(
            "- [{}] `{}` ({}): {}\n",
            f.severity.name(),
            f.key,
            f.category,
            f.summary
        ));
        for e in &f.evidence {
            s.push_str(&format!("    - {e}\n"));
        }
    }
    if !carded.is_empty() {
        s.push_str(
            "\n# Already with the owner; do not ask about these\n\
             Each of these has its own owner card or alert. Record them as known and end with \
             your own findings; a `needs_owner` about them is refused.\n",
        );
        for f in carded {
            s.push_str(&format!("- `{}`: {}\n", f.key, f.summary));
            for e in &f.evidence {
                let e = e.split("; it asks:").next().unwrap_or(e);
                s.push_str(&format!("    - {e}\n"));
            }
        }
    }
    if fresh.iter().any(|f| f.key.starts_with("stuck:host:")) {
        s.push_str(STUCK_HOST_GUIDANCE);
    }
    if fresh.iter().any(|f| f.key.starts_with("stuck:long:")) {
        s.push_str(
            "\nFor a `stuck:long:<id>` finding (a task in one state for hours, or on many check \
             rounds, however busy it is): read the task's last check results and the agent's last \
             messages (the progress lines below, `mason task show <id>`), then either restart the \
             round with a note (`acted` with action `restart_round`: the task and the reason, \
             which becomes the note; the same as `mason task retry <id> --from <step> --restart \
             --message ...`; for a task stuck in its test step, restart from `test` (the \
             default there, argument `from`); restart from `develop` only when the code needs \
             another round; when the red check says `0 failing` and an open run is on a node, \
             say so in the note and recommend running on this Mac, since a restart re-dispatches \
             to the same node), or propose a fix, or ask the owner (`needs_owner`). The daemon \
             refuses `restart_round` and `release_holder` on a task that is in a running landing \
             batch, is queued to land, waits for capacity or another task, or has a live run: a \
             finding does not outweigh that. A refusal names the fact; record it, and do not try \
             another action with the same effect.\n",
        );
    }
    s.push_str(&crate::proposals::held_prompt(d));
    s.push_str(&live_proposals_prompt(d));
    let keys: Vec<&str> = fresh.iter().map(|f| f.key.as_str()).collect();
    s.push_str(&crate::health_repeat::unanswered_prompt(d, &keys, now));
    s.push_str("\n# New since the last session\n");
    for f in fresh {
        s.push_str(&format!("- `{}`\n", f.key));
    }
    s.push_str("\n# The events behind each finding\n");
    let w = d.world().ok();
    for f in fresh {
        s.push_str(&format!("## `{}`\n", f.key));
        let task = f.key.rsplit(':').next().and_then(|n| n.parse::<u64>().ok());
        if let (Some(t), Some(w)) = (task, w.as_ref()) {
            if let Some(task) = w.tasks.get(&TaskId(t)) {
                s.push_str(&format!(
                    "task #{t} \"{}\" is {}, for {} min; failure: {}\n",
                    task.title,
                    mason_store::state_name(task.state),
                    now.saturating_sub(task.state_entered_at.0) / 60_000,
                    task.failure.as_deref().unwrap_or("(none)")
                ));
                for p in d.progress_of_task(TaskId(t)) {
                    s.push_str(&format!("progress: step {} {}\n", p.step, p.message));
                }
                s.push_str(&crate::statetools::wait_lines(d, w, task, now));
            }
            for i in d
                .store
                .interventions(now.saturating_sub(DAY_MS))
                .unwrap_or_default()
                .iter()
                .filter(|i| i.task == Some(t))
            {
                s.push_str(&format!(
                    "intervention: {} by {} {}\n",
                    i.kind, i.who, i.detail
                ));
            }
        }
    }
    let ints = d
        .store
        .interventions(now.saturating_sub(6 * 3_600_000))
        .unwrap_or_default();
    s.push_str("\n# Interventions in the last six hours\n");
    for i in ints.iter().rev().take(30) {
        s.push_str(&format!("- {} {} {}\n", i.kind, i.who, i.detail));
    }
    s
}

fn end_session(d: &Arc<Daemon>, sid: u64) {
    let _ = d.store.set_owner_session_state(sid, "ended", now_ms());
    remove_checkout(d, sid);
    d.poke();
}

pub fn remove_checkout(d: &Daemon, sid: u64) {
    let dir = checkout_dir(d, sid);
    if !dir.exists() {
        return;
    }
    if let Some((_, p)) = crate::proposals::self_project(d) {
        let _ = mason_landing::git::run(
            &p.path,
            &["worktree", "remove", "--force", &dir.to_string_lossy()],
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The read-only checkout: a detached worktree at the project's base. The project's own
/// directory when the worktree cannot be made (a read of the same files).
pub(crate) fn make_checkout(
    d: &Daemon,
    sid: u64,
    p: &crate::config::ProjectCfg,
) -> std::path::PathBuf {
    let dir = checkout_dir(d, sid);
    let _ = std::fs::create_dir_all(dir.parent().unwrap_or(&dir));
    let ok = mason_landing::git::ok(
        &p.path,
        &[
            "worktree",
            "add",
            "--detach",
            &dir.to_string_lossy(),
            &p.base_ref(),
        ],
    );
    if ok {
        dir
    } else {
        p.path.clone()
    }
}

/// One health session on `p`'s account; `None`: the contract socket could not be made.
#[allow(clippy::too_many_arguments)]
fn session_on(
    d: &Arc<Daemon>,
    sid: u64,
    p: &crate::config::ProjectCfg,
    wt: &std::path::Path,
    use_name: &str,
    text: &str,
    n: u32,
    moved: &str,
) -> Option<mason_adapters::runner::StepReport> {
    let (agent, eff) = crate::jobs::session_agent_for(d, p);
    let mapped = crate::tier_uses::entry(&eff, use_name);
    let contract = crate::statetools::read_only_contract_with(
        StepKind::Health,
        Some(crate::statetools::health_evidence_validator()),
        d,
    );
    let key = if n == 0 {
        format!("health{sid}{moved}")
    } else {
        format!("health{sid}b{n}{moved}")
    };
    if contract
        .serve_session(d, &d.cfg.sockets_dir().join(format!("{key}.sock")))
        .is_err()
    {
        return None;
    }
    let mut spec = SessionSpec::new(StepKind::Health, text, wt);
    spec.model = crate::sidepick::account_model(d, &p.account).or(mapped.model);
    spec.effort = mapped.effort;
    if n == 0 {
        crate::tier_uses::record(
            d,
            use_name,
            0,
            agent.provider.name(),
            &spec.model,
            &spec.effort,
        );
    }
    spec.env = p.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    spec.tool_timeout = Duration::from_secs(120);
    spec.deadline = Some(Duration::from_secs(1800));
    spec.run_key = Some(key);
    let (dd, id) = (d.clone(), sid);
    spec.on_agent_event = Some(Arc::new(move |ev: &AgentEvent| match ev {
        AgentEvent::Text(t) if !t.trim().is_empty() => {
            let _ = dd.store.add_owner_message(id, "agent", t, now_ms());
            dd.poke();
        }
        AgentEvent::ToolCall { name, summary } => {
            let _ = dd.store.add_owner_message(
                id,
                "tool",
                &crate::usersession::tool_line(name, summary),
                now_ms(),
            );
            dd.poke();
        }
        _ => {}
    }));
    let adapter = crate::jobs::adapter_for(d, p, wt);
    let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
    let report = runner.run(spec, &contract);
    contract.shutdown();
    Some(report)
}

fn run_session(d: &Arc<Daemon>, sid: u64, text: &str, severe: bool, now: u64) {
    let Some((pid, project)) = crate::proposals::self_project(d) else {
        end_session(d, sid);
        return;
    };
    let project = project.clone();
    let wt = make_checkout(d, sid, &project);
    let use_name = if severe { "health-severe" } else { "health" };
    // The account that answered, for the owner's follow-up.
    let ran_on = std::cell::RefCell::new(String::new());
    // One session; run again (`n` 1) when an active challenge refuted its verdict (task 2272).
    // `None`: the contract socket could not be made.
    let session = |text: &str, n: u32| -> Option<mason_adapters::runner::StepReport> {
        crate::sidepick::run(d, &project, true, 0, |p, moved| {
            let report = session_on(d, sid, p, &wt, use_name, text, n, moved);
            ran_on.replace(p.account.clone());
            let refused = report.as_ref().and_then(|r| r.hold().cloned());
            (report, refused)
        })
    };
    let Some(report) = session(text, 0) else {
        let _ = d.store.add_owner_message(
            sid,
            "tool",
            "the contract socket could not be made",
            now_ms(),
        );
        end_session(d, sid);
        return;
    };
    let StepEnd::Accepted { submission, .. } = report.end else {
        let _ =
            d.store
                .add_owner_message(sid, "tool", "the session ended without a verdict", now_ms());
        let _ = d
            .store
            .add_health("verdict", "none", Some(sid), "{}", now_ms());
        end_session(d, sid);
        return;
    };
    let mut session_id = report.session_id.clone();
    let mut submission = submission;
    // The challenger (task 2272): only a verdict that acts or files something.
    let mode = project.challenge_mode();
    let challenged = mode != crate::challenge::Mode::Off
        && crate::challenge::health_challengeable(&submission)
        && match crate::challenge::budget(d, &project.id, now_ms()) {
            Ok(()) => true,
            Err(why) => {
                tracing::info!(sid, "no challenge of the health verdict: {why}");
                false
            }
        };
    let mut refuted = false;
    if challenged && mode == crate::challenge::Mode::Active {
        let ch = crate::challenge::run(
            d,
            &project,
            &wt,
            None,
            &format!("health{sid}"),
            &crate::challenge::prompt("the pipeline's health", text, &submission),
        );
        let mut first = None;
        if crate::challenge::next(mode, &ch, false) == crate::challenge::Next::Reask {
            refuted = true;
            let again = format!("{text}\n\n{}", crate::challenge::reask_block(&ch));
            first = Some(submission.clone());
            match session(&again, 1) {
                Some(r) => {
                    if let StepEnd::Accepted { submission: s2, .. } = r.end {
                        submission = s2;
                        session_id = r.session_id.clone().or(session_id);
                    }
                }
                None => tracing::info!(sid, "the re-asked health session could not start"),
            }
        }
        record_challenge(d, sid, &ch, mode, first.as_ref());
        if ch.verdict != crate::challenge::Verdict::None {
            let _ = d
                .store
                .add_owner_message(sid, "tool", &ch.card_line(), now_ms());
        }
    }
    // A provider session does not move: the id is kept only when the account the session is
    // listed under is the one that answered (task 4593).
    let listed = d.store.owner_session(sid).ok().flatten().map(|r| r.account);
    let session_id = session_id.filter(|_| listed.as_deref() == Some(ran_on.borrow().as_str()));
    let _ = d.store.finish_owner_turn(sid, session_id.as_deref(), now);
    let asked = apply(d, sid, pid, &submission, now);
    // A verdict an active challenge refuted goes to the owner, whatever the second one says.
    if refuted && !asked {
        let ask = Ask {
            question: "The challenger refuted this health verdict: look at it?".into(),
            recommendation: "Read the health session and decide".into(),
            alternatives: vec![],
            steps: vec![],
            evidence: vec![],
        };
        let why = submission["summary"].as_str().unwrap_or("");
        let said = match file_card(d, sid, pid, &ask, why, now) {
            Ok(n) => format!("card filed on #{n}"),
            Err(why) => format!("the card was not filed: {why}"),
        };
        let _ = d.store.add_owner_message(sid, "tool", &said, now_ms());
    }
    if challenged && mode == crate::challenge::Mode::Shadow {
        // After the verdict was carried out, on its own thread and checkout: nothing changes.
        shadow_challenge(d, &project, sid, text, submission);
    }
    end_session(d, sid);
}

/// Store a health session's challenge in the health log (kind `challenge`).
fn record_challenge(
    d: &Daemon,
    sid: u64,
    ch: &crate::challenge::Challenge,
    mode: crate::challenge::Mode,
    first: Option<&Value>,
) {
    let mut v = ch.to_json(mode, now_ms());
    v["reasked"] = json!(first.is_some());
    if let Some(f) = first {
        v["first_summary"] = f["summary"].clone();
    }
    let _ = d.store.add_health(
        crate::challenge::HEALTH_KIND,
        ch.verdict.name(),
        Some(sid),
        &v.to_string(),
        now_ms(),
    );
}

/// Challenge a health verdict in shadow mode, on a checkout of its own, and log it.
fn shadow_challenge(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    sid: u64,
    text: &str,
    a: Value,
) {
    let (d, p) = (d.clone(), p.clone());
    let text = crate::challenge::prompt("the pipeline's health", text, &a);
    let _ = std::thread::Builder::new()
        .name(format!("challenge-health-{sid}"))
        .spawn(move || {
            let dir = crate::diagcause::make_checkout(&d, sid, &p);
            let ch = crate::challenge::run(&d, &p, &dir, None, &format!("health{sid}"), &text);
            crate::diagcause::remove_checkout(&p, Some(&dir));
            record_challenge(&d, sid, &ch, crate::challenge::Mode::Shadow, None);
            d.poke();
        });
}

/// What a health session puts to the owner.
struct Ask {
    question: String,
    /// The recommended option.
    recommendation: String,
    alternatives: Vec<String>,
    /// Carried out by the owner, with the recommendation.
    steps: Vec<mason_adapter_api::card::OwnerStep>,
    evidence: Vec<String>,
}

impl Ask {
    fn new(question: &str, recommendation: &str) -> Ask {
        Ask {
            question: question.into(),
            recommendation: recommendation.into(),
            alternatives: vec![],
            steps: vec![],
            evidence: vec![],
        }
    }
}

/// The findings session `sid` was started for, as `(key, summary)`.
fn session_findings(d: &Daemon, sid: u64) -> Vec<(String, String)> {
    d.store
        .health_since(&["handled"], 0)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.session == Some(sid))
        .map(|r| (r.key, r.detail))
        .collect()
}

/// File `ask` as an ordinary decision card on a proposed task of MASON's own project, so that
/// the monitors, triage and the low-risk screen treat it as any other card. Returns the task.
fn file_card(
    d: &Arc<Daemon>,
    sid: u64,
    pid: ProjectId,
    ask: &Ask,
    summary: &str,
    now: u64,
) -> Result<u64, String> {
    use mason_adapter_api::card::{
        option_who, truncate, Card, CardOption, Origin, ASK_MAX, EVIDENCE_LINES, EVIDENCE_LINE_MAX,
        OPTION_MAX, WHY_MAX,
    };
    let found = session_findings(d, sid);
    let mut options = vec![CardOption {
        label: truncate(&ask.recommendation, OPTION_MAX),
        recommended: true,
        who: option_who(!ask.steps.is_empty(), &[]),
        owner_steps: ask.steps.clone(),
        wait_for: vec![],
    }];
    let mut others: Vec<String> = ask.alternatives.iter().take(3).cloned().collect();
    if others.is_empty() {
        others.push("Leave it as it is".into());
    }
    options.extend(others.iter().map(|o| CardOption {
        label: truncate(o, OPTION_MAX),
        who: option_who(false, &[]),
        ..Default::default()
    }));
    let mut evidence: Vec<String> = vec![];
    if ask.recommendation.chars().count() > OPTION_MAX {
        evidence.push(format!("Recommended: {}", ask.recommendation));
    }
    evidence.extend(ask.evidence.iter().cloned());
    evidence.extend(found.iter().map(|(k, s)| format!("{k}: {s}")));
    let evidence: Vec<String> = evidence
        .iter()
        .take(EVIDENCE_LINES)
        .map(|l| truncate(l, EVIDENCE_LINE_MAX))
        .collect();
    let first = ask.question.lines().next().unwrap_or("");
    let body = format!(
        "Health session #{sid} needs a decision. Answer its card; this task is not work to \
         approve.\n\n{}\n\nRecommended: {}\n\n{summary}\n\n{}\n",
        ask.question,
        ask.recommendation,
        evidence.join("\n")
    );
    let appended = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: truncate(&format!("Health: {first}"), 120),
            body,
            priority: Priority::Normal,
            // It repeats log and test text.
            trust: TrustSource::OwnerAgent,
            explored: false,
            proposed: true,
            blockers: vec![],
            not_before: None,
        })
        .map_err(|e| e.to_string())?;
    let task = appended
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .ok_or("the task was not created")?;
    let keys: Vec<&String> = found.iter().map(|(k, _)| k).collect();
    let args = json!({"kind": KIND, "session": sid, "keys": keys, "tasks": [task.0],
                      "summary": summary});
    let mut card = Card {
        ask: truncate(&ask.question, ASK_MAX),
        why: truncate(summary.trim(), WHY_MAX),
        options,
        evidence,
        links: vec![],
        key: String::new(),
        origin: Origin::Agent,
        problems: vec![],
        multi_select: false,
    };
    d.store
        .add_diagnosis_with_card(
            task.0,
            KIND,
            &args.to_string(),
            "pending",
            (now, now),
            move |id| {
                card.key = format!("diagnosis:{id}");
                let mut v = card.to_json();
                for o in v["options"].as_array_mut().into_iter().flatten() {
                    o["action"] = json!({"action": "acknowledge"});
                }
                Some(v.to_string())
            },
        )
        .map_err(|e| e.to_string())?;
    let _ = d
        .store
        .add_health("carded", "", Some(sid), &task.0.to_string(), now);
    d.poke();
    crate::triage::on_failure_card(d, task);
    Ok(task.0)
}

/// Do what a verdict says. Returns whether the owner is needed (a card is filed).
pub fn apply(d: &Arc<Daemon>, sid: u64, self_pid: ProjectId, a: &Value, now: u64) -> bool {
    let say = |t: &str| {
        let _ = d.store.add_owner_message(sid, "agent", t, now_ms());
    };
    let mut kinds: Vec<&str> = vec![];
    let mut lines: Vec<String> = vec![];
    let mut needs: Option<Ask> = None;
    say(a["summary"].as_str().unwrap_or(""));

    if let Some(fa) = a.get("false_alarm").filter(|v| v.is_object()) {
        kinds.push("false_alarm");
        lines.push(format!(
            "false alarm {}: {}",
            fa["finding"].as_str().unwrap_or(""),
            fa["why"].as_str().unwrap_or("")
        ));
        if let Some(t) = fa.get("threshold_proposal").filter(|v| v.is_object()) {
            let key = fa["finding"].as_str().unwrap_or("threshold");
            lines.push(file(d, sid, self_pid, key, t));
        }
    }
    if let Some(list) = a["acted"].as_array() {
        kinds.push("acted");
        for x in list {
            let action = x["action"].as_str().unwrap_or("");
            let task = x["task"].as_u64().unwrap_or(0);
            let reason = x["reason"].as_str().unwrap_or("");
            let r = act_from(d, action, task, reason, false, x["from"].as_str());
            crate::attention::intervene(
                d,
                &format!("health_{action}"),
                Some(TaskId(task)),
                WHO,
                &format!(
                    "{}: {reason}",
                    r.as_ref()
                        .map_or_else(|e| format!("REFUSED, nothing done: {e}"), |o| o.clone())
                ),
                reason,
            );
            let _ = d.store.add_health(
                "action",
                action,
                Some(sid),
                &json!({"task": task, "reason": reason, "refused": r.is_err(), "result": format!("{r:?}")}).to_string(),
                now,
            );
            lines.push(match r {
                Ok(o) => format!("{action} #{task}: {o}"),
                Err(e) => format!("{action} #{task} refused: {e}"),
            });
        }
    }
    if let Some(list) = a["proposed"].as_array() {
        kinds.push("proposed");
        for x in list {
            let key = x["finding"].as_str().unwrap_or("").to_string();
            lines.push(file(d, sid, self_pid, &key, x));
        }
    }
    if let Some(n) = a.get("needs_owner").filter(|v| v.is_object()) {
        kinds.push("needs_owner");
        let question = n["question"].as_str().unwrap_or("");
        if only_carded(d, question) {
            lines.push(format!(
                "needs_owner refused: the question names only diagnoses or tasks that already \
                 wait for the owner (an open card or a pending approval); record them as known and end with your own findings: \
                 {question}"
            ));
        } else {
            // Steps the owner is to carry out on a machine, as data (task 1622); shown with the
            // recommendation, never run by MASON.
            let steps = mason_adapter_api::card::parse_steps(
                n.get("owner_steps"),
                "owner_steps",
                &mut vec![],
            );
            let strings = |k: &str| -> Vec<String> {
                n[k].as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(String::from))
                    .filter(|x| !x.trim().is_empty())
                    .collect()
            };
            needs = Some(Ask {
                alternatives: strings("alternatives"),
                evidence: strings("evidence"),
                steps,
                ..Ask::new(question, n["recommendation"].as_str().unwrap_or(""))
            });
        }
    }
    if let Some(f) = a.get("direct_fix").filter(|v| v.is_object()) {
        kinds.push("direct_fix");
        match direct_fix(d, sid, f, now) {
            Ok(line) => {
                lines.push(line.clone());
                needs = Some(Ask::new(
                    "A fix is ready on a branch and needs landing",
                    &line,
                ));
            }
            Err(why) => {
                lines.push(format!("direct fix refused: {why}"));
                if needs.is_none() {
                    needs = Some(Ask::new(
                        &format!("The direct fix was not made: {why}"),
                        a["summary"].as_str().unwrap_or(""),
                    ));
                }
            }
        }
    }
    // The recommendation with its steps, as the transcript and the health log show it.
    let recommendation = needs.as_ref().map(|n| {
        let mut rec = n.recommendation.clone();
        for (i, st) in n.steps.iter().enumerate() {
            rec.push_str(&format!("\n{}", crate::ownersteps::step_text(i, st)));
        }
        rec
    });
    if let Some(n) = &needs {
        say(&format!(
            "Needs you: {}\nRecommended: {}",
            n.question,
            recommendation.as_deref().unwrap_or("")
        ));
        let summary = a["summary"].as_str().unwrap_or("");
        lines.push(match file_card(d, sid, self_pid, n, summary, now) {
            Ok(task) => format!("card filed on #{task}"),
            Err(why) => format!("the card was not filed: {why}"),
        });
    }
    for l in &lines {
        let _ = d.store.add_owner_message(sid, "tool", l, now_ms());
    }
    let _ = d.store.add_health(
        "verdict",
        &kinds.join("+"),
        Some(sid),
        &json!({
            "summary": a["summary"], "outcomes": lines,
            "question": needs.as_ref().map(|n| n.question.clone()),
            "recommendation": recommendation,
        })
        .to_string(),
        now,
    );
    needs.is_some()
}

/// Most live proposals the prompt lists.
const LIVE_LISTED: usize = 20;

struct LiveProposal {
    task: u64,
    title: String,
    state: State,
    key: String,
    dedupe: String,
    body: String,
}

/// Each proposal row records its own finding as `key|title`. Other findings
/// handled by the same session need not concern this proposal.
fn live_proposals(d: &Arc<Daemon>) -> Vec<LiveProposal> {
    let rows = d.store.health_since(&["proposal"], 0).unwrap_or_default();
    let Ok(w) = d.world() else { return vec![] };
    let mut out: Vec<LiveProposal> = vec![];
    for r in rows {
        let Ok(task) = r.detail.parse::<u64>() else {
            continue;
        };
        let Some(t) = w.tasks.get(&TaskId(task)) else {
            continue;
        };
        if matches!(t.state, State::Landed | State::Canceled | State::Failed)
            || out.iter().any(|o| o.task == task)
        {
            continue;
        }
        let key = r.key.split_once('|').map_or(r.key.as_str(), |(k, _)| k);
        out.push(LiveProposal {
            task,
            title: t.title.clone(),
            state: t.state,
            key: key.to_string(),
            dedupe: r.key,
            body: t.body.clone(),
        });
    }
    out
}

/// Prompt section: the proposals already filed and still live, so a session cites one
/// instead of proposing the same cause again.
pub fn live_proposals_prompt(d: &Arc<Daemon>) -> String {
    let live = live_proposals(d);
    if live.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\n# Live proposals (already filed, not landed or canceled)\nDo not propose these again: \
         cite the number in your summary. A proposal in the same finding family is refused \
         if it shares a task number or cites the same source path in evidence. For a different \
         problem with that overlap, explain why in `differs`.\n",
    );
    for p in live.iter().rev().take(LIVE_LISTED) {
        let found = if p.key.is_empty() {
            String::new()
        } else {
            format!(" for `{}` (family `{}`)", p.key, health::family(&p.key))
        };
        s.push_str(&format!(
            "- #{} {:?} ({}){found}\n",
            p.task,
            p.title,
            mason_store::state_name(p.state)
        ));
    }
    if live.len() > LIVE_LISTED {
        s.push_str(&format!("- and {} older\n", live.len() - LIVE_LISTED));
    }
    s
}

/// Compare authored citations only. Session numbers and links added by
/// the daemon are not evidence about the affected task.
struct Citations {
    tasks: Vec<u64>,
    paths: Vec<String>,
}

impl Citations {
    fn new(key: &str, body: &str, evidence: &str) -> Self {
        static TASK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)(?:#|\btask +)([0-9]+)\b").unwrap()
        });
        let mut tasks: Vec<u64> = [body, evidence]
            .into_iter()
            .flat_map(|text| TASK.captures_iter(text))
            .filter_map(|c| c[1].parse().ok())
            .collect();
        // Numeric instances of task findings identify the affected task,
        // including the task whose step host is silent.
        if let Some((family, number)) = key.rsplit_once(':') {
            if family.starts_with("stuck:")
                || matches!(
                    family,
                    "provider-paused"
                        | "wait-base-red"
                        | "wait-owner"
                        | "wait-never"
                        | "remote-run-poll-stale"
                )
            {
                tasks.extend(number.parse::<u64>());
            }
        }
        let paths = mason_core::proposal::locators(evidence)
            .into_iter()
            .filter(|p| !p.contains(':'))
            .collect();
        Self { tasks, paths }
    }

    fn shared(&self, live: &LiveProposal) -> Option<String> {
        let (body, evidence) = live
            .body
            .split_once("\n\n## Evidence\n")
            .unwrap_or((&live.body, ""));
        let body = body
            .split("\n\n_Filed by the health session #")
            .next()
            .unwrap();
        let body = body.split("\n\nRelated: #").next().unwrap();
        let body = body.split("\n\nDiffers from #").next().unwrap();
        let other = Self::new(&live.key, body, evidence);
        if let Some(task) = self.tasks.iter().find(|t| other.tasks.contains(t)) {
            return Some(format!("task #{task}"));
        }
        self.paths
            .iter()
            .find(|p| other.paths.contains(p))
            .map(|p| format!("path `{p}`"))
    }
}

/// File one proposal to MASON's own project.
fn file(d: &Arc<Daemon>, sid: u64, pid: ProjectId, key: &str, x: &Value) -> String {
    let title = x["title"].as_str().unwrap_or("").trim().to_string();
    let dedupe = format!("{key}|{title}");
    let live = live_proposals(d);
    if live.iter().any(|p| p.dedupe == dedupe) {
        return format!("proposal for {key} already filed: {title:?}");
    }
    let body = x["body"].as_str().unwrap_or("");
    let evidence = x["evidence"].as_str().unwrap_or("");
    let differs = x["differs"].as_str().unwrap_or("").trim();
    let family = health::family(key);
    let mine = Citations::new(key, body, evidence);
    let mut related = None;
    for p in live
        .iter()
        .filter(|p| !key.is_empty() && health::family(&p.key) == family)
    {
        related.get_or_insert(p.task);
        if let Some(shared) = mine.shared(p) {
            if differs.is_empty() {
                return format!(
                    "proposal {title:?} not filed: #{} {:?} is live for the same family \
                     `{family}` (matched key `{}`, shared {shared}); cite it, or resubmit with \
                     `differs` saying why this is a different problem",
                    p.task, p.title, p.key
                );
            }
            related = Some(p.task);
            break;
        }
    }
    let note = match (related, differs.is_empty()) {
        (Some(task), true) => format!("\n\nRelated: #{task}"),
        (Some(task), false) => format!("\n\nDiffers from #{task}: {differs}"),
        (None, false) => format!("\n\nDiffers from the live proposal: {differs}"),
        (None, true) => String::new(),
    };
    let f = crate::proposals::Filing {
        from_task: None,
        project: pid,
        title: title.clone(),
        body: format!("{body}{note}\n\n_Filed by the health session #{sid} for finding `{key}`._"),
        evidence: evidence.to_string(),
        blocks_task: false,
        explored: false,
        estimate: None,
        lookback: None,
    };
    match crate::proposals::file_from_health(d, &f) {
        Ok(filed) => {
            let _ = d.store.add_health(
                "proposal",
                &dedupe,
                Some(sid),
                &filed.task.0.to_string(),
                now_ms(),
            );
            format!("filed proposal #{}: {title:?}", filed.task.0)
        }
        Err(e) => format!("proposal {title:?} not filed: {e}"),
    }
}

/// Prompt paragraph for a `stuck:host:<id>` finding: a hung step is not a failed task, so
/// `retry` is refused; these are the actions that apply.
const STUCK_HOST_GUIDANCE: &str = "\nFor a `stuck:host:<id>` finding (a step whose command \
    has been silent far longer than usual): `retry` does not apply, because only a failed \
    task is retried and this one is still in its step. Free the hung step with `acted`: \
    `restart_round` (the task and the reason, which becomes the note; for a task in its test \
    step it restarts from `test`, the default there, argument `from`) or `release_holder` \
    for a hung command host. The daemon refuses both on a task that is in a running landing \
    batch, is queued to land, waits for capacity or another task, or has a live run. A \
    refusal names the fact; record it, and do not try another action with the same effect.\n";

/// Why `retry` is refused for a task that is not failed.
fn retry_refusal(task: u64, state: State) -> String {
    let name = mason_store::state_name(state);
    if state.is_step() {
        format!(
            "#{task} is {name}; only a failed task is retried. For a hung step use \
             restart_round (from `test` for a task in its test step) or release_holder"
        )
    } else {
        format!("#{task} is {name}; only a failed task is retried")
    }
}

/// The step a `restart_round` starts again from. A task stuck in its test step has finished,
/// accepted code (it is only in `test` after its develop round was accepted), so it restarts
/// there unless the caller asks for `develop`; any other task restarts develop.
fn restart_target(state: State, from: Option<&str>) -> Result<&'static str, String> {
    match from.map(str::trim).filter(|f| !f.is_empty()) {
        Some("develop") => Ok("develop"),
        Some("test") if state == State::Testing => Ok("test"),
        Some("test") => Err("only a task in its test step restarts from `test`".into()),
        Some(other) => Err(format!("restart from `develop` or `test`, not {other:?}")),
        None if state == State::Testing => Ok("test"),
        None => Ok("develop"),
    }
}

/// One owner-safe action, as the owner could take it. `owner`: the owner chose it; otherwise it
/// is held to what an automated actor may do to a task that is making progress (decision 1447).
pub(crate) fn act(
    d: &Arc<Daemon>,
    action: &str,
    task: u64,
    reason: &str,
    owner: bool,
) -> Result<String, String> {
    act_from(d, action, task, reason, owner, None)
}

/// [`act`] with the step `restart_round` starts from (`develop` or `test`; none: the step the
/// task is in, when that is `test`, else `develop`).
pub(crate) fn act_from(
    d: &Arc<Daemon>,
    action: &str,
    task: u64,
    reason: &str,
    owner: bool,
    from: Option<&str>,
) -> Result<String, String> {
    if !HEALTH_ACTIONS.contains(&action) {
        return Err(format!("{action:?} is not an allowed action"));
    }
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w.tasks.get(&TaskId(task)).ok_or("no such task")?;
    let latest = crate::http::latest_run(&w, TaskId(task));
    match action {
        "retry" => {
            if t.state != State::Failed && t.state != State::NeedsAttention {
                return Err(retry_refusal(task, t.state));
            }
            drop(w);
            crate::http::retry_task(
                d,
                task,
                crate::http::RetryAsk {
                    seen: Some(latest),
                    auto: true,
                    ..Default::default()
                },
            )
            .map(|(to, step)| format!("retried from `{step}` ({})", mason_store::state_name(to)))
            .map_err(|(_, e)| e.0["error"].as_str().unwrap_or("refused").to_string())
        }
        "restart_round" => {
            // `mason task retry <id> --from develop --restart --message <reason>`: the round
            // starts again with the reason as its note.
            if !t.state.is_step() {
                return Err(format!(
                    "#{task} is {}; only a task in a step has a round to restart",
                    mason_store::state_name(t.state)
                ));
            }
            if reason.trim().is_empty() {
                return Err("a restart needs a note for the next round".into());
            }
            let to = restart_target(t.state, from)?;
            drop(w);
            crate::http::retry_task(
                d,
                task,
                crate::http::RetryAsk {
                    to: Some(to.into()),
                    seen: Some(latest),
                    restart: true,
                    message: Some(reason.to_string()),
                    auto: true,
                    ..Default::default()
                },
            )
            .map(|(to, step)| {
                format!(
                    "round restarted from `{step}` ({})",
                    mason_store::state_name(to)
                )
            })
            .map_err(|(_, e)| e.0["error"].as_str().unwrap_or("refused").to_string())
        }
        "unblock" => {
            drop(w);
            let who = d.cfg.owner_names.first().cloned().unwrap_or_default();
            crate::blockers::release(d, &who, TaskId(task), crate::blockers::Which::All)
                .map_err(|(_, e)| e)
        }
        "release_holder" => {
            // Stopping a progressing task's commands throws its work away as a restart does.
            if !owner {
                crate::restartguard::check(d, &w, t, mason_core::restart::Actor::Automated)?;
            }
            drop(w);
            let reg = mason_step_host::registry::Registry::new(d.cfg.hosts_dir());
            let mut stopped = 0;
            for h in reg.scan().unwrap_or_default() {
                let mine = crate::sweep::parse_host_id(&h.info.id).is_some_and(|(t, _)| t == task);
                if mine
                    && h.state == mason_step_host::registry::HostState::Running
                    && !crate::hung::is_agent_host(&h.info.id)
                {
                    d.stop_hosts(&h.info.id);
                    stopped += 1;
                }
            }
            if stopped == 0 {
                Err(format!("#{task} has no command host to stop"))
            } else {
                Ok(format!("stopped {stopped} command host(s) of #{task}"))
            }
        }
        _ => {
            if t.state != State::Failed {
                return Err(format!("#{task} is not failed"));
            }
            drop(w);
            crate::diagnose::start(d, TaskId(task), StepRunId(latest), true)
                .map_err(|e| format!("no diagnosis of #{task}: {e}"))?;
            Ok(format!(
                "diagnosis of #{task} started (at most {} per task)",
                crate::diagnose::MAX_PER_TASK
            ))
        }
    }
}

// ---- the direct fix --------------------------------------------------------------------------

/// Direct fixes tried so far that did not end well, today.
const MAX_FAILED_FIXES: usize = 2;

/// The branch of a session's direct fix.
pub fn fix_branch(sid: u64) -> String {
    format!("claude/health-{sid}")
}

/// Only when the daemon itself finds that nothing can land for MASON's own project. Makes a
/// writable worktree on `claude/health-<id>` from the base, lets the agent make the smallest
/// fix there, and hands the branch to the owner: nothing is pushed or landed from here.
fn direct_fix(d: &Arc<Daemon>, sid: u64, f: &Value, now: u64) -> Result<String, String> {
    let facts = gather(d, now);
    let why = health::cannot_land(&facts, &d.cfg.health.limits).ok_or(
        "the pipeline can still take in a task, so it can heal itself: propose the fix instead",
    )?;
    let rows = d
        .store
        .health_since(
            &["direct_fix", "direct_fix_failed"],
            now.saturating_sub(DAY_MS),
        )
        .unwrap_or_default();
    if rows
        .iter()
        .filter(|r| r.kind == "direct_fix_failed")
        .count()
        >= MAX_FAILED_FIXES
    {
        return Err("two direct fixes failed today; the owner decides".into());
    }
    let open = rows.iter().filter(|r| r.kind == "direct_fix").count()
        > rows
            .iter()
            .filter(|r| r.kind == "direct_fix_failed" || r.kind == "direct_fix_done")
            .count();
    if open {
        return Err("a direct fix is already under way".into());
    }
    let (_, project) = crate::proposals::self_project(d).ok_or("no project of MASON's own")?;
    let project = project.clone();
    let _ = d
        .store
        .add_health("direct_fix", &fix_branch(sid), Some(sid), &why, now);
    let result = make_fix(d, sid, &project, f);
    let kind = if result.is_ok() {
        "direct_fix_done"
    } else {
        "direct_fix_failed"
    };
    let _ = d.store.add_health(
        kind,
        &fix_branch(sid),
        Some(sid),
        &format!("{result:?}"),
        now_ms(),
    );
    result
}

fn make_fix(
    d: &Arc<Daemon>,
    sid: u64,
    p: &crate::config::ProjectCfg,
    f: &Value,
) -> Result<String, String> {
    let dir = d.cfg.data_dir.join("health").join(format!("fix-{sid}"));
    let _ = std::fs::create_dir_all(dir.parent().unwrap_or(&dir));
    let branch = fix_branch(sid);
    let base = p.base_ref();
    mason_landing::git::run(
        &p.path,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            &dir.to_string_lossy(),
            &base,
        ],
    )
    .map_err(|e| format!("the worktree could not be made: {e}"))?;
    let text = format!(
        "Make the smallest fix for this, in this worktree (branch {branch}), and commit it with \
         `git commit -s`. Do not push. It must pass fmt, clippy, the tests and the exit scripts \
         before it lands; run what you can. The fix:\n\n{}",
        f["summary"].as_str().unwrap_or("")
    );
    crate::sidepick::run(d, p, false, 0, |p, moved| {
        // A second attempt starts from the base again (task 4593).
        if !moved.is_empty() {
            let clean = mason_landing::git::run(&dir, &["reset", "--hard", "--quiet", &base])
                .and_then(|_| mason_landing::git::run(&dir, &["clean", "-fdq"]));
            if let Err(e) = clean {
                return (Err(format!("the worktree could not be reset: {e}")), None);
            }
        }
        let adapter = crate::jobs::adapter_for(d, p, &dir);
        let mut spec = SessionSpec::new(StepKind::Chat, &text, &dir);
        // Not an owner chat: no owner to offer choices to (task 2263).
        spec.tools = Some(vec![]);
        spec.model = crate::sidepick::account_model(d, &p.account);
        spec.env = p.agent_env.clone();
        spec.env.retain(|(k, _)| k != "MASON_TASK");
        spec.tool_timeout = Duration::from_secs(120);
        spec.deadline = Some(Duration::from_secs(1800));
        spec.run_key = Some(format!("health{sid}fix{moved}"));
        let mut h = match adapter.start(spec) {
            Ok(h) => h,
            Err(e) => return (Err(format!("the agent could not be started: {e}")), None),
        };
        let mut refused = None;
        while let Some(ev) = h.next_event() {
            if let AgentEvent::Finished(end) = ev {
                refused = crate::holds::hold_reason_of(&end);
                break;
            }
        }
        (Ok(()), refused)
    })?;
    let changed =
        mason_landing::git::run(&dir, &["diff", "--name-only", &format!("{base}...HEAD")])
            .map_err(|e| e.to_string())?;
    let files: Vec<&str> = changed.lines().filter(|l| !l.trim().is_empty()).collect();
    if files.is_empty() {
        return Err("the agent made no commit".into());
    }
    let protected: Vec<String> = files
        .iter()
        .filter_map(|f| crate::protect::protected_because(f, &[]).map(|why| format!("{f} ({why})")))
        .collect();
    let mut line = format!(
        "the fix is on branch {branch} in {} ({} file(s)); the daemon did not push or land it, and \
         did not run fmt, clippy, the tests or the exit scripts on it",
        dir.display(),
        files.len()
    );
    if !protected.is_empty() {
        // The daemon never lands this fix: it waits for the owner to push it, in every mode.
        line.push_str(&format!(
            "; it changes protected paths and waits for your approval: {}",
            protected.join(", ")
        ));
    }
    Ok(line)
}

// ---- views and history -------------------------------------------------------------------------

/// `mason health` / `GET /health`: the report as it is now, JSON.
pub fn report_json(d: &Arc<Daemon>, now: u64) -> Value {
    let (_, findings) = report(d, now);
    let l: &Limits = &d.cfg.health.limits;
    json!({
        "healthy": findings.is_empty(),
        "findings": findings.iter().map(finding_json).collect::<Vec<_>>(),
        "interval_m": d.cfg.health.interval_m,
        "cooldown_h": l.cooldown_ms / 3_600_000,
        "session": open_session(d).map(|s| s.id),
        "slow_views": d.slow_views.json(now),
    })
}

/// `mason health history`: what self-correction did, newest first.
pub fn history_json(d: &Daemon, n: usize) -> Value {
    let rows = d.store.health_recent(n.max(1) * 4).unwrap_or_default();
    let shown: Vec<Value> = rows
        .iter()
        .filter(|r| {
            matches!(
                r.kind.as_str(),
                "check"
                    | "session"
                    | "verdict"
                    | "action"
                    | "proposal"
                    | "direct_fix"
                    | "direct_fix_done"
                    | "direct_fix_failed"
                    | "update_failed"
                    | "update_ok"
            )
        })
        .take(n)
        .map(|r| {
            json!({"id": r.id, "at_ms": r.at_ms, "kind": r.kind, "key": r.key,
                   "session": r.session, "detail": r.detail})
        })
        .collect();
    json!({"history": shown})
}

#[cfg(test)]
mod stuck_host_tests {
    use super::*;

    #[test]
    fn guidance_names_the_actions() {
        assert!(STUCK_HOST_GUIDANCE.contains("restart_round"));
        assert!(STUCK_HOST_GUIDANCE.contains("release_holder"));
        assert!(STUCK_HOST_GUIDANCE.contains("`test`"));
    }

    #[test]
    fn retry_refusal_names_restart_round_for_a_step() {
        let e = retry_refusal(7, State::Testing);
        assert!(e.contains("only a failed task is retried"), "{e}");
        assert!(
            e.contains("restart_round") && e.contains("release_holder"),
            "{e}"
        );
        assert!(!retry_refusal(7, State::Failed).contains("restart_round"));
    }
}

#[cfg(test)]
mod load_tests {
    use super::*;

    #[derive(Debug)]
    struct Fixed(u32, &'static str);

    impl CpuSource for Fixed {
        fn busy_pct(&self) -> Option<u32> {
            Some(self.0)
        }
        fn source(&self) -> &'static str {
            self.1
        }
    }

    #[test]
    fn load_reading_carries_the_source() {
        let busy = Fixed(100, "assumed-busy");
        assert_eq!(
            load_reading(Some(&busy), None),
            (Some(100), Some("assumed-busy"))
        );
        let mach = Fixed(40, "mach");
        assert_eq!(load_reading(Some(&mach), None), (Some(40), Some("mach")));
    }

    #[test]
    fn file_reading_is_called_file() {
        let dir = std::env::temp_dir().join(format!("mason-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("cpu");
        std::fs::write(&f, "37\n").unwrap();
        assert_eq!(load_reading(None, Some(f)), (Some(37), Some("file")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restart_round_starts_from_the_step_the_task_is_stuck_in() {
        use super::restart_target;
        assert_eq!(restart_target(State::Testing, None), Ok("test"));
        assert_eq!(restart_target(State::Testing, Some("test")), Ok("test"));
        assert_eq!(
            restart_target(State::Testing, Some("develop")),
            Ok("develop")
        );
        assert_eq!(restart_target(State::Developing, None), Ok("develop"));
        assert_eq!(
            restart_target(State::Developing, Some("develop")),
            Ok("develop")
        );
        assert!(restart_target(State::Developing, Some("test")).is_err());
        assert!(restart_target(State::Testing, Some("land")).is_err());
    }
}

#[cfg(test)]
mod batch_silence_tests {
    use super::*;

    #[test]
    fn silence_is_the_shorter_of_the_two() {
        assert_eq!(batch_silence(None, 7), 7);
        assert_eq!(batch_silence(Some(3), 7), 3);
        assert_eq!(batch_silence(Some(9), 7), 7);
    }

    #[test]
    fn moving_below_the_limit_only() {
        assert!(batch_moving(Some(BATCH_MOVING_MS - 1)));
        assert!(!batch_moving(Some(BATCH_MOVING_MS)));
        assert!(!batch_moving(None));
    }
}
