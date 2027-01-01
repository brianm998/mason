// SPDX-License-Identifier: GPL-3.0-or-later

//! LLM usage: what each provider account last reported (kept across a
//! restart), the readings that make the trend, and the tokens and cost of
//! each step attempt. Only reported figures are stored and shown; a provider
//! that reports nothing shows nothing, never zero. Every figure is shown with
//! its age (decision 0045).

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::{
    BillingKind, Blocked, BlockedWhy, Overage, OverageState, UsageSnapshot, Window, WindowState,
};
use mason_core::usage_text as words;
use mason_protocol::v1::{
    ProviderStatus, SpendView, TokenLine, UsageTokens, UsageView, UsageWindow,
};
use mason_store::{UsageReading, UsageRun};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const DAY: u64 = 86400;

pub fn now_secs() -> u64 {
    now_ms() / 1000
}

// ---- the snapshot as JSON, for the store ----

fn state_name(s: WindowState) -> &'static str {
    match s {
        WindowState::Ok => "ok",
        WindowState::Warning => "warning",
        WindowState::Blocked => "blocked",
    }
}

fn state_from(s: &str) -> WindowState {
    match s {
        "warning" => WindowState::Warning,
        "blocked" => WindowState::Blocked,
        _ => WindowState::Ok,
    }
}

pub fn snapshot_json(s: &UsageSnapshot) -> Value {
    let (ostate, owhy) = match &s.overage.state {
        OverageState::NotOffered => ("not_offered", String::new()),
        OverageState::Off => ("off", String::new()),
        OverageState::Disabled(w) => ("disabled", w.clone()),
        OverageState::InUse => ("in_use", String::new()),
        OverageState::UsedUp => ("used_up", String::new()),
    };
    let blocked = s.blocked.as_ref().map(|b| {
        let (kind, detail) = match &b.why {
            BlockedWhy::Window(w) => ("window", w.clone()),
            BlockedWhy::OverageUsedUp => ("overage_used_up", String::new()),
            BlockedWhy::AccountDisabled(w) => ("account_disabled", w.clone()),
            BlockedWhy::RateLimit => ("rate_limit", String::new()),
            BlockedWhy::Unreported(w) => ("unreported", w.clone()),
        };
        json!({"kind": kind, "detail": detail, "until": b.until})
    });
    json!({
        "windows": s.windows.iter().map(|w| json!({
            "id": w.id, "label": w.label, "length_secs": w.length_secs,
            "utilization": w.utilization, "resets_at": w.resets_at,
            "state": state_name(w.state),
        })).collect::<Vec<_>>(),
        "overage": {"state": ostate, "why": owhy, "resets_at": s.overage.resets_at},
        "blocked": blocked,
        "spend_usd": s.spend_usd,
        "observed_at": s.observed_at,
        "session_id": s.session_id,
    })
}

pub fn snapshot_from_json(v: &Value) -> Option<UsageSnapshot> {
    let windows = v["windows"]
        .as_array()?
        .iter()
        .map(|w| Window {
            id: w["id"].as_str().unwrap_or_default().into(),
            label: w["label"].as_str().unwrap_or_default().into(),
            length_secs: w["length_secs"].as_u64(),
            utilization: w["utilization"].as_f64(),
            resets_at: w["resets_at"].as_u64(),
            state: state_from(w["state"].as_str().unwrap_or("ok")),
        })
        .collect();
    let o = &v["overage"];
    let why = o["why"].as_str().unwrap_or_default().to_string();
    let state = match o["state"].as_str().unwrap_or("not_offered") {
        "off" => OverageState::Off,
        "disabled" => OverageState::Disabled(why),
        "in_use" => OverageState::InUse,
        "used_up" => OverageState::UsedUp,
        _ => OverageState::NotOffered,
    };
    let blocked = v["blocked"].as_object().map(|b| {
        let detail = b["detail"].as_str().unwrap_or_default().to_string();
        let why = match b["kind"].as_str().unwrap_or_default() {
            "window" => BlockedWhy::Window(detail),
            "overage_used_up" => BlockedWhy::OverageUsedUp,
            "account_disabled" => BlockedWhy::AccountDisabled(detail),
            "rate_limit" => BlockedWhy::RateLimit,
            _ => BlockedWhy::Unreported(detail),
        };
        Blocked {
            why,
            until: b["until"].as_u64(),
        }
    });
    Some(UsageSnapshot {
        windows,
        overage: Overage {
            state,
            resets_at: o["resets_at"].as_u64(),
        },
        blocked,
        spend_usd: v["spend_usd"].as_f64(),
        observed_at: v["observed_at"].as_u64(),
        session_id: v["session_id"].as_str().map(String::from),
    })
}

// ---- recording ----

/// Keep a snapshot as the account's latest and its windows as readings.
pub fn record_snapshot(d: &Daemon, account: &str, s: &UsageSnapshot) {
    let at = s.observed_at.unwrap_or_else(now_secs);
    let mut s = s.clone();
    s.observed_at = Some(at);
    if let Err(e) = d
        .store
        .put_usage_latest(account, at, &snapshot_json(&s).to_string())
    {
        tracing::warn!(account, "cannot store the usage snapshot: {e}");
        return;
    }
    for w in &s.windows {
        let r = UsageReading {
            account: account.into(),
            window: w.id.clone(),
            at,
            utilization: w.utilization,
            resets_at: w.resets_at,
            state: state_name(w.state).into(),
        };
        if let Err(e) = d.store.record_reading(r) {
            tracing::warn!(account, "cannot store a usage reading: {e}");
        }
    }
    // What MASON does with it: hold on a block, warn on a window nearing its limit.
    crate::holds::on_snapshot(d, account, &s);
}

/// Who an attempt's figures belong to.
#[derive(Default)]
pub struct Attempt<'a> {
    pub key: &'a str,
    pub task: u64,
    pub project: &'a str,
    pub step: &'a str,
    pub account: &'a str,
    pub model: Option<&'a str>,
    /// The account's adapter ("claude", "codex", ...); empty when not known.
    pub adapter: &'a str,
    /// How long the session ran, in milliseconds.
    pub elapsed_ms: u64,
}

