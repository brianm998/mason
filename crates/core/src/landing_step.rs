// SPDX-License-Identifier: GPL-3.0-or-later

//! The canonical landing steps (#2657): one ordered list that queue items, batches, the
//! daemon's protocol and `mason landing` all use. Pure: no I/O, no clock.
//!
//! `docs/landing-steps.md` says what each step covers and which code enters it; a test keeps
//! the two in step. Being held for capacity (a slot, a node, a runner unit, the network) is
//! not a step: it is a waiting reason on the current one.

/// A landing step, in the order a batch passes through them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StepId {
    /// In the landing queue, not yet in a batch (a task state, not a batch step).
    Queued,
    Forming,
    Merging,
    Lint,
    Build,
    Suites,
    Fast,
    Ci,
    FindingCause,
    Fixing,
    WaitingAhead,
    Promoting,
    PostLand,
    Ended,
}

impl StepId {
    /// Every step, in order.
    pub const ALL: [StepId; 14] = [
        StepId::Queued,
        StepId::Forming,
        StepId::Merging,
        StepId::Lint,
        StepId::Build,
        StepId::Suites,
        StepId::Fast,
        StepId::Ci,
        StepId::FindingCause,
        StepId::Fixing,
        StepId::WaitingAhead,
        StepId::Promoting,
        StepId::PostLand,
        StepId::Ended,
    ];

    /// The stable id, as stored and sent.
    pub fn id(self) -> &'static str {
        match self {
            StepId::Queued => "queued",
            StepId::Forming => "forming",
            StepId::Merging => "merging",
            StepId::Lint => "lint",
            StepId::Build => "build",
            StepId::Suites => "suites",
            StepId::Fast => "fast",
            StepId::Ci => "ci",
            StepId::FindingCause => "finding_cause",
            StepId::Fixing => "fixing",
            StepId::WaitingAhead => "waiting_ahead",
            StepId::Promoting => "promoting",
            StepId::PostLand => "post_land",
            StepId::Ended => "ended",
        }
    }

    /// The display name.
    pub fn name(self) -> &'static str {
        match self {
            StepId::Queued => "queued",
            StepId::Forming => "forming",
            StepId::Merging => "merging",
            StepId::Lint => "lint",
            StepId::Build => "build floor",
            StepId::Suites => "suites",
            StepId::Fast => "fast tier",
            StepId::Ci => "CI",
            StepId::FindingCause => "finding the cause",
            StepId::Fixing => "fixing (fix-forward)",
            StepId::WaitingAhead => "waiting for the batch ahead",
            StepId::Promoting => "promoting",
            StepId::PostLand => "post-land tier",
            StepId::Ended => "ended",
        }
    }

    /// The step's place in the canonical list, from 1.
    pub fn number(self) -> u32 {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0) as u32 + 1
    }

    pub fn from_id(id: &str) -> Option<StepId> {
        Self::ALL.iter().copied().find(|s| s.id() == id)
    }

    /// The steps a verification round runs (lint, build floor, suites, fast tier, CI): the ones
    /// a batch's plan may skip, and the ones the red ladder's reruns do not move the batch
    /// between.
    pub fn is_check(self) -> bool {
        matches!(
            self,
            StepId::Lint | StepId::Build | StepId::Suites | StepId::Fast | StepId::Ci
        )
    }

    /// A step the batch always plans.
    fn always_planned(self) -> bool {
        matches!(self, StepId::Forming | StepId::Merging | StepId::Promoting)
    }
}

/// The outcome of a batch, the `outcome` of its `ended` entry.
pub const ENDINGS: [&str; 5] = ["landed", "parked", "failed", "yielded", "abandoned"];

/// The outcome of a step entry left because the daemon restarted.
pub const INTERRUPTED: &str = "interrupted";
/// The outcome of an entry recorded for a step this batch does not run.
pub const SKIPPED: &str = "skipped";

/// How a post-land run ended (#3878): the `outcome` of its `post_land` step and of its stored
/// row. The text says what a red led to, what an unfinished run still owes, or why there was no
/// result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostLandEnd {
    Green(String),
    Red(String),
    Unfinished(String),
    NoResult(String),
}

impl PostLandEnd {
    /// The outcome words, in the order they are reported.
    pub const WORDS: [&'static str; 4] = ["green", "red", "unfinished", "no_result"];

    pub fn word(&self) -> &'static str {
        match self {
            PostLandEnd::Green(_) => "green",
            PostLandEnd::Red(_) => "red",
            PostLandEnd::Unfinished(_) => "unfinished",
            PostLandEnd::NoResult(_) => "no_result",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            PostLandEnd::Green(d)
            | PostLandEnd::Red(d)
            | PostLandEnd::Unfinished(d)
            | PostLandEnd::NoResult(d) => d,
        }
    }

