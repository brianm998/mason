// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1646: what MASON measured on each provider account's own work. Every agent step
//! attempt keeps its account, adapter, model, tokens, cost and duration (`usage_runs`); this
//! sets them against how the tasks went: landed, landed on the first try, sent back by a
//! review, red at a check after develop. The owner-given `tier` and `speed_tps` stay next to
//! the figures, which are marked as measured.
//!
//! A task counts for the account that ran its `develop` step (its last attempt of it; of a
//! round of two attempts, the one kept). Review
//! rejections are red outcomes of steps other than `explore`, `develop`, `test` and `land`;
//! red checks are red outcomes of `test`. Cost is the figure the stream reported, which on a
//! plan is notional (decision 0043). The computation is pure; [`view`] reads the store.
//!
//! Task 3794: [`breakdown`] measures (project, account, model, effort) groups. A task belongs
//! to the group of its first develop session. The groups are not a controlled comparison: the
//! stronger models get the last rounds and the harder tasks.

use crate::daemon::Daemon;
use mason_core::introspect::Attempt;
use mason_protocol::{ProviderGroup, ProviderMeasured, ProviderStats};
use mason_store::{LaunchRow, UsageRun};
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

/// Is this usage row a second develop attempt's (`t<task>r<run>...-alt...`)?
fn second_attempt(attempt: &str) -> bool {
    attempt.contains("-alt")
}

/// Per account: `runs` are the attempts in the window, `attempts` every recorded step outcome,
/// `landed` the tasks that landed, `kept_second` the (task, step run) pairs whose second
/// develop attempt was kept.
pub fn compute(
    runs: &[UsageRun],
    attempts: &[Attempt],
    landed: &BTreeSet<u64>,
    kept_second: &BTreeSet<(u64, u64)>,
) -> BTreeMap<String, Measured> {
    // The developing account of each task: the newest develop attempt's that was kept.
    let mut developer: BTreeMap<u64, (&str, u64)> = BTreeMap::new();
    let kept = |r: &&UsageRun| {
        let second = run_of(&r.attempt).is_some_and(|run| kept_second.contains(&(r.task, run)));
        second_attempt(&r.attempt) == second
    };
    for r in runs.iter().filter(|r| r.step == DEVELOP).filter(kept) {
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

/// `model` as it may be recorded for a session of `adapter`: a Codex session never carries a
/// Claude model name, which its adapter drops before the CLI sees it (task 3794).
pub(crate) fn own_model<'a>(adapter: &str, model: Option<&'a str>) -> Option<&'a str> {
    model.filter(|m| adapter != "codex" || mason_adapter_api::foreign_model(adapter, m).is_none())
}

