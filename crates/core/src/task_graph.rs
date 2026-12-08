// SPDX-License-Identifier: GPL-3.0-or-later

//! The layout of the task dependency graph (#2091): which tasks are shown, in what left-to-right
//! order, on which lane, and whether each is running, waiting or in trouble. A pure function of
//! plain task facts; "now" comes in the input.

use crate::{State, TaskId};
use std::collections::{BTreeMap, BTreeSet};

/// How long a landed or failed task stays in the graph (default).
pub const WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
/// Most landed and failed tasks shown (the newest).
pub const HISTORY_CAP: usize = 100;

/// What the daemon knows about one task.
#[derive(Clone, Debug)]
pub struct GraphTask {
    pub id: TaskId,
    pub project: String,
    pub title: String,
    pub state: State,
    /// The sidebar's Needs attention section holds it (asks the owner, or waits for approval).
    pub attention: bool,
    /// The activity is waiting, held or paused.
    pub waiting: bool,
    /// When it entered its state (ms).
    pub entered_ms: u64,
    /// Queued: its place in the queue, 0 the task admitted next. Landing: its position, 0 the
    /// running batch, 1 the next to land. Ignored otherwise.
    pub order: u64,
    pub blockers: Vec<TaskId>,
    /// The summary of a current health `stuck` finding naming this task.
    pub stuck: Option<String>,
    /// The wait sentence, the failure or the step, in one line.
    pub text: String,
    pub step: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Waiting,
    Problem,
    Done,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Waiting => "waiting",
            Status::Problem => "problem",
            Status::Done => "done",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: TaskId,
    pub project: String,
    pub title: String,
    pub state: State,
    pub step: String,
    pub slot: u32,
    pub lane: u32,
    pub status: Status,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: TaskId,
    pub to: TaskId,
    pub arc: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    pub title: &'static str,
    pub first_slot: u32,
    pub last_slot: u32,
    pub count: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph {
    /// In slot order.
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub zones: Vec<Zone>,
    pub hidden_history: u32,
}

/// The zones from the left, as `(title)`; the index is the zone's rank.
const ZONES: [&str; 8] = [
    "Queued",
    "Exploring",
    "Developing",
    "Testing",
    "Review",
    "Landing",
    "Landed",
    "Stopped",
];

fn zone_of(t: &GraphTask) -> Option<usize> {
    if t.attention {
        return Some(7);
    }
    Some(match t.state {
        State::Queued => 0,
        State::Exploring => 1,
        State::Developing => 2,
        State::Testing => 3,
        State::Review => 4,
        State::Landing => 5,
        State::Landed => 6,
        State::NeedsAttention | State::Failed | State::Canceled => 7,
        State::Proposed | State::Deferred => return None,
    })
}

/// Lay out the graph of the tasks of `projects` (empty: all). `window_ms` bounds how long landed
/// and failed tasks stay; `now_ms` is the clock.
pub fn layout(tasks: &[GraphTask], projects: &[String], now_ms: u64, window_ms: u64) -> Graph {
    let by_id: BTreeMap<TaskId, &GraphTask> = tasks.iter().map(|t| (t.id, t)).collect();
    let selected = |t: &GraphTask| projects.is_empty() || projects.contains(&t.project);

    // Who is in it.
    let mut shown: BTreeSet<TaskId> = BTreeSet::new();
    let mut history: Vec<&GraphTask> = vec![];
    for t in tasks.iter().filter(|t| selected(t)) {
        let Some(z) = zone_of(t) else { continue };
        let ended = matches!(t.state, State::Landed | State::Failed) && !t.attention;
        if ended {
            history.push(t);
        } else if z != 7 || t.state != State::Canceled {
            shown.insert(t.id);
        }
    }
    history.sort_by(|a, b| b.entered_ms.cmp(&a.entered_ms).then(b.id.cmp(&a.id)));
    let mut kept = 0usize;
    let mut excluded: Vec<&GraphTask> = vec![];
    for t in history {
        if kept < HISTORY_CAP && now_ms.saturating_sub(t.entered_ms) <= window_ms {
            shown.insert(t.id);
            kept += 1;
        } else {
            excluded.push(t);
        }
    }
    // A finished or canceled task that still blocks a shown one stays, so every edge has both ends.
    let live: Vec<TaskId> = shown.iter().copied().collect();
    let mut pulled = 0usize;
    for id in live {
        for b in &by_id[&id].blockers {
            let Some(bt) = by_id.get(b) else { continue };
            if !selected(bt) || shown.contains(b) || zone_of(bt).is_none() {
                continue;
            }
            if matches!(bt.state, State::Landed | State::Failed | State::Canceled) {
                shown.insert(*b);
                if excluded.iter().any(|e| e.id == *b) {
                    pulled += 1;
                }
            }
        }
    }
    let hidden_history = (excluded.len() - pulled) as u32;

    // Slot order.
    let mut order: Vec<&GraphTask> = shown.iter().map(|id| by_id[id]).collect();
    let key = |t: &GraphTask| -> (usize, u64, u64, u64) {
        let z = zone_of(t).unwrap_or(7);
        // Ascending key is left to right.
        let k = match z {
            // The task admitted last on the far left.
            0 | 5 => u64::MAX - t.order,
            // Entered earliest furthest right: latest first.
            _ => u64::MAX - t.entered_ms,
        };
        (z, k, u64::MAX - t.entered_ms, u64::MAX - t.id.0)
    };
    order.sort_by_key(|t| key(t));
    let slot: BTreeMap<TaskId, u32> = order
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id, i as u32))
        .collect();

    // Edges between shown tasks.
    let mut pairs: Vec<(TaskId, TaskId)> = vec![];
    for t in &order {
        for b in &t.blockers {
            if slot.contains_key(b) && *b != t.id {
                pairs.push((*b, t.id));
            }
        }
    }

    // Groups: the connected components of the edges.
    let mut parent: BTreeMap<TaskId, TaskId> = BTreeMap::new();
    fn find(p: &mut BTreeMap<TaskId, TaskId>, x: TaskId) -> TaskId {
        let mut r = x;
        while let Some(n) = p.get(&r).copied().filter(|n| *n != r) {
            r = n;
        }
        p.insert(x, r);
        r
    }
    for (a, b) in &pairs {
        parent.entry(*a).or_insert(*a);
        parent.entry(*b).or_insert(*b);
        let (ra, rb) = (find(&mut parent, *a), find(&mut parent, *b));
        if ra != rb {
            parent.insert(ra, rb);
        }
    }
    let members: Vec<TaskId> = parent.keys().copied().collect();
    let mut groups: BTreeMap<TaskId, (u32, u32, Vec<TaskId>)> = BTreeMap::new();
    for m in members {
        let r = find(&mut parent, m);
        let s = slot[&m];
        let g = groups.entry(r).or_insert((s, s, vec![]));
        g.0 = g.0.min(s);
        g.1 = g.1.max(s);
        g.2.push(m);
    }
    let mut groups: Vec<(u32, u32, Vec<TaskId>)> = groups.into_values().collect();
    groups.sort_by_key(|g| (g.0, g.1));
    // Interval packing: a lane takes a group that starts two or more slots after its last end.
    let mut lane_end: Vec<u32> = vec![];
    let mut lane_of: BTreeMap<TaskId, u32> = BTreeMap::new();
    for (lo, hi, ids) in &groups {
        let l = lane_end
            .iter()
            .position(|end| *lo >= end + 2)
            .unwrap_or_else(|| {
                lane_end.push(0);
                lane_end.len() - 1
            });
        lane_end[l] = *hi;
        for id in ids {
            lane_of.insert(*id, l as u32 + 1);
        }
    }

    let failed_blocker = |t: &GraphTask| {
        t.blockers
            .iter()
            .find(|b| {
                by_id
                    .get(b)
                    .is_some_and(|x| matches!(x.state, State::Failed | State::Canceled))
            })
            .copied()
    };
    let nodes: Vec<Node> = order
        .iter()
        .map(|t| {
            let fb = failed_blocker(t);
            let live = !matches!(t.state, State::Landed | State::Canceled);
            let (status, text) =
                if t.attention || matches!(t.state, State::Failed | State::NeedsAttention) {
                    (Status::Problem, t.text.clone())
                } else if let Some(s) = t.stuck.as_ref().filter(|_| live) {
                    (Status::Problem, s.clone())
                } else if let Some(b) = fb.filter(|_| live) {
                    let st = by_id[&b].state;
                    let what = if st == State::Failed {
                        "failed"
                    } else {
                        "canceled"
                    };
                    (
                        Status::Problem,
                        format!("blocked by #{}, which {what}", b.0),
                    )
                } else if !live {
                    (Status::Done, t.text.clone())
                } else if t.state == State::Queued || t.waiting {
                    (Status::Waiting, t.text.clone())
                } else {
                    (Status::Running, t.text.clone())
                };
            Node {
                id: t.id,
                project: t.project.clone(),
                title: t.title.clone(),
                state: t.state,
                step: t.step.clone(),
                slot: slot[&t.id],
                lane: lane_of.get(&t.id).copied().unwrap_or(0),
                status,
                text,
            }
        })
        .collect();

    let edges = pairs
        .iter()
        .map(|(a, b)| {
            let (sa, sb) = (slot[a], slot[b]);
            let (lo, hi) = (sa.min(sb), sa.max(sb));
            let lane = lane_of[a];
            let arc = nodes
                .iter()
                .any(|n| n.lane == lane && n.slot > lo && n.slot < hi);
            Edge {
                from: *a,
                to: *b,
                arc,
            }
        })
        .collect();

    let mut zones: Vec<Zone> = vec![];
    for n in order.iter().map(|t| (zone_of(t).unwrap_or(7), slot[&t.id])) {
        match zones.last_mut() {
            Some(z) if z.title == ZONES[n.0] => {
                z.last_slot = n.1;
                z.count += 1;
            }
            _ => zones.push(Zone {
                title: ZONES[n.0],
                first_slot: n.1,
                last_slot: n.1,
                count: 1,
            }),
        }
    }
    Graph {
        nodes,
        edges,
        zones,
        hidden_history,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3_600_000;
    const NOW: u64 = 100 * H;

    fn t(id: u64, state: State) -> GraphTask {
        GraphTask {
            id: TaskId(id),
            project: "p".into(),
            title: format!("t{id}"),
            state,
            attention: false,
            waiting: false,
            entered_ms: NOW - H,
            order: 0,
            blockers: vec![],
            stuck: None,
            text: String::new(),
            step: String::new(),
        }
    }

    fn lay(ts: &[GraphTask]) -> Graph {
        layout(ts, &[], NOW, WINDOW_MS)
    }

    fn ids(g: &Graph) -> Vec<u64> {
        g.nodes.iter().map(|n| n.id.0).collect()
    }

    fn node(g: &Graph, id: u64) -> &Node {
        g.nodes.iter().find(|n| n.id.0 == id).unwrap()
    }

    #[test]
    fn slots_run_across_the_zones_and_are_unique() {
        let mut q1 = t(1, State::Queued);
        q1.order = 0;
        let mut q2 = t(2, State::Queued);
        q2.order = 1;
        let mut d_early = t(3, State::Developing);
        d_early.entered_ms = NOW - 5 * H;
        let mut d_late = t(4, State::Developing);
        d_late.entered_ms = NOW - H;
        let mut l0 = t(5, State::Landing);
        l0.order = 0;
        let mut l1 = t(6, State::Landing);
        l1.order = 1;
        let mut ok_old = t(7, State::Landed);
        ok_old.entered_ms = NOW - 10 * H;
        let mut ok_new = t(8, State::Landed);
        ok_new.entered_ms = NOW - 2 * H;
        let mut bad_old = t(9, State::Failed);
        bad_old.entered_ms = NOW - 9 * H;
        let mut att = t(10, State::Testing);
        att.attention = true;
        att.entered_ms = NOW - 3 * H;
        let ex = t(11, State::Exploring);
        let te = t(12, State::Testing);
        let rv = t(13, State::Review);
        let g = lay(&[
            q1, q2, d_early, d_late, l0, l1, ok_old, ok_new, bad_old, att, ex, te, rv,
        ]);
        // Queued: the task admitted last (order 1) on the far left. Active: earliest entry
        // furthest right. Landing: the running batch furthest right. Landed and stopped: newest
        // first.
        assert_eq!(ids(&g), vec![2, 1, 11, 4, 3, 12, 13, 6, 5, 8, 7, 10, 9]);
        let slots: Vec<u32> = g.nodes.iter().map(|n| n.slot).collect();
        assert_eq!(slots, (0..13).collect::<Vec<u32>>());
        let titles: Vec<&str> = g.zones.iter().map(|z| z.title).collect();
        assert_eq!(
            titles,
            [
                "Queued",
                "Exploring",
                "Developing",
                "Testing",
                "Review",
                "Landing",
                "Landed",
                "Stopped"
            ]
        );
        assert_eq!(g.zones.iter().map(|z| z.count).sum::<u32>(), 13);
        for w in g.zones.windows(2) {
            assert_eq!(w[0].last_slot + 1, w[1].first_slot);
        }
        assert_eq!(g.zones[0].first_slot, 0);
    }

    #[test]
    fn proposed_deferred_and_loose_canceled_are_left_out() {
        let g = lay(&[
            t(1, State::Proposed),
            t(2, State::Deferred),
            t(3, State::Canceled),
            t(4, State::Queued),
        ]);
        assert_eq!(ids(&g), vec![4]);
    }

    #[test]
    fn independent_tasks_sit_on_lane_zero() {
        let g = lay(&[t(1, State::Queued), t(2, State::Developing)]);
        assert!(g.nodes.iter().all(|n| n.lane == 0));
        assert!(g.edges.is_empty());
    }

    fn blocked(id: u64, state: State, by: &[u64]) -> GraphTask {
        let mut x = t(id, state);
        x.blockers = by.iter().map(|b| TaskId(*b)).collect();
        x
    }

    #[test]
    fn overlapping_groups_take_different_lanes_and_disjoint_ones_share() {
        // Slots by entry time among developing: later entry is further left.
        let mut a = t(1, State::Developing);
        a.entered_ms = NOW - 8 * H;
        let mut b = blocked(2, State::Developing, &[1]);
        b.entered_ms = NOW - 7 * H;
        let mut c = t(3, State::Developing);
        c.entered_ms = NOW - 6 * H;
        let mut d = blocked(4, State::Developing, &[3]);
        d.entered_ms = NOW - 5 * H;
        // Slots: 4,3,2,1 -> groups {4,3} span 0..1 and {2,1} span 2..3: adjacent, no gap.
        let g = lay(&[a.clone(), b.clone(), c.clone(), d.clone()]);
        assert_ne!(node(&g, 3).lane, node(&g, 1).lane);
        assert!(node(&g, 3).lane >= 1 && node(&g, 1).lane >= 1);

        // Interleaved: 1 blocks 4, 2 blocks 3 -> spans overlap.
        let mut d2 = d.clone();
        d2.blockers = [TaskId(1)].into();
        let mut b2 = b.clone();
        b2.blockers = [TaskId(3)].into();
        let g = lay(&[a.clone(), b2, c.clone(), d2]);
        assert_ne!(node(&g, 1).lane, node(&g, 3).lane);

        // One empty slot between: a spare card on lane 0 separates the groups.
        let mut gap = t(5, State::Developing);
        gap.entered_ms = NOW - 6 * H - H / 2;
        let g = lay(&[a, b, c, d, gap]);
        assert_eq!(node(&g, 5).lane, 0);
        assert_eq!(node(&g, 3).lane, node(&g, 1).lane);
    }

    #[test]
    fn an_arc_is_set_only_when_a_card_of_the_lane_lies_between() {
        let mut a = t(1, State::Developing);
        a.entered_ms = NOW - 8 * H;
        let mut m = t(2, State::Developing);
        m.entered_ms = NOW - 7 * H;
        let mut c = blocked(3, State::Developing, &[1, 2]);
        c.entered_ms = NOW - 6 * H;
        // Slots: 3, 2, 1. Edge 1->3 spans slot 1 (task 2, same group and lane); 2->3 does not.
        let g = lay(&[a, m, c]);
        let e = |f: u64| g.edges.iter().find(|e| e.from.0 == f).unwrap();
        assert!(e(1).arc);
        assert!(!e(2).arc);
    }

    #[test]
    fn status_rules() {
        let mut run = t(1, State::Developing);
        run.text = "writing".into();
        let mut held = t(2, State::Testing);
        held.waiting = true;
        let q = t(3, State::Queued);
        let landed = t(4, State::Landed);
        let failed = t(5, State::Failed);
        let mut att = t(6, State::Review);
        att.attention = true;
        let mut stuck = t(7, State::Developing);
        stuck.stuck = Some("no output".into());
        let bad = t(8, State::Failed);
        let after = blocked(9, State::Queued, &[8]);
        let gone = t(10, State::Canceled);
        let after_gone = blocked(11, State::Queued, &[10]);
        let g = lay(&[
            run, held, q, landed, failed, att, stuck, bad, after, gone, after_gone,
        ]);
        let s = |i: u64| node(&g, i).status;
        assert_eq!(s(1), Status::Running);
        assert_eq!(s(2), Status::Waiting);
        assert_eq!(s(3), Status::Waiting);
        assert_eq!(s(4), Status::Done);
        assert_eq!(s(5), Status::Problem);
        assert_eq!(s(6), Status::Problem);
        assert_eq!(s(7), Status::Problem);
        assert_eq!(node(&g, 7).text, "no output");
        assert_eq!(s(9), Status::Problem);
        assert!(node(&g, 9).text.contains("#8"));
        assert_eq!(s(11), Status::Problem);
        // The canceled blocker is shown because it still blocks, and is neutral.
        assert_eq!(s(10), Status::Done);
        // A stuck task keeps its stage's zone.
        assert_eq!(node(&g, 7).state, State::Developing);
    }

    #[test]
    fn history_is_windowed_and_capped_and_blockers_stay() {
        let mut old = t(1, State::Landed);
        old.entered_ms = NOW - 30 * H;
        let mut old_blocker = t(2, State::Landed);
        old_blocker.entered_ms = NOW - 40 * H;
        let waits = blocked(3, State::Queued, &[2]);
        let g = lay(&[old, old_blocker, waits]);
        assert_eq!(ids(&g).len(), 2);
        assert!(g.nodes.iter().any(|n| n.id.0 == 2));
        assert!(!g.nodes.iter().any(|n| n.id.0 == 1));
        assert_eq!(g.hidden_history, 1);
        assert_eq!(g.edges.len(), 1);

        let many: Vec<GraphTask> = (0..130)
            .map(|i| {
                let mut x = t(1000 + i, State::Landed);
                x.entered_ms = NOW - H - i;
                x
            })
            .collect();
        let g = lay(&many);
        assert_eq!(g.nodes.len(), HISTORY_CAP);
        assert_eq!(g.hidden_history, 30);
        // The newest kept.
        assert!(g.nodes.iter().any(|n| n.id.0 == 1000));
        assert!(!g.nodes.iter().any(|n| n.id.0 == 1129));
    }

    #[test]
    fn the_project_filter_applies_and_edges_need_both_ends() {
        let mut other = t(1, State::Developing);
        other.project = "q".into();
        let mut mine = blocked(2, State::Queued, &[1]);
        mine.project = "p".into();
        let g = layout(
            &[other.clone(), mine.clone()],
            &["p".into()],
            NOW,
            WINDOW_MS,
        );
        assert_eq!(ids(&g), vec![2]);
        assert!(g.edges.is_empty());
        let g = layout(&[other, mine], &[], NOW, WINDOW_MS);
        assert_eq!(g.edges.len(), 1);
    }
}
