// SPDX-License-Identifier: GPL-3.0-or-later

//! A release plan (task 1700, decision 1848): the tasks a build of a train waits for, and what
//! happens when the last of them has landed. Pure data; the engine folds the plan events into
//! these and the rules that read them are in `mason_releases::plan`.

use crate::{PlanId, ProjectId, State, TaskId};
use std::collections::BTreeMap;

/// What a plan does once every member has landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanAction {
    /// Start the build.
    Start,
    /// Ask the owner with a card.
    Ask,
}

impl PlanAction {
    pub fn name(self) -> &'static str {
        match self {
            PlanAction::Start => "start",
            PlanAction::Ask => "ask",
        }
    }
    pub fn from_name(s: &str) -> Option<PlanAction> {
        match s {
            "start" => Some(PlanAction::Start),
            "ask" => Some(PlanAction::Ask),
            _ => None,
        }
    }
}

/// What a card is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardKind {
    /// A member was cancelled, failed or deferred.
    Member,
    /// Every member landed: build now?
    AllLanded,
    /// The start was refused.
    Refused,
}

impl CardKind {
    pub fn name(self) -> &'static str {
        match self {
            CardKind::Member => "member",
            CardKind::AllLanded => "all-landed",
            CardKind::Refused => "refused",
        }
    }
    pub fn from_name(s: &str) -> Option<CardKind> {
        match s {
            "member" => Some(CardKind::Member),
            "all-landed" => Some(CardKind::AllLanded),
            "refused" => Some(CardKind::Refused),
            _ => None,
        }
    }
}

/// The question a plan puts to the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanCard {
    pub kind: CardKind,
    /// The member a `Member` card is about.
    pub task: Option<TaskId>,
    pub question: String,
}

