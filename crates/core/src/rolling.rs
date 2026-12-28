// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules of the rolling full test (task 3750, decision 3535): which tests run next, how many
//! fit one slice, whether a commit is fully tested and whether a slice may start. Pure: the
//! caller reads the store and git and says whether a test's covered code changed.

use std::collections::BTreeMap;

const HOUR: u64 = 3_600_000;
/// An unchanged test with a pass younger than this is not run again: half of [`TARGET_AGE_MS`],
/// so it is run before its result is too old.
pub const FRESH_MS: u64 = 24 * HOUR;
/// The aim: every test has a result no older than this.
pub const TARGET_AGE_MS: u64 = 48 * HOUR;
/// The most recorded test time one slice takes.
pub const SLICE_MS: u64 = HOUR;
/// What a test with no measured time counts as (as `run-exit-scripts.sh` does).
pub const DEFAULT_TEST_MS: u64 = 60_000;
/// How long a red test, or one a slice asked for and got no answer on, waits before it is
/// asked for again.
pub const RETRY_MS: u64 = 6 * HOUR;

/// The group of the exit scripts, and of the cargo tests.
pub const EXIT: &str = "exit";
pub const CARGO: &str = "cargo";

/// One test or exit script on one system.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id {
    /// [`EXIT`], [`CARGO`] or the name of another suite.
    pub group: String,
    pub name: String,
    /// `linux` or `macos`.
    pub system: String,
}

/// What is known of one [`Id`]. A time of 0: never.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    /// The last develop commit it passed on, and when.
    pub pass_sha: String,
    pub pass_ms: u64,
    /// The last red.
    pub red_sha: String,
    pub red_ms: u64,
    /// The last time a slice asked for it.
    pub tried_ms: u64,
    /// Its measured time; 0 unknown.
    pub took_ms: u64,
}

impl Record {
    /// Its latest verdict is a pass.
    pub fn passing(&self) -> bool {
        self.pass_ms > 0 && self.pass_ms >= self.red_ms
    }
}

/// Has the code `id` covers changed between `from` (where it passed) and the tip?
pub type Changed<'a> = dyn FnMut(&Id, &str) -> bool + 'a;

/// The tests to run now, in order: first those never run and those whose covered code changed
/// since their pass, then the oldest. A test that passed on the tip, or unchanged within
/// [`FRESH_MS`], is left out, and so is a red or unanswered one inside [`RETRY_MS`].
pub fn order(
    universe: &[Id],
    records: &BTreeMap<Id, Record>,
    tip: &str,
    now: u64,
    changed: &mut Changed,
) -> Vec<Id> {
    let recent = |at: u64| at > 0 && now.saturating_sub(at) < RETRY_MS;
    let mut due: Vec<(u8, u64, &Id)> = universe
        .iter()
        .filter_map(|id| {
            let Some(r) = records.get(id) else {
                return Some((0, 0, id));
            };
            if r.tried_ms > r.pass_ms.max(r.red_ms) && recent(r.tried_ms) {
                return None;
            }
            if !r.passing() {
                if r.red_ms == 0 {
                    return Some((0, 0, id));
                }
                return (r.red_sha != tip && !recent(r.red_ms)).then_some((1, r.red_ms, id));
            }
            if r.pass_sha == tip {
                return None;
            }
            if changed(id, &r.pass_sha) {
                return Some((0, r.pass_ms, id));
            }
            (now.saturating_sub(r.pass_ms) >= FRESH_MS).then_some((1, r.pass_ms, id))
        })
        .collect();
    due.sort();
    due.into_iter().map(|(_, _, id)| id.clone()).collect()
}

/// `due` cut into at most `count` slices of at most `budget_ms` of measured time each, in order.
/// A slice holds one group and system (it is one run), and at least one test.
pub fn slices(
    due: &[Id],
    records: &BTreeMap<Id, Record>,
    budget_ms: u64,
    count: usize,
) -> Vec<Vec<Id>> {
    let mut out: Vec<(Vec<Id>, u64)> = vec![];
    for id in due {
        let took = records
            .get(id)
            .map(|r| r.took_ms)
            .filter(|t| *t > 0)
            .unwrap_or(DEFAULT_TEST_MS);
        let open = out.iter().position(|(s, sum)| {
            s[0].group == id.group
                && s[0].system == id.system
                && sum.saturating_add(took) <= budget_ms
        });
        match open {
            Some(n) => {
                out[n].0.push(id.clone());
                out[n].1 += took;
            }
            None if out.len() < count => out.push((vec![id.clone()], took)),
            None => {}
        }
    }
    out.into_iter().map(|(s, _)| s).collect()
}

/// Is every test of `universe` standing on commit `sha`: a pass on it, or on an earlier commit
/// with no change since to what it covers (`changed` says true for a commit that is not
/// earlier)? An empty universe proves nothing.
pub fn fully_tested(
    universe: &[Id],
    records: &BTreeMap<Id, Record>,
    sha: &str,
    changed: &mut Changed,
) -> bool {
    !universe.is_empty()
        && universe.iter().all(|id| {
            records
                .get(id)
                .is_some_and(|r| r.passing() && (r.pass_sha == sha || !changed(id, &r.pass_sha)))
        })
}

/// The age of the oldest result among the tests that have one, and how many have none.
pub fn ages(universe: &[Id], records: &BTreeMap<Id, Record>, now: u64) -> (Option<u64>, usize) {
    let mut oldest = None;
    let mut never = 0;
    for id in universe {
        let at = records.get(id).map_or(0, |r| r.pass_ms.max(r.red_ms));
        if at == 0 {
            never += 1;
        } else {
            oldest = oldest.max(Some(now.saturating_sub(at)));
        }
    }
    (oldest, never)
}

/// What stands in the way of a slice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    /// Task or landing requests waiting for GitHub runner units.
    pub waiting: u32,
    /// Runner units in use, and the pool's size (0: no limit).
    pub used: u32,
    pub limit: u32,
}

/// How many slices may start now, at most `max_share` percent of the pool (at least 1) and
/// only on spare runners; or why none.
pub fn may_start(load: Load, max_share: u32) -> Result<u32, String> {
    if load.waiting > 0 {
        return Err("task or landing work waits for a GitHub runner".into());
    }
    if load.limit == 0 {
        return Ok(1);
    }
    let share = (u64::from(load.limit) * u64::from(max_share.min(100)) / 100).max(1) as u32;
    match share.min(load.limit.saturating_sub(load.used)) {
        0 => Err("no GitHub runner is spare".into()),
        n => Ok(n),
    }
}

/// The measured exit-script times as the `exit_weights` input of the full run:
/// `s1:20,s2:30`, seconds, the longer of the systems'.
pub fn weights_input(records: &BTreeMap<Id, Record>) -> String {
    let mut secs: BTreeMap<&str, u64> = BTreeMap::new();
    for (id, r) in records
        .iter()
        .filter(|(i, r)| i.group == EXIT && r.took_ms > 0)
    {
        let s = secs.entry(&id.name).or_default();
        *s = (*s).max(r.took_ms.div_ceil(1000));
    }
    let v: Vec<String> = secs.iter().map(|(n, s)| format!("{n}:{s}")).collect();
    v.join(",")
}