    /// Red before no result, before unfinished, before green.
    fn rank(&self) -> u8 {
        match self {
            PostLandEnd::Green(_) => 0,
            PostLandEnd::Unfinished(_) => 1,
            PostLandEnd::NoResult(_) => 2,
            PostLandEnd::Red(_) => 3,
        }
    }

    /// The one outcome of a run made of two parts: the worse word, with what both had to say.
    pub fn and(self, other: PostLandEnd) -> PostLandEnd {
        let (mut worst, rest) = if other.rank() > self.rank() {
            (other, self)
        } else {
            (self, other)
        };
        if !rest.detail().is_empty() {
            let (PostLandEnd::Green(d)
            | PostLandEnd::Red(d)
            | PostLandEnd::Unfinished(d)
            | PostLandEnd::NoResult(d)) = &mut worst;
            if !d.is_empty() {
                d.push_str(". Also: ");
            }
            d.push_str(rest.detail());
        }
        worst
    }

    /// The line written on each batch of the run.
    pub fn note(&self) -> String {
        match self.detail() {
            "" => format!("post-land run: {}", self.word()),
            d => format!("post-land run: {}: {d}", self.word()),
        }
    }
}

/// One recorded entry into a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub step: StepId,
    pub round: u64,
    pub entered_ms: u64,
    /// `None` while the step is open.
    pub left_ms: Option<u64>,
    /// `done`, `failed`, `interrupted`, `skipped`, for `post_land` a [`PostLandEnd::word`], or for
    /// `ended` the batch's outcome.
    pub outcome: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Current,
    Done,
    Skipped,
    Failed,
}

impl StepState {
    pub fn word(self) -> &'static str {
        match self {
            StepState::Pending => "pending",
            StepState::Current => "current",
            StepState::Done => "done",
            StepState::Skipped => "skipped",
            StepState::Failed => "failed",
        }
    }
}

/// One step as a client draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepView {
    pub step: StepId,
    pub state: StepState,
    pub entered_ms: u64,
    pub left_ms: u64,
    pub round: u64,
}

/// The steps of a batch from its recorded entries (oldest first): the planned ones, plus
/// `finding_cause`, `waiting_ahead`, `post_land` and `ended` once entered. `queued` is not a
/// batch step. A step an earlier round ran and the current round has not reached again is
/// pending.
pub fn steps_view(entries: &[Entry]) -> Vec<StepView> {
    let round = entries
        .iter()
        .filter(|e| e.outcome != SKIPPED)
        .map(|e| e.round)
        .max()
        .unwrap_or(0);
    let mut out = vec![];
    for step in StepId::ALL {
        if step == StepId::Queued {
            continue;
        }
        let ran = entries
            .iter()
            .rfind(|e| e.step == step && e.outcome != SKIPPED);
        let skipped = entries
            .iter()
            .any(|e| e.step == step && e.outcome == SKIPPED);
        let listed = step.always_planned() || step.is_check() || ran.is_some();
        if !listed {
            continue;
        }
        let v = match ran {
            Some(e) => StepView {
                step,
                state: if e.left_ms.is_none() {
                    StepState::Current
                } else if e.outcome == "failed" || e.outcome == INTERRUPTED {
                    StepState::Failed
                } else if step.is_check() && e.round < round && step != StepId::Ended {
                    StepState::Pending
                } else {
                    StepState::Done
                },
                entered_ms: e.entered_ms,
                left_ms: e.left_ms.unwrap_or(0),
                round: e.round,
            },
            None => StepView {
                step,
                state: if skipped {
                    StepState::Skipped
                } else {
                    StepState::Pending
                },
                entered_ms: 0,
                left_ms: 0,
                round,
            },
        };
        out.push(v);
    }
    out
}

/// Where a step stands among the batch's steps: (its index from 1, how many steps the batch
/// has), not counting skipped steps, `queued` and `ended`. `None` when the step is not one of
/// them.
pub fn place(views: &[StepView], step: StepId) -> Option<(u32, u32)> {
    let counted: Vec<&StepView> = views
        .iter()
        .filter(|v| v.state != StepState::Skipped && v.step != StepId::Ended)
        .collect();
    let i = counted.iter().position(|v| v.step == step)?;
    Some((i as u32 + 1, counted.len() as u32))
}

/// The open entry: the step the batch is in now.
pub fn current(entries: &[Entry]) -> Option<&Entry> {
    entries.iter().rfind(|e| e.left_ms.is_none())
}

