// SPDX-License-Identifier: GPL-3.0-or-later

//! What each waiting request is held back by, as data (s527): the structured wait of every
//! task, the chain behind it, the leases that belong to no task, and the one line for the home
//! page when most of the waiting work is held by the same request or the same gate.
//!
//! Pure: it reads one scheduler plan and the ledger's snapshot and builds the view. The
//! sentence of every wait comes from the same [`mason_scheduler::Wait`], so the two cannot
//! disagree.

use mason_protocol::{QueueHold, WaitInfo, WaitLink, WaitParty};
use mason_scheduler::{
    explain, label_parts, since, thermal_short, Needs, Snapshot, Wait, WaitCause,
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The longest chain shown: this task waits for X, X waits for Y, ...
const CHAIN_LIMIT: usize = 6;

/// A group of waiting tasks needs more than this share of all of them to be "most".
const MIN_HELD: usize = 2;

/// What the broker knows about the requests that is not in the ledger.
pub struct Inputs<'a> {
    pub now: u64,
    pub snap: &'a Snapshot,
    pub waits: &'a BTreeMap<u64, Wait>,
    /// Request id to the task it is for (a task's step, or a lease opened for a task).
    pub task_of: &'a HashMap<u64, u64>,
    /// The requests that are tasks' own steps, by request id.
    pub step_tasks: &'a HashMap<u64, u64>,
    /// Requests that are leases (a `mason run`, another pipeline's work, a slot held outside
    /// the queue), with where each came from.
    pub leases: &'a HashMap<u64, String>,
}

/// Everything the views need about waiting, published together.
#[derive(Clone, Debug, Default)]
pub struct WaitsView {
    /// By task id, for each task whose step waits on the scheduler.
    pub tasks: BTreeMap<u64, WaitInfo>,
    /// Leases that belong to no task, held or waiting, oldest first.
    pub leases: Vec<WaitParty>,
    /// What most waiting work is held by, when one thing holds it.
    pub hold: Option<QueueHold>,
}

/// What a request asks for, as the monitor shows it.
pub fn needs_text(n: &Needs) -> String {
    let mut v: Vec<String> = vec![];
    if n.exclusive {
        v.push("exclusive".into());
    }
    v.extend(n.amounts.keys().cloned());
    v.join(", ")
}

struct Maker<'a> {
    i: &'a Inputs<'a>,
}

impl Maker<'_> {
    fn party(
        &self,
        id: u64,
        label: &str,
        since_ms: u64,
        needs: &Needs,
        holding: bool,
    ) -> WaitParty {
        let (desc, command) = label_parts(label);
        let task = self.i.task_of.get(&id).copied().unwrap_or(0);
        let origin = self.i.leases.get(&id);
        let lease = task == 0 && origin.is_some();
        WaitParty {
            label: desc,
            task,
            since_ms,
            lease,
            origin: if lease {
                origin.cloned().unwrap_or_default()
            } else {
                String::new()
            },
            command,
            needs: needs_text(needs),
            exclusive: needs.exclusive,
            holding,
            reason: if holding {
                String::new()
            } else {
                self.i.waits.get(&id).map(never_reason).unwrap_or_default()
            },
        }
    }

    fn holder(&self, id: u64) -> Option<WaitParty> {
        let h = self.i.snap.holders.iter().find(|h| h.id == id)?;
        Some(self.party(h.id, &h.label, h.since, &h.needs, true))
    }

    fn waiter(&self, id: u64) -> Option<WaitParty> {
        let r = self.i.snap.waiting.iter().find(|r| r.id == id)?;
        Some(self.party(r.id, &r.label, r.since, &r.needs, false))
    }

    /// Who holds `w` back, as ids: its blocker, else its first holder.
    fn first_cause(&self, w: &Wait) -> Option<u64> {
        w.blocker
            .as_ref()
            .map(|b| b.id)
            .or_else(|| w.held_by.first().map(|h| h.id))
    }

    fn chain(&self, w: &Wait) -> Vec<WaitLink> {
        let mut out = vec![];
        let mut seen = HashSet::new();
        let mut next = self.first_cause(w);
        while let Some(id) = next {
            if out.len() >= CHAIN_LIMIT || !seen.insert(id) {
                break;
            }
            let own = self.i.waits.get(&id);
            let Some(party) = self.holder(id).or_else(|| self.waiter(id)) else {
                break;
            };
            out.push(WaitLink {
                party: Some(party),
                cause: own.map(|w| w.reason_code().to_string()).unwrap_or_default(),
                sentence: own.map(|w| explain(w, self.i.now)).unwrap_or_default(),
            });
            next = own.and_then(|w| self.first_cause(w));
        }
        out
    }

    fn info(&self, w: &Wait) -> WaitInfo {
        let blocker = w.blocker.as_ref().and_then(|b| self.waiter(b.id));
        let holders: Vec<WaitParty> = w.held_by.iter().filter_map(|h| self.holder(h.id)).collect();
        let blocked_by = blocker
            .as_ref()
            .or(holders.first())
            .map(|p| p.label.clone())
            .unwrap_or_default();
        WaitInfo {
            cause: w.reason_code().to_string(),
            resource: w.class(),
            position: w.position as u32,
            holders,
            blocker,
            chain: self.chain(w),
            sentence: explain(w, self.i.now),
            blocked_by,
        }
    }
}

