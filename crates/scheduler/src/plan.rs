// SPDX-License-Identifier: GPL-3.0-or-later

use crate::explain::{Ahead, HeldBy, Wait, WaitCause};
use crate::rank::{Class, ClassOrder, Rank};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Sessions on a provider account. Named `llm:<account>`.
    Llm,
    /// `compile`, `test-suite`, ...: held by kernel file locks. `exclusive`
    /// (the whole machine) conflicts with every one of these.
    Machine,
    /// Simulators, phones, staging environments: leased, with heartbeats.
    Pool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
    pub units: u32,
    pub kind: Kind,
}

/// Everything a step needs. It is acquired as one set or not at all, which
/// rules out deadlock from holding one resource while waiting for another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    /// The whole machine: nothing else machine-class runs beside it.
    pub exclusive: bool,
    pub amounts: BTreeMap<String, u32>,
    /// Flexible runner units: the GitHub pool amounts above (`gha`, `gha-macos`) are a most,
    /// not a need. The request is granted `min(most, free)` of them, at least 1 and the same
    /// number of every pool, and while it waits it sets aside only 1 unit of each, so it never
    /// withholds units a later request could use. The other amounts are fixed.
    pub flex: bool,
    /// The fewest units of each runner pool a flexible request is worth being granted: a
    /// sharded run on fewer cannot finish inside its limit, so it waits for this many (and
    /// sets them aside while it waits) instead of holding a grant it cannot use. 0 or 1: any
    /// one unit. Never more than the request asks for or than a pool's limit.
    pub floor: u32,
    /// An exclusive request that needs a quiet machine (a measurement): no landing build is
    /// ever run beside it ([`World::exclusive_landing_wait`]).
    pub quiet: bool,
}

impl Needs {
    pub fn of(items: &[(&str, u32)]) -> Needs {
        Needs {
            exclusive: false,
            amounts: items
                .iter()
                .filter(|(_, n)| *n > 0)
                .map(|(r, n)| (r.to_string(), *n))
                .collect(),
            ..Default::default()
        }
    }

    /// `self`, not granted fewer than `floor` units of a runner pool (see [`Needs::floor`]).
    pub fn at_least(mut self, floor: u32) -> Needs {
        self.floor = floor;
        self
    }

    /// `self` with its runner pool amounts flexible (see [`Needs::flex`]).
    pub fn flexible(mut self) -> Needs {
        self.flex = self.amounts.keys().any(|k| is_gha_pool(k));
        self
    }

    /// The least a flexible request can be granted: [`Needs::floor`] units (at least one) of
    /// each runner pool it names.
    /// Any other request: itself.
    pub fn least(&self) -> Needs {
        let mut n = self.clone();
        if n.flex {
            for (r, a) in n.amounts.iter_mut() {
                if is_gha_pool(r) || r == GHA_WORK {
                    *a = self.floor.clamp(1, (*a).max(1));
                }
            }
        }
        n
    }

    pub fn exclusive() -> Needs {
        Needs {
            exclusive: true,
            amounts: BTreeMap::new(),
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.exclusive && self.amounts.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub rank: Rank,
    pub needs: Needs,
    /// How the owner sees it: `#88`, or a command line.
    pub label: String,
    pub since: u64,
    /// How long it is expected to hold what it asks for, at most (s385): known for a suite's
    /// build or run from its recorded times. `None`: unknown.
    pub expected_ms: Option<u64>,
    /// A converted request (s681): an agent's `--exclusive` turned into all `compile` units but
    /// one (#4973). It freezes `compile` like an exclusive request freezes the machine, with the same bound
    /// (`exclusive_max_wait`) and backfill, scoped to `compile`.
    pub drains_compile: bool,
    /// The owner's self-update build (s868): the CPU, stall, syspolicyd, thermal and pacing
    /// holds do not apply to it, except the hard heat ceiling ([`World::heat_ceiling`]).
    pub hold_exempt: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub id: u64,
    pub needs: Needs,
    pub label: String,
    pub since: u64,
    /// When it is expected to be done, from its request's `expected_ms`. `None`: unknown.
    pub expected_ms: Option<u64>,
    /// Granted to an interactive caller (a person's run): counted against the interactive share.
    pub interactive: bool,
    /// The work class of the request it was granted to (shown in `mason resources`).
    pub class: Class,
    /// Granted to debt work (a debt payment or a repay task's run): counted in the debt budget.
    pub owed: bool,
    /// Held by a landing batch that has not landed: it does not count against what other work
    /// may hold of a resource with units kept for landing.
    pub landing: bool,
}

/// How long work or a holder with neither an estimate nor a measured time is assumed to hold
/// what it has, when a waiting exclusive request asks what may still run (#5045). Assuming
/// "forever" stopped every other project for as long as the request waited. It is the default
/// `exclusive_max_wait_s`, so a guess delays the request by no more than its freeze already may.
pub const UNKNOWN_EXPECTED_MS: u64 = 600_000;

/// The last few measured hold times of each set of needs, by (exclusive, amounts).
pub type History = BTreeMap<(bool, BTreeMap<String, u32>), Vec<u64>>;

/// The longest of the measured holds of `n`: a guess that work "ends before" had better be long.
pub(crate) fn measured(history: &History, n: &Needs) -> Option<u64> {
    let times = history.get(&(n.exclusive, n.amounts.clone()))?;
    times.iter().max().copied()
}

/// How long a request is taken to hold what it asks for, against a machine drain.
#[derive(Clone, Copy)]
struct Span {
    ms: u64,
    /// The caller's own estimate. Without one the time is a guess, and a guess must end
    /// strictly before the drain: two guesses made in the same instant do not pass each other.
    estimated: bool,
}

impl Span {
    fn of(history: &History, n: &Needs, expected_ms: Option<u64>) -> Span {
        Span {
            ms: expected_ms
                .or_else(|| measured(history, n))
                .unwrap_or(UNKNOWN_EXPECTED_MS),
            estimated: expected_ms.is_some(),
        }
    }

    fn ends_by(self, now: u64, end: u64) -> bool {
        let done = now.saturating_add(self.ms);
        done < end || (self.estimated && done == end)
    }
}

/// What the plan is made against.
pub struct World<'a> {
    /// Becomes the `since` of whatever is granted in this plan.
    pub now: u64,
    /// Measured hold times, for work and holders that come with no estimate (#5045).
    pub history: &'a History,
    pub capacity: &'a BTreeMap<String, Capacity>,
    pub holders: &'a [Holder],
    /// Measured by the caller. With a floor, starting beside other work needs
    /// at least this much free. Load average is never consulted.
    pub free_memory_mb: Option<u64>,
    pub memory_floor_mb: Option<u64>,
    /// Measured by the caller: overall CPU use, and the level at or above which
    /// no further compile is started. `None` means no CPU gate.
    pub cpu: Option<CpuGate>,
    /// How far apart compiles start. `None` means they are not paced.
    pub compile_pace: Option<CompilePace>,
    /// Measured by the caller: free disk against its floor. `None` means no disk gate.
    pub disk: Option<DiskGate>,
    /// Measured by the caller: how slowly the build disk has been answering.
    /// `None` means no stall gate.
    pub stall: Option<StallGate>,
    /// Measured by the caller: how busy macOS's `syspolicyd` is checking new programs.
    /// `None` means no syspolicyd gate.
    pub policy: Option<PolicyGate>,
    /// Measured by the caller: how far the CPU's speed is limited for heat or power.
    /// `None` means no thermal gate.
    pub thermal: Option<ThermalGate>,
    /// A waiting exclusive request that has waited this long (same unit as `now`) gives up its
    /// freeze (s552): ordinary work may start again as long as it is done before the machine
    /// has drained. `None`: the freeze has no bound.
    pub exclusive_max_wait: Option<u64>,
    /// How long an exclusive request may keep a landing's work back (same unit as `now`). A
    /// waiting one that has waited this long no longer does, and one that has held the machine
    /// this long lets one short landing build run beside it, unless it asked for a quiet
    /// machine. `None`: neither. Landing work queued no later than an exclusive request, or
    /// queued when it could be granted, goes first whatever this says.
    pub exclusive_landing_wait: Option<u64>,
    /// A waiting non-flexible runner request (`gha`, `gha-macos`, `gha-debt` only) that does not
    /// fit sets its units aside for this long (same unit as `now`, #1960). After it, later
    /// requests that fit in what is free may pass it, in rank order; the waiter keeps its place
    /// and is granted as soon as enough is free. `None`: the reservation has no bound.
    pub pool_reserve_max: Option<u64>,
    /// Set while the die is over the hard ceiling: even a hold-exempt request waits.
    pub heat_ceiling: Option<HeatCeiling>,
    /// A waiting request's priority drops one level per this long waited (same unit as `now`,
    /// measured from its `since`). `None`: how long it has waited does not count.
    pub age_step: Option<u64>,
    /// The most percent of a machine resource's units interactive holders may take while a
    /// pipeline request waits for it (at least one unit). `None`: no cap.
    pub interactive_share_pct: Option<u32>,
    /// The order of the work classes (`[order] classes`).
    pub class_order: ClassOrder,
    /// Runner units that maintenance work is guaranteed while it waits (`[order]
    /// maintenance_min`): with fewer than this held by maintenance, a waiting maintenance runner
    /// request that needs no more than this sorts just after the landing class. 0: no guarantee.
    pub maintenance_min: u32,
    /// The share of the free runner units one flexible request may take while other runner
    /// requests wait, in percent (`[order] gha_task_share_pct`). `None`: an equal share, the
    /// free units divided by the runner requests still to be served. A pool nobody else waits
    /// for is never capped.
    pub gha_task_share_pct: Option<u32>,
    /// The share of each shared resource (percent of its units, at least one) that task work
    /// leaves to debt work while debt work waits for it (#3301, `[debts]` in `daemon.toml`).
    /// Task work waits when it would take more than the rest; with no debt work waiting nothing
    /// is held back, so an idle queue lets debts use every unit. `None`: no budget.
    pub debt_share_pct: Option<u32>,
    /// Units of a machine resource that only a landing batch may hold before it lands, by
    /// resource. Other work holds at most the rest. Below [`LANDING_KEEP_MIN_UNITS`] nothing is
    /// kept: a task's check runs two suites side by side, and at a limit of 2 the second could
    /// never have a unit of its own. An exclusive request is not held by it.
    pub landing_keep: &'a BTreeMap<String, u32>,
    /// Set while units are kept and no unlanded batch waits or holds anything.
    pub landing_idle: Option<LandingIdle>,
}

/// The build disk has stopped answering promptly. A stall shows up as *less* CPU
/// use (everything is blocked on the disk), so the CPU gate would let more
/// compiles in at the worst moment. Only a reason to wait while a compile is
/// running, so a stall that is not ours can never hold the queue for good.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StallGate {
    pub slow_ms: u64,
    pub max_ms: u64,
}

