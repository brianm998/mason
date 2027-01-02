// SPDX-License-Identifier: GPL-3.0-or-later

//! Known-red ledger re-runs that wait together run together (#3120). Every fix task that owes a
//! re-run used to make its own run with the suite's full shard count; twenty-five of them waited
//! 1 h 26 min for four runner units each, to recheck one test apiece. Now the re-runs of one
//! project that are waiting for their lease share one run: one lease, at most
//! [`LEDGER_MAX_UNITS`] shards, every entry's test named in the one command, and each entry
//! credited from the shared result.

use std::sync::Mutex;

/// The most runner units (and shards) one shared ledger re-run asks for.
pub const LEDGER_MAX_UNITS: u32 = 2;

/// The units a shared ledger re-run asks for: the suite's shards and the project's debt cap,
/// never fewer than one and never more than [`LEDGER_MAX_UNITS`].
pub fn shared_units(suite_shards: u32, debt_units: u32) -> u32 {
    suite_shards.min(debt_units).clamp(1, LEDGER_MAX_UNITS)
}

/// The re-runs waiting for a lease, by daemon and project: the first fix task of a project is
/// the leader that takes the lease, the ones after it join and wait for its result.
#[derive(Default)]
pub struct RerunGroups {
    open: Mutex<Vec<(usize, String, Vec<u64>)>>,
}

impl RerunGroups {
    pub const fn new() -> Self {
        Self {
            open: Mutex::new(Vec::new()),
        }
    }

    /// Put `task` of `project` (of daemon `me`) in the group still waiting for its lease, or
    /// open one. `true` when it opened one and so leads it; `false` when it joined.
    pub fn join_or_lead(&self, me: usize, project: &str, task: u64) -> bool {
        let mut g = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(grp) = g.iter_mut().find(|x| x.0 == me && x.1 == project) {
            if !grp.2.contains(&task) {
                grp.2.push(task);
            }
            return false;
        }
        g.push((me, project.to_string(), vec![task]));
        true
    }

    /// Close the group of `project` that `leader` leads (its lease is held): the tasks in it,
    /// leader first. Later arrivals open a group of their own, which only their leader closes: a
    /// re-run that ends must not take the group of the next one, which still waits for its lease.
    pub fn close(&self, me: usize, project: &str, leader: u64) -> Vec<u64> {
        let mut g = self.open.lock().unwrap_or_else(|e| e.into_inner());
        match g
            .iter()
            .position(|x| x.0 == me && x.1 == project && x.2.first() == Some(&leader))
        {
            Some(i) => g.remove(i).2,
            None => vec![],
        }
    }
}

/// Split owed re-runs, `(fix task, project)` in order, into one group per project, each task
/// once, in first-seen order. All of a project's re-runs run on its one base tip.
pub fn group_by_project(owed: &[(u64, String)]) -> Vec<(String, Vec<u64>)> {
    let mut out: Vec<(String, Vec<u64>)> = vec![];
    for (task, project) in owed {
        match out.iter_mut().find(|(p, _)| p == project) {
            Some((_, v)) => {
                if !v.contains(task) {
                    v.push(*task);
                }
            }
            None => out.push((project.clone(), vec![*task])),
        }
    }
    out
}

/// What one shared run says of the ledger entries `(fix task, test)` it was asked about.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Credit {
    /// Entries whose test passed in the run: lifted.
    pub lifted: Vec<(u64, String)>,
    /// Entries whose test the run shows still red: reopened under their own fix task.
    pub reopened: Vec<(u64, String)>,
    /// Entries the run did not settle: left as they are.
    pub open: Vec<(u64, String)>,
}

/// Credit each entry from the shared result: `passed` are the tests the run executed and
/// passed, `red` the ones it names as failing. An entry in neither stays open.
pub fn credit_entries(entries: &[(u64, String)], passed: &[String], red: &[String]) -> Credit {
    let mut c = Credit::default();
    for e in entries {
        if red.contains(&e.1) {
            c.reopened.push(e.clone());
        } else if passed.contains(&e.1) {
            c.lifted.push(e.clone());
        } else {
            c.open.push(e.clone());
        }
    }
    c
}
