// SPDX-License-Identifier: GPL-3.0-or-later

//! The layout of the task dependency graph (#2091): which tasks are shown, in what left-to-right
//! order, on which lane, and whether each is running, waiting or in trouble. A pure function of
//! plain task facts; "now" comes in the input.

use crate::{Priority, State, TaskId};
use std::collections::{BTreeMap, BTreeSet};

/// How long a failed task stays in the graph, and how recent a landing counts for the Landed link
/// (default).
pub const WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
/// Most failed tasks shown (the newest).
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
    /// The owner answered its question and the answer waits for `waits_for`: it needs nobody.
    pub answered: bool,
    /// The activity is waiting, held or paused.
    pub waiting: bool,
    /// When it entered its state (ms).
    pub entered_ms: u64,
    /// Queued: its place in the queue, 0 the task admitted next. Landing: its position, 0 the
    /// running batch, 1 the next to land. Ignored otherwise.
    pub order: u64,
    pub blockers: Vec<TaskId>,
    pub priority: Priority,
    /// The summary of a current health `stuck` finding naming this task.
    pub stuck: Option<String>,
    /// The wait sentence, the failure or the step, in one line.
    pub text: String,
    pub step: String,
    /// The tasks a file hold (s398) holds it back for: queued, and waiting for these to land
    /// because they change a file it names. An edge each, but no group: the hold lapses by itself.
    pub held_for: Vec<TaskId>,
    /// The tasks a diagnosis wait (#2744) retries this one after: it restarts when they land.
    pub waits_for: Vec<TaskId>,
}

impl Default for GraphTask {
    fn default() -> Self {
        GraphTask {
            id: TaskId(0),
            project: String::new(),
            title: String::new(),
            state: State::Queued,
            attention: false,
            answered: false,
            waiting: false,
            entered_ms: 0,
            order: 0,
            blockers: vec![],
            priority: Priority::Normal,
            stuck: None,
            text: String::new(),
            step: String::new(),
            held_for: vec![],
            waits_for: vec![],
        }
    }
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
    pub priority: Priority,
    pub status: Status,
    pub text: String,
    /// Set on a fold card (#2759): the card stands for the fold's members.
    pub fold: Option<Fold>,
}

/// Which kind of fold (#2759).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldKind {
    /// A cluster whose tasks are all queued and not urgent, as one stack card.
    Stack,
    /// The cards of a pool cell past the first `POOL_SHOWN`, as a "+N more" card.
    More,
}

impl FoldKind {
    pub fn name(self) -> &'static str {
        match self {
            FoldKind::Stack => "stack",
            FoldKind::More => "more",
        }
    }
}

/// A fold: tasks drawn as one card until the owner opens it. `key` is the id of the first member
/// (queue order for a stack, cell order for "more"); no card has a folded member's id, so the key
/// is also the id of the fold's card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fold {
    pub key: TaskId,
    pub kind: FoldKind,
    /// In card order, the first being `key`.
    pub members: Vec<TaskId>,
    /// Opened by the owner: the members are cards and no fold card is drawn.
    pub open: bool,
}

/// What an edge stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeKind {
    /// An explicit blocker (`--after`).
    Blocker,
    /// A file hold (s398): the later task waits for the earlier to land, for a while.
    Hold,
    /// A diagnosis wait (#2744): the failed task retries by itself when the earlier lands.
    Wait,
}

impl EdgeKind {
    /// The protocol's name: empty for a blocker, `hold` for a file hold.
    pub fn name(self) -> &'static str {
        match self {
            EdgeKind::Blocker => "",
            EdgeKind::Hold => "hold",
            EdgeKind::Wait => "wait",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: TaskId,
    pub to: TaskId,
    pub arc: bool,
    pub kind: EdgeKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    pub title: &'static str,
    /// The state whose icon heads the zone.
    pub state: &'static str,
    pub first_slot: u32,
    pub last_slot: u32,
    pub count: u32,
}

/// A run of lanes holding the cards of one priority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Band {
    pub priority: Priority,
    pub first_lane: u32,
    pub last_lane: u32,
    pub count: u32,
}

impl Priority {
    /// `urgent`, `high`, `normal` or `low`.
    pub fn graph_name(self) -> &'static str {
        match self {
            Priority::Urgent => "urgent",
            Priority::High => "high",
            Priority::Normal => "normal",
            Priority::Low => "low",
        }
    }
}

/// A strip of lanes in the board layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// "#2111 · 6" for a cluster (lowest task, size); the project name for a pool.
    pub label: String,
    pub first_lane: u32,
    pub last_lane: u32,
    pub count: u32,
    pub projects: Vec<String>,
    pub kind: GroupKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    Cluster,
    Pool,
}

impl GroupKind {
    pub fn name(self) -> &'static str {
        match self {
            GroupKind::Cluster => "cluster",
            GroupKind::Pool => "pool",
        }
    }
}

/// Which layout was used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Timeline,
    Board,
}

impl Layout {
    pub fn name(self) -> &'static str {
        match self {
            Layout::Timeline => "timeline",
            Layout::Board => "board",
        }
    }
}

/// What the client asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayoutChoice {
    #[default]
    Auto,
    Timeline,
    Board,
}

impl LayoutChoice {
    /// `timeline` or `board`; anything else (empty, `auto`) is auto.
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "timeline" => LayoutChoice::Timeline,
            "board" => LayoutChoice::Board,
            _ => LayoutChoice::Auto,
        }
    }
}

/// Auto picks the board when more than this many cards are shown.
pub const BOARD_MIN_TASKS: usize = 20;
/// Most rows of a pool strip in one zone.
const POOL_ROWS: u32 = 6;
/// A pool cell with more cards than this folds (#2759) ...
pub const POOL_FOLD_OVER: usize = 6;
/// ... into this many cards and a "+N more" card.
pub const POOL_SHOWN: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph {
    /// In slot order.
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub zones: Vec<Zone>,
    pub bands: Vec<Band>,
    pub layout: Layout,
    /// Board layout only: the lane strips. Empty in timeline layout.
    pub groups: Vec<Group>,
    /// Board layout only: every fold there could be, open or closed (#2759).
    pub folds: Vec<Fold>,
    /// Failed tasks left out by the window and the cap.
    pub hidden_history: u32,
    /// Tasks of the selected projects that landed within the window.
    pub landed_count: u32,
}

/// The zones from the left, as `(title)`; the index is the zone's rank.
const ZONES: [&str; 7] = [
    "Queued",
    "Exploring",
    "Developing",
    "Testing",
    "Review",
    "Landing",
    "Stopped",
];

/// The state name whose icon heads each zone, in the order of `ZONES`.
const ZONE_STATES: [&str; 7] = [
    "queued",
    "exploring",
    "developing",
    "testing",
    "review",
    "landing",
    "needs_attention",
];

