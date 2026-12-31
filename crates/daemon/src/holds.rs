// SPDX-License-Identifier: GPL-3.0-or-later

//! Account-wide holds (DESIGN Part 6): "A usage limit or outage is a
//! provider-wide hold, never a failure: affected tasks wait with no time
//! charged, you're told once, and they resume at the reset."
//!
//! A hold lives in the store (so a restart keeps it) and is about one
//! account. While it is in force no new agent session on that account is
//! granted; sessions already running carry on. It ends at the reset the
//! provider gave, or, when there is none we can read, by a probe: one session
//! at a time, tried again on a backoff that doubles from `hold_retry` up to 30
//! minutes. Reset texts that name a zone we cannot resolve count as no reset
//! (decision 0049). Once that probe is due and nobody runs it, the proxy may send a
//! task to the account again, and that task claims the probe; a `limit` hold also
//! lifts when the reset in the last usage snapshot passes (decision 4261).
//!
//! Kinds: `limit` (a usage limit), `outage` (the provider is down), `credentials`
//! (the agent cannot authenticate; probed like an outage, raises the `credentials`
//! alert, and `mason account release` clears it at once), `overage`
//! (the plan's own limit is reached while extra billing would carry on and the
//! owner chose `hold`), `budget` (an api account reached `monthly_budget_usd`)
//! and `manual` (the owner held it). `credits` (a credits account used up its prepaid
//! amount for the cycle) ends by itself on the next cycle day. `budget` and `manual` end only when the
//! owner releases the account (or, for a manual hold given a duration, when it
//! runs out). `stopped` (task 4779: the owner stopped the local model's server) is no outage:
//! nothing alerts or probes it on the backoff, and it ends when the server answers again. A
//! pause in force at the stop, or made during it, is kept inside it and comes back then.

use crate::attention::intervene;
use crate::daemon::{now_ms, Daemon};
use crate::providers::{Account, Billing, Overage as OveragePolicy};
use mason_adapter_api::{OverageState, UsageSnapshot, Window, WindowState};
use mason_adapters::runner::HoldReason;
use mason_core::reset_text::{self, ResetAt};
use mason_core::usage_text as words;
use mason_store::AccountHold;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The longest wait between probes.
pub const BACKOFF_CAP_MS: u64 = 30 * 60 * 1000;
/// A probe session that has neither ended nor been released by now is forgotten.
const PROBE_STALE: Duration = Duration::from_secs(3600);

/// Who is trying an account again, and since when.
#[derive(Default)]
pub struct Probes(Mutex<HashMap<String, (u64, Instant)>>);

impl Probes {
    fn claim(&self, account: &str, task: u64) -> bool {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match m.get(account) {
            Some((t, at)) if *t != task && at.elapsed() < PROBE_STALE => false,
            _ => {
                m.insert(account.to_string(), (task, Instant::now()));
                true
            }
        }
    }

    pub(crate) fn owner(&self, account: &str) -> Option<u64> {
        let m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.get(account)
            .filter(|(_, at)| at.elapsed() < PROBE_STALE)
            .map(|(t, _)| *t)
    }

    fn release(&self, account: &str, task: u64) {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if m.get(account).is_some_and(|(t, _)| *t == task) {
            m.remove(account);
        }
    }

    fn release_task(&self, task: u64) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (t, _)| *t != task);
    }

    fn clear(&self, account: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(account);
    }

    /// How many probes are in flight (tests).
    pub fn in_flight(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// What the gate says to a task about to start a session.
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    Open,
    /// Wait; this is what to show.
    Wait(String),
    /// Go, as the one probe session for the account.
    Probe,
}

// ---- pure parts ----

/// The next wait between probes: `base` the first time, then double, to the cap.
pub fn next_backoff(prev_ms: u64, base_ms: u64) -> u64 {
    let base = base_ms.max(1);
    if prev_ms == 0 {
        base.min(BACKOFF_CAP_MS.max(base))
    } else {
        prev_ms.saturating_mul(2).min(BACKOFF_CAP_MS.max(base))
    }
}

/// "Tue 09:00" in the machine's local zone at that instant ("... UTC" when that zone is UTC).
pub fn when(at_secs: u64) -> String {
    let ms = at_secs.saturating_mul(1000);
    when_tz(at_secs, crate::localtime::offset_min_at(ms))
}

/// [`when`] at an explicit offset from UTC in minutes.
pub fn when_tz(at_secs: u64, tz_min: i32) -> String {
    mason_core::local_time::day_hm(at_secs.saturating_mul(1000), tz_min)
}

/// What the readings in one window say will happen at the recent rate.
/// `points` are `(at, utilization)` of that window, oldest first. `None` unless
/// utilization was reported at two different times.
pub fn projection(points: &[(u64, f64)], resets_at: u64, now: u64) -> Option<String> {
    if points.len() < 2 {
        return None;
    }
    let (a, b) = (points[points.len() - 2], points[points.len() - 1]);
    if b.0 <= a.0 {
        return None;
    }
    let rate = (b.1 - a.1) / (b.0 - a.0) as f64;
    if rate <= 0.0 {
        return Some("it is not rising at the recent rate".into());
    }
    let left = ((1.0 - b.1).max(0.0) / rate) as u64;
    let hit = b.0 + left;
    if hit >= resets_at {
        Some("at the recent rate it will not reach the limit before the reset".into())
    } else {
        Some(format!(
            "at the recent rate it reaches the limit in {}, before the reset",
            words::span(hit.saturating_sub(now))
        ))
    }
}

fn label_of(kind: &str) -> &'static str {
    match kind {
        "outage" => "provider outage",
        "credentials" => "not logged in",
        "overage" => "plan limit reached (extra billing held)",
        "budget" => "monthly budget reached",
        "credits" => "prepaid credits used up",
        "manual" => "held by the owner",
        STOPPED => STOPPED_WHY,
        _ => "usage limit",
    }
}

/// Why and until when, as one phrase: "weekly limit, resets Tue 09:00 (in 2 d 3 h)".
pub fn describe(h: &AccountHold, now_ms: u64) -> String {
    describe_with(h, now_ms, None)
}

