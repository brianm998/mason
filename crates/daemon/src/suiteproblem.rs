// SPDX-License-Identifier: GPL-3.0-or-later

//! A suite that fails for a machine reason in several tasks is one problem (decision 4648).
//!
//! A test step records each stop of a suite that no task's code explains by itself: a memory
//! limit stop, or a run that could give no result. A second task of the project that shares no
//! changed file with the first, and the same suite stopped the same way at the merge base, open
//! one problem (`limit:<project>:<suite>` or `noresult:<project>:<suite>`). While it is open the
//! tasks that hit it, and those about to run the suite, wait in their test step
//! (`suites::judge::suite_hold`, wait class `suite-problem`). This module keeps the record and
//! says when the holds end. Nothing here makes a red green: a held task runs the suite again.

use crate::daemon::{now_ms, Daemon};
use mason_core::*;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

/// The longest a problem holds tasks. A hold that nothing else clears ends here.
pub const HOLD_MAX_MS: u64 = 24 * 3_600_000;
/// How long a stop is remembered while waiting for a second task.
const STOP_KEPT_MS: u64 = 7 * 24 * 3_600_000;
/// The wait class of a held task.
pub const WAIT_CLASS: &str = "suite-problem";

/// The reason a task that failed for a machine problem is recorded as retried with.
pub const RETRY_REASON: &str = "suite problem: retried to wait for the suite's machine problem";

static LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Limit,
    NoResult,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Limit => "limit",
            Kind::NoResult => "noresult",
        }
    }

    /// The cause a task that ends for this problem fails with.
    pub fn cause(self) -> FailCause {
        match self {
            Kind::Limit => FailCause::MemoryLimit,
            Kind::NoResult => FailCause::CheckNoResult,
        }
    }
}

/// The key of a problem.
pub fn key(kind: Kind, project: &str, suite: &str) -> String {
    format!("{}:{project}:{suite}", kind.word())
}

/// The title of the one fix task.
pub fn title(kind: Kind, suite: &str) -> String {
    match kind {
        Kind::Limit => format!("`{suite}` is stopped at the memory limit in unrelated tasks"),
        Kind::NoResult => format!("`{suite}` gives no result in unrelated tasks"),
    }
}

/// How a suite runs: what a change of its limit or its definition changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shape {
    /// The effective memory limit (0: none).
    pub limit_mb: u64,
    /// The suite's command and build.
    pub entry: String,
}

/// The suite as `def` runs it on this machine; `None` when `def` has no such suite.
pub fn shape(def: &mason_definition::Definition, suite: &str) -> Option<Shape> {
    use mason_step_host::memory::{limit_for, LIMIT_ENV};
    let s = def.testing.suites.iter().find(|s| s.name == suite)?;
    let env: Vec<(String, String)> = s
        .memory_limit_mb
        .map(|mb| (LIMIT_ENV.to_string(), mb.to_string()))
        .into_iter()
        .collect();
    Some(Shape {
        limit_mb: limit_for(&env),
        entry: format!("{}\n{:?}", s.command, s.build),
    })
}

/// One stop of a suite in a task's test step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub suite: String,
    pub kind: Kind,
    /// What two stops must share to be one reason; empty for a limit stop.
    pub sig: String,
    pub shape: Shape,
    pub task: u64,
    /// The test step's name, to retry the task into.
    pub step: String,
    /// The files the task changed.
    pub files: Vec<String>,
    /// The failure reason the task gets.
    pub reason: String,
    pub at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Open,
    /// The cause is gone: the tasks are retried.
    Released,
    /// The owner canceled the fix task.
    Dismissed,
    /// Nothing cleared it in [`HOLD_MAX_MS`].
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub suite: String,
    pub kind: Kind,
    pub sig: String,
    pub shape: Shape,
    pub reason: String,
    /// `(task, test step)` of every task that met it.
    pub tasks: Vec<(u64, String)>,
    pub fix: Option<u64>,
    /// The base commit the suite was last run at.
    pub base: String,
    pub opened_ms: u64,
    pub checked_ms: u64,
    pub status: Status,
    pub why: String,
}

impl Problem {
    /// Whether this is the problem of `stop`'s suite, reason and way of running.
    pub fn covers(&self, suite: &str, kind: Kind, sig: &str, shape: &Shape) -> bool {
        self.suite == suite && self.kind == kind && self.sig == sig && self.shape == *shape
    }

    /// The line a held task waits with.
    pub fn text(&self, project: &str) -> String {
        let tasks: Vec<String> = self.tasks.iter().map(|(t, _)| format!("#{t}")).collect();
        let fix = self
            .fix
            .map_or(String::new(), |n| format!("; fix: task #{n}"));
        format!(
            "Machine problem {}: suite `{}` {} in tasks {}{fix}",
            key(self.kind, project, &self.suite),
            self.suite,
            match self.kind {
                Kind::Limit => "is stopped at the memory limit",
                Kind::NoResult => "gives no result",
            },
            tasks.join(", ")
        )
    }
}