/// macOS's `syspolicyd` scans every new executable the first time it runs, signed or not, at
/// about 0.3 to 0.8 CPU s per 40 MB test binary. Each workspace build links about 180 of them,
/// and ten tasks building at once kept it at 7 cores until WindowServer's watchdog killed the
/// owner's session (2026-11-16). Like a stall, it is only a reason to wait while a compile is
/// running, so a busy syspolicyd that is not ours can never hold the queue for good.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicyGate {
    pub busy_pct: u32,
    pub max_pct: u32,
}

/// The die, in whole °C, over the hard ceiling that no request passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeatCeiling {
    pub die_c: u32,
    pub ceiling_c: u32,
}

/// Which thermal condition holds work, with what is needed to say when it lets go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThermalHold {
    /// Only the speed limit decides: it holds while `speed_pct` is under `min_pct`.
    #[default]
    Speed,
    /// The die, in whole °C, is at or over `max_c`.
    Die { c: u32, max_c: u32 },
    /// The SMC has power-limited the package for this long.
    PowerLimited { ms: u64 },
    /// The die is over the hard ceiling. Only a hold-exempt request waits with this.
    Ceiling(HeatCeiling),
}

/// The CPU is too hot for more work: held below full speed (`CPU_Speed_Limit` under 100), at its
/// die temperature limit, or power-limited. On the
/// owner's iMac Pro the SMC's power-limit storms came minutes before T2 watchdog resets
/// (2026-11-18 07:29 and 12:23), with only a third of the machine busy. Like a stall, it is only a
/// reason to wait while machine work is running, so a hot machine with nothing of ours on it
/// can never hold the queue for good; work already running is never revoked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThermalGate {
    /// The CPU speed limit in percent (100: not limited).
    pub speed_pct: u32,
    /// Below this, no further machine work starts. 0 turns the speed check off.
    pub min_pct: u32,
    /// A condition other than the speed that holds work (`Speed`: none).
    pub hold: ThermalHold,
}

impl ThermalGate {
    /// Whether this reading keeps further machine work from starting.
    pub fn holds(&self) -> bool {
        (self.min_pct > 0 && self.speed_pct < self.min_pct) || self.hold != ThermalHold::Speed
    }
}

/// The disk floor. Below it no `compile` and no LLM session is granted, even when nothing
/// else is running. Work already running is never revoked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskGate {
    pub free_mb: u64,
    pub floor_mb: u64,
}

/// The CPU gate on the `compile` resource. Checked only when a further compile
/// would start beside one already running (the first always starts); one that
/// has started is never revoked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuGate {
    pub busy_pct: u32,
    pub max_pct: u32,
}

/// Compiles start one at a time, with a gap between them. A CPU reading says
/// nothing about a compile that has only just started, so without the gap every
/// waiter would see the same idle machine and all of them would start at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompilePace {
    pub gap_ms: u64,
    pub last_start: Option<u64>,
}

/// The resource the CPU gate applies to.
pub const COMPILE: &str = "compile";

/// The pool every GitHub Actions job a remote run uses is leased from (#700). GitHub's free plan
/// runs 20 jobs at once per account, so MASON keeps to 16 and leaves the rest to workflows it
/// does not start.
pub const GHA: &str = "gha";

/// The pool of the macOS jobs among them: GitHub allows 5 at once, MASON takes 4. A macOS run
/// holds one unit of each pool.
pub const GHA_MACOS: &str = "gha-macos";

/// The pool of the runner units debt payments hold at most (`[remote_runs] debt_units`): a debt
/// asks for it beside its `gha` units, so debts together never hold more than its size.
pub const GHA_DEBT: &str = "gha-debt";

/// The pool of the runner units work other than a landing's holds at most
/// (`[remote_runs] landing_units`): such a request asks for it beside its `gha` units, and it is
/// smaller than `gha` by the units kept for landing, so the last of them are only ever granted
/// to a landing's runs.
pub const GHA_WORK: &str = "gha-work";

/// Whether `n` asks for runner units and nothing else (a debt's cap pool counts as one).
pub fn is_runner_request(n: &Needs) -> bool {
    !n.exclusive
        && !n.amounts.is_empty()
        && n.amounts
            .keys()
            .all(|k| is_gha_pool(k) || k == GHA_DEBT || k == GHA_WORK)
}

/// Whether `name` is one of the two GitHub runner pools.
pub fn is_gha_pool(name: &str) -> bool {
    name == GHA || name == GHA_MACOS
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// In the order they were granted.
    pub grants: Vec<u64>,
    /// For each flexible request granted, what it was actually given (its `amounts`, with the
    /// runner pools cut to what was free). Other grants get exactly what they asked for.
    pub flexed: BTreeMap<u64, BTreeMap<String, u32>>,
    pub waits: BTreeMap<u64, Wait>,
}