/// [`describe`], told which task (if any) is running the account's probe now.
pub fn describe_with(h: &AccountHold, now_ms: u64, probe_owner: Option<u64>) -> String {
    let now = now_ms / 1000;
    // Its check is due and nobody runs it: no time left to name.
    let due = now_ms >= h.probe_ms && probe_owner.is_none();
    let why = if h.why.is_empty() {
        label_of(&h.kind)
    } else {
        &h.why
    };
    match h.until_ms {
        Some(u) if u / 1000 > now => format!(
            "{why}, resets {} (in {})",
            when(u / 1000),
            words::span(u / 1000 - now)
        ),
        Some(_) => format!("{why}, reset due"),
        None if h.kind == STOPPED => {
            format!("{why}; `mason provider start {}` starts it", h.account)
        }
        None if h.kind == "budget" => format!(
            "{why}; raise the budget or `mason account release {}`",
            h.account
        ),
        None if h.kind == "manual" => {
            format!("{why}; `mason provider resume {}` lifts it", h.account)
        }
        None => {
            let next = h.probe_ms.saturating_sub(now_ms) / 1000;
            if h.kind == "credentials" {
                match probe_owner {
                    Some(t) => format!(
                        "{why}; renew the token in claude.env or log in again (`claude /login`); checking now with task #{t}; `mason account release {}` lifts it now",
                        h.account
                    ),
                    None => format!(
                        "{why}; logging in (`claude /login`) does not lift it: the hold lifts at the next successful check ({}), or `mason account release {}` now",
                        if due {
                            "the next session will try it".to_string()
                        } else {
                            format!("in {}", words::span(next))
                        },
                        h.account
                    ),
                }
            } else if let Some(t) = probe_owner {
                format!("{why}, checking now with task #{t}")
            } else if due {
                let unknown = if h.kind == "outage" {
                    ""
                } else {
                    ", reset time unknown"
                };
                format!("{why}{unknown}, the next session will try it")
            } else if h.kind == "outage" {
                format!("{why}, trying again in {}", words::span(next))
            } else {
                format!(
                    "{why}, reset time unknown, trying again in {}",
                    words::span(next)
                )
            }
        }
    }
}

/// The text a waiting task shows.
pub fn waiting_text(h: &AccountHold, now_ms: u64, probe_owner: Option<u64>) -> String {
    format!(
        "waiting for {}: {}",
        h.account,
        describe_with(h, now_ms, probe_owner)
    )
}

fn alert_kind(kind: &str) -> &'static str {
    match kind {
        "outage" => "provider_outage",
        "credentials" => "credentials",
        "overage" => "provider_overage",
        "budget" | "credits" => "provider_budget",
        "manual" => "provider_hold",
        _ => "provider_limit",
    }
}

// ---- the store, with the account's own rules ----

pub fn hold_of(d: &Daemon, account: &str) -> Option<AccountHold> {
    d.store
        .account_holds()
        .unwrap_or_default()
        .into_iter()
        .find(|h| h.account == account)
}

fn account_of<'a>(d: &'a Daemon, name: &str) -> Option<&'a Account> {
    d.accounts.iter().find(|a| a.name == name)
}

fn changed(d: &Daemon) {
    crate::attention::sync_alerts(d);
    d.poke();
}

/// Hold the account, or extend what is there. `prober`: the session reporting
/// this is the account's probe, so an unreadable reset means "still refused":
/// the backoff doubles.
fn put(
    d: &Daemon,
    account: &str,
    kind: &str,
    why: &str,
    until_ms: Option<u64>,
    prober: bool,
    by: &str,
) {
    let now = now_ms();
    let base = d.cfg.hold_retry.as_millis() as u64;
    let old = hold_of(d, account);
    let new = match old {
        None => AccountHold {
            account: account.into(),
            kind: kind.into(),
            why: why.into(),
            since_ms: now,
            until_ms,
            backoff_ms: if until_ms.is_some() {
                0
            } else {
                next_backoff(0, base)
            },
            probe_ms: if until_ms.is_some() {
                0
            } else {
                now + next_backoff(0, base)
            },
            by: by.into(),
        },
        Some(e) => {
            // The owner's holds and the budget are the owner's to lift.
            if matches!(e.kind.as_str(), "manual" | "budget" | "credits" | STOPPED)
                && e.kind != kind
            {
                return;
            }
            match until_ms {
                Some(u) => AccountHold {
                    kind: kind.into(),
                    why: why.into(),
                    until_ms: Some(e.until_ms.map_or(u, |o| o.max(u))),
                    backoff_ms: 0,
                    probe_ms: 0,
                    ..e
                },
                None if prober && e.until_ms.is_none() => {
                    let b = next_backoff(e.backoff_ms, base);
                    AccountHold {
                        kind: kind.into(),
                        why: why.into(),
                        backoff_ms: b,
                        probe_ms: now + b,
                        ..e
                    }
                }
                // A running session saying it was refused changes nothing about
                // a hold already in force.
                None => return,
            }
        }
    };
    if hold_of(d, account).as_ref() == Some(&new) {
        return;
    }
    if let Err(e) = d.store.put_account_hold(new) {
        tracing::warn!(account, "cannot store the account hold: {e}");
        return;
    }
    changed(d);
}

/// A session on `account` ended in a hold: hold the account.
pub fn observe_end(d: &Daemon, account: &str, task: u64, reason: &HoldReason) {
    let prober = d.probes.owner(account) == Some(task);
    match reason {
        HoldReason::UsageLimit { resets_at } => {
            let until = resets_at
                .as_deref()
                .and_then(|t| match reset_text::parse(t, now_ms() / 1000) {
                    ResetAt::At(s) => Some(s * 1000),
                    ResetAt::Unknown => None,
                })
                // A reset already past (a stale text) is no reset.
                .filter(|u| *u > now_ms());
            put(
                d,
                account,
                "limit",
                "usage limit",
                until,
                prober,
                "pipeline",
            );
        }
        HoldReason::ProviderDown { .. } => {
            put(
                d,
                account,
                "outage",
                "provider outage",
                None,
                prober,
                "pipeline",
            );
        }
        HoldReason::CreditsExhausted { .. } => {
            hold_credits(d, account, now_ms(), "the credit balance is too low");
        }
        HoldReason::NotLoggedIn { .. } => {
            put(
                d,
                account,
                "credentials",
                "the agent is not logged in",
                None,
                prober,
                "pipeline",
            );
        }
    }
}

