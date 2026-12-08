// SPDX-License-Identifier: GPL-3.0-or-later

//! An agent that waits on its own `mason run` command (decision 1485).
//!
//! While a task's agent produces nothing and a `mason run` request of the task is queued or
//! running, the session is not silent (no alert, no stop) and, once it has been quiet for
//! `agent_run_park_after`, it holds no LLM session slot, as when parked on a `run_check`
//! (decision 0749). The slot is taken back through the queue before the agent continues: the
//! `mason run` client does not return until it is held ([`OwnWait::resume`]), and an agent that
//! speaks for any other reason queues for it at once.

use crate::daemon::Daemon;
use crate::jobs::StepLease;
use crate::sched::{Lease, TaskRun};
use mason_core::TaskId;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// What a develop prompt says about waiting for a command.
pub const PROMPT_LINE: &str = "If you run a build or another long command through `mason run`, \
     run it in the foreground (give the Bash tool its longest timeout) and wait for it; tests go \
     through `run_check`. Do not end your turn on a background command. If a command has to run in \
     the background all the same, MASON frees your session while it waits and holds the command's \
     exit until you have a session again. Ask `--needs` for what the command really uses (one \
     `compile` unit for one process). `--exclusive` is not available in a step. A run that holds \
     the machine while tests wait is stopped after 30 minutes.";

/// Queues for the agent's session slot; ends without one (`None`) once `wanted` says no.
pub type Reacquire = Box<dyn Fn(&dyn Fn() -> bool) -> Option<Lease> + Send + Sync>;

#[derive(Default)]
struct St {
    /// The session slot was given back for a command of the agent's own.
    away: bool,
    /// A thread is queueing to take it back.
    returning: bool,
    /// Raised to withdraw the request of a `returning` thread.
    generation: u64,
    /// The step ended.
    over: bool,
    /// The commands as the last look saw them, so a view needs no broker lock.
    runs: Vec<TaskRun>,
    /// The command last seen while the agent was quiet, for what a stop says.
    last: Option<TaskRun>,
}

/// One running agent step's waits on its own commands.
pub struct OwnWait {
    task: TaskId,
    lease: StepLease,
    /// `None`: the session keeps its slot while it waits.
    park_after: Option<Duration>,
    reacquire: Reacquire,
    st: Mutex<St>,
    cv: Condvar,
}

/// Does the quiet session give its slot back now?
fn should_park(quiet: Duration, park_after: Duration, runs: usize, away: bool) -> bool {
    !away && runs > 0 && quiet >= park_after
}

