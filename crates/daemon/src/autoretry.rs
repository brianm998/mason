// SPDX-License-Identifier: GPL-3.0-or-later

//! Retrying failures outside the code by itself (s247, decision 0242).
//!
//! A task that failed with class `outside` (a lost host, a fetch that timed out, a refused push,
//! an unreachable API, a run that mostly waited in queues) is retried from the failed step on a
//! backoff: 2 minutes after the failure, 10 minutes after the next one, 60 minutes after the one
//! after (`auto_retry_delays`, #2095). A fourth outside failure within 24 hours stays failed and
//! raises the usual alert; the recovery entry point (`recovery::on_stuck`) sends an agent to it
//! (task 1111). The class comes from the typed cause recorded where the failure was raised
//! (`FailCause`); the reason's text decides only for an event logged without one.
//! The retries are counted in the store (`auto_retries`), so a restart neither forgets nor
//! repeats one. Failures about the code are never retried here.
//!
//! Three or more tasks failing outside with the same normalised reason within ten minutes are
//! one host-wide event: one alert (attention.rs asks [`bursts`]), and when the reason is a failed
//! fetch their retries wait until a fetch works. Network failures are one such event whatever
//! their wording ([`outage`], #1185).

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_core::*;
use mason_engine::World;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// What is due for a task that failed outside the code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// Retry at this time (ms); it has not come yet.
    At(u64),
    /// Retry now.
    Now,
    /// Enough retries were made in the window: the task stays failed.
    GiveUp,
}

/// `done`: the automatic retries made inside the window. The n-th retry comes `delays[n]` after
/// the failure it follows.
pub fn due(delays: &[Duration], done: usize, failed_at_ms: u64, now: u64) -> Due {
    let Some(delay) = delays.get(done) else {
        return Due::GiveUp;
    };
    let at = failed_at_ms + delay.as_millis() as u64;
    if now >= at {
        Due::Now
    } else {
        Due::At(at)
    }
}

/// A failure outside the code, as far as grouping needs.
#[derive(Clone, Debug)]
pub struct Failed {
    pub task: u64,
    pub project: ProjectId,
    pub reason: String,
    pub at_ms: u64,
}

/// A group of `min` or more failures with the same normalised reason inside `window`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Burst {
    pub reason: String,
    pub tasks: Vec<u64>,
}

pub fn bursts(failed: &[Failed], now: u64, window: Duration, min: usize) -> Vec<Burst> {
    let since = now.saturating_sub(window.as_millis() as u64);
    let mut groups: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for f in failed.iter().filter(|f| f.at_ms >= since) {
        groups
            .entry(mason_testing::basered::normalise(&f.reason))
            .or_default()
            .push(f.task);
    }
    groups
        .into_iter()
        .filter(|(_, t)| t.len() >= min)
        .map(|(reason, mut tasks)| {
            tasks.sort_unstable();
            Burst { reason, tasks }
        })
        .collect()
}

/// A burst whose reason is a failed fetch is held until a fetch works.
fn is_fetch(reason: &str) -> bool {
    reason.contains("fetch")
}

/// The class of a failed task; one logged without a class is classified from its reason.
fn class_of(t: &Task) -> Option<FailClass> {
    class_from(
        t.state,
        t.failure_cause,
        t.failure_class,
        t.failure.as_deref(),
    )
}

/// The cause decides; an event with none keeps its logged class, and one with neither is
/// classified from its reason.
fn class_from(
    state: State,
    cause: Option<FailCause>,
    class: Option<FailClass>,
    reason: Option<&str>,
) -> Option<FailClass> {
    cause
        .map(|c| c.class())
        .or(class)
        .or_else(|| Some(FailClass::classify(state, reason?)))
}

/// The projects whose base is frozen right now.
fn frozen_projects(d: &Daemon) -> Vec<String> {
    d.store
        .freezes()
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.project)
        .collect()
}

/// Whether the automatic retry looks at this failed task: it failed outside the code, or it
/// failed on a red base whose freeze has lifted (#2921). A base-red task is never retried while
/// its project is frozen.
fn eligible(d: &Daemon, t: &Task, frozen: &[String]) -> bool {
    if t.state != State::Failed {
        return false;
    }
    if t.failure_cause == Some(FailCause::BaseRed) {
        return d
            .project(t.project)
            .is_some_and(|p| !frozen.contains(&p.id));
    }
    class_of(t) == Some(FailClass::Outside)
}

