// SPDX-License-Identifier: GPL-3.0-or-later

//! When a landing batch finishes (#3010): the green finish (the slowest suite's remaining time
//! plus the landing tail), what a red round costs on top, when queued tasks land, and how far
//! off the first estimates were. Pure: the caller gives the clock, the suites' estimates and
//! the recorded step entries.

use crate::landing_step::{Entry, StepId, SKIPPED};

/// A suite already past its estimate is given this long more, not zero.
pub const OVER_FLOOR_MS: u64 = 60_000;

/// One suite of the running round, as the estimate sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuiteState {
    /// How long it has run; `None` before it started.
    pub elapsed_ms: Option<u64>,
    /// Its typical run time (p50) for this kind of pick; `None`: no estimate.
    pub p50_ms: Option<u64>,
    /// The expected wait for a runner before it starts.
    pub wait_ms: u64,
}

impl SuiteState {
    /// The time this suite still needs, or `None` when it has no estimate.
    pub fn remaining_ms(&self) -> Option<u64> {
        let p50 = self.p50_ms?;
        Some(match self.elapsed_ms {
            Some(e) => p50.saturating_sub(e).max(OVER_FLOOR_MS),
            None => self.wait_ms.saturating_add(p50),
        })
    }
}

/// The steps after the suites that a green batch still has to pass, with their typical length.
pub const TAIL_STEPS: [StepId; 3] = [StepId::Lint, StepId::Build, StepId::Promoting];

/// The landing tail: the typical length of the tail steps the round has not entered yet.
/// `entered` are the tail steps the current round already entered; `medians` the typical length
/// of each step from recent batches. A step with no median counts nothing.
pub fn tail_ms(entered: &[StepId], medians: &[(StepId, u64)]) -> u64 {
    TAIL_STEPS
        .iter()
        .filter(|s| !entered.contains(s))
        .filter_map(|s| medians.iter().find(|(m, _)| m == s).map(|(_, ms)| *ms))
        .sum()
}

/// Time left if the running round is green: the slowest suite's remaining time plus `tail`.
/// `None` when a suite has no estimate (no number rather than a wrong one) or there is none.
pub fn green_remaining_ms(suites: &[SuiteState], tail: u64) -> Option<u64> {
    let mut worst = None;
    for s in suites {
        worst = worst.max(Some(s.remaining_ms()?));
    }
    Some(worst?.saturating_add(tail))
}

/// A batch's estimate, in ms from now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Eta {
    /// Until it lands if everything from here is green.
    pub green_ms: Option<u64>,
    /// What each red round adds.
    pub red_round_ms: Option<u64>,
}

/// The estimate for a batch. While the batch is `red`, the green finish counts from the next
/// round: the fix and rerun (`red_round_ms`) and then a whole round, not what is left of the
/// round that failed. `suites` are the suites of the running round (or the last one) with their
/// state; `full_round` the same suites as of a round not yet started.
pub fn eta(
    red: bool,
    suites: &[SuiteState],
    full_round: &[SuiteState],
    tail_left: u64,
    tail_full: u64,
    red_round_ms: Option<u64>,
) -> Eta {
    let green_ms = if red {
        green_remaining_ms(full_round, tail_full)
            .map(|r| r.saturating_add(red_round_ms.unwrap_or(0)))
    } else {
        green_remaining_ms(suites, tail_left)
    };
    Eta {
        green_ms,
        red_round_ms,
    }
}

fn median(mut v: Vec<u64>) -> Option<u64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

fn ran(e: &Entry) -> bool {
    e.outcome != SKIPPED && e.step != StepId::Ended
}

/// The longest round a batch ran and its first and last time, from its entries.
fn span(entries: &[Entry]) -> Option<(u64, u64)> {
    let first = entries
        .iter()
        .filter(|e| ran(e))
        .map(|e| e.entered_ms)
        .min()?;
    let last = entries
        .iter()
        .filter(|e| ran(e))
        .filter_map(|e| e.left_ms)
        .max()?;
    (last >= first).then_some((first, last))
}