/// A snapshot arrived: hold on what it says, warn on what it nears.
pub fn on_snapshot(d: &Daemon, account: &str, s: &UsageSnapshot) {
    let Some(a) = account_of(d, account) else {
        return;
    };
    let now = now_ms();
    if let Some(b) = &s.blocked {
        let until = b.until.map(|u| u * 1000).filter(|u| *u > now);
        // A block with a reset in the past is stale news.
        if b.until.is_none() || until.is_some() {
            let why = blocked_why(s, b);
            put(d, account, "limit", &why, until, false, "pipeline");
        }
    }
    if a.overage == OveragePolicy::Hold && s.overage.state == OverageState::InUse {
        let full: Vec<&Window> = s.windows.iter().filter(|w| at_limit(w)).collect();
        if !full.is_empty() {
            let until = full
                .iter()
                .map(|w| w.resets_at)
                .collect::<Option<Vec<_>>>()
                .and_then(|v| v.into_iter().max())
                .map(|u| u * 1000)
                .filter(|u| *u > now);
            let label = full[0].label.clone();
            put(
                d,
                account,
                "overage",
                &format!("{label} limit reached, extra billing held"),
                until,
                false,
                "pipeline",
            );
        }
    }
    warn(d, a, s);
}

fn at_limit(w: &Window) -> bool {
    w.state == WindowState::Blocked || w.utilization.is_some_and(|u| u >= 1.0)
}

fn blocked_why(s: &UsageSnapshot, b: &mason_adapter_api::Blocked) -> String {
    use mason_adapter_api::BlockedWhy;
    match &b.why {
        BlockedWhy::Window(id) => {
            let l = s
                .windows
                .iter()
                .find(|w| &w.id == id)
                .map_or(id.as_str(), |w| w.label.as_str());
            format!("{l} limit")
        }
        BlockedWhy::OverageUsedUp => "overage used up".into(),
        BlockedWhy::AccountDisabled(w) => format!("account disabled ({w})"),
        BlockedWhy::RateLimit => "rate limit".into(),
        BlockedWhy::Unreported(_) => "usage limit".into(),
    }
}

/// One warning per window per reset, once a window passes `warn_at`.
fn warn(d: &Daemon, a: &Account, s: &UsageSnapshot) {
    if a.billing != Billing::Subscription {
        return;
    }
    let now = now_ms();
    let mut any = false;
    for w in &s.windows {
        let (Some(u), Some(r)) = (w.utilization, w.resets_at) else {
            continue;
        };
        if u >= a.warn_at && !at_limit(w) && r * 1000 > now {
            if let Ok(true) = d.store.note_warning(&a.name, &w.id, r, now) {
                any = true;
            }
        }
    }
    if any {
        changed(d);
    }
}

/// Spend against the budget of an api account, after tokens were recorded.
pub fn check_budget(d: &Daemon, account: &str) {
    let Some(a) = account_of(d, account) else {
        return;
    };
    let (Billing::Api, Some(budget)) = (a.billing, a.monthly_budget_usd) else {
        return;
    };
    let now = now_ms();
    let start = crate::usage::month_start(now / 1000);
    let spent: f64 = d
        .store
        .usage_runs_since(start)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.account == account)
        .filter_map(|r| r.cost_usd)
        .sum();
    let next_month = crate::usage::month_start(start + 32 * 86400);
    if spent >= budget {
        let waived = d
            .store
            .warnings()
            .unwrap_or_default()
            .iter()
            .any(|(ac, w, r)| ac == account && w == WAIVED && *r == next_month);
        if !waived {
            put(
                d,
                account,
                "budget",
                &format!("monthly budget ${budget:.2} reached (${spent:.2} spent)"),
                None,
                false,
                "pipeline",
            );
        }
    } else if spent >= a.warn_at * budget
        && matches!(
            d.store.note_warning(account, BUDGET_WARN, next_month, now),
            Ok(true)
        )
    {
        changed(d);
    }
}

/// Spend against the prepaid amount of a credits account this cycle, after tokens were
/// recorded: warn at `warn_at`, hold until the next cycle day at the amount.
pub fn check_credits(d: &Daemon, account: &str) {
    check_credits_at(d, account, now_ms());
}

/// [`check_credits`] at `now_ms` (the tests inject the clock).
pub fn check_credits_at(d: &Daemon, account: &str, now_ms: u64) {
    let Some(a) = account_of(d, account) else {
        return;
    };
    let (Billing::Credits, Some(amount)) = (a.billing, a.monthly_credit_usd) else {
        return;
    };
    let day = a.cycle_day.unwrap_or(1);
    let now = now_ms / 1000;
    let start = crate::usage::cycle_start(now, day);
    let next = crate::usage::next_cycle(now, day);
    let spent: f64 = d
        .store
        .usage_runs_since(start)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.account == account)
        .filter_map(|r| r.cost_usd)
        .sum();
    if spent >= amount {
        hold_credits(
            d,
            account,
            now_ms,
            &format!("prepaid credits ${amount:.2} used up (${spent:.2} spent)"),
        );
    } else if spent >= a.warn_at * amount
        && matches!(
            d.store.note_warning(account, CREDITS_WARN, next, now_ms),
            Ok(true)
        )
    {
        changed(d);
    }
}

/// Hold a credits account until its next cycle day.
fn hold_credits(d: &Daemon, account: &str, now_ms: u64, why: &str) {
    let day = account_of(d, account)
        .and_then(|a| a.cycle_day)
        .unwrap_or(1);
    let next = crate::usage::next_cycle(now_ms / 1000, day);
    put(
        d,
        account,
        "credits",
        why,
        Some(next * 1000),
        false,
        "pipeline",
    );
}

const CREDITS_WARN: &str = "credits";
const WAIVED: &str = "budget-waived";
const BUDGET_WARN: &str = "budget";

// ---- the gate ----

/// Is the hold still in force at `now_ms`? A hold with an end time stops being in force once
/// that time has passed, even while its store row is still there (the gate clears the row only
/// when a task reaches it). One without an end time (a probe, a manual release, a budget) stays
/// until it is lifted. The proxy, the side-session check and the alerts all ask this, so a
/// stale row cannot keep an account out of use: the expired-hold deadlock.
pub fn in_force(h: &AccountHold, now_ms: u64) -> bool {
    h.until_ms.is_none_or(|u| u > now_ms)
}

/// Is the hold's check due at `now_ms`: it has no end time, it is not the owner's to lift and
/// the backoff has passed?
fn check_due(h: &AccountHold, now_ms: u64) -> bool {
    h.until_ms.is_none()
        && !matches!(h.kind.as_str(), "manual" | "budget" | STOPPED)
        && now_ms >= h.probe_ms
}

