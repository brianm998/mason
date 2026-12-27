// SPDX-License-Identifier: GPL-3.0-or-later

//! The pure decisions of batched landing (Part 9): which ready tasks form a
//! batch, which batches may run side by side, which tasks a red points at, and
//! how bisection narrows it. No git, no clock: everything is passed in.

use std::collections::BTreeSet;
use std::time::Duration;

/// The lane a task lands in. A batch holds one lane only, so a client-only task never waits on
/// (or is held by) the Rust tests of a batch it cannot have changed (#2736).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lane {
    /// Anything that maps to a cargo suite (the default).
    #[default]
    Rust,
    /// Only client code (and the task's own new stage, decision and exit files).
    Clients,
}

impl Lane {
    /// What the owner sees on a task that waits for a batch of the other lane.
    pub fn waits_note(self) -> &'static str {
        match self {
            Lane::Clients => "client-only: lands in its own batch",
            Lane::Rust => "waits for the client-only batch ahead of it",
        }
    }
}

/// The suites that prove Rust code: a task selecting none of them is client-only. Not every
/// suite started through cargo is one: `client-conformance` only checks the client files (#3802).
pub const CARGO_SUITES: [&str; 5] = [
    "cargo-workspace",
    "cargo-build",
    "cargo-unit",
    "clippy",
    "fmt",
];

/// The lane of a task: `Clients` when it changes something outside its own new files, and each
/// such path selects no cargo suite. `selected` is the suites a path selects (`None`: every
/// suite, the path is unmapped). No such path (only own files) is `Rust`.
pub fn lane_of<'a>(selected: impl IntoIterator<Item = Option<&'a [String]>>) -> Lane {
    let mut any = false;
    for sel in selected {
        any = true;
        match sel {
            None => return Lane::Rust,
            Some(v) if v.iter().any(|s| CARGO_SUITES.contains(&s.as_str())) => return Lane::Rust,
            Some(_) => {}
        }
    }
    if any {
        Lane::Clients
    } else {
        Lane::Rust
    }
}

/// How likely a waiting task is to turn a batch red (#3025). `Maybe` is an ordinary task, a batch
/// takes at most one `Iffy` one, and a `Never` (untested) task batches only with other `Never` ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Risk {
    #[default]
    Maybe,
    Iffy,
    Never,
}

/// A task waiting to land.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidate {
    pub id: u64,
    /// Smaller lands first (priority, then age).
    pub rank: u64,
    /// When it joined the queue, in seconds on any steady clock.
    pub ready_at: u64,
    pub footprint: Footprint,
    /// Tasks that must not share this one's batch (a merge of them needed a conflict resolved).
    pub apart_from: BTreeSet<u64>,
    /// Tasks a trial merge predicted a conflict with (#2822): kept apart like `apart_from`, and
    /// told apart from it so the views can say the conflict was predicted.
    pub predicted_apart: BTreeSet<u64>,
    /// The lane it lands in.
    pub lane: Lane,
    /// Its own test step was skipped (an open debt on it): it meets its tests for the first
    /// time in landing, so it never shares a batch and a red blames it directly (#3011).
    pub untested: bool,
    /// How many batches formed without it because it conflicted with a task they took (#2824).
    pub passed_over: u32,
    /// Hard to merge (#3052): predicted to conflict with the base or with two or more waiting
    /// tasks, a semantic overlap, or a change to a hotspot file. Never in a batch of more than
    /// `difficult_max` tasks.
    pub difficult: bool,
    /// Its risk class (#3025). A task that is `untested` is `Never` whatever this says.
    pub risk: Risk,
    /// The task fixes a red on the base. While any waiting task does, only red fixes form
    /// batches, at once and without the window, and they form before everything else.
    pub red: bool,
}

impl Candidate {
    /// The risk class: `untested` (#3011's check) makes it `Never`.
    pub fn risk_class(&self) -> Risk {
        if self.untested {
            Risk::Never
        } else {
            self.risk
        }
    }
}

/// Why a waiting task is difficult to merge (#3052), or None for a clean one. `base` are the
/// files a trial merge predicted a conflict over with the base tip, `semantic` says a semantic
/// overlap was found (#2823), `conflicting` has one entry for each waiting task it is predicted
/// to conflict with, true when that task conflicts with the base itself (#3888: such a pair does
/// not make a task that is clean against the base difficult), `files` is what its diff touches
/// and `hotspots` the `[plan] hotspots` globs.
pub fn difficult_reason(
    base: Option<&[String]>,
    semantic: bool,
    conflicting: &[bool],
    files: &BTreeSet<String>,
    hotspots: &[String],
) -> Option<String> {
    if let Some(b) = base.filter(|b| !b.is_empty()) {
        return Some(format!("conflicts with the base in {}", b.join(", ")));
    }
    if semantic {
        return Some("overlaps another change in meaning".into());
    }
    let conflicting = conflicting.iter().filter(|stale| !**stale).count();
    if conflicting >= 2 {
        return Some(format!("conflicts with {conflicting} waiting tasks"));
    }
    let hit = files
        .iter()
        .find(|f| hotspots.iter().any(|g| crate::jsonunion::glob_match(g, f)))?;
    Some(format!("edits the hotspot {hit}"))
}

/// The default of `[plan] difficult_max`: the most tasks in a batch with a difficult one.
pub const DEFAULT_DIFFICULT_MAX: usize = crate::config::DEFAULT_DIFFICULT_MAX;

/// A task passed over this many times is taken first in the next batch (`max_passed_over`).
pub const MAX_PASSED_OVER: u32 = 3;

/// What a task (or batch) touches: the paths it changes and the suites those
/// changes impact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Footprint {
    pub files: BTreeSet<String>,
    pub suites: BTreeSet<String>,
    /// Names of the tests the change adds or changes (`fn` or `func` after a test attribute).
    pub tests: BTreeSet<String>,
    /// The lane of the task, or of the batch (its first task's).
    pub lane: Lane,
    /// The `[resolve] sorted_lines` files the change touches. Two tasks changing one of these
    /// are kept apart: the resolver only unions added lines.
    pub lists: BTreeSet<String>,
    /// The change removes most of a `sorted_lines` file (it replaces the list with a generated
    /// root): no resolver can merge that with another task's additions, so it lands alone.
    pub solo: bool,
    /// The coverage-map tests that run any file the change touches, when the map knows every one
    /// of its files; `None` when it does not (then the whole suite is assumed hit). Two footprints
    /// that both have it overlap on [`COVERED_SUITE`] only if these sets share a test (#3136).
    pub covered: Option<BTreeSet<String>>,
}

/// The suite the coverage map speaks for: sharing it says nothing when the covered tests are disjoint.
pub const COVERED_SUITE: &str = "cargo-workspace";

/// Does a change that removed `removed` of a file's `base_lines` lines delete most of it?
pub fn deletes_most(base_lines: usize, removed: usize) -> bool {
    base_lines > 0 && removed * 2 > base_lines
}

/// File names so common that two tasks having one says nothing about their behaviour.
const GENERIC_NAMES: [&str; 14] = [
    "lib.rs",
    "main.rs",
    "mod.rs",
    "build.rs",
    "tests.rs",
    "Cargo.toml",
    "Cargo.lock",
    "README.md",
    "CLAUDE.md",
    "features.toml",
    "Package.swift",
    "Package.resolved",
    "__init__.py",
    ".gitignore",
];

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The path inside its crate (`src/health.rs` for `crates/core/src/health.rs`), or None for a
/// path that is not under `crates/<name>/`.
fn in_crate(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("crates/")?;
    rest.split_once('/').map(|(_, p)| p)
}

impl Footprint {
    pub fn new<'a>(
        files: impl IntoIterator<Item = &'a str>,
        suites: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        Footprint {
            files: files.into_iter().map(String::from).collect(),
            suites: suites.into_iter().map(String::from).collect(),
            tests: BTreeSet::new(),
            lane: Lane::Rust,
            lists: BTreeSet::new(),
            solo: false,
            covered: None,
        }
    }

    /// The same footprint with the coverage-map tests its files run.
    pub fn with_covered<'a>(mut self, covered: impl IntoIterator<Item = &'a str>) -> Self {
        self.covered = Some(covered.into_iter().map(String::from).collect());
        self
    }

    /// The same footprint touching these `sorted_lines` files, solo when `solo`.
    pub fn with_lists<'a>(mut self, lists: impl IntoIterator<Item = &'a str>, solo: bool) -> Self {
        self.lists = lists.into_iter().map(String::from).collect();
        self.solo = solo;
        self
    }

    /// The same footprint with these test names.
    pub fn with_tests<'a>(mut self, tests: impl IntoIterator<Item = &'a str>) -> Self {
        self.tests = tests.into_iter().map(String::from).collect();
        self
    }

    /// Do the two change the same behaviour without sharing a file: a test of the same name,
    /// or the same file (not a common one like `lib.rs`) in another crate?
    /// Two fixes of one warning in `crates/core/src/health.rs` and `crates/daemon/src/health.rs` are such a pair.
    pub fn same_behaviour(&self, other: &Footprint) -> bool {
        if !self.tests.is_disjoint(&other.tests) {
            return true;
        }
        self.files.iter().any(|a| {
            let n = base_name(a);
            !GENERIC_NAMES.contains(&n)
                && in_crate(a).is_some_and(|ia| {
                    other
                        .files
                        .iter()
                        .any(|b| b != a && in_crate(b) == Some(ia))
                })
        })
    }

    pub fn overlaps(&self, other: &Footprint) -> bool {
        !self.files.is_disjoint(&other.files)
            || self.suites_overlap(other)
            || self.same_behaviour(other)
    }

    /// Do the two share a suite that matters? [`COVERED_SUITE`] counts only when the tests the
    /// map says each change runs share one (or the map does not know a side).
    fn suites_overlap(&self, other: &Footprint) -> bool {
        let both_covered = match (&self.covered, &other.covered) {
            (Some(a), Some(b)) => Some(!a.is_disjoint(b)),
            _ => None,
        };
        self.suites
            .intersection(&other.suites)
            .any(|s| s != COVERED_SUITE || both_covered.unwrap_or(true))
    }

    pub fn union(&self, other: &Footprint) -> Footprint {
        Footprint {
            files: self.files.union(&other.files).cloned().collect(),
            suites: self.suites.union(&other.suites).cloned().collect(),
            tests: self.tests.union(&other.tests).cloned().collect(),
            lane: if self.lane == other.lane {
                self.lane
            } else {
                Lane::Rust
            },
            lists: self.lists.union(&other.lists).cloned().collect(),
            solo: self.solo || other.solo,
            covered: match (&self.covered, &other.covered) {
                (Some(a), Some(b)) => Some(a.union(b).cloned().collect()),
                _ => None,
            },
        }
    }
}

/// What the queue should do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Formation {
    /// Nothing is waiting.
    Empty,
    /// Collecting: look again in this long (or when another task joins).
    Wait(Duration),
    /// Land these, in order, as one batch.
    Form(Vec<u64>),
}

/// Form a batch from the waiting tasks. The window runs from the oldest
/// waiting task; a full batch (`max_size`, 0 for no cap) goes at once. Tasks
/// are taken by rank, then id. `moving` is how many other tasks of the project are on their
/// way to the queue; with none the window has nobody to wait for and the batch forms now.
pub fn form_batch(
    waiting: &[Candidate],
    now: u64,
    window: Duration,
    max_size: usize,
    moving: usize,
) -> Formation {
    form_batch_d(
        waiting,
        now,
        window,
        max_size,
        moving,
        DEFAULT_DIFFICULT_MAX,
    )
}

/// [`form_batch`] with `[plan] difficult_max`: a batch that holds a difficult task has at most
/// that many tasks, and a batch led by a clean task takes at most one difficult one (#3052, #3135).
pub fn form_batch_d(
    waiting: &[Candidate],
    now: u64,
    window: Duration,
    max_size: usize,
    moving: usize,
    difficult_max: usize,
) -> Formation {
    if waiting.is_empty() {
        return Formation::Empty;
    }
    // A red fix is fixed right away: red fixes batch with each other and nothing else, and
    // nobody waits for the window or for other tasks to arrive.
    if waiting.iter().any(|c| c.red) {
        let red: Vec<Candidate> = waiting.iter().filter(|c| c.red).cloned().collect();
        return Formation::Form(select(&red, max_size, difficult_max));
    }
    let oldest = waiting.iter().map(|c| c.ready_at).min().unwrap_or(now);
    let due = oldest.saturating_add(window.as_secs());
    let full = max_size > 0 && waiting.len() >= max_size;
    if !full && moving > 0 && now < due {
        return Formation::Wait(Duration::from_secs(due - now));
    }
    Formation::Form(select(waiting, max_size, difficult_max))
}

/// Why two tasks must not share a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptApartKind {
    /// A trial merge predicted a conflict (#2822).
    Predicted,
    /// A merge of them needed a conflict resolved (or one must land alone, or a list file).
    Resolved,
    /// They change the same behaviour.
    SameBehaviour,
    /// The other is in the other lane.
    Lane,
    /// The earlier group was full.
    MaxSize,
    /// The other is iffy too: a batch takes one (#3025).
    Iffy,
    /// One of them lands alone: its test step was skipped (#3025).
    Alone,
}

impl KeptApartKind {
    /// The stable name the views send.
    pub fn name(self) -> &'static str {
        match self {
            KeptApartKind::Predicted => "predicted",
            KeptApartKind::Resolved => "resolved",
            KeptApartKind::SameBehaviour => "same_behaviour",
            KeptApartKind::Lane => "lane",
            KeptApartKind::MaxSize => "max_size",
            KeptApartKind::Iffy => "iffy",
            KeptApartKind::Alone => "alone",
        }
    }

    /// The words after the task: "predicted conflict with #N", "overlaps #N", ... One function
    /// for the views and for the progress note a waiting task gets.
    pub fn phrase(self, from: u64) -> String {
        match self {
            KeptApartKind::Predicted => format!("predicted conflict with #{from}"),
            KeptApartKind::Resolved | KeptApartKind::SameBehaviour => format!("overlaps #{from}"),
            KeptApartKind::Lane => "client-only, lands in its own batch".to_string(),
            KeptApartKind::MaxSize => format!("batch of #{from} was full"),
            KeptApartKind::Iffy => "iffy: one per batch".to_string(),
            KeptApartKind::Alone => "lands alone: test step skipped".to_string(),
        }
    }
}

/// Why `a` and `b` must not share a batch, if they must (see [`apart`]).
pub fn apart_kind(a: &Candidate, b: &Candidate) -> Option<KeptApartKind> {
    if a.predicted_apart.contains(&b.id) || b.predicted_apart.contains(&a.id) {
        // A resolved conflict is the more specific one.
        if a.apart_from.contains(&b.id) || b.apart_from.contains(&a.id) {
            return Some(KeptApartKind::Resolved);
        }
        return Some(KeptApartKind::Predicted);
    }
    if (a.risk_class() == Risk::Never) != (b.risk_class() == Risk::Never) {
        return Some(KeptApartKind::Alone);
    }
    if apart(a, b) {
        if a.risk_class() == Risk::Iffy
            && b.risk_class() == Risk::Iffy
            && !a.apart_from.contains(&b.id)
            && !b.apart_from.contains(&a.id)
            && !a.footprint.same_behaviour(&b.footprint)
            && !a.footprint.solo
            && !b.footprint.solo
            && a.footprint.lists.is_disjoint(&b.footprint.lists)
        {
            return Some(KeptApartKind::Iffy);
        }
        return Some(
            if a.apart_from.contains(&b.id)
                || b.apart_from.contains(&a.id)
                || a.footprint.solo
                || b.footprint.solo
                || !a.footprint.lists.is_disjoint(&b.footprint.lists)
            {
                KeptApartKind::Resolved
            } else {
                KeptApartKind::SameBehaviour
            },
        );
    }
    None
}