struct Usage {
    used: BTreeMap<String, u32>,
    exclusive: bool,
    machine_any: bool,
    any: bool,
}

impl Usage {
    fn new(capacity: &BTreeMap<String, Capacity>, holders: &[Holder]) -> Usage {
        let mut u = Usage {
            used: BTreeMap::new(),
            exclusive: false,
            machine_any: false,
            any: false,
        };
        for h in holders {
            u.add(capacity, &h.needs);
        }
        u
    }

    fn add(&mut self, capacity: &BTreeMap<String, Capacity>, n: &Needs) {
        self.any = true;
        if n.exclusive {
            self.exclusive = true;
            self.machine_any = true;
        }
        for (r, a) in &n.amounts {
            *self.used.entry(r.clone()).or_insert(0) += a;
            if kind_of(capacity, r) == Some(Kind::Machine) {
                self.machine_any = true;
            }
        }
    }
}

/// A request for the GitHub runner pools and nothing else: a remote run.
fn only_gha_pools(n: &Needs) -> bool {
    is_runner_request(n)
}

fn kind_of(capacity: &BTreeMap<String, Capacity>, r: &str) -> Option<Kind> {
    capacity.get(r).map(|c| c.kind)
}

fn uses_machine(capacity: &BTreeMap<String, Capacity>, n: &Needs) -> bool {
    n.exclusive
        || n.amounts
            .keys()
            .any(|r| kind_of(capacity, r) == Some(Kind::Machine))
}

/// What earlier, still-waiting requests need, for the passing rule.
///
/// Each waiter sets aside (reserves) the units it needs. A later request may use only what is
/// left after those, so it can never take what an earlier waiter is waiting for, and that waiter
/// is not starved. Until 2026-11-13 a waiter blocked every later request that named any of its
/// resources, however many units were free. Two waiters needing one `compile` and one
/// `test-suite` each, with every test-suite slot taken, held back 16 compile-only builds with
/// `compile` at 0 of 5 and the CPU 81% idle.
///
/// A waiter reserves only on the resources it is short of (s471): those where the holders and
/// earlier waiters leave too little for it, the `Full` or `Behind` one. Units of a resource that
/// would fit are not set aside, or N waiting for a full `test-suite` would set aside N `compile`
/// units with `compile` idle. To keep it from starving, the waiter first in line for its short
/// resources (no earlier waiter reserved any of it) also reserves its other units, so when the
/// short resource frees, the rest is there for it in the same pass. A waiter held for no resource
/// (the CPU, the disk, the machine) reserves everything it needs.
#[derive(Default)]
struct Blocked {
    reserved: BTreeMap<String, u32>,
    /// The part of `reserved` set aside by requests that cannot start before the machine has
    /// drained: the exclusive ones, and those that wait behind one for the drain. Work that is
    /// done by then delays none of them, so it is not held by it (#5045).
    after_drain: BTreeMap<String, u32>,
    /// An exclusive request waits: no machine-class job may pass it.
    machine_all: bool,
    /// Some machine-class request waits: an exclusive one may not pass it.
    machine_any: bool,
    /// When the first waiting exclusive request can start at the earliest: the latest
    /// expected end of the machine-class holders when it began to wait (s385), with an assumed
    /// time for those without one (#5045). Work expected to be done by then may pass it.
    /// `None`: no exclusive request waits.
    /// A holder that has run past its expected end counts as ending one more expected run from
    /// now, so the end never falls into the past and stops all backfill (s552).
    drain_end: Option<u64>,
    /// A converted all-`compile` request waits (s681): compile work may pass it only when done
    /// in time, as for `machine_all`, and it reserves no `compile` units for the passing rule.
    compile_drain: bool,
    /// As `drain_end`, from the `compile` holders only.
    compile_drain_end: Option<u64>,
}

impl Blocked {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        capacity: &BTreeMap<String, Capacity>,
        usage: &Usage,
        n: &Needs,
        holders: &[Holder],
        now: u64,
        thawed: Option<u64>,
        drains_compile: bool,
        history: &History,
        span: Span,
    ) {
        let short: Vec<&String> = n
            .amounts
            .iter()
            .filter(|(r, a)| {
                let reserved = self.reserved.get(*r).copied().unwrap_or(0);
                let used = usage.used.get(*r).copied().unwrap_or(0);
                let units = capacity.get(*r).map_or(0, |c| c.units);
                used + reserved + **a > units
            })
            .map(|(r, _)| r)
            .collect();
        let first = short
            .iter()
            .all(|r| self.reserved.get(*r).copied().unwrap_or(0) == 0);
        for (r, a) in &n.amounts {
            // A converted request holds compile by the drain rule, not by reserving it (s681).
            if drains_compile && r == COMPILE {
                continue;
            }
            if short.is_empty() || first || short.contains(&r) {
                *self.reserved.entry(r.clone()).or_insert(0) += a;
                let behind_drain = self.machine_all
                    && uses_machine(capacity, n)
                    && !self.done_before_drain(n, now, span);
                if n.exclusive || behind_drain {
                    *self.after_drain.entry(r.clone()).or_insert(0) += a;
                }
            }
        }
        if n.exclusive && !self.machine_all {
            self.machine_all = true;
            self.drain_end = drain_end(capacity, holders, now, thawed, Some(history));
        }
        if drains_compile && !self.compile_drain {
            self.compile_drain = true;
            self.compile_drain_end = drain_end(capacity, holders, now, thawed, None);
        }
        if uses_machine(capacity, n) {
            self.machine_any = true;
        }
    }

    /// A waiting exclusive request holds `n` back: it uses the machine and cannot be done
    /// before the machine has drained.
    fn held_by_exclusive(
        &self,
        capacity: &BTreeMap<String, Capacity>,
        n: &Needs,
        now: u64,
        expected_ms: Option<u64>,
        span: Span,
        drains_compile: bool,
    ) -> bool {
        let done_in_time = self.done_before_drain(n, now, span);
        (self.machine_all && !n.exclusive && uses_machine(capacity, n) && !done_in_time)
            || self.held_by_compile_drain(n, now, expected_ms, drains_compile)
    }

    /// Backfill (s385): work that will be done before the machine has drained for the
    /// waiting exclusive request delays nothing, so it may run in the meantime.
    fn done_before_drain(&self, n: &Needs, now: u64, span: Span) -> bool {
        !n.exclusive && self.drain_end.is_some_and(|end| span.ends_by(now, end))
    }

    /// A waiting converted request holds `n` back: it needs `compile` and cannot be done
    /// before the `compile` holders have drained (s681).
    fn held_by_compile_drain(
        &self,
        n: &Needs,
        now: u64,
        expected_ms: Option<u64>,
        drains_compile: bool,
    ) -> bool {
        let done_in_time = matches!(
            (self.compile_drain_end, expected_ms),
            (Some(end), Some(e)) if now.saturating_add(e) <= end
        );
        self.compile_drain
            && !drains_compile
            && !n.exclusive
            && n.amounts.contains_key(COMPILE)
            && !done_in_time
    }

    /// The first resource of `n` that does not fit once earlier waiters' reservations are set
    /// aside, if any (or the machine, for the exclusive rules).
    #[allow(clippy::too_many_arguments)]
    fn touches(
        &self,
        capacity: &BTreeMap<String, Capacity>,
        usage: &Usage,
        n: &Needs,
        now: u64,
        expected_ms: Option<u64>,
        span: Span,
        drains_compile: bool,
        beside: bool,
    ) -> Option<Touch> {
        let done_in_time = self.done_before_drain(n, now, span);
        let short = n.amounts.iter().find(|(r, a)| {
            // A build beside the whole-machine run takes what no earlier waiter can: none of
            // them may start beside it.
            if beside && kind_of(capacity, r) == Some(Kind::Machine) {
                return false;
            }
            let mut reserved = self.reserved.get(*r).copied().unwrap_or(0);
            if done_in_time {
                let after = self.after_drain.get(*r).copied().unwrap_or(0);
                reserved = reserved.saturating_sub(after);
            }
            if reserved == 0 {
                return false;
            }
            let used = usage.used.get(*r).copied().unwrap_or(0);
            let units = capacity.get(*r).map_or(0, |c| c.units);
            used + reserved + **a > units
        });
        if let Some((r, _)) = short {
            return Some(Touch::Name(r.clone()));
        }
        if (self.machine_all && uses_machine(capacity, n) && !done_in_time && !beside)
            || (n.exclusive && self.machine_any)
        {
            return Some(Touch::Machine);
        }
        if self.held_by_compile_drain(n, now, expected_ms, drains_compile) {
            return Some(Touch::Name(COMPILE.to_string()));
        }
        None
    }
}