/// What an attempt looked at: the task's head, the base tip and the failure's signature. A retry
/// that would meet all three again would fail the same way (#2921).
fn fingerprint(d: &Daemon, project: ProjectId, task: u64, reason: &str) -> String {
    let (head, base) = d.project(project).map_or_else(Default::default, |p| {
        let rev = |r: &str| {
            mason_landing::git::run(&p.path, &["rev-parse", r])
                .map(|c| c.trim().to_string())
                .unwrap_or_default()
        };
        let base = rev(&p.base);
        // A task with no branch yet is at the base: the retry itself starts the step that makes
        // the branch there, and that is no change a repeat should count (a retry that began and
        // failed again without a commit met the same head).
        let head = Some(rev(&p.branch(task))).filter(|h| !h.is_empty());
        (head.unwrap_or_else(|| base.clone()), base)
    });
    format!("{head}|{base}|{}", crate::health::signature(reason))
}

/// The marker a recorded attempt's reason carries before its fingerprint.
const FP_MARK: &str = "\n\u{1}fp:";

/// Whether the last automatic attempt inside the window met this same head, base tip and
/// failure signature.
fn unchanged(d: &Daemon, project: ProjectId, task: u64, reason: &str, since: u64) -> bool {
    let last = d
        .store
        .auto_retry_reasons_since(task, since)
        .unwrap_or_default()
        .pop()
        .and_then(|r| r.split_once(FP_MARK).map(|(_, fp)| fp.to_string()));
    last.is_some_and(|fp| fp == fingerprint(d, project, task, reason))
}

/// The tasks that failed outside the code, newest state: class `outside`, in a project that has
/// not turned automatic retries off.
fn candidates(d: &Daemon, w: &World) -> Vec<(Failed, bool)> {
    let frozen = frozen_projects(d);
    w.tasks
        .values()
        .filter(|t| eligible(d, t, &frozen))
        .filter_map(|t| {
            let on = d
                .project(t.project)
                .is_some_and(|p: &ProjectCfg| p.auto_retry);
            Some((
                Failed {
                    task: t.id.0,
                    project: t.project,
                    reason: t.failure.clone()?,
                    at_ms: t.state_entered_at.0,
                },
                on,
            ))
        })
        .collect()
}

/// Every burst among the tasks failed outside the code right now (for the alert).
pub fn current_bursts(d: &Daemon, w: &World) -> Vec<Burst> {
    let failed: Vec<Failed> = candidates(d, w).into_iter().map(|(f, _)| f).collect();
    bursts(&failed, now_ms(), d.cfg.burst_window, d.cfg.burst_min)
}

/// What the one host-wide outage entry groups every network failure under.
const OUTAGE: &str = "network outage";

/// Is the reason of a failed task a network failure? As narrow as for a suite's log: a timeout
/// alone does not say the network was away.
fn is_network_failure(reason: &str) -> bool {
    reason.contains(crate::net::SUITE_REASON)
        || reason.contains(mason_core::AGENT_UNREACHABLE)
        || crate::net::log_failure(reason).is_some()
        || crate::net::certificate_failure(reason).is_some()
}

/// The one alert of a network outage; `certificate` is git's or curl's line when a certificate
/// did not verify, which waiting may not cure.
fn outage_text(minutes: u64, tasks: &[u64], certificate: Option<&str>) -> String {
    let tasks = if tasks.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = tasks.iter().map(|t| format!("#{t}")).collect();
        format!("; tasks touched: {}", list.join(", "))
    };
    let mut text = format!(
        "Network outage: several network failures within {minutes} minutes{tasks}. Landing waits and retries by itself"
    );
    if let Some(line) = certificate {
        text.push_str(&format!(
            ". A certificate does not verify, which waiting may not cure: {line}"
        ));
    }
    text
}

