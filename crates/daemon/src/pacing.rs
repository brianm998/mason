// SPDX-License-Identifier: GPL-3.0-or-later

//! Pacing of admissions and resumptions (#1526). Admission used to ask only for a free LLM
//! session, so when agents parked on checks, new tasks filled the freed slots, each built a large
//! context and parked in turn, and all of them came back to be paid for at once. Three things
//! pace that now, none of which stops or shortens a running step:
//!
//! - **The usage window.** When a short window (a day or less) of the account, at the rate it
//!   climbed over the last half hour, runs out before it resets, no new task is admitted (an
//!   urgent one still is, unless the project sets `pace_urgent`).
//! - **The context waiting on checks.** Parked agents' contexts, in tokens, past `park_context`
//!   hold admission; the default `park_extra` is half the limit instead of the whole limit.
//! - **Resumptions.** Agents coming back from a check in a burst take their slots a few at a
//!   time, those whose prompt cache is still warm first.
//!
//! The first two never block the only provider left ([`crate::proxy::pacing_lifted`]).
//!
//! The decisions are pure and take readings and clocks as arguments; the `Daemon` methods gather
//! the facts.

use crate::daemon::{now_ms, Daemon};
use mason_core::{Priority, State, Task};
use mason_engine::World;

/// Only windows this short pace admissions; a weekly window's quota is not spent in a burst.
pub const WINDOW_MAX_SECS: u64 = 86_400;
/// The rate is read over this much of the recent past.
pub const LOOKBACK_SECS: u64 = 1_800;
/// No rate is read from two readings closer than this: the provider reports whole percent, so
/// one step in a short span reads as a huge rate (1% in 49 s was 73%/h on 2026-12-09).
pub const MIN_SPAN_SECS: u64 = 600;
/// No rate is read unless utilization rose by at least this much (3 points) between them.
pub const MIN_RISE: f64 = 0.03;
/// A reading older than this says nothing about the rate now.
pub const FRESH_SECS: u64 = 900;
/// How long a prompt cache is taken to live after its last use where the waiter's stream
/// reported no lifetime.
pub const CACHE_WARM_SECS: u64 = 300;
/// Parked contexts, in tokens, past which nothing new is admitted: ten full 200k windows. With
/// the default `park_extra` (half the limit) this bounds the bill of a burst of returns by
/// size as that bounds it by count.
pub const DEFAULT_PARK_CONTEXT: u64 = 2_000_000;
/// Agents let back in per interval when many return together; the rest wait their turn.
pub const RESUME_BATCH: usize = 3;
/// The interval of a resumption batch, in milliseconds.
pub const RESUME_INTERVAL_MS: u64 = 30_000;

/// Tasks beyond the limit that may be in agent steps while parked, when `park_extra` is not
/// set: half the limit, rounded up. The whole limit let 35 tasks develop against a limit of
/// 16, 8 and 6 on 2026-11-30; half keeps the total to one and a half times the limit.
pub fn default_park_extra(limit: u32) -> u32 {
    limit.div_ceil(2)
}

/// Where one window is heading at its recent rate.
#[derive(Clone, Debug, PartialEq)]
pub struct Pace {
    pub utilization: f64,
    /// Fraction of the window per hour; 0 when it is flat or falling.
    pub rate_per_h: f64,
    /// Epoch seconds the window is full at that rate; `None` when it is not rising.
    pub exhaust_at: Option<u64>,
    pub resets_at: u64,
}

impl Pace {
    /// The window will be spent before it resets.
    pub fn runs_out(&self) -> bool {
        self.utilization >= 1.0 || self.exhaust_at.is_some_and(|e| e < self.resets_at)
    }