/// Must these two not share a batch? Yes when a merge of them needed a conflict resolved, or
/// they change the same behaviour (see [`Footprint::same_behaviour`]).
fn apart(a: &Candidate, b: &Candidate) -> bool {
    (a.risk_class() == Risk::Never) != (b.risk_class() == Risk::Never)
        || (a.risk_class() == Risk::Iffy && b.risk_class() == Risk::Iffy)
        || a.apart_from.contains(&b.id)
        || b.apart_from.contains(&a.id)
        || a.predicted_apart.contains(&b.id)
        || b.predicted_apart.contains(&a.id)
        || a.footprint.same_behaviour(&b.footprint)
        || a.footprint.solo
        || b.footprint.solo
        || !a.footprint.lists.is_disjoint(&b.footprint.lists)
}

/// [`apart`] for a batch of untested tasks (#3168): only a task that is not untested, a resolved
/// or predicted textual conflict, a task that lands alone and a shared list file keep two apart;
/// a change of the same behaviour does not.
fn apart_untested(a: &Candidate, b: &Candidate) -> bool {
    a.risk_class() != Risk::Never
        || b.risk_class() != Risk::Never
        || a.apart_from.contains(&b.id)
        || b.apart_from.contains(&a.id)
        || a.predicted_apart.contains(&b.id)
        || b.predicted_apart.contains(&a.id)
        || a.footprint.solo
        || b.footprint.solo
        || !a.footprint.lists.is_disjoint(&b.footprint.lists)
}

/// The tasks of one batch (#2824): a large set with no conflict inside it that holds the first
/// task, up to `max_size` (0 for no cap), one lane (the first task's). The first task is the
/// top-ranked one, or one passed over [`MAX_PASSED_OVER`] times, so the queue drains and nothing
/// starves. The rest: greedy by fewest conflicts among the candidates (ties by rank), then one
/// improvement pass that swaps one task out when that lets two in.
fn select(waiting: &[Candidate], max_size: usize, difficult_max: usize) -> Vec<u64> {
    let mut v: Vec<&Candidate> = waiting.iter().collect();
    v.sort_by_key(|c| (c.rank, c.id));
    let Some(first) = v
        .iter()
        .find(|c| c.passed_over >= MAX_PASSED_OVER)
        .or(v.first())
        .copied()
    else {
        return vec![];
    };
    let mut cap = if max_size == 0 { usize::MAX } else { max_size };
    // A batch of untested tasks runs no suite whose red needs a search (#3168): the difficult cap
    // and the meaning/hotspot rule are off; lanes and real textual conflicts stay.
    let untested = first.risk_class() == Risk::Never;
    let apart = |a: &Candidate, b: &Candidate| {
        if untested {
            apart_untested(a, b)
        } else {
            apart(a, b)
        }
    };
    if first.difficult && !untested {
        // A small batch for a difficult task (#3052); A clean-led batch may take one (#3135).
        cap = cap.min(difficult_max.max(1));
    }
    // The most difficult tasks the others may add: a difficult-led batch takes any number of
    // them that fit its small cap; a clean-led one takes one; a batch of untested tasks any.
    let hard_room = if first.difficult || untested {
        usize::MAX
    } else {
        1
    };
    let pool: Vec<&Candidate> = v
        .iter()
        .copied()
        .filter(|c| c.id != first.id && c.lane == first.lane && !apart(first, c))
        .collect();
    let degree: Vec<usize> = pool
        .iter()
        .map(|c| pool.iter().filter(|o| o.id != c.id && apart(c, o)).count())
        .collect();
    let mut order: Vec<usize> = (0..pool.len()).collect();
    // Clean tasks fill the batch first: a difficult one only takes what is left.
    order.sort_by_key(|&i| (pool[i].difficult, degree[i], pool[i].rank, pool[i].id));
    let hard_in = |set: &[usize]| set.iter().filter(|&&j| pool[j].difficult).count();
    let mut chosen: Vec<usize> = vec![];
    for i in order {
        if 1 + chosen.len() >= cap {
            break;
        }
        if chosen.iter().all(|&j| !apart(pool[i], pool[j]))
            && hard_in(&chosen) + usize::from(pool[i].difficult) <= hard_room
        {
            chosen.push(i);
        }
    }
    // One improvement pass: drop one chosen task when two others fit in its place.
    if 1 + chosen.len() < cap {
        'swap: for pos in 0..chosen.len() {
            let rest: Vec<usize> = chosen
                .iter()
                .enumerate()
                .filter(|(p, _)| *p != pos)
                .map(|(_, &j)| j)
                .collect();
            let free: Vec<usize> = (0..pool.len())
                .filter(|i| !chosen.contains(i))
                .filter(|&i| rest.iter().all(|&j| !apart(pool[i], pool[j])))
                .collect();
            for (x, &a) in free.iter().enumerate() {
                for &b in &free[x + 1..] {
                    if !apart(pool[a], pool[b])
                        && hard_in(&rest)
                            + usize::from(pool[a].difficult)
                            + usize::from(pool[b].difficult)
                            <= hard_room
                    {
                        chosen = rest;
                        chosen.push(a);
                        chosen.push(b);
                        break 'swap;
                    }
                }
            }
        }
    }
    let mut taken: Vec<&Candidate> = vec![first];
    taken.extend(chosen.iter().map(|&i| pool[i]));
    taken.sort_by_key(|c| (c.rank, c.id));
    taken.iter().map(|c| c.id).collect()
}

/// The waiting tasks a batch of `taken` passed over: left out of a batch of their lane because
/// they conflict with a task it took (a task left out only for size or lane is not counted).
pub fn passed_over_by(waiting: &[Candidate], taken: &[u64]) -> Vec<u64> {
    let lane = waiting
        .iter()
        .find(|c| taken.contains(&c.id))
        .map(|c| c.lane);
    waiting
        .iter()
        .filter(|c| !taken.contains(&c.id) && Some(c.lane) == lane)
        .filter(|c| waiting.iter().any(|t| taken.contains(&t.id) && apart(t, c)))
        .map(|c| c.id)
        .collect()
}

/// The tasks that wait for a batch of the other lane: for each, the first task ranked before it
/// in the other lane, and the note to show (see [`Lane::waits_note`]). Only a task a task of its
/// own lane does not already block (that is [`overlaps_of`]'s).
pub fn lane_waits(waiting: &[Candidate]) -> Vec<(u64, u64, &'static str)> {
    let mut out = vec![];
    for c in waiting {
        let earlier = waiting
            .iter()
            .filter(|o| o.lane != c.lane && (o.rank, o.id) < (c.rank, c.id))
            .map(|o| o.id)
            .min();
        let first_of_lane = !waiting
            .iter()
            .any(|o| o.lane == c.lane && (o.rank, o.id) < (c.rank, c.id));
        if let (Some(e), true) = (earlier, first_of_lane) {
            out.push((c.id, e, c.lane.waits_note()));
        }
    }
    out
}

/// The tasks that wait for another: for each, the first task waiting that it must be apart
/// from and that ranks before it (the "overlaps #N" the owner sees on the later one).
pub fn overlaps_of(waiting: &[Candidate]) -> Vec<(u64, u64)> {
    let mut out = vec![];
    for c in waiting {
        let earlier = waiting
            .iter()
            .filter(|o| o.id != c.id && (o.rank, o.id) < (c.rank, c.id) && apart(o, c))
            .map(|o| o.id)
            .min();
        if let Some(e) = earlier {
            out.push((c.id, e));
        }
    }
    out
}

/// Why a planned group ends where it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupEnd {
    /// `max_size` tasks: it goes as soon as it is full.
    MaxSize,
    /// Fewer than `max_size`, and the window has not elapsed: it waits this long for more.
    Window(Duration),
    /// The queue ends here; the window is over (or nobody else is on the way).
    EndOfQueue,
}

/// A group of queued tasks that would form one batch if nothing changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedGroup {
    pub tasks: Vec<u64>,
    pub end: GroupEnd,
    /// The lane of the group (its first task's).
    pub lane: Lane,
    /// For each task that did not fit an earlier group: why, and which task of it was in the way.
    pub kept_apart: Vec<KeptApart>,
}

/// A task that was not in an earlier group, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptApart {
    pub task: u64,
    /// The task of the earlier group it is kept apart from (the group's first for a lane or size).
    pub from_task: u64,
    pub kind: KeptApartKind,
}

/// Why `c` was not in `earlier`'s group (formed from `pool`, the candidates left then).
fn why_not_in(earlier: &[u64], pool: &[Candidate], c: &Candidate, full: bool) -> Option<KeptApart> {
    let first = pool
        .iter()
        .filter(|p| earlier.contains(&p.id))
        .min_by_key(|p| (p.rank, p.id))?;
    let mk = |from: u64, kind| KeptApart {
        task: c.id,
        from_task: from,
        kind,
    };
    if c.lane != first.lane {
        return Some(mk(first.id, KeptApartKind::Lane));
    }
    for m in pool.iter().filter(|p| earlier.contains(&p.id)) {
        if let Some(k) = apart_kind(m, c) {
            return Some(mk(m.id, k));
        }
    }
    full.then(|| mk(first.id, KeptApartKind::MaxSize))
}

/// The batches the waiting tasks would form if nothing changed, in landing order: what
/// [`form_batch`] says, asked again for what is left after each group, so the preview follows
/// the real rules (`window`, `max_size`, `moving`) and cannot drift from them.
pub fn plan_groups(
    waiting: &[Candidate],
    now: u64,
    window: Duration,
    max_size: usize,
    moving: usize,
) -> Vec<PlannedGroup> {
    plan_groups_d(
        waiting,
        now,
        window,
        max_size,
        moving,
        DEFAULT_DIFFICULT_MAX,
    )
}

/// [`plan_groups`] with `[plan] difficult_max` (#3052).
pub fn plan_groups_d(
    waiting: &[Candidate],
    now: u64,
    window: Duration,
    max_size: usize,
    moving: usize,
    difficult_max: usize,
) -> Vec<PlannedGroup> {
    let mut left: Vec<Candidate> = waiting.to_vec();
    let mut out: Vec<PlannedGroup> = vec![];
    // The candidates left before each group formed.
    let mut pools: Vec<Vec<Candidate>> = vec![];
    // One group takes at least one task, so this ends.
    while !left.is_empty() {
        let (tasks, end) = match form_batch_d(&left, now, window, max_size, moving, difficult_max) {
            Formation::Empty => break,
            Formation::Wait(t) => (select(&left, max_size, difficult_max), GroupEnd::Window(t)),
            Formation::Form(ids) => {
                let end = if max_size > 0 && ids.len() >= max_size {
                    GroupEnd::MaxSize
                } else {
                    GroupEnd::EndOfQueue
                };
                (ids, end)
            }
        };
        let lane = left
            .iter()
            .filter(|c| tasks.contains(&c.id))
            .min_by_key(|c| (c.rank, c.id))
            .map_or(Lane::Rust, |c| c.lane);
        pools.push(left.clone());
        left.retain(|c| !tasks.contains(&c.id));
        out.push(PlannedGroup {
            tasks,
            end,
            lane,
            kept_apart: vec![],
        });
    }
    // Why each task is not in the first earlier group that passed it over.
    for i in 1..out.len() {
        let mut kept = vec![];
        for &t in &out[i].tasks {
            let Some(c) = waiting.iter().find(|c| c.id == t) else {
                continue;
            };
            let found = (0..i).find_map(|e| {
                let full = max_size > 0 && out[e].tasks.len() >= max_size;
                why_not_in(&out[e].tasks, &pools[e], c, full)
            });
            kept.extend(found);
        }
        out[i].kept_apart = kept;
    }
    out
}

/// The running batches that still hold their lane: those not (`true`) in the red search. A red
/// batch in its ladder or split leaves the line, so the next batch may form beside it.
pub fn holding_lane(running: &[(Footprint, bool)]) -> Vec<Footprint> {
    running
        .iter()
        .filter(|(_, searching)| !searching)
        .map(|(f, _)| f.clone())
        .collect()
}

/// What keeps a batch from running beside the running ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocker {
    /// The lane's cap: `running` batches of `lane` run already.
    Cap { lane: Lane, running: usize },
    /// A running batch changes a file (or, in the same lane, a suite or behaviour) it does:
    /// the first few shared names.
    Overlap {
        batch: u64,
        files: Vec<String>,
        suites: Vec<String>,
    },
}

impl Lane {
    /// The stable name the views send.
    pub fn name(self) -> &'static str {
        match self {
            Lane::Rust => "rust",
            Lane::Clients => "clients",
        }
    }

    /// The badge words: "client-only" for clients, empty for Rust.
    pub fn badge(self) -> &'static str {
        match self {
            Lane::Rust => "",
            Lane::Clients => "client-only",
        }
    }
}

impl Blocker {
    /// "cap" or "overlap".
    pub fn kind(&self) -> &'static str {
        match self {
            Blocker::Cap { .. } => "cap",
            Blocker::Overlap { .. } => "overlap",
        }
    }

    /// The reason in words: "1 of 1 Rust batch running" (`parallel` is the cap) or
    /// "shares crates/daemon/src/http.rs with batch #1616".
    pub fn text(&self, parallel: usize) -> String {
        match self {
            Blocker::Cap { lane, running } => {
                let what = match lane {
                    Lane::Rust => "Rust",
                    Lane::Clients => "client-only",
                };
                format!("{running} of {parallel} {what} batch running")
            }
            Blocker::Overlap {
                batch,
                files,
                suites,
            } => {
                let mut names: Vec<String> = files.clone();
                names.extend(suites.iter().map(|s| format!("suite {s}")));
                if names.is_empty() {
                    format!("changes the same behaviour as batch #{batch}")
                } else {
                    format!("shares {} with batch #{batch}", names.join(", "))
                }
            }
        }
    }
}

/// How many shared names a [`Blocker::Overlap`] lists.
const SHARED_NAMES: usize = 3;

/// Why a batch with footprint `f` may not run while `running` (batch id, footprint) are: the
/// cap counts per lane (a client-only batch and a Rust batch share no cargo suite, so each lane
/// has its own `parallel` places, #2736), and it shares no file with any of them and no suite
/// with one of its own lane. `None`: it may run. [`may_run_alongside`] is this being `None`.
pub fn alongside_blocker(
    running: &[(u64, Footprint)],
    f: &Footprint,
    parallel: usize,
) -> Option<Blocker> {
    let same = running.iter().filter(|(_, r)| r.lane == f.lane).count();
    if same >= parallel {
        return Some(Blocker::Cap {
            lane: f.lane,
            running: same,
        });
    }
    running.iter().find_map(|(batch, r)| {
        let blocked = if r.lane == f.lane {
            r.overlaps(f)
        } else {
            !r.files.is_disjoint(&f.files)
        };
        blocked.then(|| Blocker::Overlap {
            batch: *batch,
            files: r
                .files
                .intersection(&f.files)
                .take(SHARED_NAMES)
                .cloned()
                .collect(),
            suites: if r.lane == f.lane {
                r.suites
                    .intersection(&f.suites)
                    .take(SHARED_NAMES)
                    .cloned()
                    .collect()
            } else {
                vec![]
            },
        })
    })
}