/// Why a wait can never end as things stand, for the monitor's row: "can never start here:
/// test-suite limit is 0". Empty for a wait that ends on its own (#2198).
pub fn never_reason(w: &Wait) -> String {
    match &w.cause {
        WaitCause::TooBig {
            resource, limit: 0, ..
        } => format!("can never start here: {resource} limit is 0"),
        WaitCause::TooBig {
            resource,
            need,
            limit,
        } => format!("can never start here: needs {need} of {resource}, limit is {limit}"),
        WaitCause::Unknown { resource } => {
            format!("can never start here: `{resource}` is not a declared resource")
        }
        _ => String::new(),
    }
}

/// How a gate holds the queue, in words with the numbers in them.
pub fn gate_line(c: &WaitCause) -> Option<String> {
    Some(match c {
        WaitCause::Cpu { busy_pct, max_pct } => {
            format!("CPU at {busy_pct}% (a compile starts below {max_pct}%)")
        }
        WaitCause::Settling { .. } => "the last compile is settling into the CPU reading".into(),
        WaitCause::DiskStall { slow_ms, max_ms } => format!(
            "build disk slow ({:.1} s to answer, limit {:.1} s)",
            *slow_ms as f64 / 1000.0,
            *max_ms as f64 / 1000.0
        ),
        WaitCause::Thermal {
            speed_pct,
            min_pct,
            hold,
        } => format!("too hot ({})", thermal_short(*speed_pct, *min_pct, *hold)),
        WaitCause::Policy { busy_pct, max_pct } => {
            format!("syspolicyd at {busy_pct}% (limit {max_pct}%)")
        }
        WaitCause::Disk { free_mb, floor_mb } => format!(
            "only {} GB of disk free (floor {} GB)",
            free_mb / 1024,
            floor_mb / 1024
        ),
        WaitCause::Memory { free_mb, floor_mb } => {
            format!("only {free_mb} MB of memory free ({floor_mb} MB needed)")
        }
        _ => return None,
    })
}

fn tasks_word(n: usize) -> String {
    if n == 1 {
        "1 task waits".into()
    } else {
        format!("{n} tasks wait")
    }
}

/// "#510's compile slot", "`cargo test` to finish": what a request waits for.
fn waits_for(holders: &[WaitParty]) -> String {
    let one = |p: &WaitParty| {
        if p.task > 0 {
            let what = match p.needs.split(", ").find(|n| *n != "exclusive") {
                Some(n) => format!("{n} slot"),
                None => "the machine".into(),
            };
            format!("#{}'s {what}", p.task)
        } else {
            format!("`{}` to finish", p.label)
        }
    };
    let shown: Vec<String> = holders.iter().take(2).map(one).collect();
    let more = holders.len().saturating_sub(2);
    let mut s = shown.join(" and ");
    if more > 0 {
        s.push_str(&format!(" and {more} more"));
    }
    s
}

