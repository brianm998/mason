// SPDX-License-Identifier: GPL-3.0-or-later

use crate::explain::{explain, WaitCause};
use crate::plan::{measured, History, UNKNOWN_EXPECTED_MS};
use crate::plan::{
    plan, Capacity, CompilePace, CpuGate, DiskGate, HeatCeiling, Holder, Kind, LandingIdle, Needs,
    Plan, PolicyGate, Request, StallGate, ThermalGate, World, COMPILE,
};
use crate::rank::{Class, ClassOrder, Rank};
use std::collections::BTreeMap;
use std::collections::BTreeSet;

const EPOCH_MASK: u64 = (1 << 21) - 1;

/// Who holds what and who waits, with the capacities that bound them. The
/// daemon keeps one of these behind a lock; every change goes through here so
/// a lease is never lost or granted twice.
#[derive(Clone, Debug, Default)]
pub struct Ledger {
    capacity: BTreeMap<String, Capacity>,
    holders: Vec<Holder>,
    waiting: Vec<Request>,
    next_id: u64,
    epoch: u64,
    compile_gap_ms: Option<u64>,
    last_compile_start: Option<u64>,
    disk: Option<DiskGate>,
    stall: Option<StallGate>,
    policy: Option<PolicyGate>,
    thermal: Option<ThermalGate>,
    heat_ceiling: Option<HeatCeiling>,
    /// When each resource last had a grant. Only observed, never consulted by `plan`.
    last_grant: BTreeMap<String, u64>,
    last_any_grant: Option<u64>,
    exclusive_max_wait_ms: Option<u64>,
    exclusive_landing_wait_ms: Option<u64>,
    pool_reserve_max_ms: Option<u64>,
    age_step_ms: Option<u64>,
    interactive_share_pct: Option<u32>,
    class_order: ClassOrder,
    maintenance_min: Option<u32>,
    gha_task_share_pct: Option<u32>,
    debt_share_pct: Option<u32>,
    landing_keep: BTreeMap<String, u32>,
    landing_keep_idle_ms: Option<u64>,
    /// When a scheduling pass last saw an unlanded batch (or the first pass).
    landing_seen: Option<u64>,
    /// The last measured holds of each set of needs (#5045).
    history: History,
    /// Holders released since the last pass: (needs, granted at). The next pass measures them.
    ended: Vec<(Needs, u64)>,
    /// Holders taken out of band: their `since` is not when they began, so they measure nothing.
    adopted: BTreeSet<u64>,
}

/// How many measured holds are kept for one set of needs.
const HISTORY_KEPT: usize = 5;

/// A wait the owner should hear about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stall {
    pub resource: String,
    /// The request can never fit (too big for its limit, or an undeclared resource): no
    /// amount of waiting helps. Otherwise the resource has granted nothing for a long time.
    pub never: bool,
    /// How many requests wait on the resource for this cause.
    pub waiting: usize,
    /// How long the resource has granted nothing to the longest-waiting one.
    pub idle_ms: u64,
    /// The first in line, as the owner reads it.
    pub text: String,
    /// What the first in line is: its label, for `never` stalls.
    pub label: String,
    pub cause: WaitCause,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub capacity: BTreeMap<String, Capacity>,
    /// Units held per resource (can exceed capacity after a live decrease).
    pub used: BTreeMap<String, u32>,
    pub holders: Vec<Holder>,
    /// In rank order.
    pub waiting: Vec<Request>,
}

impl Ledger {
    pub fn new() -> Ledger {
        Ledger::default()
    }

    /// Start this ledger's ids at `epoch << 32`, so an id says which daemon boot handed it
    /// out. Ids stay below 2^53 (exact in a JSON number) because the epoch is cut to 21 bits.
    /// Call it before the first `submit` or `adopt`.
    pub fn set_epoch(&mut self, epoch: u64) {
        self.epoch = epoch & EPOCH_MASK;
        self.next_id = self.epoch << 32;
    }

    /// The epoch this ledger hands ids out in.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The boot epoch an id carries (0 for a ledger that was never seeded).
    pub fn epoch_of(id: u64) -> u64 {
        id >> 32
    }

    /// The largest epoch an id can carry; the writer of the boot counter wraps at this.
    pub const MAX_EPOCH: u64 = EPOCH_MASK;

    /// Set a limit. Lowering it never takes anything away from a holder: it
    /// only stops new grants until the count falls.
    pub fn set_capacity(&mut self, name: &str, units: u32, kind: Kind) {
        self.capacity
            .insert(name.to_string(), Capacity { units, kind });
    }

    /// Start compiles one at a time, at least this far apart.
    pub fn pace_compiles(&mut self, gap_ms: u64) {
        self.compile_gap_ms = Some(gap_ms);
    }

    fn compile_pace(&self) -> Option<CompilePace> {
        self.compile_gap_ms.map(|gap_ms| CompilePace {
            gap_ms,
            last_start: self.last_compile_start,
        })
    }

    /// A waiting exclusive request that has waited this long gives up its freeze (s552)
    /// (`None`: the freeze has no bound).
    /// How long a waiting runner request sets its units aside (#1960; `None`: without bound).
    pub fn set_pool_reserve_max(&mut self, ms: Option<u64>) {
        self.pool_reserve_max_ms = ms;
    }

    /// A waiting request's priority drops one level per this long waited (`None`: today's order).
    pub fn set_age_step(&mut self, ms: Option<u64>) {
        self.age_step_ms = ms.filter(|m| *m > 0);
    }

    /// The most percent of a machine resource's units interactive holders may take while
    /// pipeline work waits for it (`None`: no cap).
    pub fn set_interactive_share(&mut self, pct: Option<u32>) {
        self.interactive_share_pct = pct;
    }

    /// The order of the work classes (`[order] classes`).
    pub fn set_class_order(&mut self, order: ClassOrder) {
        self.class_order = order;
    }

    /// The order of the work classes now.
    pub fn class_order(&self) -> ClassOrder {
        self.class_order
    }

    /// The runner units maintenance work is guaranteed (`[order] maintenance_min`, default 1).
    pub fn set_maintenance_min(&mut self, n: u32) {
        self.maintenance_min = Some(n);
    }

    /// The percent of the free runner units one flexible request takes while others wait
    /// (`[order] gha_task_share_pct`). `None`: an equal share.
    pub fn set_gha_task_share_pct(&mut self, pct: Option<u32>) {
        self.gha_task_share_pct = pct;
    }

    /// The share of each shared resource kept for debt work while it waits, in percent (#3301).
    /// `None`: no budget.
    pub fn set_debt_share_pct(&mut self, pct: Option<u32>) {
        self.debt_share_pct = pct;
    }

    /// The debt share now.
    pub fn debt_share_pct(&self) -> Option<u32> {
        self.debt_share_pct
    }

    /// The runner units maintenance work is guaranteed.
    pub fn maintenance_min(&self) -> u32 {
        self.maintenance_min.unwrap_or(1)
    }

    pub fn set_exclusive_max_wait(&mut self, ms: Option<u64>) {
        self.exclusive_max_wait_ms = ms;
    }

    /// The caller's latest disk reading against its floor, used by every plan after this.
    /// See [`World::exclusive_landing_wait`].
    pub fn set_exclusive_landing_wait(&mut self, ms: Option<u64>) {
        self.exclusive_landing_wait_ms = ms;
    }