/// What one red round cost a finished batch: the batch's whole length less its last round's
/// span, over the rounds before it. `None` for a batch with one round.
pub fn red_round_cost(entries: &[Entry]) -> Option<u64> {
    let rounds = entries.iter().filter(|e| ran(e)).map(|e| e.round).max()?;
    if rounds < 2 {
        return None;
    }
    let (first, last) = span(entries)?;
    let in_last: Vec<Entry> = entries
        .iter()
        .filter(|e| e.round == rounds && e.step.is_check())
        .cloned()
        .collect();
    let (ls, le) = span(&in_last)?;
    let total = last - first;
    Some(total.saturating_sub(le - ls) / (rounds - 1))
}

/// The usual extra time per red round over recent batches (the median), or `None`.
pub fn red_round_median(batches: &[Vec<Entry>]) -> Option<u64> {
    median(batches.iter().filter_map(|b| red_round_cost(b)).collect())
}

/// The typical length of each tail step over recent batches, from their closed entries.
pub fn step_medians(batches: &[Vec<Entry>]) -> Vec<(StepId, u64)> {
    TAIL_STEPS
        .iter()
        .filter_map(|step| {
            let v: Vec<u64> = batches
                .iter()
                .filter_map(|b| {
                    b.iter()
                        .rfind(|e| e.step == *step && e.outcome == "done")
                        .and_then(|e| e.left_ms.map(|l| l.saturating_sub(e.entered_ms)))
                })
                .collect();
            median(v).map(|m| (*step, m))
        })
        .collect()
}

/// The tail steps the current round has entered.
pub fn entered_tail(entries: &[Entry]) -> Vec<StepId> {
    let round = entries
        .iter()
        .filter(|e| ran(e))
        .map(|e| e.round)
        .max()
        .unwrap_or(0);
    TAIL_STEPS
        .iter()
        .copied()
        .filter(|s| {
            entries
                .iter()
                .any(|e| e.step == *s && e.round == round && ran(e))
        })
        .collect()
}

/// When a queued task lands: the batch running now finishes at `running_finish` (or nothing
/// runs), then each planned group ahead of it and its own takes `batch_len_ms`. `group` is the
/// task's place in the planned groups from 0.
pub fn queued_lands_at(
    now_ms: u64,
    running_finish: Option<u64>,
    group: usize,
    batch_len_ms: u64,
) -> u64 {
    running_finish
        .unwrap_or(now_ms)
        .max(now_ms)
        .saturating_add((group as u64 + 1).saturating_mul(batch_len_ms))
}

/// The usual length of a landed batch: the median of `lengths` (ms).
pub fn batch_len_median(lengths: &[u64]) -> Option<u64> {
    median(lengths.to_vec())
}

/// The kind of a landed or planned batch: batches of one kind take about as long as each other,
/// batches of different kinds do not (#3174).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BatchKind {
    /// Its tests were skipped (an untested task, the fast track or express): only the cheap tiers
    /// and the promote run.
    Express,
    /// One tested task alone.
    Solo,
    /// Several tested tasks stacked in one batch.
    Stacked,
}

impl BatchKind {
    /// The word the views use for the kind.
    pub fn word(self) -> &'static str {
        match self {
            BatchKind::Express => "express",
            BatchKind::Solo => "solo",
            BatchKind::Stacked => "stacked",
        }
    }

    /// The kind of a planned group: `untested` when any task's tests are skipped.
    pub fn planned(tasks: usize, untested: bool) -> BatchKind {
        if untested {
            BatchKind::Express
        } else if tasks <= 1 {
            BatchKind::Solo
        } else {
            BatchKind::Stacked
        }
    }

    /// The kind of a finished batch of `tasks` tasks from its entries: a skipped suites step
    /// means its tests were skipped.
    pub fn of_batch(tasks: usize, entries: &[Entry]) -> BatchKind {
        let skipped = entries
            .iter()
            .any(|e| e.step == StepId::Suites && e.outcome == SKIPPED);
        BatchKind::planned(tasks, skipped)
    }
}

/// The time a batch spent in promote runs after its first: the re-checks a fold or a moved
/// base made it do.
pub fn recheck_ms(entries: &[Entry]) -> u64 {
    entries
        .iter()
        .filter(|e| e.step == StepId::Promoting && ran(e))
        .skip(1)
        .filter_map(|e| e.left_ms.map(|l| l.saturating_sub(e.entered_ms)))
        .sum()
}