/// "step 6 of 9: suites (round 1)" for the batch's current step, or `None` when it is in none.
pub fn line(entries: &[Entry]) -> Option<String> {
    let cur = current(entries)?;
    let views = steps_view(entries);
    let (i, n) = place(&views, cur.step)?;
    Some(format!(
        "step {i} of {n}: {} (round {})",
        cur.step.name(),
        cur.round.max(1)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(step: StepId, round: u64, left: Option<u64>, outcome: &str) -> Entry {
        Entry {
            step,
            round,
            entered_ms: 10,
            left_ms: left,
            outcome: outcome.into(),
        }
    }

    #[test]
    fn ids_are_stable_and_ordered() {
        let ids: Vec<&str> = StepId::ALL.iter().map(|s| s.id()).collect();
        assert_eq!(
            ids,
            [
                "queued",
                "forming",
                "merging",
                "lint",
                "build",
                "suites",
                "fast",
                "ci",
                "finding_cause",
                "fixing",
                "waiting_ahead",
                "promoting",
                "post_land",
                "ended"
            ]
        );
        for (i, s) in StepId::ALL.iter().enumerate() {
            assert_eq!(s.number() as usize, i + 1);
            assert_eq!(StepId::from_id(s.id()), Some(*s));
        }
        assert!(StepId::ALL.windows(2).all(|w| w[0] < w[1]));
    }

    /// The doc lists every step as a row `| N | `id` | name |`, in this order.
    #[test]
    fn the_doc_lists_the_same_steps() {
        let doc = include_str!("../../../docs/landing-steps.md");
        let rows: Vec<(u32, String, String)> = doc
            .lines()
            .filter_map(|l| {
                let c: Vec<&str> = l.split('|').map(str::trim).collect();
                if c.len() < 5 {
                    return None;
                }
                let n: u32 = c[1].parse().ok()?;
                let id = c[2].trim_matches('`').to_string();
                Some((n, id, c[3].to_string()))
            })
            .collect();
        let want: Vec<(u32, String, String)> = StepId::ALL
            .iter()
            .map(|s| (s.number(), s.id().to_string(), s.name().to_string()))
            .collect();
        assert_eq!(rows, want);
    }

    #[test]
    fn fixing_is_a_step_with_a_label() {
        assert_eq!(StepId::Fixing.id(), "fixing");
        assert_eq!(StepId::Fixing.name(), "fixing (fix-forward)");
        assert_eq!(StepId::from_id("fixing"), Some(StepId::Fixing));
        assert!(StepId::FindingCause < StepId::Fixing && StepId::Fixing < StepId::WaitingAhead);
        let v = steps_view(&[e(StepId::Fixing, 1, None, "")]);
        assert!(v
            .iter()
            .any(|x| x.step == StepId::Fixing && x.state == StepState::Current));
    }

    #[test]
    fn two_parts_of_a_post_land_run_end_as_the_worse_one() {
        let green = PostLandEnd::Green(String::new());
        let red = PostLandEnd::Red("held".into());
        let none = PostLandEnd::NoResult("network".into());
        assert_eq!(green.clone().and(red.clone()), red);
        assert_eq!(
            none.and(red).note(),
            "post-land run: red: held. Also: network"
        );
        assert_eq!(green.note(), "post-land run: green");
    }

    #[test]
    fn skipped_steps_are_not_counted() {
        let entries = vec![
            e(StepId::Forming, 1, Some(2), "done"),
            e(StepId::Merging, 1, Some(3), "done"),
            e(StepId::Lint, 1, None, SKIPPED),
            e(StepId::Build, 1, None, "").tap_open(),
            e(StepId::Ci, 1, Some(0), SKIPPED),
        ];
        let v = steps_view(&entries);
        let state = |s| v.iter().find(|x| x.step == s).unwrap().state;
        assert_eq!(state(StepId::Lint), StepState::Skipped);
        assert_eq!(state(StepId::Suites), StepState::Pending);
        assert_eq!(state(StepId::Build), StepState::Current);
        assert!(!v.iter().any(|x| x.step == StepId::FindingCause));
        // forming, merging, build, suites, fast, promoting
        assert_eq!(place(&v, StepId::Build), Some((3, 6)));
        assert_eq!(
            line(&entries).as_deref(),
            Some("step 3 of 6: build floor (round 1)")
        );
    }

    impl Entry {
        fn tap_open(mut self) -> Entry {
            self.left_ms = None;
            self
        }
    }

    #[test]
    fn a_new_round_makes_checks_pending_again() {
        let entries = vec![
            e(StepId::Suites, 1, Some(5), "failed"),
            e(StepId::FindingCause, 1, Some(6), "done"),
            e(StepId::Merging, 2, None, ""),
        ];
        let v = steps_view(&entries);
        let state = |s| v.iter().find(|x| x.step == s).unwrap().state;
        assert_eq!(state(StepId::Suites), StepState::Failed);
        assert_eq!(state(StepId::FindingCause), StepState::Done);
        assert_eq!(state(StepId::Merging), StepState::Current);
    }
}
