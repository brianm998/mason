// SPDX-License-Identifier: GPL-3.0-or-later

//! The built-in merge-conflict resolver (task 2099): one short light-tier session in the
//! integration or task worktree, given both sides' diffs and the conflict hunks. The landing
//! crate gates what it leaves ([`mason_landing::agent`]); this is only the session and the
//! record of how each attempt ended.

use crate::Daemon;
use mason_adapter_api::{Access, AgentEvent, Outcome as AgentOutcome, SessionSpec, StepKind};
use mason_core::*;
use mason_landing::agent::{ConflictAgent, End, Outcome, Request, INSTRUCTIONS};
use std::sync::Arc;
use std::time::Duration;

/// Where each attempt is recorded, one JSON object per line.
pub const RUNS_FILE: &str = "conflict-resolver-runs.jsonl";

pub struct SessionResolver {
    d: Arc<Daemon>,
    project: ProjectId,
}

impl std::fmt::Debug for SessionResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SessionResolver({})", self.project.0)
    }
}

impl SessionResolver {
    pub fn new(d: Arc<Daemon>, project: ProjectId) -> SessionResolver {
        SessionResolver { d, project }
    }
}

impl ConflictAgent for SessionResolver {
    fn resolve(&self, req: &Request<'_>) -> End {
        let d = &self.d;
        let Some(p) = d.project(self.project) else {
            return End::Failed("the project is gone".into());
        };
        let task_text = d.world().ok().and_then(|w| {
            w.tasks
                .get(&TaskId(req.task))
                .map(|t| format!("TASK #{}: {}\n{}", req.task, t.title, t.body))
        });
        let prompt = format!(
            "{INSTRUCTIONS}\n\nConflicted files: {}\n\n{}\n\n{}",
            req.files.join(", "),
            task_text.unwrap_or_default(),
            req.context
        );
        run_session(
            d,
            p,
            req.wt,
            &prompt,
            req.deadline,
            (
                format!("conflict{}x{}", req.task, crate::daemon::now_ms()),
                crate::holds::SideKind::Conflict,
                Some(req.task),
            ),
            Some((
                format!("p{}", p.id),
                format!("conflict resolver for task #{}", req.task),
            )),
        )
        .0
    }

    fn record(&self, task: u64, files: &[String], outcome: Outcome) {
        tracing::info!(task, outcome = outcome.name(), "conflict resolver");
        let line = serde_json::json!({
            "at_ms": crate::daemon::now_ms(),
            "project": self.project.0,
            "task": task,
            "files": files,
            "outcome": outcome.name(),
        });
        let path = self.d.cfg.data_dir.join(RUNS_FILE);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write;
            let _ = writeln!(f, "{line}");
        }
    }
}

/// The resolver for a project whose landing file turns it on.
pub fn for_project(d: &Arc<Daemon>, project: ProjectId, on: bool) -> Option<SessionResolver> {
    on.then(|| SessionResolver::new(d.clone(), project))
}

