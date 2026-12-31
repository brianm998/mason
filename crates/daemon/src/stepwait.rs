// SPDX-License-Identifier: GPL-3.0-or-later

//! The waits of a step run whose suites run side by side (#4272, docs/stages/s4288.md).
//!
//! A task has one wait and a step has several suites, so the suites' `WaitStarted` and
//! `WaitEnded` events overwrote and cleared each other. [`StepWaits`] keeps each open wait
//! beside the suites that are working: the task waits only when some suite waits and none
//! works. It does no I/O; [`Waiting`] and [`Working`] turn its edges into events, and put the
//! waits of a step that is working on lines of the step's progress.

use crate::daemon::{now_ms, Daemon};
use mason_core::progress::Change;
use mason_core::{EventKind, StepRunId, TaskId};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// What the task's own wait has to do after a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edge {
    /// The task waits now, or shows another wait than before.
    Started { on: String, class: Option<String> },
    /// The task no longer waits.
    Ended,
}

#[derive(Clone, Debug)]
struct Open {
    id: u64,
    suite: Option<String>,
    on: String,
    class: Option<String>,
}

/// The open waits and working suites of one step run.
#[derive(Debug, Default)]
pub struct StepWaits {
    next: u64,
    working: Vec<(u64, String)>,
    open: Vec<Open>,
    /// The wait the task was last told of: its id, text and class.
    told: Option<(u64, String, Option<String>)>,
}

impl StepWaits {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// `suite` starts to work (it works whenever no wait of its own is open).
    pub fn work(&mut self, suite: &str) -> (u64, Option<Edge>) {
        let id = self.id();
        self.working.push((id, suite.to_string()));
        (id, self.settle())
    }

    /// The work `id` is over.
    pub fn done(&mut self, id: u64) -> Option<Edge> {
        self.working.retain(|w| w.0 != id);
        self.settle()
    }

    /// A wait opens, for `suite` or (`None`) for the step itself.
    pub fn wait(
        &mut self,
        suite: Option<&str>,
        on: &str,
        class: Option<&str>,
    ) -> (u64, Option<Edge>) {
        let id = self.id();
        self.open.push(Open {
            id,
            suite: suite.map(str::to_string),
            on: on.to_string(),
            class: class.map(str::to_string),
        });
        (id, self.settle())
    }

    /// The open wait `id` says something else now.
    pub fn say(&mut self, id: u64, on: &str, class: Option<&str>) -> Option<Edge> {
        let o = self.open.iter_mut().find(|o| o.id == id)?;
        o.on = on.to_string();
        o.class = class.map(str::to_string);
        self.settle()
    }

    /// The wait `id` is over. Every other wait stays.
    pub fn end(&mut self, id: u64) -> Option<Edge> {
        self.open.retain(|o| o.id != id);
        self.settle()
    }

    /// The open wait of `suite`, if it has one.
    pub fn open_of(&self, suite: &str) -> Option<u64> {
        self.open
            .iter()
            .find(|o| o.suite.as_deref() == Some(suite))
            .map(|o| o.id)
    }

