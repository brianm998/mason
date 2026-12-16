// SPDX-License-Identifier: GPL-3.0-or-later

/// The band of a debt payment: after every other pipeline band.
const DEBT_BAND: u8 = u8::MAX;

/// The band of a request that blocks a slot its own caller holds (#1149): after a landing,
/// ahead of all other pipeline work.
const HOLDING_BAND: u8 = 1;

/// The band of ordinary pipeline work.
const WORK_BAND: u8 = 2;

/// The ordering rule, one for every pipeline queue (#1273), as a tuple:
///
/// ```text
/// (person at a terminal first, band, tracker priority, effective start, task id)
/// ```
///
/// The band is 0 for a landing (a batch's verification unblocks every task in it), 1 for a
/// request whose caller holds a slot while it waits ([`Rank::holding`]), 2 for everything else
/// and last for a debt payment. Inside the band the tracker priority comes first (urgent is 0),
/// then the *effective start* of the task, earliest first (the `enqueued` argument of
/// [`Rank::new`]: the time of the task's first admission), then the task id. Progress, the kind
/// of request and how long this request has waited do not count: work that has been in the
/// pipeline longest goes first, so it is not passed over by younger work further along.
///
/// A debt payment ignores priority and orders by the time it was owed, oldest first.
///
/// Derived `Ord` compares the fields in declaration order, so the rule is the field order and
/// nothing else. The fields after `id` are the inputs the ordering fields are computed from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rank {
    /// `false` sorts first: an interactive caller goes ahead of pipeline work.
    not_interactive: bool,
    /// 0 for a landing, 1 for a request that holds a slot while it waits, 2 for other work,
    /// the maximum for a debt.
    band: u8,
    /// Lower is more urgent (0 = urgent); 0 for a debt.
    priority_key: u8,
    /// The task's effective start (a debt: when it was owed).
    start: u64,
    id: u64,
    // Inputs.
    steps: u32,
    priority: u8,
    landing: bool,
    debt: bool,
    holding: bool,
}

impl Rank {
    /// `enqueued` is the effective start of the task: the time it was first admitted. `steps`
    /// is the steps the task has left; it is shown in explanations and does not order
    /// anything. `jump` is ignored (it belonged to the progress rule).
    pub fn new(
        interactive: bool,
        steps_remaining: u32,
        priority: u8,
        enqueued: u64,
        id: u64,
        _jump: bool,
    ) -> Rank {
        Rank {
            not_interactive: !interactive,
            band: WORK_BAND,
            priority_key: priority,
            start: enqueued,
            id,
            steps: steps_remaining,
            priority,
            landing: false,
            debt: false,
            holding: false,
        }
        .recompute()
    }

    fn recompute(mut self) -> Rank {
        self.priority_key = self.priority;
        self.band = if self.interactive() {
            WORK_BAND
        } else if self.landing {
            0
        } else if self.holding {
            HOLDING_BAND
        } else if self.debt {
            // Owed work on landed code goes after all task work, oldest first, then by id;
            // neither priority nor the task's start moves it up.
            self.priority_key = 0;
            DEBT_BAND
        } else {
            WORK_BAND
        };
        self
    }

    pub fn interactive(&self) -> bool {
        !self.not_interactive
    }

    /// The same rank for a landing's work: ahead of every other pipeline
    /// request, and not held back by the CPU gate or the pacing of compiles.
    pub fn landing(mut self) -> Rank {
        if !self.interactive() {
            self.landing = true;
        }
        self.recompute()
    }

    /// The same rank for a debt payment (owed work on already-landed code): behind all task
    /// work and the landing band. Debts order by when they were owed (the `enqueued` given to
    /// [`Rank::new`]), then id. An interactive caller keeps its place.
    pub fn debt(mut self) -> Rank {
        if !self.interactive() {
            self.debt = true;
        }
        self.recompute()
    }

    /// The same rank for an agent's `run_check`. A check shares its task's place: it ranks as
    /// the task's other requests do.
    pub fn check(self) -> Rank {
        self
    }

    /// Is this a debt payment's rank?
    pub fn is_debt(&self) -> bool {
        !self.interactive() && self.debt && !self.landing && !self.holding
    }

    /// The same rank for a request made while its caller holds a slot that cannot come free
    /// until the request is done (#1149, a check that came back from a node): it goes ahead of
    /// all other pipeline work, so it cannot wait behind other tasks' step starts. A landing
    /// and an interactive caller keep their place. It is not exempt from any gate.
    pub fn holding(mut self) -> Rank {
        if !self.interactive() {
            self.holding = true;
        }
        self.recompute()
    }

    /// Is this a landing's work?
    pub fn is_landing(&self) -> bool {
        !self.interactive() && self.landing
    }