/// May a batch with this footprint run while these are running? See [`alongside_blocker`].
pub fn may_run_alongside(running: &[Footprint], f: &Footprint, parallel: usize) -> bool {
    let numbered: Vec<(u64, Footprint)> = running.iter().cloned().map(|r| (0, r)).collect();
    alongside_blocker(&numbered, f, parallel).is_none()
}

/// How many batches may be in verification at once when later ones are stacked on the merge
/// result of earlier ones (task 1385), sized like Zuul's dependent pipeline: it starts at 2,
/// grows by one after a merge, halves after a red and never falls below 1 (no speculation).
/// `max` (at least 1) caps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeculativeWindow {
    size: usize,
    max: usize,
}

impl SpeculativeWindow {
    /// The size a window starts at, when its cap allows it.
    pub const START: usize = 2;

    pub fn new(max: usize) -> Self {
        let max = max.max(1);
        SpeculativeWindow {
            size: Self::START.min(max),
            max,
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// The cap changed (the configuration was edited): the size stays, within the new cap.
    pub fn set_max(&mut self, max: usize) {
        self.max = max.max(1);
        self.size = self.size.min(self.max);
    }

    pub fn on_merge(&mut self) {
        self.size = (self.size + 1).min(self.max);
    }

    pub fn on_red(&mut self) {
        self.size = (self.size / 2).max(1);
    }

    /// The window after `outcomes` (oldest first, `true` went red) from a fresh start: what a
    /// restarted daemon rebuilds from the stored batch history.
    pub fn replay(max: usize, outcomes: &[bool]) -> Self {
        let mut w = Self::new(max);
        for red in outcomes {
            if *red {
                w.on_red();
            } else {
                w.on_merge();
            }
        }
        w
    }
}

/// How many recent batch outcomes [`batch_size`] is fed.
pub const RECENT_BATCHES: usize = 20;

/// The largest batch to form, following the recent red rate (task 1385, after Mergify's
/// dynamic batch size): `max_size` shrunk by the share of `recent` batches that went red
/// (`true`), never below 1. With no history it is `max_size`; a `max_size` of 0 (no cap)
/// stays 0.
pub fn batch_size(max_size: usize, recent: &[bool]) -> usize {
    if max_size == 0 || recent.is_empty() {
        return max_size;
    }
    let green = recent.iter().filter(|red| !**red).count();
    // Rounded up: one red in twenty keeps the full size (#3134).
    max_size
        .saturating_mul(green)
        .div_ceil(recent.len())
        .clamp(1, max_size)
}

/// May a verification result be used? Only for the exact commit it was built on: `result_base`
/// is the base the batch ran on, `current_base` the commit it is about to land onto.
pub fn usable_result(result_base: &str, current_base: &str) -> bool {
    !result_base.is_empty() && result_base == current_base
}

/// The tasks a red points at: those whose changes impact a suite that failed.
/// Empty if the failure cannot be pinned to anyone by impact.
pub fn blame_by_impact(failed: &BTreeSet<String>, tasks: &[(u64, &Footprint)]) -> Vec<u64> {
    tasks
        .iter()
        .filter(|(_, f)| !f.suites.is_disjoint(failed))
        .map(|(id, _)| *id)
        .collect()
}

/// What a red tells about whose change it is: the files of the failing tests (found by name,
/// or named in the failure text), the files those tests are measured to run, and the words of
/// the failure text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    /// Files that define a failing test, or that the failure text names.
    pub test_files: BTreeSet<String>,
    /// Files the failing tests execute, from the coverage map.
    pub covered_files: BTreeSet<String>,
    /// Identifiers of the failure text (see [`failure_tokens`]).
    pub tokens: BTreeSet<String>,
}

/// One task's change, for [`rank_suspects`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskDiff {
    pub id: u64,
    pub files: BTreeSet<String>,
    /// The lines the task adds, as one text.
    pub added: String,
}

/// Does `a` name `b`: the same path, or one is the other's tail (a log prints `src/a.rs`, the
/// repository says `crates/x/src/a.rs`)?
fn same_file(a: &str, b: &str) -> bool {
    let a = a.trim_start_matches("./");
    let b = b.trim_start_matches("./");
    !a.is_empty()
        && !b.is_empty()
        && (a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}")))
}

/// The identifiers of a failure text that a change could have introduced: runs of letters,
/// digits and `_ . -` of at least five characters with a letter in them, and the pieces of
/// those between the dots and dashes (`painter.testpaint` gives itself, `painter` and
/// `testpaint`). Hex strings (commits, hashes) are left out. At most 400.
pub fn failure_tokens(text: &str) -> BTreeSet<String> {
    const KEEP: usize = 400;
    let mut out = BTreeSet::new();
    let keep = |t: &str| -> Option<String> {
        let t = t.trim_matches(|c: char| c == '.' || c == '-' || c == '_');
        let hex = t.len() >= 7 && t.chars().all(|c| c.is_ascii_hexdigit());
        (t.chars().count() >= 5 && t.chars().any(char::is_alphabetic) && !hex)
            .then(|| t.to_string())
    };
    for w in text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))) {
        if out.len() >= KEEP {
            break;
        }
        out.extend(keep(w));
        if w.contains(['.', '-']) {
            out.extend(w.split(['.', '-']).filter_map(keep));
        }
    }
    out
}

/// Rank the tasks of a red batch by how likely each one's change is the cause, best first
/// (ties keep the batch's order). A task scores
///
/// - 3 for each failing-test file its change touches,
/// - 1 for each file the failing tests execute that it touches (at most 3),
/// - for each word of the failure text that its added lines contain, 1 divided by the number
///   of tasks that add that word: a word only one task adds points at it, a word every task
///   adds points at nobody.
pub fn rank_suspects(ev: &Evidence, tasks: &[TaskDiff]) -> Vec<(u64, f64)> {
    let adders = |t: &str| tasks.iter().filter(|d| d.added.contains(t)).count();
    let shared: Vec<(&String, usize)> = ev
        .tokens
        .iter()
        .map(|t| (t, adders(t)))
        .filter(|(_, n)| *n > 0)
        .collect();
    let mut out: Vec<(u64, f64)> = tasks
        .iter()
        .map(|d| {
            let test = ev
                .test_files
                .iter()
                .filter(|f| d.files.iter().any(|x| same_file(f, x)))
                .count();
            let covered = ev
                .covered_files
                .iter()
                .filter(|f| d.files.iter().any(|x| same_file(f, x)))
                .count()
                .min(3);
            let words: f64 = shared
                .iter()
                .filter(|(t, _)| d.added.contains(t.as_str()))
                .map(|(_, n)| 1.0 / *n as f64)
                .sum();
            (d.id, 3.0 * test as f64 + covered as f64 + words)
        })
        .collect();
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// The one task to try alone first: the best of `ranked` when it scores at least 1 (one
/// failing-test file, or one word only it adds) and clearly more than the next. `None` when
/// the evidence does not single anyone out; the search then goes as it always has.
pub fn top_suspect(ranked: &[(u64, f64)]) -> Option<u64> {
    let (id, best) = *ranked.first()?;
    let next = ranked.get(1).map_or(0.0, |r| r.1);
    (best >= 1.0 && best >= next * 1.5 + 0.01).then_some(id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bisect {
    /// Red on its own.
    Culprit(u64),
    /// Each half is green on its own but the whole is red, or the whole is not
    /// red any more: no single task to blame. Ask.
    Unclear,
}

/// Narrow a red batch by halves. `red(ids)` runs the suites over just those
/// tasks (in order) and says whether they fail. The first half is tried
/// first; if it is green the second half is tried; if both are green the red
/// comes from the two together and bisection stops.
pub fn bisect(ids: &[u64], red: &mut dyn FnMut(&[u64]) -> bool) -> Bisect {
    match ids {
        [] => Bisect::Unclear,
        [one] => {
            if red(&[*one]) {
                Bisect::Culprit(*one)
            } else {
                Bisect::Unclear
            }
        }
        _ => {
            let (a, b) = ids.split_at(ids.len() / 2);
            if red(a) {
                return bisect(a, red);
            }
            if red(b) {
                return bisect(b, red);
            }
            Bisect::Unclear
        }
    }
}

/// The most runs of `red` that [`bisect`] makes over `n` tasks when exactly one of them is red
/// alone (#2658). Each level asks the first half and then the second (two runs) and goes on
/// with the larger half; a single task is asked once. Display only: the split search never reads
/// it, and a red that needs several tasks can take more runs than this.
pub fn bisect_bound(n: usize) -> usize {
    match n {
        0 => 0,
        1 => 1,
        _ => 2 + bisect_bound(n.div_ceil(2)),
    }
}

/// What splitting a red batch found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pin {
    /// Each group reproduces the red and nothing smaller in it does: a group of one is a
    /// task that breaks it alone, a larger group tasks that break it only together. Tasks
    /// in no group are not to blame.
    Groups(Vec<Vec<u64>>),
    /// Every task reproduces it alone (of a batch of more than one) and the base alone is red
    /// too: the red is the base's, not any task's.
    Base,
}

/// Split a red batch (`ids`, known red as a whole) to find who breaks it. `red(ids)` runs
/// the suites over just those tasks and says whether they fail. A half that is red is
/// searched further; if neither half is red the red needs several tasks, and the set is
/// shrunk one task at a time to the ones that are needed.
///
/// `red(&[])` runs the suites over the base with no task and is asked first, before any split:
/// a red there makes it the base's at once (one run, not a bisect of every task). Each task can be red alone with a red of its own (on
/// 2026-11-18 one task failed `cargo fmt` and the other clippy), and calling that the base's
/// blamed nobody and held both forever.
pub fn pin(ids: &[u64], red: &mut dyn FnMut(&[u64]) -> bool) -> Pin {
    pin_with(ids, red, None, &mut |_| {}, true)
}

/// [`pin`] where the two halves of each split are asked together: `pair(a, b)` runs both at once
/// and answers `(red(a), red(b))`. It finds what [`pin`] finds for the same answers (`pair` is
/// asked the very questions `pin` asks one after the other); only when the answers come differs.
pub fn pin_paired(ids: &[u64], red: &mut dyn FnMut(&[u64]) -> bool, pair: PairFn) -> Pin {
    pin_with(ids, red, Some(pair), &mut |_| {}, true)
}

/// [`pin`] / [`pin_paired`] that also says, as soon as a split shows it, which half passed while
/// its sibling is red: `passed(half)` is called with the green half before the red one is
/// searched further. Only a split with exactly one red half calls it: when neither half is red
/// the red needs tasks from both and no half is offered, and when both are red there is no
/// passing half to offer. The tasks found are the same as [`pin`] finds for the same answers.
pub fn pin_early(
    ids: &[u64],
    red: &mut dyn FnMut(&[u64]) -> bool,
    pair: Option<PairFn>,
    passed: &mut dyn FnMut(&[u64]),
    base_first: bool,
) -> Pin {
    pin_with(ids, red, pair, passed, base_first)
}

/// [`pin_early`] that first runs `suspect` alone (one `red` call, when there is more than one task
/// and the suspect is among them). Red alone, it is the answer: a group of that one task, and
/// nothing else is run. Green alone, the search goes on over every task as [`pin_early`]
/// does: the suspect may still be needed with another to break it.
pub fn pin_early_guessed(
    ids: &[u64],
    suspect: Option<u64>,
    red: &mut dyn FnMut(&[u64]) -> bool,
    pair: Option<PairFn>,
    passed: &mut dyn FnMut(&[u64]),
    base_first: bool,
) -> Pin {
    pin_early_checked(ids, suspect, red, pair, passed, base_first, &mut |_, _| {
        false
    })
}

/// What a run alone proves, given a way to ask the base: `shares(subset, red)` is true when every
/// failing test the subset showed is also failing on the base (it may call `red(&[])` to learn
/// the base's). Unknown names on either side must answer false.
pub type SharesFn<'a> = &'a mut dyn FnMut(&[u64], &mut dyn FnMut(&[u64]) -> bool) -> bool;

/// [`pin_early_guessed`] that asks the base before it blames the suspect (#2397).
///
/// With `base_first` (the failing tests are rerun by name, so a red base is the same red) and
/// more than one task, `red(&[])` is asked before the suspect; a red base is [`Pin::Base`] and no
/// task is run. Without `base_first` (whole suites rerun) a red suspect is asked
/// `shares(&[s], red)` next: when all its failures are the base's, the red is the base's
/// ([`Pin::Base`]) and the suspect is not blamed.
pub fn pin_early_checked(
    ids: &[u64],
    suspect: Option<u64>,
    red: &mut dyn FnMut(&[u64]) -> bool,
    pair: Option<PairFn>,
    passed: &mut dyn FnMut(&[u64]),
    base_first: bool,
    shares: SharesFn,
) -> Pin {
    pin_early_probed(ids, suspect, red, None, pair, passed, base_first, shares)
}

/// Runs several sets at once and answers, in order, whether each is red.
pub type ProbeFn<'a> = &'a mut dyn FnMut(&[Vec<u64>]) -> Vec<bool>;

/// [`pin_early_checked`] that, once the suspect (if any) is cleared, probes the members
/// side by side when `probe` is given: each member but the last alone, all at once. One red is
/// the culprit; several red are each blamed; none red leaves the last as the culprit once it
/// is confirmed red alone (one more run). A red that no single member explains (the last is
/// green alone too) goes on to the halving search.
#[allow(clippy::too_many_arguments)]
pub fn pin_early_probed(
    ids: &[u64],
    suspect: Option<u64>,
    red: &mut dyn FnMut(&[u64]) -> bool,
    probe: Option<ProbeFn>,
    pair: Option<PairFn>,
    passed: &mut dyn FnMut(&[u64]),
    base_first: bool,
    shares: SharesFn,
) -> Pin {
    let mut base_asked = false;
    if let Some(s) = suspect.filter(|s| ids.len() > 1 && ids.contains(s)) {
        if base_first {
            base_asked = true;
            if red(&[]) {
                return Pin::Base;
            }
        }
        if red(&[s]) {
            if !base_first && shares(&[s], red) {
                return Pin::Base;
            }
            return Pin::Groups(vec![vec![s]]);
        }
    }
    if let Some(probe) = probe.filter(|_| ids.len() > 1) {
        if base_first && !base_asked {
            base_asked = true;
            if red(&[]) {
                return Pin::Base;
            }
        }
        let (last, rest) = ids.split_last().expect("more than one task");
        let sets: Vec<Vec<u64>> = rest.iter().map(|i| vec![*i]).collect();
        let answers = probe(&sets);
        if answers.len() == rest.len() {
            let reds: Vec<u64> = rest
                .iter()
                .zip(&answers)
                .filter(|(_, r)| **r)
                .map(|(i, _)| *i)
                .collect();
            // Every member probed red alone looks like the base's red, two members of two
            // included, and no green probe says otherwise: the base is asked before any of
            // them is blamed. With `base_first` it already was.
            if !base_first && reds.len() == rest.len() && red(&[]) {
                return Pin::Base;
            }
            if !reds.is_empty() {
                return Pin::Groups(reds.into_iter().map(|i| vec![i]).collect());
            }
            if red(&[*last]) {
                return Pin::Groups(vec![vec![*last]]);
            }
        }
    }
    pin_with_base(ids, red, pair, passed, base_first, base_asked)
}

/// One task blamed by impact, with nothing else to split: it is run before it is blamed. Green
/// alone, or red only with the base's own failures, it is cleared (no group).
pub fn pin_single(id: u64, red: &mut dyn FnMut(&[u64]) -> bool, shares: SharesFn) -> Pin {
    if !red(&[id]) || shares(&[id], red) {
        return Pin::Groups(vec![]);
    }
    Pin::Groups(vec![vec![id]])
}

/// How the finish of a sub-batch that was green on the red tests (R) ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finished {
    /// It landed: its tasks are on the base.
    Landed,
    /// The base moved after R was run, and R is red on the base as it is now: the sub-batch is
    /// searched further (a single task is sent back, with what landed before it named).
    RedOnR,
    /// The rest of its checks (what the red round had not proven) are red: not landed.
    RedElsewhere,
    /// It could not land now (landing is off for it, the search is stopping): it stays in the
    /// batch for the next round, blamed on nobody.
    Left,
}

/// What the search of sub-batches asks of the engine.
pub struct SubOps<'a> {
    /// Run R over each set of tasks, side by side when several are asked at once, and say
    /// which are red. An empty set is the base alone.
    pub probe: &'a mut dyn FnMut(&[Vec<u64>]) -> Vec<bool>,
    /// Finish a sub-batch that was green on R (what the red round had not proven, lint, the
    /// build) and land it.
    pub finish: &'a mut dyn FnMut(&[u64]) -> Finished,
    /// The search must stop (an update is waiting, the service gave no answer).
    pub halt: &'a dyn Fn() -> bool,
}