/// Is the account waiting for a session to check it: its check is due and `probing` (the task
/// running the probe) is nobody?
pub fn awaiting_check(h: &AccountHold, now_ms: u64, probing: Option<u64>) -> bool {
    check_due(h, now_ms) && probing.is_none()
}

/// Does the hold keep the account out of the proxy's choice at `now_ms`? As [`in_force`],
/// except that an account waiting for its check is offered: otherwise, once every task has
/// moved elsewhere, nobody would check it and it would stay held for good.
pub fn kept_from_routing(h: &AccountHold, now_ms: u64, probing: Option<u64>) -> bool {
    in_force(h, now_ms) && !awaiting_check(h, now_ms, probing)
}

/// `task` is being sent to `account` (admitted or moved there): if the account's check is due,
/// claim it now, so no other task is sent to the unverified account. `false` when another task
/// holds the probe.
pub fn claim_check(d: &Daemon, account: &str, task: u64, now: u64) -> bool {
    match hold_of(d, account) {
        Some(h) if check_due(&h, now) => d.probes.claim(account, task),
        _ => true,
    }
}

/// Give back a claim made for a task that is not going to the account after all.
pub fn unclaim(d: &Daemon, account: &str, task: u64) {
    d.probes.release(account, task);
}

/// The reset (ms) the snapshot names for its fullest window of a day or less.
fn short_window_reset_ms(s: &UsageSnapshot) -> Option<u64> {
    s.windows
        .iter()
        .filter(|w| w.length_secs.is_some_and(|l| l <= 86_400))
        .filter_map(|w| Some((w.utilization?, w.resets_at?)))
        .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, r)| r.saturating_mul(1000))
}

/// Clear a `limit` hold with no reset time when the last stored usage snapshot names a reset
/// that has passed since the hold began. Asks the provider nothing.
fn lift_at_window_reset(d: &Daemon, h: &AccountHold, now: u64) -> bool {
    if h.kind != "limit" || h.until_ms.is_some() {
        return false;
    }
    let reset = d
        .store
        .usage_latest()
        .unwrap_or_default()
        .into_iter()
        .find(|(a, _, _)| *a == h.account)
        .and_then(|(_, _, j)| serde_json::from_str(&j).ok())
        .and_then(|v| crate::usage::snapshot_from_json(&v))
        .and_then(|s| short_window_reset_ms(&s));
    let passed = reset.is_some_and(|r| r > h.since_ms && r <= now);
    if !passed || !d.store.clear_account_hold(&h.account).unwrap_or(false) {
        return false;
    }
    d.probes.clear(&h.account);
    changed(d);
    true
}

/// Lift every hold whose window reset has passed, and name the accounts that wait for a
/// session to check them. `true` first: a hold was lifted.
pub fn due_accounts(d: &Daemon, now: u64) -> (bool, Vec<String>) {
    let mut lifted = false;
    let mut waiting = vec![];
    for h in d.store.account_holds().unwrap_or_default() {
        if lift_at_window_reset(d, &h, now) {
            lifted = true;
        } else if awaiting_check(&h, now, d.probes.owner(&h.account)) {
            waiting.push(h.account);
        }
    }
    (lifted, waiting)
}

/// May `task` start a session on `account`? Claims the probe when it is due.
pub fn gate(d: &Daemon, account: &str, task: u64) -> Gate {
    if let Some(g) = local_model_gate(d, account) {
        return g;
    }
    gate_at(d, account, task, now_ms())
}

/// [`gate`] at `now` (the tests inject the clock).
pub fn gate_at(d: &Daemon, account: &str, task: u64, now: u64) -> Gate {
    let Some(h) = hold_of(d, account) else {
        return Gate::Open;
    };
    match h.until_ms {
        Some(u) if now < u => return Gate::Wait(waiting_text(&h, now, d.probes.owner(account))),
        Some(_) => {
            // The reset has come: release the account.
            if d.store.clear_account_hold(account).unwrap_or(false) {
                d.probes.clear(account);
                changed(d);
            }
            return Gate::Open;
        }
        None => {}
    }
    if lift_at_window_reset(d, &h, now) {
        return Gate::Open;
    }
    if !check_due(&h, now) {
        return Gate::Wait(waiting_text(&h, now, d.probes.owner(account)));
    }
    if d.probes.claim(account, task) {
        Gate::Probe
    } else {
        Gate::Wait(waiting_text(&h, now, d.probes.owner(account)))
    }
}

/// A local model account (task 1635) is asked before a session is admitted: does the server
/// answer and have the model? Unreachable is an `outage` hold, asked again on the usual
/// backoff (one cheap request, not a session). `None`: not a local account, or it answers and
/// the ordinary gate carries on.
fn local_model_gate(d: &Daemon, account: &str) -> Option<Gate> {
    let a = account_of(d, account)?;
    let place = crate::localmodel::place(d, a)?;
    let old = hold_of(d, account);
    let now = now_ms();
    if let Some(h) = &old {
        // Another kind of hold is the ordinary gate's; an outage waits for its next probe.
        if h.kind != "outage" || now < h.probe_ms {
            return None;
        }
    }
    // A server just started is not out because it does not answer yet (task 4779).
    if old.is_none() && crate::localservice::is_starting(d, account) {
        return Some(Gate::Wait(format!(
            "waiting for {account}: its model server is starting"
        )));
    }
    let asked = place.and_then(|p| crate::localmodel::probe(&p.endpoint, p.server, &p.model));
    match asked {
        Ok(()) => {
            // The hold as it is now: the owner may have stopped the server during the probe.
            if old.is_some()
                && hold_of(d, account).is_some_and(|h| h.kind == "outage")
                && d.store.clear_account_hold(account).unwrap_or(false)
            {
                d.probes.clear(account);
                changed(d);
            }
            None
        }
        Err(why) => {
            put(d, account, "outage", &why, None, true, "pipeline");
            let h = hold_of(d, account)?;
            Some(Gate::Wait(waiting_text(&h, now, None)))
        }
    }
}

// ---- side sessions (task 2930) ----

/// The side sessions a task or a batch causes, apart from its own steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideKind {
    Conflict,
    Fix,
    Challenge,
    Refine,
    Critic,
    Validate,
}