fn zone_of(t: &GraphTask) -> Option<usize> {
    if t.attention {
        return Some(6);
    }
    if t.answered {
        return Some(0);
    }
    Some(match t.state {
        State::Queued => 0,
        State::Exploring => 1,
        State::Developing => 2,
        State::Testing => 3,
        State::Review => 4,
        State::Landing => 5,
        State::NeedsAttention | State::Failed | State::Canceled => 6,
        State::Landed | State::Proposed | State::Deferred => return None,
    })
}

/// Lay out the graph of the tasks of `projects` (empty: all). `window_ms` bounds how long landed
/// and failed tasks stay; `now_ms` is the clock.
pub fn layout(tasks: &[GraphTask], projects: &[String], now_ms: u64, window_ms: u64) -> Graph {
    layout_mode(tasks, projects, now_ms, window_ms, LayoutChoice::Timeline)
}

/// `layout` with the layout chosen: `Auto` picks the board above `BOARD_MIN_TASKS` cards.
pub fn layout_mode(
    tasks: &[GraphTask],
    projects: &[String],
    now_ms: u64,
    window_ms: u64,
    choice: LayoutChoice,
) -> Graph {
    layout_folded(tasks, projects, now_ms, window_ms, choice, None)
}

/// `layout_mode` with folds (#2759) in the board layout. `expanded` lists the keys of the folds
/// the owner opened; `None` leaves the board unfolded, as #2755 placed it.
pub fn layout_folded(
    tasks: &[GraphTask],
    projects: &[String],
    now_ms: u64,
    window_ms: u64,
    choice: LayoutChoice,
    expanded: Option<&[TaskId]>,
) -> Graph {
    let by_id: BTreeMap<TaskId, &GraphTask> = tasks.iter().map(|t| (t.id, t)).collect();
    let selected = |t: &GraphTask| projects.is_empty() || projects.contains(&t.project);

    // Who is in it.
    let mut shown: BTreeSet<TaskId> = BTreeSet::new();
    let mut history: Vec<&GraphTask> = vec![];
    let mut landed_count = 0u32;
    for t in tasks.iter().filter(|t| selected(t)) {
        if t.state == State::Landed {
            if now_ms.saturating_sub(t.entered_ms) <= window_ms {
                landed_count += 1;
            }
            continue;
        }
        let Some(z) = zone_of(t) else { continue };
        let ended = t.state == State::Failed && !t.attention;
        if ended {
            history.push(t);
        } else if z != 6 || t.state != State::Canceled {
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
    // A failed or canceled task that still blocks a shown one stays, so every edge has both ends.
    let live: Vec<TaskId> = shown.iter().copied().collect();
    let mut pulled = 0usize;
    for id in live {
        for b in &by_id[&id].blockers {
            let Some(bt) = by_id.get(b) else { continue };
            if !selected(bt) || shown.contains(b) || zone_of(bt).is_none() {
                continue;
            }
            if matches!(bt.state, State::Failed | State::Canceled) {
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
        let z = zone_of(t).unwrap_or(6);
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

    let holds: Vec<(TaskId, TaskId)> = order
        .iter()
        .flat_map(|t| {
            t.held_for
                .iter()
                .filter(|h| slot.contains_key(*h) && **h != t.id)
                .map(|h| (*h, t.id))
        })
        .collect();
    let board = match choice {
        LayoutChoice::Board => true,
        LayoutChoice::Timeline => false,
        LayoutChoice::Auto => order.len() > BOARD_MIN_TASKS,
    };
    let Placed {
        slot,
        lane_of,
        bands,
        zones,
        groups,
        folds,
    } = if board {
        place_board(&order, &pairs, &holds, expanded)
    } else {
        place_timeline(&order, &slot, &pairs)
    };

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
    // A task inside a closed fold has no card; its edges end at the fold's card.
    let mut folded: BTreeMap<TaskId, TaskId> = BTreeMap::new();
    for f in folds.iter().filter(|f| !f.open) {
        for m in &f.members {
            folded.insert(*m, f.key);
        }
    }
    let mut nodes: Vec<Node> = order
        .iter()
        .filter(|t| !folded.contains_key(&t.id))
        .map(|t| {
            let fb = failed_blocker(t);
            let live = !matches!(t.state, State::Landed | State::Canceled);
            let (status, text) = if t.attention
                || t.state == State::Failed
                || (t.state == State::NeedsAttention && !t.answered)
            {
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
                lane: lane_of[&t.id],
                priority: t.priority,
                status,
                text,
                fold: None,
            }
        })
        .collect();
    for f in folds.iter().filter(|f| !f.open) {
        let first = by_id[&f.key];
        let n = f.members.len();
        let (title, state, priority) = match f.kind {
            FoldKind::Stack => (
                format!("{n} queued · next #{}", f.key.0),
                State::Queued,
                f.members
                    .iter()
                    .map(|m| by_id[m].priority)
                    .min_by_key(|p| *p as u8)
                    .unwrap_or(first.priority),
            ),
            FoldKind::More => (format!("+{n} more"), first.state, first.priority),
        };
        nodes.push(Node {
            id: f.key,
            project: first.project.clone(),
            title: title.clone(),
            state,
            step: String::new(),
            slot: slot[&f.key],
            lane: lane_of[&f.key],
            priority,
            status: Status::Waiting,
            text: title,
            fold: Some(f.clone()),
        });
    }

    // Hold edges come after the groups and lanes are set: a hold never moves a card.
    let mut kinds: Vec<(TaskId, TaskId, EdgeKind)> = pairs
        .iter()
        .map(|(a, b)| (*a, *b, EdgeKind::Blocker))
        .collect();
    for t in &order {
        for h in &t.held_for {
            if slot.contains_key(h) && *h != t.id {
                kinds.push((*h, t.id, EdgeKind::Hold));
            }
        }
    }
    for t in &order {
        for w in &t.waits_for {
            if slot.contains_key(w) && *w != t.id {
                kinds.push((*w, t.id, EdgeKind::Wait));
            }
        }
    }
    let mut seen: BTreeSet<(TaskId, TaskId, u8)> = BTreeSet::new();
    let edges = kinds
        .iter()
        .map(|(a, b, kind)| {
            (
                *folded.get(a).unwrap_or(a),
                *folded.get(b).unwrap_or(b),
                *kind,
            )
        })
        .filter(|(a, b, kind)| a != b && seen.insert((*a, *b, *kind as u8)))
        .collect::<Vec<_>>()
        .iter()
        .map(|(a, b, kind)| {
            let (sa, sb) = (slot[a], slot[b]);
            let (lo, hi) = (sa.min(sb), sa.max(sb));
            let lane = lane_of[a];
            let arc = lane == lane_of[b]
                && nodes
                    .iter()
                    .any(|n| n.lane == lane && n.slot > lo && n.slot < hi);
            Edge {
                from: *a,
                to: *b,
                arc,
                kind: *kind,
            }
        })
        .collect();

    if board {
        nodes.sort_by_key(|n| (n.slot, n.lane, n.id));
    }

    Graph {
        nodes,
        edges,
        zones,
        bands,
        layout: if board {
            Layout::Board
        } else {
            Layout::Timeline
        },
        groups,
        folds,
        hidden_history,
        landed_count,
    }
}

/// Where each card sits, and the headings over slots and lanes.
struct Placed {
    slot: BTreeMap<TaskId, u32>,
    lane_of: BTreeMap<TaskId, u32>,
    bands: Vec<Band>,
    zones: Vec<Zone>,
    groups: Vec<Group>,
    folds: Vec<Fold>,
}

/// The timeline layout: one slot per card, lanes by priority band and dependency group.
fn place_timeline(
    order: &[&GraphTask],
    slot: &BTreeMap<TaskId, u32>,
    pairs: &[(TaskId, TaskId)],
) -> Placed {
    // Groups: the connected components of the edges between cards of one priority.
    let prio: BTreeMap<TaskId, Priority> = order.iter().map(|t| (t.id, t.priority)).collect();
    let mut parent: BTreeMap<TaskId, TaskId> = BTreeMap::new();
    fn find(p: &mut BTreeMap<TaskId, TaskId>, x: TaskId) -> TaskId {
        let mut r = x;
        while let Some(n) = p.get(&r).copied().filter(|n| *n != r) {
            r = n;
        }
        p.insert(x, r);
        r
    }
    for (a, b) in pairs {
        if prio[a] != prio[b] {
            continue;
        }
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
    let groups: Vec<(u32, u32, Vec<TaskId>)> = groups.into_values().collect();
    // One band per priority that has a card, Urgent first. In a band the ungrouped cards take its
    // first lane and the groups are interval-packed on the lanes below.
    let mut lane_of: BTreeMap<TaskId, u32> = BTreeMap::new();
    let mut bands: Vec<Band> = vec![];
    let mut next_lane = 0u32;
    for p in [
        Priority::Urgent,
        Priority::High,
        Priority::Normal,
        Priority::Low,
    ] {
        let count = order.iter().filter(|t| t.priority == p).count() as u32;
        if count == 0 {
            continue;
        }
        let base = next_lane;
        let mut mine: Vec<&(u32, u32, Vec<TaskId>)> =
            groups.iter().filter(|g| prio[&g.2[0]] == p).collect();
        mine.sort_by_key(|g| (g.0, g.1));
        // A lane takes a group that starts two or more slots after its last end.
        let mut lane_end: Vec<u32> = vec![];
        for (lo, hi, ids) in mine {
            let l = lane_end
                .iter()
                .position(|end| *lo >= end + 2)
                .unwrap_or_else(|| {
                    lane_end.push(0);
                    lane_end.len() - 1
                });
            lane_end[l] = *hi;
            for id in ids {
                lane_of.insert(*id, base + l as u32 + 1);
            }
        }
        for t in order.iter().filter(|t| t.priority == p) {
            lane_of.entry(t.id).or_insert(base);
        }
        let last = base + lane_end.len() as u32;
        bands.push(Band {
            priority: p,
            first_lane: base,
            last_lane: last,
            count,
        });
        next_lane = last + 1;
    }
    let mut zones: Vec<Zone> = vec![];
    for n in order.iter().map(|t| (zone_of(t).unwrap_or(6), slot[&t.id])) {
        match zones.last_mut() {
            Some(z) if z.title == ZONES[n.0] => {
                z.last_slot = n.1;
                z.count += 1;
            }
            _ => zones.push(Zone {
                title: ZONES[n.0],
                state: ZONE_STATES[n.0],
                first_slot: n.1,
                last_slot: n.1,
                count: 1,
            }),
        }
    }
    Placed {
        slot: slot.clone(),
        lane_of,
        bands,
        zones,
        groups: vec![],
        folds: vec![],
    }
}
/// The board layout (#2755): columns are zones, cards share slots, each dependency cluster gets
/// its own strip of lanes and the tasks with no edge wait in a pool strip per project.
fn place_board(
    order: &[&GraphTask],
    pairs: &[(TaskId, TaskId)],
    holds: &[(TaskId, TaskId)],
    expanded: Option<&[TaskId]>,
) -> Placed {
    let by_id: BTreeMap<TaskId, &GraphTask> = order.iter().map(|t| (t.id, *t)).collect();
    let edges: Vec<(TaskId, TaskId)> = pairs.iter().chain(holds.iter()).copied().collect();
    let zone = |id: TaskId| zone_of(by_id[&id]).unwrap_or(6);
    let prank = |t: &GraphTask| match t.priority {
        Priority::Urgent => 0u8,
        Priority::High => 1,
        Priority::Normal => 2,
        Priority::Low => 3,
    };
    // Order inside a cell: priority, then queue position, landing position or entry time.
    let cell_key = |t: &GraphTask| {
        let z = zone_of(t).unwrap_or(6);
        let k = match z {
            0 | 5 => u64::MAX - t.order,
            _ => u64::MAX - t.entered_ms,
        };
        (prank(t), k, u64::MAX - t.entered_ms, u64::MAX - t.id.0)
    };

    // Clusters: connected components over the blocker and hold edges.
    let mut parent: BTreeMap<TaskId, TaskId> = by_id.keys().map(|k| (*k, *k)).collect();
    fn find(p: &mut BTreeMap<TaskId, TaskId>, x: TaskId) -> TaskId {
        let mut r = x;
        while p[&r] != r {
            r = p[&r];
        }
        let mut c = x;
        while p[&c] != r {
            let n = p[&c];
            p.insert(c, r);
            c = n;
        }
        r
    }
    for (a, b) in &edges {
        let (ra, rb) = (find(&mut parent, *a), find(&mut parent, *b));
        if ra != rb {
            parent.insert(ra, rb);
        }
    }
    let mut comps: BTreeMap<TaskId, Vec<TaskId>> = BTreeMap::new();
    for id in by_id.keys() {
        let r = find(&mut parent, *id);
        comps.entry(r).or_default().push(*id);
    }
    let (mut clusters, loose): (Vec<Vec<TaskId>>, Vec<Vec<TaskId>>) =
        comps.into_values().partition(|c| c.len() >= 2);

    // Levels: the longest path among same-zone tasks of a cluster; a waiting task sits one slot
    // further left per level. Bounded, so a cycle cannot loop.
    let mut level: BTreeMap<TaskId, u32> = by_id.keys().map(|k| (*k, 0)).collect();
    for _ in 0..by_id.len() {
        let mut changed = false;
        for (a, b) in &edges {
            if a != b && zone(*a) == zone(*b) {
                let want = (level[a] + 1).min(by_id.len() as u32);
                if level[b] < want {
                    level.insert(*b, want);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // The pool: per project, per zone.
    let mut pool: BTreeMap<(u8, String), Vec<TaskId>> = BTreeMap::new();
    for c in &loose {
        pool.entry((prank(by_id[&c[0]]), by_id[&c[0]].project.clone()))
            .or_default()
            .push(c[0]);
    }
    for v in pool.values_mut() {
        v.sort_by_key(|id| cell_key(by_id[id]));
    }

    // Folds (#2759), only when the caller asks for them.
    let mut folds: Vec<Fold> = vec![];
    let mut folded_cluster = vec![false; clusters.len()];
    // Per project and zone: how many of the cell's first cards are shown (the rest fold).
    let mut cell_fold: BTreeMap<(u8, String, usize), usize> = BTreeMap::new();
    if let Some(open) = expanded {
        let is_open = |k: TaskId| open.contains(&k);
        for (ci, c) in clusters.iter().enumerate() {
            let all_queued = c.iter().all(|id| {
                let t = by_id[id];
                t.state == State::Queued && !t.attention && t.priority != Priority::Urgent
            });
            if !all_queued {
                continue;
            }
            let mut members = c.clone();
            members.sort_by_key(|id| (by_id[id].order, *id));
            let key = members[0];
            let open = is_open(key);
            folded_cluster[ci] = !open;
            folds.push(Fold {
                key,
                kind: FoldKind::Stack,
                members,
                open,
            });
        }
        for ((pr, project), ids) in &pool {
            let mut per_zone: [Vec<TaskId>; 7] = Default::default();
            for id in ids {
                per_zone[zone(*id)].push(*id);
            }
            for (z, zs) in per_zone.iter().enumerate() {
                if zs.len() <= POOL_FOLD_OVER {
                    continue;
                }
                let members = zs[POOL_SHOWN..].to_vec();
                let key = members[0];
                let open = is_open(key);
                if !open {
                    cell_fold.insert((*pr, project.clone(), z), POOL_SHOWN);
                }
                folds.push(Fold {
                    key,
                    kind: FoldKind::More,
                    members,
                    open,
                });
            }
        }
    }

    // Zone widths.
    let mut width = [0u32; 7];
    for (ci, c) in clusters.iter().enumerate() {
        if folded_cluster[ci] {
            width[0] = width[0].max(1);
            continue;
        }
        for id in c {
            let z = zone(*id);
            width[z] = width[z].max(level[id] + 1);
        }
    }
    for ((pr, project), v) in &pool {
        let mut per = [0u32; 7];
        for id in v {
            per[zone(*id)] += 1;
        }
        for (z, n) in per.iter_mut().enumerate() {
            if cell_fold.contains_key(&(*pr, project.clone(), z)) {
                *n = POOL_SHOWN as u32 + 1;
            }
        }
        for z in 0..7 {
            width[z] = width[z].max(per[z].div_ceil(POOL_ROWS));
        }
    }
    let mut first = [0u32; 7];
    let mut next = 0u32;
    for z in 0..7 {
        first[z] = next;
        next += width[z];
    }

    let mut slot: BTreeMap<TaskId, u32> = BTreeMap::new();
    let mut lane_of: BTreeMap<TaskId, u32> = BTreeMap::new();
    let mut groups: Vec<Group> = vec![];
    let mut next_lane = 0u32;

    // Bands by priority, Urgent first. In a band: the cluster strips, largest first, then
    // furthest-along zone, then lowest id; then the band's pool strips, one per project.
    let ctop = |c: &Vec<TaskId>| c.iter().map(|id| prank(by_id[id])).min().unwrap_or(3);
    clusters.sort_by_key(|c| {
        let far = c.iter().map(|id| zone(*id)).max().unwrap_or(0);
        (
            ctop(c),
            std::cmp::Reverse(c.len()),
            std::cmp::Reverse(far),
            c.iter().min().copied(),
        )
    });
    let mut bands: Vec<Band> = vec![];
    for band_rank in 0..4u8 {
        let band_start = next_lane;
        for c in clusters.iter().filter(|c| ctop(c) == band_rank) {
            if let Some(f) = folds
                .iter()
                .find(|f| !f.open && f.kind == FoldKind::Stack && c.contains(&f.key))
            {
                slot.insert(f.key, first[0] + width[0] - 1);
                lane_of.insert(f.key, next_lane);
                let low = c.iter().min().map_or(0, |i| i.0);
                let projects: BTreeSet<String> =
                    c.iter().map(|id| by_id[id].project.clone()).collect();
                groups.push(Group {
                    label: format!("#{low} · {}", c.len()),
                    first_lane: next_lane,
                    last_lane: next_lane,
                    count: c.len() as u32,
                    projects: projects.into_iter().collect(),
                    kind: GroupKind::Cluster,
                });
                next_lane += 1;
                continue;
            }
            let mut cells: BTreeMap<(usize, u32), Vec<TaskId>> = BTreeMap::new();
            for id in c {
                cells.entry((zone(*id), level[id])).or_default().push(*id);
            }
            let mut height = 1u32;
            for ((z, lv), ids) in cells.iter_mut() {
                ids.sort_by_key(|id| cell_key(by_id[id]));
                height = height.max(ids.len() as u32);
                for (i, id) in ids.iter().enumerate() {
                    slot.insert(*id, first[*z] + (width[*z] - 1 - *lv));
                    lane_of.insert(*id, next_lane + i as u32);
                }
            }
            let low = c.iter().min().map_or(0, |i| i.0);
            let projects: BTreeSet<String> = c.iter().map(|id| by_id[id].project.clone()).collect();
            groups.push(Group {
                label: format!("#{low} · {}", c.len()),
                first_lane: next_lane,
                last_lane: next_lane + height - 1,
                count: c.len() as u32,
                projects: projects.into_iter().collect(),
                kind: GroupKind::Cluster,
            });
            next_lane += height;
        }

        // Pool strips, one per project, holding that band's loose tasks.
        for ((pr, project), ids) in pool.iter().filter(|((pr, _), _)| *pr == band_rank) {
            let mut per_zone: [Vec<TaskId>; 7] = Default::default();
            for id in ids {
                per_zone[zone(*id)].push(*id);
            }
            let mut height = 1u32;
            for (z, zs) in per_zone.iter().enumerate() {
                if zs.is_empty() {
                    continue;
                }
                // A folded cell shows its first cards and the fold's card, which takes the key.
                let shown: Vec<TaskId> = match cell_fold.get(&(*pr, project.clone(), z)) {
                    Some(n) => zs[..*n].iter().copied().chain([zs[*n]]).collect(),
                    None => zs.clone(),
                };
                let rows = (shown.len() as u32).div_ceil(width[z]);
                height = height.max(rows);
                for (i, id) in shown.iter().enumerate() {
                    let i = i as u32;
                    slot.insert(*id, first[z] + i / rows);
                    lane_of.insert(*id, next_lane + i % rows);
                }
            }
            groups.push(Group {
                label: project.clone(),
                first_lane: next_lane,
                last_lane: next_lane + height - 1,
                count: ids.len() as u32,
                projects: vec![project.clone()],
                kind: GroupKind::Pool,
            });
            next_lane += height;
        }
        if next_lane > band_start {
            let priority = match band_rank {
                0 => Priority::Urgent,
                1 => Priority::High,
                2 => Priority::Normal,
                _ => Priority::Low,
            };
            bands.push(Band {
                priority,
                first_lane: band_start,
                last_lane: next_lane - 1,
                count: order.iter().filter(|t| t.priority == priority).count() as u32,
            });
        }
    }

    let mut zones: Vec<Zone> = vec![];
    for z in 0..7 {
        let count = order.iter().filter(|t| zone_of(t) == Some(z)).count() as u32;
        if count > 0 {
            zones.push(Zone {
                title: ZONES[z],
                state: ZONE_STATES[z],
                first_slot: first[z],
                last_slot: first[z] + width[z] - 1,
                count,
            });
        }
    }
    Placed {
        slot,
        lane_of,
        bands,
        zones,
        groups,
        folds,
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
            answered: false,
            waiting: false,
            entered_ms: NOW - H,
            order: 0,
            blockers: vec![],
            priority: Priority::Normal,
            stuck: None,
            text: String::new(),
            step: String::new(),
            ..Default::default()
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
        let mut ok_old = t(7, State::Failed);
        ok_old.entered_ms = NOW - 10 * H;
        let mut ok_new = t(8, State::Failed);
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
        // furthest right. Landing: the running batch furthest right. Stopped: newest
        // first.
        assert_eq!(ids(&g), vec![2, 1, 11, 4, 3, 12, 13, 6, 5, 8, 10, 9, 7]);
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
                "Stopped"
            ]
        );
        let states: Vec<&str> = g.zones.iter().map(|z| z.state).collect();
        assert_eq!(
            states,
            [
                "queued",
                "exploring",
                "developing",
                "testing",
                "review",
                "landing",
                "needs_attention"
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
        // An answered question that waits for another task is nobody's problem (task 4302).
        let mut answered = t(12, State::NeedsAttention);
        answered.answered = true;
        answered.waiting = true;
        let g = lay(&[
            run, held, q, landed, failed, att, stuck, bad, after, gone, after_gone, answered,
        ]);
        let s = |i: u64| node(&g, i).status;
        assert_eq!(s(1), Status::Running);
        assert_eq!(s(2), Status::Waiting);
        assert_eq!(s(3), Status::Waiting);
        assert!(!g.nodes.iter().any(|n| n.id.0 == 4));
        assert_eq!(s(5), Status::Problem);
        assert_eq!(s(6), Status::Problem);
        assert_eq!(s(7), Status::Problem);
        assert_eq!(node(&g, 7).text, "no output");
        assert_eq!(s(9), Status::Problem);
        assert!(node(&g, 9).text.contains("#8"));
        assert_eq!(s(11), Status::Problem);
        // The canceled blocker is shown because it still blocks, and is neutral.
        assert_eq!(s(10), Status::Done);
        assert_eq!(node(&g, 12).status, Status::Waiting);
        // A stuck task keeps its stage's zone.
        assert_eq!(node(&g, 7).state, State::Developing);
    }

    #[test]
    fn history_is_windowed_and_capped_and_blockers_stay() {
        let mut old = t(1, State::Failed);
        old.entered_ms = NOW - 30 * H;
        let mut old_blocker = t(2, State::Failed);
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
                let mut x = t(1000 + i, State::Failed);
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

    fn prio(id: u64, state: State, p: Priority) -> GraphTask {
        let mut x = t(id, state);
        x.priority = p;
        x
    }

    #[test]
    fn a_landed_task_is_no_node_and_a_landed_blocker_gives_no_edge() {
        let waits = blocked(3, State::Queued, &[2, 4]);
        let g = lay(&[
            t(1, State::Landed),
            t(2, State::Landed),
            t(4, State::Failed),
            waits,
        ]);
        assert_eq!(ids(&g).len(), 2);
        assert!(g.nodes.iter().any(|n| n.id.0 == 4));
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.edges[0].from.0, 4);
        assert_eq!(g.hidden_history, 0);
    }

    #[test]
    fn landed_count_counts_the_window_and_the_selected_projects() {
        let mut old = t(1, State::Landed);
        old.entered_ms = NOW - 30 * H;
        let mut other = t(3, State::Landed);
        other.project = "q".into();
        let ts = [old, t(2, State::Landed), other];
        assert_eq!(lay(&ts).landed_count, 2);
        assert_eq!(layout(&ts, &["p".into()], NOW, WINDOW_MS).landed_count, 1);
    }

    #[test]
    fn lanes_run_by_priority_top_to_bottom() {
        let g = lay(&[
            prio(1, State::Queued, Priority::Low),
            prio(2, State::Queued, Priority::Urgent),
            prio(3, State::Queued, Priority::High),
        ]);
        assert!(node(&g, 2).lane < node(&g, 3).lane);
        assert!(node(&g, 3).lane < node(&g, 1).lane);
        assert_eq!(node(&g, 2).priority, Priority::Urgent);
        assert_eq!(g.bands.len(), 3);
        assert_eq!(g.bands[0].priority, Priority::Urgent);
        assert_eq!(g.bands[2].priority, Priority::Low);
    }

    #[test]
    fn a_high_task_above_its_low_blocker_has_one_straight_edge() {
        let low = prio(1, State::Developing, Priority::Low);
        let mut high = prio(2, State::Queued, Priority::High);
        high.blockers = [TaskId(1)].into();
        let g = lay(&[low, high]);
        assert!(node(&g, 2).lane < node(&g, 1).lane);
        assert_eq!(g.edges.len(), 1);
        assert!(!g.edges[0].arc);
    }

    #[test]
    fn each_band_packs_its_own_groups_and_bands_cover_every_lane_with_a_card() {
        let mut ts = vec![];
        for (base, p) in [(10, Priority::High), (20, Priority::Low)] {
            // Two groups with overlapping spans in each band.
            for k in 0..2u64 {
                let mut a = prio(base + k * 2, State::Developing, p);
                a.entered_ms = NOW - (8 + k) * H;
                let mut b = prio(base + k * 2 + 1, State::Developing, p);
                b.entered_ms = NOW - (3 + k) * H;
                b.blockers = [a.id].into();
                ts.push(a);
                ts.push(b);
            }
        }
        let g = lay(&ts);
        assert_eq!(g.bands.len(), 2);
        let (hi, lo) = (&g.bands[0], &g.bands[1]);
        assert_eq!(lo.first_lane, hi.last_lane + 1);
        for n in &g.nodes {
            let b = if n.priority == Priority::High { hi } else { lo };
            assert!(n.lane > b.first_lane && n.lane <= b.last_lane);
        }
        for b in &g.bands {
            let lanes: BTreeSet<u32> = g
                .nodes
                .iter()
                .filter(|n| n.priority == b.priority)
                .map(|n| n.lane)
                .collect();
            assert_eq!(lanes.len(), 2);
            assert_eq!(b.count, 4);
        }
        // Every lane with a card lies in some band.
        for n in &g.nodes {
            assert!(g
                .bands
                .iter()
                .any(|b| n.lane >= b.first_lane && n.lane <= b.last_lane));
        }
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

    fn held(id: u64, state: State, for_: &[u64]) -> GraphTask {
        let mut x = t(id, state);
        x.held_for = for_.iter().map(|b| TaskId(*b)).collect();
        x
    }

    #[test]
    fn a_queued_task_held_for_a_landing_task_gets_one_hold_edge() {
        let g = lay(&[t(1, State::Landing), held(2, State::Queued, &[1])]);
        assert_eq!(g.edges.len(), 1);
        let e = g.edges[0];
        assert_eq!((e.from.0, e.to.0, e.kind), (1, 2, EdgeKind::Hold));
        assert_eq!(e.kind.name(), "hold");
        assert_eq!(EdgeKind::Blocker.name(), "");
    }

    #[test]
    fn a_diagnosis_wait_is_a_wait_edge() {
        let mut x = t(2, State::Failed);
        x.waits_for = vec![TaskId(1), TaskId(99)];
        let g = lay(&[t(1, State::Developing), x]);
        assert_eq!(g.edges.len(), 1);
        let e = g.edges[0];
        assert_eq!((e.from.0, e.to.0, e.kind), (1, 2, EdgeKind::Wait));
        assert_eq!(e.kind.name(), "wait");
    }

    #[test]
    fn a_wait_and_a_blocker_on_the_same_pair_are_both_kept() {
        let mut x = t(2, State::Failed);
        x.blockers = vec![TaskId(1)];
        x.waits_for = vec![TaskId(1)];
        let g = lay(&[t(1, State::Developing), x]);
        let mut k: Vec<&str> = g.edges.iter().map(|e| e.kind.name()).collect();
        k.sort();
        assert_eq!(k, vec!["", "wait"]);
    }

    #[test]
    fn a_hold_moves_no_card() {
        // Two developing tasks between them, and a group elsewhere, so lanes are not trivial.
        let mut a = t(1, State::Developing);
        a.entered_ms = NOW - 8 * H;
        let mut b = blocked(2, State::Developing, &[1]);
        b.entered_ms = NOW - 7 * H;
        let without = vec![t(5, State::Landing), a, b, t(6, State::Queued)];
        let mut with = without.clone();
        with[3].held_for = vec![TaskId(5), TaskId(2)];
        let (g0, g1) = (lay(&without), lay(&with));
        let place = |g: &Graph| -> Vec<(u64, u32, u32)> {
            g.nodes.iter().map(|n| (n.id.0, n.slot, n.lane)).collect()
        };
        assert_eq!(place(&g0), place(&g1));
        assert_eq!(g0.bands, g1.bands);
        assert_eq!(g1.edges.len(), g0.edges.len() + 2);
        assert!(g1
            .edges
            .iter()
            .filter(|e| e.to.0 == 6)
            .all(|e| e.kind == EdgeKind::Hold));
    }

    #[test]
    fn a_hold_on_a_task_not_shown_gives_no_edge() {
        let g = lay(&[
            t(1, State::Landed),
            held(2, State::Queued, &[1, 99]),
            held(3, State::Queued, &[3]),
        ]);
        assert!(g.edges.is_empty());
        // Another project's task, filtered out.
        let mut other = t(4, State::Landing);
        other.project = "q".into();
        let g = layout(
            &[other, held(5, State::Queued, &[4])],
            &["p".into()],
            NOW,
            WINDOW_MS,
        );
        assert!(g.edges.is_empty());
    }

    #[test]
    fn a_blocker_and_a_hold_give_two_edges_of_the_two_kinds() {
        let mut x = held(3, State::Queued, &[2]);
        x.blockers = vec![TaskId(1)];
        let g = lay(&[t(1, State::Developing), t(2, State::Landing), x]);
        let mut e: Vec<(u64, u64, EdgeKind)> =
            g.edges.iter().map(|e| (e.from.0, e.to.0, e.kind)).collect();
        e.sort_by_key(|x| x.0);
        assert_eq!(e, vec![(1, 3, EdgeKind::Blocker), (2, 3, EdgeKind::Hold)]);
    }

    // ---- board layout (#2755) ----

    /// The shape of the live graph on 2026-12-13: 131 cards, 62 of them without an edge.
    fn big() -> Vec<GraphTask> {
        // (zone, blockers by index into the list built so far) per task, cluster by cluster.
        const Q: State = State::Queued;
        const D: State = State::Developing;
        const T: State = State::Testing;
        const L: State = State::Landing;
        let mut rows: Vec<(State, Vec<usize>, bool)> = vec![];
        let chain = |zs: &[State], rows: &mut Vec<(State, Vec<usize>, bool)>| {
            let base = rows.len();
            for (i, z) in zs.iter().enumerate() {
                rows.push((
                    *z,
                    if i == 0 { vec![] } else { vec![base + i - 1] },
                    i % 2 == 1,
                ));
            }
        };
        // Eleven: a chain of four inside Queued, and a fan-in of six on one blocker in Landing.
        chain(&[Q, Q, Q, Q], &mut rows);
        let b = rows.len();
        rows.push((L, vec![], false));
        // The head of the chain waits for it too, so the eleven are one cluster.
        rows[0].1 = vec![b];
        for _ in 0..6 {
            rows.push((Q, vec![b], false));
        }
        chain(&[Q, Q, D, T, T, L, L, L], &mut rows);
        for _ in 0..4 {
            chain(&[Q, Q, Q, D, T, L], &mut rows);
        }
        for _ in 0..2 {
            chain(&[Q, T, L], &mut rows);
        }
        for _ in 0..10 {
            chain(&[Q, L], &mut rows);
        }
        assert_eq!(rows.len(), 69);
        // The 62 without an edge.
        for (z, n) in [(Q, 40), (T, 3), (L, 13)] {
            for _ in 0..n {
                rows.push((z, vec![], false));
            }
        }
        for _ in 0..6 {
            rows.push((State::NeedsAttention, vec![], false));
        }
        assert_eq!(rows.len(), 131);
        let mut prios = vec![];
        for (p, n) in [
            (Priority::Urgent, 4),
            (Priority::High, 18),
            (Priority::Low, 21),
            (Priority::Normal, 88),
        ] {
            prios.extend(std::iter::repeat_n(p, n));
        }
        let mut projs = vec![];
        for (p, n) in [("a", 118), ("b", 8), ("c", 2), ("d", 2), ("e", 1)] {
            projs.extend(std::iter::repeat_n(p, n));
        }
        let ids: Vec<TaskId> = (0..131).map(|i| TaskId(1000 + i as u64)).collect();
        rows.iter()
            .enumerate()
            .map(|(i, (state, by, hold))| {
                let mut x = t(1000 + i as u64, *state);
                x.priority = prios[(i * 37) % 131];
                x.project = projs[(i * 53) % 131].into();
                x.order = (i * 7 % 131) as u64;
                x.entered_ms = NOW - H - (i as u64 * 11 % 97) * 60_000;
                if *hold {
                    x.held_for = by.iter().map(|b| ids[*b]).collect();
                } else {
                    x.blockers = by.iter().map(|b| ids[*b]).collect();
                }
                x
            })
            .collect()
    }

    fn board(ts: &[GraphTask]) -> Graph {
        layout_mode(ts, &[], NOW, WINDOW_MS, LayoutChoice::Board)
    }

    fn folded(ts: &[GraphTask], open: &[TaskId]) -> Graph {
        layout_folded(ts, &[], NOW, WINDOW_MS, LayoutChoice::Board, Some(open))
    }

    fn lanes(g: &Graph) -> u32 {
        g.groups.last().map_or(0, |x| x.last_lane + 1)
    }

    /// The tasks a graph accounts for: cards plus members of closed folds.
    fn accounted(g: &Graph) -> Vec<TaskId> {
        let mut v: Vec<TaskId> = vec![];
        for n in &g.nodes {
            match &n.fold {
                Some(f) => v.extend(f.members.iter().copied()),
                None => v.push(n.id),
            }
        }
        v
    }

    #[test]
    fn folding_shrinks_the_board_and_every_task_is_a_card_or_in_one_fold() {
        let ts = big();
        let plain = board(&ts);
        let g = folded(&ts, &[]);
        assert!(!g.folds.is_empty());
        assert!(
            lanes(&g) < lanes(&plain),
            "{} vs {}",
            lanes(&g),
            lanes(&plain)
        );
        let mut acc = accounted(&g);
        acc.sort();
        let mut want: Vec<TaskId> = plain.nodes.iter().map(|n| n.id).collect();
        want.sort();
        assert_eq!(acc, want);
        // A fold card is no real task and no two cards share a cell.
        for n in g.nodes.iter().filter(|n| n.fold.is_some()) {
            let f = n.fold.as_ref().unwrap();
            assert_eq!(f.key, n.id);
            assert!(f.members.len() >= 2 || f.kind == FoldKind::More);
            assert!(!f.open);
        }
        let cells: BTreeSet<(u32, u32)> = g.nodes.iter().map(|n| (n.slot, n.lane)).collect();
        assert_eq!(cells.len(), g.nodes.len());
        // Every edge ends at a card.
        for e in &g.edges {
            assert!(g.nodes.iter().any(|n| n.id == e.from));
            assert!(g.nodes.iter().any(|n| n.id == e.to));
        }
    }

    #[test]
    fn expanding_every_fold_restores_the_board() {
        let ts = big();
        let plain = board(&ts);
        let keys: Vec<TaskId> = folded(&ts, &[]).folds.iter().map(|f| f.key).collect();
        let g = folded(&ts, &keys);
        assert!(g.folds.iter().all(|f| f.open));
        assert!(g.nodes.iter().all(|n| n.fold.is_none()));
        let pos = |g: &Graph| -> Vec<(TaskId, u32, u32)> {
            g.nodes.iter().map(|n| (n.id, n.slot, n.lane)).collect()
        };
        assert_eq!(pos(&g), pos(&plain));
        assert_eq!(g.edges, plain.edges);
        // None asked: no folds at all.
        assert!(plain.folds.is_empty());
    }

    #[test]
    fn a_queued_cluster_folds_into_a_stack_unless_urgent() {
        let mut a = t(1, State::Queued);
        a.order = 9;
        let mut b = t(2, State::Queued);
        b.order = 3;
        b.blockers = vec![TaskId(1)];
        let g = folded(&[a.clone(), b.clone()], &[]);
        assert_eq!(g.nodes.len(), 1);
        let n = &g.nodes[0];
        assert_eq!(n.title, "2 queued · next #2");
        assert_eq!(n.fold.as_ref().unwrap().kind, FoldKind::Stack);
        assert!(g.edges.is_empty());
        a.priority = Priority::Urgent;
        let g = folded(&[a, b], &[]);
        assert_eq!(g.nodes.len(), 2);
        assert!(g.folds.is_empty());
    }

    #[test]
    fn a_pool_cell_over_six_shows_five_and_a_more_card() {
        let ts: Vec<GraphTask> = (1..=8).map(|i| t(i, State::Queued)).collect();
        let g = folded(&ts, &[]);
        assert_eq!(g.nodes.len(), 6);
        let more = g.nodes.iter().find(|n| n.fold.is_some()).unwrap();
        assert_eq!(more.title, "+3 more");
        let key = more.id;
        let open = folded(&ts, &[key]);
        assert_eq!(open.nodes.len(), 8);
        assert!(open.folds[0].open);
        // Six cards do not fold.
        assert!(folded(&ts[..6], &[]).folds.is_empty());
    }

    #[test]
    fn the_board_packs_a_large_graph() {
        let ts = big();
        let g = board(&ts);
        assert_eq!(g.layout, Layout::Board);
        assert_eq!(g.nodes.len(), 131);
        assert!(!g.bands.is_empty());
        let slots = g.zones.last().unwrap().last_slot + 1;
        let lanes = g.groups.last().unwrap().last_lane + 1;
        assert!(slots <= 16, "{slots} slots");
        assert!(
            u64::from(g.nodes.len() as u32) * 4 >= u64::from(slots * lanes),
            "{} cards on {slots} x {lanes}",
            g.nodes.len()
        );
        // No two cards share a cell.
        let cells: BTreeSet<(u32, u32)> = g.nodes.iter().map(|n| (n.slot, n.lane)).collect();
        assert_eq!(cells.len(), g.nodes.len());
        // Every card sits in its zone's slots and in a strip of its own.
        for n in &g.nodes {
            let z = g
                .zones
                .iter()
                .find(|z| z.first_slot <= n.slot && n.slot <= z.last_slot)
                .expect("a zone holds the slot");
            let want = zone_of(ts.iter().find(|x| x.id == n.id).unwrap()).unwrap();
            assert_eq!(z.title, ZONES[want]);
            assert_eq!(
                g.groups
                    .iter()
                    .filter(|x| x.first_lane <= n.lane && n.lane <= x.last_lane)
                    .count(),
                1
            );
        }
        for w in g.zones.windows(2) {
            assert_eq!(w[0].last_slot + 1, w[1].first_slot);
        }
        assert_eq!(g.zones.iter().map(|z| z.count).sum::<u32>(), 131);
        // Every edge stays inside one cluster strip.
        assert!(!g.edges.is_empty());
        let strip = |id: TaskId| {
            let l = node(&g, id.0).lane;
            g.groups
                .iter()
                .position(|x| x.first_lane <= l && l <= x.last_lane)
                .unwrap()
        };
        for e in &g.edges {
            assert_eq!(strip(e.from), strip(e.to));
            assert_eq!(g.groups[strip(e.from)].kind, GroupKind::Cluster);
        }
        let sizes: Vec<u32> = g
            .groups
            .iter()
            .filter(|x| x.kind == GroupKind::Cluster)
            .map(|x| x.count)
            .collect();
        assert_eq!(sizes.len(), 8 + 10);
        assert_eq!(sizes.iter().sum::<u32>(), 69);
        // The pools hold the 62, in at most six rows each.
        let pools: Vec<&Group> = g
            .groups
            .iter()
            .filter(|x| x.kind == GroupKind::Pool)
            .collect();
        assert_eq!(pools.iter().map(|x| x.count).sum::<u32>(), 62);
        for p in pools {
            assert!(p.last_lane - p.first_lane < 6, "{p:?}");
            assert_eq!(p.projects, vec![p.label.clone()]);
        }
    }

    #[test]
    fn a_waiting_task_sits_left_of_its_blocker_in_one_zone() {
        let q1 = t(1, State::Queued);
        let q2 = blocked(2, State::Queued, &[1]);
        let q3 = blocked(3, State::Queued, &[2]);
        let g = board(&[q1, q2, q3]);
        let (s1, s2, s3) = (node(&g, 1).slot, node(&g, 2).slot, node(&g, 3).slot);
        assert_eq!((s1, s2, s3), (2, 1, 0));
        assert!(g.edges.iter().all(|e| !e.arc));
        assert_eq!(g.groups[0].label, "#1 · 3");
    }

    #[test]
    fn auto_picks_the_board_above_twenty_cards_and_a_choice_overrides() {
        let many = |n: u64| -> Vec<GraphTask> { (1..=n).map(|i| t(i, State::Queued)).collect() };
        let auto = |ts: &[GraphTask]| layout_mode(ts, &[], NOW, WINDOW_MS, LayoutChoice::Auto);
        assert_eq!(auto(&many(20)).layout, Layout::Timeline);
        assert!(auto(&many(20)).groups.is_empty());
        assert_eq!(auto(&many(21)).layout, Layout::Board);
        assert!(!auto(&many(21)).groups.is_empty());
        assert_eq!(
            layout_mode(&many(21), &[], NOW, WINDOW_MS, LayoutChoice::Timeline).layout,
            Layout::Timeline
        );
        assert_eq!(board(&many(2)).layout, Layout::Board);
        assert_eq!(LayoutChoice::parse(""), LayoutChoice::Auto);
        assert_eq!(LayoutChoice::parse("auto"), LayoutChoice::Auto);
        assert_eq!(LayoutChoice::parse("board"), LayoutChoice::Board);
        assert_eq!(LayoutChoice::parse("timeline"), LayoutChoice::Timeline);
        // Below the threshold the output is the timeline's, as `layout` gives it.
        let ts = many(20);
        assert_eq!(auto(&ts), layout(&ts, &[], NOW, WINDOW_MS));
    }

    fn pt(id: u64, p: Priority, project: &str, by: &[u64]) -> GraphTask {
        let mut x = t(id, State::Queued);
        x.priority = p;
        x.project = project.into();
        x.order = id;
        x.blockers = by.iter().map(|b| TaskId(*b)).collect();
        x
    }

    fn strip_of(g: &Graph, id: u64) -> &Group {
        let l = node(g, id).lane;
        g.groups
            .iter()
            .find(|x| x.first_lane <= l && l <= x.last_lane)
            .unwrap()
    }

    #[test]
    fn board_bands_run_urgent_to_low_and_cover_their_strips() {
        use Priority::*;
        let ts = vec![
            pt(1, Low, "p", &[]),
            pt(2, Low, "p", &[1]),
            pt(3, Urgent, "p", &[]),
            pt(4, Urgent, "p", &[3]),
            pt(5, Urgent, "p", &[]),
            pt(6, Normal, "p", &[]),
            pt(7, Normal, "p", &[]),
            pt(8, Normal, "p", &[7]),
        ];
        let g = board(&ts);
        let order: Vec<Priority> = g.bands.iter().map(|b| b.priority).collect();
        assert_eq!(order, vec![Urgent, Normal, Low]);
        let mut next = 0;
        for b in &g.bands {
            assert_eq!(b.first_lane, next);
            next = b.last_lane + 1;
            let strips: Vec<&Group> = g
                .groups
                .iter()
                .filter(|x| b.first_lane <= x.first_lane && x.last_lane <= b.last_lane)
                .collect();
            assert_eq!(strips.first().unwrap().first_lane, b.first_lane);
            assert_eq!(strips.last().unwrap().last_lane, b.last_lane);
        }
        assert_eq!(next, lanes(&g));
        assert_eq!(g.bands.iter().map(|b| b.count).sum::<u32>(), 8);
    }

    #[test]
    fn board_clusters_in_a_band_run_largest_first() {
        use Priority::*;
        let ts = vec![
            pt(1, Normal, "p", &[]),
            pt(2, Normal, "p", &[1]),
            pt(10, Normal, "p", &[]),
            pt(11, Normal, "p", &[10]),
            pt(12, Normal, "p", &[11]),
            pt(13, Normal, "p", &[12]),
            pt(14, Normal, "p", &[13]),
            pt(20, Normal, "p", &[]),
            pt(21, Normal, "p", &[20]),
        ];
        let g = board(&ts);
        let clusters: Vec<&Group> = g
            .groups
            .iter()
            .filter(|x| x.kind == GroupKind::Cluster)
            .collect();
        let labels: Vec<&str> = clusters.iter().map(|x| x.label.as_str()).collect();
        // Five tasks first; the two pairs tie on size and zone, so the lowest id wins.
        assert_eq!(labels, vec!["#10 · 5", "#1 · 2", "#20 · 2"]);
        assert!(strip_of(&g, 10).first_lane < strip_of(&g, 1).first_lane);
    }

    #[test]
    fn board_pools_split_by_priority() {
        use Priority::*;
        let ts = vec![
            pt(1, High, "p", &[]),
            pt(2, High, "p", &[1]),
            pt(3, High, "p", &[]),
            pt(4, Low, "p", &[]),
            pt(5, Low, "p", &[]),
        ];
        let g = board(&ts);
        let pools: Vec<&Group> = g
            .groups
            .iter()
            .filter(|x| x.kind == GroupKind::Pool)
            .collect();
        assert_eq!(pools.len(), 2);
        assert_eq!((pools[0].count, pools[1].count), (1, 2));
        let high = g.bands.iter().find(|b| b.priority == High).unwrap();
        let low = g.bands.iter().find(|b| b.priority == Low).unwrap();
        let cluster = strip_of(&g, 1);
        assert!(cluster.last_lane < pools[0].first_lane);
        assert!(pools[0].last_lane <= high.last_lane);
        assert!(low.first_lane <= pools[1].first_lane && pools[1].last_lane <= low.last_lane);
        assert_eq!(high.last_lane + 1, low.first_lane);
    }
}
