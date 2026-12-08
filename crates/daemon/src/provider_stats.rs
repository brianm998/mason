// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1646: what MASON measured on each provider account's own work. Every agent step
//! attempt keeps its account, adapter, model, tokens, cost and duration (`usage_runs`); this
//! sets them against how the tasks went: landed, landed on the first try, sent back by a
//! review, red at a check after develop. The owner-given `tier` and `speed_tps` stay next to
//! the figures, which are marked as measured.
//!
//! A task counts for the account that ran its `develop` step (its last attempt of it). Review
//! rejections are red outcomes of steps other than `explore`, `develop`, `test` and `land`;
//! red checks are red outcomes of `test`. Cost is the figure the stream reported, which on a
//! plan is notional (decision 0043). The computation is pure; [`view`] reads the store.

use crate::daemon::Daemon;
use mason_core::introspect::Attempt;
use mason_protocol::{ProviderMeasured, ProviderStats};
use mason_store::UsageRun;
use std::collections::{BTreeMap, BTreeSet};

/// The window when none is asked for.
pub const DEFAULT_DAYS: u32 = 14;

const DEVELOP: &str = "develop";
const CHECK: &str = "test";
/// Steps whose red outcome is neither a review rejection nor a red check.
const NOT_REVIEW: &[&str] = &["explore", "develop", "test", "land"];

/// The steps of one account in the window, and how its tasks went.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Measured {
    pub steps: u32,
    pub tasks: u32,
    pub landed: u32,
    pub first_try: u32,
    pub review_rejections: u32,
    pub red_checks: u32,
    pub mean_duration_ms: Option<u64>,
    pub tokens_per_step: Option<u64>,
    pub cost_per_landed_usd: Option<f64>,
    /// Models the stream reported, most used first.
    pub models: Vec<String>,
}

/// Per account: `runs` are the attempts in the window, `attempts` every recorded step outcome,
/// `landed` the tasks that landed.
pub fn compute(
    runs: &[UsageRun],
    attempts: &[Attempt],
    landed: &BTreeSet<u64>,
) -> BTreeMap<String, Measured> {
    // The developing account of each task: the newest develop attempt's.
    let mut developer: BTreeMap<u64, (&str, u64)> = BTreeMap::new();
    for r in runs.iter().filter(|r| r.step == DEVELOP) {
        let e = developer.entry(r.task).or_insert((&r.account, r.at));
        if r.at >= e.1 {
            *e = (&r.account, r.at);
        }
    }
    let mut out: BTreeMap<String, Measured> = BTreeMap::new();
    let mut dur: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    let mut tok: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    let mut models: BTreeMap<&str, BTreeMap<&str, u32>> = BTreeMap::new();
    for r in runs {
        let m = out.entry(r.account.clone()).or_default();
        m.steps += 1;
        if r.duration_ms > 0 {
            let d = dur.entry(&r.account).or_default();
            d.0 += r.duration_ms;
            d.1 += 1;
        }
        if r.input.is_some() || r.output.is_some() {
            let t = tok.entry(&r.account).or_default();
            t.0 += r.input.unwrap_or(0) + r.output.unwrap_or(0);
            t.1 += 1;
        }
        if let Some(model) = r.model.as_deref().filter(|m| !m.is_empty()) {
            *models
                .entry(&r.account)
                .or_default()
                .entry(model)
                .or_default() += 1;
        }
    }
    // Per task: the outcomes of its steps.
    let mut cost: BTreeMap<&str, f64> = BTreeMap::new();
    let mut by_task: BTreeMap<u64, Vec<&Attempt>> = BTreeMap::new();
    for a in attempts {
        by_task.entry(a.task).or_default().push(a);
    }
    for (task, (acct, _)) in &developer {
        let m = out.entry((*acct).into()).or_default();
        m.tasks += 1;
        let mine: &[&Attempt] = by_task.get(task).map_or(&[], Vec::as_slice);
        let reds = |pred: &dyn Fn(&str) -> bool| {
            mine.iter()
                .filter(|a| a.outcome == "red" && pred(&a.step))
                .count() as u32
        };
        m.review_rejections += reds(&|s| !NOT_REVIEW.contains(&s));
        m.red_checks += reds(&|s| s == CHECK);
        if landed.contains(task) {
            m.landed += 1;
            let any_red = mine.iter().any(|a| a.outcome == "red");
            let retried = mine.iter().any(|a| a.step == DEVELOP && a.retry_n > 1);
            if !any_red && !retried {
                m.first_try += 1;
            }
            // The whole task's reported cost, whoever ran each step.
            let c: f64 = runs
                .iter()
                .filter(|r| r.task == *task)
                .filter_map(|r| r.cost_usd)
                .sum();
            *cost.entry(acct).or_default() += c;
        }
    }
    for (acct, m) in &mut out {
        m.mean_duration_ms = dur.get(acct.as_str()).map(|(s, n)| s / n);
        m.tokens_per_step = tok.get(acct.as_str()).map(|(s, n)| s / n);
        if m.landed > 0 {
            m.cost_per_landed_usd = cost
                .get(acct.as_str())
                .filter(|c| **c > 0.0)
                .map(|c| c / f64::from(m.landed));
        }
        if let Some(by) = models.get(acct.as_str()) {
            let mut v: Vec<(&&str, &u32)> = by.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            m.models = v.into_iter().map(|(k, _)| (*k).to_string()).collect();
        }
    }
    out
}