/// When the holders are expected to be done, the latest of them (s385).
///
/// With `history`, the machine's drain: every machine-class holder counts, and one with no
/// estimate is taken to hold as long as its needs were measured to, or [`UNKNOWN_EXPECTED_MS`]
/// (#5045). Without, the `compile` drain of a converted request: `compile` holders only, and
/// `None` when any of them has no estimate.
///
/// A holder past its expected end is not done "in the past": it is taken to need one more
/// expected run from `now` (s552). Before that, `drain_end` slid behind `now` once the holders
/// overran, which is the usual case for test runs of 20 to 90 min, and nothing could ever pass
/// the waiting exclusive request again. With `thawed` (the request has given up its freeze), a
/// holder with no estimate is taken to end at least that long from `now`.
fn drain_end(
    capacity: &BTreeMap<String, Capacity>,
    holders: &[Holder],
    now: u64,
    thawed: Option<u64>,
    history: Option<&History>,
) -> Option<u64> {
    let mut end = 0u64;
    let counts = |h: &Holder| match history {
        Some(_) => uses_machine(capacity, &h.needs),
        None => h.needs.amounts.contains_key(COMPILE),
    };
    let due = |since: u64, e: u64| {
        let due = since.saturating_add(e);
        if due < now {
            now.saturating_add(e)
        } else {
            due
        }
    };
    for h in holders.iter().filter(|h| counts(h)) {
        let bounded = thawed.map(|m| now.saturating_add(m));
        let e = match (h.expected_ms, history) {
            (Some(e), _) => due(h.since, e),
            (None, Some(history)) => {
                let guess = Span::of(history, &h.needs, None).ms;
                due(h.since, guess).max(bounded.unwrap_or(0))
            }
            (None, None) => bounded?,
        };
        end = end.max(e);
    }
    Some(end)
}

enum Touch {
    Name(String),
    Machine,
}

enum Fit {
    Yes,
    Never(WaitCause),
    Full(WaitCause),
}

/// How a flexible grant is cut while other runner requests wait: `waiting` runner requests
/// (this one included) are still to be served, and `pct` is the configured share.
#[derive(Clone, Copy)]
struct Share {
    waiting: u32,
    pct: Option<u32>,
}

impl Share {
    /// The most of `free` units one flexible request takes: all of them when nobody else waits,
    /// else `free / waiting` (or `pct` percent of `free`), at least one.
    fn cap(self, free: u32) -> u32 {
        if self.waiting <= 1 {
            return free;
        }
        match self.pct {
            Some(p) => (free.saturating_mul(p.min(100)) / 100).max(1),
            None => (free / self.waiting).max(1),
        }
    }
}

/// The smallest limit of a resource at which units of it are kept for landing.
pub const LANDING_KEEP_MIN_UNITS: u32 = 3;

/// How long the units kept for landing have had no batch to take them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LandingIdle {
    /// When an unlanded batch last waited or held anything (ms), or the first pass if none has.
    pub since: u64,
    /// How long after `since` the units are given to other work (`None`: never).
    pub release_after_ms: Option<u64>,
}

/// The units of `res` kept for landing at its limit now.
fn kept_units(world: &World, res: &str) -> u32 {
    match world.capacity.get(res) {
        Some(c) if c.units >= LANDING_KEEP_MIN_UNITS => {
            world.landing_keep.get(res).copied().unwrap_or(0)
        }
        _ => 0,
    }
}

/// The wait of work that is not an unlanded batch's, when only the units kept for landing are
/// left for it on some resource. A resource that is full anyway is left to the ordinary wait.
fn kept_for_landing(
    world: &World,
    holders: &[Holder],
    usage: &Usage,
    needs: &Needs,
) -> Option<WaitCause> {
    world.landing_keep.keys().find_map(|res| {
        let want = *needs.amounts.get(res)?;
        let cap = world.capacity.get(res)?.units;
        let keep = kept_units(world, res);
        if keep == 0 {
            return None;
        }
        let limit = cap.saturating_sub(keep).max(1);
        let held: u32 = holders
            .iter()
            .filter(|h| !h.landing)
            .filter_map(|h| h.needs.amounts.get(res))
            .sum();
        let used = usage.used.get(res).copied().unwrap_or(0);
        // A request for more than the rest is granted once no other such work holds any.
        (held + want.min(limit) > limit && used + want <= cap).then(|| WaitCause::KeptForLanding {
            resource: res.clone(),
            held,
            limit,
            idle: world.landing_idle,
        })
    })
}

/// The debt budget for one request of task work: cut a flexible request to what task work may
/// still take, or name the wait when it may take none of what it needs. `needs` is the request's
/// needs as they would be granted. Only a shared resource of two units or more is shared out, and
/// only while debt work waits for it; debt work holding its reserved units counts them off.
#[allow(clippy::too_many_arguments)]
fn debt_budget(
    world: &World,
    holders: &[Holder],
    waiting: &[Request],
    granted: &[u64],
    usage: &Usage,
    needs: &mut Needs,
    pct: u32,
    unlanded: bool,
) -> Option<WaitCause> {
    if needs.exclusive {
        return None;
    }
    let names: Vec<String> = needs.amounts.keys().cloned().collect();
    for res in names {
        let Some(cap) = world.capacity.get(&res) else {
            continue;
        };
        let shared = cap.kind == Kind::Machine || is_gha_pool(&res) || res == GHA_WORK;
        if !shared || cap.units < 2 || res == GHA_DEBT {
            continue;
        }
        // The unit kept for landing is not debt work's either: a batch that holds none of the
        // resource takes it whatever debt work waits, or nobody could.
        let claims_kept = unlanded
            && kept_units(world, &res) > 0
            && !holders
                .iter()
                .any(|h| h.landing && h.needs.amounts.contains_key(&res));
        if claims_kept {
            continue;
        }
        let owed_waits = waiting.iter().any(|o| {
            o.rank.is_owed()
                && !granted.contains(&o.id)
                && o.needs.amounts.contains_key(&res)
                // A waiter that needs more of a pool than its limit can never start: it keeps
                // nothing back (#3390).
                && !matches!(fit(world.capacity, usage, &o.needs, false), Fit::Never(_))
                && blocked_only_on(world.capacity, usage, &o.needs, &res)
        });
        if !owed_waits {
            continue;
        }
        let held_by = |owed: bool| -> u32 {
            holders
                .iter()
                .filter(|h| h.owed == owed)
                .filter_map(|h| h.needs.amounts.get(&res))
                .sum()
        };
        let (owed_held, task_held) = (held_by(true), held_by(false));
        let reserve = (u64::from(cap.units) * u64::from(pct.min(100))).div_ceil(100) as u32;
        let reserve = reserve.clamp(1, cap.units - 1);
        let allowed = cap.units - reserve.saturating_sub(owed_held);
        let want = needs.amounts.get(&res).copied().unwrap_or(0);
        if task_held + want <= allowed {
            continue;
        }
        let room = allowed.saturating_sub(task_held);
        if needs.flex && room >= needs.floor.max(1) && (is_gha_pool(&res) || res == GHA_WORK) {
            needs.amounts.insert(res, room);
            continue;
        }
        return Some(WaitCause::DebtShare {
            resource: res,
            held: owed_held,
            limit: reserve,
        });
    }
    None
}

