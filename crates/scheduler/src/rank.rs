// SPDX-License-Identifier: GPL-3.0-or-later

/// The band of a debt payment: after every other pipeline band.
const DEBT_BAND: u8 = u8::MAX;

/// The band of a request that blocks a slot its own caller holds (#1149): after a landing,
/// ahead of all other pipeline work.
const HOLDING_BAND: u8 = 1;

/// The band of ordinary pipeline work.
const WORK_BAND: u8 = 2;

/// The work class of a request (#3121): the owner's order for runners is release, landing, test,
/// development, then maintenance. The class sorts ahead of the band and the tracker priority, so
/// an urgent request is first within its class and never across classes. The order itself is
/// configurable ([`ClassOrder`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// A release workflow.
    Release,
    /// A landing batch's verification.
    Landing,
    /// A test step, or a repay task.
    Test,
    /// An agent's `run_check` on its develop step.
    Develop,
    /// Coverage map, exit map, nightly and ledger work.
    Maintenance,
}

impl Class {
    /// Every class, in the default order.
    pub const ALL: [Class; 5] = [
        Class::Release,
        Class::Landing,
        Class::Test,
        Class::Develop,
        Class::Maintenance,
    ];

    /// The name the configuration and `mason resources` use.
    pub fn name(self) -> &'static str {
        match self {
            Class::Release => "release",
            Class::Landing => "landing",
            Class::Test => "test",
            Class::Develop => "develop",
            Class::Maintenance => "maintenance",
        }
    }

    /// The class a name stands for.
    pub fn parse(name: &str) -> Option<Class> {
        Class::ALL.into_iter().find(|c| c.name() == name)
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// The order of the classes, first goes first: `[order] classes`. Always holds each class once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClassOrder {
    /// `positions[class as usize]` is the class's place, 0 first.
    positions: [u8; 5],
}

impl Default for ClassOrder {
    fn default() -> ClassOrder {
        ClassOrder {
            positions: [0, 1, 2, 3, 4],
        }
    }
}

impl ClassOrder {
    /// The order of `names`; a class left out goes after the named ones in the default order.
    /// Errors on an unknown or repeated name.
    pub fn from_names<S: AsRef<str>>(names: &[S]) -> Result<ClassOrder, String> {
        let mut seq: Vec<Class> = vec![];
        for n in names {
            let n = n.as_ref();
            let c = Class::parse(n).ok_or_else(|| format!("unknown work class `{n}`"))?;
            if seq.contains(&c) {
                return Err(format!("work class `{n}` is listed twice"));
            }
            seq.push(c);
        }
        for c in Class::ALL {
            if !seq.contains(&c) {
                seq.push(c);
            }
        }
        let mut positions = [0u8; 5];
        for (i, c) in seq.iter().enumerate() {
            positions[c.index()] = i as u8;
        }
        Ok(ClassOrder { positions })
    }

    /// The classes, first first.
    pub fn classes(&self) -> Vec<Class> {
        let mut v = Class::ALL.to_vec();
        v.sort_by_key(|c| self.positions[c.index()]);
        v
    }

    fn position(&self, c: Class) -> u8 {
        self.positions[c.index()]
    }
}