impl SideKind {
    pub fn name(self) -> &'static str {
        match self {
            SideKind::Conflict => "conflict",
            SideKind::Fix => "fix",
            SideKind::Challenge => "challenge",
            SideKind::Refine => "refine",
            SideKind::Critic => "critic",
            SideKind::Validate => "validate",
        }
    }

    /// Validation is on the task's critical path: it waits at the gate. The others defer.
    pub fn waits(self) -> bool {
        matches!(self, SideKind::Validate)
    }
}

/// Is the account held at `now` for a side session? The words say why. A hold whose reset has
/// passed is open (the ordinary gate clears it); a side session never claims a probe.
pub fn side_held_at(d: &Daemon, account: &str, now: u64) -> Option<String> {
    let h = hold_of(d, account)?;
    in_force(&h, now).then(|| waiting_text(&h, now, d.probes.owner(account)))
}

/// One side session that passed the gate: it records its end and tokens against the account and
/// the task's budget.
pub struct SideSession {
    pub kind: SideKind,
    pub account: String,
    pub task: Option<u64>,
    guard: Option<std::sync::Arc<crate::task_budget::Guard>>,
}

/// Why a side session did not start: the account is held (the words say how), or the task's
/// budget is reached.
pub fn side_session(
    d: &Daemon,
    account: &str,
    task: Option<u64>,
    kind: SideKind,
) -> Result<SideSession, String> {
    side_session_with(d, account, task, kind, std::time::Duration::from_secs(5))
}

/// [`side_session`] with the poll interval of a waiting kind (the tests shorten it).
pub fn side_session_with(
    d: &Daemon,
    account: &str,
    task: Option<u64>,
    kind: SideKind,
    poll: std::time::Duration,
) -> Result<SideSession, String> {
    while let Some(why) = side_held_at(d, account, now_ms()) {
        if !kind.waits() {
            return Err(format!("{}: {why}", kind.name()));
        }
        if let Some(t) = task {
            if crate::task_budget::over(d, mason_core::TaskId(t)).is_some() {
                return Err(format!("{}: the task's budget is reached", kind.name()));
            }
        }
        std::thread::sleep(poll);
    }
    let guard = task.map(|t| crate::task_budget::Guard::for_task(d, mason_core::TaskId(t)));
    Ok(SideSession {
        kind,
        account: account.into(),
        task,
        guard,
    })
}

impl SideSession {
    /// The token sink of the session: the task budget's guard (none for a session of no task).
    pub fn sink(&self, d: &std::sync::Arc<Daemon>) -> Option<mason_adapter_api::TokensSink> {
        let guard = self.guard.clone()?;
        let d = d.clone();
        Some(std::sync::Arc::new(move |stream, t| {
            guard.watch(&d, stream, t)
        }))
    }

    /// The session ended in a provider hold: hold the account, as a step's session does.
    pub fn ended_hold(&self, d: &Daemon, reason: &HoldReason) {
        observe_end(d, &self.account, self.task.unwrap_or(0), reason);
    }

    /// Keep the session's tokens under the task and look at the account's budget.
    pub fn record(
        &self,
        d: &Daemon,
        project: &str,
        key: &str,
        model: Option<&str>,
        elapsed_ms: u64,
        tokens: &mason_adapters::runner::TokenTotals,
    ) {
        let Some(task) = self.task else {
            return;
        };
        let adapter = account_of(d, &self.account)
            .map(|a| crate::providers::adapter_name(a.adapter))
            .unwrap_or_default();
        let who = crate::usage::Attempt {
            key,
            task,
            project,
            step: self.kind.name(),
            account: &self.account,
            model,
            adapter,
            elapsed_ms,
        };
        crate::usage::record_tokens(d, &who, tokens);
        check_budget(d, &self.account);
    }
}

/// The provider hold an agent's outcome stands for, if it is one.
pub fn hold_reason_of(o: &mason_adapter_api::Outcome) -> Option<HoldReason> {
    use mason_adapter_api::Outcome as O;
    match o {
        O::UsageLimit { resets_at } => Some(HoldReason::UsageLimit {
            resets_at: resets_at.clone(),
        }),
        O::ProviderDown { detail } => Some(HoldReason::ProviderDown {
            detail: detail.clone(),
        }),
        O::NotLoggedIn { detail } => Some(HoldReason::NotLoggedIn {
            detail: detail.clone(),
        }),
        O::CreditsExhausted { detail } => Some(HoldReason::CreditsExhausted {
            detail: detail.clone(),
        }),
        _ => None,
    }
}

/// The probe's session got a real answer from the provider: lift the hold now.
pub fn probe_ok(d: &Daemon, account: &str, task: u64) {
    if d.probes.owner(account) != Some(task) {
        return;
    }
    d.probes.release(account, task);
    if let Some(h) = hold_of(d, account) {
        if !matches!(h.kind.as_str(), "manual" | "budget" | STOPPED)
            && d.store.clear_account_hold(account).unwrap_or(false)
        {
            changed(d);
        }
    }
}

/// A session that went through the gate has ended. If it was the probe and
/// the provider did not refuse it, the hold is over.
pub fn session_ended(d: &Daemon, account: &str, task: u64, refused: bool) {
    if d.probes.owner(account) != Some(task) {
        return;
    }
    d.probes.release(account, task);
    if !refused {
        if let Some(h) = hold_of(d, account) {
            if !matches!(h.kind.as_str(), "manual" | "budget" | STOPPED)
                && d.store.clear_account_hold(account).unwrap_or(false)
            {
                changed(d);
            }
        }
    }
}

/// The task's job is over: it holds no probe.
pub fn task_done(d: &Daemon, task: u64) {
    d.probes.release_task(task);
}

// ---- the owner ----

pub fn release(d: &Daemon, account: &str, who: &str) -> Result<bool, String> {
    let a = account_of(d, account).ok_or_else(|| format!("no account {account:?}"))?;
    let Some(h) = hold_of(d, account) else {
        return Ok(false);
    };
    if h.kind == STOPPED && a.service.is_some() {
        // Resuming lifts a pause kept inside the stop; the server stays the owner's to start.
        let Some((head, _)) = h.why.split_once(ALSO) else {
            return Err(format!(
                "the server of {account} is stopped; `mason provider start {account}` starts it"
            ));
        };
        let why = head.to_string();
        d.store
            .put_account_hold(AccountHold {
                why,
                backoff_ms: 0,
                ..h.clone()
            })
            .map_err(|e| e.to_string())?;
        intervene(d, "account_release", None, who, account, "manual");
        changed(d);
        return Ok(true);
    }
    let _ = d.store.clear_account_hold(account);
    d.probes.clear(account);
    if h.kind == "budget" && a.monthly_budget_usd.is_some() {
        // Released with the spend still over: do not hold again this month.
        let next =
            crate::usage::month_start(crate::usage::month_start(now_ms() / 1000) + 32 * 86400);
        let _ = d.store.note_warning(account, WAIVED, next, now_ms());
    }
    intervene(d, "account_release", None, who, account, &h.kind);
    changed(d);
    Ok(true)
}