/// The step run an attempt's key names (`t<task>r<run>...`).
pub(crate) fn run_of(attempt: &str) -> Option<u64> {
    let (_, rest) = attempt.strip_prefix('t')?.split_once('r')?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// The group of a task's first develop session: (project, account, model, effort). `first` is
/// its usage row, `launches` the task's launch rows.
fn group_of(first: &UsageRun, launches: &[&LaunchRow]) -> [String; 4] {
    let mut develop: Vec<&&LaunchRow> = launches.iter().filter(|l| l.step == DEVELOP).collect();
    develop.sort_by_key(|l| (l.run, l.seq));
    let launch = run_of(&first.attempt)
        .and_then(|run| develop.iter().find(|l| l.run == run))
        .or(develop.first());
    let (model, effort) = match launch {
        Some(l) => {
            // A later row of the same session (a resume) may be the one that was told.
            let reported = develop
                .iter()
                .filter(|x| x.run == l.run && x.model == l.model && x.effort == l.effort)
                .map(|x| x.reported_model.as_str())
                .find(|m| !m.is_empty());
            let asked = own_model(&l.provider, Some(&l.model)).unwrap_or_default();
            (reported.unwrap_or(asked).to_string(), l.effort.clone())
        }
        // No launch row: what the attempt itself kept.
        None => (
            own_model(&first.adapter, first.model.as_deref())
                .unwrap_or_default()
                .to_string(),
            String::new(),
        ),
    };
    let or = |s: String, d: &str| if s.is_empty() { d.to_string() } else { s };
    [
        first.project.clone(),
        first.account.clone(),
        or(model, "unknown"),
        or(effort, "default"),
    ]
}

/// The groups of the tasks with a develop session at or after `since`, most tasks first.
/// `runs` and `launches` are all of them, not only the window's: a task's first develop session
/// and its whole cost may be older.
pub fn breakdown(
    runs: &[UsageRun],
    launches: &[LaunchRow],
    attempts: &[Attempt],
    landed: &BTreeSet<u64>,
    since: u64,
) -> Vec<ProviderGroup> {
    let mut mine: BTreeMap<u64, Vec<&UsageRun>> = BTreeMap::new();
    for r in runs {
        mine.entry(r.task).or_default().push(r);
    }
    let mut rows: BTreeMap<u64, Vec<&LaunchRow>> = BTreeMap::new();
    for l in launches {
        rows.entry(l.task).or_default().push(l);
    }
    let mut outcomes: BTreeMap<u64, Vec<&Attempt>> = BTreeMap::new();
    for a in attempts {
        outcomes.entry(a.task).or_default().push(a);
    }
    #[derive(Default)]
    struct Sum {
        g: ProviderGroup,
        ms: (u64, u64),
        tokens: u64,
        cost: f64,
    }
    let mut groups: BTreeMap<[String; 4], Sum> = BTreeMap::new();
    for (task, usage) in &mine {
        let develop = || usage.iter().filter(|r| r.step == DEVELOP);
        if !develop().any(|r| r.at >= since) {
            continue;
        }
        let Some(first) = develop().min_by_key(|r| (run_of(&r.attempt), r.at)) else {
            continue;
        };
        let key = group_of(first, rows.get(task).map_or(&[], Vec::as_slice));
        let s = groups.entry(key).or_default();
        s.g.tasks += 1;
        let ms: u64 = develop().map(|r| r.duration_ms).sum();
        if ms > 0 {
            s.ms.0 += ms;
            s.ms.1 += 1;
        }
        let mut seen: Vec<&Attempt> = outcomes.get(task).cloned().unwrap_or_default();
        seen.sort_by_key(|a| a.at);
        let first_test = seen
            .iter()
            .find(|a| a.step == CHECK && (a.outcome == "green" || a.outcome == "red"));
        s.g.first_test_green += u32::from(first_test.is_some_and(|a| a.outcome == "green"));
        let reds = || seen.iter().filter(|a| a.outcome == "red");
        s.g.red_checks += reds().filter(|a| a.step == CHECK).count() as u32;
        s.g.review_rejections += reds()
            .filter(|a| !NOT_REVIEW.contains(&a.step.as_str()))
            .count() as u32;
        if landed.contains(task) {
            s.g.landed += 1;
            let retried = seen.iter().any(|a| a.step == DEVELOP && a.retry_n > 1);
            s.g.first_try += u32::from(reds().next().is_none() && !retried);
            s.tokens += usage
                .iter()
                .map(|r| r.input.unwrap_or(0) + r.output.unwrap_or(0))
                .sum::<u64>();
            s.cost += usage.iter().filter_map(|r| r.cost_usd).sum::<f64>();
        }
    }
    let mut out: Vec<ProviderGroup> = groups
        .into_iter()
        .map(|([project, account, model, effort], s)| {
            let landed = u64::from(s.g.landed);
            let per_landed = s.tokens.checked_div(landed).filter(|_| s.tokens > 0);
            ProviderGroup {
                project,
                account,
                model,
                effort,
                has_mean_develop: s.ms.1 > 0,
                mean_develop_ms: s.ms.0.checked_div(s.ms.1).unwrap_or(0),
                has_tokens_per_landed: per_landed.is_some(),
                tokens_per_landed: per_landed.unwrap_or(0),
                has_cost_per_landed: landed > 0 && s.cost > 0.0,
                cost_per_landed_usd: if landed > 0 {
                    s.cost / landed as f64
                } else {
                    0.0
                },
                ..s.g
            }
        })
        .collect();
    // Stable: equal counts stay in name order.
    out.sort_by_key(|g| std::cmp::Reverse(g.tasks));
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
    let landed = landed_tasks(d)?;
    let by = compute(&runs, &attempts, &landed, &kept_second(d, &runs));
    let mut providers = vec![];
    for a in d.accounts.iter() {
        let m = by.get(&a.name).cloned().unwrap_or_default();
        let mut p = proto(&a.name, days, &m);
        p.adapter = crate::providers::adapter_name(a.adapter).into();
        p.tier = a.tier.name().into();
        p.speed_tps = a.speed_tps.unwrap_or(0.0);
        providers.push(p);
    }
    Some(ProviderStats {
        days,
        providers,
        groups: vec![],
    })
}

/// The runs whose kept attempt was the second one, of the tasks that have a second attempt's
/// row in `runs`.
fn kept_second(d: &Daemon, runs: &[UsageRun]) -> BTreeSet<(u64, u64)> {
    let tasks: BTreeSet<u64> = runs
        .iter()
        .filter(|r| second_attempt(&r.attempt))
        .map(|r| r.task)
        .collect();
    tasks
        .into_iter()
        .flat_map(|t| {
            crate::attempts::kept_second(&d.task_dir(mason_core::TaskId(t)))
                .into_iter()
                .map(move |run| (t, run))
        })
        .collect()
}

/// The [`breakdown`] over the last `days` days (at `now_s`). Read apart from [`view`], which the
/// monitors poll. `None` when the store cannot be read.
pub fn groups(d: &Daemon, now_s: u64, days: u32) -> Option<Vec<ProviderGroup>> {
    let since = now_s.saturating_sub(u64::from(days) * 86_400);
    let runs = d.store.usage_runs_since(0).ok()?;
    let launches = d.store.launches_since(0).ok()?;
    let attempts = d.store.attempts_between(None, 0, u64::MAX).ok()?;
    // An internal session's row (kind `internal`) is no develop session: its step is its own name.
    Some(breakdown(
        &runs,
        &launches,
        &attempts,
        &landed_tasks(d)?,
        since,
    ))
}

fn landed_tasks(d: &Daemon) -> Option<BTreeSet<u64>> {
    Some(
        d.world()
            .ok()?
            .tasks
            .values()
            .filter(|t| t.landed == Some(mason_core::LandedOutcome::Merged))
            .map(|t| t.id.0)
            .collect(),
    )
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
        let m = compute(&runs, &attempts, &landed, &BTreeSet::new());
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
    fn a_task_with_two_attempts_counts_for_the_kept_one() {
        let row = |key: &str, task: u64, acct: &str, at: u64| UsageRun {
            attempt: key.into(),
            at,
            ..run(task, "develop", acct, 1000, 90, None)
        };
        // The discarded attempt ends last in both tasks.
        let runs = vec![
            row("t1r5-alt", 1, "b", 100),
            row("t1r5", 1, "a", 200),
            row("t2r7", 2, "a", 100),
            row("t2r7-altu1", 2, "b", 200),
        ];
        let kept: BTreeSet<(u64, u64)> = [(1, 5)].into();
        let m = compute(&runs, &[], &BTreeSet::new(), &kept);
        assert_eq!((m["a"].tasks, m["b"].tasks), (1, 1));
        // Task 1 is b's, task 2 a's; each account keeps both rows' steps and tokens.
        assert_eq!((m["a"].steps, m["b"].steps), (2, 2));
        let m = compute(&runs, &[], &BTreeSet::new(), &BTreeSet::new());
        assert_eq!((m["a"].tasks, m["b"].tasks), (2, 0));
    }

    #[test]
    fn each_model_on_one_account_gets_its_own_group() {
        let usage = |task: u64, run_id: u64, model: &str, adapter: &str| UsageRun {
            attempt: format!("t{task}r{run_id}"),
            project: "p".into(),
            model: Some(model.into()).filter(|m: &String| !m.is_empty()),
            adapter: adapter.into(),
            ..run(task, "develop", "a", 1000, 90, Some(1.0))
        };
        let launch = |task: u64, run_id: u64, model: &str, said: &str, provider: &str| LaunchRow {
            task,
            run: run_id,
            seq: 1,
            step: "develop".into(),
            model: model.into(),
            reported_model: said.into(),
            provider: provider.into(),
            ..Default::default()
        };
        let runs = vec![
            // Task 1 starts on sonnet and is escalated to opus for its last round.
            usage(1, 10, "claude-sonnet-5-6", "claude"),
            usage(1, 12, "opus", "claude"),
            usage(2, 20, "claude-sonnet-5-6", "claude"),
            usage(3, 30, "opus", "claude"),
            usage(4, 40, "sonnet", "codex"),
        ];
        let launches = vec![
            launch(1, 12, "opus", "", "claude"),
            launch(1, 10, "sonnet", "claude-sonnet-5-6", "claude"),
            launch(2, 20, "claude-sonnet-5-6", "", "claude"),
            LaunchRow {
                effort: "high".into(),
                ..launch(3, 30, "opus", "", "claude")
            },
            launch(4, 40, "sonnet", "", "codex"),
        ];
        let at = |task: u64, step: &str, outcome: &str, at: u64| Attempt {
            at,
            ..att(task, step, outcome, 1)
        };
        let attempts = vec![
            // Red first, then green: not "first test green".
            at(1, "test", "green", 3),
            at(1, "test", "red", 2),
            // A `fail` is skipped.
            at(2, "test", "fail", 1),
            at(2, "test", "green", 2),
            at(3, "review", "red", 1),
        ];
        let g = breakdown(&runs, &launches, &attempts, &[1, 2].into(), 0);
        let names: Vec<(&str, &str, u32)> = g
            .iter()
            .map(|g| (g.model.as_str(), g.effort.as_str(), g.tasks))
            .collect();
        assert_eq!(
            names,
            [
                ("claude-sonnet-5-6", "default", 2),
                ("opus", "high", 1),
                ("unknown", "default", 1),
            ]
        );
        let s = &g[0];
        assert_eq!((s.project.as_str(), s.account.as_str()), ("p", "a"));
        assert_eq!((s.landed, s.first_try, s.first_test_green), (2, 1, 1));
        assert_eq!((s.red_checks, s.review_rejections), (1, 0));
        // Task 1's two sessions and task 2's one.
        assert_eq!((s.mean_develop_ms, s.tokens_per_landed), (1500, 150));
        assert_eq!(s.cost_per_landed_usd, 1.5);
        assert_eq!(g[1].review_rejections, 1);
        assert!(!g[1].has_cost_per_landed);
        assert!(breakdown(&runs, &launches, &attempts, &BTreeSet::new(), 101).is_empty());
    }

    #[test]
    fn nothing_recorded_means_no_average() {
        let runs = vec![UsageRun {
            task: 1,
            step: "develop".into(),
            account: "a".into(),
            ..Default::default()
        }];
        let m = compute(&runs, &[], &BTreeSet::new(), &BTreeSet::new());
        assert_eq!(m["a"].mean_duration_ms, None);
        assert_eq!(m["a"].tokens_per_step, None);
    }
}
