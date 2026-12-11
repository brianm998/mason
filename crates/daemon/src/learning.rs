// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2102: acting on what the pipeline measures about its own fixes. A fix that did not help
//! is followed by a proposal to revert or replace it; a rule that never fires, or whose blocks
//! the owner keeps writing against, is proposed for removal; a landed task that the owner
//! corrected is offered as a prompt eval case; the critic's estimate error and the shadow
//! routing's agreement rate are reported. Everything here files proposals or writes a log: the
//! owner approves the change, and no routing choice is made from provider statistics.

use crate::daemon::Daemon;
use mason_core::introspect::*;
use mason_core::*;
use mason_protocol::ProviderStats;
use mason_store::FindingRow;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

const DAY_MS: u64 = 24 * 3_600_000;
/// Corrections kept as the source of an eval case, and cases proposed per cycle.
const MAX_CASES: usize = 3;
const MAX_EXPECT: usize = 3;

fn clip(s: &str, n: usize) -> String {
    let t: String = s.trim().chars().take(n).collect();
    t.replace("```", "'''")
}

// ---- lessons ------------------------------------------------------------------------------

/// The owner's corrections between `from` and `to` as plain texts (retry notes, rejection and
/// cancel reasons), for one project or all of them.
pub fn corrections_in(d: &Daemon, project: Option<&str>, from: u64, to: u64) -> Vec<String> {
    d.store
        .interventions(from)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.at < to && project.is_none_or(|p| p == r.project))
        .filter(|r| {
            matches!(
                r.kind.as_str(),
                "retry_note" | "cancel" | "cancel_reason" | "reject" | "reject_reason"
            )
        })
        .map(|r| r.reason)
        .filter(|t| !t.trim().is_empty())
        .collect()
}

/// A lesson finding's source keys as stored, one per line.
pub fn keys_of(f: &FindingRow) -> Vec<String> {
    f.source_keys
        .lines()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(String::from)
        .collect()
}

// ---- a fix that did not help --------------------------------------------------------------

/// Propose reverting the fix of finding `f`, or trying another, with the numbers from before
/// and after. A proposal like any other: the owner approves it.
pub fn file_revert(
    d: &Arc<Daemon>,
    f: &FindingRow,
    before: f64,
    after: f64,
    text: &str,
) -> Result<TaskId, String> {
    let pid = d
        .project_id_by_name(&f.project)
        .ok_or_else(|| format!("no project {}", f.project))?;
    let mut title = format!("Revert or replace the fix from #{}: {}", f.task, f.title);
    if title.chars().count() > 120 {
        title = title.chars().take(119).collect::<String>() + "…";
    }
    let metric = if f.metric.is_empty() {
        "its metric".to_string()
    } else {
        format!("`{}`", f.metric)
    };
    let body = format!(
        "Task #{task} landed a fix for \"{title}\" (finding #{id}, found by `{rule}`). {text}.\n\n\
         **Before:** {metric} was {b:.3} ({bn} of {bd}) when the problem was found.\n\
         **After:** {metric} is {a:.3} ({an} of {ad}) since the fix landed.\n\n\
         {moved} Either revert it (it adds cost and \
         did not help), or replace it with a different fix aimed at the same cause. Say which in \
         the plan, and why.\n\n\
         _Filed by the introspection loop when the verdict `didnt_help` or `no_change` was recorded; project `{project}`._",
        task = f.task,
        title = f.title,
        id = f.id,
        rule = f.rule,
        b = before,
        bn = f.before_num,
        bd = f.before_den,
        a = after,
        an = f.after_num,
        ad = f.after_den,
        project = f.project,
        moved = if mason_core::introspect::is_duration_metric(&f.metric) {
            "The fix did not bring the duration a third of the way back to its baseline."
        } else {
            "The fix did not move the number by half or more."
        },
    );
    let evidence = format!(
        "crates/daemon/src/introspect.rs close_loops recorded didnt_help for finding #{}: {}",
        f.id, text
    );
    let filed = crate::proposals::file(
        d,
        &crate::proposals::Filing {
            from_task: None,
            project: pid,
            title,
            body,
            evidence,
            blocks_task: false,
            explored: true,
            estimate: Some((
                mason_core::proposal::Impact::High,
                mason_core::proposal::Cost::Large,
            )),
            lookback: None,
        },
    )?;
    Ok(filed.task)
}

