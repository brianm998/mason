// SPDX-License-Identifier: GPL-3.0-or-later

//! What a node runs, by owner, beside what the broker holds for it (#2771).
//!
//! A node reports how many jobs run ([`crate::nodes::node_jobs`]) and, since #2771, which
//! (`jobs.list` of its status: id, project, phase, start, seconds without output). A job's id
//! says what it is ([`crate::running::classify`]): a task's check or suite, a landing batch's
//! run, a debt. Each job is matched to a unit the broker holds on the node's resource for the
//! same owner; a job no unit is left for is `not held`, and a job of another coordinator or
//! one this coordinator has no run for says so. The listing is display only: nothing here
//! releases, stops or places anything.

use crate::running::{classify, Kind};
use crate::sched::ResourceHolder;
use serde_json::{json, Value};

/// A job with no output for this long is `quiet` (the stall rule's default, 10 minutes). The node
/// reads output only, not CPU, so a quiet job may be busy; it is a pointer to look at.
pub const QUIET_S: u64 = 600;

/// The kind of a job that is not this coordinator's.
const OTHER: &str = "other coordinator";

/// One job of a node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeJob {
    pub id: String,
    /// `check`, `suite`, `batch`, `debt`, or `other coordinator`.
    pub kind: String,
    pub project: String,
    pub task: Option<u64>,
    pub phase: String,
    pub started_ms: u64,
    pub held: bool,
    pub quiet: bool,
    pub quiet_s: u64,
}

impl NodeJob {
    /// `check #2650 cargo-workspace` or `batch full-1 ...`; the text of the gap line.
    pub fn label(&self) -> String {
        let mut s = self.kind.clone();
        if let Some(t) = self.task {
            s.push_str(&format!(" #{t}"));
        }
        if !self.phase.is_empty() {
            s.push_str(&format!(" {}", self.phase));
        }
        if self.task.is_none() {
            s.push_str(&format!(" {}", self.id));
        }
        s
    }
}

/// Match the node's reported jobs to the units the broker holds for it. `reported` is the status'
/// `jobs.list`. A job takes one unit of a holder of the same task (a landing batch or other
/// owner-less run: of a holder with no task); a holder with no recorded task covers any job left
/// over. The oldest jobs are matched first. Pure.
pub fn classify_jobs(reported: &[Value], holders: &[ResourceHolder]) -> Vec<NodeJob> {
    let mut left: Vec<(Option<u64>, u32)> = holders
        .iter()
        .map(|h| (h.task.map(|t| t.0), h.units))
        .collect();
    let mut jobs: Vec<NodeJob> = reported
        .iter()
        .filter_map(|j| {
            let id = j["id"].as_str()?.to_string();
            let mine = j["mine"].as_bool().unwrap_or(true);
            let (kind, task) = classify(&id);
            let quiet_s = j["quiet_s"].as_u64().unwrap_or(0);
            Some(NodeJob {
                kind: if mine {
                    kind_word(kind).into()
                } else {
                    OTHER.into()
                },
                task: if mine { task } else { None },
                project: j["project"].as_str().unwrap_or("").into(),
                phase: j["phase"].as_str().unwrap_or("").into(),
                started_ms: j["started_ms"].as_u64().unwrap_or(0),
                // Another coordinator's job never holds one of this broker's units.
                held: false,
                quiet: quiet_s >= QUIET_S,
                quiet_s,
                id,
            })
            .map(|mut n| {
                n.held = mine_held(&n, mine, &mut left);
                n
            })
        })
        .collect();
    jobs.sort_by_key(|j| (j.started_ms, j.id.clone()));
    jobs
}

