// SPDX-License-Identifier: GPL-3.0-or-later

//! When and how often MASON uses each tier (#3312): the one table of internal sessions (each
//! call site takes its tier from its entry here, so the list the Providers dialog shows cannot
//! drift from what runs), the launch row an internal session leaves, and the per-cell figures
//! the provider model view adds (`uses`, `last_7_days`, `idle`).
//!
//! An internal session's launch row has `kind` [`INTERNAL`], `run` 0 and `step` the use's name.
//! Task-scoped readers (`launches`, `launches_for_task`) skip those rows; [`launches_since`]
//! (the store's) returns every row.

use crate::daemon::{now_ms, Daemon};
use mason_definition::tiers::{Entry, Level, Tier};
use mason_store::{LaunchRow, UsageRun};
use std::collections::{BTreeMap, BTreeSet};

/// `LaunchRow::kind` of an internal session's row.
pub const INTERNAL: &str = "internal";

const DAY_MS: u64 = 86_400_000;
/// A cell with no session in this long is idle.
pub const IDLE_AFTER_DAYS: u64 = 30;
/// The window of the counts.
pub const WINDOW_DAYS: u64 = 7;

/// One internal session of MASON: what it is, and the tier and level it asks for.
#[derive(Clone, Copy, Debug)]
pub struct TierUse {
    pub name: &'static str,
    pub description: &'static str,
    pub tier: Tier,
    pub level: Level,
}

const fn u(name: &'static str, description: &'static str, tier: Tier) -> TierUse {
    TierUse {
        name,
        description,
        tier,
        level: Level::Medium,
    }
}

/// Every internal session that picks a tier. Keep this the only place a tier is named for one.
pub const INTERNAL_USES: &[TierUse] = &[
    u(
        "trust-review",
        "reviews a change to protected files",
        Tier::Strong,
    ),
    u(
        "conflict-resolver",
        "resolves a merge conflict",
        Tier::Light,
    ),
    u(
        "refine",
        "refines a task's text before it starts",
        Tier::Light,
    ),
    u(
        "blame-judge",
        "judges which change broke a red run",
        Tier::Light,
    ),
    u("challenger", "tries to refute a verdict", Tier::Light),
    u("release-notes", "writes release notes", Tier::Light),
    u("critic", "critiques a developed change", Tier::Deep),
    u(
        "triage",
        "answers a question the pipeline cannot",
        Tier::Deep,
    ),
    u(
        "errand",
        "does the errand a question would ask of the owner",
        Tier::Light,
    ),
    u(
        "health-severe",
        "health session for a severe finding",
        Tier::Deep,
    ),
    u(
        "health",
        "health session for an ordinary finding",
        Tier::Light,
    ),
];

/// The entry named `name`. Panics on an unknown name: a call site names its own entry.
pub fn get(name: &str) -> &'static TierUse {
    INTERNAL_USES
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("no internal session use named {name:?}"))
}

/// The mapping entry a use asks for.
pub fn entry(eff: &crate::tiermap::Effective, name: &str) -> Entry {
    let t = get(name);
    eff.mapping.entry(t.tier, t.level)
}

/// Write the launch row of an internal session. `task` is 0 when none is behind it.
pub fn record(
    d: &Daemon,
    name: &str,
    task: u64,
    provider: &str,
    model: &Option<String>,
    effort: &Option<String>,
) {
    let t = get(name);
    let row = LaunchRow {
        run: 0,
        task,
        step: t.name.into(),
        kind: INTERNAL.into(),
        tier: t.tier.name().into(),
        level: t.level.name().into(),
        model: crate::provider_stats::own_model(provider, model.as_deref())
            .unwrap_or_default()
            .into(),
        effort: effort.clone().unwrap_or_default(),
        provider: provider.into(),
        model_from: "the provider mapping".into(),
        effort_from: "the provider mapping".into(),
        at_ms: now_ms(),
        ..Default::default()
    };
    if let Err(e) = d.store.record_launch(row) {
        tracing::warn!(use_ = name, "cannot record the launch: {e}");
    }
}

/// What the dialog shows for one cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellStats {
    pub sessions: u64,
    pub tasks: u64,
    pub tokens: u64,
    /// This cell's sessions over all the adapter's sessions in the window; 0 when none.
    pub share: f64,
    /// No session in [`IDLE_AFTER_DAYS`] days.
    pub idle: bool,
}

