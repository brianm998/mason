// SPDX-License-Identifier: GPL-3.0-or-later

//! The built-in merge-conflict resolver (task 2099): one short light-tier session in the
//! integration or task worktree, given both sides' diffs and the conflict hunks. The landing
//! crate gates what it leaves ([`mason_landing::agent`]); this is only the session and the
//! record of how each attempt ended.

use crate::Daemon;
use mason_adapter_api::{Access, AgentEvent, Outcome as AgentOutcome, SessionSpec, StepKind};
use mason_adapters::runner::HoldReason;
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
            None,
            None,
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

/// Asks whether a running session should be stopped, and why.
pub(crate) type StopCheck<'a> = dyn Fn() -> Option<String> + Sync + 'a;

/// How often the stop function is asked while no event arrives.
const STOP_POLL: Duration = Duration::from_millis(500);

/// A bounded landing chat with write access to its worktree. It has no pipeline tools, except
/// that the fix session passes `checks`, a contract that offers `run_check` alone (task 3850).
#[allow(clippy::too_many_arguments)]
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
    // Asked on a short timer while the session runs: `Some(why)` stops it (`End::Stopped`).
    stop: Option<&StopCheck<'_>>,
    checks: Option<&mason_adapter_api::ContractHandle>,
) -> (End, Vec<String>) {
    let read_only = false;
    let first = crate::sidepick::pick(d, p, read_only);
    // What a second attempt starts from (task 4593): the worktree as the first one found it.
    let before = (d.accounts.len() > 1)
        .then(|| crate::sidepick::Snapshot::take(wt))
        .flatten();
    let mut said = (End::Failed("no session started".into()), vec![]);
    crate::sidepick::run_from(d, p, first, read_only, side.2.unwrap_or(0), |on, again| {
        if !again.is_empty() {
            // Without the clean state back, the first end stands.
            if !before.as_ref().is_some_and(|b| b.restore(wt)) {
                return ((), None);
            }
        }
        let key = format!("{}{again}", side.0);
        let (end, text, refused) = attempt(
            d,
            on,
            wt,
            prompt,
            deadline,
            (key, side.1, side.2),
            live.clone(),
            stop,
            checks,
        );
        said = (end, text);
        ((), refused)
    });
    said
}