    /// "5-hour window at 47%, rising 38%/h: full in 1 h 20 min, before its reset in 3 h".
    pub fn text(&self, label: &str, now: u64) -> String {
        let span = mason_core::usage_text::span;
        let head = format!(
            "{label} at {:.0}%, rising {:.0}%/h",
            self.utilization * 100.0,
            self.rate_per_h * 100.0
        );
        match self.exhaust_at {
            Some(e) if e < self.resets_at => format!(
                "{head}: full in {}, before its reset in {}",
                span(e.saturating_sub(now)),
                span(self.resets_at.saturating_sub(now))
            ),
            Some(_) => format!("{head}: lasts until its reset"),
            None => format!("{head}: not rising"),
        }
    }
}

/// The pace of one window from its readings `(at, utilization)`, oldest first, all of the
/// current reset. `None` when the latest reading is not fresh or no rate can be read.
pub fn pace(points: &[(u64, f64)], resets_at: u64, now: u64) -> Option<Pace> {
    let &(last_at, last_u) = points.last()?;
    if now.saturating_sub(last_at) > FRESH_SECS || resets_at <= now {
        return None;
    }
    let &(first_at, first_u) = points
        .iter()
        .find(|p| last_at.saturating_sub(p.0) <= LOOKBACK_SECS)?;
    if last_at <= first_at {
        return None;
    }
    let rate = (last_u - first_u) / (last_at - first_at) as f64;
    let too_thin = last_at - first_at < MIN_SPAN_SECS || last_u - first_u < MIN_RISE - 1e-9;
    if rate <= 0.0 || too_thin {
        return Some(Pace {
            utilization: last_u,
            rate_per_h: 0.0,
            exhaust_at: None,
            resets_at,
        });
    }
    let left = ((1.0 - last_u).max(0.0) / rate) as u64;
    Some(Pace {
        utilization: last_u,
        rate_per_h: rate * 3600.0,
        exhaust_at: Some(last_at + left),
        resets_at,
    })
}

/// Parked contexts past the cap (`cap` 0 turns it off).
pub fn context_hold(parked_tokens: u64, cap: u64) -> bool {
    cap > 0 && parked_tokens > cap
}

/// An agent waiting to take a session slot back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiter {
    /// The waiter's own number in the gate: two develop attempts share a task number.
    pub ticket: u64,
    pub task: u64,
    /// Epoch ms it was parked.
    pub parked_at: u64,
    /// The cache lifetime its stream reported, in seconds.
    pub ttl_s: Option<u64>,
}

impl Waiter {
    /// Epoch ms its prompt cache lapses.
    fn lapses_at(&self) -> u64 {
        let ttl = self.ttl_s.filter(|t| *t > 0).unwrap_or(CACHE_WARM_SECS);
        self.parked_at.saturating_add(ttl.saturating_mul(1000))
    }
}

/// Which of the waiting agents may go now, by ticket. `recent` is how many were let go in the last
/// interval. While the waiting and the recent together fit one batch, everyone goes; in a burst
/// only what is left of the batch does: warm caches first, the one closest to lapsing ahead,
/// then the cold ones, the longest parked ahead.
pub fn release(waiting: &[Waiter], recent: usize, batch: usize, now_ms: u64) -> Vec<u64> {
    if waiting.len() + recent <= batch {
        return waiting.iter().map(|w| w.ticket).collect();
    }
    let mut order: Vec<&Waiter> = waiting.iter().collect();
    order.sort_by_key(|w| {
        let warm = now_ms < w.lapses_at();
        let since = if warm { w.lapses_at() } else { w.parked_at };
        (!warm, since, w.task, w.ticket)
    });
    order
        .into_iter()
        .take(batch.saturating_sub(recent))
        .map(|w| w.ticket)
        .collect()
}

/// The words for a climbing window on an account that is used all the same.
fn lifted_pace_text(fact: &str) -> String {
    format!("Climbing fast ({fact}); {}", crate::proxy::LIFTED_NOTE)
}

/// The gate's state: who waits, who was let go and has not yet noticed, and when the last ones
/// were let go.
#[derive(Default)]
pub struct ResumeGate {
    pub waiting: Vec<Waiter>,
    /// Tickets let go and not yet noticed.
    granted: std::collections::HashSet<u64>,
    released: Vec<u64>,
    last_ticket: u64,
}