/// What a request is granted if it fits now: itself, or for a flexible one its runner pool
/// amounts cut to the fewest units free in any of its pools once earlier waiters' reservations
/// are set aside (never below its floor or 1, never above what it asked). Fewer free than the
/// floor: the floor, which then does not fit, so the request waits.
fn flexed(
    capacity: &BTreeMap<String, Capacity>,
    usage: &Usage,
    blocked: &Blocked,
    n: &Needs,
    share: Share,
) -> Needs {
    let mut out = n.clone();
    if !n.flex {
        return out;
    }
    let free_all = n
        .amounts
        .iter()
        .filter(|(r, _)| is_gha_pool(r) || *r == GHA_WORK)
        .map(|(r, a)| {
            let units = capacity.get(r).map_or(0, |c| c.units);
            let held = usage.used.get(r).copied().unwrap_or(0)
                + blocked.reserved.get(r).copied().unwrap_or(0);
            units.saturating_sub(held).min(*a)
        })
        .min()
        .unwrap_or(1)
        .max(1);
    // A floor above a pool's limit could never be granted: the limit is what there is.
    let limit = n
        .amounts
        .keys()
        .filter(|r| is_gha_pool(r) || *r == GHA_WORK)
        .filter_map(|r| capacity.get(r).map(|c| c.units))
        .min()
        .unwrap_or(1);
    let floor = n.floor.min(limit).max(1);
    let free = free_all.min(share.cap(free_all)).max(floor);
    for (r, a) in out.amounts.iter_mut() {
        if is_gha_pool(r) || r == GHA_WORK {
            *a = (*a).min(free);
        }
    }
    out
}

/// True when `n` could be granted but for `res`: no amount exceeds its resource, every other
/// resource has room, and `res` does not. A debt request blocked elsewhere cannot take the
/// reserved units of `res`, so they are not kept for it.
fn blocked_only_on(
    capacity: &BTreeMap<String, Capacity>,
    usage: &Usage,
    n: &Needs,
    res: &str,
) -> bool {
    if n.exclusive {
        return false;
    }
    n.amounts.iter().all(|(r, a)| {
        let Some(c) = capacity.get(r) else {
            return false;
        };
        let used = usage.used.get(r).copied().unwrap_or(0);
        if r == res {
            true
        } else {
            *a <= c.units && used + a <= c.units
        }
    })
}

/// Whether `r` is a short landing build (the folded-tree build, lint): a landing's request
/// that uses `compile` and no other resource of this machine.
fn is_landing_build(capacity: &BTreeMap<String, Capacity>, r: &Request, n: &Needs) -> bool {
    r.rank.is_landing()
        && !n.exclusive
        && n.amounts.contains_key(COMPILE)
        && n.amounts
            .keys()
            .all(|k| k == COMPILE || kind_of(capacity, k) != Some(Kind::Machine))
}

/// Whether `r` may run beside the whole-machine run that holds the machine: it is a short
/// landing build, every exclusive holder has had the machine for the bound and did not ask for
/// a quiet one, and no other build is beside it already.
fn runs_beside(world: &World, holders: &[Holder], r: &Request, n: &Needs) -> bool {
    let Some(bound) = world.exclusive_landing_wait else {
        return false;
    };
    let (exclusive, others): (Vec<&Holder>, Vec<&Holder>) =
        holders.iter().partition(|h| h.needs.exclusive);
    is_landing_build(world.capacity, r, n)
        && !exclusive.is_empty()
        && exclusive
            .iter()
            .all(|h| !h.needs.quiet && world.now.saturating_sub(h.since) >= bound)
        && !others
            .iter()
            .any(|h| uses_machine(world.capacity, &h.needs))
}

/// Landing work goes ahead of an exclusive request that ranks before it when it was queued no
/// later than that request, when the request has waited past the bound, or when the request
/// could be granted now (#5011). Otherwise the request keeps its place, and drains the machine.
fn landing_first(world: &World, usage: &Usage, order: &mut [&Request]) {
    for i in 1..order.len() {
        let l = order[i];
        if !l.rank.is_landing() || l.needs.exclusive || !uses_machine(world.capacity, &l.needs) {
            continue;
        }
        let passes = |e: &&Request| {
            e.needs.exclusive
                && (l.since <= e.since
                    || world
                        .exclusive_landing_wait
                        .is_some_and(|m| world.now.saturating_sub(e.since) >= m)
                    || matches!(fit(world.capacity, usage, &e.needs, false), Fit::Yes))
        };
        if let Some(j) = order[..i].iter().position(passes) {
            order[j..=i].rotate_right(1);
        }
    }
}

fn fit(capacity: &BTreeMap<String, Capacity>, usage: &Usage, n: &Needs, beside: bool) -> Fit {
    for (r, a) in &n.amounts {
        match capacity.get(r) {
            None => {
                return Fit::Never(WaitCause::Unknown {
                    resource: r.clone(),
                })
            }
            Some(c) if *a > c.units => {
                return Fit::Never(WaitCause::TooBig {
                    resource: r.clone(),
                    need: *a,
                    limit: c.units,
                })
            }
            _ => {}
        }
    }
    for (r, a) in &n.amounts {
        // Beside the whole-machine run nothing else of this machine is held (`runs_beside`), so
        // what is in use is that run's, which does not keep the landing build out (#5045).
        if beside && capacity[r].kind == Kind::Machine {
            continue;
        }
        let used = usage.used.get(r).copied().unwrap_or(0);
        if used + a > capacity[r].units {
            return Fit::Full(WaitCause::Full {
                resource: r.clone(),
            });
        }
    }
    if n.exclusive && usage.machine_any {
        return Fit::Full(WaitCause::Exclusive);
    }
    if !n.exclusive && usage.exclusive && uses_machine(capacity, n) && !beside {
        return Fit::Full(WaitCause::Exclusive);
    }
    Fit::Yes
}