/// One session of [`run_session`] on `p`'s account, and why the provider refused it, if it did.
#[allow(clippy::too_many_arguments)]
fn attempt(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    wt: &std::path::Path,
    prompt: &str,
    deadline: Duration,
    side: (String, crate::holds::SideKind, Option<u64>),
    live: Option<(String, String)>,
    stop: Option<&StopCheck<'_>>,
    checks: Option<&mason_adapter_api::ContractHandle>,
) -> (End, Vec<String>, Option<HoldReason>) {
    // One gate for every side session (task 2930): a held or paused account starts nothing, a
    // task's tokens count against its budget, and a limit holds the account.
    let key = side.0.clone();
    let sess = match crate::holds::side_session(d, &p.account, side.2, side.1) {
        Ok(s) => s,
        Err(why) => {
            let end = End::Failed(format!("no session started ({why})"));
            return (end, vec![], None);
        }
    };
    let _slot = side.2.and_then(|t| {
        let needs = crate::sched::needs_of(&std::collections::BTreeMap::new(), Some(&p.account));
        let rank =
            mason_scheduler::Rank::new(false, 0, 3, crate::daemon::now_ms(), t, false).debt();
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
    let (agent, eff) = crate::jobs::session_agent_for(d, p);
    let entry = crate::tier_uses::entry(&eff, "conflict-resolver");
    let adapter = crate::jobs::adapter_for(d, p, wt);
    let (kind, tools) = session_tools(checks.is_some());
    let mut spec = SessionSpec::new(kind, prompt, wt);
    spec.tools = Some(tools);
    spec.contract = checks.cloned();
    spec.model = crate::sidepick::account_model(d, &p.account)
        .or(entry.model)
        .or_else(|| agent.ladder.first().cloned());
    spec.effort = entry.effort;
    crate::tier_uses::record(
        d,
        "conflict-resolver",
        side.2.unwrap_or(0),
        agent.provider.name(),
        &spec.model,
        &spec.effort,
    );
    spec.access = Some(Access::Write);
    spec.env = p.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    // A check may take all the time the session has left.
    spec.tool_timeout = match checks {
        Some(_) => deadline + Duration::from_secs(60),
        None => Duration::from_secs(120),
    };
    spec.deadline = Some(deadline);
    spec.run_key = Some(key.clone());
    let mut tracker =
        live.map(|(k, kind)| crate::fixvisible::Tracker::start(&d.cfg.data_dir, &k, &kind, &key));
    // A session MASON cannot send back gets a missing co-author line added (task 4741).
    let signed = (!agent.commit_credit_off)
        .then(|| d.accounts.iter().find(|a| a.name == p.account))
        .flatten()
        .zip(mason_landing::git::rev_parse(wt, "HEAD").ok());
    let mut h = match adapter.start(spec) {
        Ok(h) => h,
        Err(e) => {
            if let Some(t) = tracker {
                t.finish();
            }
            let end = End::Failed(format!("the agent could not be started: {e}"));
            return (end, vec![], None);
        }
    };
    let mut text = Vec::new();
    let cancel = h.canceller();
    let mut refused = None;
    // The model the session names, never the one asked for: the adapter may have dropped it.
    let mut ran = None;
    let end = supervise(stop, cancel, STOP_POLL, || {
        drive(
            d,
            p,
            &mut *h,
            &mut tracker,
            &mut text,
            &mut tokens,
            &mut refused,
            &mut ran,
            &sess,
            &key,
            started,
        )
    });
    if let Some(t) = tracker {
        t.finish();
    }
    if let Some((account, before)) = signed {
        if let Some(line) = crate::commit_credit::line_of(account, ran.as_deref()) {
            let wanted = crate::commit_credit::wanted(account, &[], ran.is_some());
            crate::commit_credit::add_missing(wt, &before, &line, &wanted);
        }
    }
    (end, text, refused)
}

/// The step kind and pipeline tools of a landing session: the fix session (`fix`) has
/// `run_check` alone, the conflict resolver none. Neither is an owner chat with choices to
/// offer (task 2263).
fn session_tools(fix: bool) -> (StepKind, Vec<String>) {
    if fix {
        (StepKind::LandingFix, vec!["run_check".to_string()])
    } else {
        (StepKind::Chat, vec![])
    }
}

/// Run `run` (a session's event loop) while `stop` is asked every `poll`. When it gives a
/// reason, `cancel` ends the session, which makes `run` return, and the end is
/// `End::Stopped(reason)` whatever `run` returned.
fn supervise(
    stop: Option<&StopCheck<'_>>,
    cancel: mason_adapter_api::Canceller,
    poll: Duration,
    run: impl FnOnce() -> End,
) -> End {
    let stopped: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let over = std::sync::atomic::AtomicBool::new(false);
    let result = std::thread::scope(|sc| {
        if let Some(stop) = stop {
            sc.spawn(|| {
                while !over.load(std::sync::atomic::Ordering::SeqCst) {
                    if let Some(why) = stop() {
                        *stopped.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
                        cancel();
                        return;
                    }
                    std::thread::sleep(poll);
                }
            });
        }
        let r = run();
        over.store(true, std::sync::atomic::Ordering::SeqCst);
        r
    });
    match stopped.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some(why) => End::Stopped(why),
        None => result,
    }
}

#[allow(clippy::too_many_arguments)]
fn drive(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    h: &mut dyn mason_adapter_api::SessionHandle,
    tracker: &mut Option<crate::fixvisible::Tracker>,
    text: &mut Vec<String>,
    tokens: &mut mason_adapters::runner::TokenTotals,
    refused: &mut Option<HoldReason>,
    model: &mut Option<String>,
    sess: &crate::holds::SideSession,
    key: &str,
    started: std::time::Instant,
) -> End {
    while let Some(ev) = h.next_event() {
        if let Some(t) = tracker.as_mut() {
            t.event(&ev);
        }
        match ev {
            AgentEvent::Text(s) => text.push(s),
            AgentEvent::Model(m) => *model = Some(m),
            AgentEvent::Tokens(t) => {
                tokens.input = Some(tokens.input.unwrap_or(0) + t.input.unwrap_or(0));
                tokens.output = Some(tokens.output.unwrap_or(0) + t.output.unwrap_or(0));
                tokens.cache_read =
                    Some(tokens.cache_read.unwrap_or(0) + t.cache_read.unwrap_or(0));
                tokens.cache_create =
                    Some(tokens.cache_create.unwrap_or(0) + t.cache_create.unwrap_or(0));
                tokens.cost_usd = t.cost_usd.map(|c| tokens.cost_usd.unwrap_or(0.0) + c);
            }
            AgentEvent::Usage(u) => crate::usage::record_snapshot(d, &p.account, &u),
            AgentEvent::Finished(end) => {
                *refused = crate::holds::hold_reason_of(&end);
                sess.record(
                    d,
                    &p.id,
                    key,
                    None,
                    started.elapsed().as_millis() as u64,
                    tokens,
                );
                return match end {
                    AgentOutcome::Accepted | AgentOutcome::NoResult => End::Done,
                    AgentOutcome::Timeout => End::TimedOut,
                    other => End::Failed(format!("{other:?}")),
                };
            }
            _ => {}
        }
    }
    End::Failed("the session ended without a result".into())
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

#[cfg(test)]
mod stop_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_stop_function_returning_a_reason_ends_the_session_as_stopped() {
        // A session that blocks until it is cancelled, then reports a failure as a killed one does.
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let cancel: mason_adapter_api::Canceller =
            Arc::new(move || flag.store(true, Ordering::SeqCst));
        let stop = || Some("abandoned by the owner: test".to_string());
        let end = supervise(Some(&stop), cancel, Duration::from_millis(1), || {
            while !cancelled.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            End::Failed("killed".into())
        });
        assert_eq!(end, End::Stopped("abandoned by the owner: test".into()));
        assert!(cancelled.load(Ordering::SeqCst));
    }

    #[test]
    fn only_the_fix_session_has_a_tool() {
        assert_eq!(session_tools(false), (StepKind::Chat, vec![]));
        let (kind, tools) = session_tools(true);
        assert_eq!(tools, ["run_check"]);
        assert_eq!(kind.tools(), ["run_check"]);
        assert!(kind.terminal_tools().is_empty());
    }

    #[test]
    fn no_stop_function_runs_the_session_to_its_end() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let cancel: mason_adapter_api::Canceller =
            Arc::new(move || flag.store(true, Ordering::SeqCst));
        let end = supervise(None, cancel.clone(), Duration::from_millis(1), || End::Done);
        assert_eq!(end, End::Done);
        // A stop function that never answers leaves the end alone too.
        let never = || None;
        let end = supervise(Some(&never), cancel, Duration::from_millis(1), || {
            End::TimedOut
        });
        assert_eq!(end, End::TimedOut);
        assert!(!cancelled.load(Ordering::SeqCst));
    }
}