pub fn hold(
    d: &Daemon,
    account: &str,
    who: &str,
    for_secs: Option<u64>,
    reason: &str,
) -> Result<(), String> {
    put_manual(d, account, who, for_secs, reason, false)
}

/// Pause a provider by hand (`mason provider pause`, `POST /providers/{name}/pause`): the same
/// `manual` hold, worded as a pause with who and since; `for_secs` ends it by itself.
pub fn pause(
    d: &Daemon,
    account: &str,
    who: &str,
    for_secs: Option<u64>,
    reason: &str,
) -> Result<(), String> {
    put_manual(d, account, who, for_secs, reason, true)
}

fn put_manual(
    d: &Daemon,
    account: &str,
    who: &str,
    for_secs: Option<u64>,
    reason: &str,
    paused: bool,
) -> Result<(), String> {
    account_of(d, account).ok_or_else(|| format!("no account {account:?}"))?;
    let now = now_ms();
    let head = if paused {
        format!("paused by {who} since {}", when(now / 1000))
    } else {
        format!("held by {who}")
    };
    let why = if reason.is_empty() {
        head
    } else {
        format!("{head}: {reason}")
    };
    let until_ms = for_secs.map(|s| now + s * 1000);
    let hold = match hold_of(d, account).filter(|h| h.kind == STOPPED) {
        // A stopped server stays stopped; the pause is kept inside the stop.
        Some(h) => {
            let head = h.why.split_once(ALSO).map_or(h.why.as_str(), |x| x.0);
            AccountHold {
                why: format!("{head}{ALSO}{why}"),
                backoff_ms: until_ms.unwrap_or(0),
                ..h
            }
        }
        None => AccountHold {
            account: account.into(),
            kind: "manual".into(),
            why,
            since_ms: now,
            until_ms,
            backoff_ms: 0,
            probe_ms: 0,
            by: who.into(),
        },
    };
    d.store.put_account_hold(hold).map_err(|e| e.to_string())?;
    intervene(d, "account_hold", None, who, account, reason);
    changed(d);
    Ok(())
}

// ---- a server the owner stopped (task 4779) ----

/// The kind of the hold on an account whose server the owner stopped.
pub const STOPPED: &str = "stopped";
const STOPPED_WHY: &str = "stopped by the owner";
const STOPPING_WHY: &str = "stopped by the owner, the server stops when its sessions end";
/// Between the stop's words and those of a pause kept inside it (its end is in `backoff_ms`).
const ALSO: &str = "; also ";

/// The owner stopped the server of `account`; `waiting`: it runs until its sessions end.
pub(crate) fn hold_stopped(d: &Daemon, account: &str, waiting: bool, who: &str) {
    let now = now_ms();
    let old = hold_of(d, account);
    let head = if waiting { STOPPING_WHY } else { STOPPED_WHY };
    let (pause, pause_until) = match &old {
        Some(h) if h.kind == "manual" => (Some(h.why.clone()), h.until_ms.unwrap_or(0)),
        Some(h) if h.kind == STOPPED => (
            h.why.split_once(ALSO).map(|x| x.1.to_string()),
            h.backoff_ms,
        ),
        _ => (None, 0),
    };
    let why = match pause {
        Some(p) => format!("{head}{ALSO}{p}"),
        None => head.to_string(),
    };
    let new = AccountHold {
        account: account.into(),
        kind: STOPPED.into(),
        why,
        since_ms: old.map_or(now, |h| if h.kind == STOPPED { h.since_ms } else { now }),
        until_ms: None,
        backoff_ms: pause_until,
        probe_ms: 0,
        by: who.into(),
    };
    if let Err(e) = d.store.put_account_hold(new) {
        tracing::warn!(account, "cannot store the account hold: {e}");
        return;
    }
    d.probes.clear(account);
    changed(d);
}

/// Is the account's server stopped by the owner, or waiting to be?
pub(crate) fn is_stopped(d: &Daemon, account: &str) -> bool {
    hold_of(d, account).is_some_and(|h| h.kind == STOPPED)
}

/// Is the account's server waiting for its sessions to end before it stops?
pub(crate) fn is_stopping(d: &Daemon, account: &str) -> bool {
    hold_of(d, account).is_some_and(|h| stopping(&h))
}

fn stopping(h: &AccountHold) -> bool {
    h.kind == STOPPED && h.why.starts_with(STOPPING_WHY)
}

/// Has the hold a waiting task was told about really changed: another kind, or a stop that
/// went from waiting for its sessions to done (or back)? The rest of the text counts down.
pub(crate) fn wait_changed(told: Option<&AccountHold>, now: Option<&AccountHold>) -> bool {
    let stage = |h: &AccountHold| (h.kind.clone(), stopping(h));
    told.map(stage) != now.map(stage)
}

/// End the stop's hold, bringing back a pause that was kept inside it.
fn end_stop(d: &Daemon, h: AccountHold) {
    let pause = h.why.split_once(ALSO).map(|x| x.1.to_string());
    let until = (h.backoff_ms > 0).then_some(h.backoff_ms);
    let done = match pause.filter(|_| until.is_none_or(|u| u > now_ms())) {
        Some(why) => d
            .store
            .put_account_hold(AccountHold {
                kind: "manual".into(),
                why,
                until_ms: until,
                backoff_ms: 0,
                ..h.clone()
            })
            .is_ok(),
        None => d.store.clear_account_hold(&h.account).unwrap_or(false),
    };
    if done {
        d.probes.clear(&h.account);
        changed(d);
    }
}

/// The owner started the server again before it was stopped.
pub(crate) fn cancel_stop(d: &Daemon, account: &str) {
    if let Some(h) = hold_of(d, account).filter(|h| h.kind == STOPPED) {
        end_stop(d, h);
    }
}