// ---- rules that earn nothing --------------------------------------------------------------

/// What was recorded about each of `ids` in `project` over the last 30 days, and how long rule
/// hits have been recorded at all.
pub fn rule_uses(d: &Daemon, project: &str, ids: &[String], now: u64) -> (Vec<RuleUse>, u64) {
    let Ok(w) = d.world() else {
        return (vec![], 0);
    };
    let from = now.saturating_sub(RULE_IDLE_MS);
    let notes = d.store.interventions(from).unwrap_or_default();
    let mut uses: Vec<RuleUse> = ids
        .iter()
        .map(|id| RuleUse {
            id: id.clone(),
            ..Default::default()
        })
        .collect();
    let mut first: Option<u64> = None;
    for t in w.tasks.values() {
        let mine = d.project(t.project).is_some_and(|p| p.id == project);
        for h in crate::rules::hits(&d.task_dir(t.id)) {
            let at = h["at_ms"].as_u64().unwrap_or(0);
            first = Some(first.map_or(at, |f| f.min(at)));
            if !mine || at < from {
                continue;
            }
            let Some(u) = uses
                .iter_mut()
                .find(|u| Some(u.id.as_str()) == h["rule"].as_str())
            else {
                continue;
            };
            u.hits += 1;
            if h["action"].as_str() == Some("block") {
                u.blocks += 1;
                let id = u.id.to_lowercase();
                let said = notes.iter().any(|n| {
                    n.task == Some(t.id.0)
                        && n.kind == "retry_note"
                        && n.at >= at
                        && n.reason.to_lowercase().contains(&id)
                });
                u.overridden += u64::from(said);
            }
        }
    }
    (uses, first.map_or(0, |f| now.saturating_sub(f)))
}

/// File a removal proposal for every rule of `ids` that earned nothing. A rule is proposed
/// once: a finding of it, in any state, stops a second.
pub fn file_rule_expiry(d: &Arc<Daemon>, project: &str, ids: &[String], now: u64) -> Vec<TaskId> {
    let (uses, observed) = rule_uses(d, project, ids, now);
    let known = d.store.findings().unwrap_or_default();
    let mut out = vec![];
    for (id, why) in rules_to_retire(&uses, observed) {
        let subject = format!("{project}:{id}");
        if known
            .iter()
            .any(|k| k.rule == "rule_expiry" && k.subject == subject)
        {
            continue;
        }
        let u = uses
            .iter()
            .find(|u| u.id == id)
            .cloned()
            .unwrap_or_default();
        let f = Finding {
            rule: "rule_expiry".into(),
            subject,
            project: project.into(),
            title: format!("Remove rule `{id}`: {why}"),
            body: format!(
                "The rule `{id}` is a candidate for removal because {why}. In the last 30 days it had \
                 {} hit(s), {} of them blocks, and {} block(s) the owner wrote against in a retry note \
                 that names the rule. A rule that never fires is cost without effect; one the owner \
                 keeps overriding is wrong or too broad. Remove it, or narrow it, and say which.",
                u.hits, u.blocks, u.overridden
            ),
            evidence: format!(
                ".mason/rules/{id}.toml has {} hit(s) and {} override(s) recorded in rule-hits.jsonl",
                u.hits, u.overridden
            ),
            metric: String::new(),
            category: String::new(),
            before: None,
            impact: mason_core::proposal::Impact::Low,
            cost: mason_core::proposal::Cost::Small,
            source_keys: vec![],
        };
        if let Ok(Some(t)) = crate::introspect::file_finding(d, f, &Stats::default()) {
            out.push(t);
        }
    }
    out
}