/// Keep what one step attempt reported, with the adapter and how long it ran (task 1646), as
/// one run: a second call for the same attempt replaces the first. A step's session that ran
/// the CLI more than once is kept with [`record_runs`]. Nothing reported and no time: no row.
pub fn record_tokens(d: &Daemon, who: &Attempt, t: &mason_adapters::runner::TokenTotals) {
    if store_part(d, who, "", t, who.elapsed_ms) {
        check_spend(d, who.account);
    }
}

/// Keep every CLI run of one attempt apart, each under its own identity, so the attempt's
/// figures are the sum of its runs and a run stored again (followed anew after a restart)
/// replaces only itself (task 2182). Then look at the account's budget and credits once.
pub fn record_runs(d: &Daemon, who: &Attempt, runs: &[mason_adapters::runner::RunUsage]) {
    let mut any = false;
    for r in runs {
        any |= store_part(d, who, &r.id, &r.tokens, r.elapsed_ms);
    }
    if any {
        check_spend(d, who.account);
    }
}

/// Store one run's figures; false when it reported nothing and took no time.
fn store_part(
    d: &Daemon,
    who: &Attempt,
    part: &str,
    t: &mason_adapters::runner::TokenTotals,
    elapsed_ms: u64,
) -> bool {
    if t.input.is_none()
        && t.output.is_none()
        && t.cache_read.is_none()
        && t.cache_create.is_none()
        && t.cost_usd.is_none()
        && elapsed_ms == 0
    {
        return false;
    }
    let row = UsageRun {
        attempt: who.key.into(),
        task: who.task,
        project: who.project.into(),
        step: who.step.into(),
        account: who.account.into(),
        model: crate::provider_stats::own_model(who.adapter, who.model).map(String::from),
        input: t.input,
        output: t.output,
        cache_read: t.cache_read,
        cache_create: t.cache_create,
        cost_usd: t.cost_usd,
        at: now_secs(),
        adapter: who.adapter.into(),
        duration_ms: elapsed_ms,
    };
    if let Err(e) = d.store.record_usage_part(part, row) {
        tracing::warn!(task = who.task, "cannot store the step's tokens: {e}");
    }
    true
}

/// An api account's spend may have reached its budget, a credits account's its amount.
fn check_spend(d: &Daemon, account: &str) {
    crate::holds::check_budget(d, account);
    crate::holds::check_credits(d, account);
}

// ---- the view ----

#[derive(Default, Clone)]
struct Agg {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cost: Option<f64>,
    attempts: u32,
    newest: u64,
    /// Runs that reported any token figure.
    with_tokens: u32,
}

fn plus(a: &mut Option<u64>, b: Option<u64>) {
    if let Some(b) = b {
        *a = Some(a.unwrap_or(0) + b);
    }
}

impl Agg {
    fn add(&mut self, r: &UsageRun) {
        plus(&mut self.input, r.input);
        plus(&mut self.output, r.output);
        plus(&mut self.cache_read, r.cache_read);
        plus(&mut self.cache_write, r.cache_create);
        if let Some(c) = r.cost_usd {
            self.cost = Some(self.cost.unwrap_or(0.0) + c);
        }
        self.attempts += 1;
        if r.input.is_some()
            || r.output.is_some()
            || r.cache_read.is_some()
            || r.cache_create.is_some()
        {
            self.with_tokens += 1;
        }
        self.newest = self.newest.max(r.at);
    }

    fn line(&self, name: &str, now: u64, task: u64) -> TokenLine {
        TokenLine {
            name: name.into(),
            has_input: self.input.is_some(),
            input: self.input.unwrap_or(0),
            has_output: self.output.is_some(),
            output: self.output.unwrap_or(0),
            has_cache_read: self.cache_read.is_some(),
            cache_read: self.cache_read.unwrap_or(0),
            has_cache_write: self.cache_write.is_some(),
            cache_write: self.cache_write.unwrap_or(0),
            has_cost: self.cost.is_some(),
            cost_usd: self.cost.unwrap_or(0.0),
            attempts: self.attempts,
            age: words::age(now, self.newest),
            task,
            ..Default::default()
        }
    }
}

impl Agg {
    fn merge(&mut self, o: &Agg) {
        plus(&mut self.input, o.input);
        plus(&mut self.output, o.output);
        plus(&mut self.cache_read, o.cache_read);
        plus(&mut self.cache_write, o.cache_write);
        if let Some(c) = o.cost {
            self.cost = Some(self.cost.unwrap_or(0.0) + c);
        }
        self.attempts += o.attempts;
        self.with_tokens += o.with_tokens;
        self.newest = self.newest.max(o.newest);
    }

    /// Input plus output, the tokens a model is compared by.
    fn total(&self) -> u64 {
        self.input.unwrap_or(0) + self.output.unwrap_or(0)
    }
}

/// Rows summed per model name (a row with no model under "(model not reported)").
fn aggregate_by_model(rows: &[&UsageRun]) -> BTreeMap<String, Agg> {
    let mut by_model: BTreeMap<String, Agg> = BTreeMap::new();
    for r in rows {
        let m = r
            .model
            .clone()
            .unwrap_or_else(|| "(model not reported)".into());
        by_model.entry(m).or_default().add(r);
    }
    by_model
}

/// The last 7 days of one adapter's models, by model name (task 3313): the same sums as the usage
/// page's `by_model`, plus each model's share of the adapter's tokens and its average tokens per
/// session over the runs that reported tokens.
pub fn model_weeks(
    d: &Daemon,
    adapter: crate::config::Provider,
    offered: &[String],
) -> BTreeMap<String, mason_protocol::ProviderModelWeek> {
    let now = now_secs();
    let runs = d
        .store
        .usage_runs_since(now.saturating_sub(7 * DAY))
        .unwrap_or_default();
    let accounts = d.accounts.get();
    let mine: Vec<&UsageRun> = runs
        .iter()
        .filter(|r| {
            accounts
                .iter()
                .any(|a| a.name == r.account && a.adapter == adapter)
        })
        .collect();
    // A run records the model's full name ("claude-opus-4-..."); a listed alias takes the runs
    // whose name is it or contains it.
    let mut merged: BTreeMap<String, Agg> = BTreeMap::new();
    for (name, a) in aggregate_by_model(&mine) {
        let key = offered
            .iter()
            .find(|o| **o == name)
            .or_else(|| {
                let n = name.to_lowercase();
                offered
                    .iter()
                    .find(|o| !o.is_empty() && n.contains(&o.to_lowercase()))
            })
            .cloned()
            .unwrap_or(name);
        merged.entry(key).or_default().merge(&a);
    }
    model_weeks_of(&merged)
}

