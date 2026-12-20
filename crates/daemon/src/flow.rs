// SPDX-License-Identifier: GPL-3.0-or-later

//! Admission follows the downstream backlog (#3129). New explore/develop work starts only while
//! the tasks waiting for a test runner or for landing stay under `[flow] max_waiting_downstream`
//! and the waiting runner demand stays under `[flow] max_demand_factor` times the runner pool,
//! so later stages drain first. Urgent tasks, base fixes and repay tasks bypass it. The
//! decision is pure; the `Daemon` method gathers the facts.

use crate::daemon::Daemon;
use mason_core::{ProjectId, State, Task};
use mason_engine::World;
use serde_json::{json, Value};

/// The facts the gate decides on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Tasks waiting for landing or for a test runner.
    pub waiting: usize,
    /// Requests waiting for a test runner.
    pub demand: usize,
    /// The test runner pool's size.
    pub pool: u32,
}

/// Why the gate holds new work, or `None` when it admits. A limit of 0 or `None` is off.
pub fn decide(f: Facts, max_waiting: Option<u32>, factor: Option<u32>) -> Option<String> {
    if let Some(m) = max_waiting.filter(|m| *m > 0) {
        if f.waiting >= m as usize {
            return Some(format!(
                "Held: {} task(s) wait for a test runner or for landing (flow limit {m})",
                f.waiting
            ));
        }
    }
    if let Some(k) = factor.filter(|k| *k > 0) {
        let allowed = (k as usize).saturating_mul(f.pool.max(1) as usize);
        if f.demand >= allowed {
            return Some(format!(
                "Held: {} runner request(s) wait for a pool of {} (flow limit {k}x)",
                f.demand, f.pool
            ));
        }
    }
    None
}

impl Daemon {
    fn flow_facts(&self, w: &World, project: ProjectId) -> Facts {
        let waits = |x: &&mason_core::Wait| {
            w.tasks.get(&x.task).is_some_and(|o| o.project == project)
                && matches!(x.class_name().as_str(), "test-suite" | "test-small")
        };
        let demand = w.waits.values().filter(waits).count();
        let landing = w
            .tasks
            .values()
            .filter(|t| t.project == project && t.state == State::Landing)
            .count();
        let mut test_waiting: Vec<_> = w.waits.values().filter(waits).map(|x| x.task).collect();
        test_waiting.sort();
        test_waiting.dedup();
        let def = self.current_def(project);
        let pool = ["test-suite", "test-small"]
            .iter()
            .map(|n| {
                self.broker
                    .limit(n)
                    .or_else(|| def.resources.get(*n).copied())
                    .unwrap_or(0)
            })
            .sum::<u32>()
            .max(1);
        Facts {
            waiting: landing + test_waiting.len(),
            demand,
            pool,
        }
    }

    /// The flow gate's reason for holding queued task `t`, if it does.
    pub fn flow_hold(&self, w: &World, t: &Task) -> Option<String> {
        if t.priority == mason_core::Priority::Urgent
            || crate::redfix::is_red_fix(t)
            || crate::repay::is_repay(self, t.id.0)
            || crate::attention::is_freeze_fix(self, w, t, crate::daemon::now_ms())
        {
            return None;
        }
        let p = self.project(t.project)?;
        decide(
            self.flow_facts(w, t.project),
            p.flow_max_waiting_downstream,
            p.flow_max_demand_factor,
        )
    }

    /// The gate per project for `mason resources` and the monitor: its limits, the facts, and
    /// the reason it holds new work now (null when it admits). Projects without a limit are left out.
    pub fn flow_view(&self, w: &World) -> Vec<Value> {
        self.projects()
            .into_iter()
            .filter(|(_, p)| {
                p.flow_max_waiting_downstream.is_some_and(|m| m > 0)
                    || p.flow_max_demand_factor.is_some_and(|m| m > 0)
            })
            .map(|(pid, p)| {
                let f = self.flow_facts(w, pid);
                json!({
                    "project": p.id,
                    "max_waiting_downstream": p.flow_max_waiting_downstream,
                    "max_demand_factor": p.flow_max_demand_factor,
                    "waiting": f.waiting,
                    "demand": f.demand,
                    "pool": f.pool,
                    "held": decide(f, p.flow_max_waiting_downstream, p.flow_max_demand_factor),
                })
            })
            .collect()
    }
}