/// The units of each holder, in `holders` order, that no job of `reported` accounts for, matched
/// as [`classify_jobs`] matches them (#3887). A job of no task (a landing batch's, a debt's) that
/// finds no holder of its own then covers any holder left, so a batch whose lease names a task
/// keeps its unit. Pure.
pub fn uncovered(reported: &[Value], holders: &[ResourceHolder]) -> Vec<u32> {
    let jobs = classify_jobs(reported, holders);
    let mut left: Vec<(Option<u64>, u32)> = holders
        .iter()
        .map(|h| (h.task.map(|t| t.0), h.units))
        .collect();
    let mine: Vec<&NodeJob> = jobs.iter().filter(|j| j.kind != OTHER).collect();
    let mut loose = 0u32;
    for n in mine.iter().filter(|j| j.task.is_some()) {
        mine_held(n, true, &mut left);
    }
    for n in mine.iter().filter(|j| j.task.is_none()) {
        if !mine_held(n, true, &mut left) {
            loose += 1;
        }
    }
    for h in &mut left {
        let n = h.1.min(loose);
        h.1 -= n;
        loose -= n;
    }
    left.into_iter().map(|(_, u)| u).collect()
}

fn mine_held(n: &NodeJob, mine: bool, left: &mut [(Option<u64>, u32)]) -> bool {
    if !mine {
        return false;
    }
    // A holder whose task the broker does not record (a task's own lease is kept by task, not in
    // `lease_tasks`) covers any job of this coordinator once no holder names the job's task.
    let pos = left
        .iter()
        .position(|(t, u)| *u > 0 && *t == n.task && n.task.is_some())
        .or_else(|| left.iter().position(|(t, u)| *u > 0 && t.is_none()));
    match pos.map(|i| &mut left[i]) {
        Some(h) => {
            h.1 -= 1;
            true
        }
        None => false,
    }
}

fn kind_word(k: Kind) -> &'static str {
    k.label()
}

/// `marmot runs 9 jobs, broker holds 3: 6 not held (check #2650 cargo-workspace, ...)`; `None`
/// when the node does not run more jobs than the broker holds. Pure.
pub fn gap_text(name: &str, running: u32, held: u32, jobs: &[NodeJob]) -> Option<String> {
    if running <= held {
        return None;
    }
    let loose: Vec<String> = jobs
        .iter()
        .filter(|j| !j.held)
        .map(NodeJob::label)
        .collect();
    let tail = if loose.is_empty() {
        String::new()
    } else {
        format!(" ({})", loose.join(", "))
    };
    Some(format!(
        "{name} runs {running} job{}, broker holds {held}: {} not held{tail}",
        if running == 1 { "" } else { "s" },
        running - held
    ))
}

/// A job as `mason resources` gets it.
pub fn job_json(j: &NodeJob) -> Value {
    json!({
        "id": j.id, "kind": j.kind, "project": j.project, "task": j.task, "phase": j.phase,
        "started_ms": j.started_ms, "held": j.held, "quiet": j.quiet, "quiet_s": j.quiet_s,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::TaskId;

    fn holder(task: Option<u64>, units: u32) -> ResourceHolder {
        ResourceHolder {
            id: 1,
            task: task.map(TaskId),
            label: "x".into(),
            units,
            since_ms: 0,
        }
    }

    fn job(id: &str, started: u64, quiet: u64, mine: bool) -> Value {
        json!({"id": id, "project": "p", "phase": "cargo-workspace", "started_ms": started,
               "quiet_s": quiet, "mine": mine})
    }

    #[test]
    fn jobs_without_a_unit_are_not_held_and_named() {
        let jobs = classify_jobs(
            &[
                job("t2650r1", 1, 0, true),
                job("t2651r1", 2, 0, true),
                job("t9r1", 3, 0, false),
            ],
            &[holder(Some(2650), 1)],
        );
        assert_eq!(
            jobs.iter().map(|j| j.held).collect::<Vec<_>>(),
            [true, false, false]
        );
        assert_eq!(jobs[2].kind, "other coordinator");
        let t = gap_text("marmot", 3, 1, &jobs).unwrap();
        assert!(
            t.starts_with("marmot runs 3 jobs, broker holds 1: 2 not held"),
            "{t}"
        );
        assert!(t.contains("suite #2651 cargo-workspace"), "{t}");
        assert!(gap_text("marmot", 1, 1, &jobs).is_none());
    }

    #[test]
    fn a_job_silent_past_the_rule_is_quiet() {
        let jobs = classify_jobs(
            &[job("t1r1", 1, QUIET_S, true), job("t2r1", 2, 5, true)],
            &[],
        );
        assert_eq!(
            jobs.iter().map(|j| j.quiet).collect::<Vec<_>>(),
            [true, false]
        );
    }
}