fn model_weeks_of(
    by: &BTreeMap<String, Agg>,
) -> BTreeMap<String, mason_protocol::ProviderModelWeek> {
    let all: u64 = by.values().map(Agg::total).sum();
    by.iter()
        .map(|(k, a)| {
            let share = if all == 0 {
                0.0
            } else {
                a.total() as f64 * 100.0 / all as f64
            };
            let avg = if a.with_tokens == 0 {
                0
            } else {
                a.total() / u64::from(a.with_tokens)
            };
            let w = mason_protocol::ProviderModelWeek {
                sessions: a.attempts,
                summary: format!(
                    "{} sessions, {} tokens in/out, {:.0}% of this adapter, about {} per session",
                    a.attempts,
                    a.total(),
                    share,
                    avg
                ),
                has_input: a.input.is_some(),
                input: a.input.unwrap_or(0),
                has_output: a.output.is_some(),
                output: a.output.unwrap_or(0),
                has_cache: a.cache_read.is_some() || a.cache_write.is_some(),
                cache_read: a.cache_read.unwrap_or(0),
                cache_write: a.cache_write.unwrap_or(0),
                has_cost: a.cost.is_some(),
                cost_usd: a.cost.unwrap_or(0.0),
                share_percent: share,
                sessions_with_tokens: a.with_tokens,
                avg_tokens_per_session: avg,
            };
            (k.clone(), w)
        })
        .collect()
}

pub(crate) fn no_sessions_week() -> mason_protocol::ProviderModelWeek {
    mason_protocol::ProviderModelWeek {
        summary: "no sessions in 7 days".into(),
        ..Default::default()
    }
}

fn tokens(
    rows: &[&UsageRun],
    period: &str,
    now: u64,
    title: &dyn Fn(u64) -> String,
) -> UsageTokens {
    let mut by_project: BTreeMap<String, Agg> = BTreeMap::new();
    let by_model = aggregate_by_model(rows);
    let mut by_task: BTreeMap<u64, Agg> = BTreeMap::new();
    for r in rows {
        by_project.entry(r.project.clone()).or_default().add(r);
        by_task.entry(r.task).or_default().add(r);
    }
    let mut tasks: Vec<(u64, Agg)> = by_task.into_iter().collect();
    // Most expensive first; tokens when no cost was reported.
    let weight = |a: &Agg| {
        a.cost.unwrap_or(0.0) * 1e6 + (a.input.unwrap_or(0) + a.output.unwrap_or(0)) as f64
    };
    tasks.sort_by(|a, b| weight(&b.1).total_cmp(&weight(&a.1)).then(a.0.cmp(&b.0)));
    UsageTokens {
        period: period.into(),
        by_project: by_project.iter().map(|(k, a)| a.line(k, now, 0)).collect(),
        by_model: by_model.iter().map(|(k, a)| a.line(k, now, 0)).collect(),
        top_tasks: tasks
            .iter()
            .take(5)
            .map(|(t, a)| a.line(&format!("#{t} {}", title(*t)), now, *t))
            .collect(),
    }
}

/// On a plan the stream's cost figure is notional, not money spent (decision
/// 0043): it is kept in the store but only an `api` account shows it.
fn without_notional_cost(mut t: UsageTokens, api: bool) -> UsageTokens {
    if !api {
        for l in t
            .by_project
            .iter_mut()
            .chain(t.by_model.iter_mut())
            .chain(t.top_tasks.iter_mut())
        {
            l.has_cost = false;
            l.cost_usd = 0.0;
        }
    }
    t
}

/// The adapter's own model of what it can report, for an account.
fn model_of(a: &crate::providers::Account) -> mason_adapter_api::UsageModel {
    let billing = billing_kind(a);
    (crate::adapter_registry::desc(a.adapter).bare)().usage_model(billing)
}

/// Does the account report no usage windows at all (task 2195)? A local model never does,
/// whatever its adapter promises for its billing; for any other account the adapter says.
/// Routing can still derive a window from a configured spending limit.
pub fn reports_no_usage(a: &crate::providers::Account) -> bool {
    if a.is_local_model() {
        return true;
    }
    // A credits account with a prepaid amount has a window of its own: the amount spent this
    // cycle (`pressure::credit_window`), so routing can weigh it like any other account.
    if a.billing == crate::providers::Billing::Credits && a.monthly_credit_usd.is_some() {
        return false;
    }
    model_of(a).windows.is_empty()
}

pub fn billing_kind(a: &crate::providers::Account) -> BillingKind {
    match a.billing {
        // A free account may be rate limited like a plan; credits are charged per token.
        crate::providers::Billing::Free | crate::providers::Billing::Subscription => {
            BillingKind::Subscription
        }
        crate::providers::Billing::Credits | crate::providers::Billing::Api => BillingKind::Api,
    }
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((yoe + era * 400) + i64::from(m <= 2), m, d)
}

/// (year, month, day) to days since 1970-01-01, proleptic Gregorian.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Epoch seconds of 00:00 UTC on `day` (1 to 28) of the cycle that holds `now`: the
/// latest such date at or before `now`. `cycle_day` is capped at 28, so every month has it.
pub fn cycle_start(now: u64, cycle_day: u8) -> u64 {
    let day = u32::from(cycle_day.clamp(1, 28));
    let (y, m, d) = civil((now / DAY) as i64);
    let (y, m) = if d >= day {
        (y, m)
    } else if m == 1 {
        (y - 1, 12)
    } else {
        (y, m - 1)
    };
    days_from_civil(y, m, day) as u64 * DAY
}