impl PlanCard {
    /// The answers the owner may give.
    pub fn options(&self) -> &'static [&'static str] {
        match self.kind {
            CardKind::Member => &["drop", "wait", "build"],
            CardKind::AllLanded | CardKind::Refused => &["wait", "build"],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanPhase {
    Open,
    /// The build is being started; written first so a second look does not start another.
    Starting,
    /// Over: `started` (a build began) or `cancelled`.
    Closed(String),
}

impl PlanPhase {
    pub fn is_open(&self) -> bool {
        !matches!(self, PlanPhase::Closed(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasePlan {
    pub id: PlanId,
    pub project: ProjectId,
    pub train: String,
    pub version: Option<String>,
    pub action: PlanAction,
    pub ci_override: Option<String>,
    /// Member to whether it was dropped.
    pub members: BTreeMap<TaskId, bool>,
    /// Members whose bad state already raised a card (one card per member).
    pub raised: Vec<TaskId>,
    pub card: Option<PlanCard>,
    /// The all-landed card was raised once.
    pub asked: bool,
    /// The owner said wait on an all-landed or refused card: no start until they say build.
    pub paused: bool,
    /// The owner said build: start now with the members that landed.
    pub force: bool,
    pub phase: PlanPhase,
    pub build: Option<u64>,
}

impl ReleasePlan {
    /// The members still in the plan.
    pub fn live(&self) -> Vec<TaskId> {
        self.members
            .iter()
            .filter(|(_, d)| !**d)
            .map(|(t, _)| *t)
            .collect()
    }
}

/// What a look at a plan decides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanStep {
    Wait,
    Raise(PlanCard),
    Start,
    Cancel(String),
}

impl ReleasePlan {
    /// (landed, live members): the progress of the plan.
    pub fn progress(&self, state_of: &dyn Fn(TaskId) -> Option<State>) -> (usize, usize) {
        let live = self.live();
        let landed = live
            .iter()
            .filter(|t| state_of(**t) == Some(State::Landed))
            .count();
        (landed, live.len())
    }

    /// The next thing to do, given the state of each task. A card that is up, or a plan that is
    /// not open, waits; a bad member raises one card; all landed starts or asks.
    pub fn next(&self, state_of: &dyn Fn(TaskId) -> Option<State>) -> PlanStep {
        if self.phase != PlanPhase::Open || self.card.is_some() {
            return PlanStep::Wait;
        }
        let live = self.live();
        if live.is_empty() {
            return PlanStep::Cancel("no member is left".into());
        }
        for t in &live {
            let bad = match state_of(*t) {
                Some(State::Canceled) => "was cancelled",
                Some(State::Failed) => "failed",
                Some(State::Deferred) => "was deferred",
                None => "is gone",
                _ => continue,
            };
            if !self.raised.contains(t) {
                return PlanStep::Raise(PlanCard {
                    kind: CardKind::Member,
                    task: Some(*t),
                    question: format!(
                        "Release plan {}: task #{t} {bad}. Drop it from the plan, wait for it, \
                         or build without it?",
                        self.id
                    ),
                });
            }
        }
        let (landed, total) = self.progress(state_of);
        if landed < total {
            return PlanStep::Wait;
        }
        if self.force || (!self.paused && self.action == PlanAction::Start) {
            return PlanStep::Start;
        }
        if self.action == PlanAction::Ask && !self.paused && !self.asked {
            return PlanStep::Raise(PlanCard {
                kind: CardKind::AllLanded,
                task: None,
                question: format!(
                    "Release plan {}: all {total} tasks have landed. Build {} now?",
                    self.id, self.train
                ),
            });
        }
        PlanStep::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(action: PlanAction) -> ReleasePlan {
        ReleasePlan {
            id: PlanId(1),
            project: ProjectId(1),
            train: "app".into(),
            version: None,
            action,
            ci_override: None,
            members: [(TaskId(1), false), (TaskId(2), false), (TaskId(3), false)].into(),
            raised: vec![],
            card: None,
            asked: false,
            paused: false,
            force: false,
            phase: PlanPhase::Open,
            build: None,
        }
    }

    fn states(v: &[(u64, State)]) -> impl Fn(TaskId) -> Option<State> + '_ {
        move |t| v.iter().find(|(i, _)| *i == t.0).map(|(_, s)| *s)
    }

    #[test]
    fn landing_some_only_moves_the_progress() {
        let p = plan(PlanAction::Start);
        let v = [
            (1, State::Landed),
            (2, State::Landed),
            (3, State::Developing),
        ];
        assert_eq!(p.progress(&states(&v)), (2, 3));
        assert_eq!(p.next(&states(&v)), PlanStep::Wait);
    }

    #[test]
    fn the_last_landing_starts_or_asks() {
        let v = [(1, State::Landed), (2, State::Landed), (3, State::Landed)];
        assert_eq!(plan(PlanAction::Start).next(&states(&v)), PlanStep::Start);
        let mut ask = plan(PlanAction::Ask);
        match ask.next(&states(&v)) {
            PlanStep::Raise(c) => assert_eq!(c.kind, CardKind::AllLanded),
            o => panic!("{o:?}"),
        }
        ask.asked = true;
        assert_eq!(ask.next(&states(&v)), PlanStep::Wait);
        ask.force = true;
        assert_eq!(ask.next(&states(&v)), PlanStep::Start);
    }

    #[test]
    fn a_bad_member_raises_one_card() {
        let mut p = plan(PlanAction::Start);
        let v = [(1, State::Landed), (2, State::Landed), (3, State::Canceled)];
        let step = p.next(&states(&v));
        let PlanStep::Raise(c) = step else {
            panic!("{step:?}")
        };
        assert_eq!((c.kind, c.task), (CardKind::Member, Some(TaskId(3))));
        // While the card is up, and after a wait, it is not raised again.
        p.card = Some(c);
        assert_eq!(p.next(&states(&v)), PlanStep::Wait);
        p.card = None;
        p.raised.push(TaskId(3));
        assert_eq!(p.next(&states(&v)), PlanStep::Wait);
    }

    #[test]
    fn dropping_every_member_cancels() {
        let mut p = plan(PlanAction::Start);
        for d in p.members.values_mut() {
            *d = true;
        }
        assert!(matches!(p.next(&states(&[])), PlanStep::Cancel(_)));
    }
}