/// The network failures inside the window as one burst, whatever their project or wording:
/// `events` are the failures the daemon met (`(when, task or 0)`), `failed` the tasks that
/// failed outside the code. `None` with fewer than `min` (#1185).
pub fn outage(
    events: &[(u64, u64)],
    failed: &[Failed],
    now: u64,
    window: Duration,
    min: usize,
) -> Option<Burst> {
    let one = |task: u64, at_ms: u64| Failed {
        task,
        project: ProjectId(0),
        reason: OUTAGE.into(),
        at_ms,
    };
    let all: Vec<Failed> = events
        .iter()
        .map(|(at, task)| one(*task, *at))
        .chain(
            failed
                .iter()
                .filter(|f| is_network_failure(&f.reason))
                .map(|f| one(f.task, f.at_ms)),
        )
        .collect();
    let mut b = bursts(&all, now, window, min).pop()?;
    b.tasks.retain(|t| *t != 0);
    b.tasks.dedup();
    Some(b)
}

/// The alerts about failures outside the code that come in groups, and the failed tasks the
/// outage entry covers (they get no alert of their own meanwhile).
pub fn burst_alerts(d: &Daemon, w: &World) -> (Vec<(String, String, String)>, Vec<u64>) {
    let mut failed: Vec<Failed> = candidates(d, w).into_iter().map(|(f, _)| f).collect();
    let (now, window, min) = (now_ms(), d.cfg.burst_window, d.cfg.burst_min);
    let minutes = window.as_secs() / 60;
    let mut out = vec![];
    let mut covered = vec![];
    if let Some(b) = outage(&d.net.all(), &failed, now, window, min) {
        // A certificate failure may last, so the owner is shown the line (#4117): from a failed
        // task's reason, or from a batch held for it.
        let since = now.saturating_sub(window.as_millis() as u64);
        let held = d.store.batches(None, 20).unwrap_or_default();
        let certificate = failed
            .iter()
            .map(|f| f.reason.as_str())
            .chain(
                held.iter()
                    .filter(|b| b.finished_at.is_some_and(|t| t >= since))
                    .map(|b| b.note.as_str()),
            )
            .find_map(crate::net::certificate_failure);
        out.push((
            "network-outage".to_string(),
            "environment".to_string(),
            outage_text(minutes, &b.tasks, certificate.as_deref()),
        ));
        failed.retain(|f| !is_network_failure(&f.reason));
        covered = b.tasks;
    }
    for b in bursts(&failed, now, window, min) {
        let key: u64 = b.reason.bytes().fold(0xcbf2_9ce4_8422_2325, |h, c| {
            (h ^ u64::from(c)).wrapping_mul(0x0100_0000_01b3)
        });
        out.push((
            format!("outside-burst:{key:016x}"),
            "environment".to_string(),
            format!(
                "{} tasks failed outside the code with the same reason within {minutes} minutes: {}",
                b.tasks.len(),
                b.reason
            ),
        ));
    }
    (out, covered)
}

/// What `mason task show` says about a failed task: retries made in the window, and when the
/// next one is due (`None`: none will be made).
pub fn status(d: &Daemon, t: &Task) -> Option<(usize, Option<u64>)> {
    if !eligible(d, t, &frozen_projects(d)) {
        return None;
    }
    let on = d.project(t.project).is_some_and(|p| p.auto_retry);
    let since = now_ms().saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    let done = d
        .store
        .auto_retries_since(t.id.0, since)
        .unwrap_or_default()
        .len();
    if !on {
        return Some((done, None));
    }
    let reason = t.failure.as_deref().unwrap_or_default();
    if done > 0 && unchanged(d, t.project, t.id.0, reason, since) {
        return Some((done, None));
    }
    match due(
        &d.cfg.auto_retry_delays,
        done,
        t.state_entered_at.0,
        now_ms(),
    ) {
        Due::GiveUp => Some((done, None)),
        Due::At(at) => Some((done, Some(at))),
        Due::Now => Some((done, Some(now_ms()))),
    }
}

/// Whether a failed task has an automatic retry coming (so the "failed" alert waits).
pub fn pending(d: &Daemon, t: &Task) -> bool {
    status(d, t).is_some_and(|(_, next)| next.is_some())
}