fn proto(account: &str, days: u32, m: &Measured) -> ProviderMeasured {
    ProviderMeasured {
        account: account.into(),
        days,
        steps: m.steps,
        tasks: m.tasks,
        landed: m.landed,
        first_try: m.first_try,
        review_rejections: m.review_rejections,
        red_checks: m.red_checks,
        has_mean_duration: m.mean_duration_ms.is_some(),
        mean_duration_ms: m.mean_duration_ms.unwrap_or(0),
        has_tokens_per_step: m.tokens_per_step.is_some(),
        tokens_per_step: m.tokens_per_step.unwrap_or(0),
        has_cost_per_landed: m.cost_per_landed_usd.is_some(),
        cost_per_landed_usd: m.cost_per_landed_usd.unwrap_or(0.0),
        models: m.models.clone(),
        ..Default::default()
    }
}

/// The measured figures of every configured account over the last `days` days (at `now_s`).
/// `None` when the store cannot be read.
pub fn view(d: &Daemon, now_s: u64, days: u32) -> Option<ProviderStats> {
    let since = now_s.saturating_sub(u64::from(days) * 86_400);
    let runs = d.store.usage_runs_since(since).ok()?;
    let attempts = d.store.attempts_between(None, 0, u64::MAX).ok()?;
    let world = d.world().ok()?;
    let landed: BTreeSet<u64> = world
        .tasks
        .values()
        .filter(|t| t.landed == Some(mason_core::LandedOutcome::Merged))
        .map(|t| t.id.0)
        .collect();
    let by = compute(&runs, &attempts, &landed);
    let mut providers = vec![];
    for a in d.accounts.iter() {
        let m = by.get(&a.name).cloned().unwrap_or_default();
        let mut p = proto(&a.name, days, &m);
        p.adapter = crate::providers::adapter_name(a.adapter).into();
        p.tier = a.tier.name().into();
        p.speed_tps = a.speed_tps.unwrap_or(0.0);
        providers.push(p);
    }
    Some(ProviderStats { days, providers })
}

/// The measured figures for one account, for [`ProviderStatus`](mason_protocol::ProviderStatus).
pub fn for_status(stats: &ProviderStats, account: &str) -> Option<ProviderMeasured> {
    stats
        .providers
        .iter()
        .find(|p| p.account == account)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(task: u64, step: &str, acct: &str, ms: u64, out: u64, cost: Option<f64>) -> UsageRun {
        UsageRun {
            attempt: format!("{task}-{step}-{acct}-{ms}"),
            task,
            step: step.into(),
            account: acct.into(),
            model: Some("m".into()),
            input: Some(10),
            output: Some(out),
            cost_usd: cost,
            at: 100,
            duration_ms: ms,
            ..Default::default()
        }
    }

    fn att(task: u64, step: &str, outcome: &str, n: u32) -> Attempt {
        Attempt {
            task,
            project: "p".into(),
            step: step.into(),
            outcome: outcome.into(),
            reason: String::new(),
            signature: String::new(),
            retry_n: n,
            at: 1,
        }
    }

    #[test]
    fn two_accounts_get_their_own_figures() {
        let runs = vec![
            run(1, "explore", "a", 1000, 90, Some(1.0)),
            run(1, "develop", "a", 3000, 190, Some(3.0)),
            run(2, "develop", "b", 5000, 490, None),
            run(3, "develop", "b", 7000, 90, None),
        ];
        let attempts = vec![
            att(1, "develop", "green", 1),
            att(1, "test", "green", 1),
            att(2, "develop", "green", 1),
            att(2, "test", "red", 1),
            att(2, "review", "red", 1),
            att(2, "develop", "green", 2),
            att(3, "develop", "green", 1),
        ];
        let landed: BTreeSet<u64> = [1, 2].into();
        let m = compute(&runs, &attempts, &landed);
        let (a, b) = (&m["a"], &m["b"]);
        assert_eq!((a.steps, a.tasks, a.landed, a.first_try), (2, 1, 1, 1));
        assert_eq!((a.review_rejections, a.red_checks), (0, 0));
        assert_eq!(a.mean_duration_ms, Some(2000));
        assert_eq!(a.tokens_per_step, Some(150));
        assert_eq!(a.cost_per_landed_usd, Some(4.0));
        assert_eq!((b.steps, b.tasks, b.landed, b.first_try), (2, 2, 1, 0));
        assert_eq!((b.review_rejections, b.red_checks), (1, 1));
        assert_eq!(b.mean_duration_ms, Some(6000));
        assert_eq!(b.cost_per_landed_usd, None);
        assert_eq!(b.models, ["m"]);
    }

    #[test]
    fn nothing_recorded_means_no_average() {
        let runs = vec![UsageRun {
            task: 1,
            step: "develop".into(),
            account: "a".into(),
            ..Default::default()
        }];
        let m = compute(&runs, &[], &BTreeSet::new());
        assert_eq!(m["a"].mean_duration_ms, None);
        assert_eq!(m["a"].tokens_per_step, None);
    }
}