// ---- eval cases from corrections ----------------------------------------------------------

/// For each landed task of the last 30 days that the owner corrected, propose an eval case
/// built from the correction. A task is proposed once.
pub fn file_eval_cases(d: &Arc<Daemon>, now: u64) -> Vec<TaskId> {
    let Ok(w) = d.world() else { return vec![] };
    let known = d.store.findings().unwrap_or_default();
    let rows = d
        .store
        .interventions(now.saturating_sub(30 * DAY_MS))
        .unwrap_or_default();
    let mut tasks: Vec<u64> = rows
        .iter()
        .filter(|r| {
            matches!(
                r.kind.as_str(),
                "retry_note" | "reject" | "reject_reason" | "cancel_reason"
            )
        })
        .filter_map(|r| r.task)
        .collect();
    tasks.sort_unstable();
    tasks.dedup();
    let mut out = vec![];
    for id in tasks {
        if out.len() >= MAX_CASES {
            break;
        }
        let Some(t) = w.tasks.get(&TaskId(id)) else {
            continue;
        };
        if t.landed != Some(LandedOutcome::Merged) {
            continue;
        }
        let subject = format!("task-{id}");
        if known
            .iter()
            .any(|k| k.rule == "eval_case" && k.subject == subject)
        {
            continue;
        }
        let Some(p) = d.project(t.project) else {
            continue;
        };
        let Ok(head) = mason_landing::git::rev_parse(&p.path, &p.base) else {
            continue;
        };
        let expect: Vec<String> = rows
            .iter()
            .filter(|r| r.task == Some(id) && !r.reason.trim().is_empty())
            .filter(|r| matches!(r.kind.as_str(), "retry_note" | "reject" | "reject_reason"))
            .take(MAX_EXPECT)
            .map(|r| {
                format!(
                    "The result takes the owner's correction into account: {}",
                    clip(&r.reason, 300)
                )
            })
            .collect();
        if expect.is_empty() {
            continue;
        }
        let case = crate::prompts_eval::Case {
            file: String::new(),
            task: id,
            project: p.id.clone(),
            head,
            step: "explore".into(),
            title: clip(&t.title, 200),
            body: clip(&t.body, 2000),
            plan: None,
            reason: None,
            logs: None,
            expect,
            slow: None,
        };
        let path = case.path();
        let f = Finding {
            rule: "eval_case".into(),
            subject,
            project: p.id.clone(),
            title: format!("Add the prompt eval case from task #{id}"),
            body: format!(
                "Task #{id} landed after the owner corrected it. Add this case as `{path}` so a \
                 prompt change is judged against the correction the owner had to make:\n\n```toml\n{}```\n\n\
                 Review the `expect` lines before adding it: they are the owner's words.",
                case.to_toml()
            ),
            evidence: format!("{path} is the case to add; the correction is in the interventions of task #{id}"),
            metric: String::new(),
            category: String::new(),
            before: None,
            impact: mason_core::proposal::Impact::Low,
            cost: mason_core::proposal::Cost::Small,
            source_keys: vec![],
        };
        if let Ok(Some(t)) = crate::introspect::file_finding(d, f, &Stats::default()) {
            out.push(t);
        }
    }
    out
}

// ---- the critic's estimate error ----------------------------------------------------------

/// How far the critic's predicted develop minutes were from the actual ones, over the tasks
/// whose critic log was written since `from`.
pub fn critic_error(d: &Daemon, from: u64) -> Option<EstimateError> {
    let w = d.world().ok()?;
    let mut pairs = vec![];
    for t in w.tasks.values().filter(|t| t.state_entered_at.0 >= from) {
        let text =
            std::fs::read_to_string(d.task_dir(t.id).join("critic-log.jsonl")).unwrap_or_default();
        for l in text.lines() {
            let v: Value = serde_json::from_str(l).unwrap_or(Value::Null);
            if let (Some(p), Some(a)) = (
                v["predicted_minutes"].as_f64(),
                v["actual_working_minutes"].as_f64(),
            ) {
                pairs.push((p, a));
            }
        }
    }
    estimate_error(&pairs)
}