    /// The waits of a step that is working, one line each; empty while the task itself waits.
    pub fn beside(&self) -> Vec<String> {
        if self.told.is_some() {
            return vec![];
        }
        let mut lines: Vec<String> = vec![];
        for o in &self.open {
            let line = match &o.suite {
                Some(s) if !o.on.starts_with(&format!("{s}: ")) => format!("{s}: {}", o.on),
                _ => o.on.clone(),
            };
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        lines
    }

    pub fn is_empty(&self) -> bool {
        self.working.is_empty() && self.open.is_empty() && self.told.is_none()
    }

    fn settle(&mut self) -> Option<Edge> {
        let open = &self.open;
        let only_waits = !open.is_empty()
            && self
                .working
                .iter()
                .all(|(_, s)| open.iter().any(|o| o.suite.as_deref() == Some(s)));
        if !only_waits {
            return self.told.take().map(|_| Edge::Ended);
        }
        // The wait the task shows stays while it is open; then the oldest one left.
        let shown = self
            .told
            .as_ref()
            .and_then(|t| open.iter().find(|o| o.id == t.0))
            .unwrap_or(&open[0]);
        let next = (shown.id, shown.on.clone(), shown.class.clone());
        if self.told.as_ref() == Some(&next) {
            return None;
        }
        self.told = Some(next);
        Some(Edge::Started {
            on: shown.on.clone(),
            class: shown.class.clone(),
        })
    }
}

/// The step runs that have a suite working or a wait open.
#[derive(Default)]
pub struct Book {
    runs: Mutex<BTreeMap<u64, Arc<Mutex<StepWaits>>>>,
}

thread_local! {
    /// The suite this thread is running, for a wait raised inside it that does not name one.
    static SUITE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Change the run's waits, then say what follows from it: the task's event, the queue-time
/// credit and the progress lines. Held under the run's own lock, so events keep their order.
fn apply<T>(
    d: &Arc<Daemon>,
    task: TaskId,
    run: StepRunId,
    f: impl FnOnce(&mut StepWaits) -> (T, Option<Edge>),
) -> T {
    let entry = d
        .step_waits
        .runs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(run.0)
        .or_default()
        .clone();
    let out = {
        let mut w = entry.lock().unwrap_or_else(|e| e.into_inner());
        let (out, edge) = f(&mut w);
        match edge {
            Some(Edge::Started { on, class }) => {
                crate::jobs::wait_note(run.0, true);
                d.emit_for_run(task, run, EventKind::WaitStarted { task, on, class });
            }
            Some(Edge::Ended) => {
                crate::jobs::wait_note(run.0, false);
                d.emit_for_run(task, run, EventKind::WaitEnded { task });
            }
            None => {}
        }
        let beside = w.beside();
        d.progress_report(run, |p, _| {
            if p.beside == beside {
                return Change::None;
            }
            p.beside = beside;
            p.updated_at_ms = now_ms();
            Change::Urgent
        });
        out
    };
    drop(entry);
    let mut runs = d.step_waits.runs.lock().unwrap_or_else(|e| e.into_inner());
    // Only the map holds it, so nothing else can be using it.
    if runs.get(&run.0).is_some_and(|e| {
        Arc::strong_count(e) == 1 && e.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }) {
        runs.remove(&run.0);
    }
    out
}

/// A suite of the run is working, until this is dropped.
pub struct Working {
    d: Arc<Daemon>,
    task: TaskId,
    run: StepRunId,
    id: u64,
}

impl Working {
    pub fn new(d: &Arc<Daemon>, task: TaskId, run: StepRunId, suite: &str) -> Working {
        SUITE.with(|s| s.borrow_mut().push(suite.to_string()));
        let id = apply(d, task, run, |w| w.work(suite));
        Working {
            d: d.clone(),
            task,
            run,
            id,
        }
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        SUITE.with(|s| s.borrow_mut().pop());
        let id = self.id;
        apply(&self.d, self.task, self.run, |w| ((), w.done(id)));
    }
}

/// One wait of a step run. Nothing is open until [`Waiting::say`]; dropping it ends it.
pub struct Waiting {
    d: Arc<Daemon>,
    task: TaskId,
    run: StepRunId,
    suite: Option<String>,
    id: Option<u64>,
}

impl Waiting {
    /// `suite`: whose wait it is; the suite this thread is running comes first.
    pub fn new(d: &Arc<Daemon>, task: TaskId, run: StepRunId, suite: Option<&str>) -> Waiting {
        let suite = SUITE
            .with(|s| s.borrow().last().cloned())
            .or_else(|| suite.map(str::to_string));
        Waiting {
            d: d.clone(),
            task,
            run,
            suite,
            id: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.id.is_some()
    }

    /// Open the wait, or change what it says.
    pub fn say(&mut self, on: String, class: Option<String>) {
        let (id, suite) = (self.id, self.suite.as_deref());
        self.id = Some(apply(&self.d, self.task, self.run, |w| match id {
            Some(id) => (id, w.say(id, &on, class.as_deref())),
            None => w.wait(suite, &on, class.as_deref()),
        }));
    }

    pub fn end(&mut self) {
        if let Some(id) = self.id.take() {
            apply(&self.d, self.task, self.run, |w| ((), w.end(id)));
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.end();
    }
}

/// Close every open wait of the run: its check is over without ending them (#4812).
pub fn clear(d: &Arc<Daemon>, task: TaskId, run: StepRunId) {
    apply(d, task, run, |w| {
        w.open.clear();
        ((), w.settle())
    });
}

/// The wait `suite` has open says something else now (a request moved to a node).
pub fn relabel(d: &Arc<Daemon>, task: TaskId, suite: &str, on: String, class: &str) {
    let Some(run) = d.world().ok().and_then(|w| w.open_run(task)) else {
        return;
    };
    apply(d, task, run, |w| {
        let edge = w.open_of(suite).and_then(|id| w.say(id, &on, Some(class)));
        ((), edge)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(on: &str) -> Option<Edge> {
        Some(Edge::Started {
            on: on.into(),
            class: Some("test-suite".into()),
        })
    }

    #[test]
    fn a_suite_waiting_beside_a_running_one_is_not_the_steps_wait() {
        let mut w = StepWaits::default();
        assert_eq!(w.work("cargo").1, None);
        let (guards, edge) = w.wait(Some("guards"), "1st in line", Some("test-suite"));
        assert_eq!(edge, None, "the step is running");
        assert_eq!(w.beside(), ["guards: 1st in line"]);
        assert_eq!(w.end(guards), None, "no wait was started, so none ends");
        assert!(w.beside().is_empty());
    }

    #[test]
    fn one_suites_grant_leaves_the_other_suites_wait() {
        let mut w = StepWaits::default();
        let (a, edge) = w.wait(Some("a"), "slot for a", Some("test-suite"));
        assert_eq!(edge, started("slot for a"));
        let (b, edge) = w.wait(Some("b"), "slot for b", Some("test-suite"));
        assert_eq!(edge, None, "the task keeps the wait it shows");
        assert_eq!(w.end(a), started("slot for b"), "the wait that is left");
        assert_eq!(w.end(b), Some(Edge::Ended));
        assert!(w.is_empty());
    }

    #[test]
    fn the_step_waits_again_when_its_last_working_suite_ends() {
        let mut w = StepWaits::default();
        let (guards, edge) = w.wait(Some("guards"), "1st in line", Some("test-suite"));
        assert_eq!(edge, started("1st in line"));
        let (cargo, edge) = w.work("cargo");
        assert_eq!(edge, Some(Edge::Ended), "a suite starts working");
        assert_eq!(w.done(cargo), started("1st in line"));
        // A suite that waits from inside its own run is not working meanwhile.
        let (_, edge) = w.work("guards");
        assert_eq!(edge, None);
        assert_eq!(w.end(guards), Some(Edge::Ended));
    }
}