impl ResumeGate {
    /// Join the queue of agents waiting to resume. The ticket is this waiter's own.
    pub fn join(&mut self, task: u64, parked_at: u64, ttl_s: Option<u64>) -> u64 {
        self.last_ticket += 1;
        let ticket = self.last_ticket;
        self.waiting.push(Waiter {
            ticket,
            task,
            parked_at,
            ttl_s,
        });
        ticket
    }

    /// Leave without a slot (the wait is over).
    pub fn leave(&mut self, ticket: u64) {
        self.waiting.retain(|w| w.ticket != ticket);
        self.granted.remove(&ticket);
    }

    /// Is the waiter with `ticket` let go at `now_ms`? When it is, it is forgotten.
    pub fn poll(&mut self, ticket: u64, now_ms: u64, batch: usize, interval_ms: u64) -> bool {
        if self.granted.remove(&ticket) {
            return true;
        }
        self.released
            .retain(|t| now_ms.saturating_sub(*t) < interval_ms);
        for t in release(&self.waiting, self.released.len(), batch, now_ms) {
            self.waiting.retain(|w| w.ticket != t);
            self.granted.insert(t);
            self.released.push(now_ms);
        }
        self.granted.remove(&ticket)
    }
}

impl Daemon {
    /// The account's windows that pace admissions, as `(label, pace)`, from the stored readings.
    pub fn paces(&self, account: &str, now: u64) -> Vec<(String, Pace)> {
        let Some(snap) = self
            .store
            .usage_latest()
            .unwrap_or_default()
            .into_iter()
            .find(|(a, _, _)| a == account)
            .and_then(|(_, _, j)| serde_json::from_str(&j).ok())
            .and_then(|v| crate::usage::snapshot_from_json(&v))
        else {
            return vec![];
        };
        let readings = self
            .store
            .readings_since(now.saturating_sub(LOOKBACK_SECS + FRESH_SECS))
            .unwrap_or_default();
        let mut out = vec![];
        for w in &snap.windows {
            let (Some(len), Some(resets)) = (w.length_secs, w.resets_at) else {
                continue;
            };
            if len > WINDOW_MAX_SECS {
                continue;
            }
            let mut pts: Vec<(u64, f64)> = readings
                .iter()
                .filter(|r| r.account == account && r.window == w.id && r.resets_at == Some(resets))
                .filter_map(|r| r.utilization.map(|u| (r.at, u)))
                .collect();
            if let (Some(at), Some(u)) = (snap.observed_at, w.utilization) {
                if pts.last().is_none_or(|p| p.0 < at) {
                    pts.push((at, u));
                }
            }
            if let Some(p) = pace(&pts, resets, now) {
                out.push((w.label.clone(), p));
            }
        }
        out
    }

    /// Why the account admits nothing new: a window that will run out before it resets.
    pub fn pace_hold(&self, account: &str, now: u64) -> Option<String> {
        self.pace_fact(account, now).map(|fact| {
            format!(
                "Held: usage window will not last ({fact}); new tasks start when the pace allows"
            )
        })
    }

    /// The window that will run out before it resets, as text.
    fn pace_fact(&self, account: &str, now: u64) -> Option<String> {
        self.paces(account, now)
            .into_iter()
            .filter(|(_, p)| p.runs_out())
            .min_by_key(|(_, p)| p.exhaust_at.unwrap_or(0))
            .map(|(label, p)| p.text(&label, now))
    }

    /// Agents of the account parked on checks and the tokens of their contexts (the last
    /// context each reported).
    pub fn parked_context(&self, w: &World, account: &str) -> (u32, u64) {
        let parked = self
            .parked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (mut n, mut tokens) = (0u32, 0u64);
        for t in w.tasks.values() {
            if parked.contains(&t.id) && t.state.is_step() && self.account_of_task(t) == account {
                n += 1;
                tokens += self
                    .store
                    .context_runs_of_task(t.id.0)
                    .unwrap_or_default()
                    .iter()
                    .max_by_key(|c| c.at_ms)
                    .map_or(0, |c| c.final_used);
            }
        }
        (n, tokens)
    }