/// What [`pin_sub_batches`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubFound {
    pub pin: Pin,
    /// The sub-batches that landed, in the order they did.
    pub landed: Vec<Vec<u64>>,
    /// A task sent back with the tasks that landed while it was green: it breaks R together
    /// with them.
    pub interacts: Vec<(u64, Vec<u64>)>,
}

/// Split a red batch (`ids`, known red on R as a whole) into sub-batches that each go their own
/// way: the two halves are probed side by side (with the base alone beside them when
/// `base_first`); a half green on R is finished and lands at once, without waiting for its red
/// sibling's search; a red half is split again; a single red task is sent back. When both
/// halves are green on R (an interaction) the first lands, and the second is probed on top of
/// it: red there, it is searched further on the new base, so what already landed is never sent
/// back. `suspect` is run alone first, as [`pin_early_guessed`] does.
pub fn pin_sub_batches(
    ids: &[u64],
    suspect: Option<u64>,
    base_first: bool,
    ops: &mut SubOps,
) -> SubFound {
    search_subs(ids, suspect, base_first, usize::MAX, ops).0
}

/// [`pin_sub_batches`] that starts no probe once `cap` runs are used; true when it refused one.
fn search_subs(
    ids: &[u64],
    suspect: Option<u64>,
    base_first: bool,
    cap: usize,
    ops: &mut SubOps,
) -> (SubFound, bool) {
    let mut s = SubSearch {
        ops,
        groups: vec![],
        landed: vec![],
        interacts: vec![],
        base_red: false,
        green_at: vec![],
        used: 0,
        cap,
        cut: false,
    };
    if let Some(t) = suspect.filter(|t| ids.len() > 1 && ids.contains(t)) {
        if s.probe_one(vec![t]) == Some(true) {
            // Red alone: ask the base alone too, so a red base is not blamed on the suspect.
            let pin = if s.probe_one(vec![]) == Some(true) {
                Pin::Base
            } else {
                Pin::Groups(vec![vec![t]])
            };
            let found = SubFound {
                pin,
                landed: vec![],
                interacts: vec![],
            };
            return (found, s.cut);
        }
    }
    s.solve(ids, base_first && ids.len() > 1, &[]);
    let halted = (s.ops.halt)();
    let singles = s.groups.len() == ids.len() && s.groups.iter().all(|g| g.len() == 1);
    // Nothing found and nothing landed (landing was not possible): shrink as the search
    // always did, so the round does not go round again with the same red.
    if !halted && !s.base_red && s.groups.is_empty() && s.landed.is_empty() && ids.len() > 1 {
        s.shrink(ids);
    }
    if !halted
        && !s.base_red
        && !base_first
        && ids.len() > 1
        && s.landed.is_empty()
        && singles
        && s.probe_one(vec![]) == Some(true)
    {
        s.base_red = true;
    }
    let pin = if s.base_red {
        Pin::Base
    } else {
        Pin::Groups(s.groups)
    };
    let found = SubFound {
        pin,
        landed: s.landed,
        interacts: s.interacts,
    };
    (found, s.cut)
}

/// The most test runs a red batch's search may use before it hands over to the blame by the
/// model (the probes of base, halves and members; the finishes that land what proved green are not counted).
pub const SEARCH_RUN_CAP: usize = 6;

/// The largest batch whose members are probed side by side, each alone, instead of halved.
pub const MEMBER_PROBE_MAX: usize = 8;

/// What the known-red ledger already says of the base tip the search runs over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaseKnown {
    /// The ledger has nothing: the base is probed when the search needs it.
    Unknown,
    /// Every red test is already recorded red on this tip: no probe of the base alone is run,
    /// and the red is the base's.
    Red,
}

/// [`pin_sub_batches`] with the ledger's word on the base and a cap on the runs. A base the
/// ledger knows red is answered at once, with no run. Once `cap` runs are used no further probe
/// starts: the answers already paid for are still acted on (a single red task is blamed, a green
/// half finishes and lands), and `handed_over` is set when a probe was refused, leaving what is
/// still unproven to the model's blame. The caller's own `halt` still ends the search anywhere.
pub fn pin_sub_batches_bounded(
    ids: &[u64],
    suspect: Option<u64>,
    base_first: bool,
    known: BaseKnown,
    cap: usize,
    ops: &mut SubOps,
) -> (SubFound, bool) {
    if known == BaseKnown::Red && ids.len() > 1 {
        let found = SubFound {
            pin: Pin::Base,
            landed: vec![],
            interacts: vec![],
        };
        return (found, false);
    }
    search_subs(ids, suspect, base_first, cap, ops)
}

struct SubSearch<'a, 'b> {
    ops: &'b mut SubOps<'a>,
    groups: Vec<Vec<u64>>,
    landed: Vec<Vec<u64>>,
    interacts: Vec<(u64, Vec<u64>)>,
    base_red: bool,
    /// For each set that was green on R: how many tasks had landed by then.
    green_at: Vec<(Vec<u64>, usize)>,
    /// The runs probed so far, and the most that may be started.
    used: usize,
    cap: usize,
    /// A probe was refused by the cap.
    cut: bool,
}

fn sorted(ids: &[u64]) -> Vec<u64> {
    let mut k = ids.to_vec();
    k.sort_unstable();
    k
}

impl SubSearch<'_, '_> {
    fn landed_count(&self) -> usize {
        self.landed.iter().map(Vec::len).sum()
    }

    /// Probe `sets`, or `None` when the cap is used up: tested before the runs start, never
    /// after, so every answer asked for is read.
    fn probe(&mut self, sets: &[Vec<u64>]) -> Option<Vec<bool>> {
        if self.used >= self.cap {
            self.cut = true;
            return None;
        }
        self.used += sets.len();
        Some((self.ops.probe)(sets))
    }

    fn probe_one(&mut self, set: Vec<u64>) -> Option<bool> {
        self.probe(&[set])
            .map(|r| r.first().copied().unwrap_or(false))
    }

    fn blame(&mut self, id: u64, with: &[u64]) {
        self.groups.push(vec![id]);
        if !with.is_empty() {
            self.interacts.push((id, with.to_vec()));
        }
    }

    /// Search `ids`, known red on R as they stand. `with_base`: ask the base alone beside the
    /// halves. `with`: the tasks that landed while these were green, named when one is sent
    /// back.
    fn solve(&mut self, ids: &[u64], with_base: bool, with: &[u64]) {
        if (self.ops.halt)() {
            return;
        }
        match ids {
            [] => return,
            [one] => {
                self.blame(*one, with);
                return;
            }
            _ => {}
        }
        let (a, b) = ids.split_at(ids.len() / 2);
        let mut sets = vec![a.to_vec(), b.to_vec()];
        if with_base {
            sets.push(vec![]);
        }
        let Some(r) = self.probe(&sets) else {
            return;
        };
        if (self.ops.halt)() {
            return;
        }
        if with_base && r.get(2).copied().unwrap_or(false) {
            self.base_red = true;
            return;
        }
        let (ra, rb) = (
            r.first().copied().unwrap_or(false),
            r.get(1).copied().unwrap_or(false),
        );
        let mark = self.landed_count();
        for (half, red) in [(a, ra), (b, rb)] {
            if !red {
                self.green_at.push((sorted(half), mark));
            }
        }
        match (ra, rb) {
            (true, true) => {
                self.solve(a, false, with);
                self.solve(b, false, with);
            }
            (false, true) => {
                self.land(a, with);
                self.solve(b, false, with);
            }
            (true, false) => {
                self.land(b, with);
                self.solve(a, false, with);
            }
            (false, false) => {
                // Each half is green on R and the whole is red: they break it together. The
                // first lands; the second is probed on top of it by its own finish.
                let (fa, fb) = (self.land(a, with), self.land(b, with));
                let none = |f: Finished| matches!(f, Finished::Left | Finished::RedElsewhere);
                if none(fa) && none(fb) && self.landed_count() == mark {
                    self.shrink(ids);
                }
            }
        }
    }

    /// Finish `half`, which was green on R, and land it; a half that turns out red on R on the
    /// base as it is now is searched further.
    fn land(&mut self, half: &[u64], with: &[u64]) -> Finished {
        if (self.ops.halt)() {
            return Finished::Left;
        }
        let f = (self.ops.finish)(half);
        match f {
            Finished::Landed => self.landed.push(half.to_vec()),
            Finished::RedOnR => {
                let since = self
                    .green_at
                    .iter()
                    .rev()
                    .find(|(k, _)| *k == sorted(half))
                    .map_or(0, |(_, n)| *n);
                let mut with = with.to_vec();
                for t in self.landed.iter().flatten().skip(since) {
                    if !with.contains(t) {
                        with.push(*t);
                    }
                }
                self.solve(half, false, &with);
            }
            Finished::RedElsewhere if half.len() == 1 => self.blame(half[0], &[]),
            Finished::RedElsewhere | Finished::Left => {}
        }
        f
    }

    /// Shrink a set that is red as a whole but whose halves are not, one task at a time, to
    /// the tasks that are needed.
    fn shrink(&mut self, ids: &[u64]) {
        // No run left to narrow it with: nobody is named for the whole set.
        if self.used >= self.cap {
            self.cut = true;
            return;
        }
        let mut cur = ids.to_vec();
        for id in ids {
            if cur.len() <= 2 || (self.ops.halt)() {
                break;
            }
            let without: Vec<u64> = cur.iter().copied().filter(|x| x != id).collect();
            match self.probe_one(without.clone()) {
                Some(true) => cur = without,
                Some(false) => {}
                None => break,
            }
        }
        self.groups.push(cur);
    }
}

type PairFn<'a> = &'a mut dyn FnMut(&[u64], &[u64]) -> (bool, bool);

fn pin_with(
    ids: &[u64],
    red: &mut dyn FnMut(&[u64]) -> bool,
    pair: Option<PairFn>,
    passed: &mut dyn FnMut(&[u64]),
    base_first: bool,
) -> Pin {
    pin_with_base(ids, red, pair, passed, base_first, false)
}

fn pin_with_base(
    ids: &[u64],
    red: &mut dyn FnMut(&[u64]) -> bool,
    mut pair: Option<PairFn>,
    passed: &mut dyn FnMut(&[u64]),
    base_first: bool,
    base_asked: bool,
) -> Pin {
    // A batch of several is red as a whole: ask the base alone first. `red` narrows to the
    // failing tests the batch showed, so a red here is the same red on the base, and splitting
    // would only find every task "guilty" of it (batch #1010 took 155 minutes to say so).
    // A green base leaves the search as it was: each task red alone with a red of its own
    // (2026-11-18) is still blamed.
    if base_first && !base_asked && ids.len() > 1 && red(&[]) {
        return Pin::Base;
    }
    let mut groups: Vec<Vec<u64>> = vec![];
    pin_into(ids, red, &mut pair, passed, &mut groups);
    if !base_first
        && ids.len() > 1
        && groups.len() == ids.len()
        && groups.iter().all(|g| g.len() == 1)
        && red(&[])
    {
        return Pin::Base;
    }
    Pin::Groups(groups)
}

fn pin_into(
    ids: &[u64],
    red: &mut dyn FnMut(&[u64]) -> bool,
    pair: &mut Option<PairFn>,
    passed: &mut dyn FnMut(&[u64]),
    out: &mut Vec<Vec<u64>>,
) {
    match ids {
        [] => {}
        [one] => out.push(vec![*one]),
        _ => {
            let (a, b) = ids.split_at(ids.len() / 2);
            let (ra, rb) = match pair {
                Some(p) => p(a, b),
                None => (red(a), red(b)),
            };
            if !ra && !rb {
                let mut cur = ids.to_vec();
                for id in ids {
                    if cur.len() <= 2 {
                        break;
                    }
                    let without: Vec<u64> = cur.iter().copied().filter(|x| x != id).collect();
                    if red(&without) {
                        cur = without;
                    }
                }
                out.push(cur);
                return;
            }
            // One half green, the other red: the green half is offered before the search of
            // the red one goes on.
            if ra && !rb {
                passed(b);
            } else if rb && !ra {
                passed(a);
            }
            if ra {
                pin_into(a, red, pair, passed, out);
            }
            if rb {
                pin_into(b, red, pair, passed, out);
            }
        }
    }
}