/// "15 min", "40 s".
fn span(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 120 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// The command to name: a queued one before a running one.
fn named(runs: &[TaskRun]) -> Option<&TaskRun> {
    runs.iter().find(|r| !r.held).or_else(|| runs.first())
}

/// What the agent waits for, as the task page says it: the command and its place in line.
pub fn sentence(runs: &[TaskRun]) -> Option<String> {
    let r = named(runs)?;
    let more = match runs.len() - 1 {
        0 => String::new(),
        n => format!(" ({n} more command(s) of it too)"),
    };
    Some(if r.held {
        format!(
            "The agent waits for its own command {}, running for {}{more}",
            r.command,
            span(r.held_ms)
        )
    } else {
        format!(
            "The agent waits for its own command {}: {} in line for {}, queued for {}{more}",
            r.command,
            mason_scheduler::ordinal(r.position),
            r.resource,
            span(r.waited_ms)
        )
    })
}

/// What a stop of a session says of the command it was waiting on.
pub fn stop_note(r: &TaskRun) -> String {
    if r.held {
        format!(
            "its command {} had waited {} in the queue and run for {}",
            r.command,
            span(r.waited_ms),
            span(r.held_ms)
        )
    } else {
        format!(
            "its queued command {} had waited {} ({} in line for {})",
            r.command,
            span(r.waited_ms),
            mason_scheduler::ordinal(r.position),
            r.resource
        )
    }
}

impl OwnWait {
    pub fn new(
        task: TaskId,
        lease: StepLease,
        park_after: Option<Duration>,
        reacquire: Reacquire,
    ) -> Arc<OwnWait> {
        Arc::new(OwnWait {
            task,
            lease,
            park_after,
            reacquire,
            st: Mutex::default(),
            cv: Condvar::new(),
        })
    }

    fn st(&self) -> std::sync::MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One look of the idle watcher: whether the session printed since the last look, whether a
    /// tool call is being answered, and how long it has printed nothing. True when the silence is
    /// excused: a command of its own is queued or running, or it waits for its slot again.
    pub fn tick(
        self: &Arc<Self>,
        d: &Arc<Daemon>,
        output: bool,
        busy: bool,
        quiet: Duration,
    ) -> bool {
        // A check handles the slot itself.
        if busy {
            return false;
        }
        let runs = d.broker.task_runs(self.task);
        self.st().runs.clone_from(&runs);
        if output {
            if runs.is_empty() {
                self.st().last = None;
            }
            // It woke for something other than a `mason run` ending: it takes a slot again.
            self.resume(d);
            return false;
        }
        let mut st = self.st();
        if let Some(r) = named(&runs) {
            st.last = Some(r.clone());
        }
        let excused = !runs.is_empty() || st.returning;
        let due = self
            .park_after
            .is_some_and(|p| should_park(quiet, p, runs.len(), st.away));
        if !st.over && due {
            let held = self.lease.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(held) = held {
                st.away = true;
                d.set_parked(self.task, true);
                drop(st);
                tracing::info!(
                    task = self.task.0,
                    "the agent waits for its own command: its session slot is free meanwhile"
                );
                drop(held);
                d.admit();
                d.poke();
            }
        }
        excused
    }

    /// Queue for the session slot again, off the caller's thread. Does nothing unless the slot
    /// was given back. True while the agent has no slot yet.
    pub fn resume(self: &Arc<Self>, d: &Arc<Daemon>) -> bool {
        let generation = {
            let mut st = self.st();
            if !st.away || st.over {
                return false;
            }
            if st.returning {
                return true;
            }
            if self
                .lease
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
            {
                st.away = false;
                return false;
            }
            st.returning = true;
            // Counted from here as waiting for its session, which keeps an admission from
            // taking it.
            d.set_parked(self.task, false);
            st.generation
        };
        let (me, d) = (self.clone(), d.clone());
        std::thread::spawn(move || {
            d.admit();
            let wanted = || {
                let st = me.st();
                !st.over && st.generation == generation
            };
            // Many agents returning together take their slots a few at a time (#1526).
            d.pace_resume(me.task, &wanted);
            let got = (me.reacquire)(&wanted);
            let mut st = me.st();
            let unused = if !st.over && st.generation == generation {
                if let Some(l) = got {
                    *me.lease.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
                    st.away = false;
                }
                None
            } else {
                got
            };
            st.returning = false;
            drop(st);
            drop(unused);
            me.cv.notify_all();
            d.poke();
        });
        true
    }

    /// May the agent continue: it holds its slot, or the step is over.
    pub fn ready(&self) -> bool {
        let st = self.st();
        st.over || !st.away
    }

    /// The resource and sentence of the wait, while the slot is given back for a command.
    fn waits_on(&self) -> Option<(String, String)> {
        let st = self.st();
        if !st.away {
            return None;
        }
        let text = sentence(&st.runs)?;
        let resource = match st.runs.iter().find(|r| !r.held) {
            Some(r) => format!("{} (its own command)", r.resource),
            None => "its own command".into(),
        };
        Some((resource, text))
    }

    /// The step takes the slot in hand itself (a check, a release, a restart): a pending request
    /// is withdrawn, and waited for. True when the slot had been given back.
    pub fn take_over(&self) -> bool {
        let mut st = self.st();
        st.generation += 1;
        while st.returning {
            st = self
                .cv
                .wait_timeout(st, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        std::mem::take(&mut st.away)
    }

    /// The step is over.
    pub fn end(&self) {
        self.st().over = true;
        self.take_over();
    }

    /// The command the quiet agent was last seen waiting for.
    pub fn last(&self) -> Option<TaskRun> {
        self.st().last.clone()
    }
}

impl Daemon {
    fn own_wait(&self, task: TaskId) -> Option<Arc<OwnWait>> {
        self.live
            .own_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&task)
            .cloned()
    }

    pub(crate) fn set_own_wait(&self, task: TaskId, w: Arc<OwnWait>) {
        self.live
            .own_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(task, w);
    }

    /// The agent step of `task` ended.
    pub(crate) fn end_own_wait(&self, task: TaskId) {
        let w = self
            .live
            .own_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&task);
        if let Some(w) = w {
            w.end();
        }
    }

    /// Are the places in line of `task`'s commands kept for a restarted session? Not with two
    /// attempts, whose commands cannot be told apart.
    pub(crate) fn session_keeps_places(&self, task: TaskId) -> bool {
        self.own_wait(task).is_some_and(|w| w.park_after.is_some())
    }

    /// See [`OwnWait::take_over`].
    pub(crate) fn take_over_own_wait(&self, task: TaskId) -> bool {
        self.own_wait(task).is_some_and(|w| w.take_over())
    }

    /// A `mason run` of `task` ended. True when its agent has to get its session slot back
    /// first: it is queued for, and the client asks [`Daemon::agent_may_continue`] until held.
    pub fn resume_after_run(self: &Arc<Self>, task: TaskId) -> bool {
        self.own_wait(task).is_some_and(|w| w.resume(self))
    }

    /// Does the agent of `task` hold its session slot again (or is there nothing to wait for)?
    pub fn agent_may_continue(&self, task: TaskId) -> bool {
        self.own_wait(task).is_none_or(|w| w.ready())
    }

    /// What `task`'s agent waits for when it gave its session back for a command of its own:
    /// the resource and the sentence the task page shows.
    pub fn own_command_wait(&self, task: TaskId) -> Option<(String, String)> {
        self.own_wait(task)?.waits_on()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(held: bool, position: usize) -> TaskRun {
        TaskRun {
            command: "`cargo build`".into(),
            resource: "compile".into(),
            held,
            position,
            waited_ms: 76 * 60_000,
            held_ms: if held { 5_000 } else { 0 },
        }
    }

    #[test]
    fn only_a_quiet_session_with_a_command_gives_its_slot_back() {
        let m = Duration::from_secs(60);
        assert!(should_park(m, m, 1, false));
        assert!(!should_park(m / 2, m, 1, false), "not quiet long enough");
        assert!(!should_park(m * 90, m, 0, false), "no command of its own");
        assert!(!should_park(m, m, 1, true), "already given back");
    }

    #[test]
    fn the_wait_names_the_command_and_its_place_in_line() {
        let s = sentence(&[run(true, 0), run(false, 15)]).unwrap();
        assert!(
            s.contains("`cargo build`: 15th in line for compile, queued for 76 min"),
            "{s}"
        );
        assert!(s.contains("1 more command"), "{s}");
        let s = sentence(&[run(true, 0)]).unwrap();
        assert!(s.contains("running for 5 s"), "{s}");
        assert_eq!(sentence(&[]), None);
    }

    #[test]
    fn a_stop_says_how_long_the_command_had_waited() {
        let s = stop_note(&run(false, 2));
        assert!(s.contains("had waited 76 min (2nd in line"), "{s}");
        assert!(stop_note(&run(true, 0)).contains("run for 5 s"));
    }
}