/// One pass: retry what is due.
pub fn pass(d: &Arc<Daemon>) {
    // Stuck batches, bursts and tasks told to wait are looked after first (s1176).
    crate::diagcause::pass(d);
    // A hand-off nobody answered, and a base-fix task that failed (#2922).
    crate::fallback::ttl_pass(d, now_ms());
    crate::fallback::fix_task_pass(d, now_ms());
    let Ok(w) = d.world() else { return };
    let now = now_ms();
    // Tasks that failed waiting on a blocking proposal that has since landed (#1721).
    crate::proposals::resume_filers(d, &w);
    let cands = candidates(d, &w);
    let failed: Vec<Failed> = cands.iter().map(|(f, _)| f.clone()).collect();
    // A burst of failed fetches is held until one fetch works.
    let mut held: Vec<u64> = vec![];
    for b in bursts(&failed, now, d.cfg.burst_window, d.cfg.burst_min) {
        if !is_fetch(&b.reason) {
            continue;
        }
        let Some(f) = failed.iter().find(|f| f.task == b.tasks[0]) else {
            continue;
        };
        if d.fetch_remote(f.project).is_err() {
            held.extend(b.tasks);
        }
    }
    let since = now.saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    for (f, on) in cands {
        if !on || held.contains(&f.task) {
            continue;
        }
        // A diagnosis of the cause is running or its card is open: it decides what happens next.
        let done = d
            .store
            .auto_retries_since(f.task, since)
            .unwrap_or_default()
            .len();
        // A moved head or base tip is a new attempt, not a repeat: the diagnosis a repeat of the
        // old signature started does not hold it back (#2921).
        if crate::diagcause::held(d, f.task)
            && (done == 0 || unchanged(d, f.project, f.task, &f.reason, since))
        {
            continue;
        }
        match due(&d.cfg.auto_retry_delays, done, f.at_ms, now) {
            Due::Now => {}
            // The retries are used up: the task stays failed, and an agent looks at it (task 1111).
            Due::GiveUp => {
                crate::recovery::on_stuck(d, TaskId(f.task), crate::recovery::Cause::GaveUp);
                continue;
            }
            Due::At(_) => continue,
        }
        // Nothing changed since the last attempt (task head, base tip, failure signature): another
        // would fail the same way, so the failure goes to recovery (#2921).
        if done > 0 && unchanged(d, f.project, f.task, &f.reason, since) {
            crate::recovery::on_stuck(d, TaskId(f.task), crate::recovery::Cause::GaveUp);
            continue;
        }
        let latest = crate::http::latest_run(&w, TaskId(f.task));
        // A retry the guard refuses (the owner got there first) is not counted. It is counted
        // right after it is made; a crash between the two costs at most one retry more.
        let ask = crate::http::RetryAsk {
            seen: Some(latest),
            auto: true,
            ..Default::default()
        };
        let fp = fingerprint(d, f.project, f.task, &f.reason);
        let noted = format!("{}{FP_MARK}{fp}", f.reason);
        match crate::http::retry_task(d, f.task, ask) {
            Ok((to, step)) => {
                if let Err(e) = d.store.record_auto_retry(f.task, now, &noted) {
                    tracing::warn!(task = f.task, "could not record the automatic retry: {e}");
                }
                tracing::info!(task = f.task, ?to, %step, "automatic retry after a failure outside the code");
            }
            Err(e) => {
                // The owner got there first: nothing to do. Any other refusal ends the automatic
                // retry: it is recorded (so the failed alert shows) and goes to recovery.
                if e.1 .0.to_string().contains("already retried") {
                    continue;
                }
                tracing::warn!(task = f.task, "automatic retry refused: {}", e.1 .0);
                if let Err(e) = d.store.record_auto_retry(f.task, now, &noted) {
                    tracing::warn!(task = f.task, "could not record the automatic retry: {e}");
                }
                crate::recovery::on_stuck(d, TaskId(f.task), crate::recovery::Cause::GaveUp);
            }
        }
    }
}