/// Epoch seconds of the day the next cycle starts after `now`.
pub fn next_cycle(now: u64, cycle_day: u8) -> u64 {
    let day = u32::from(cycle_day.clamp(1, 28));
    let start = cycle_start(now, cycle_day);
    let (y, m, _) = civil((start / DAY) as i64);
    let (y, m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    days_from_civil(y, m, day) as u64 * DAY
}

/// Epoch seconds of 00:00 UTC on the first of `now`'s month.
pub fn month_start(now: u64) -> u64 {
    let (_, _, d) = civil((now / DAY) as i64);
    (now / DAY - u64::from(d - 1)) * DAY
}

fn window_line(
    w: &Window,
    reported: bool,
    now: u64,
    at: u64,
    points: &[(u64, f64)],
    warn_at: f64,
) -> UsageWindow {
    let trend = words::trend(points);
    // Task 2186: when it runs out at this period's rate.
    let runs_out = w.utilization.filter(|_| reported).and_then(|u| {
        let cur = crate::pressure::current_period(points, w.resets_at, w.length_secs);
        crate::pressure::runs_out_at((at, u), &cur, now)
    });
    let pct = w.utilization.filter(|_| reported);
    let resets_text = match w.resets_at {
        Some(r) if reported => words::resets(
            now,
            r,
            crate::localtime::offset_min_at(r.saturating_mul(1000)),
        ),
        _ => String::new(),
    };
    let state = if reported { state_name(w.state) } else { "ok" };
    let mut short = w.label.clone();
    if let Some(p) = pct {
        short += &format!(" {}", words::percent(p));
    } else if state != "ok" {
        short += &format!(" {state}");
    }
    if let Some(r) = w.resets_at.filter(|_| reported) {
        short += &format!(", {}", words::resets_short(now, r));
    }
    let zone = if reported {
        crate::provider_level::window_zone(state, w.utilization, warn_at)
    } else {
        ""
    };
    UsageWindow {
        zone: zone.into(),
        id: w.id.clone(),
        label: w.label.clone(),
        reported,
        has_percent: pct.is_some(),
        percent: pct.map_or(0.0, |p| p * 100.0),
        has_reset: reported && w.resets_at.is_some(),
        resets_at: if reported {
            w.resets_at.unwrap_or(0)
        } else {
            0
        },
        resets_text,
        state: state.into(),
        trend: trend.unwrap_or_default(),
        age: if reported {
            words::age(now, at)
        } else {
            String::new()
        },
        short_text: short,
        has_runs_out_at: runs_out.is_some(),
        runs_out_at: runs_out.unwrap_or(0),
        runs_out_text: runs_out.map_or(String::new(), |r| {
            crate::pressure::runs_out_text(now, r, w.resets_at)
        }),
        last_known: false,
    }
}

/// Task 2989: a window the snapshot lacks, drawn from the account's newest reading of it.
/// Display only: the stored snapshot is untouched. `None` when no reading was ever recorded.
fn last_known_window(
    spec: &mason_adapter_api::WindowSpec,
    account: &str,
    readings: &[UsageReading],
    blocked: bool,
    now: u64,
    warn_at: f64,
) -> Option<UsageWindow> {
    let mine = |r: &&UsageReading| r.account == account && r.window == spec.id;
    let last = readings.iter().filter(mine).max_by_key(|r| r.at)?;
    let points: Vec<(u64, f64)> = readings
        .iter()
        .filter(mine)
        .filter_map(|r| r.utilization.map(|u| (r.at, u)))
        .collect();
    let mut w = Window {
        id: spec.id.clone(),
        label: spec.label.clone(),
        length_secs: spec.length_secs,
        utilization: last.utilization,
        resets_at: last.resets_at,
        state: if blocked {
            WindowState::Blocked
        } else {
            state_from(&last.state)
        },
    };
    let age = words::age(now, last.at).replacen("as of", "last reading", 1);
    let age = if age == "just now" {
        "last reading just now".to_string()
    } else {
        age
    };
    let past = last.resets_at.filter(|r| *r <= now);
    let mut line = if let Some(r) = past {
        // Reset, but nobody has seen the new figure yet.
        w.utilization = None;
        w.state = WindowState::Ok;
        let mut l = window_line(&w, false, now, last.at, &[], warn_at);
        l.reported = true;
        let text = format!(
            "reset at {}, no new reading yet",
            words::clock(r, crate::localtime::offset_min_at(r.saturating_mul(1000)))
        );
        l.short_text = format!("{} {text}", spec.label);
        l.resets_text = text;
        l
    } else {
        window_line(&w, true, now, last.at, &points, warn_at)
    };
    line.last_known = true;
    line.age = age;
    Some(line)
}

fn blocked_text(b: &Blocked, windows: &[Window], now: u64) -> String {
    let why = match &b.why {
        BlockedWhy::Window(id) => {
            let l = windows
                .iter()
                .find(|w| &w.id == id)
                .map_or(id.as_str(), |w| w.label.as_str());
            format!("{l} window is full")
        }
        BlockedWhy::OverageUsedUp => "overage is used up".into(),
        BlockedWhy::AccountDisabled(w) => format!("account disabled ({w})"),
        BlockedWhy::RateLimit => "rate limited".into(),
        BlockedWhy::Unreported(w) if w.is_empty() => "the provider refused and said no more".into(),
        BlockedWhy::Unreported(w) => format!("the provider refused: {w}"),
    };
    let tz = b.until.map_or(0, |u| {
        crate::localtime::offset_min_at(u.saturating_mul(1000))
    });
    words::blocked(&why, now, b.until, tz)
}

fn overage_text(o: &Overage, now: u64) -> String {
    match &o.state {
        OverageState::NotOffered => String::new(),
        OverageState::Off => words::overage_off(""),
        OverageState::Disabled(w) => words::overage_off(w),
        // The stream gives no start time or cost for overage in use.
        OverageState::InUse => words::overage_in_use(now, None, None),
        OverageState::UsedUp => "overage: used up".into(),
    }
}

pub fn view(d: &Daemon, now: u64, title: &dyn Fn(u64) -> String) -> UsageView {
    let latest: BTreeMap<String, (u64, UsageSnapshot)> = d
        .store
        .usage_latest()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(a, at, j)| {
            let v: Value = serde_json::from_str(&j).ok()?;
            Some((a, (at, snapshot_from_json(&v)?)))
        })
        .collect();
    let week_ago = now.saturating_sub(7 * DAY);
    let measured = crate::provider_stats::view(d, now, crate::provider_stats::DEFAULT_DAYS);
    // Back far enough for the week, the month and every credits account's cycle.
    let since = d
        .accounts
        .iter()
        .filter(|a| a.billing == crate::providers::Billing::Credits)
        .map(|a| cycle_start(now, a.cycle_day.unwrap_or(1)))
        .fold(week_ago.min(month_start(now)), u64::min);
    let runs = d.store.usage_runs_since(since).unwrap_or_default();
    let readings = d.store.readings_since(week_ago).unwrap_or_default();
    let holds = d.store.account_holds().unwrap_or_default();
    let world = d.world().ok();
    let mut providers = vec![];
    let mut top_bar = vec![];
    for a in &d.accounts {
        let llm = crate::sched::llm_resource(&a.name);
        let api = a.billing.metered();
        let snap = latest.get(&a.name);
        let model = model_of(a);
        let mut windows: Vec<UsageWindow> = vec![];
        let mut raw: Vec<Window> = vec![];
        if !api {
            let at = snap.map_or(0, |s| s.0);
            let points_of = |id: &str| -> Vec<(u64, f64)> {
                readings
                    .iter()
                    .filter(|r| r.account == a.name && r.window == id)
                    .filter_map(|r| r.utilization.map(|u| (r.at, u)))
                    .collect()
            };
            let have = snap.map(|s| s.1.windows.clone()).unwrap_or_default();
            for spec in &model.windows {
                match have.iter().find(|w| w.id == spec.id) {
                    Some(w) => {
                        windows.push(window_line(w, true, now, at, &points_of(&w.id), a.warn_at));
                        raw.push(w.clone());
                    }
                    // With a snapshot, a window it lacks is simply not there (the Opus
                    // window appears only for plans that have one), unless an earlier
                    // reading of it exists (task 2989): that shows as the last known one.
                    // With no snapshot yet, the adapter's windows are listed as not reported.
                    None if snap.is_some() => {
                        let blocked = snap.is_some_and(|s| s.1.blocked.is_some());
                        if let Some(l) =
                            last_known_window(spec, &a.name, &readings, blocked, now, a.warn_at)
                        {
                            windows.push(l);
                        }
                    }
                    // A local model has no subscription limits and never will report
                    // them (task 4743).
                    None if a.local_model().is_some() || a.is_node_model() => {}
                    None => {
                        let w = Window {
                            id: spec.id.clone(),
                            label: spec.label.clone(),
                            length_secs: spec.length_secs,
                            ..Default::default()
                        };
                        windows.push(window_line(&w, false, now, at, &[], a.warn_at));
                    }
                }
            }
            for w in have
                .iter()
                .filter(|w| !model.windows.iter().any(|s| s.id == w.id))
            {
                windows.push(window_line(w, true, now, at, &points_of(&w.id), a.warn_at));
                raw.push(w.clone());
            }
        }
        let mine: Vec<&UsageRun> = runs.iter().filter(|r| r.account == a.name).collect();
        let in_week: Vec<&UsageRun> = mine.iter().copied().filter(|r| r.at >= week_ago).collect();
        // The current window is the shortest reported one.
        let current = raw
            .iter()
            .filter(|w| w.length_secs.is_some())
            .min_by_key(|w| w.length_secs);
        let (win_rows, win_period): (Vec<&UsageRun>, String) = match current {
            Some(w) => {
                let len = w.length_secs.unwrap_or(0);
                let start = match w.resets_at {
                    Some(r) if r > now => r.saturating_sub(len),
                    _ => now.saturating_sub(len),
                };
                (
                    in_week.iter().copied().filter(|r| r.at >= start).collect(),
                    format!("current {} window", w.label),
                )
            }
            None => (vec![], String::new()),
        };
        // Task 2186: what is left of the credit this cycle, and of the budget this month.
        let credit = match (a.billing, a.monthly_credit_usd) {
            (crate::providers::Billing::Credits, Some(amount)) => {
                let costs: Vec<(u64, f64)> = mine
                    .iter()
                    .filter_map(|r| r.cost_usd.map(|c| (r.at, c)))
                    .collect();
                Some(crate::pressure::credits(
                    now,
                    a.cycle_day.unwrap_or(1),
                    amount,
                    &costs,
                ))
            }
            _ => None,
        };
        let spend = api.then(|| {
            let sum = |since: u64| {
                let c: Vec<f64> = mine
                    .iter()
                    .filter(|r| r.at >= since)
                    .filter_map(|r| r.cost_usd)
                    .collect();
                (!c.is_empty()).then(|| c.iter().sum::<f64>())
            };
            let newest = mine
                .iter()
                .filter(|r| r.cost_usd.is_some())
                .map(|r| r.at)
                .max();
            let month_usd = sum(month_start(now)).unwrap_or(0.0);
            let budget_left = match (a.billing, a.monthly_budget_usd) {
                (crate::providers::Billing::Api, Some(b)) => {
                    Some(crate::pressure::left(b, month_usd))
                }
                _ => None,
            };
            SpendView {
                has_spend: newest.is_some(),
                today_usd: sum(now / DAY * DAY).unwrap_or(0.0),
                week_usd: sum(week_ago).unwrap_or(0.0),
                month_usd,
                has_budget: a.monthly_budget_usd.is_some(),
                budget_usd: a.monthly_budget_usd.unwrap_or(0.0),
                age: newest.map_or(String::new(), |n| words::age(now, n)),
                has_credit_left: credit.is_some(),
                credit_left_usd: credit.map_or(0.0, |c| c.1),
                cycle_resets_at: credit.map_or(0, |c| c.2),
                has_budget_left: budget_left.is_some(),
                budget_left_usd: budget_left.unwrap_or(0.0),
            }
        });
        // A block whose reset has passed is old news, not a block.
        let blocked = snap
            .and_then(|s| s.1.blocked.as_ref())
            .filter(|b| b.until.is_none_or(|u| u > now))
            .map(|b| blocked_text(b, &raw, now));
        // Every main window the account reports, shortest first (Claude: 5-hour, then weekly),
        // so the top bar shows both at once. A per-model window (Opus) stays on the Usage page.
        let mut main: Vec<(Option<u64>, &UsageWindow)> = windows
            .iter()
            .filter(|w| w.reported && !w.id.ends_with("_opus"))
            .map(|w| {
                let len = raw
                    .iter()
                    .find(|r| r.id == w.id)
                    .and_then(|r| r.length_secs);
                (len, w)
            })
            .collect();
        // Stable: windows of unknown length keep the adapter's order, after the known ones.
        main.sort_by_key(|(len, _)| len.unwrap_or(u64::MAX));
        if !main.is_empty() {
            for (_, w) in &main {
                top_bar.push(format!("{} {}", a.name, w.short_text));
            }
        } else if api {
            if let Some(s) = spend.as_ref().filter(|s| s.has_spend) {
                top_bar.push(format!("{} spend ${:.2} this month", a.name, s.month_usd));
            }
        }
        // A hold whose reset has passed is over, even if no session has
        // reached the gate yet to clear it.
        let hold = holds
            .iter()
            .find(|h| h.account == a.name && h.until_ms.is_none_or(|u| u > now * 1000));
        if let Some(h) = hold {
            top_bar.push(format!(
                "{} {}",
                a.name,
                if h.kind == "outage" {
                    "provider outage"
                } else if h.kind == "credentials" {
                    "not logged in"
                } else {
                    "held"
                }
            ));
        }
        // A hold is a block too; an outage is told apart from a limit.
        let blocked = match hold {
            Some(h) => Some(match blocked {
                Some(b) if h.kind == "limit" => b,
                _ => crate::holds::describe(h, now * 1000),
            }),
            None => blocked,
        };
        let status = match hold {
            Some(h) if h.kind == "outage" => "outage",
            _ if blocked.is_some() => "blocked",
            _ => "ok",
        };
        let check_due = hold
            .is_some_and(|h| crate::holds::awaiting_check(h, now * 1000, d.probes.owner(&a.name)));
        let mut avail = crate::availability::availability(&crate::availability::Facts {
            billing: a.billing,
            overage: a.overage,
            hold,
            snapshot: snap.map(|s| &s.1),
            server: crate::availability::Server::Unknown,
            sessions_used: d.broker.used(&llm),
            sessions_limit: d.broker.limit(&llm).unwrap_or(0),
            check_due,
            now_ms: now * 1000,
        });
        // An account that cannot say what to credit takes no session until the owner adds
        // the key (task 4741).
        if let Some(why) = a.uncredited() {
            avail.state = crate::availability::State::Paused;
            avail.until_ms = None;
            avail.reason = why;
        }
        let words = world.as_ref().and_then(|w| d.pacing_words(w, &a.name, now));
        let (paced, pacing_text) = crate::availability::pacing(
            avail.state,
            words.as_deref(),
            words.is_some() && d.pace_lifted(&a.name),
        );
        let tz_min = crate::localtime::offset_min_at(now.saturating_mul(1000));
        let moved_text = hold.map_or(String::new(), |h| {
            let to: Vec<(String, u32)> = crate::moves::moved_off(d, &a.name, h.since_ms)
                .into_iter()
                .map(|(name, n)| {
                    let label = d
                        .accounts
                        .iter()
                        .find(|x| x.name == name)
                        .map_or(name.clone(), |x| x.shown_label().to_string());
                    (label, n)
                })
                .collect();
            crate::provider_level::moved_sentence(
                a.shown_label(),
                matches!(h.kind.as_str(), "manual" | "stopped"),
                h.until_ms,
                &to,
                now,
                tz_min,
            )
        });
        // Task 2186: the card level and its hover text.
        let cycle_spent = credit.map(|c| c.0);
        let level_facts = crate::provider_level::Facts {
            availability: avail.state.name().into(),
            reason: avail.reason.clone(),
            until_ms: avail.until_ms,
            costs_extra_now: avail.costs_extra_now,
            metered_always: a.billing == crate::providers::Billing::Api,
            // Metered accounts and local models report no windows by nature.
            reported: snap.is_some() || api || a.is_local_model() || model.windows.is_empty(),
            warn_at: a.warn_at,
            windows: windows
                .iter()
                .filter(|w| w.reported)
                .map(|w| crate::provider_level::Win {
                    label: w.label.clone(),
                    fraction: w.has_percent.then_some(w.percent / 100.0),
                    state: w.state.clone(),
                    resets_at: w.has_reset.then_some(w.resets_at),
                })
                .collect(),
            spend: spend.as_ref().and_then(|s| {
                if s.has_credit_left {
                    Some(crate::provider_level::Spend {
                        spent: cycle_spent.unwrap_or(0.0),
                        amount: a.monthly_credit_usd.unwrap_or(0.0),
                        period: "this cycle",
                    })
                } else if s.has_budget_left {
                    Some(crate::provider_level::Spend {
                        spent: s.month_usd,
                        amount: s.budget_usd,
                        period: "this month",
                    })
                } else {
                    None
                }
            }),
            sessions_limit: d.broker.limit(&llm).unwrap_or(0),
            paced,
            pacing_text: pacing_text.clone(),
            check_due,
            moved_text: moved_text.clone(),
            hold_kind: hold.map_or(String::new(), |h| h.kind.clone()),
            hold_since_ms: hold.map(|h| h.since_ms),
            probe_ms: hold.map(|h| h.probe_ms),
            login: crate::adapter_registry::desc(a.adapter).login.into(),
            tz_min,
        };
        let (level, level_text) = crate::provider_level::level(&level_facts, now);
        providers.push(ProviderStatus {
            label: a.shown_label().into(),
            level: level.into(),
            level_text,
            paced,
            pacing_text,
            moved_text,
            measured: measured
                .as_ref()
                .and_then(|m| crate::provider_stats::for_status(m, &a.name)),
            availability: avail.state.name().into(),
            has_available_until: avail.until_ms.is_some(),
            available_until_ms: avail.until_ms.unwrap_or(0),
            availability_reason: avail.reason.clone(),
            costs_extra_now: avail.costs_extra_now,
            name: a.name.clone(),
            status: status.into(),
            sessions_used: d.broker.used(&llm),
            sessions_limit: d.broker.limit(&llm).unwrap_or(0),
            adapter: crate::providers::adapter_name(a.adapter).into(),
            adapter_name: crate::providers::adapter_name(a.adapter).into(),
            billing: a.billing.name().into(),
            warn_at: a.warn_at,
            overage: a.overage.name().into(),
            monthly_budget_usd: a.monthly_budget_usd.unwrap_or(0.0),
            model: a.model.clone().unwrap_or_default(),
            endpoint: a.endpoint.clone().unwrap_or_default(),
            env_file: a
                .env_file
                .as_ref()
                .map(|f| f.display().to_string())
                .unwrap_or_default(),
            has_priority: a.priority.is_some(),
            priority: a.priority.unwrap_or(0),
            tier: a.tier.name().into(),
            speed_tps: a.speed_tps.unwrap_or(0.0),
            context_tokens: a.context.unwrap_or(0),
            location: a.location.name().into(),
            monthly_credit_usd: a.monthly_credit_usd.unwrap_or(0.0),
            cycle_day: u32::from(a.cycle_day.unwrap_or(0)),
            defaulted: a.defaulted.iter().map(|s| s.to_string()).collect(),
            windows,
            overage_text: snap.map_or(String::new(), |s| {
                let mut t = overage_text(&s.1.overage, now);
                if matches!(s.1.overage.state, OverageState::InUse) {
                    t += &match a.overage {
                        crate::providers::Overage::Allow => {
                            let cost =
                                s.1.spend_usd
                                    .map_or(String::new(), |c| format!(", ${c:.2} so far"));
                            format!(" (allowed: work carries on, extra billing{cost})")
                        }
                        crate::providers::Overage::Hold => " (held at the plan's limit)".into(),
                    };
                }
                t
            }),
            blocked_text: blocked.unwrap_or_default(),
            has_snapshot: snap.is_some(),
            as_of: snap.map_or(0, |s| s.0),
            age: snap.map_or(String::new(), |s| words::age(now, s.0)),
            spend,
            tokens_window: Some(without_notional_cost(
                tokens(&win_rows, &win_period, now, title),
                api,
            )),
            tokens_week: Some(without_notional_cost(
                tokens(&in_week, "last 7 days", now, title),
                api,
            )),
            doing: crate::holds::doing_with_pacing(d, &a.name),
            serving: vec![],
        });
    }
    UsageView {
        providers,
        note: "Figures are what each provider reported, with their age; between sessions nothing new arrives.".into(),
        top_bar,
    }
}