/// A base run that gave a result: the stops at this base were not the machine's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refuted {
    pub suite: String,
    pub kind: Kind,
    pub sig: String,
    pub shape: Shape,
    pub base: String,
    pub at_ms: u64,
}

/// What a project knows about its suites' stops.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    pub stops: Vec<Stop>,
    pub problems: Vec<Problem>,
    pub refuted: Vec<Refuted>,
}

impl Book {
    /// The open problem of this suite, reason and way of running.
    pub fn open(&self, suite: &str, kind: Kind, sig: &str, shape: &Shape) -> Option<&Problem> {
        self.problems
            .iter()
            .find(|p| p.status == Status::Open && p.covers(suite, kind, sig, shape))
    }

    /// Whether a problem like this one ended without its cause going away: it is not opened
    /// again for [`HOLD_MAX_MS`], and its tasks fail as they would alone.
    pub fn given_up(&self, stop: &Stop, now: u64) -> bool {
        self.problems.iter().any(|p| {
            matches!(p.status, Status::Dismissed | Status::Expired)
                && p.covers(&stop.suite, stop.kind, &stop.sig, &stop.shape)
                && now.saturating_sub(p.opened_ms) < 2 * HOLD_MAX_MS
        })
    }

    /// Keep `stop`, once per task, and forget old ones.
    pub fn record(&mut self, stop: Stop) {
        let now = stop.at_ms;
        self.stops.retain(|s| {
            now.saturating_sub(s.at_ms) < STOP_KEPT_MS
                && !(s.task == stop.task && s.suite == stop.suite)
        });
        self.stops.push(stop);
        self.refuted
            .retain(|r| now.saturating_sub(r.at_ms) < STOP_KEPT_MS);
        self.problems
            .retain(|p| p.status == Status::Open || now.saturating_sub(p.opened_ms) < STOP_KEPT_MS);
    }
}

/// Two tasks that changed no common file.
pub fn unrelated(a: &[String], b: &[String]) -> bool {
    !a.iter().any(|f| b.contains(f))
}

/// An earlier stop of the same suite, for the same reason, in another task that shares no
/// changed file with `new`'s.
pub fn earlier_unrelated<'a>(stops: &'a [Stop], new: &Stop) -> Option<&'a Stop> {
    stops.iter().find(|s| {
        s.task != new.task
            && s.suite == new.suite
            && s.kind == new.kind
            && s.sig == new.sig
            && s.shape == new.shape
            && unrelated(&s.files, &new.files)
    })
}

/// Whether an open problem has ended, and why. `fix` is the fix task's state, `current` how the
/// project's definition runs the suite now.
pub fn ended(
    p: &Problem,
    now: u64,
    fix: Option<State>,
    current: Option<&Shape>,
) -> Option<(Status, String)> {
    let n = p.fix.unwrap_or(0);
    match fix {
        Some(State::Landed) => return Some((Status::Released, format!("fix #{n} landed"))),
        Some(State::Canceled) => {
            return Some((Status::Dismissed, format!("fix #{n} was canceled")))
        }
        _ => {}
    }
    match current {
        None => return Some((Status::Released, "the suite was taken out".into())),
        Some(s) if s.limit_mb != p.shape.limit_mb => {
            return Some((
                Status::Released,
                format!("the memory limit changed to {} MB", s.limit_mb),
            ))
        }
        Some(s) if s.entry != p.shape.entry => {
            return Some((Status::Released, "the suite's definition changed".into()))
        }
        _ => {}
    }
    (now.saturating_sub(p.opened_ms) >= HOLD_MAX_MS).then(|| {
        (
            Status::Expired,
            format!("nothing cleared it in {} h", HOLD_MAX_MS / 3_600_000),
        )
    })
}

fn meta_key(project: &str) -> String {
    format!("suite_problems:{project}")
}