pub fn spawn(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "auto-retry", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        let tick = d.cfg.auto_retry_tick;
        drop(d);
        // Wait one tick before the first pass, so a freshly started daemon (or a test world)
        // is not raced by an asynchronous pass.
        crate::bg::sleep(tick);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        pass(&d);
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outage_alert_shows_the_certificate_line() {
        let line = "curl: (60) SSL certificate problem: unable to get local issuer certificate";
        let note =
            format!("waiting for the network: suite `x`: could not reach the network: {line}");
        let found = crate::net::certificate_failure(&note);
        assert_eq!(found.as_deref(), Some(line));
        let text = outage_text(10, &[7], found.as_deref());
        assert!(
            text.contains("tasks touched: #7") && text.ends_with(line),
            "{text}"
        );
        assert!(!outage_text(10, &[], None).contains("certificate"));
    }

    #[test]
    fn a_failure_logged_without_a_class_is_classified_from_its_reason() {
        let f = State::Failed;
        let lost = Some("the step host was lost 3 times");
        assert_eq!(class_from(f, None, None, lost), Some(FailClass::Outside));
        let red = Some("still red after 3 rounds");
        assert_eq!(class_from(f, None, None, red), Some(FailClass::Code));
        assert_eq!(class_from(f, None, None, None), None);
    }

    fn secs(s: &[u64]) -> Vec<Duration> {
        s.iter().map(|n| Duration::from_secs(*n)).collect()
    }

    #[test]
    fn the_first_retry_waits_ten_minutes_the_second_sixty_and_a_third_failure_stays() {
        let delays = secs(&[600, 3600]);
        let t0 = 1_000_000;
        assert_eq!(due(&delays, 0, t0, t0 + 599_000), Due::At(t0 + 600_000));
        assert_eq!(due(&delays, 0, t0, t0 + 600_000), Due::Now);
        assert_eq!(due(&delays, 1, t0, t0 + 3_599_000), Due::At(t0 + 3_600_000));
        assert_eq!(due(&delays, 1, t0, t0 + 3_600_000), Due::Now);
        assert_eq!(due(&delays, 2, t0, t0 + 9_999_999_999), Due::GiveUp);
    }

    #[test]
    fn network_failures_of_any_wording_are_one_outage() {
        let f = |task: u64, reason: &str, at_ms: u64| Failed {
            task,
            project: ProjectId(task % 2),
            reason: reason.into(),
            at_ms,
        };
        let now = 10_000_000;
        let window = Duration::from_secs(600);
        let list = vec![
            f(
                1,
                "landing failed: Could not resolve hostname github.com",
                now,
            ),
            f(2, "suite `x` could not reach the network: x", now),
            f(3, "the step host was lost 2 times", now),
        ];
        assert_eq!(outage(&[], &list, now, window, 3), None);
        let b = outage(&[(now, 0), (now - 700_000, 9)], &list, now, window, 3).unwrap();
        assert_eq!(b.tasks, vec![1, 2]);
    }

    #[test]
    fn three_failures_with_one_reason_inside_the_window_are_one_burst() {
        let f = |task: u64, reason: &str, at_ms: u64| Failed {
            task,
            project: ProjectId(0),
            reason: reason.into(),
            at_ms,
        };
        let now = 10_000_000;
        let list = vec![
            f(
                1,
                "fetching the remote failed (git fetch --prune origin timed out after 120 s)",
                now - 1000,
            ),
            f(
                2,
                "fetching the remote failed (git fetch --prune origin timed out after 90 s)",
                now - 2000,
            ),
            f(
                3,
                "fetching the remote failed (git fetch --prune origin timed out after 300 s)",
                now - 3000,
            ),
            f(4, "the step host was lost 2 times", now - 1000),
            // Too old to count.
            f(
                5,
                "fetching the remote failed (git fetch --prune origin timed out after 5 s)",
                now - 700_000,
            ),
        ];
        let b = bursts(&list, now, Duration::from_secs(600), 3);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(b[0].tasks, vec![1, 2, 3]);
        assert!(is_fetch(&b[0].reason));
        assert!(bursts(&list, now, Duration::from_secs(600), 4).is_empty());
    }
}

#[cfg(test)]
mod agent_outage_tests {
    use super::*;

    #[test]
    fn several_tasks_waiting_for_their_api_make_one_outage() {
        let now = 1_000_000;
        let events = [(now - 3, 1), (now - 2, 2), (now - 1, 3), (now, 2)];
        let b = outage(&events, &[], now, Duration::from_secs(600), 3).unwrap();
        assert_eq!(b.tasks, vec![1, 2, 3]);
    }

    #[test]
    fn an_agent_that_gave_up_on_the_network_counts_as_one() {
        assert!(is_network_failure(
            "the agent failed: the agent could not reach its API after waiting 600 s: x"
        ));
        assert!(!is_network_failure("the agent failed: API Error: 401"));
    }
}