/// The server of `account` answers: its stop is over; `outage_too` (it was just started): so
/// is an outage.
pub(crate) fn server_answered(d: &Daemon, account: &str, outage_too: bool) {
    let Some(h) = hold_of(d, account) else {
        return;
    };
    if h.kind == STOPPED {
        end_stop(d, h);
    } else if outage_too
        && h.kind == "outage"
        && d.store.clear_account_hold(account).unwrap_or(false)
    {
        d.probes.clear(account);
        changed(d);
    }
}

// ---- telling the owner ----

/// The provider conditions true right now, as `(key, kind, text)`: one per
/// event, however many tasks wait.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let mut out = vec![];
    let now = now_ms();
    // The oldest in-flight task of a priority that stopped moving (#1275).
    if let Ok(w) = d.world() {
        out.extend(d.stuck_alerts(&w, now));
        out.extend(d.cap_alerts(&w, now));
        out.extend(crate::redlane::alerts(d, &w, now));
    }
    // A refused reasoning effort the adapter replaced (task 2793).
    out.extend(crate::effort_refusal::alerts());
    // A usage window that will not last: one alert per account (#1526).
    for a in &d.accounts {
        if let Some(why) = d.pace_words(&a.name, now / 1000) {
            out.push((
                format!("pace-hold:{}", a.name),
                "provider_warning".into(),
                format!("{}: {why}", a.name),
            ));
        }
    }
    for h in d.store.account_holds().unwrap_or_default() {
        // What the owner stopped is nothing to tell the owner about (task 4779).
        if !in_force(&h, now) || h.kind == STOPPED {
            continue;
        }
        let tail = match h.kind.as_str() {
            "budget" | "manual" => "waiting tasks start no sessions until you release it",
            _ => "waiting tasks start no sessions until then",
        };
        out.push((
            format!("account-hold:{}", h.account),
            alert_kind(&h.kind).into(),
            format!(
                "{}: {}; {tail}",
                h.account,
                describe_with(&h, now, d.probes.owner(&h.account))
            ),
        ));
    }
    let latest: HashMap<String, UsageSnapshot> = d
        .store
        .usage_latest()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(a, _, j)| {
            let v = serde_json::from_str(&j).ok()?;
            Some((a, crate::usage::snapshot_from_json(&v)?))
        })
        .collect();
    for a in &d.accounts {
        if let Some(s) = latest.get(&a.name) {
            if a.overage == OveragePolicy::Allow && s.overage.state == OverageState::InUse {
                let cost = s
                    .spend_usd
                    .map_or(String::new(), |c| format!(", cost ${c:.2} so far"));
                out.push((
                    format!("extra-billing:{}", a.name),
                    "provider_extra_billing".into(),
                    format!(
                        "{}: working on extra billing (overage allowed){cost}",
                        a.name
                    ),
                ));
            }
        }
    }
    let readings = d.store.readings_since(0).unwrap_or_default();
    for (account, win, r) in d.store.warnings().unwrap_or_default() {
        if r * 1000 <= now || win == WAIVED {
            continue;
        }
        let Some(a) = account_of(d, &account) else {
            continue;
        };
        let text = if win == CREDITS_WARN {
            let amount = a.monthly_credit_usd.unwrap_or(0.0);
            let spent = spent_this_cycle(d, a);
            format!(
                "{account}: ${spent:.2} of the ${amount:.2} prepaid credits is spent ({:.0}% warning); at 100% the account is held until the next cycle",
                a.warn_at * 100.0
            )
        } else if win == BUDGET_WARN {
            let spent = spent_this_month(d, &account);
            format!(
                "{account}: spend ${spent:.2} is past {:.0}% of the ${:.2} monthly budget; at 100% the account is held",
                a.warn_at * 100.0,
                a.monthly_budget_usd.unwrap_or(0.0)
            )
        } else {
            let w = latest.get(&account).and_then(|s| {
                s.windows
                    .iter()
                    .find(|w| w.id == win && w.resets_at == Some(r))
            });
            let Some(w) = w else { continue };
            let pts: Vec<(u64, f64)> = readings
                .iter()
                .filter(|x| x.account == account && x.window == win && x.resets_at == Some(r))
                .filter_map(|x| x.utilization.map(|u| (x.at, u)))
                .collect();
            let mut t = format!(
                "{account}: {} limit at {}, resets {}",
                w.label.to_lowercase(),
                words::percent(w.utilization.unwrap_or(0.0)),
                when(r)
            );
            if let Some(p) = projection(&pts, r, now / 1000) {
                t += &format!("; {p}");
            }
            t
        };
        out.push((
            format!("usage-warn:{account}:{win}:{r}"),
            "provider_warning".into(),
            text,
        ));
    }
    out
}

pub(crate) fn spent_this_cycle(d: &Daemon, a: &Account) -> f64 {
    let start = crate::usage::cycle_start(now_ms() / 1000, a.cycle_day.unwrap_or(1));
    d.store
        .usage_runs_since(start)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.account == a.name)
        .filter_map(|r| r.cost_usd)
        .sum()
}

fn spent_this_month(d: &Daemon, account: &str) -> f64 {
    d.store
        .usage_runs_since(crate::usage::month_start(now_ms() / 1000))
        .unwrap_or_default()
        .iter()
        .filter(|r| r.account == account)
        .filter_map(|r| r.cost_usd)
        .sum()
}

/// The banners: the same events, one each.
pub fn banners(d: &Daemon) -> Vec<(String, String)> {
    alerts(d).into_iter().map(|(_, k, t)| (k, t)).collect()
}

/// What MASON is doing about an account, for the usage page.
pub fn doing(d: &Daemon, account: &str) -> String {
    let now = now_ms();
    match hold_of(d, account) {
        Some(h) => format!(
            "holding new sessions: {}",
            describe_with(&h, now, d.probes.owner(account))
        ),
        None => "nothing".into(),
    }
}