fn tokens_of(u: &UsageRun) -> u64 {
    [u.input, u.output, u.cache_read, u.cache_create]
        .iter()
        .flatten()
        .sum()
}

/// The figures of each `(tier, level)` cell for `adapter`, from launch rows and usage runs.
/// Pure: `now_ms` is given, so a test seeds fixed times. A usage run's tokens go to the latest
/// launch of the same task and step that began at or before it.
pub fn summarize(
    launches: &[LaunchRow],
    usage: &[UsageRun],
    adapter: &str,
    now_ms: u64,
) -> BTreeMap<(String, String), CellStats> {
    let week_from = now_ms.saturating_sub(WINDOW_DAYS * DAY_MS);
    let mine: Vec<&LaunchRow> = launches
        .iter()
        .filter(|l| l.provider == adapter && !l.tier.is_empty())
        .collect();
    let total_week = mine.iter().filter(|l| l.at_ms >= week_from).count() as u64;
    let mut out: BTreeMap<(String, String), CellStats> = BTreeMap::new();
    let mut tasks: BTreeMap<(String, String), BTreeSet<u64>> = BTreeMap::new();
    let mut recent: BTreeSet<(String, String)> = BTreeSet::new();
    let idle_from = now_ms.saturating_sub(IDLE_AFTER_DAYS * DAY_MS);
    for l in &mine {
        let key = (l.tier.clone(), l.level.clone());
        let c = out.entry(key.clone()).or_default();
        if l.at_ms >= idle_from {
            recent.insert(key.clone());
        }
        if l.at_ms >= week_from {
            c.sessions += 1;
            if l.task != 0 {
                tasks.entry(key).or_default().insert(l.task);
            }
        }
    }
    for (k, t) in tasks {
        if let Some(c) = out.get_mut(&k) {
            c.tasks = t.len() as u64;
        }
    }
    for u in usage.iter().filter(|u| u.at >= week_from) {
        let best = mine
            .iter()
            .filter(|l| l.task == u.task && l.step == u.step && l.at_ms <= u.at)
            .max_by_key(|l| l.at_ms);
        if let Some(l) = best {
            if let Some(c) = out.get_mut(&(l.tier.clone(), l.level.clone())) {
                c.tokens += tokens_of(u);
            }
        }
    }
    for (k, c) in out.iter_mut() {
        c.idle = !recent.contains(k);
        c.share = if total_week > 0 {
            c.sessions as f64 / total_week as f64
        } else {
            0.0
        };
    }
    out
}

/// The stats of one cell; a cell with no launch row at all is idle.
pub fn cell(all: &BTreeMap<(String, String), CellStats>, tier: &str, level: &str) -> CellStats {
    all.get(&(tier.to_string(), level.to_string()))
        .cloned()
        .unwrap_or(CellStats {
            idle: true,
            ..Default::default()
        })
}

/// The uses of a cell: each agent step of a registered project that asks for it (on `adapter`),
/// and each internal session that does.
pub fn uses_of(
    d: &Daemon,
    adapter: &str,
    tier: &str,
    level: &str,
) -> Vec<mason_protocol::ProviderTierUse> {
    let mut out = vec![];
    for t in INTERNAL_USES
        .iter()
        .filter(|t| t.tier.name() == tier && t.level.name() == level)
    {
        out.push(mason_protocol::ProviderTierUse {
            kind: "internal".into(),
            name: t.name.into(),
            project: String::new(),
            description: t.description.into(),
        });
    }
    for (pid, p) in d.projects() {
        let def = d.current_def(pid);
        for s in def
            .steps
            .iter()
            .filter(|s| s.kind == mason_definition::StepType::Agent)
        {
            let Some((row, _)) = crate::launchview::would_launch(d, &def, pid, 0, &s.name, &[])
            else {
                continue;
            };
            if row.provider == adapter && row.tier == tier && row.level == level {
                out.push(mason_protocol::ProviderTierUse {
                    kind: "step".into(),
                    name: s.name.clone(),
                    project: p.id.clone(),
                    description: String::new(),
                });
            }
        }
    }
    out
}

/// The launch and usage rows of the last [`IDLE_AFTER_DAYS`] days.
pub fn load(d: &Daemon, now: u64) -> (Vec<LaunchRow>, Vec<UsageRun>) {
    let from = now.saturating_sub(IDLE_AFTER_DAYS * DAY_MS);
    (
        d.store.launches_since(from).unwrap_or_default(),
        d.store.usage_runs_since(from).unwrap_or_default(),
    )
}