/// One landed batch: its kind, its whole length (forming to landed, re-checks and restarts
/// included) and the part of it that was re-checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub kind: BatchKind,
    pub len_ms: u64,
    pub recheck_ms: u64,
}

/// Where a forecast length came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The median of this many landed batches of the group's own kind.
    Own(usize),
    /// No batch of its kind yet: the median of this many batches of every kind.
    Any(usize),
}

/// The length expected for one planned group, and where it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forecast {
    pub kind: BatchKind,
    pub len_ms: u64,
    pub source: Source,
    /// The expected fold re-check added on top (develop is moving and the kind's history has
    /// none); 0 otherwise.
    pub recheck_added_ms: u64,
}

impl Forecast {
    /// "express median of 4 batches", "median of 6 batches of every kind" and so on.
    pub fn source_text(&self) -> String {
        let mut t = match self.source {
            Source::Own(n) => format!("{} median of {n} batch{}", self.kind.word(), plural(n)),
            Source::Any(n) => format!("median of {n} batch{} of every kind", plural(n)),
        };
        if self.recheck_added_ms > 0 {
            t.push_str(&format!(
                ", +~{} for a fold re-check",
                span_text(self.recheck_added_ms)
            ));
        }
        t
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "es"
    }
}

/// The length expected for a group of `kind` from recent landed `samples`: the median of its own
/// kind, else of every kind. With `moving` (develop took outside pushes lately) and no re-check
/// in the kind's own history, the median re-check of the other batches is added.
pub fn forecast(samples: &[Sample], kind: BatchKind, moving: bool) -> Option<Forecast> {
    let own: Vec<&Sample> = samples.iter().filter(|s| s.kind == kind).collect();
    let (pool, source): (Vec<&Sample>, Source) = if own.is_empty() {
        (samples.iter().collect(), Source::Any(samples.len()))
    } else {
        let n = own.len();
        (own, Source::Own(n))
    };
    let len_ms = median(pool.iter().map(|s| s.len_ms).collect())?;
    let recheck_added_ms = if moving && pool.iter().all(|s| s.recheck_ms == 0) {
        median(
            samples
                .iter()
                .map(|s| s.recheck_ms)
                .filter(|r| *r > 0)
                .collect(),
        )
        .unwrap_or(0)
    } else {
        0
    };
    Some(Forecast {
        kind,
        len_ms,
        source,
        recheck_added_ms,
    })
}

/// When each planned group lands, in order: the first after the running batches, each next one
/// after the one before, every group taking its own forecast length.
pub fn queued_lands_each(
    now_ms: u64,
    running_finish: Option<u64>,
    forecasts: &[Forecast],
) -> Vec<u64> {
    let mut at = running_finish.unwrap_or(now_ms).max(now_ms);
    forecasts
        .iter()
        .map(|f| {
            at = at.saturating_add(f.len_ms.saturating_add(f.recheck_added_ms));
            at
        })
        .collect()
}