/// The request holding the queue, in words: "an exclusive `mason run` (starpipe heavy, from
/// starpipe in /x/star, waiting 9 min)".
fn party_line(p: &WaitParty, now: u64) -> String {
    let age = since(now, p.since_ms);
    if p.lease {
        let mut inside = vec![p.label.clone()];
        if !p.origin.is_empty() {
            inside.push(format!("from {}", p.origin));
        }
        inside.push(format!("waiting {age}"));
        format!(
            "{} `mason run` ({})",
            if p.exclusive { "an exclusive" } else { "a" },
            inside.join(", ")
        )
    } else {
        format!(
            "{}'s {}request (waiting {age})",
            p.label,
            if p.exclusive { "exclusive " } else { "" }
        )
    }
}

/// The view of one plan.
pub fn build(i: &Inputs) -> WaitsView {
    let m = Maker { i };
    let mut view = WaitsView::default();
    for (rid, w) in i.waits {
        if let Some(t) = i.step_tasks.get(rid) {
            view.tasks.insert(*t, m.info(w));
        }
    }
    // Leases that belong to no task, held ones and waiting ones.
    let mut leases: Vec<WaitParty> = i
        .snap
        .holders
        .iter()
        .filter(|h| i.leases.contains_key(&h.id) && !i.task_of.contains_key(&h.id))
        .map(|h| m.party(h.id, &h.label, h.since, &h.needs, true))
        .chain(
            i.snap
                .waiting
                .iter()
                .filter(|r| i.leases.contains_key(&r.id) && !i.task_of.contains_key(&r.id))
                .map(|r| m.party(r.id, &r.label, r.since, &r.needs, false)),
        )
        .collect();
    leases.sort_by_key(|p| p.since_ms);
    view.leases = leases;
    view.hold = hold(i, &m);
    view
}