/// A task's own tokens, one line per step (summed over its attempts).
pub fn step_tokens(d: &Daemon, task: u64, now: u64) -> Vec<TokenLine> {
    let api = |account: &str| {
        d.accounts
            .iter()
            .any(|a| a.name == account && a.billing.metered())
    };
    let mut by: BTreeMap<String, Agg> = BTreeMap::new();
    let mut order: Vec<String> = vec![];
    // The newest attempt of each step says who ran it.
    let mut who: BTreeMap<String, (String, String, Option<String>)> = BTreeMap::new();
    let mut took: BTreeMap<String, u64> = BTreeMap::new();
    for r in d
        .store
        .usage_runs_since(0)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.task == task)
    {
        if !by.contains_key(&r.step) {
            order.push(r.step.clone());
        }
        let mut r = r.clone();
        // A plan's cost figure is notional (decision 0043); only api accounts show it.
        if !api(&r.account) {
            r.cost_usd = None;
        }
        by.entry(r.step.clone()).or_default().add(&r);
        who.insert(
            r.step.clone(),
            (r.account.clone(), r.adapter.clone(), r.model.clone()),
        );
        *took.entry(r.step.clone()).or_default() += r.duration_ms;
    }
    order
        .iter()
        .map(|s| {
            let mut l = by[s].line(s, now, task);
            if let Some((account, adapter, model)) = who.get(s) {
                l.account = account.clone();
                l.adapter_name = adapter.clone();
                l.model = model.clone().unwrap_or_default();
            }
            l.duration_ms = took.get(s).copied().unwrap_or(0);
            l
        })
        .collect()
}