/// A bounded landing chat with write access to its worktree and no pipeline tools.
pub(crate) fn run_session(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    wt: &std::path::Path,
    prompt: &str,
    deadline: Duration,
    // The run's key, which side session this is and the task it belongs to (`None`: a batch's own).
    side: (String, crate::holds::SideKind, Option<u64>),
    // The live progress file's key and the kind it names (s2959); `None` keeps no progress.
    live: Option<(String, String)>,
) -> (End, Vec<String>) {
    // One gate for every side session (task 2930): a held or paused account starts nothing, a
    // task's tokens count against its budget, and a limit holds the account.
    let key = side.0.clone();
    let sess = match crate::holds::side_session(d, &p.account, side.2, side.1) {
        Ok(s) => s,
        Err(why) => return (End::Failed(format!("no session started ({why})")), vec![]),
    };
    let _slot = side.2.and_then(|t| {
        let needs = crate::sched::needs_of(&std::collections::BTreeMap::new(), Some(&p.account));
        let rank = mason_scheduler::Rank::new(false, 0, 3, crate::daemon::now_ms(), t, false).debt();
        d.broker
            .acquire(
                TaskId(t),
                &format!("#{t} {}", side.1.name()),
                rank,
                needs,
                &|| true,
                &mut |_why| {},
            )
            .ok()
    });
    let started = std::time::Instant::now();
    let mut tokens = mason_adapters::runner::TokenTotals::default();
    let (_, eff) = crate::jobs::session_agent_for(d, p);
    let entry = eff.mapping.entry(
        mason_definition::tiers::Tier::Light,
        mason_definition::tiers::Level::default(),
    );
    let adapter = crate::jobs::adapter_for(d, p, wt);
    let mut spec = SessionSpec::new(StepKind::Chat, prompt, wt);
    // Not an owner chat: no owner to offer choices to (task 2263).
    spec.tools = Some(vec![]);
    spec.model = entry.model.or_else(|| p.agent().ladder.first().cloned());
    spec.effort = entry.effort;
    spec.access = Some(Access::Write);
    spec.env = p.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    spec.tool_timeout = Duration::from_secs(120);
    spec.deadline = Some(deadline);
    spec.run_key = Some(key.clone());
    let mut tracker = live
        .map(|(k, kind)| crate::fixvisible::Tracker::start(&d.cfg.data_dir, &k, &kind, &key));
    let mut h = match adapter.start(spec) {
        Ok(h) => h,
        Err(e) => {
            if let Some(t) = tracker {
                t.finish();
            }
            return (
                End::Failed(format!("the agent could not be started: {e}")),
                vec![],
            );
        }
    };
    let mut text = Vec::new();
    while let Some(ev) = h.next_event() {
        if let Some(t) = tracker.as_mut() {
            t.event(&ev);
        }
        match ev {
            AgentEvent::Text(s) => text.push(s),
            AgentEvent::Tokens(t) => {
                tokens.input = Some(tokens.input.unwrap_or(0) + t.input.unwrap_or(0));
                tokens.output = Some(tokens.output.unwrap_or(0) + t.output.unwrap_or(0));
                tokens.cache_read = Some(tokens.cache_read.unwrap_or(0) + t.cache_read.unwrap_or(0));
                tokens.cache_create =
                    Some(tokens.cache_create.unwrap_or(0) + t.cache_create.unwrap_or(0));
                tokens.cost_usd = t.cost_usd.map(|c| tokens.cost_usd.unwrap_or(0.0) + c);
            }
            AgentEvent::Usage(u) => crate::usage::record_snapshot(d, &p.account, &u),
            AgentEvent::Finished(end) => {
                if let Some(r) = crate::holds::hold_reason_of(&end) {
                    sess.ended_hold(d, &r);
                }
                sess.record(
                    d,
                    &p.id,
                    &key,
                    None,
                    started.elapsed().as_millis() as u64,
                    &tokens,
                );
                let end = match end {
                    AgentOutcome::Accepted | AgentOutcome::NoResult => End::Done,
                    AgentOutcome::Timeout => End::TimedOut,
                    other => End::Failed(format!("{other:?}")),
                };
                if let Some(t) = tracker {
                    t.finish();
                }
                return (end, text);
            }
            _ => {}
        }
    }
    if let Some(t) = tracker {
        t.finish();
    }
    (
        End::Failed("the session ended without a result".into()),
        text,
    )
}

/// Where the resolver runs of each batch's assembly are kept, one JSON object per line
/// (task 2818).
pub const BATCH_RUNS_FILE: &str = "batch-resolver-runs.jsonl";

/// Keep the resolver runs of a batch's assembly, for `batch_detail`.
pub fn record_batch_runs(
    data_dir: &std::path::Path,
    batch: u64,
    runs: &[mason_landing::batch::ResolverRun],
) {
    if runs.is_empty() {
        return;
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join(BATCH_RUNS_FILE))
    else {
        return;
    };
    use std::io::Write;
    for r in runs {
        let line = serde_json::json!({
            "batch": batch,
            "task": r.task,
            "files": r.files,
            "outcome": r.outcome,
            "ms": r.ms,
            "parallel": r.parallel,
        });
        let _ = writeln!(f, "{line}");
    }
}

/// The resolver runs kept for a batch, in the order they ended.
pub fn batch_runs(
    data_dir: &std::path::Path,
    batch: u64,
) -> Vec<mason_landing::batch::ResolverRun> {
    let text = std::fs::read_to_string(data_dir.join(BATCH_RUNS_FILE)).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["batch"].as_u64() == Some(batch))
        .map(|v| mason_landing::batch::ResolverRun {
            task: v["task"].as_u64().unwrap_or(0),
            files: v["files"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            outcome: v["outcome"].as_str().unwrap_or("").to_string(),
            ms: v["ms"].as_u64().unwrap_or(0),
            parallel: v["parallel"].as_bool().unwrap_or(false),
        })
        .collect()
}

/// A forming batch's assembly progress in words and when it last moved, if it is assembling.
pub fn forming_progress(d: &Daemon, batch: u64) -> Option<(String, u64)> {
    d.landing().forming_of(batch)
}