/// The median miss of the first estimates, in ms, signed: positive when batches finished later
/// than estimated. `pairs` are `(estimated_finish_ms, actual_finish_ms)`.
pub fn median_error_ms(pairs: &[(u64, u64)]) -> Option<i64> {
    let mut v: Vec<i64> = pairs.iter().map(|(e, a)| *a as i64 - *e as i64).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

/// "07:25"-style local clock text is the caller's; this is the span text: "40 min", "2 h 5 min".
pub fn span_text(ms: u64) -> String {
    let min = (ms + 30_000) / 60_000;
    if min < 120 {
        format!("{min} min")
    } else {
        format!("{} h {} min", min / 60, min % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MIN: u64 = 60_000;

    fn suite(elapsed: Option<u64>, p50: u64, wait: u64) -> SuiteState {
        SuiteState {
            elapsed_ms: elapsed,
            p50_ms: Some(p50),
            wait_ms: wait,
        }
    }

    fn e(step: StepId, round: u64, from: u64, to: u64, outcome: &str) -> Entry {
        Entry {
            step,
            round,
            entered_ms: from * MIN,
            left_ms: Some(to * MIN),
            outcome: outcome.into(),
        }
    }

    #[test]
    fn the_finish_is_the_slowest_suite_plus_the_landing_tail() {
        let suites = [
            suite(Some(5 * MIN), 20 * MIN, 0),
            suite(Some(9 * MIN), 10 * MIN, 0),
            suite(None, 8 * MIN, 4 * MIN),
        ];
        // 15, 1 and 12 min left: the slowest is 15, plus a 3 min tail.
        assert_eq!(green_remaining_ms(&suites, 3 * MIN), Some(18 * MIN));
        // A suite over its estimate has the floor left, not zero.
        let over = [suite(Some(30 * MIN), 20 * MIN, 0)];
        assert_eq!(green_remaining_ms(&over, 0), Some(OVER_FLOOR_MS));
        // No estimate for one suite: no number.
        let none = SuiteState {
            elapsed_ms: None,
            p50_ms: None,
            wait_ms: 0,
        };
        assert_eq!(green_remaining_ms(&[suites[0], none], 0), None);
        assert_eq!(green_remaining_ms(&[], 0), None);
        // The tail counts the steps the round has not entered.
        let medians = [
            (StepId::Lint, 2 * MIN),
            (StepId::Build, 5 * MIN),
            (StepId::Promoting, 3 * MIN),
        ];
        assert_eq!(tail_ms(&[StepId::Lint, StepId::Build], &medians), 3 * MIN);
        assert_eq!(tail_ms(&[], &medians), 10 * MIN);
    }

    #[test]
    fn a_red_batch_counts_from_the_next_round() {
        let running = [suite(Some(19 * MIN), 20 * MIN, 0)];
        let full = [suite(None, 20 * MIN, 2 * MIN)];
        let green = eta(false, &running, &full, MIN, 4 * MIN, Some(40 * MIN));
        assert_eq!(green.green_ms, Some(2 * MIN));
        assert_eq!(green.red_round_ms, Some(40 * MIN));
        // Red: the fix and rerun, then a whole round and the whole tail.
        let red = eta(true, &running, &full, MIN, 4 * MIN, Some(40 * MIN));
        assert_eq!(red.green_ms, Some(66 * MIN));
        // The cost of a red round is measured from earlier batches.
        let b = vec![
            e(StepId::Forming, 1, 0, 1, "done"),
            e(StepId::Suites, 1, 1, 31, "failed"),
            e(StepId::FindingCause, 1, 31, 51, "done"),
            e(StepId::Suites, 2, 51, 71, "done"),
            e(StepId::Promoting, 2, 71, 74, "done"),
        ];
        // 74 min in all, the last round's checks took 20: 54 over one red round.
        assert_eq!(red_round_cost(&b), Some(54 * MIN));
        assert_eq!(red_round_cost(&b[..2]), None);
        assert_eq!(
            red_round_median(&[b.clone(), b[..2].to_vec()]),
            Some(54 * MIN)
        );
        assert_eq!(entered_tail(&b), vec![StepId::Promoting]);
        let m = step_medians(&[b]);
        assert_eq!(m, vec![(StepId::Promoting, 3 * MIN)]);
    }

    #[test]
    fn queued_tasks_land_after_the_running_batch_and_the_groups_ahead() {
        assert_eq!(queued_lands_at(100, Some(1000), 0, 50), 1050);
        assert_eq!(queued_lands_at(100, Some(1000), 2, 50), 1150);
        assert_eq!(queued_lands_at(100, None, 0, 50), 150);
        // A finish in the past counts from now.
        assert_eq!(queued_lands_at(100, Some(10), 0, 50), 150);
    }

    #[test]
    fn the_median_error_is_signed_and_the_span_reads_in_minutes() {
        assert_eq!(median_error_ms(&[(10, 15), (20, 20), (30, 25)]), Some(0));
        assert_eq!(median_error_ms(&[]), None);
        assert_eq!(span_text(40 * MIN), "40 min");
        assert_eq!(span_text(125 * MIN), "2 h 5 min");
    }
}