// ---- shadow routing -----------------------------------------------------------------------

/// Fewest landed tasks an account needs before its first-try rate is compared.
pub const MIN_LANDED: u32 = 3;

/// The account of `peers` whose measured first-try rate is highest; `None` when fewer than two
/// have enough landed tasks, or the best is tied.
pub fn shadow_prefer(peers: &[String], stats: &ProviderStats) -> Option<String> {
    let mut scored: Vec<(&str, f64)> = peers
        .iter()
        .filter_map(|n| {
            let m = stats.providers.iter().find(|p| &p.account == n)?;
            (m.landed >= MIN_LANDED)
                .then(|| (n.as_str(), f64::from(m.first_try) / f64::from(m.landed)))
        })
        .collect();
    if scored.len() < 2 {
        return None;
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    (scored[0].1 > scored[1].1).then(|| scored[0].0.to_string())
}

fn shadow_file(d: &Daemon) -> std::path::PathBuf {
    d.cfg.data_dir.join("shadow-routing.jsonl")
}

/// Log, for a task the proxy gave `chosen`, which of the equal-priority `peers` the measured
/// statistics would have preferred. Nothing is routed by it.
pub fn shadow_record(
    d: &Daemon,
    task: TaskId,
    chosen: &str,
    peers: &[String],
    stats: &ProviderStats,
) {
    let Some(prefer) = shadow_prefer(peers, stats) else {
        return;
    };
    let line = json!({
        "at": crate::daemon::now_ms(), "task": task.0, "chosen": chosen,
        "preferred": prefer, "agreed": prefer == chosen, "peers": peers,
    });
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(shadow_file(d))
    {
        let _ = writeln!(f, "{line}");
    }
    tracing::info!(%line, "shadow routing: measured preference against the proxy's choice");
}

/// Called where the proxy has chosen an account for a task. Reads the statistics only when
/// two or more accounts of the same priority could have taken it, and once per task.
pub fn shadow_observe(
    d: &Daemon,
    task: TaskId,
    chosen: &str,
    states: &std::collections::BTreeMap<String, crate::proxy::AccountState>,
    req: &crate::proxy::Request,
) {
    let peers = crate::proxy::equal_priority_peers(&d.accounts, states, req, chosen);
    if peers.len() < 2 {
        return;
    }
    {
        let mut seen = d
            .intro
            .shadow_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !seen.insert(task.0) {
            return;
        }
    }
    let now_s = crate::usage::now_secs();
    if let Some(stats) = crate::provider_stats::view(d, now_s, crate::provider_stats::DEFAULT_DAYS)
    {
        shadow_record(d, task, chosen, &peers, &stats);
    }
}

/// `(agreed, total)` over the shadow log.
pub fn shadow_counts(d: &Daemon) -> (u64, u64) {
    let text = std::fs::read_to_string(shadow_file(d)).unwrap_or_default();
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    let (mut agreed, mut total) = (0, 0);
    for l in text.lines() {
        let v: Value = serde_json::from_str(l).unwrap_or(Value::Null);
        if !seen.insert(v["task"].as_u64().unwrap_or(u64::MAX)) {
            continue;
        }
        total += 1;
        agreed += u64::from(v["agreed"].as_bool() == Some(true));
    }
    (agreed, total)
}

/// The shadow routing as the status view shows it.
pub fn shadow_json(d: &Daemon) -> Value {
    let (agreed, total) = shadow_counts(d);
    json!({
        "comparisons": total, "agreed": agreed,
        "agreement_rate": agreement_rate(agreed, total),
        "routing_by_statistics": false,
        "note": "shadow only: the proxy still routes by owner priority and tier",
    })
}