    /// The account's cap on parked context: the largest `park_context` of its projects, else the
    /// default; 0 is off.
    pub fn park_context_cap(&self, account: &str) -> u64 {
        self.projects()
            .into_iter()
            .filter(|(_, p)| p.account == account)
            .filter_map(|(_, p)| p.park_context)
            .max()
            .unwrap_or(DEFAULT_PARK_CONTEXT)
    }

    /// Why the account admits nothing new for the context waiting on checks.
    pub fn context_hold(&self, w: &World, account: &str) -> Option<String> {
        self.context_fact(w, account)
            .map(|fact| format!("Held: {fact}; new tasks start as they come back"))
    }

    /// The parked context past the account's cap, as text.
    fn context_fact(&self, w: &World, account: &str) -> Option<String> {
        let cap = self.park_context_cap(account);
        if cap == 0 {
            return None;
        }
        let (n, tokens) = self.parked_context(w, account);
        context_hold(tokens, cap).then(|| {
            format!(
                "{n} agents wait on checks with {} tokens of context (cap {})",
                mason_core::usage_text::count(tokens),
                mason_core::usage_text::count(cap)
            )
        })
    }

    /// Is pacing lifted on the account for any project ([`crate::proxy::pacing_lifted`]): is
    /// it used though paced, because the others are out?
    pub fn pace_lifted(&self, account: &str) -> bool {
        let Some(a) = self.accounts.iter().find(|a| a.name == account) else {
            return false;
        };
        let states = self.hold_states();
        self.projects().into_iter().any(|(pid, _)| {
            let req = self.project_request(pid, None);
            crate::proxy::pacing_lifted(&self.accounts, &states, &req, a)
        })
    }

    /// What is said of the account's usage pace: held, or used all the same.
    pub fn pace_words(&self, account: &str, now: u64) -> Option<String> {
        let fact = self.pace_fact(account, now)?;
        if self.pace_lifted(account) {
            Some(lifted_pace_text(&fact))
        } else {
            self.pace_hold(account, now)
        }
    }

    /// What is said of the account's parked context: held, or used all the same.
    fn context_words(&self, w: &World, account: &str) -> Option<String> {
        let fact = self.context_fact(w, account)?;
        if self.pace_lifted(account) {
            Some(format!("{fact}; {}", crate::proxy::LIFTED_NOTE))
        } else {
            self.context_hold(w, account)
        }
    }

    /// What pacing says of the account: its usage pace, else its parked context.
    pub fn pacing_words(&self, w: &World, account: &str, now: u64) -> Option<String> {
        self.pace_words(account, now)
            .or_else(|| self.context_words(w, account))
    }

    /// Why a queued task is held by pacing, if it is. An urgent task is exempt from the usage
    /// pace unless its project sets `pace_urgent`.
    pub fn pacing_hold(&self, w: &World, t: &Task, now: u64) -> Option<String> {
        if t.state != State::Queued {
            return None;
        }
        let account = self.account_of(t.project);
        let exempt = t.priority == Priority::Urgent
            && !self.project(t.project).is_some_and(|p| p.pace_urgent);
        if !exempt {
            if let Some(why) = self.pace_words(account, now) {
                return Some(why);
            }
        }
        self.context_words(w, account)
    }

    /// One line for `mason usage`: rate, projection, live and parked contexts, and why
    /// admission is held.
    pub fn pacing_line(&self, w: &World, account: &str, now: u64) -> String {
        let (working, parked) = self.llm_states(w, account);
        let (_, tokens) = self.parked_context(w, account);
        let mut out = format!(
            "{working} live contexts working, {parked} parked on checks ({} tokens)",
            mason_core::usage_text::count(tokens)
        );
        for (label, p) in self.paces(account, now) {
            out += &format!("; {}", p.text(&label, now));
        }
        if let Some(why) = self.pacing_words(w, account, now) {
            let head = if self.pace_lifted(account) {
                "admission open"
            } else {
                "admission"
            };
            out += &format!("; {head} {}", why.to_lowercase());
        }
        out
    }