/// The ordering rule, one for every pipeline queue (#1273), as a tuple:
///
/// ```text
/// (person at a terminal first, red fix first, class, band, tracker priority, effective start,
///  task id)
/// ```
///
/// A red-fix task's request ([`Rank::red_fix`]) sorts right after a person at a terminal and
/// ahead of every other pipeline request, landings and holding requests included: the project
/// is paused for the fix, so its work should not wait behind work the pause holds back. It
/// changes the order of the queue only; nothing running is stopped.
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
    /// `false` sorts first: the work of a red-fix task (see [`Rank::red_fix`]).
    not_red: bool,
    /// The place of the work class in the configured order (0 first). A request promoted to
    /// the holding rank sits at the landing class's place, except release and maintenance work.
    class_key: u8,
    /// 0 for a landing, 1 for a request that holds a slot while it waits, 2 for other work,
    /// the maximum for a debt.
    band: u8,
    /// Lower is more urgent (0 = urgent); 0 for a debt.
    priority_key: u8,
    /// 0 for work with no other host (its project has no GitHub route, or the suite is
    /// node-only), 1 for work that could also go to GitHub: a freed node slot goes to the first.
    host_key: u8,
    /// The task's effective start (a debt: when it was owed).
    start: u64,
    id: u64,
    // Inputs.
    steps: u32,
    priority: u8,
    landing: bool,
    debt: bool,
    holding: bool,
    class: Class,
    order: ClassOrder,
    /// Maintenance work owed its minimum runner sorts just after the landing class.
    guaranteed: bool,
    /// Work that has no host but a node.
    node_only: bool,
    /// A repay task's run (#3301): task work that pays a debt, counted in the debt budget.
    repay: bool,
    /// Task work placed in the debt band (a develop step's ad-hoc run, #1955): it orders like a
    /// debt but is not a debt payment ([`Rank::is_debt`]) and takes no `gha-debt` share (#3390).
    after_tests: bool,
    /// The request belongs to a task that fixes a red on the base.
    red: bool,
    /// A landing batch's own request, made before the batch lands: it may take the machine
    /// units kept for landing. It does not order anything.
    unlanded: bool,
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
            not_red: true,
            class_key: 0,
            band: WORK_BAND,
            priority_key: priority,
            host_key: 1,
            start: enqueued,
            id,
            steps: steps_remaining,
            priority,
            landing: false,
            debt: false,
            holding: false,
            class: Class::Test,
            order: ClassOrder::default(),
            guaranteed: false,
            node_only: false,
            repay: false,
            after_tests: false,
            red: false,
            unlanded: false,
        }
        .recompute()
    }

    fn recompute(mut self) -> Rank {
        self.not_red = !self.red || self.interactive();
        self.priority_key = self.priority;
        self.host_key = if self.node_only { 0 } else { 1 };
        let class = if self.landing {
            Class::Landing
        } else {
            self.class
        };
        self.class_key = self.order.position(class);
        if !self.interactive() && self.holding && !self.landing {
            // Holding promotion goes after a landing and ahead of the other classes; release
            // keeps its place and maintenance work is never promoted.
            if matches!(class, Class::Test | Class::Develop) {
                self.class_key = self.order.position(Class::Landing);
            }
        }
        if self.guaranteed && class == Class::Maintenance {
            self.class_key = self.order.position(Class::Landing);
        }
        self.band = if self.interactive() {
            WORK_BAND
        } else if self.landing {
            0
        } else if self.holding && class != Class::Maintenance {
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

    /// The same rank for task work that goes after test steps and landings, like a debt, but is
    /// no debt payment: [`Rank::is_debt`] stays false, so it takes no `gha-debt` share (#3390).
    pub fn after_tests(mut self) -> Rank {
        if !self.interactive() {
            self.debt = true;
            self.after_tests = true;
        }
        self.recompute()
    }

    /// The same rank for an agent's `run_check`. A check ranks in the develop class: after test
    /// steps, before maintenance.
    pub fn check(self) -> Rank {
        self.with_class(Class::Develop)
    }

    /// The same rank in another work class. A landing's rank stays a landing's.
    pub fn with_class(mut self, class: Class) -> Rank {
        self.class = class;
        self.recompute()
    }

    /// The same rank for maintenance work (coverage map, exit map, nightly, ledger): last class,
    /// and never promoted to the holding rank.
    pub fn maintenance(self) -> Rank {
        self.with_class(Class::Maintenance)
    }

    /// The same rank for a release workflow.
    pub fn release(self) -> Rank {
        self.with_class(Class::Release)
    }

    /// The same rank with the classes in `order`.
    pub fn with_order(mut self, order: ClassOrder) -> Rank {
        self.order = order;
        self.recompute()
    }

    /// The work class the rank orders by (a landing is [`Class::Landing`]).
    pub fn class(&self) -> Class {
        if self.landing {
            Class::Landing
        } else {
            self.class
        }
    }

    /// Is this maintenance work?
    pub fn is_maintenance(&self) -> bool {
        !self.interactive() && self.class() == Class::Maintenance
    }

    /// Maintenance work that is owed its minimum runner sorts just after the landing class for
    /// this plan. Other ranks are unchanged.
    pub fn guaranteed(mut self) -> Rank {
        if self.is_maintenance() {
            self.guaranteed = true;
        }
        self.recompute()
    }

    /// The same rank for work that has no host but a node (its project has no GitHub route, or
    /// the suite is node-only). Inside a band and priority it goes ahead of work that could also
    /// run on GitHub, whatever their start; the others keep their order among themselves.
    pub fn node_only(mut self) -> Rank {
        self.node_only = true;
        self.recompute()
    }

    /// Is this work that no host but a node can take?
    pub fn is_node_only(&self) -> bool {
        self.node_only
    }

    /// The same rank for a repay task's run (#3301): it keeps its place as task work and is
    /// counted in the debt budget ([`Rank::is_owed`]).
    pub fn repaying(mut self) -> Rank {
        if !self.interactive() {
            self.repay = true;
        }
        self
    }

    /// The same rank for the work of a red-fix task: ahead of every other pipeline request.
    /// An interactive caller still goes first, and a debt payment keeps its place.
    pub fn red_fix(mut self) -> Rank {
        if !self.interactive() && !self.debt {
            self.red = true;
        }
        self.recompute()
    }

    /// Is this the work of a red-fix task?
    pub fn is_red_fix(&self) -> bool {
        !self.interactive() && self.red
    }

    /// Is this a repay task's run?
    pub fn is_repay(&self) -> bool {
        !self.interactive() && self.repay
    }

    /// Is this work that pays a debt: a debt payment or a repay task's run?
    pub fn is_owed(&self) -> bool {
        self.is_debt() || self.is_repay()
    }

    /// Is this a debt payment's rank?
    pub fn is_debt(&self) -> bool {
        !self.interactive() && self.debt && !self.after_tests && !self.landing && !self.holding
    }

    /// The same rank for a request made while its caller holds a slot that cannot come free
    /// until the request is done (#1149, a check that came back from a node): it goes ahead of
    /// all other pipeline work, so it cannot wait behind other tasks' step starts. A landing
    /// and an interactive caller keep their place. It is not exempt from any gate.
    pub fn holding(mut self) -> Rank {
        if !self.interactive() && self.class != Class::Maintenance {
            self.holding = true;
        }
        self.recompute()
    }

    /// The same rank for a landing batch that has not landed yet. A run after a landing, a
    /// debt run and a full run may rank as a landing, but are not this.
    pub fn unlanded_batch(mut self) -> Rank {
        if !self.interactive() {
            self.unlanded = true;
        }
        self
    }

    /// Is this a landing batch's work from before it lands?
    pub fn is_unlanded_batch(&self) -> bool {
        !self.interactive() && self.unlanded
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
        if self.interactive()
            || self.landing
            || self.holding
            || self.debt
            || self.red
            || step_ms == 0
        {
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
    fn a_red_fix_request_sorts_before_a_landing_a_holding_request_and_other_work() {
        let work = r(false, 0, 1, 1);
        let landing = r(false, 0, 1, 2).landing();
        let holding = r(false, 0, 1, 3).holding();
        // Even the lowest priority, newest red fix goes first among pipeline work.
        let red = r(false, 3, 99, 99).red_fix();
        assert!(red < landing && red < holding && red < work);
        assert!(red.is_red_fix() && !work.is_red_fix());
        // A person at a terminal still goes first, and red fixes keep the rule among themselves.
        assert!(r(true, 3, 99, 98) < red);
        assert!(r(false, 0, 1, 5).red_fix() < r(false, 1, 1, 4).red_fix());
        // A red fix's landing is still ahead of a plain landing.
        assert!(r(false, 3, 9, 9).landing().red_fix() < landing);
    }

    #[test]
    fn the_order_without_a_red_fix_is_unchanged() {
        let work = r(false, 0, 1, 1);
        let landing = r(false, 0, 1, 2).landing();
        let holding = r(false, 1, 1, 3).holding();
        let debt = r(false, 0, 1, 4).debt();
        assert!(landing < holding && holding < work && work < debt);
        assert!(!work.is_red_fix() && !landing.is_red_fix() && !debt.is_red_fix());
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
        assert!(older.check() < younger.check() && older < younger);
        // A check is the develop class: it keeps the task's place among checks.
        assert_eq!(older.check().class(), Class::Develop);
        assert_eq!(older.check().with_class(Class::Test), older);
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
        assert_eq!(far.check().with_class(Class::Test), far);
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

    #[test]
    fn the_class_sorts_ahead_of_the_priority_and_follows_the_order() {
        let urgent_check = r(false, 0, 1, 1).check();
        let low_step = r(false, 3, 99, 2);
        assert!(low_step < urgent_check, "test goes before develop");
        assert!(r(false, 0, 1, 1).maintenance() > r(false, 3, 99, 2).check());
        assert!(r(false, 3, 9, 3).release() < r(false, 0, 1, 4).landing());
        let flipped = ClassOrder::from_names(&["develop"]).unwrap();
        assert!(urgent_check.with_order(flipped) < low_step.with_order(flipped));
        assert!(ClassOrder::from_names(&["x"]).is_err());
        assert!(ClassOrder::from_names(&["test", "test"]).is_err());
    }

    #[test]
    fn maintenance_is_not_promoted_and_a_guarantee_moves_it_after_landing() {
        let m = r(false, 3, 99, 1).maintenance();
        assert_eq!(m.holding(), m);
        assert_eq!(m.holding().class(), Class::Maintenance);
        assert!(m.guaranteed() < r(false, 0, 1, 2));
        assert!(m.guaranteed() > r(false, 0, 1, 2).landing());
        // The guarantee does not touch other classes.
        let t = r(false, 3, 99, 1);
        assert_eq!(t.guaranteed(), t);
    }
}