    /// Say that request or holder `id` needs a quiet machine.
    pub fn set_quiet(&mut self, id: u64) {
        if let Some(r) = self.waiting.iter_mut().find(|r| r.id == id) {
            r.needs.quiet = true;
        }
        if let Some(h) = self.holders.iter_mut().find(|h| h.id == id) {
            h.needs.quiet = true;
        }
    }

    pub fn set_disk(&mut self, disk: Option<DiskGate>) {
        self.disk = disk;
    }

    /// The caller's latest reading of how slowly the build disk answers.
    pub fn set_stall(&mut self, stall: Option<StallGate>) {
        self.stall = stall;
    }

    /// The caller's latest reading of the CPU's heat.
    pub fn set_thermal(&mut self, thermal: Option<ThermalGate>) {
        self.thermal = thermal;
    }

    /// The caller's latest reading of how busy `syspolicyd` is checking new programs.
    pub fn set_policy(&mut self, policy: Option<PolicyGate>) {
        self.policy = policy;
    }

    pub fn capacity(&self, name: &str) -> Option<Capacity> {
        self.capacity.get(name).copied()
    }

    pub fn declared(&self, name: &str) -> bool {
        self.capacity.contains_key(name)
    }

    /// Queue a request. Returns its id.
    pub fn submit(&mut self, rank: Rank, needs: Needs, label: &str, now: u64) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.waiting.push(Request {
            id,
            rank,
            needs,
            label: label.to_string(),
            since: now,
            expected_ms: None,
            drains_compile: false,
            hold_exempt: false,
        });
        id
    }

    /// Mark a waiting request as a converted exclusive one (s681): it freezes `compile` only,
    /// with the exclusive bound and backfill.
    pub fn set_drains_compile(&mut self, id: u64, on: bool) {
        if let Some(r) = self.waiting.iter_mut().find(|r| r.id == id) {
            r.drains_compile = on;
        }
    }

    /// Mark a waiting request as exempt from the CPU, stall, syspolicyd, thermal and pacing
    /// holds (the owner's self-update build, s868).
    pub fn set_hold_exempt(&mut self, id: u64, on: bool) {
        if let Some(r) = self.waiting.iter_mut().find(|r| r.id == id) {
            r.hold_exempt = on;
        }
    }

    /// The caller's latest reading: the die is over the hard heat ceiling.
    pub fn set_heat_ceiling(&mut self, ceiling: Option<HeatCeiling>) {
        self.heat_ceiling = ceiling;
    }

    /// How long a waiting request is expected to hold what it asks for (s385).
    pub fn set_expected(&mut self, id: u64, ms: Option<u64>) {
        if let Some(r) = self.waiting.iter_mut().find(|r| r.id == id) {
            r.expected_ms = ms;
        }
    }

    /// How long a request or holder of `needs` is taken to last when a waiting exclusive
    /// request asks what may still run: its estimate, else its measured time, else
    /// [`UNKNOWN_EXPECTED_MS`].
    pub fn assumed_ms(&self, needs: &Needs, expected_ms: Option<u64>) -> u64 {
        expected_ms
            .or_else(|| measured(&self.history, needs))
            .unwrap_or(UNKNOWN_EXPECTED_MS)
    }

    /// A holder that already runs (adopted after a restart, or one the caller
    /// took out of band). It counts against capacity like any other.
    pub fn adopt(&mut self, needs: Needs, label: &str, now: u64) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.note_grant(&needs, now);
        self.adopted.insert(id);
        self.holders.push(Holder {
            id,
            needs,
            label: label.to_string(),
            since: now,
            expected_ms: None,
            interactive: false,
            class: Class::Test,
            owed: false,
            landing: false,
        });
        id
    }

    /// Say that adopted holder `id` is a landing batch's from before it landed.
    pub fn set_landing_holder(&mut self, id: u64) {
        if let Some(h) = self.holders.iter_mut().find(|h| h.id == id) {
            h.landing = true;
        }
    }

    /// Keep `units` of `resource` for landing batches that have not landed (0: keep none).
    pub fn set_landing_keep(&mut self, resource: &str, units: u32) {
        if units == 0 {
            self.landing_keep.remove(resource);
        } else {
            self.landing_keep.insert(resource.to_string(), units);
        }
    }

    /// Give the units kept for landing to other work once no unlanded batch has waited or held
    /// anything for this long (`None`: keep them always). A batch that arrives keeps them again.
    pub fn set_landing_keep_idle(&mut self, ms: Option<u64>) {
        self.landing_keep_idle_ms = ms.filter(|m| *m > 0);
    }

    fn landing_active(&self) -> bool {
        self.holders.iter().any(|h| h.landing)
            || self.waiting.iter().any(|r| r.rank.is_unlanded_batch())
    }

    /// What is kept for landing at `now`, and how long it has been idle.
    fn landing_keep_at(&self, now: u64) -> (BTreeMap<String, u32>, Option<LandingIdle>) {
        if self.landing_keep.is_empty() || self.landing_active() {
            return (self.landing_keep.clone(), None);
        }
        let since = self.landing_seen.unwrap_or(now);
        let release_after_ms = self.landing_keep_idle_ms;
        if release_after_ms.is_some_and(|m| now.saturating_sub(since) >= m) {
            return (BTreeMap::new(), None);
        }
        let idle = LandingIdle {
            since,
            release_after_ms,
        };
        (self.landing_keep.clone(), Some(idle))
    }

    /// Change a waiting request's rank (its task moved, or a priority changed).
    pub fn rerank(&mut self, id: u64, rank: Rank) {
        if let Some(r) = self.waiting.iter_mut().find(|r| r.id == id) {
            r.rank = rank;
        }
    }

    /// Change what a waiting request asks for, keeping its id, rank and arrival: its place in
    /// line stays where it was. `false` when it is no longer waiting (granted or withdrawn).
    pub fn retarget(&mut self, id: u64, needs: Needs) -> bool {
        match self.waiting.iter_mut().find(|r| r.id == id) {
            Some(r) => {
                r.needs = needs;
                true
            }
            None => false,
        }
    }

    /// A waiting request's rank, if it is still waiting.
    pub fn rank_of(&self, id: u64) -> Option<Rank> {
        self.waiting.iter().find(|r| r.id == id).map(|r| r.rank)
    }

    /// Grant whatever can be granted now. Granted requests become holders.
    pub fn schedule(
        &mut self,
        now: u64,
        free_memory_mb: Option<u64>,
        memory_floor_mb: Option<u64>,
    ) -> Plan {
        self.schedule_gated(now, free_memory_mb, memory_floor_mb, None)
    }

    /// As `schedule`, with the CPU gate on `compile`.
    pub fn schedule_gated(
        &mut self,
        now: u64,
        free_memory_mb: Option<u64>,
        memory_floor_mb: Option<u64>,
        cpu: Option<CpuGate>,
    ) -> Plan {
        if self.landing_seen.is_none() || self.landing_active() {
            self.landing_seen = Some(now);
        }
        for (needs, since) in std::mem::take(&mut self.ended) {
            let times = self
                .history
                .entry((needs.exclusive, needs.amounts))
                .or_default();
            times.push(now.saturating_sub(since));
            if times.len() > HISTORY_KEPT {
                times.remove(0);
            }
        }
        let (landing_keep, landing_idle) = self.landing_keep_at(now);
        let p = plan(
            &World {
                now,
                history: &self.history,
                capacity: &self.capacity,
                holders: &self.holders,
                free_memory_mb,
                memory_floor_mb,
                cpu,
                compile_pace: self.compile_pace(),
                disk: self.disk,
                stall: self.stall,
                policy: self.policy,
                thermal: self.thermal,
                heat_ceiling: self.heat_ceiling,
                exclusive_max_wait: self.exclusive_max_wait_ms,
                exclusive_landing_wait: self.exclusive_landing_wait_ms,
                pool_reserve_max: self.pool_reserve_max_ms,
                age_step: self.age_step_ms,
                interactive_share_pct: self.interactive_share_pct,
                class_order: self.class_order,
                maintenance_min: self.maintenance_min(),
                gha_task_share_pct: self.gha_task_share_pct,
                debt_share_pct: self.debt_share_pct,
                landing_keep: &landing_keep,
                landing_idle,
            },
            &self.waiting,
        );
        for id in &p.grants {
            if let Some(i) = self.waiting.iter().position(|r| r.id == *id) {
                let mut r = self.waiting.remove(i);
                // A flexible request holds what it was given, not what it asked for.
                if let Some(given) = p.flexed.get(id) {
                    r.needs.amounts = given.clone();
                    r.needs.flex = false;
                }
                if r.needs.amounts.contains_key(COMPILE) {
                    self.last_compile_start = Some(now);
                }
                self.note_grant(&r.needs, now);
                self.holders.push(Holder {
                    id: r.id,
                    needs: r.needs,
                    label: r.label,
                    since: now,
                    expected_ms: r.expected_ms,
                    interactive: r.rank.interactive(),
                    class: r.rank.class(),
                    owed: r.rank.is_owed(),
                    landing: r.rank.is_unlanded_batch(),
                });
            }
        }
        p
    }

    fn note_grant(&mut self, needs: &Needs, now: u64) {
        for r in needs.amounts.keys() {
            self.last_grant.insert(r.clone(), now);
        }
        self.last_any_grant = Some(now);
    }

    /// Waits that will not move by themselves, as of `now`, without granting anything.
    /// A request that can never fit is always reported. Any other is reported when nothing
    /// has been granted on its resource for `long_after_ms` (0: never), measured from the
    /// later of the last grant and the request's arrival. A long queue that keeps moving
    /// is not a stall. Disk waits have their own alert and are left out.
    pub fn stalls(
        &self,
        now: u64,
        free_memory_mb: Option<u64>,
        memory_floor_mb: Option<u64>,
        cpu: Option<CpuGate>,
        long_after_ms: u64,
    ) -> Vec<Stall> {
        let plan = self.waits_gated(now, free_memory_mb, memory_floor_mb, cpu);
        let mut out: Vec<Stall> = vec![];
        let mut by_rank: Vec<&Request> = self.waiting.iter().collect();
        by_rank.sort_by_key(|r| (r.rank, r.id));
        for r in by_rank {
            let Some(w) = plan.waits.get(&r.id) else {
                continue;
            };
            let (resource, never, last) = match &w.cause {
                WaitCause::TooBig { resource, .. } | WaitCause::Unknown { resource } => {
                    (resource.clone(), true, None)
                }
                WaitCause::Full { resource } | WaitCause::Behind { resource } => {
                    (resource.clone(), false, self.last_grant.get(resource))
                }
                WaitCause::Cpu { .. } | WaitCause::Settling { .. } | WaitCause::Policy { .. } => {
                    (COMPILE.to_string(), false, self.last_grant.get(COMPILE))
                }
                WaitCause::Exclusive => ("exclusive".into(), false, self.last_any_grant.as_ref()),
                WaitCause::InteractiveShare { resource, .. }
                | WaitCause::DebtShare { resource, .. }
                | WaitCause::KeptForLanding { resource, .. } => {
                    (resource.clone(), false, self.last_grant.get(resource))
                }
                WaitCause::Memory { .. } | WaitCause::Thermal { .. } => {
                    ("machine".into(), false, self.last_any_grant.as_ref())
                }
                WaitCause::Disk { .. } | WaitCause::DiskStall { .. } => continue,
            };
            let idle_ms = now.saturating_sub(last.copied().unwrap_or(0).max(r.since));
            if !never && (long_after_ms == 0 || idle_ms < long_after_ms) {
                continue;
            }
            if let Some(s) = out
                .iter_mut()
                .find(|s| s.resource == resource && s.never == never)
            {
                s.waiting += 1;
                s.idle_ms = s.idle_ms.max(idle_ms);
                continue;
            }
            out.push(Stall {
                resource,
                never,
                waiting: 1,
                idle_ms,
                text: explain(w, now),
                label: r.label.clone(),
                cause: w.cause.clone(),
            });
        }
        out
    }

    /// Drop a holder or a waiting request. `false` if there was no such id.
    pub fn release(&mut self, id: u64) -> bool {
        let before = self.holders.len() + self.waiting.len();
        if !self.adopted.remove(&id) {
            if let Some(h) = self.holders.iter().find(|h| h.id == id) {
                self.ended.push((h.needs.clone(), h.since));
            }
        }
        self.holders.retain(|h| h.id != id);
        self.waiting.retain(|r| r.id != id);
        before != self.holders.len() + self.waiting.len()
    }

    /// Give back part of what holder `id` holds: `give` units of each named resource (at most
    /// what it holds). What is left is its needs from now on. A holder left with nothing is
    /// released. `false` if there is no such holder.
    pub fn shrink(&mut self, id: u64, give: &std::collections::BTreeMap<String, u32>) -> bool {
        let Some(h) = self.holders.iter_mut().find(|h| h.id == id) else {
            return false;
        };
        for (r, n) in give {
            if let Some(have) = h.needs.amounts.get_mut(r) {
                *have = have.saturating_sub(*n);
            }
        }
        h.needs.amounts.retain(|_, n| *n > 0);
        if h.needs.amounts.is_empty() && !h.needs.exclusive {
            self.holders.retain(|h| h.id != id);
        }
        true
    }

    pub fn holds(&self, id: u64) -> bool {
        self.holders.iter().any(|h| h.id == id)
    }

    pub fn is_waiting(&self, id: u64) -> bool {
        self.waiting.iter().any(|r| r.id == id)
    }

    pub fn holder(&self, id: u64) -> Option<&Holder> {
        self.holders.iter().find(|h| h.id == id)
    }

    /// The waits as of now, without granting anything.
    pub fn waits(
        &self,
        now: u64,
        free_memory_mb: Option<u64>,
        memory_floor_mb: Option<u64>,
    ) -> Plan {
        self.waits_gated(now, free_memory_mb, memory_floor_mb, None)
    }

    pub fn waits_gated(
        &self,
        now: u64,
        free_memory_mb: Option<u64>,
        memory_floor_mb: Option<u64>,
        cpu: Option<CpuGate>,
    ) -> Plan {
        let (landing_keep, landing_idle) = self.landing_keep_at(now);
        plan(
            &World {
                now,
                history: &self.history,
                capacity: &self.capacity,
                holders: &self.holders,
                free_memory_mb,
                memory_floor_mb,
                cpu,
                compile_pace: self.compile_pace(),
                disk: self.disk,
                stall: self.stall,
                policy: self.policy,
                thermal: self.thermal,
                heat_ceiling: self.heat_ceiling,
                exclusive_max_wait: self.exclusive_max_wait_ms,
                exclusive_landing_wait: self.exclusive_landing_wait_ms,
                pool_reserve_max: self.pool_reserve_max_ms,
                age_step: self.age_step_ms,
                interactive_share_pct: self.interactive_share_pct,
                class_order: self.class_order,
                maintenance_min: self.maintenance_min(),
                gha_task_share_pct: self.gha_task_share_pct,
                debt_share_pct: self.debt_share_pct,
                landing_keep: &landing_keep,
                landing_idle,
            },
            &self.waiting,
        )
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_ordered(None)
    }

    /// The snapshot with the waiting requests in the order `plan` would take
    /// them at `now`.
    pub fn snapshot_at(&self, now: u64) -> Snapshot {
        self.snapshot_ordered(Some(now))
    }

    fn snapshot_ordered(&self, now: Option<u64>) -> Snapshot {
        let mut used: BTreeMap<String, u32> = BTreeMap::new();
        for h in &self.holders {
            for (r, a) in &h.needs.amounts {
                *used.entry(r.clone()).or_insert(0) += a;
            }
        }
        let mut waiting = self.waiting.clone();
        let _ = now;
        let order = self.class_order;
        waiting.sort_by_key(|r| (r.rank.with_order(order), r.id));
        Snapshot {
            capacity: self.capacity.clone(),
            used,
            holders: self.holders.clone(),
            waiting,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank(steps: u32, enq: u64, id: u64) -> Rank {
        Rank::new(false, steps, 2, enq, id, false)
    }

    #[test]
    fn ids_carry_the_boot_epoch() {
        let mut l = Ledger::new();
        l.set_epoch(3);
        l.set_capacity("compile", 1, Kind::Machine);
        let a = l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        let b = l.adopt(Needs::of(&[("compile", 0)]), "adopted", 0);
        let c = l.submit(rank(1, 2, 2), Needs::of(&[("compile", 1)]), "#2", 0);
        for id in [a, b, c] {
            assert_eq!(Ledger::epoch_of(id), 3);
            assert!(id < 1 << 53, "ids stay exact in JSON");
        }
        assert!(a != b && b != c && a != c);
        let mut other = Ledger::new();
        other.set_epoch(4);
        let d = other.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        assert_eq!(Ledger::epoch_of(d), 4);
        assert_ne!(d, a);
    }

    #[test]
    fn grants_in_rank_order_and_explains_the_rest() {
        let mut l = Ledger::new();
        l.set_capacity("compile", 1, Kind::Machine);
        let old = l.submit(rank(4, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        let young = l.submit(rank(1, 2, 2), Needs::of(&[("compile", 1)]), "#2", 0);
        let p = l.schedule(0, None, None);
        // The task that started first wins although #2 is nearer landing (#1273).
        assert_eq!(p.grants, vec![old]);
        assert!(l.holds(old) && l.is_waiting(young));
        let w = &p.waits[&young];
        assert_eq!(
            explain(w, 120_000),
            "Waiting for compile slot: 1st in line, held by #1 for 2 min"
        );
        assert!(l.release(old));
        assert_eq!(l.schedule(1, None, None).grants, vec![young]);
    }

    #[test]
    fn lowering_a_limit_takes_nothing_away() {
        let mut l = Ledger::new();
        l.set_capacity("llm:claude", 2, Kind::Llm);
        let a = l.submit(rank(1, 1, 1), Needs::of(&[("llm:claude", 1)]), "#1", 0);
        let b = l.submit(rank(1, 2, 2), Needs::of(&[("llm:claude", 1)]), "#2", 0);
        let c = l.submit(rank(1, 3, 3), Needs::of(&[("llm:claude", 1)]), "#3", 0);
        assert_eq!(l.schedule(0, None, None).grants, vec![a, b]);
        l.set_capacity("llm:claude", 1, Kind::Llm);
        assert!(l.holds(a) && l.holds(b), "nothing was killed");
        assert!(l.schedule(1, None, None).grants.is_empty());
        l.release(a);
        assert!(
            l.schedule(2, None, None).grants.is_empty(),
            "still one held"
        );
        l.release(b);
        assert_eq!(l.schedule(3, None, None).grants, vec![c]);
    }

    #[test]
    fn shrinking_a_holder_frees_exactly_those_units_and_to_nothing_is_a_release() {
        let mut l = Ledger::new();
        l.set_capacity("gha", 3, Kind::Pool);
        let a = l.submit(rank(1, 1, 1), Needs::of(&[("gha", 3)]), "run", 0);
        let w = l.submit(rank(1, 2, 2), Needs::of(&[("gha", 1)]), "waiter", 1);
        l.schedule(10, None, None);
        assert!(l.holds(a) && l.is_waiting(w));
        let give = |n: u32| std::collections::BTreeMap::from([("gha".to_string(), n)]);
        assert!(l.shrink(a, &give(1)));
        assert_eq!(l.holder(a).unwrap().needs.amounts["gha"], 2);
        l.schedule(11, None, None);
        assert!(l.holds(w), "the freed unit goes to the waiter");
        assert_eq!(l.snapshot().used["gha"], 3);
        assert!(l.shrink(a, &give(5)));
        assert!(!l.holds(a), "shrunk to nothing is a release");
        assert!(!l.shrink(a, &give(1)));
        assert_eq!(l.snapshot().used["gha"], 1);
    }

    #[test]
    fn releasing_an_unknown_id_says_so() {
        let mut l = Ledger::new();
        assert!(!l.release(7));
    }

    #[test]
    fn a_stream_of_task_linked_requests_never_holds_back_a_waiting_test_step() {
        let mut l = Ledger::new();
        l.set_capacity("compile", 1, Kind::Machine);
        let held = l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#0", 0);
        l.schedule(0, None, None);
        // The test step (2 steps from landing) waits from the start.
        let test = l.submit(rank(2, 1, 2), Needs::of(&[("compile", 1)]), "#1 test", 1);
        // An agent still developing (3 steps) keeps queueing runs, each later
        // than the last, one after another as each is served.
        let mut stream = vec![];
        let mut now = 2;
        for n in 0..5 {
            // Same priority as the test step, so start order decides.
            let r = rank(3, now, 100 + n);
            stream.push(l.submit(r, Needs::of(&[("compile", 1)]), "task 9 `cargo test`", now));
            now += 1;
        }
        l.release(held);
        l.schedule(now, None, None);
        assert!(l.holds(test), "the test step is next, not one of the runs");
        assert!(stream.iter().all(|id| l.is_waiting(*id)));
        // Even a request that arrives right now does not pass it, and the
        // earlier runs are not starved by the later ones either.
        l.release(test);
        l.schedule(now + 1, None, None);
        assert!(l.holds(stream[0]));
    }

    fn disk_ledger() -> Ledger {
        let mut l = Ledger::new();
        l.set_capacity("compile", 2, Kind::Machine);
        l.set_capacity("llm:claude", 2, Kind::Llm);
        l.set_capacity("simulator", 1, Kind::Pool);
        l
    }

    fn gate(free_gb: u64) -> Option<DiskGate> {
        Some(DiskGate {
            free_mb: free_gb * 1024,
            floor_mb: 20 * 1024,
        })
    }

    #[test]
    fn below_the_disk_floor_nothing_is_granted_and_the_wait_says_why() {
        let mut l = disk_ledger();
        l.set_disk(gate(12));
        let c = l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        let a = l.submit(rank(1, 2, 2), Needs::of(&[("llm:claude", 1)]), "#2", 1);
        let p = l.schedule(2, None, None);
        assert!(
            p.grants.is_empty(),
            "nothing runs below the floor, idle or not"
        );
        let disk = "Waiting: disk has 12 GB free, floor 20 GB";
        assert_eq!(explain(&p.waits[&c], 2), disk);
        let second = explain(&p.waits[&a], 2);
        assert!(second.starts_with(disk), "{second}");
        assert!(second.contains("; ahead: #1"), "{second}");
    }

    #[test]
    fn a_cpu_wait_and_a_test_suite_wait_are_classed_by_their_cause() {
        let mut l = Ledger::new();
        l.set_capacity("compile", 2, Kind::Machine);
        l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        l.schedule(0, None, None);
        let c = l.submit(rank(1, 2, 2), Needs::of(&[("compile", 1)]), "#2", 1);
        let p = l.waits_gated(
            1,
            None,
            None,
            Some(CpuGate {
                busy_pct: 90,
                max_pct: 50,
            }),
        );
        assert_eq!(p.waits[&c].class(), "cpu");
        let mut l = Ledger::new();
        l.set_capacity("test-suite", 1, Kind::Machine);
        l.submit(rank(1, 1, 1), Needs::of(&[("test-suite", 1)]), "#1", 0);
        let t = l.submit(rank(1, 2, 2), Needs::of(&[("test-suite", 1)]), "#2", 1);
        let p = l.schedule(2, None, None);
        assert_eq!(p.waits[&t].class(), "test-suite");
    }

    #[test]
    fn at_the_disk_floor_work_is_granted() {
        let mut l = disk_ledger();
        l.set_disk(gate(20));
        let c = l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        let a = l.submit(rank(1, 2, 2), Needs::of(&[("llm:claude", 1)]), "#2", 1);
        l.schedule(2, None, None);
        assert!(l.holds(c) && l.holds(a));
    }

    #[test]
    fn the_disk_floor_does_not_hold_what_uses_neither_compile_nor_an_llm_session() {
        let mut l = disk_ledger();
        l.set_disk(gate(1));
        let s = l.submit(rank(1, 1, 1), Needs::of(&[("simulator", 1)]), "#1", 0);
        l.schedule(1, None, None);
        assert!(l.holds(s));
    }

    #[test]
    fn running_work_is_left_alone_when_the_disk_fills() {
        let mut l = disk_ledger();
        let c = l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        l.schedule(1, None, None);
        l.set_disk(gate(3));
        let n = l.submit(rank(1, 2, 2), Needs::of(&[("compile", 1)]), "#2", 2);
        l.schedule(3, None, None);
        assert!(l.holds(c), "the holder keeps its slot");
        assert!(l.is_waiting(n));
        l.set_disk(gate(30));
        l.schedule(4, None, None);
        assert!(l.holds(n));
    }

    const MIN: u64 = 60_000;

    #[test]
    fn a_waiter_with_no_grant_for_longer_than_the_limit_is_reported() {
        let mut l = Ledger::new();
        l.set_capacity("compile", 1, Kind::Machine);
        let h = l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        l.schedule(0, None, None);
        l.submit(rank(1, 2, 2), Needs::of(&[("compile", 1)]), "#2", 0);
        l.submit(rank(1, 3, 3), Needs::of(&[("compile", 1)]), "#3", 0);
        assert!(l.holds(h));
        assert!(l.stalls(59 * MIN, None, None, None, 60 * MIN).is_empty());
        let s = l.stalls(61 * MIN, None, None, None, 60 * MIN);
        assert_eq!(s.len(), 1, "one per resource, not per task");
        assert_eq!(s[0].resource, "compile");
        assert_eq!(s[0].waiting, 2);
        assert!(!s[0].never);
        assert!(s[0].text.contains("held by #1"), "{}", s[0].text);
        assert!(
            l.stalls(61 * MIN, None, None, None, 0).is_empty(),
            "0 is off"
        );
    }

    #[test]
    fn a_queue_that_is_moving_is_not_a_stall() {
        let mut l = Ledger::new();
        l.set_capacity("compile", 1, Kind::Machine);
        let a = l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        l.submit(rank(1, 2, 2), Needs::of(&[("compile", 1)]), "#2", 0);
        l.schedule(0, None, None);
        l.release(a);
        // #2 has waited 90 minutes, but was granted just now.
        l.schedule(90 * MIN, None, None);
        l.submit(rank(1, 3, 3), Needs::of(&[("compile", 1)]), "#3", 90 * MIN);
        assert!(l.stalls(100 * MIN, None, None, None, 60 * MIN).is_empty());
        assert_eq!(l.stalls(151 * MIN, None, None, None, 60 * MIN).len(), 1);
    }

    #[test]
    fn a_new_arrival_is_not_long_just_because_the_last_grant_was_old() {
        let mut l = Ledger::new();
        l.set_capacity("compile", 1, Kind::Machine);
        l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        l.schedule(0, None, None);
        l.submit(rank(1, 2, 2), Needs::of(&[("compile", 1)]), "#2", 200 * MIN);
        assert!(l.stalls(201 * MIN, None, None, None, 60 * MIN).is_empty());
    }

    #[test]
    fn a_request_that_can_never_fit_is_reported_at_once() {
        let mut l = Ledger::new();
        l.set_capacity("widget", 0, Kind::Machine);
        l.submit(rank(1, 1, 1), Needs::of(&[("widget", 1)]), "#1", 5);
        l.submit(rank(1, 2, 2), Needs::of(&[("gadget", 1)]), "#2", 5);
        let s = l.stalls(6, None, None, None, 60 * MIN);
        assert_eq!(s.len(), 2);
        assert!(s.iter().all(|s| s.never));
        assert!(matches!(s[0].cause, WaitCause::TooBig { .. }));
        assert!(matches!(s[1].cause, WaitCause::Unknown { .. }));
        // Not governed by the long-wait setting.
        assert_eq!(l.stalls(6, None, None, None, 0).len(), 2);
    }

    #[test]
    fn the_cpu_gate_is_a_long_wait_on_compile_and_the_disk_is_left_out() {
        let mut l = Ledger::new();
        l.set_capacity("compile", 4, Kind::Machine);
        // The CPU holds only a further compile: one is running.
        let first = l.submit(rank(1, 1, 1), Needs::of(&[("compile", 1)]), "#1", 0);
        assert_eq!(l.schedule(0, None, None).grants, vec![first]);
        l.submit(rank(1, 2, 2), Needs::of(&[("compile", 1)]), "#2", 0);
        let hot = Some(CpuGate {
            busy_pct: 100,
            max_pct: 50,
        });
        let s = l.stalls(61 * MIN, None, None, hot, 60 * MIN);
        assert_eq!(s.len(), 1);
        assert!(s[0].text.contains("CPU 100% > 50%"), "{}", s[0].text);
        l.set_disk(gate(1));
        assert!(l.stalls(61 * MIN, None, None, None, 60 * MIN).is_empty());
    }

    #[test]
    fn every_request_in_line_behind_the_disk_gate_says_disk_and_grants_are_unchanged() {
        let ids = |l: &mut Ledger| -> Vec<_> {
            (0..4)
                .map(|n| l.submit(rank(1, n + 1, n + 1), Needs::of(&[("compile", 1)]), "#", n))
                .collect()
        };
        let mut low = disk_ledger();
        low.set_disk(gate(12));
        let low_ids = ids(&mut low);
        let p = low.schedule(10, None, None);
        assert!(p.grants.is_empty());
        let disk = "Waiting: disk has 12 GB free, floor 20 GB";
        assert_eq!(explain(&p.waits[&low_ids[0]], 10), disk);
        for id in &low_ids[1..] {
            let text = explain(&p.waits[id], 10);
            assert!(text.starts_with(disk), "{text}");
        }
        // The line order is what it was: the position counts those ahead.
        let positions: Vec<_> = low_ids.iter().map(|i| p.waits[i].position).collect();
        assert_eq!(positions, vec![1, 2, 3, 4]);
        // With room, the same world grants the same two as before this change.
        let mut ok = disk_ledger();
        ok.set_disk(gate(30));
        let ok_ids = ids(&mut ok);
        let q = ok.schedule(10, None, None);
        assert_eq!(q.grants, vec![ok_ids[0], ok_ids[1]]);
    }

    /// 20 `gha` units with `used` of them held, one by one (other workflows' jobs).
    fn gha_ledger(used: u32) -> (Ledger, Vec<u64>) {
        let mut l = Ledger::new();
        l.set_capacity("gha", 20, Kind::Pool);
        let held = (0..used)
            .map(|_| l.adopt(Needs::of(&[("gha", 1)]), "other workflows", 0))
            .collect();
        (l, held)
    }

    fn gha(n: u32) -> Needs {
        Needs::of(&[("gha", n)])
    }

    #[test]
    fn flexible_waiters_take_what_is_free_and_do_not_starve_one_unit_requests() {
        // The live case (2026-11-24): 20 units, 14 used, two sharded runs of 8 first in line.
        let (mut l, mut held) = gha_ledger(14);
        // The whole free count, as with `gha_task_share_pct = 100`; the fair share is below.
        l.set_gha_task_share_pct(Some(100));
        let a = l.submit(rank(1, 1, 1), gha(8).flexible(), "#a", 0);
        let b = l.submit(rank(1, 2, 2), gha(8).flexible(), "#b", 0);
        let c = l.submit(rank(1, 3, 3), gha(1), "#c", 0);
        let d = l.submit(rank(1, 4, 4), gha(1), "#d", 0);
        let p = l.schedule(1, None, None);
        assert_eq!(p.grants, vec![a], "the first is given the 6 that are free");
        assert_eq!(l.holder(a).unwrap().needs.amounts["gha"], 6);
        assert!(!l.holder(a).unwrap().needs.flex);
        assert_eq!(p.flexed[&a]["gha"], 6);
        assert_eq!(l.snapshot().used["gha"], 20);
        assert!(l.is_waiting(b) && l.is_waiting(c) && l.is_waiting(d));
        // One unit frees: the second flexible run, first in line, takes it and runs as one job.
        l.release(held.pop().unwrap());
        let p = l.schedule(2, None, None);
        assert_eq!(p.grants, vec![b]);
        assert_eq!(l.holder(b).unwrap().needs.amounts["gha"], 1);
        // Two more free: the one-unit requests are not held back by anything reserved.
        l.release(held.pop().unwrap());
        l.release(held.pop().unwrap());
        let p = l.schedule(3, None, None);
        assert_eq!(p.grants, vec![c, d]);
    }

    #[test]
    fn a_flexible_waiter_takes_its_share_of_the_free_units_while_others_wait() {
        // The same world with no configured share: 6 free and four requests waiting, so the
        // first takes 6 / 4 = 1, and the others are served from what is left.
        let (mut l, _held) = gha_ledger(14);
        let a = l.submit(rank(1, 1, 1), gha(8).flexible(), "#a", 0);
        let b = l.submit(rank(1, 2, 2), gha(8).flexible(), "#b", 0);
        let c = l.submit(rank(1, 3, 3), gha(1), "#c", 0);
        let d = l.submit(rank(1, 4, 4), gha(1), "#d", 0);
        let p = l.schedule(1, None, None);
        assert_eq!(p.grants, vec![a, b, c, d]);
        assert_eq!(p.flexed[&a]["gha"], 1);
        // Alone, a flexible request takes everything free.
        let (mut l, _held) = gha_ledger(14);
        let a = l.submit(rank(1, 1, 1), gha(8).flexible(), "#a", 0);
        let p = l.schedule(1, None, None);
        assert_eq!(p.flexed[&a]["gha"], 6);
        // A configured share of 50 % with two waiting.
        let (mut l, _held) = gha_ledger(14);
        l.set_gha_task_share_pct(Some(50));
        let a = l.submit(rank(1, 1, 1), gha(8).flexible(), "#a", 0);
        let _b = l.submit(rank(1, 2, 2), gha(8).flexible(), "#b", 0);
        let p = l.schedule(1, None, None);
        assert_eq!(p.flexed[&a]["gha"], 3);
    }

    #[test]
    fn a_flexible_waiter_with_none_free_holds_the_line_only_for_its_one_unit() {
        let (mut l, mut held) = gha_ledger(20);
        let a = l.submit(rank(1, 1, 1), gha(8).flexible(), "#a", 0);
        let b = l.submit(rank(1, 2, 2), gha(1), "#b", 0);
        assert!(l.schedule(1, None, None).grants.is_empty());
        // The first unit that frees is the flexible one's, not 8 units' worth of waiting.
        l.release(held.pop().unwrap());
        assert_eq!(l.schedule(2, None, None).grants, vec![a]);
        assert_eq!(l.holder(a).unwrap().needs.amounts["gha"], 1);
        assert!(l.is_waiting(b));
        l.release(held.pop().unwrap());
        assert_eq!(l.schedule(3, None, None).grants, vec![b]);
    }

    #[test]
    fn a_floored_flexible_waiter_waits_for_its_floor_and_sets_that_aside() {
        // 8 shards that cannot finish on fewer than 4 runners, and one unit free.
        let (mut l, mut held) = gha_ledger(19);
        let a = l.submit(rank(1, 1, 1), gha(8).flexible().at_least(4), "#a", 0);
        let b = l.submit(rank(1, 2, 2), gha(1), "#b", 0);
        assert!(
            l.schedule(1, None, None).grants.is_empty(),
            "one unit is no use to it, and it is set aside for it"
        );
        for _ in 0..2 {
            held.pop().map(|h| l.release(h));
        }
        assert!(l.schedule(2, None, None).grants.is_empty(), "3 free");
        l.release(held.pop().unwrap());
        let p = l.schedule(3, None, None);
        assert_eq!(p.grants, vec![a]);
        assert_eq!(p.flexed[&a]["gha"], 4);
        assert!(l.is_waiting(b));
    }

    #[test]
    fn a_floor_above_the_pool_limit_is_the_limit() {
        let mut l = Ledger::new();
        l.set_capacity("gha", 2, Kind::Pool);
        let a = l.submit(rank(1, 1, 1), gha(8).flexible().at_least(4), "#a", 0);
        let p = l.schedule(1, None, None);
        assert_eq!(p.grants, vec![a]);
        assert_eq!(p.flexed[&a]["gha"], 2);
    }

    #[test]
    fn a_flexible_waiter_held_by_another_resource_reserves_one_unit_not_its_most() {
        let mut l = Ledger::new();
        l.set_capacity("gha", 20, Kind::Pool);
        l.set_capacity("dev", 1, Kind::Pool);
        l.adopt(Needs::of(&[("gha", 14), ("dev", 1)]), "held", 0);
        let a = l.submit(
            rank(1, 1, 1),
            Needs::of(&[("gha", 8), ("dev", 1)]).flexible(),
            "#a",
            0,
        );
        let b = l.submit(rank(1, 2, 2), gha(1), "#b", 0);
        let c = l.submit(rank(1, 3, 3), gha(4), "#c", 0);
        let p = l.schedule(1, None, None);
        // 14 used + 1 reserved leaves 5 (1 + 4): both later requests pass (8 reserved would block them).
        assert_eq!(p.grants, vec![b, c]);
        assert!(l.is_waiting(a));
    }

    #[test]
    fn fixed_requests_still_reserve_everything_they_need() {
        let (mut l, _) = gha_ledger(14);
        let a = l.submit(rank(1, 1, 1), gha(8), "#a", 0);
        let b = l.submit(rank(1, 2, 2), gha(1), "#b", 0);
        let p = l.schedule(1, None, None);
        assert!(p.grants.is_empty());
        assert!(l.is_waiting(a) && l.is_waiting(b));
    }

    #[test]
    fn a_retargeted_waiter_keeps_its_place_and_a_granted_one_cannot_be_retargeted() {
        let mut l = Ledger::new();
        l.set_capacity("gha", 1, Kind::Pool);
        l.set_capacity("node:n", 1, Kind::Pool);
        l.adopt(Needs::of(&[("gha", 1)]), "other", 0);
        let a = l.submit(rank(1, 1, 1), Needs::of(&[("gha", 1)]), "#a", 5);
        let b = l.submit(rank(1, 2, 2), Needs::of(&[("gha", 1)]), "#b", 6);
        assert!(l.schedule(1, None, None).grants.is_empty());
        assert!(l.retarget(a, Needs::of(&[("node:n", 1)])));
        assert_eq!(l.rank_of(a), Some(rank(1, 1, 1)));
        let order: Vec<u64> = l.snapshot().waiting.iter().map(|r| r.id).collect();
        assert_eq!(order, vec![a, b]);
        assert_eq!(l.schedule(2, None, None).grants, vec![a]);
        assert!(!l.retarget(a, Needs::of(&[("node:n", 1)])));
        assert!(l.is_waiting(b));
    }

    fn budget_ledger(slots: u32, pct: u32) -> Ledger {
        let mut l = Ledger::new();
        l.set_capacity("compile", slots, Kind::Machine);
        l.set_debt_share_pct(Some(pct));
        l
    }

    fn task(l: &mut Ledger, id: u64) -> u64 {
        l.submit(rank(1, id, id), Needs::of(&[("compile", 1)]), "#t", 0)
    }

    fn repay(l: &mut Ledger, id: u64) -> u64 {
        l.submit(
            rank(1, id, id).repaying(),
            Needs::of(&[("compile", 1)]),
            "#r",
            0,
        )
    }

    #[test]
    fn debt_share_keeps_nothing_for_a_debt_waiter_that_cannot_start() {
        // The repay run asks for more `compile` than the machine has: it can never start, so
        // task work takes every slot and no wait is a debt-share wait (#3390).
        let mut l = budget_ledger(10, 30);
        let tasks: Vec<u64> = (1..=15).map(|i| task(&mut l, i)).collect();
        let r = l.submit(
            rank(1, 100, 100).repaying(),
            Needs::of(&[("compile", 11)]),
            "#r",
            0,
        );
        let p = l.schedule(1, None, None);
        let granted = tasks.iter().filter(|t| p.grants.contains(t)).count();
        assert_eq!(granted, 10, "task work takes every slot");
        assert!(!p.grants.contains(&r));
        assert!(
            !p.waits
                .values()
                .any(|w| matches!(w.cause, WaitCause::DebtShare { .. })),
            "no units are kept for a waiter that cannot start"
        );
    }

    #[test]
    fn debt_share_is_held_while_task_work_waits() {
        // Ten slots, 30% for debt: more task work than slots, and one repay run waiting.
        let mut l = budget_ledger(10, 30);
        let tasks: Vec<u64> = (1..=15).map(|i| task(&mut l, i)).collect();
        let r = repay(&mut l, 100);
        let p = l.schedule(1, None, None);
        let granted_tasks = tasks.iter().filter(|t| p.grants.contains(t)).count();
        assert_eq!(granted_tasks, 7, "task work takes the rest of the slots");
        assert!(p.grants.contains(&r), "the repay run is granted its share");
        let w = p.waits.get(&tasks[7]).expect("the eighth task waits");
        assert!(
            matches!(w.cause, WaitCause::DebtShare { limit: 3, .. }),
            "{:?}",
            w.cause
        );
    }

    #[test]
    fn idle_queue_lets_debt_use_every_slot() {
        let mut l = budget_ledger(10, 30);
        let rs: Vec<u64> = (1..=10).map(|i| repay(&mut l, i)).collect();
        let p = l.schedule(1, None, None);
        assert!(rs.iter().all(|r| p.grants.contains(r)));
        // Task work that arrives later waits for a free slot, as before.
        let t = task(&mut l, 50);
        assert!(l.schedule(2, None, None).grants.is_empty());
        assert!(l.is_waiting(t));
    }

    #[test]
    fn debt_share_never_below_base_when_busy() {
        // A 10% base share of ten slots is one slot, however much task work waits.
        let mut l = budget_ledger(10, 10);
        for i in 1..=40 {
            task(&mut l, i);
        }
        let r = repay(&mut l, 100);
        let p = l.schedule(1, None, None);
        assert!(p.grants.contains(&r));
        assert_eq!(p.grants.len(), 10);
        // Even a share of 0 percent keeps one unit for debt work.
        let mut z = budget_ledger(10, 0);
        for i in 1..=40 {
            task(&mut z, i);
        }
        let r = repay(&mut z, 100);
        assert!(z.schedule(1, None, None).grants.contains(&r));
    }

    #[test]
    fn debt_share_is_not_held_for_a_debt_blocked_elsewhere() {
        // The only waiting debt run needs a resource that is full, so it cannot take the share.
        let mut l = budget_ledger(10, 30);
        l.set_capacity("dcap", 1, Kind::Pool);
        l.adopt(Needs::of(&[("dcap", 1)]), "#holder", 0);
        let r = l.submit(
            rank(1, 100, 100).repaying(),
            Needs::of(&[("compile", 1), ("dcap", 1)]),
            "#r",
            0,
        );
        let tasks: Vec<u64> = (1..=10).map(|i| task(&mut l, i)).collect();
        let p = l.schedule(1, None, None);
        assert!(!p.grants.contains(&r));
        assert!(tasks.iter().all(|t| p.grants.contains(t)));
    }

    fn suite_ledger(slots: u32) -> Ledger {
        let mut l = Ledger::new();
        l.set_capacity("test-suite", slots, Kind::Machine);
        l.set_landing_keep("test-suite", 1);
        l
    }

    fn suite(l: &mut Ledger, id: u64, rank: Rank) -> u64 {
        l.submit(rank, Needs::of(&[("test-suite", 1)]), &format!("#{id}"), id)
    }

    fn work(id: u64) -> Rank {
        rank(3, id, id)
    }

    fn batch(id: u64) -> Rank {
        rank(3, id, id).landing().unlanded_batch()
    }

    #[test]
    fn one_test_suite_slot_is_kept_for_a_batch_that_has_not_landed() {
        let mut l = suite_ledger(3);
        let held: Vec<u64> = (1..=3).map(|i| suite(&mut l, i, work(i))).collect();
        // A run after a landing ranks as a landing and is not a batch before it lands.
        let post = suite(&mut l, 4, work(4).landing());
        let mine = suite(&mut l, 5, work(5).debt());
        let plan = l.schedule(10, None, None);
        assert_eq!(plan.grants, vec![post, held[0]]);
        assert!(matches!(
            plan.waits.get(&held[1]).map(|w| &w.cause),
            Some(WaitCause::KeptForLanding {
                held: 2,
                limit: 2,
                ..
            })
        ));
        assert!(!l.holds(mine));
        // The kept slot is the batch's at once, past everything that waits.
        let b = suite(&mut l, 6, batch(6));
        assert_eq!(l.schedule(11, None, None).grants, vec![b]);
    }

    #[test]
    fn the_kept_slot_is_released_after_the_idle_bound_and_held_within_it() {
        let mut l = suite_ledger(3);
        l.set_landing_keep_idle(Some(10 * MIN));
        let b = suite(&mut l, 1, batch(1));
        assert_eq!(l.schedule(0, None, None).grants, vec![b]);
        // The batch is seen while it holds, so the bound counts from its last pass.
        assert!(l.schedule(5 * MIN, None, None).grants.is_empty());
        l.release(b);
        let held: Vec<u64> = (2..=4).map(|i| suite(&mut l, i, work(i))).collect();
        assert_eq!(l.schedule(6 * MIN, None, None).grants, held[..2]);
        let plan = l.schedule(15 * MIN - 1, None, None);
        assert!(plan.grants.is_empty());
        let text = explain(&plan.waits[&held[2]], 15 * MIN - 1);
        assert_eq!(
            text,
            "Waiting: the other test-suite units are kept for landing, but no landing batch has \
             waited or run for 9 min; released after 10 min; other work holds 2 of the 2 it may take"
        );
        assert_eq!(l.schedule(15 * MIN, None, None).grants, vec![held[2]]);
    }

    #[test]
    fn a_waiting_batch_keeps_the_slot_however_long_and_is_not_called_idle() {
        let mut l = suite_ledger(3);
        l.set_landing_keep_idle(Some(10 * MIN));
        // The batch waits for something else, and holds nothing.
        l.set_capacity("compile", 0, Kind::Machine);
        l.submit(batch(1), Needs::of(&[("compile", 1)]), "#b", 0);
        let held: Vec<u64> = (2..=4).map(|i| suite(&mut l, i, work(i))).collect();
        assert_eq!(l.schedule(0, None, None).grants, held[..2]);
        let plan = l.schedule(60 * MIN, None, None);
        assert!(plan.grants.is_empty());
        assert_eq!(
            explain(&plan.waits[&held[2]], 60 * MIN),
            "Waiting: the other test-suite units are kept for landing; other work holds 2 of the \
             2 it may take"
        );
    }

    #[test]
    fn idle_bound_zero_never_releases_the_kept_slot() {
        let mut l = suite_ledger(3);
        l.set_landing_keep_idle(Some(0));
        let held: Vec<u64> = (1..=3).map(|i| suite(&mut l, i, work(i))).collect();
        assert_eq!(l.schedule(0, None, None).grants, held[..2]);
        let plan = l.schedule(600 * MIN, None, None);
        assert!(plan.grants.is_empty());
        let text = explain(&plan.waits[&held[2]], 600 * MIN);
        assert!(text.contains("for 600 min; other work"), "{text}");
    }

    #[test]
    fn a_batch_holding_more_than_the_kept_slot_leaves_other_work_its_share() {
        let mut l = suite_ledger(3);
        let b = suite(&mut l, 1, batch(1));
        let a = suite(&mut l, 2, work(2));
        let c = suite(&mut l, 3, work(3));
        assert_eq!(l.schedule(10, None, None).grants, vec![b, a, c]);
    }

    #[test]
    fn nothing_is_kept_below_a_limit_of_three_and_a_live_change_of_the_limit_is_followed() {
        let mut l = suite_ledger(1);
        let a = suite(&mut l, 1, work(1));
        assert_eq!(l.schedule(10, None, None).grants, vec![a]);
        // At 2, other work takes both.
        let b = suite(&mut l, 2, work(2));
        l.set_capacity("test-suite", 2, Kind::Machine);
        assert_eq!(l.schedule(11, None, None).grants, vec![b]);
        // At 3, the third is the batch's.
        let c = suite(&mut l, 3, work(3));
        l.set_capacity("test-suite", 3, Kind::Machine);
        assert_eq!(l.schedule(12, None, None).grants, Vec::<u64>::new());
        assert!(!l.holds(c));
        let d = suite(&mut l, 4, batch(4));
        assert_eq!(l.schedule(13, None, None).grants, vec![d]);
        // Back at 2, nothing is kept: the next unit freed is the waiting work's.
        l.set_capacity("test-suite", 2, Kind::Machine);
        l.release(d);
        l.release(a);
        assert_eq!(l.schedule(14, None, None).grants, vec![c]);
    }

    #[test]
    fn exclusive_and_oversized_requests_and_adopted_holds_work_with_a_kept_slot() {
        let mut l = suite_ledger(3);
        let whole = l.submit(work(1), Needs::exclusive(), "#1", 1);
        assert_eq!(l.schedule(10, None, None).grants, vec![whole]);
        l.release(whole);
        // More than other work may hold together: granted when it is the only one.
        let two = l.submit(work(2), Needs::of(&[("test-suite", 3)]), "#2", 2);
        assert_eq!(l.schedule(11, None, None).grants, vec![two]);
        l.release(two);
        // Adopted holds beyond the share stay; new work waits, a batch's adopted one not counted.
        let one = Needs::of(&[("test-suite", 1)]);
        let theirs = l.adopt(one.clone(), "batch #9", 12);
        l.set_landing_holder(theirs);
        l.adopt(one.clone(), "#4 check", 12);
        let w = suite(&mut l, 3, work(3));
        assert_eq!(l.schedule(13, None, None).grants, vec![w]);
        l.release(w);
        l.adopt(one, "#5 check", 14);
        let x = suite(&mut l, 6, work(6));
        assert_eq!(l.schedule(15, None, None).grants, Vec::<u64>::new());
        assert!(!l.holds(x));
    }

    #[test]
    fn debt_work_waiting_does_not_hold_a_batch_back_from_the_kept_slot() {
        let mut l = suite_ledger(3);
        l.set_debt_share_pct(Some(50));
        let a = suite(&mut l, 1, work(1));
        let c = suite(&mut l, 2, work(2));
        assert_eq!(l.schedule(10, None, None).grants, vec![a, c]);
        suite(&mut l, 3, work(3).debt());
        let b = suite(&mut l, 4, batch(4));
        assert_eq!(l.schedule(11, None, None).grants, vec![b]);
    }
}