    /// Wait until this agent, coming back from a check, may take its session slot again. Many
    /// returning together are let go a few at a time, warm caches first. Gives up when
    /// `wanted` says the wait is over.
    pub fn pace_resume(&self, task: mason_core::TaskId, wanted: &dyn Fn() -> bool) {
        let since = self
            .parked_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&task)
            .unwrap_or_else(now_ms);
        // What the run's stream said its cache lives; none known is the short kind.
        let ttl_s = self
            .world()
            .ok()
            .and_then(|w| w.open_run(task))
            .and_then(|run| crate::longwait::facts(run.0).ttl_s());
        let ticket = self
            .resume_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .join(task.0, since, ttl_s);
        loop {
            let go = self
                .resume_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .poll(ticket, now_ms(), RESUME_BATCH, RESUME_INTERVAL_MS);
            if go {
                return;
            }
            if !wanted() {
                self.resume_gate
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .leave(ticket);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MIN: u64 = 60;

    fn climbing() -> Vec<(u64, f64)> {
        // 2% at 0, 22% six minutes later, 47% at 38 min (the 2026-11-30 morning), sampled.
        vec![
            (0, 0.02),
            (6 * MIN, 0.22),
            (20 * MIN, 0.35),
            (38 * MIN, 0.47),
        ]
    }

    fn held(points: &[(u64, f64)], resets_in: u64) -> bool {
        let now = points.last().unwrap().0;
        pace(points, now + resets_in, now).unwrap().runs_out()
    }

    #[test]
    fn one_whole_percent_step_does_not_hold() {
        let p = pace(&[(0, 0.0), (49, 0.01)], 4 * 3600, 49).unwrap();
        assert!(!p.runs_out(), "{p:?}");
        assert!(p.text("5-hour", 49).contains("not rising"));
        assert!(!held(&[(0, 0.0), (600, 0.01)], 4 * 3600));
    }

    #[test]
    fn a_real_burst_still_holds() {
        assert!(held(&[(0, 0.04), (300, 0.33), (600, 0.63)], 4 * 3600));
    }

    #[test]
    fn a_slow_steady_rise_lasts() {
        assert!(!held(&[(0, 0.10), (900, 0.14)], 4 * 3600));
    }

    #[test]
    fn a_full_window_always_holds() {
        assert!(held(&[(0, 1.0), (49, 1.0)], 4 * 3600));
    }

    #[test]
    fn admission_stops_when_the_window_runs_out_before_the_reset() {
        let now = 38 * MIN;
        let p = pace(&climbing(), now + 4 * 3600, now).unwrap();
        assert!(p.rate_per_h > 0.3, "{p:?}");
        assert!(p.runs_out(), "{p:?}");
        assert!(p.text("5-hour", now).contains("before its reset"));
    }

    #[test]
    fn admission_starts_again_when_it_will_last_or_the_window_resets() {
        let now = 38 * MIN;
        // Reset arrives before the exhaustion time.
        let near = pace(&climbing(), now + 10 * MIN, now).unwrap();
        assert!(!near.runs_out(), "{near:?}");
        // The rate falls once the burst leaves the look-back: flat readings.
        let later = 38 * MIN + 2 * 3600;
        let flat = vec![(later - 20 * MIN, 0.5), (later, 0.5)];
        let p = pace(&flat, later + 3 * 3600, later).unwrap();
        assert!(!p.runs_out());
        assert_eq!(p.exhaust_at, None);
        // A stale reading says nothing; a reset window has no pace.
        assert_eq!(pace(&climbing(), now + 4 * 3600, now + 3600), None);
        assert_eq!(pace(&climbing(), now - 1, now), None);
    }

    #[test]
    fn a_full_window_runs_out() {
        let p = pace(&[(0, 1.0), (60, 1.0)], 10_000, 60).unwrap();
        assert!(p.runs_out());
    }

    #[test]
    fn the_parked_context_cap_holds_admission() {
        assert!(!context_hold(2_000_000, 2_000_000));
        assert!(context_hold(2_000_001, 2_000_000));
        assert!(!context_hold(u64::MAX, 0), "0 turns it off");
    }

    #[test]
    fn the_default_park_extra_is_half_the_limit() {
        assert_eq!(default_park_extra(16), 8);
        assert_eq!(default_park_extra(5), 3);
        assert_eq!(default_park_extra(1), 1);
        assert_eq!(default_park_extra(0), 0);
    }

    fn w(task: u64, age_s: u64, now: u64) -> Waiter {
        Waiter {
            ticket: task,
            task,
            parked_at: now - age_s * 1000,
            ttl_s: None,
        }
    }

    #[test]
    fn a_few_returns_all_go() {
        let now = 10_000_000;
        assert_eq!(release(&[w(1, 5, now), w(2, 900, now)], 0, 3, now).len(), 2);
    }

    #[test]
    fn a_burst_goes_in_batches_warm_first() {
        let now = 10_000_000;
        // Tasks 1..=5: 3 and 5 are warm (under 5 min), 1, 2 and 4 are cold.
        let mut gate = ResumeGate::default();
        // Joined in task order, so each ticket is its task's number.
        for (t, age) in [(1, 3000), (2, 2000), (3, 100), (4, 4000), (5, 10)] {
            assert_eq!(gate.join(t, now - age * 1000, None), t);
        }
        let batch = 3;
        let interval = 30_000;
        // The first batch: the two warm ones, then the longest parked.
        assert!(gate.poll(3, now, batch, interval));
        assert!(gate.poll(5, now, batch, interval));
        assert!(gate.poll(4, now, batch, interval));
        assert!(!gate.poll(1, now, batch, interval), "the batch is spent");
        assert!(!gate.poll(2, now + 1000, batch, interval));
        // The next interval lets the rest go.
        assert!(gate.poll(1, now + interval, batch, interval));
        assert!(gate.poll(2, now + interval, batch, interval));

        // With the lifetimes the streams reported: an hour keeps 1, 2 and 4 warm; 3, with
        // none, is cold at ten minutes. Of the warm, the nearest to lapsing goes first.
        let now = 10_000_000_000;
        let mut gate = ResumeGate::default();
        for (t, age, ttl) in [
            (1, 1000, Some(3600)),
            (2, 3000, Some(3600)),
            (3, 600, None),
            (4, 3500, Some(3600)),
            (5, 100, None),
        ] {
            assert_eq!(gate.join(t, now - age * 1000, ttl), t);
        }
        // 4 lapses in 100 s, 5 in 200 s, 2 in 600 s, 1 in 2600 s; 3 is cold.
        for t in [4, 5, 2] {
            assert!(gate.poll(t, now, batch, interval), "{t}");
        }
        assert!(!gate.poll(1, now, batch, interval));
        assert!(!gate.poll(3, now, batch, interval));
    }

    #[test]
    fn leaving_forgets_the_waiter() {
        let mut gate = ResumeGate::default();
        let ticket = gate.join(1, 0, None);
        gate.leave(ticket);
        assert!(gate.waiting.is_empty());
    }

    #[test]
    fn two_waiters_of_one_task_are_both_let_go() {
        let mut gate = ResumeGate::default();
        let (a, b) = (gate.join(7, 0, None), gate.join(7, 0, None));
        assert_ne!(a, b);
        assert!(gate.poll(a, 0, 3, 30_000));
        assert!(gate.poll(b, 0, 3, 30_000));
    }

    #[test]
    fn a_waiter_whose_wait_is_over_leaves_the_gate() {
        let mut gate = ResumeGate::default();
        let (a, b) = (gate.join(7, 0, None), gate.join(7, 0, None));
        gate.leave(a);
        assert_eq!(gate.waiting.len(), 1, "the other waiter of the task stays");
        assert!(gate.poll(b, 0, 3, 30_000));
        assert!(!gate.poll(a, 0, 3, 30_000));
    }
}