/// `doing`, with the pacing facts after it (#1526).
pub fn doing_with_pacing(d: &Daemon, account: &str) -> String {
    let base = doing(d, account);
    match d.world() {
        Ok(w) => format!("{base}; {}", d.pacing_line(&w, account, now_ms() / 1000)),
        Err(_) => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_told_again_only_when_its_hold_changes_kind_or_the_server_stops() {
        let h = unknown("limit");
        let mut later = h.clone();
        later.probe_ms += 60_000;
        later.backoff_ms *= 2;
        assert!(!wait_changed(Some(&h), Some(&later)));
        assert!(wait_changed(Some(&h), Some(&unknown("outage"))));
        assert!(wait_changed(None, Some(&h)));
        assert!(!wait_changed(None, None));

        let mut stopping = unknown(STOPPED);
        stopping.why = STOPPING_WHY.into();
        let mut stopped = stopping.clone();
        stopped.why = STOPPED_WHY.into();
        assert!(wait_changed(Some(&stopping), Some(&stopped)));
        assert!(wait_changed(Some(&stopped), Some(&stopping)));
        let mut paused = stopping.clone();
        paused.why = format!("{STOPPING_WHY}{ALSO}paused by ann");
        assert!(!wait_changed(Some(&stopping), Some(&paused)));
    }

    #[test]
    fn backoff_starts_at_the_base_doubles_and_caps() {
        let base = 60_000;
        let mut b = next_backoff(0, base);
        assert_eq!(b, 60_000);
        let mut seen = vec![b];
        for _ in 0..8 {
            b = next_backoff(b, base);
            seen.push(b);
        }
        assert_eq!(&seen[..4], &[60_000, 120_000, 240_000, 480_000]);
        assert_eq!(*seen.last().unwrap(), BACKOFF_CAP_MS);
        assert!(seen.windows(2).all(|w| w[1] >= w[0]));
    }

    #[test]
    fn projection_needs_two_readings() {
        assert_eq!(projection(&[], 10_000, 0), None);
        assert_eq!(projection(&[(0, 0.5)], 10_000, 0), None);
        let p = projection(&[(0, 0.5), (3600, 0.6)], 1_000_000, 3600).unwrap();
        assert!(p.contains("reaches the limit in 4 h"), "{p}");
        let q = projection(&[(0, 0.5), (3600, 0.51)], 20_000, 3600).unwrap();
        assert!(q.contains("not reach the limit before the reset"), "{q}");
        let r = projection(&[(0, 0.5), (3600, 0.5)], 20_000, 3600).unwrap();
        assert!(r.contains("not rising"), "{r}");
    }

    #[test]
    fn when_names_the_weekday() {
        // 2026-11-07 is a Saturday.
        assert_eq!(when_tz(1_794_052_800, 0), "Sat 12:00 UTC");
        assert_eq!(when_tz(1_794_052_800, -480), "Sat 04:00");
    }

    #[test]
    fn a_waiting_text_says_why_and_until_when() {
        let h = AccountHold {
            account: "claude".into(),
            kind: "limit".into(),
            why: "weekly limit".into(),
            since_ms: 0,
            until_ms: Some(1_794_052_800_000 + 2 * 86_400_000 + 3 * 3_600_000),
            backoff_ms: 0,
            probe_ms: 0,
            by: "pipeline".into(),
        };
        assert_eq!(
            waiting_text(&h, 1_794_052_800_000, None),
            // The clock part is the machine's local zone, so it is built the same way here.
            format!(
                "waiting for claude: weekly limit, resets {} (in 2 d 3 h)",
                when(1_794_052_800 + 2 * 86_400 + 3 * 3_600)
            )
        );
        assert_eq!(
            when_tz(1_794_052_800 + 2 * 86_400 + 3 * 3_600, 0),
            "Mon 15:00 UTC"
        );
    }

    #[test]
    fn an_expired_hold_is_not_in_force_and_the_rest_are() {
        let mut h = creds();
        for kind in ["credentials", "manual", "budget", "outage"] {
            h.kind = kind.into();
            h.until_ms = None;
            assert!(in_force(&h, u64::MAX), "{kind} without an end time");
        }
        h.kind = "limit".into();
        h.until_ms = Some(1_000);
        assert!(in_force(&h, 999), "reset not yet due");
        assert!(!in_force(&h, 1_000), "reset due now");
        assert!(!in_force(&h, 5_000), "reset passed");
    }

    fn unknown(kind: &str) -> AccountHold {
        AccountHold {
            kind: kind.into(),
            why: "usage limit".into(),
            ..creds()
        }
    }

    #[test]
    fn a_hold_with_no_reset_leaves_routing_once_its_check_is_due_and_unclaimed() {
        for kind in ["limit", "outage", "credentials", "overage"] {
            let h = unknown(kind);
            assert!(kept_from_routing(&h, 119_999, None), "{kind}: not due");
            assert!(!kept_from_routing(&h, 120_000, None), "{kind}: due");
            assert!(kept_from_routing(&h, 120_000, Some(7)), "{kind}: probing");
            assert!(in_force(&h, 120_000), "{kind}: side sessions still wait");
        }
        for kind in ["manual", "budget"] {
            assert!(kept_from_routing(&unknown(kind), u64::MAX, None), "{kind}");
        }
    }

    #[test]
    fn a_due_check_nobody_runs_says_the_next_session_will_try_it() {
        for kind in ["limit", "outage", "credentials"] {
            let t = describe_with(&unknown(kind), 130_000, None);
            assert!(t.contains("the next session will try it"), "{t}");
            assert!(!t.contains(" in 0"), "{t}");
        }
        let t = describe_with(&unknown("limit"), 130_000, Some(9));
        assert!(t.contains("checking now with task #9"), "{t}");
    }

    fn creds() -> AccountHold {
        AccountHold {
            account: "claude".into(),
            kind: "credentials".into(),
            why: "not logged in".into(),
            since_ms: 0,
            until_ms: None,
            backoff_ms: 60_000,
            probe_ms: 120_000,
            by: "pipeline".into(),
        }
    }

    #[test]
    fn a_credentials_hold_says_a_running_probe_is_checking_now() {
        let t = describe_with(&creds(), 130_000, Some(190));
        assert!(t.contains("checking now with task #190"), "{t}");
        assert!(!t.contains("next check in"), "{t}");
    }

    #[test]
    fn a_credentials_hold_says_the_login_alone_does_not_lift_it() {
        let t = describe_with(&creds(), 60_000, None);
        assert!(
            t.contains("lifts at the next successful check (in 1 min"),
            "{t}"
        );
        assert!(t.contains("`mason account release claude` now"), "{t}");
        assert!(t.contains("does not lift it"), "{t}");
    }

    #[test]
    fn a_credentials_hold_with_a_due_probe_nobody_has_claimed_names_the_check() {
        let t = describe_with(&creds(), 130_000, None);
        assert!(t.contains("next successful check"), "{t}");
    }
}