    /// The same rank for another tracker priority, keeping everything else.
    pub fn with_priority(mut self, priority: u8) -> Rank {
        self.priority = priority;
        self.recompute()
    }

    /// The same rank after the request has waited `waited_ms`: the priority key drops one level
    /// per `step_ms` waited, to 0 at the lowest. Only ordinary task work ages; an interactive
    /// caller, a landing, a request that holds a slot and a debt keep their place. A `step_ms`
    /// of 0 ages nothing. Pure: the caller supplies the times.
    pub fn aged(mut self, waited_ms: u64, step_ms: u64) -> Rank {
        if self.interactive() || self.landing || self.holding || self.debt || step_ms == 0 {
            return self;
        }
        let levels = (waited_ms / step_ms).min(u64::from(u8::MAX)) as u8;
        self.priority_key = self.priority.saturating_sub(levels);
        self
    }

    /// The priority the rank orders by, after any aging (0 = urgent).
    pub fn effective_priority(&self) -> u8 {
        self.priority_key
    }

    /// The steps remaining the rank was built with (for display only).
    pub fn steps(&self) -> u32 {
        self.steps
    }

    /// The tracker priority the rank was built with.
    pub fn priority(&self) -> u8 {
        self.priority
    }

    /// The effective start the rank orders by.
    pub fn started(&self) -> u64 {
        self.start
    }