fn hold(i: &Inputs, m: &Maker) -> Option<QueueHold> {
    // The waiting tasks, with the request ids behind them.
    let tasks: Vec<(&u64, &Wait)> = i
        .waits
        .iter()
        .filter(|(rid, _)| i.step_tasks.contains_key(rid))
        .collect();
    let total = tasks.len();
    let most = |n: usize| n >= MIN_HELD && n * 2 > total;
    // Behind one exclusive request.
    let mut by_blocker: BTreeMap<u64, usize> = BTreeMap::new();
    for (_, w) in &tasks {
        if w.reason_code() == "behind-exclusive" {
            if let Some(b) = &w.blocker {
                *by_blocker.entry(b.id).or_insert(0) += 1;
            }
        }
    }
    if let Some((bid, n)) = by_blocker
        .iter()
        .max_by_key(|(id, n)| (**n, std::cmp::Reverse(**id)))
    {
        if most(*n) {
            let party = m.waiter(*bid)?;
            let holders: Vec<WaitParty> = i
                .waits
                .get(bid)
                .map(|w| w.held_by.iter().filter_map(|h| m.holder(h.id)).collect())
                .unwrap_or_default();
            let mut line = format!("Queue held: {} ", party_line(&party, i.now));
            if holders.is_empty() {
                line.push_str("is waiting for the machine");
            } else {
                line.push_str(&format!("is waiting for {}", waits_for(&holders)));
            }
            line.push_str(&format!("; {} behind it.", tasks_word(*n)));
            return Some(QueueHold {
                kind: "exclusive-request".into(),
                cause: "behind-exclusive".into(),
                summary: line,
                waiting: *n as u32,
                tasks: holders.iter().map(|h| h.task).filter(|t| *t > 0).collect(),
                party: Some(party),
                holders,
            });
        }
    }
    // Held by one gate.
    let mut by_gate: BTreeMap<&'static str, (usize, &WaitCause)> = BTreeMap::new();
    for (_, w) in &tasks {
        if gate_line(&w.cause).is_some() {
            let code = w.reason_code();
            by_gate.entry(code).or_insert((0, &w.cause)).0 += 1;
        }
    }
    let (code, (n, cause)) = by_gate
        .iter()
        .max_by_key(|(code, (n, _))| (*n, std::cmp::Reverse(**code)))?;
    if !most(*n) {
        return None;
    }
    Some(QueueHold {
        kind: "gate".into(),
        cause: (*code).into(),
        summary: format!(
            "Queue held: {}; {} behind it.",
            gate_line(cause)?,
            tasks_word(*n)
        ),
        waiting: *n as u32,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_scheduler::{Ahead, Request};

    fn wait(cause: WaitCause, blocker: Option<u64>) -> Wait {
        Wait {
            cause,
            kind: None,
            position: 1,
            behind: vec![],
            held_by: vec![],
            blocker: blocker.map(|id| Ahead {
                id,
                label: "interactive `heavy`".into(),
                exclusive: true,
                steps: None,
                cause: None,
            }),
            next_ahead: None,
            thawed_ms: None,
            thawed_compile: false,
            reserve_lapsed_ms: None,
            reserve_again_ms: None,
            passed_by: 0,
            pool: None,
            runs_ahead: [0; 4],
            aged: None,
            drains_at: None,
        }
    }

    /// The view of `waits`, each the step of task `10 + request id`, with request 1 an
    /// exclusive lease in the queue.
    fn view(waits: Vec<(u64, Wait)>) -> WaitsView {
        let snap = Snapshot {
            capacity: BTreeMap::new(),
            used: BTreeMap::new(),
            holders: vec![],
            waiting: vec![Request {
                id: 1,
                rank: mason_scheduler::Rank::new(false, 0, 2, 0, 1, false),
                needs: Needs::exclusive(),
                label: "interactive `heavy`".into(),
                since: 0,
                expected_ms: None,
                drains_compile: false,
                hold_exempt: false,
            }],
        };
        let step_tasks: HashMap<u64, u64> = waits.iter().map(|(r, _)| (*r, 10 + r)).collect();
        let waits: BTreeMap<u64, Wait> = waits.into_iter().collect();
        let leases = HashMap::from([(1, "/x/star".to_string())]);
        build(&Inputs {
            now: 60_000,
            snap: &snap,
            waits: &waits,
            task_of: &step_tasks,
            step_tasks: &step_tasks,
            leases: &leases,
        })
    }

    fn behind() -> Wait {
        wait(WaitCause::Exclusive, Some(1))
    }

    fn cpu() -> Wait {
        let c = WaitCause::Cpu {
            busy_pct: 90,
            max_pct: 75,
        };
        wait(c, None)
    }

    fn full() -> Wait {
        let c = WaitCause::Full {
            resource: "compile".into(),
        };
        wait(c, None)
    }

    #[test]
    fn most_tasks_behind_one_exclusive_request_hold_the_queue() {
        let v = view(vec![(2, behind()), (3, behind()), (4, full())]);
        let hold = v.hold.expect("a hold");
        assert_eq!(hold.kind, "exclusive-request");
        assert_eq!(hold.waiting, 2);
        assert!(hold.summary.ends_with("2 tasks wait behind it."));
        let w = &v.tasks[&12];
        assert_eq!(w.cause, "behind-exclusive");
        assert_eq!(w.sentence, explain(&behind(), 60_000));
        assert_eq!(v.leases.len(), 1);
    }

    #[test]
    fn a_gate_holds_the_queue_only_for_more_than_half_and_at_least_two() {
        let hold = view(vec![(2, cpu()), (3, cpu()), (4, full())]).hold;
        let hold = hold.expect("a hold");
        assert_eq!(hold.kind, "gate");
        assert_eq!(hold.cause, "cpu");
        assert_eq!(hold.waiting, 2);
        // Half is not most, and one task is not a queue.
        assert!(view(vec![(2, cpu()), (3, cpu()), (4, full()), (5, full())])
            .hold
            .is_none());
        assert!(view(vec![(2, cpu())]).hold.is_none());
    }
}