/// The project's record.
pub fn book(d: &Daemon, project: &str) -> Book {
    d.store
        .meta(&meta_key(project))
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

/// Read, change and write the project's record.
pub fn update<T>(d: &Daemon, project: &str, f: impl FnOnce(&mut Book) -> T) -> T {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut b = book(d, project);
    let before = b.clone();
    let out = f(&mut b);
    if b != before {
        if let Ok(v) = serde_json::to_string(&b) {
            if let Err(e) = d
                .store
                .edit_meta(&meta_key(project), move |_| Some(v.clone()))
            {
                tracing::warn!("the suite problems of {project} could not be kept: {e}");
            }
        }
    }
    out
}

/// Retry, into its test step, a task that failed for a problem of this kind.
pub fn retry_failed(d: &Arc<Daemon>, task: u64, step: &str, kind: Kind) {
    let due = d.world().is_ok_and(|w| {
        w.tasks
            .get(&TaskId(task))
            .is_some_and(|t| t.state == State::Failed && t.failure_cause == Some(kind.cause()))
    });
    if !due {
        return;
    }
    let ask = crate::http::RetryAsk {
        to: Some(step.to_string()),
        auto: true,
        ..Default::default()
    };
    let at = d.clock.stamp();
    match crate::http::retry_task(d, task, ask) {
        Ok(_) => {
            let _ = d.store.record_auto_retry(task, at, RETRY_REASON);
        }
        Err((_, why)) => {
            tracing::warn!(task, why = %why.0, "a task of a machine problem could not be retried");
        }
    }
}

/// End the problems of a project that have ended by `now`, and retry the tasks that failed for
/// one whose cause is gone. A held task sees the new status and goes on.
pub fn sweep(d: &Arc<Daemon>, pid: ProjectId, project: &str, now: u64) {
    if book(d, project)
        .problems
        .iter()
        .all(|p| p.status != Status::Open)
    {
        return;
    }
    let def = d.current_def(pid);
    let Ok(w) = d.world() else { return };
    let closed: Vec<Problem> = update(d, project, |b| {
        let mut closed = vec![];
        for p in b.problems.iter_mut().filter(|p| p.status == Status::Open) {
            let fix = p.fix.and_then(|n| w.tasks.get(&TaskId(n))).map(|t| t.state);
            if let Some((status, why)) = ended(p, now, fix, shape(&def, &p.suite).as_ref()) {
                p.status = status;
                p.why = why;
                closed.push(p.clone());
            }
        }
        // What stopped before the cause went away says nothing about what comes next.
        for c in closed.iter().filter(|c| c.status == Status::Released) {
            b.stops.retain(|s| s.suite != c.suite);
        }
        closed
    });
    drop(w);
    for p in closed {
        tracing::info!(project, suite = %p.suite, why = %p.why, "a machine problem ended");
        if p.status == Status::Released {
            for (task, step) in &p.tasks {
                retry_failed(d, *task, step, p.kind);
            }
        }
    }
}

/// [`sweep`] for every project, at `now`.
pub fn pass_at(d: &Arc<Daemon>, now: u64) {
    let projects: Vec<(ProjectId, String)> = d
        .projects()
        .iter()
        .map(|(id, p)| (*id, p.id.clone()))
        .collect();
    for (pid, name) in projects {
        sweep(d, pid, &name, now);
    }
}

pub fn pass(d: &Arc<Daemon>) {
    pass_at(d, now_ms());
}

/// One line for each open problem.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let names: Vec<String> = d.projects().values().map(|p| p.id.clone()).collect();
    names
        .iter()
        .flat_map(|project| {
            book(d, project)
                .problems
                .iter()
                .filter(|p| p.status == Status::Open)
                .map(|p| {
                    (
                        format!("suite-problem:{}", key(p.kind, project, &p.suite)),
                        WAIT_CLASS.to_string(),
                        p.text(project),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(task: u64, files: &[&str]) -> Stop {
        Stop {
            suite: "s".into(),
            kind: Kind::Limit,
            sig: String::new(),
            shape: Shape {
                limit_mb: 1,
                entry: "c".into(),
            },
            task,
            step: "test".into(),
            files: files.iter().map(|f| f.to_string()).collect(),
            reason: "r".into(),
            at_ms: 1000,
        }
    }

    fn problem() -> Problem {
        Problem {
            suite: "s".into(),
            kind: Kind::Limit,
            sig: String::new(),
            shape: stop(1, &[]).shape,
            reason: "r".into(),
            tasks: vec![(1, "test".into())],
            fix: Some(9),
            base: "b".into(),
            opened_ms: 1000,
            checked_ms: 1000,
            status: Status::Open,
            why: String::new(),
        }
    }

    #[test]
    fn only_another_task_with_no_common_file_counts() {
        let first = [stop(1, &["a"])];
        assert!(earlier_unrelated(&first, &stop(2, &["b"])).is_some());
        assert!(earlier_unrelated(&first, &stop(2, &["a", "b"])).is_none());
        assert!(earlier_unrelated(&first, &stop(1, &["b"])).is_none());
        let mut other = stop(2, &["b"]);
        other.shape.limit_mb = 2;
        assert!(earlier_unrelated(&first, &other).is_none());
    }

    #[test]
    fn a_hold_ends_with_the_fix_the_limit_the_definition_or_its_maximum() {
        let p = problem();
        let same = p.shape.clone();
        let status = |now, fix, cur: Option<&Shape>| ended(&p, now, fix, cur).map(|x| x.0);
        assert_eq!(status(2000, Some(State::Developing), Some(&same)), None);
        assert_eq!(
            status(2000, Some(State::Landed), Some(&same)),
            Some(Status::Released)
        );
        assert_eq!(
            status(2000, Some(State::Canceled), Some(&same)),
            Some(Status::Dismissed)
        );
        assert_eq!(status(2000, None, None), Some(Status::Released));
        let raised = Shape {
            limit_mb: 2,
            ..same.clone()
        };
        assert_eq!(status(2000, None, Some(&raised)), Some(Status::Released));
        let edited = Shape {
            entry: "d".into(),
            ..same.clone()
        };
        assert_eq!(status(2000, None, Some(&edited)), Some(Status::Released));
        assert_eq!(status(999 + HOLD_MAX_MS, None, Some(&same)), None);
        assert_eq!(
            status(1000 + HOLD_MAX_MS, None, Some(&same)),
            Some(Status::Expired)
        );
    }
}