    /// The task id the rank was built with.
    pub fn id(&self) -> u64 {
        self.id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(i: bool, p: u8, start: u64, id: u64) -> Rank {
        Rank::new(i, 0, p, start, id, false)
    }

    #[test]
    fn each_term_beats_the_ones_after_it() {
        assert!(r(true, 3, 99, 99) < r(false, 0, 0, 0));
        assert!(r(false, 0, 99, 99) < r(false, 1, 0, 0));
        assert!(r(false, 1, 5, 99) < r(false, 1, 6, 0));
        assert!(r(false, 1, 5, 1) < r(false, 1, 5, 2));
    }

    #[test]
    fn an_older_normal_task_beats_a_newer_normal_task_further_along() {
        let older_far = Rank::new(false, 5, 2, 10, 1, false);
        let newer_near = Rank::new(false, 1, 2, 20, 2, false);
        assert!(older_far < newer_near);
    }

    #[test]
    fn a_high_task_beats_an_older_normal_one() {
        let old_normal = r(false, 2, 1, 1);
        let new_high = r(false, 1, 99, 2);
        assert!(new_high < old_normal);
        assert!(new_high.with_priority(2) > old_normal);
        assert!(old_normal.with_priority(0) < new_high);
    }

    #[test]
    fn a_task_keeps_one_place_for_every_kind_of_request() {
        let older = r(false, 2, 1, 1);
        let younger = r(false, 2, 2, 2);
        assert!(older.check() < younger && older < younger.check());
        assert_eq!(older.check(), older);
    }

    #[test]
    fn a_landing_goes_ahead_of_all_pipeline_work_and_not_ahead_of_a_person() {
        let land = Rank::new(false, 1, 3, 99, 9, false).landing();
        assert!(land.is_landing());
        assert!(land < r(false, 0, 0, 0));
        let person = r(true, 3, 99, 99);
        assert!(person < land);
        assert!(!person.landing().is_landing());
    }

    #[test]
    fn a_request_that_holds_a_slot_goes_after_a_landing_and_ahead_of_other_pipeline_work() {
        let held = r(false, 3, 999, 99).holding();
        let urgent_old = r(false, 0, 1, 1);
        assert!(held < urgent_old);
        assert!(r(false, 3, 9, 9).landing() < held);
        assert!(r(true, 3, 9, 9) < held);
        assert!(!held.debt().is_debt());
    }

    #[test]
    fn a_debt_goes_after_all_task_work_oldest_first() {
        let far_low = r(false, 3, 999, 99);
        let land = r(false, 0, 1, 1).landing();
        let old = r(false, 0, 10, 5).debt();
        let young = r(false, 0, 20, 1).debt();
        assert!(old.is_debt() && !far_low.is_debt());
        assert!(far_low < old && land < old);
        assert!(old < young, "oldest first");
        assert!(r(false, 0, 10, 1).debt() < r(false, 0, 10, 2).debt());
        let person = r(true, 3, 99, 99).debt();
        assert!(!person.is_debt() && person < land);
    }

    #[test]
    fn with_priority_keeps_the_start_and_the_ordering_rule() {
        let base = r(false, 2, 7, 3);
        let u = base.with_priority(0);
        assert!(u < base);
        assert_eq!(u, r(false, 0, 7, 3));
        assert_eq!(u.priority(), 0);
        assert_eq!((u.started(), u.id()), (7, 3));
    }

    #[test]
    fn priority_levels_go_urgent_high_normal_low_whatever_the_start() {
        let urgent = r(false, 0, 90, 1);
        let high = r(false, 1, 50, 2);
        let normal = r(false, 2, 10, 3);
        let low = r(false, 3, 1, 4);
        assert!(urgent < high);
        assert!(high < normal);
        assert!(normal < low);
        assert!(urgent < normal && urgent < low && high < low);
        assert!(low > urgent && low > high && low > normal);
    }

    #[test]
    fn the_same_priority_goes_by_start_then_by_id() {
        let early = r(false, 2, 5, 9);
        let late = r(false, 2, 6, 1);
        assert!(early < late, "the earlier start wins over the lower id");
        assert!(r(false, 2, 5, 1) < r(false, 2, 5, 2));
        assert!(r(false, 2, 5, 2) > r(false, 2, 5, 1));
        assert_eq!(r(false, 2, 5, 1), r(false, 2, 5, 1));
        assert_ne!(r(false, 2, 5, 1), r(false, 2, 6, 1));
        assert!(early.started() < late.started());
        assert!(late.id() < early.id());
    }

    #[test]
    fn the_bands_go_person_landing_holding_work_debt() {
        let person = r(true, 3, 99, 5);
        let landing = r(false, 3, 99, 5).landing();
        let holding = r(false, 3, 99, 5).holding();
        let work = r(false, 0, 1, 1);
        let debt = r(false, 0, 1, 1).debt();
        assert!(person < landing);
        assert!(landing < holding);
        assert!(holding < work);
        assert!(work < debt);
        assert!(landing.is_landing() && !holding.is_landing() && !work.is_landing());
        assert!(debt.is_debt() && !work.is_debt() && !landing.is_debt());
        assert!(!person.is_debt() && !person.is_landing());
    }

    #[test]
    fn a_debt_ignores_priority_and_goes_by_when_it_was_owed() {
        let urgent_late = r(false, 0, 30, 1).debt();
        let low_early = r(false, 3, 20, 2).debt();
        assert!(
            low_early < urgent_late,
            "oldest first, whatever the priority"
        );
        assert!(r(false, 3, 20, 2).debt() < r(false, 3, 20, 3).debt());
        assert!(
            r(false, 0, 99, 1) < low_early,
            "any task work goes before a debt"
        );
        assert!(r(false, 3, 99, 1).holding() < low_early);
        assert!(r(false, 3, 99, 1).landing() < urgent_late);
    }

    #[test]
    fn steps_left_are_shown_and_never_order() {
        let far = Rank::new(false, 9, 2, 1, 1, false);
        let near = Rank::new(false, 0, 2, 2, 2, false);
        assert_eq!(far.steps(), 9);
        assert_eq!(near.steps(), 0);
        assert!(
            far < near,
            "the older task goes first although it is further from landing"
        );
        assert!(Rank::new(false, 0, 2, 1, 1, true) == Rank::new(false, 0, 2, 1, 1, false));
        assert_eq!(far.check(), far);
        assert!(far.check() < near.check());
        assert_eq!(far.priority(), 2);
    }

    #[test]
    fn aged_lowers_the_priority_key_one_level_per_step_and_never_below_zero() {
        let normal = r(false, 2, 7, 3);
        assert_eq!(normal.aged(0, 10), normal);
        assert_eq!(normal.aged(9, 10), normal);
        assert_eq!(normal.aged(10, 10).effective_priority(), 1);
        assert_eq!(normal.aged(25, 10).effective_priority(), 0);
        assert_eq!(normal.aged(u64::MAX, 10).effective_priority(), 0);
        assert_eq!(
            normal.aged(u64::MAX, 10).priority(),
            2,
            "the tracker level stays"
        );
        assert_eq!(normal.aged(1000, 0), normal, "a zero step ages nothing");
        assert!(normal.aged(20, 10) < r(false, 1, 7, 3));
    }

    #[test]
    fn aged_leaves_interactive_landing_holding_and_debt_ranks_alone() {
        let base = r(false, 2, 7, 3);
        for same in [
            r(true, 2, 7, 3),
            base.landing(),
            base.holding(),
            base.debt(),
        ] {
            assert_eq!(same.aged(1_000_000, 10), same);
        }
    }

    #[test]
    fn a_person_keeps_the_place_whatever_is_asked_of_the_rank() {
        let person = r(true, 3, 99, 9);
        assert!(person.interactive());
        assert_eq!(person.landing(), person);
        assert_eq!(person.holding(), person);
        assert_eq!(person.debt(), person);
        assert!(person < r(false, 0, 0, 0).landing());
        assert!(!r(false, 0, 0, 0).interactive());
    }
}