// ---- idle refresh ----

/// How often idle accounts are probed.
pub const PROBE_EVERY: Duration = Duration::from_secs(300);

/// One refresh pass: ask each account's adapter for a reading without a
/// session. Only adapters that implement `probe_usage` return anything; none
/// does yet, so this changes nothing today.
pub fn probe_once(d: &Daemon) {
    for a in &d.accounts {
        let billing = billing_kind(a);
        let got = (crate::adapter_registry::desc(a.adapter).bare)().probe_usage(billing);
        match got {
            Ok(Some(s)) => record_snapshot(d, &a.name, &s),
            Ok(None) => {}
            Err(e) => tracing::debug!(account = %a.name, "usage probe failed: {e}"),
        }
    }
}

pub fn spawn_probe(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "usage-probe", move |weak| {
        crate::bg::sleep(PROBE_EVERY);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        probe_once(&d);
        true
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_credits_account_with_an_amount_has_usage_figures_but_a_bare_api_account_has_none() {
        use crate::providers::{Account, Billing};
        let mut c = Account::plain("k", crate::config::Provider::Claude, Billing::Credits);
        assert!(super::reports_no_usage(&c));
        c.monthly_credit_usd = Some(100.0);
        assert!(!super::reports_no_usage(&c));
        let api = Account::plain("a", crate::config::Provider::Claude, Billing::Api);
        assert!(super::reports_no_usage(&api));
    }

    #[test]
    fn a_subscription_codex_account_reports_usage_windows() {
        let a = crate::providers::Account::plain(
            "codex",
            crate::config::Provider::Codex,
            crate::providers::Billing::Subscription,
        );
        assert!(!super::reports_no_usage(&a));
    }

    #[test]
    fn a_local_model_account_reports_no_usage_though_its_adapter_promises_windows() {
        use crate::providers::{Account, Billing, ServerKind};
        let claude = |billing| Account::plain("c", crate::config::Provider::Claude, billing);
        let mut served = claude(Billing::Free);
        served.server = Some(ServerKind::Ollama);
        assert!(super::reports_no_usage(&served));
        let mut on_node = claude(Billing::Free);
        on_node.node = Some("marmot".into());
        assert!(super::reports_no_usage(&on_node));
        assert!(!super::reports_no_usage(&claude(Billing::Free)));
        assert!(!super::reports_no_usage(&claude(Billing::Subscription)));
    }

    #[test]
    fn window_lines_carry_their_own_zone() {
        use super::window_line;
        use mason_adapter_api::usage::{Window, WindowState};
        let w = |u: Option<f64>, state| Window {
            id: "w".into(),
            label: "w".into(),
            utilization: u,
            state,
            ..Default::default()
        };
        let zone = |x: Window, reported| window_line(&x, reported, 1000, 900, &[], 0.8).zone;
        assert_eq!(zone(w(Some(0.16), WindowState::Ok), true), "ok");
        assert_eq!(zone(w(Some(0.83), WindowState::Ok), true), "low");
        assert_eq!(zone(w(Some(0.4), WindowState::Warning), true), "low");
        assert_eq!(zone(w(Some(1.0), WindowState::Blocked), true), "blocked");
        assert_eq!(zone(w(None, WindowState::Ok), false), "");
    }

    #[test]
    fn credit_cycles_start_on_the_cycle_day_and_handle_month_ends() {
        use super::{cycle_start, next_cycle};
        // (now, cycle_day, start of its cycle, start of the next), all 00:00 UTC dates.
        let cases: [(u64, u8, u64, u64); 8] = [
            // day 1 on 2027-01-31 12:00: Jan 1 .. Feb 1
            (1801396800, 1, 1798761600, 1801440000),
            // day 28 on 2027-01-31: Jan 28 .. Feb 28
            (1801396800, 28, 1801094400, 1803772800),
            // day 28 on the day itself (2027-02-28 12:00): Feb 28 .. Mar 28
            (1803816000, 28, 1803772800, 1806192000),
            // day 28 on 2027-03-01: still the cycle of Feb 28
            (1803902400, 28, 1803772800, 1806192000),
            // day 15 on 2027-01-14 12:00: Dec 15 .. Jan 15 (across the year)
            (1799928000, 15, 1797292800, 1799971200),
            // day 28 on 2027-01-01 12:00: Dec 28 .. Jan 28
            (1798804800, 28, 1798416000, 1801094400),
            // a leap day, 2028-02-29 12:00: Feb 28 .. Mar 28
            (1835438400, 28, 1835308800, 1837814400),
            // midnight exactly on the cycle day starts the new cycle
            (1801094400, 28, 1801094400, 1803772800),
        ];
        for (now, day, start, next) in cases {
            assert_eq!(cycle_start(now, day), start, "start for {now} day {day}");
            assert_eq!(next_cycle(now, day), next, "next for {now} day {day}");
        }
    }

    use super::*;

    fn spec5() -> mason_adapter_api::WindowSpec {
        mason_adapter_api::WindowSpec::new("five_hour", "5-hour", Some(18000))
    }

    fn reading(at: u64, u: f64, resets: u64) -> UsageReading {
        UsageReading {
            account: "codex".into(),
            window: "five_hour".into(),
            at,
            utilization: Some(u),
            resets_at: Some(resets),
            state: "ok".into(),
        }
    }

    #[test]
    fn a_window_missing_from_a_blocked_snapshot_shows_its_last_reading() {
        let rs = [reading(1000, 0.7, 5000), reading(2000, 0.97, 5000)];
        let w = last_known_window(&spec5(), "codex", &rs, true, 3000, 0.8).unwrap();
        assert!(w.last_known && w.reported && w.has_percent);
        assert_eq!(w.percent, 97.0);
        assert_eq!(w.state, "blocked");
        assert_eq!(w.resets_at, 5000);
        assert!(w.has_reset);
        assert!(
            w.age.starts_with("last reading ") && w.age.ends_with(" ago"),
            "{}",
            w.age
        );
        assert!(last_known_window(&spec5(), "other", &rs, true, 3000, 0.8).is_none());
    }

    #[test]
    fn a_last_known_window_past_its_reset_shows_reset_unconfirmed() {
        let rs = [reading(2000, 0.97, 5000)];
        let w = last_known_window(&spec5(), "codex", &rs, true, 6000, 0.8).unwrap();
        assert!(w.last_known && !w.has_percent);
        assert_eq!(w.state, "ok");
        assert!(w.resets_text.starts_with("reset at "), "{}", w.resets_text);
        assert!(w.resets_text.ends_with(", no new reading yet"));
    }

    #[test]
    fn a_fresh_reading_replaces_the_last_known_window() {
        // A snapshot that has the window is drawn by window_line, never marked last known.
        let w = Window {
            id: "five_hour".into(),
            label: "5-hour".into(),
            utilization: Some(0.1),
            resets_at: Some(9000),
            ..Default::default()
        };
        let l = window_line(&w, true, 3000, 2900, &[], 0.8);
        assert!(!l.last_known);
        assert_eq!(l.percent, 10.0);
    }

    #[test]
    fn holds_and_pacing_still_see_the_empty_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(dir.path().join("s.db")).unwrap();
        store.record_reading(reading(2000, 0.97, 5000)).unwrap();
        let empty = UsageSnapshot::default();
        store
            .put_usage_latest("codex", 3000, &snapshot_json(&empty).to_string())
            .unwrap();
        let rs = store.readings_since(0).unwrap();
        let _ = last_known_window(&spec5(), "codex", &rs, true, 3100, 0.8).unwrap();
        let latest = store.usage_latest().unwrap();
        let snap = snapshot_from_json(&serde_json::from_str(&latest[0].2).unwrap()).unwrap();
        assert!(snap.windows.is_empty());
    }

    #[test]
    fn month_start_is_the_first_at_midnight() {
        // 2026-11-07 12:00 UTC
        let now = 1_794_052_800;
        assert_eq!(month_start(now) % DAY, 0);
        let (y, m, d) = civil((month_start(now) / DAY) as i64);
        assert_eq!((y, m, d), (2026, 11, 1));
    }

    #[test]
    fn snapshot_round_trips_through_json() {
        let s = UsageSnapshot {
            windows: vec![Window {
                id: "five_hour".into(),
                label: "5-hour".into(),
                length_secs: Some(18000),
                utilization: None,
                resets_at: Some(99),
                state: WindowState::Warning,
            }],
            overage: Overage {
                state: OverageState::Disabled("org".into()),
                resets_at: None,
            },
            blocked: Some(Blocked {
                why: BlockedWhy::Window("five_hour".into()),
                until: Some(99),
            }),
            spend_usd: Some(1.5),
            observed_at: Some(10),
            session_id: Some("s".into()),
        };
        assert_eq!(snapshot_from_json(&snapshot_json(&s)).unwrap(), s);
    }
}