/// Decide who is granted now. Requests are taken in rank order. One is granted
/// when its whole set fits in what is left after the units earlier waiters need
/// are set aside; that is the passing rule, "a compile can pass a waiting test
/// suite, and may use a free compile slot a waiter does not need, but nothing
/// passes a waiting exclusive job". Whoever is not granted gets a [`Wait`].
pub fn plan(world: &World, waiting: &[Request]) -> Plan {
    let capacity = world.capacity;
    // One rule for every queue (#1273): the rank alone orders requests.
    // Aging (when set) lowers the priority of ordinary work by one level per `age_step` waited.
    let maintenance_held: u32 = world
        .holders
        .iter()
        .filter(|h| h.class == Class::Maintenance && is_runner_request(&h.needs))
        .map(|h| h.needs.amounts.get(GHA).copied().unwrap_or(0))
        .sum();
    let owed = |r: &Request| {
        r.rank.is_maintenance()
            && world.maintenance_min > 0
            && maintenance_held < world.maintenance_min
            && is_runner_request(&r.needs)
            && r.needs.least().amounts.get(GHA).copied().unwrap_or(0) <= world.maintenance_min
    };
    let rank_of = |r: &Request| {
        let rank = r.rank.with_order(world.class_order);
        let rank = if owed(r) { rank.guaranteed() } else { rank };
        match world.age_step {
            Some(step) => rank.aged(world.now.saturating_sub(r.since), step),
            None => rank,
        }
    };
    let mut order: Vec<&Request> = waiting.iter().collect();
    order.sort_by_key(|r| (rank_of(r), r.id));
    let mut usage = Usage::new(capacity, world.holders);
    landing_first(world, &usage, &mut order);
    let mut blocked = Blocked::default();
    let mut out = Plan::default();
    let mut ahead: Vec<(&Request, WaitCause)> = vec![];
    // Holders as the plan goes: those granted earlier in it count as held.
    let mut holders: Vec<Holder> = world.holders.to_vec();
    let mut last_compile_start = world.compile_pace.and_then(|p| p.last_start);
    // Waiting runner requests whose reservation has lapsed (#1960), with what they need, and how
    // many requests were granted past each.
    let mut lapsed: Vec<(u64, BTreeMap<String, u32>)> = vec![];
    let mut passed: BTreeMap<u64, u32> = BTreeMap::new();
    // The runner pools that a lapsed request which is not a debt's waits for. Debts are ranked
    // behind every other request, so a debt reaches them last: it never passes such a request,
    // whatever the bound says. A debt is owed work, and waiting checks and test steps are not.
    let mut lapsed_for_work: Vec<String> = vec![];

    // Runner requests not yet considered, this one included: a flexible grant is cut to its
    // share of what is free while others still wait behind it.
    let mut runners_left = order.iter().filter(|r| is_runner_request(&r.needs)).count() as u32;
    for r in order {
        // A flexible request is taken at what is free for it now (at least its one unit), and
        // at its share of that while other runner requests wait.
        let share = Share {
            waiting: runners_left,
            pct: world.gha_task_share_pct,
        };
        if is_runner_request(&r.needs) {
            runners_left = runners_left.saturating_sub(1);
        }
        let needs = flexed(capacity, &usage, &blocked, &r.needs, share);
        // The debt budget: task work leaves debt work its reserved share while debt work waits.
        let mut needs = needs;
        let debt_held = match world.debt_share_pct {
            Some(pct) if !r.rank.is_owed() => debt_budget(
                world,
                &holders,
                waiting,
                &out.grants,
                &usage,
                &mut needs,
                pct,
                r.rank.is_unlanded_batch(),
            ),
            _ => None,
        };
        let compiles = needs.amounts.contains_key(COMPILE);
        let beside = runs_beside(world, &holders, r, &needs);
        let span = Span::of(world.history, &needs, r.expected_ms);
        let touch = blocked.touches(
            capacity,
            &usage,
            &needs,
            world.now,
            r.expected_ms,
            span,
            r.drains_compile,
            beside,
        );
        let fitted = fit(capacity, &usage, &needs, beside);
        let low_memory = match (world.free_memory_mb, world.memory_floor_mb) {
            // A remote run uses none of this machine, so memory here does not hold it (#700).
            (Some(free), Some(floor)) if usage.any && free < floor && !only_gha_pools(&needs) => {
                Some((free, floor))
            }
            _ => None,
        };
        let compile_running = usage.used.get(COMPILE).is_some_and(|n| *n > 0);
        // Only a further compile waits for the CPU or the pacing: the first always
        // starts. CPU use is the whole machine's, so other work (another pipeline's builds, an
        // editor indexing) would otherwise hold every compile back with none of
        // ours running, which is the queue waiting on an idle `compile`.
        // A landing is not held by the CPU or the pacing either: its verification
        // unblocks every task in the batch. The disk, memory and the count still hold it.
        let gated = compiles && !r.rank.is_landing();
        let exempt = r.hold_exempt;
        let hot = match world.cpu {
            Some(g) if !exempt && gated && compile_running && g.busy_pct >= g.max_pct => Some(g),
            _ => None,
        };
        let stalled = match world.stall {
            Some(g) if !exempt && compiles && compile_running && g.slow_ms >= g.max_ms => Some(g),
            _ => None,
        };
        let checking = match world.policy {
            Some(g)
                if !exempt
                    && compiles
                    && compile_running
                    && g.max_pct > 0
                    && g.busy_pct >= g.max_pct =>
            {
                Some(g)
            }
            _ => None,
        };
        let throttled = match world.thermal {
            _ if exempt => world.heat_ceiling.map(|c| ThermalGate {
                speed_pct: world.thermal.map_or(100, |g| g.speed_pct),
                min_pct: world.thermal.map_or(0, |g| g.min_pct),
                hold: ThermalHold::Ceiling(c),
            }),
            Some(g) if g.holds() && usage.machine_any && uses_machine(capacity, &needs) => Some(g),
            _ => None,
        };
        // The pacing lets a started compile show in the CPU reading; with none running
        // there is nothing to wait for.
        let settling = world
            .compile_pace
            .filter(|_| gated && compile_running && !exempt)
            .and_then(|p| Some(last_compile_start? + p.gap_ms))
            .filter(|until| world.now < *until);
        let low_disk = match world.disk {
            Some(g)
                if g.free_mb < g.floor_mb
                    && needs
                        .amounts
                        .keys()
                        .any(|n| n == COMPILE || kind_of(capacity, n) == Some(Kind::Llm)) =>
            {
                Some(g)
            }
            _ => None,
        };
        // An interactive caller over its share of a resource while pipeline work waits for it
        // is queued, never refused. It sets nothing aside, so it holds no one up.
        let over_share = world
            .interactive_share_pct
            .filter(|_| r.rank.interactive() && !needs.exclusive)
            .and_then(|pct| {
                needs.amounts.iter().find_map(|(res, a)| {
                    let cap = capacity.get(res).filter(|c| c.kind == Kind::Machine)?;
                    let limit = (u64::from(cap.units) * u64::from(pct) / 100).max(1) as u32;
                    let held: u32 = holders
                        .iter()
                        .filter(|h| h.interactive)
                        .filter_map(|h| h.needs.amounts.get(res))
                        .sum();
                    let pipeline_waits = waiting
                        .iter()
                        .any(|o| !o.rank.interactive() && o.needs.amounts.contains_key(res));
                    (pipeline_waits && held + a > limit).then(|| WaitCause::InteractiveShare {
                        resource: res.clone(),
                        held,
                        limit,
                    })
                })
            });
        let kept = (!r.rank.is_unlanded_batch() && !needs.exclusive)
            .then(|| kept_for_landing(world, &holders, &usage, &needs))
            .flatten();
        let cause = match (&fitted, &touch, low_memory) {
            // It sets nothing aside, so the units kept for landing are not reserved by it.
            (Fit::Yes | Fit::Full(_), _, _) if kept.is_some() => kept.clone(),
            (Fit::Yes, _, _) if over_share.is_some() => over_share.clone(),
            (Fit::Yes, _, _) if debt_held.is_some() => debt_held.clone(),
            (Fit::Never(c), _, _) | (Fit::Full(c), _, _) => Some(c.clone()),
            // Every request the disk gate holds says so, not only the first in line: the
            // ones behind it are held by the disk too. Who is granted does not change.
            (Fit::Yes, _, _) if low_disk.is_some() => {
                let g = low_disk.expect("checked");
                Some(WaitCause::Disk {
                    free_mb: g.free_mb,
                    floor_mb: g.floor_mb,
                })
            }
            (Fit::Yes, Some(Touch::Name(n)), _) => Some(WaitCause::Behind {
                resource: n.clone(),
            }),
            (Fit::Yes, Some(Touch::Machine), _) => Some(WaitCause::Exclusive),
            (Fit::Yes, None, _) if hot.is_some() => {
                let g = hot.expect("checked");
                Some(WaitCause::Cpu {
                    busy_pct: g.busy_pct,
                    max_pct: g.max_pct,
                })
            }
            (Fit::Yes, None, _) if stalled.is_some() => {
                let g = stalled.expect("checked");
                Some(WaitCause::DiskStall {
                    slow_ms: g.slow_ms,
                    max_ms: g.max_ms,
                })
            }
            (Fit::Yes, None, _) if checking.is_some() => {
                let g = checking.expect("checked");
                Some(WaitCause::Policy {
                    busy_pct: g.busy_pct,
                    max_pct: g.max_pct,
                })
            }
            (Fit::Yes, None, _) if throttled.is_some() => {
                let g = throttled.expect("checked");
                Some(WaitCause::Thermal {
                    speed_pct: g.speed_pct,
                    min_pct: g.min_pct,
                    hold: g.hold,
                })
            }
            (Fit::Yes, None, _) if settling.is_some() => Some(WaitCause::Settling {
                until: settling.expect("checked"),
            }),
            (Fit::Yes, None, Some((free_mb, floor_mb))) => {
                Some(WaitCause::Memory { free_mb, floor_mb })
            }
            (Fit::Yes, None, None) => None,
        };
        // A debt's runner request waits behind a waiting request of work that has let its
        // reservation lapse, for the pool they both ask for.
        let cause = cause.or_else(|| {
            if !r.rank.is_debt() || !is_runner_request(&r.needs) {
                return None;
            }
            needs
                .amounts
                .keys()
                .find(|k| lapsed_for_work.contains(k))
                .map(|k| WaitCause::Behind {
                    resource: k.clone(),
                })
        });
        match cause {
            None => {
                usage.add(capacity, &needs);
                if r.needs.flex {
                    out.flexed.insert(r.id, needs.amounts.clone());
                }
                holders.push(Holder {
                    id: r.id,
                    needs: needs.clone(),
                    label: r.label.clone(),
                    since: world.now,
                    expected_ms: r.expected_ms,
                    interactive: r.rank.interactive(),
                    class: r.rank.class(),
                    owed: r.rank.is_owed(),
                    landing: r.rank.is_unlanded_batch(),
                });
                out.grants.push(r.id);
                for (id, amounts) in &lapsed {
                    if needs.amounts.keys().any(|k| amounts.contains_key(k)) {
                        *passed.entry(*id).or_insert(0) += 1;
                    }
                }
                if compiles {
                    last_compile_start = Some(world.now);
                }
            }
            Some(cause) => {
                // Held by the passing rule, not by a full resource, a gate or its size: it has
                // a request it may not pass. A waiting exclusive request is the root of it
                // even for a compile that is also behind other compiles.
                let touched = matches!(fitted, Fit::Yes)
                    && touch.is_some()
                    && matches!(cause, WaitCause::Behind { .. } | WaitCause::Exclusive);
                let by_exclusive = touched
                    && blocked.held_by_exclusive(
                        capacity,
                        &r.needs,
                        world.now,
                        r.expected_ms,
                        span,
                        r.drains_compile,
                    );
                let mut wait = build_wait(
                    capacity,
                    &holders,
                    &ahead,
                    cause.clone(),
                    touched,
                    by_exclusive,
                );
                if by_exclusive && blocked.machine_all {
                    wait.drains_at = blocked.drain_end;
                }
                // An exclusive request past its bound gives up the freeze and says so.
                let thaw = match world.exclusive_max_wait {
                    Some(m)
                        if (r.needs.exclusive || r.drains_compile)
                            && !matches!(fitted, Fit::Never(_)) =>
                    {
                        let waited = world.now.saturating_sub(r.since);
                        (waited >= m).then_some(m)
                    }
                    _ => None,
                };
                let first_of_kind = if r.needs.exclusive {
                    !blocked.machine_all
                } else {
                    !blocked.compile_drain
                };
                if thaw.is_some() && first_of_kind {
                    wait.thawed_ms = Some(world.now.saturating_sub(r.since));
                    wait.thawed_compile = !r.needs.exclusive;
                }
                // A runner request that has set its units aside past the bound stops doing so (#1960).
                // It alternates (#2109): reserving for one bound, lapsed for the next, reserving
                // again after that, so a stream of smaller requests cannot starve it.
                let waited = world.now.saturating_sub(r.since);
                let periods = match world.pool_reserve_max {
                    Some(m) if m > 0 => Some(waited / m),
                    _ => None,
                };
                // A flexible request with a floor sets units aside like a fixed one, so
                // its reservation lapses like one.
                let runner_wait = matches!(fitted, Fit::Full(_))
                    && is_runner_request(&r.needs)
                    && (!r.needs.flex || r.needs.floor > 1);
                let reserve_lapsed = runner_wait && periods.is_some_and(|p| p % 2 == 1);
                if runner_wait && periods.is_some_and(|p| p >= 2 && p % 2 == 0) {
                    wait.reserve_again_ms = Some(waited);
                }
                if reserve_lapsed {
                    wait.reserve_lapsed_ms = Some(world.now.saturating_sub(r.since));
                    lapsed.push((r.id, r.needs.amounts.clone()));
                    if !r.rank.is_debt() {
                        lapsed_for_work.extend(r.needs.amounts.keys().cloned());
                    }
                }
                let aged = rank_of(r).effective_priority();
                if world.age_step.is_some() && !r.rank.interactive() && aged < r.rank.priority() {
                    wait.aged = Some((r.rank.priority(), aged, world.age_step.unwrap_or(0)));
                }
                out.waits.insert(r.id, wait);
                // A request that can never fit must not hold up the others.
                let share_wait = matches!(
                    cause,
                    WaitCause::InteractiveShare { .. }
                        | WaitCause::DebtShare { .. }
                        | WaitCause::KeptForLanding { .. }
                );
                if !matches!(fitted, Fit::Never(_)) && !reserve_lapsed && !share_wait {
                    blocked.add(
                        capacity,
                        &usage,
                        &r.needs.least(),
                        &holders,
                        world.now,
                        thaw,
                        r.drains_compile,
                        world.history,
                        span,
                    );
                    ahead.push((r, cause));
                }
            }
        }
    }
    for (id, n) in passed {
        if let Some(w) = out.waits.get_mut(&id) {
            w.passed_by = n;
        }
    }
    out
}