/// After the base moved under a verified batch, must the suites run again?
/// Yes if a moved path is one the batch touches, or impacts a suite the batch
/// selected. `impacts` maps a path to the suites it impacts.
pub fn needs_reverify(
    moved: &[String],
    batch: &Footprint,
    impacts: &dyn Fn(&str) -> Vec<String>,
) -> bool {
    moved
        .iter()
        .any(|p| batch.files.contains(p) || impacts(p).iter().any(|s| batch.suites.contains(s)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn cand(id: u64, rank: u64, ready_at: u64) -> Candidate {
        Candidate {
            id,
            rank,
            ready_at,
            footprint: Footprint::default(),
            apart_from: BTreeSet::new(),
            predicted_apart: BTreeSet::new(),
            lane: Lane::Rust,
            passed_over: 0,
            difficult: false,
            ..Default::default()
        }
    }

    fn star(first: u64) -> Vec<Candidate> {
        // Task 1 conflicts with 2-9; `first` ranks first.
        (1..=9)
            .map(|id| {
                let mut c = cand(id, if id == first { 0 } else { id }, 0);
                if id >= 2 {
                    c.apart_from.insert(1);
                }
                c
            })
            .collect()
    }

    #[test]
    fn a_star_graph_ranked_at_a_leaf_takes_every_leaf() {
        assert_eq!(select(&star(2), 0, 3), vec![2, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn a_star_graph_ranked_at_the_centre_takes_the_centre_alone() {
        assert_eq!(select(&star(1), 0, 3), vec![1]);
    }

    #[test]
    fn select_always_holds_the_top_ranked_task_and_keeps_max_size_and_lanes() {
        let mut w = star(5);
        assert!(select(&w, 3, 3).contains(&5));
        assert_eq!(select(&w, 3, 3).len(), 3);
        w[6].lane = Lane::Clients;
        assert!(!select(&w, 0, 3).contains(&7));
    }

    #[test]
    fn a_task_passed_over_three_times_is_taken_first() {
        let mut w = star(2);
        w[0].passed_over = MAX_PASSED_OVER;
        assert_eq!(select(&w, 0, 3), vec![1]);
        w[0].passed_over = MAX_PASSED_OVER - 1;
        assert_eq!(select(&w, 0, 3).len(), 8);
        assert_eq!(passed_over_by(&w, &[2, 3]), vec![1]);
    }

    #[test]
    fn one_swap_lets_two_in() {
        // 1 first; 2 conflicts with 3 and 4; 3 and 4 do not conflict. Greedy by degree could
        // take 2 only if it had the fewest conflicts; the result must hold 3 and 4.
        let mut w: Vec<Candidate> = (1..=4).map(|i| cand(i, i, 0)).collect();
        w[1].apart_from.extend([3, 4]);
        assert_eq!(select(&w, 0, 3), vec![1, 3, 4]);
    }

    fn hard(id: u64) -> Candidate {
        Candidate {
            difficult: true,
            ..cand(id, id, 0)
        }
    }

    #[test]
    fn a_difficult_task_is_batched_with_at_most_difficult_max_minus_one_others() {
        let mut w: Vec<Candidate> = vec![hard(1)];
        w.extend((2..=9).map(|i| cand(i, i, 0)));
        assert_eq!(select(&w, 32, 3), vec![1, 2, 3]);
        assert_eq!(select(&w, 32, 1), vec![1]);
        // The cap never exceeds max_size.
        assert_eq!(select(&w, 2, 5).len(), 2);
    }

    #[test]
    fn two_difficult_tasks_that_conflict_never_share_a_batch() {
        let mut w = vec![hard(1), hard(2), cand(3, 3, 0)];
        w[0].predicted_apart.insert(2);
        w[1].predicted_apart.insert(1);
        let first = select(&w, 32, 3);
        assert!(first.contains(&1) && !first.contains(&2));
        let rest: Vec<Candidate> = w.into_iter().filter(|c| !first.contains(&c.id)).collect();
        assert_eq!(select(&rest, 32, 3), vec![2]);
    }

    #[test]
    fn clean_tasks_still_fill_a_batch_to_max_size_without_the_difficult_one() {
        let mut w: Vec<Candidate> = (1..=6).map(|i| cand(i, i, 0)).collect();
        w.push(hard(7));
        // Clean tasks rank first: the difficult one is left for its own small batch.
        assert_eq!(select(&w, 4, 3), vec![1, 2, 3, 4]);
        let rest: Vec<Candidate> = w.into_iter().filter(|c| c.id > 4).collect();
        let g: Vec<Vec<u64>> = plan_groups_d(&rest, 0, Duration::ZERO, 4, 0, 3)
            .into_iter()
            .map(|g| g.tasks)
            .collect();
        // A clean-led batch takes the one difficult task that is left (#3135).
        assert_eq!(g, vec![vec![5, 6, 7]]);
    }

    #[test]
    fn a_clean_led_batch_takes_at_most_one_difficult_task() {
        let w = vec![cand(1, 1, 0), hard(2), hard(3), cand(4, 4, 0)];
        assert_eq!(select(&w, 32, 3), vec![1, 2, 4]);
    }

    #[test]
    fn difficulty_comes_from_the_base_overlap_many_conflicts_or_a_hotspot() {
        let none = BTreeSet::new();
        let files: BTreeSet<String> = ["crates/daemon/src/landing.rs".to_string()].into();
        let hot = vec![
            "crates/daemon/src/landing.rs".to_string(),
            "crates/core/src/**".into(),
        ];
        let r = difficult_reason(Some(&["a.rs".to_string()]), false, &[], &none, &[]).unwrap();
        assert_eq!(r, "conflicts with the base in a.rs");
        assert!(difficult_reason(None, true, &[], &none, &[]).is_some());
        assert!(difficult_reason(None, false, &[false; 2], &none, &[]).is_some());
        // Pairs whose other side conflicts with the base do not count.
        assert!(difficult_reason(None, false, &[true, true], &none, &[]).is_none());
        assert!(difficult_reason(None, false, &[false, true], &none, &[]).is_none());
        assert_eq!(
            difficult_reason(None, false, &[false, true, false], &none, &[]).unwrap(),
            "conflicts with 2 waiting tasks"
        );
        assert!(difficult_reason(None, false, &[false], &none, &[]).is_none());
        assert!(difficult_reason(None, false, &[], &files, &[]).is_none());
        assert!(difficult_reason(None, false, &[], &files, &hot)
            .unwrap()
            .contains("hotspot"));
        let deep: BTreeSet<String> = ["crates/core/src/a/b.rs".to_string()].into();
        assert!(difficult_reason(None, false, &[], &deep, &hot).is_some());
    }

    fn listed(id: u64, files: &[&str], solo: bool) -> Candidate {
        Candidate {
            footprint: Footprint::new([], []).with_lists(files.iter().copied(), solo),
            ..cand(id, id, 0)
        }
    }

    #[test]
    fn a_solo_task_forms_a_batch_of_its_own() {
        assert!(deletes_most(10, 6) && !deletes_most(10, 5) && !deletes_most(0, 3));
        let w = [
            listed(1, &["a.rs"], false),
            listed(2, &["b.rs"], true),
            listed(3, &[], false),
        ];
        // The solo task is left out of a batch that has others, and takes none in.
        assert_eq!(select(&w, 0, 3), vec![1, 3]);
        let mut first = [w[1].clone(), w[0].clone(), w[2].clone()];
        first[0].rank = 0;
        assert_eq!(select(&first, 0, 3), vec![2]);
        assert!(Footprint::default().union(&w[1].footprint).solo);
    }

    #[test]
    fn tasks_touching_one_list_file_are_apart() {
        let w = [
            listed(1, &["lib.rs"], false),
            listed(2, &["lib.rs"], false),
            listed(3, &["main.rs"], false),
        ];
        assert_eq!(select(&w, 0, 3), vec![1, 3]);
    }

    fn risky(id: u64, rank: u64, risk: Risk) -> Candidate {
        Candidate {
            risk,
            ..cand(id, rank, 0)
        }
    }

    #[test]
    fn a_never_task_forms_a_batch_of_its_own() {
        let w = [
            cand(1, 1, 0),
            risky(2, 2, Risk::Never),
            cand(3, 3, 0),
            risky(4, 4, Risk::Never),
        ];
        assert_eq!(batches(&w), vec![vec![1, 3], vec![2, 4]]);
        let first = [risky(1, 1, Risk::Never), cand(2, 2, 0)];
        assert_eq!(select(&first, 0, 3), vec![1]);
    }

    #[test]
    fn a_batch_takes_at_most_one_iffy_task() {
        let w = [
            risky(1, 1, Risk::Iffy),
            cand(2, 2, 0),
            risky(3, 3, Risk::Iffy),
            cand(4, 4, 0),
        ];
        assert_eq!(batches(&w), vec![vec![1, 2, 4], vec![3]]);
    }

    #[test]
    fn planned_groups_name_the_risk_rule_that_split_them() {
        let w = [
            risky(1, 1, Risk::Iffy),
            risky(2, 2, Risk::Iffy),
            risky(3, 3, Risk::Never),
        ];
        let g = plan_groups(&w, 0, Duration::ZERO, 0, 0);
        let phrases: Vec<(u64, String)> = g
            .iter()
            .flat_map(|g| {
                g.kept_apart
                    .iter()
                    .map(|k| (k.task, k.kind.phrase(k.from_task)))
            })
            .collect();
        assert_eq!(
            phrases,
            vec![
                (2, "iffy: one per batch".to_string()),
                (3, "lands alone: test step skipped".to_string())
            ]
        );
    }

    fn untested(id: u64, rank: u64) -> Candidate {
        Candidate {
            untested: true,
            ..cand(id, rank, 0)
        }
    }

    #[test]
    fn select_puts_an_untested_task_in_a_batch_of_its_own() {
        let w = [untested(1, 1), cand(2, 2, 0), cand(3, 3, 0)];
        assert_eq!(select(&w, 0, 3), vec![1]);
    }

    #[test]
    fn select_skips_an_untested_task_behind_a_tested_one_and_takes_the_rest() {
        let w = [cand(1, 1, 0), untested(2, 2), cand(3, 3, 0), untested(4, 4)];
        assert_eq!(select(&w, 0, 3), vec![1, 3]);
        assert_eq!(select(&w[1..], 0, 3), vec![2, 4]);
    }

    #[test]
    fn an_untested_first_task_still_drains_the_queue() {
        let w = [untested(1, 1), untested(2, 2), cand(3, 3, 0)];
        assert_eq!(batches(&w), vec![vec![1, 2], vec![3]]);
    }

    fn laned(id: u64, lane: Lane) -> Candidate {
        Candidate {
            lane,
            footprint: Footprint {
                files: [format!("f{id}")].into(),
                lane,
                ..Default::default()
            },
            ..cand(id, id, 0)
        }
    }

    fn red(id: u64, rank: u64, ready_at: u64) -> Candidate {
        Candidate {
            red: true,
            ..cand(id, rank, ready_at)
        }
    }

    #[test]
    fn a_ready_red_fix_forms_a_batch_of_its_own_ahead_of_older_waiting_work() {
        let w = [cand(1, 1, 0), cand(2, 2, 0), red(3, 3_000_000_000, 90)];
        // Open window and tasks on their way: a red fix still forms now, alone.
        assert_eq!(
            form_batch(&w, 100, Duration::from_secs(600), 10, 3),
            Formation::Form(vec![3])
        );
    }

    #[test]
    fn red_fixes_batch_together_and_never_with_other_work() {
        let w = [cand(1, 1, 0), red(2, 2, 0), cand(3, 3, 0), red(4, 4, 0)];
        assert_eq!(
            form_batch(&w, 100, Duration::ZERO, 10, 0),
            Formation::Form(vec![2, 4])
        );
        // The others form once the red fixes have left the queue.
        let left = [w[0].clone(), w[2].clone()];
        assert_eq!(
            form_batch(&left, 100, Duration::ZERO, 10, 0),
            Formation::Form(vec![1, 3])
        );
    }

    #[test]
    fn planned_groups_put_the_red_fix_first_and_no_group_mixes_it() {
        let w = [cand(1, 1, 0), red(2, 2, 0), cand(3, 3, 0)];
        let g = plan_groups_d(&w, 100, Duration::ZERO, 10, 0, DEFAULT_DIFFICULT_MAX);
        assert_eq!(g[0].tasks, vec![2]);
        assert!(g[1..].iter().all(|g| !g.tasks.contains(&2)));
    }

    #[test]
    fn a_closed_window_forms_the_waiting_group_now() {
        let w = [cand(1, 1, 100), cand(2, 2, 110), cand(3, 3, 120)];
        let long = Duration::from_secs(600);
        // Open: the group waits for the window to end.
        assert!(matches!(
            form_batch(&w, 130, long, 10, 1),
            Formation::Wait(_)
        ));
        // Closed (a window of zero): the same members form at once.
        assert_eq!(
            form_batch(&w, 130, Duration::ZERO, 10, 1),
            Formation::Form(vec![1, 2, 3])
        );
    }

    #[test]
    fn lane_batches_hold_one_lane_in_rank_order() {
        let w = [
            laned(1, Lane::Rust),
            laned(2, Lane::Clients),
            laned(3, Lane::Rust),
            laned(4, Lane::Clients),
        ];
        assert_eq!(batches(&w), vec![vec![1, 3], vec![2, 4]]);
    }

    #[test]
    fn a_clients_task_ranked_first_forms_a_clients_batch() {
        let w = [
            laned(1, Lane::Clients),
            laned(2, Lane::Rust),
            laned(3, Lane::Clients),
        ];
        assert_eq!(
            form_batch(&w, 0, Duration::ZERO, 0, 0),
            Formation::Form(vec![1, 3])
        );
        assert_eq!(batches(&w), vec![vec![1, 3], vec![2]]);
    }

    #[test]
    fn lanes_alternate_when_batches_are_capped() {
        let w = [
            laned(1, Lane::Rust),
            laned(2, Lane::Rust),
            laned(3, Lane::Clients),
            laned(4, Lane::Rust),
        ];
        let g: Vec<Vec<u64>> = plan_groups(&w, 0, Duration::ZERO, 2, 0)
            .into_iter()
            .map(|g| g.tasks)
            .collect();
        assert_eq!(g, vec![vec![1, 2], vec![3], vec![4]]);
    }

    #[test]
    fn the_lane_wait_is_named() {
        let w = [
            laned(1, Lane::Rust),
            laned(2, Lane::Clients),
            laned(3, Lane::Clients),
        ];
        assert_eq!(
            lane_waits(&w),
            vec![(2, 1, "client-only: lands in its own batch")]
        );
    }

    #[test]
    fn one_batch_per_lane_may_run_alongside_and_files_still_overlap() {
        let fp = |file: &str, lane| Footprint {
            files: [file.to_string()].into(),
            suites: ["guards".to_string()].into(),
            lane,
            ..Default::default()
        };
        let rust = fp("a", Lane::Rust);
        assert!(may_run_alongside(
            std::slice::from_ref(&rust),
            &fp("b", Lane::Clients),
            1
        ));
        assert!(!may_run_alongside(
            std::slice::from_ref(&rust),
            &fp("a", Lane::Clients),
            1
        ));
        assert!(!may_run_alongside(
            std::slice::from_ref(&rust),
            &fp("b", Lane::Rust),
            1
        ));
        let both = [rust, fp("c", Lane::Clients)];
        assert!(!may_run_alongside(&both, &fp("d", Lane::Clients), 1));
    }

    #[test]
    fn a_red_batch_does_not_hold_its_lane() {
        let fp = Footprint {
            files: ["a".to_string()].into(),
            suites: ["cargo-workspace".to_string()].into(),
            lane: Lane::Rust,
            ..Default::default()
        };
        let held = holding_lane(&[(fp.clone(), false)]);
        assert!(!may_run_alongside(&held, &fp, 1));
        let red = holding_lane(&[(fp.clone(), true)]);
        assert!(red.is_empty());
        assert!(may_run_alongside(&red, &fp, 1));
    }

    #[test]
    fn lane_of_follows_the_cargo_suites_of_what_is_left() {
        let sw = vec!["swift-clients".to_string(), "guards".to_string()];
        let cargo = vec!["cargo-workspace".to_string()];
        assert_eq!(lane_of([Some(sw.as_slice())]), Lane::Clients);
        assert_eq!(
            lane_of([Some(sw.as_slice()), Some(cargo.as_slice())]),
            Lane::Rust
        );
        assert_eq!(lane_of([Some(sw.as_slice()), None]), Lane::Rust);
        assert_eq!(lane_of(std::iter::empty()), Lane::Rust);
        let conformance = vec!["client-conformance".to_string()];
        assert_eq!(
            lane_of([Some(sw.as_slice()), Some(conformance.as_slice())]),
            Lane::Clients
        );
        assert_eq!(
            lane_of([Some(conformance.as_slice()), Some(cargo.as_slice())]),
            Lane::Rust
        );
    }

    #[test]
    fn nothing_waiting_forms_nothing() {
        assert_eq!(form_batch(&[], 100, Duration::ZERO, 0, 1), Formation::Empty);
    }

    #[test]
    fn a_zero_window_goes_at_once_in_rank_order() {
        let w = [cand(3, 2, 10), cand(1, 5, 10), cand(2, 2, 10)];
        assert_eq!(
            form_batch(&w, 10, Duration::ZERO, 0, 1),
            Formation::Form(vec![2, 3, 1])
        );
    }

    fn queued(n: u64) -> Vec<Candidate> {
        (1..=n)
            .map(|i| Candidate {
                id: i,
                rank: i,
                ready_at: 100,
                footprint: Footprint::default(),
                apart_from: BTreeSet::new(),
                predicted_apart: BTreeSet::new(),
                lane: Lane::Rust,
                passed_over: 0,
                difficult: false,
                ..Default::default()
            })
            .collect()
    }

    fn groups(n: u64, max: usize, window_s: u64, moving: usize) -> Vec<(Vec<u64>, GroupEnd)> {
        plan_groups(&queued(n), 100, Duration::from_secs(window_s), max, moving)
            .into_iter()
            .map(|g| (g.tasks, g.end))
            .collect()
    }

    #[test]
    fn planned_groups_follow_max_size() {
        // 0 tasks: nothing.
        assert!(groups(0, 3, 0, 0).is_empty());
        // 1 task, window over: one group at the end of the queue.
        assert_eq!(groups(1, 3, 0, 0), [(vec![1], GroupEnd::EndOfQueue)]);
        // Exactly max_size: one full group.
        assert_eq!(groups(3, 3, 0, 0), [(vec![1, 2, 3], GroupEnd::MaxSize)]);
        // max_size + 1.
        assert_eq!(
            groups(4, 3, 0, 0),
            [
                (vec![1, 2, 3], GroupEnd::MaxSize),
                (vec![4], GroupEnd::EndOfQueue)
            ]
        );
        // 2 * max_size + 1.
        assert_eq!(
            groups(7, 3, 0, 0),
            [
                (vec![1, 2, 3], GroupEnd::MaxSize),
                (vec![4, 5, 6], GroupEnd::MaxSize),
                (vec![7], GroupEnd::EndOfQueue)
            ]
        );
        // No cap: everything in one group.
        assert_eq!(
            groups(5, 0, 0, 0),
            [(vec![1, 2, 3, 4, 5], GroupEnd::EndOfQueue)]
        );
    }

    #[test]
    fn planned_groups_wait_out_the_window_only_when_not_full() {
        // The window runs and others are on the way: the short group waits.
        assert_eq!(
            groups(4, 3, 40, 1),
            [
                (vec![1, 2, 3], GroupEnd::MaxSize),
                (vec![4], GroupEnd::Window(Duration::from_secs(40)))
            ]
        );
        // Nobody on the way: the window has nobody to wait for.
        assert_eq!(groups(2, 3, 40, 0), [(vec![1, 2], GroupEnd::EndOfQueue)]);
    }

    #[test]
    fn planned_groups_are_what_form_batch_forms() {
        let w = queued(7);
        let mut left = w.clone();
        let mut real = vec![];
        while let Formation::Form(ids) = form_batch(&left, 100, Duration::ZERO, 3, 0) {
            left.retain(|c| !ids.contains(&c.id));
            real.push(ids);
        }
        let planned: Vec<Vec<u64>> = plan_groups(&w, 100, Duration::ZERO, 3, 0)
            .into_iter()
            .map(|g| g.tasks)
            .collect();
        assert_eq!(planned, real);
    }

    #[test]
    fn the_window_runs_from_the_oldest_task() {
        let w = [cand(1, 1, 100), cand(2, 1, 130)];
        let win = Duration::from_secs(60);
        assert_eq!(
            form_batch(&w, 120, win, 0, 1),
            Formation::Wait(Duration::from_secs(40))
        );
        assert_eq!(form_batch(&w, 160, win, 0, 1), Formation::Form(vec![1, 2]));
    }

    #[test]
    fn a_full_batch_does_not_wait_and_takes_the_best_ranked() {
        let w = [cand(1, 9, 100), cand(2, 1, 100), cand(3, 5, 100)];
        let win = Duration::from_secs(600);
        assert_eq!(form_batch(&w, 100, win, 2, 1), Formation::Form(vec![2, 3]));
        // Not full yet: wait.
        assert!(matches!(
            form_batch(&w[..1], 100, win, 2, 1),
            Formation::Wait(_)
        ));
    }

    #[test]
    fn with_nobody_moving_the_window_is_not_waited_out() {
        let w = [cand(1, 1, 100)];
        let win = Duration::from_secs(600);
        assert_eq!(form_batch(&w, 100, win, 0, 0), Formation::Form(vec![1]));
        assert_eq!(
            form_batch(&w, 100, win, 0, 1),
            Formation::Wait(Duration::from_secs(600))
        );
        // A full batch goes at once whoever is moving; nothing waiting is still empty.
        let full = [cand(1, 1, 100), cand(2, 1, 100)];
        assert_eq!(
            form_batch(&full, 100, win, 2, 3),
            Formation::Form(vec![1, 2])
        );
        assert_eq!(form_batch(&[], 100, win, 0, 0), Formation::Empty);
    }

    #[test]
    fn overlapping_footprints_do_not_run_together() {
        let a = Footprint::new(["src/a.rs"], ["unit"]);
        let same_file = Footprint::new(["src/a.rs"], []);
        let same_suite = Footprint::new(["b.rs"], ["unit"]);
        let apart = Footprint::new(["docs/x.md"], ["docs"]);
        assert!(!may_run_alongside(std::slice::from_ref(&a), &same_file, 4));
        assert!(!may_run_alongside(std::slice::from_ref(&a), &same_suite, 4));
        assert!(may_run_alongside(std::slice::from_ref(&a), &apart, 4));
        // The cap holds even for disjoint batches.
        assert!(!may_run_alongside(&[a], &apart, 1));
    }

    fn with_fp(id: u64, fp: Footprint) -> Candidate {
        Candidate {
            footprint: fp,
            ..cand(id, id, 0)
        }
    }

    fn batches(w: &[Candidate]) -> Vec<Vec<u64>> {
        plan_groups(w, 0, Duration::ZERO, 0, 0)
            .into_iter()
            .map(|g| g.tasks)
            .collect()
    }

    #[test]
    fn tasks_a_trial_merge_predicted_to_conflict_never_share_a_batch() {
        let mut b = with_fp(2, Footprint::new(["crates/b/x.rs"], []));
        b.predicted_apart.insert(1);
        let w = [
            with_fp(1, Footprint::new(["crates/a/y.rs"], [])),
            b,
            with_fp(3, Footprint::new(["docs/z.md"], [])),
        ];
        assert_eq!(batches(&w), vec![vec![1, 3], vec![2]]);
    }

    #[test]
    fn tasks_whose_merge_needed_a_resolution_never_share_a_batch() {
        // Disjoint files, but a resolved conflict named them.
        let mut b = with_fp(2, Footprint::new(["crates/b/x.rs"], []));
        b.apart_from.insert(1);
        let w = [
            with_fp(1, Footprint::new(["crates/a/y.rs"], [])),
            b,
            with_fp(3, Footprint::new(["docs/z.md"], [])),
        ];
        assert_eq!(batches(&w), vec![vec![1, 3], vec![2]]);
        assert_eq!(overlaps_of(&w), vec![(2, 1)]);
    }

    #[test]
    fn tasks_adding_tests_of_one_name_overlap_even_in_other_files() {
        let a = Footprint::new(["crates/core/src/a.rs"], []).with_tests(["load_warning_clears"]);
        let b = Footprint::new(["crates/daemon/src/b.rs"], []).with_tests(["load_warning_clears"]);
        assert!(a.overlaps(&b) && b.overlaps(&a));
        let w = [with_fp(1, a), with_fp(2, b)];
        assert_eq!(batches(&w), vec![vec![1], vec![2]]);
    }

    #[test]
    fn a_file_of_the_same_name_in_another_crate_overlaps_but_common_names_do_not() {
        let core = Footprint::new(["crates/core/src/health.rs"], []);
        let daemon = Footprint::new(["crates/daemon/src/health.rs"], []);
        assert!(core.same_behaviour(&daemon));
        let l1 = Footprint::new(["crates/core/src/lib.rs"], []);
        let l2 = Footprint::new(["crates/daemon/src/lib.rs"], []);
        assert!(!l1.same_behaviour(&l2));
        // The very same file is not "another crate's".
        assert!(!core.same_behaviour(&core.clone()));
    }

    #[test]
    fn unrelated_tasks_still_batch_together() {
        let w = [
            with_fp(
                1,
                Footprint::new(["crates/a/x.rs"], ["unit"]).with_tests(["t1"]),
            ),
            with_fp(
                2,
                Footprint::new(["crates/b/y.rs"], ["unit"]).with_tests(["t2"]),
            ),
            with_fp(3, Footprint::new(["crates/a/x.rs"], ["unit"])),
        ];
        assert_eq!(batches(&w), vec![vec![1, 2, 3]]);
    }

    #[test]
    fn a_replayed_window_matches_the_live_one() {
        assert_eq!(SpeculativeWindow::replay(4, &[]).size(), 2);
        assert_eq!(SpeculativeWindow::replay(4, &[false, false]).size(), 4);
        assert_eq!(SpeculativeWindow::replay(4, &[true, true, true]).size(), 1);
    }

    #[test]
    fn the_window_starts_at_two_grows_by_one_halves_on_a_red_and_keeps_its_bounds() {
        let mut w = SpeculativeWindow::new(5);
        assert_eq!(w.size(), 2);
        w.on_merge();
        assert_eq!(w.size(), 3);
        for _ in 0..10 {
            w.on_merge();
        }
        assert_eq!(w.size(), 5, "capped");
        w.on_red();
        assert_eq!(w.size(), 2, "halved, rounding down");
        w.on_red();
        assert_eq!(w.size(), 1);
        w.on_red();
        assert_eq!(w.size(), 1, "floor");
        w.on_merge();
        assert_eq!(w.size(), 2);
        // A cap below the start holds from the beginning, and 0 counts as 1.
        assert_eq!(SpeculativeWindow::new(1).size(), 1);
        assert_eq!(SpeculativeWindow::new(0).size(), 1);
        // A lowered cap pulls the size down; a raised one lets it grow again.
        let mut w = SpeculativeWindow::new(4);
        w.set_max(1);
        assert_eq!(w.size(), 1);
        w.set_max(3);
        w.on_merge();
        assert_eq!(w.size(), 2);
    }

    #[test]
    fn the_batch_size_follows_the_recent_red_rate() {
        assert_eq!(batch_size(10, &[]), 10);
        assert_eq!(batch_size(10, &[false; 8]), 10);
        let mut sizes = vec![];
        for reds in 0..=10 {
            let recent: Vec<bool> = (0..10).map(|i| i < reds).collect();
            sizes.push(batch_size(10, &recent));
        }
        assert_eq!(sizes, [10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 1]);
        assert_eq!(batch_size(1, &[true, true]), 1);
        assert_eq!(batch_size(0, &[true]), 0, "no cap stays no cap");
    }

    #[test]
    fn a_result_counts_only_for_the_base_it_ran_on() {
        assert!(usable_result("abc123", "abc123"));
        assert!(!usable_result("abc123", "def456"));
        assert!(!usable_result("abc123", "abc1234"));
        assert!(!usable_result("", ""));
    }

    #[test]
    fn blame_follows_impact() {
        let (a, b, c) = (
            Footprint::new([], ["unit"]),
            Footprint::new([], ["docs"]),
            Footprint::new([], ["unit", "docs"]),
        );
        let failed: BTreeSet<String> = ["unit".to_string()].into();
        assert_eq!(
            blame_by_impact(&failed, &[(1, &a), (2, &b), (3, &c)]),
            vec![1, 3]
        );
        let none: BTreeSet<String> = ["e2e".to_string()].into();
        assert!(blame_by_impact(&none, &[(1, &a)]).is_empty());
    }

    #[test]
    fn bisect_finds_a_single_culprit() {
        let ids = [1, 2, 3, 4, 5];
        for bad in ids {
            let mut calls = 0;
            let r = bisect(&ids, &mut |s| {
                calls += 1;
                s.contains(&bad)
            });
            assert_eq!(r, Bisect::Culprit(bad));
            assert!(calls <= 2 * 3 + 1, "{calls} runs for 5 tasks");
        }
    }

    #[test]
    fn pairing_the_halves_finds_what_one_at_a_time_finds() {
        let ids: Vec<u64> = (1..=6).collect();
        for bad in [
            vec![1],
            vec![4],
            vec![6],
            vec![2, 5],
            vec![1, 6],
            vec![3, 4],
            vec![],
        ] {
            let is_red = |s: &[u64]| !bad.is_empty() && bad.iter().all(|b| s.contains(b));
            let one = pin(&ids, &mut |s| is_red(s));
            let both = pin_paired(&ids, &mut |s| is_red(s), &mut |a, b| (is_red(a), is_red(b)));
            assert_eq!(one, both, "{bad:?}");
        }
    }

    fn probed(ids: &[u64], bad: &[u64], rounds: &mut usize) -> Pin {
        let is_red = |s: &[u64]| !bad.is_empty() && bad.iter().all(|b| s.contains(b));
        let rounds_cell = std::cell::Cell::new(0usize);
        let r = pin_early_probed(
            ids,
            None,
            &mut |s| is_red(s),
            Some(&mut |sets: &[Vec<u64>]| {
                rounds_cell.set(rounds_cell.get() + 1);
                sets.iter().map(|s| is_red(s)).collect()
            }),
            None,
            &mut |_| {},
            true,
            &mut |_, _| false,
        );
        *rounds = rounds_cell.get();
        r
    }

    #[test]
    fn members_probed_side_by_side_find_the_one_red() {
        let ids = [1, 2, 3, 4];
        for bad in [1, 2, 3] {
            let mut rounds = 0;
            assert_eq!(
                probed(&ids, &[bad], &mut rounds),
                Pin::Groups(vec![vec![bad]])
            );
            assert_eq!(rounds, 1);
        }
        // Several red alone: each is blamed.
        let mut rounds = 0;
        let r = pin_early_probed(
            &ids,
            None,
            &mut |s| s.contains(&1) || s.contains(&3),
            Some(&mut |sets: &[Vec<u64>]| {
                rounds += 1;
                sets.iter()
                    .map(|s| s.contains(&1) || s.contains(&3))
                    .collect()
            }),
            None,
            &mut |_| {},
            true,
            &mut |_, _| false,
        );
        assert_eq!(r, Pin::Groups(vec![vec![1], vec![3]]));
    }

    #[test]
    fn every_probed_member_red_asks_the_base_before_blaming() {
        // Without failing tests by name. Two members (one is probed) and three (two are).
        for ids in [&[1u64, 2][..], &[1, 2, 3]] {
            for base_red in [true, false] {
                let is_red = |s: &[u64]| base_red || s.contains(&1) || s.contains(&2);
                let mut asked = vec![];
                let r = pin_early_probed(
                    ids,
                    None,
                    &mut |s| {
                        asked.push(s.to_vec());
                        is_red(s)
                    },
                    Some(&mut |sets: &[Vec<u64>]| sets.iter().map(|s| is_red(s)).collect()),
                    None,
                    &mut |_| {},
                    false,
                    &mut |_, _| false,
                );
                let blamed = ids[..ids.len() - 1].iter().map(|i| vec![*i]).collect();
                let want = if base_red {
                    Pin::Base
                } else {
                    Pin::Groups(blamed)
                };
                assert_eq!(r, want, "{ids:?}");
                assert_eq!(asked, vec![Vec::<u64>::new()], "{ids:?}");
            }
        }
    }

    #[test]
    fn all_green_probes_blame_the_member_set_aside() {
        let mut rounds = 0;
        assert_eq!(
            probed(&[1, 2, 3, 4], &[4], &mut rounds),
            Pin::Groups(vec![vec![4]])
        );
        assert_eq!(rounds, 1);
    }

    #[test]
    fn no_single_red_falls_back_to_halving() {
        // Red only with 1 and 4 together: no member is red alone, the last is green alone too.
        let mut rounds = 0;
        let r = probed(&[1, 2, 3, 4], &[1, 4], &mut rounds);
        assert_eq!(r, Pin::Groups(vec![vec![1, 4]]));
        assert_eq!(
            r,
            pin(&[1, 2, 3, 4], &mut |s| s.contains(&1) && s.contains(&4))
        );
    }

    #[test]
    fn bisect_gives_up_on_an_interaction() {
        // Red only when 1 and 4 are together.
        let r = bisect(&[1, 2, 3, 4], &mut |s| s.contains(&1) && s.contains(&4));
        assert_eq!(r, Bisect::Unclear);
    }

    #[test]
    fn pin_names_the_one_task_that_breaks_it() {
        let r = pin(&[1, 2, 3], &mut |s| s.contains(&2));
        assert_eq!(r, Pin::Groups(vec![vec![2]]));
    }

    #[test]
    fn pin_names_tasks_that_break_it_only_together() {
        let r = pin(&[1, 2, 3, 4], &mut |s| s.contains(&2) && s.contains(&4));
        assert_eq!(r, Pin::Groups(vec![vec![2, 4]]));
        let r = pin(&[1, 2, 3], &mut |s| s.contains(&1) && s.contains(&3));
        assert_eq!(r, Pin::Groups(vec![vec![1, 3]]));
    }

    #[test]
    fn pin_names_two_independent_culprits() {
        let r = pin(&[1, 2, 3, 4], &mut |s| s.contains(&1) || s.contains(&4));
        assert_eq!(r, Pin::Groups(vec![vec![1], vec![4]]));
    }

    /// Run `pin_early` and return what it found and the halves it offered, in order.
    fn early(ids: &[u64], red: impl Fn(&[u64]) -> bool) -> (Pin, Vec<Vec<u64>>) {
        let mut offered = vec![];
        let r = pin_early(
            ids,
            &mut |s| red(s),
            None,
            &mut |h| offered.push(h.to_vec()),
            true,
        );
        (r, offered)
    }

    #[test]
    fn the_half_that_passed_is_offered_while_the_red_half_is_searched() {
        let (r, offered) = early(&[1, 2, 3, 4], |s| s.contains(&3));
        assert_eq!(r, Pin::Groups(vec![vec![3]]));
        // {1,2} passed beside the red {3,4}; then 4 passed beside the red 3.
        assert_eq!(offered, vec![vec![1, 2], vec![4]]);
    }

    #[test]
    fn a_red_that_needs_both_halves_offers_nothing() {
        let (r, offered) = early(&[1, 2], |s| s.contains(&1) && s.contains(&2));
        assert_eq!(r, Pin::Groups(vec![vec![1, 2]]));
        assert!(offered.is_empty());
        let (_, offered) = early(&[1, 2, 3, 4], |s| s.contains(&1) && s.contains(&4));
        assert!(offered.is_empty());
    }

    #[test]
    fn a_base_red_offers_nothing() {
        let (r, offered) = early(&[1, 2, 3], |_| true);
        assert_eq!(r, Pin::Base);
        assert!(offered.is_empty());
    }

    #[test]
    fn offering_halves_does_not_change_what_is_found() {
        let red = |s: &[u64]| s.contains(&1) || s.contains(&4);
        let (r, _) = early(&[1, 2, 3, 4], red);
        assert_eq!(r, pin(&[1, 2, 3, 4], &mut |s| red(s)));
    }

    /// A model of the engine for [`pin_sub_batches`]: a set is red on R when, together with what
    /// has landed, it holds a task of `bad` or both tasks of a pair in `joint`; the base alone is
    /// red when `base_red`. Finishing a set lands it unless it is red on R by then (the base moved
    /// under it) or `no_landing` is set. Returns what was found and the log of probes and
    /// finishes in the order they happened.
    fn subs(
        ids: &[u64],
        bad: &[u64],
        joint: &[(u64, u64)],
        base_red: bool,
        no_landing: bool,
        suspect: Option<u64>,
    ) -> (SubFound, Vec<String>) {
        use std::cell::RefCell;
        let landed: RefCell<Vec<u64>> = Default::default();
        let log: RefCell<Vec<String>> = Default::default();
        let red = |set: &[u64], landed: &[u64]| -> bool {
            if set.is_empty() {
                return base_red;
            }
            let all: Vec<u64> = set.iter().chain(landed).copied().collect();
            all.iter().any(|t| bad.contains(t))
                || joint
                    .iter()
                    .any(|(a, b)| all.contains(a) && all.contains(b))
        };
        let mut probe = |sets: &[Vec<u64>]| -> Vec<bool> {
            let l = landed.borrow();
            log.borrow_mut().push(format!(
                "probe {}",
                sets.iter()
                    .map(|s| format!("{s:?}"))
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
            sets.iter().map(|s| red(s, &l)).collect()
        };
        let mut finish = |set: &[u64]| -> Finished {
            log.borrow_mut().push(format!("finish {set:?}"));
            if no_landing {
                return Finished::Left;
            }
            if red(set, &landed.borrow()) {
                return Finished::RedOnR;
            }
            landed.borrow_mut().extend_from_slice(set);
            Finished::Landed
        };
        let halt = || false;
        let mut ops = SubOps {
            probe: &mut probe,
            finish: &mut finish,
            halt: &halt,
        };
        let found = pin_sub_batches(ids, suspect, base_red, &mut ops);
        (found, log.into_inner())
    }

    #[test]
    fn a_suspect_red_alone_asks_the_base_and_a_red_base_is_not_blamed_on_it() {
        let (f, log) = subs(&[1, 2, 3], &[2], &[], true, false, Some(2));
        assert_eq!(f.pin, Pin::Base);
        assert_eq!(log, vec!["probe [2]", "probe []"]);
    }

    #[test]
    fn a_suspect_red_alone_on_a_green_base_is_blamed_alone() {
        let (f, log) = subs(&[1, 2, 3], &[2], &[], false, false, Some(2));
        assert_eq!(f.pin, Pin::Groups(vec![vec![2]]));
        assert_eq!(log, vec!["probe [2]", "probe []"]);
    }

    #[test]
    fn a_green_half_lands_before_its_red_sibling_is_searched() {
        let (f, log) = subs(&[1, 2, 3, 4], &[3], &[], false, false, None);
        assert_eq!(f.pin, Pin::Groups(vec![vec![3]]));
        assert_eq!(f.landed, vec![vec![1, 2], vec![4]]);
        // {1,2} lands straight after the first probe, before {3,4} is split.
        assert_eq!(
            log,
            vec![
                "probe [1, 2] | [3, 4]",
                "finish [1, 2]",
                "probe [3] | [4]",
                "finish [4]",
            ]
        );
    }

    #[test]
    fn a_single_red_task_is_sent_back_and_the_other_lands() {
        let (f, _) = subs(&[1, 2], &[2], &[], false, false, None);
        assert_eq!(f.pin, Pin::Groups(vec![vec![2]]));
        assert_eq!(f.landed, vec![vec![1]]);
        assert!(f.interacts.is_empty());
    }

    #[test]
    fn halves_green_on_r_land_first_then_the_second_is_probed_on_top() {
        // 2 and 3 break R only together; 1 is innocent.
        let (f, log) = subs(&[1, 2, 3], &[], &[(2, 3)], false, false, None);
        // {1} is green and {2,3} red (the pair), so 1 lands; then {2} and {3} are each green,
        // 2 lands and 3, probed on top of it, is red: only 3 goes back, naming 2.
        assert_eq!(f.landed, vec![vec![1], vec![2]]);
        assert_eq!(f.pin, Pin::Groups(vec![vec![3]]));
        assert_eq!(f.interacts, vec![(3, vec![2])]);
        assert_eq!(log.iter().filter(|l| l.starts_with("finish")).count(), 3);
    }

    #[test]
    fn nothing_that_landed_is_ever_sent_back() {
        let (f, _) = subs(&[1, 2, 3, 4], &[], &[(1, 4), (2, 3)], false, false, None);
        let sent: Vec<u64> = match &f.pin {
            Pin::Groups(g) => g.iter().flatten().copied().collect(),
            Pin::Base => vec![],
        };
        for t in f.landed.iter().flatten() {
            assert!(!sent.contains(t), "{t} landed and was sent back");
        }
        let mut all: Vec<u64> = sent;
        all.extend(f.landed.iter().flatten());
        all.sort_unstable();
        assert_eq!(all, vec![1, 2, 3, 4]);
    }

    #[test]
    fn a_red_base_is_asked_beside_the_first_split_and_nothing_lands() {
        let (f, log) = subs(&[1, 2, 3, 4], &[], &[], true, false, None);
        assert_eq!(f.pin, Pin::Base);
        assert!(f.landed.is_empty());
        assert_eq!(log, vec!["probe [1, 2] | [3, 4] | []"]);
    }

    #[test]
    fn without_failing_tests_the_base_is_asked_after_every_task_went_back() {
        // Each task is red on its own and the base is too, with nothing landed: the base's.
        let (f, log) = subs(&[1, 2], &[1, 2], &[], false, false, None);
        assert_eq!(f.pin, Pin::Groups(vec![vec![1], vec![2]]));
        assert_eq!(log.last().map(String::as_str), Some("probe []"));
        assert_eq!(log.len(), 2);
    }

    #[test]
    fn when_nothing_can_land_a_red_that_needs_both_halves_is_shrunk() {
        let (f, _) = subs(&[1, 2, 3, 4], &[], &[(1, 4)], false, true, None);
        assert_eq!(f.pin, Pin::Groups(vec![vec![1, 4]]));
        assert!(f.landed.is_empty());
    }

    #[test]
    fn the_suspect_red_alone_is_all_that_runs() {
        let (f, log) = subs(&[1, 2, 3, 4], &[3], &[], false, false, Some(3));
        assert_eq!(f.pin, Pin::Groups(vec![vec![3]]));
        assert_eq!(log, vec!["probe [3]", "probe []"]);
    }

    #[test]
    fn the_answers_of_the_last_allowed_run_are_used() {
        // The one probe the cap allows shows 2 red and 1 green: 2 is blamed and 1 lands.
        let search = |cap: usize, bad: &[u64], halted_after_probe: bool| {
            let probed = std::cell::Cell::new(false);
            let mut probe = |sets: &[Vec<u64>]| -> Vec<bool> {
                probed.set(true);
                sets.iter()
                    .map(|s| s.iter().any(|t| bad.contains(t)))
                    .collect()
            };
            let mut finish = |_: &[u64]| Finished::Landed;
            let halt = || halted_after_probe && probed.get();
            let mut ops = SubOps {
                probe: &mut probe,
                finish: &mut finish,
                halt: &halt,
            };
            let ids: &[u64] = if bad.len() > 1 {
                &[1, 2, 3, 4]
            } else {
                &[1, 2]
            };
            pin_sub_batches_bounded(ids, None, false, BaseKnown::Unknown, cap, &mut ops)
        };
        let (f, handed) = search(2, &[2], false);
        assert_eq!(f.pin, Pin::Groups(vec![vec![2]]));
        assert_eq!(f.landed, vec![vec![1]]);
        assert!(!handed, "no further run was wanted");
        // Both halves red: each needs another run, which is refused.
        let (f, handed) = search(2, &[1, 3], false);
        assert_eq!(f.pin, Pin::Groups(vec![]));
        assert!(handed);
        // The caller's own stop still ends the search with the answers unread.
        let (f, handed) = search(2, &[2], true);
        assert_eq!(f.pin, Pin::Groups(vec![]));
        assert!(f.landed.is_empty() && !handed);
    }

    #[test]
    fn a_halt_stops_the_search_before_anything_lands() {
        let mut probes = 0;
        let mut finishes = 0;
        let mut probe = |s: &[Vec<u64>]| {
            probes += 1;
            s.iter().map(|x| x.contains(&3)).collect()
        };
        let mut finish = |_: &[u64]| {
            finishes += 1;
            Finished::Landed
        };
        let halt = || true;
        let mut ops = SubOps {
            probe: &mut probe,
            finish: &mut finish,
            halt: &halt,
        };
        let f = pin_sub_batches(&[1, 2, 3, 4], None, false, &mut ops);
        assert_eq!(f.pin, Pin::Groups(vec![]));
        assert_eq!((probes, finishes), (0, 0));
    }

    #[test]
    fn a_red_every_task_reproduces_is_the_bases() {
        assert_eq!(pin(&[1, 2, 3], &mut |_| true), Pin::Base);
    }

    #[test]
    fn a_red_base_is_settled_by_one_call_without_splitting() {
        let mut calls: Vec<Vec<u64>> = vec![];
        let r = pin(&[1, 2, 3, 4, 5, 6], &mut |s| {
            calls.push(s.to_vec());
            true
        });
        assert_eq!(r, Pin::Base);
        assert_eq!(calls, vec![Vec::<u64>::new()]);
    }

    #[test]
    fn without_failing_tests_the_base_is_asked_only_after_every_task_was_red() {
        let mut calls: Vec<Vec<u64>> = vec![];
        let r = pin_early(
            &[1, 2, 3],
            &mut |s| {
                calls.push(s.to_vec());
                true
            },
            None,
            &mut |_| {},
            false,
        );
        assert_eq!(r, Pin::Base);
        assert_eq!(calls.last(), Some(&Vec::<u64>::new()));
        assert!(calls.len() > 1);
    }

    #[test]
    fn a_green_base_still_bisects() {
        let mut calls = 0;
        let r = pin(&[1, 2, 3, 4], &mut |s| {
            calls += 1;
            s.contains(&3)
        });
        assert_eq!(r, Pin::Groups(vec![vec![3]]));
        assert!(calls > 1);
    }

    #[test]
    fn tasks_each_red_alone_over_a_green_base_are_each_to_blame() {
        // Each task breaks it with a red of its own; the base alone is green.
        let r = pin(&[1, 2], &mut |s| !s.is_empty());
        assert_eq!(r, Pin::Groups(vec![vec![1], vec![2]]));
    }

    #[test]
    fn a_moved_base_forces_a_rerun_only_when_it_matters() {
        let batch = Footprint::new(["src/a.rs"], ["unit"]);
        let impacts = |p: &str| -> Vec<String> {
            if p.starts_with("src/") {
                vec!["unit".into()]
            } else {
                vec!["docs".into()]
            }
        };
        assert!(needs_reverify(&["src/other.rs".into()], &batch, &impacts));
        assert!(needs_reverify(&["src/a.rs".into()], &batch, &impacts));
        assert!(!needs_reverify(&["README.md".into()], &batch, &impacts));
        assert!(!needs_reverify(&[], &batch, &impacts));
    }

    // ---- who a red points at ----------------------------------------------------------------

    fn diff(id: u64, files: &[&str], added: &str) -> TaskDiff {
        TaskDiff {
            id,
            files: files.iter().map(|f| f.to_string()).collect(),
            added: added.into(),
        }
    }

    #[test]
    fn failure_words_keep_identifiers_and_drop_noise() {
        let t = failure_tokens(
            "XCTAssertEqual failed: but was: <[painter.testpaint]> at 3f9a1c2d4e commit ab 12",
        );
        assert!(t.contains("painter.testpaint"));
        assert!(t.contains("painter") && t.contains("testpaint"));
        assert!(t.contains("XCTAssertEqual"));
        // Too short, a number, a hex hash.
        assert!(!t.contains("ab") && !t.contains("12") && !t.contains("3f9a1c2d4e"));
    }

    #[test]
    fn the_only_task_that_adds_the_word_in_the_failure_is_the_suspect() {
        // Batch #1260: the id the failing test complained about was in one diff alone.
        let ev = Evidence {
            tokens: failure_tokens("but was: <[painter.testpaint]>"),
            ..Default::default()
        };
        let tasks = [
            diff(2024, &["a/x.swift"], "let a = 1"),
            diff(2026, &["a/y.swift"], "ids.append(\"painter.testpaint\")"),
            diff(2027, &["a/z.swift"], "let z = 3"),
        ];
        let ranked = rank_suspects(&ev, &tasks);
        assert_eq!(ranked[0].0, 2026);
        assert_eq!(top_suspect(&ranked), Some(2026));
    }

    #[test]
    fn a_task_that_touches_the_failing_tests_file_outranks_a_word_it_shares() {
        let ev = Evidence {
            test_files: ["Tests/PaintTests.swift".to_string()].into(),
            tokens: failure_tokens("testpaint failed"),
            ..Default::default()
        };
        let tasks = [
            diff(1, &["Sources/Other.swift"], "testpaint"),
            diff(2, &["repo/Tests/PaintTests.swift"], "other"),
            diff(3, &["Sources/Third.swift"], "testpaint"),
        ];
        let ranked = rank_suspects(&ev, &tasks);
        assert_eq!(top_suspect(&ranked), Some(2));
    }

    #[test]
    fn covered_files_count_less_than_the_test_file() {
        let ev = Evidence {
            covered_files: ["src/lib.rs".to_string(), "src/a.rs".to_string()].into(),
            ..Default::default()
        };
        let tasks = [
            diff(1, &["src/lib.rs"], ""),
            diff(2, &["src/a.rs", "src/lib.rs"], ""),
        ];
        let ranked = rank_suspects(&ev, &tasks);
        assert_eq!(ranked[0], (2, 2.0));
        assert_eq!(top_suspect(&ranked), Some(2));
    }

    #[test]
    fn nobody_is_singled_out_when_the_evidence_is_shared_or_absent() {
        let ev = Evidence {
            tokens: failure_tokens("assertion failed in render_frame"),
            ..Default::default()
        };
        // Both add the word: half a point each, nobody stands out.
        let tasks = [
            diff(1, &[], "render_frame()"),
            diff(2, &[], "render_frame()"),
            diff(3, &[], "other"),
        ];
        assert_eq!(top_suspect(&rank_suspects(&ev, &tasks)), None);
        assert_eq!(
            top_suspect(&rank_suspects(&Evidence::default(), &tasks)),
            None
        );
        assert_eq!(top_suspect(&[]), None);
    }

    #[test]
    fn the_suspect_red_alone_is_the_whole_search_and_green_alone_leaves_it_as_it_was() {
        // Red alone: one run, and the task is the answer.
        let mut asked: Vec<Vec<u64>> = vec![];
        let found = pin_early_guessed(
            &[1, 2, 3, 4],
            Some(3),
            &mut |s| {
                asked.push(s.to_vec());
                s.contains(&3)
            },
            None,
            &mut |_| {},
            false,
        );
        assert_eq!(found, Pin::Groups(vec![vec![3]]));
        assert_eq!(asked, vec![vec![3]]);
        // Green alone (it needs 2 as well): the search finds the pair, one run dearer.
        let mut asked: Vec<Vec<u64>> = vec![];
        let found = pin_early_guessed(
            &[1, 2, 3, 4],
            Some(3),
            &mut |s| {
                asked.push(s.to_vec());
                s.contains(&3) && s.contains(&2)
            },
            None,
            &mut |_| {},
            false,
        );
        assert_eq!(asked[0], vec![3]);
        assert_eq!(found, Pin::Groups(vec![vec![2, 3]]));
        // No suspect, or one that is not in the batch: the plain search.
        let mut n = 0;
        let _ = pin_early_guessed(
            &[1, 2],
            Some(9),
            &mut |s| {
                n += 1;
                s.contains(&1)
            },
            None,
            &mut |_| {},
            false,
        );
        let mut m = 0;
        let _ = pin_early(
            &[1, 2],
            &mut |s| {
                m += 1;
                s.contains(&1)
            },
            None,
            &mut |_| {},
            false,
        );
        assert_eq!(n, m);
    }

    proptest! {
        // A formed batch never repeats a task, never exceeds the cap, and
        // is in rank order.
        #[test]
        fn batches_are_ordered_unique_and_capped(
            ranks in proptest::collection::vec(0u64..10, 1..12),
            cap in 0usize..6,
        ) {
            let w: Vec<Candidate> = ranks.iter().enumerate().map(|(i, r)| cand(i as u64, *r, 0)).collect();
            if let Formation::Form(ids) = form_batch(&w, 0, Duration::ZERO, cap, 1) {
                let set: BTreeSet<_> = ids.iter().collect();
                prop_assert_eq!(set.len(), ids.len());
                if cap > 0 { prop_assert!(ids.len() <= cap); }
                let rs: Vec<u64> = ids.iter().map(|i| ranks[*i as usize]).collect();
                prop_assert!(rs.windows(2).all(|p| p[0] <= p[1]));
            } else {
                prop_assert!(false, "a zero window must form");
            }
        }

        // With exactly one bad task, bisection always names it.
        #[test]
        fn bisect_always_finds_the_one_bad_task(n in 1usize..20, bad in 0usize..20) {
            let bad = (bad % n) as u64;
            let ids: Vec<u64> = (0..n as u64).collect();
            prop_assert_eq!(bisect(&ids, &mut |s| s.contains(&bad)), Bisect::Culprit(bad));
        }

        // #2658: the runs of a bisect over one culprit never exceed the bound shown as "~K".
        #[test]
        fn bisect_never_runs_more_than_its_bound(n in 1usize..200, bad in 0usize..200) {
            let bad = (bad % n) as u64;
            let ids: Vec<u64> = (0..n as u64).collect();
            let mut runs = 0usize;
            let found = bisect(&ids, &mut |s| { runs += 1; s.contains(&bad) });
            prop_assert_eq!(found, Bisect::Culprit(bad));
            prop_assert!(runs <= bisect_bound(n), "{} runs of a bound of {}", runs, bisect_bound(n));
        }

        // Whatever the history, the window stays between 1 and its cap and the batch
        // size between 1 and the largest size.
        #[test]
        fn the_window_and_the_batch_size_stay_in_bounds(
            reds in proptest::collection::vec(proptest::bool::ANY, 0..40),
            max in 1usize..16,
        ) {
            let mut w = SpeculativeWindow::new(max);
            for r in &reds {
                if *r { w.on_red() } else { w.on_merge() }
                prop_assert!((1..=max).contains(&w.size()));
            }
            prop_assert!((1..=max).contains(&batch_size(max, &reds)));
        }

        // With one task red alone, every other task lands and only it goes back, whatever
        // the size, and the search asks for no more finishes than there are other tasks.
        #[test]
        fn sub_batches_land_every_innocent_task_and_name_the_bad_one(n in 2usize..20, bad in 0usize..20) {
            let bad = (bad % n) as u64;
            let ids: Vec<u64> = (0..n as u64).collect();
            let (f, _) = subs(&ids, &[bad], &[], false, false, None);
            prop_assert_eq!(f.pin, Pin::Groups(vec![vec![bad]]));
            let mut landed: Vec<u64> = f.landed.iter().flatten().copied().collect();
            landed.sort_unstable();
            let want: Vec<u64> = ids.iter().copied().filter(|t| *t != bad).collect();
            prop_assert_eq!(landed, want);
        }

        // Footprint overlap is symmetric.
        #[test]
        fn overlap_is_symmetric(a in proptest::collection::btree_set("[a-c]", 0..3), b in proptest::collection::btree_set("[a-c]", 0..3)) {
            let fa = Footprint { files: a.clone(), ..Default::default() };
            let fb = Footprint { files: b, suites: a, ..Default::default() };
            prop_assert_eq!(fa.overlaps(&fb), fb.overlaps(&fa));
        }
    }

    #[test]
    fn a_red_base_is_asked_before_the_suspect_and_parks_nobody() {
        let mut asked: Vec<Vec<u64>> = vec![];
        let found = pin_early_checked(
            &[1, 2, 3],
            Some(2),
            &mut |s| {
                asked.push(s.to_vec());
                true
            },
            None,
            &mut |_| {},
            true,
            &mut |_, _| false,
        );
        assert_eq!(found, Pin::Base);
        assert_eq!(asked, vec![Vec::<u64>::new()]);
    }

    #[test]
    fn a_green_base_leaves_the_suspect_answers_as_they_were() {
        let mut asked: Vec<Vec<u64>> = vec![];
        let found = pin_early_checked(
            &[1, 2, 3, 4],
            Some(3),
            &mut |s| {
                asked.push(s.to_vec());
                s.contains(&3)
            },
            None,
            &mut |_| {},
            true,
            &mut |_, _| false,
        );
        assert_eq!(found, Pin::Groups(vec![vec![3]]));
        assert_eq!(asked, vec![vec![], vec![3]]);
        // Green alone: the pair is found, and the base is not asked a second time.
        let mut asked: Vec<Vec<u64>> = vec![];
        let found = pin_early_checked(
            &[1, 2, 3, 4],
            Some(3),
            &mut |s| {
                asked.push(s.to_vec());
                s.contains(&3) && s.contains(&2)
            },
            None,
            &mut |_| {},
            true,
            &mut |_, _| false,
        );
        assert_eq!(found, Pin::Groups(vec![vec![2, 3]]));
        assert_eq!(asked.iter().filter(|a| a.is_empty()).count(), 1);
    }

    #[test]
    fn without_base_first_a_suspect_whose_failures_the_base_shares_is_not_blamed() {
        let mut asked: Vec<Vec<u64>> = vec![];
        let mut shares_asked = 0;
        let found = pin_early_checked(
            &[1, 2, 3],
            Some(2),
            &mut |s| {
                asked.push(s.to_vec());
                s.contains(&2)
            },
            None,
            &mut |_| {},
            false,
            &mut |sub, red| {
                shares_asked += 1;
                assert_eq!(sub, &[2]);
                // The hook asks the base itself.
                let _ = red(&[]);
                true
            },
        );
        assert_eq!(shares_asked, 1);
        assert_eq!(found, Pin::Base);
        assert_eq!(asked, vec![vec![2], vec![]]);
    }

    #[test]
    fn a_single_blamed_task_is_run_before_it_is_blamed() {
        let mut asked: Vec<Vec<u64>> = vec![];
        let found = pin_single(
            7,
            &mut |s| {
                asked.push(s.to_vec());
                false
            },
            &mut |_, _| false,
        );
        assert_eq!(found, Pin::Groups(vec![]));
        assert_eq!(asked, vec![vec![7]]);
        let found = pin_single(7, &mut |_| true, &mut |_, _| false);
        assert_eq!(found, Pin::Groups(vec![vec![7]]));
        let found = pin_single(7, &mut |_| true, &mut |_, _| true);
        assert_eq!(found, Pin::Groups(vec![]));
    }

    #[test]
    fn planned_groups_record_why_a_task_was_kept_apart() {
        let kept = |w: &[Candidate], max: usize| -> Vec<KeptApart> {
            plan_groups(w, 0, Duration::ZERO, max, 0)
                .into_iter()
                .flat_map(|g| g.kept_apart)
                .collect()
        };
        let ka = |task, from_task, kind| KeptApart {
            task,
            from_task,
            kind,
        };
        let mut b = cand(2, 2, 0);
        b.predicted_apart.insert(1);
        assert_eq!(
            kept(&[cand(1, 1, 0), b], 0),
            vec![ka(2, 1, KeptApartKind::Predicted)]
        );
        let mut b = cand(2, 2, 0);
        b.apart_from.insert(1);
        assert_eq!(
            kept(&[cand(1, 1, 0), b], 0),
            vec![ka(2, 1, KeptApartKind::Resolved)]
        );
        let a = with_fp(1, Footprint::new([], []).with_tests(["t"]));
        let b = with_fp(2, Footprint::new([], []).with_tests(["t"]));
        assert_eq!(
            kept(&[a, b], 0),
            vec![ka(2, 1, KeptApartKind::SameBehaviour)]
        );
        let mut c = cand(2, 2, 0);
        c.lane = Lane::Clients;
        assert_eq!(
            kept(&[cand(1, 1, 0), c], 0),
            vec![ka(2, 1, KeptApartKind::Lane)]
        );
        assert_eq!(
            kept(&[cand(1, 1, 0), cand(2, 2, 0)], 1),
            vec![ka(2, 1, KeptApartKind::MaxSize)]
        );
        let g = plan_groups(&[cand(1, 1, 0)], 0, Duration::ZERO, 0, 0);
        assert!(g[0].kept_apart.is_empty());
        assert_eq!(g[0].lane, Lane::Rust);
    }

    #[test]
    fn alongside_blocker_names_the_cap_or_the_overlapping_batch() {
        let mine = Footprint::new(["a.rs", "b.rs"], ["cargo-unit"]);
        assert_eq!(alongside_blocker(&[], &mine, 1), None);
        let other = Footprint::new(["z.rs"], ["fmt"]);
        assert_eq!(
            alongside_blocker(&[(7, other.clone())], &mine, 1),
            Some(Blocker::Cap {
                lane: Lane::Rust,
                running: 1
            })
        );
        assert_eq!(alongside_blocker(&[(7, other.clone())], &mine, 2), None);
        let sharing = Footprint::new(["b.rs", "q.rs"], ["clippy"]);
        assert_eq!(
            alongside_blocker(&[(7, other), (9, sharing.clone())], &mine, 3),
            Some(Blocker::Overlap {
                batch: 9,
                files: vec!["b.rs".into()],
                suites: vec![]
            })
        );
        assert!(!may_run_alongside(&[sharing], &mine, 3));
    }

    #[test]
    fn the_reasons_do_not_change_which_tasks_form_a_batch() {
        let mut b = cand(2, 2, 0);
        b.predicted_apart.insert(1);
        let mut c = cand(3, 3, 0);
        c.lane = Lane::Clients;
        let w = [cand(1, 1, 0), b, c, cand(4, 4, 0)];
        let groups: Vec<Vec<u64>> = plan_groups(&w, 0, Duration::ZERO, 2, 0)
            .into_iter()
            .map(|g| g.tasks)
            .collect();
        let mut left = w.to_vec();
        let mut by_select = vec![];
        while !left.is_empty() {
            let ids = select(&left, 2, DEFAULT_DIFFICULT_MAX);
            left.retain(|c| !ids.contains(&c.id));
            by_select.push(ids);
        }
        assert_eq!(groups, by_select);
        assert_eq!(groups, vec![vec![1, 4], vec![2], vec![3]]);
    }
}