fn build_wait(
    capacity: &BTreeMap<String, Capacity>,
    holders: &[Holder],
    ahead: &[(&Request, WaitCause)],
    cause: WaitCause,
    touched: bool,
    by_exclusive: bool,
) -> Wait {
    // The requests ahead that need what this one is stuck on.
    let same = |other: &Request| match &cause {
        WaitCause::Full { resource } | WaitCause::Behind { resource } => {
            other.needs.amounts.contains_key(resource)
        }
        WaitCause::Exclusive => uses_machine(capacity, &other.needs),
        WaitCause::Memory { .. }
        | WaitCause::Cpu { .. }
        | WaitCause::Settling { .. }
        | WaitCause::DiskStall { .. }
        | WaitCause::Policy { .. }
        | WaitCause::Thermal { .. }
        | WaitCause::Disk { .. } => true,
        _ => false,
    };
    let ahead_of_me: Vec<&(&Request, WaitCause)> = ahead.iter().filter(|o| same(o.0)).collect();
    let held = |h: &Holder| match &cause {
        WaitCause::Full { resource } | WaitCause::Behind { resource } => {
            h.needs.amounts.contains_key(resource)
        }
        WaitCause::Exclusive => uses_machine(capacity, &h.needs),
        _ => false,
    };
    let held_by: Vec<HeldBy> = holders
        .iter()
        .filter(|h| held(h))
        .map(|h| HeldBy {
            id: h.id,
            label: h.label.clone(),
            since: h.since,
        })
        .collect();
    let to_ahead_ref = |(o, c): &(&Request, WaitCause)| Ahead {
        id: o.id,
        exclusive: o.needs.exclusive,
        label: o.label.clone(),
        steps: (!o.rank.interactive()).then(|| o.rank.steps()),
        cause: Some(c.clone()),
    };
    let to_ahead = |(o, c): &&(&Request, WaitCause)| Ahead {
        id: o.id,
        exclusive: o.needs.exclusive,
        label: o.label.clone(),
        steps: (!o.rank.interactive()).then(|| o.rank.steps()),
        cause: Some(c.clone()),
    };
    // Held back by the passing rule: the first waiter ahead that it may not pass. A request
    // that is not itself exclusive is held by a waiting exclusive one, not by any machine job.
    let blocker = if by_exclusive {
        // The waiting exclusive request, wherever it is in line.
        ahead
            .iter()
            .find(|o| o.0.needs.exclusive)
            .or_else(|| ahead.iter().find(|o| o.0.drains_compile))
            .map(&to_ahead_ref)
    } else if touched {
        ahead_of_me.first().copied().map(&to_ahead_ref)
    } else {
        None
    };
    let pool = match &cause {
        WaitCause::Full { resource } | WaitCause::Behind { resource }
            if is_gha_pool(resource) || resource == GHA_DEBT || resource == GHA_WORK =>
        {
            capacity.get(resource).map(|c| {
                let used: u32 = holders
                    .iter()
                    .filter_map(|h| h.needs.amounts.get(resource))
                    .sum();
                (used, c.units)
            })
        }
        _ => None,
    };
    let mut runs_ahead = [0u32; 4];
    if matches!(&cause, WaitCause::Full { resource } | WaitCause::Behind { resource }
        if is_gha_pool(resource) || resource == GHA_DEBT || resource == GHA_WORK)
    {
        for (o, _) in &ahead_of_me {
            if is_runner_request(&o.needs) {
                let kind = if o.rank.is_landing() {
                    0
                } else if o.rank.is_debt() {
                    3
                } else {
                    2
                };
                runs_ahead[kind] += 1;
            }
        }
    }
    // The sentence already names the blocker, so it is not named again as the next one ahead.
    let next_ahead = ahead_of_me.first().and_then(|(o, _)| {
        if blocker.as_ref().is_some_and(|b| b.id == o.id) {
            return None;
        }
        (!o.rank.interactive()).then(|| crate::explain::Place {
            label: o.label.clone(),
            priority: o.rank.priority(),
            started: o.rank.started(),
        })
    });
    Wait {
        pool,
        runs_ahead,
        blocker,
        next_ahead,
        kind: match &cause {
            WaitCause::Full { resource }
            | WaitCause::Behind { resource }
            | WaitCause::TooBig { resource, .. }
            | WaitCause::Unknown { resource } => kind_of(capacity, resource),
            _ => None,
        },
        cause,
        position: ahead_of_me.len() + 1,
        behind: ahead_of_me.iter().map(to_ahead).collect(),
        held_by,
        thawed_ms: None,
        thawed_compile: false,
        reserve_lapsed_ms: None,
        reserve_again_ms: None,
        passed_by: 0,
        aged: None,
        drains_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Ledger;

    const MIN: u64 = 60_000;

    fn ledger() -> Ledger {
        let mut l = Ledger::new();
        l.set_capacity(COMPILE, 4, Kind::Machine);
        l.set_capacity("test-suite", 2, Kind::Machine);
        l.set_exclusive_landing_wait(Some(5 * MIN));
        l
    }

    fn ask(l: &mut Ledger, rank: Rank, needs: Needs, now: u64) -> u64 {
        l.submit(rank, needs, "r", now)
    }

    fn person() -> Rank {
        Rank::new(true, 0, 0, 0, 0, false)
    }

    fn landing() -> Rank {
        Rank::new(false, 0, 2, 0, 1, false).landing()
    }

    fn work() -> Rank {
        Rank::new(false, 0, 2, 0, 2, false)
    }

    fn build() -> Needs {
        Needs::of(&[(COMPILE, 1)])
    }

    fn suite() -> Needs {
        Needs::of(&[("test-suite", 1)])
    }

    #[test]
    fn a_queued_landing_build_is_granted_before_a_waiting_exclusive_request() {
        // Queued together, on a free machine.
        let mut l = ledger();
        let b = ask(&mut l, landing(), build(), 0);
        let e = ask(&mut l, person(), Needs::exclusive(), 0);
        assert_eq!(l.schedule(0, None, None).grants, vec![b]);
        assert!(l.is_waiting(e));

        // Queued while the machine drained: still first when the machine comes free.
        let mut l = ledger();
        let holder = ask(&mut l, work(), suite(), 0);
        l.schedule(0, None, None);
        let e = ask(&mut l, person(), Needs::exclusive(), 1);
        let s = ask(&mut l, landing(), suite(), 2);
        assert!(l.schedule(MIN, None, None).grants.is_empty());
        l.release(holder);
        assert_eq!(l.schedule(MIN, None, None).grants, vec![s]);
        assert!(l.is_waiting(e));
    }

    #[test]
    fn a_landing_build_waiting_behind_an_exclusive_request_passes_after_the_limit() {
        let mut l = ledger();
        ask(&mut l, work(), suite(), 0);
        l.schedule(0, None, None);
        let e = ask(&mut l, person(), Needs::exclusive(), 0);
        let b = ask(&mut l, landing(), build(), 1);
        let w = ask(&mut l, work(), build(), 1);
        assert!(l.schedule(5 * MIN - 1, None, None).grants.is_empty());
        assert_eq!(l.schedule(5 * MIN, None, None).grants, vec![b]);
        assert!(l.is_waiting(e) && l.is_waiting(w));

        // A limit of `None` never lets it past.
        let mut l = ledger();
        l.set_exclusive_landing_wait(None);
        ask(&mut l, work(), suite(), 0);
        l.schedule(0, None, None);
        ask(&mut l, person(), Needs::exclusive(), 0);
        ask(&mut l, landing(), build(), 1);
        assert!(l.schedule(60 * MIN, None, None).grants.is_empty());
    }

    #[test]
    fn one_landing_build_runs_beside_a_long_whole_machine_run_and_a_test_suite_does_not() {
        let mut l = ledger();
        let e = ask(&mut l, person(), Needs::exclusive(), 0);
        assert_eq!(l.schedule(0, None, None).grants, vec![e]);
        let s = ask(&mut l, landing(), suite(), 0);
        let w = ask(&mut l, work(), build(), 0);
        let b1 = ask(&mut l, landing(), build(), 0);
        let b2 = ask(&mut l, landing(), build(), 0);
        assert!(l.schedule(5 * MIN - 1, None, None).grants.is_empty());
        assert_eq!(l.schedule(5 * MIN, None, None).grants, vec![b1]);
        assert!(l.is_waiting(s) && l.is_waiting(w) && l.is_waiting(b2));
        l.release(b1);
        assert_eq!(l.schedule(6 * MIN, None, None).grants, vec![b2]);
    }

    #[test]
    fn an_exclusive_holder_of_every_compile_unit_lets_the_landing_build_in() {
        let mut l = ledger();
        let mut whole = Needs::of(&[(COMPILE, 4)]);
        whole.exclusive = true;
        let e = ask(&mut l, person(), whole, 0);
        assert_eq!(l.schedule(0, None, None).grants, vec![e]);
        // A person's build waiting ahead cannot start beside the run, so it holds nothing back.
        let p = ask(&mut l, person(), build(), 0);
        let b = ask(&mut l, landing(), build(), 0);
        let w = ask(&mut l, work(), build(), 0);
        assert!(l.schedule(5 * MIN - 1, None, None).grants.is_empty());
        assert_eq!(l.schedule(5 * MIN, None, None).grants, vec![b]);
        assert!(l.is_waiting(p) && l.is_waiting(w));
    }

    #[test]
    fn a_quiet_whole_machine_run_keeps_the_machine() {
        let mut l = ledger();
        let e = ask(&mut l, person(), Needs::exclusive(), 0);
        l.set_quiet(e);
        l.schedule(0, None, None);
        ask(&mut l, landing(), build(), 0);
        assert!(l.schedule(60 * MIN, None, None).grants.is_empty());
    }
}
