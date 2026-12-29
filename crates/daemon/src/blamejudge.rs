// SPDX-License-Identifier: GPL-3.0-or-later

//! The light LLM session landing and the test step ask about a red (#2100).
//!
//! It is read-only, runs at the light tier on a checkout of the project, ends with one
//! `submit_blame` and takes a session slot behind every pipeline step. It is advisory: when it
//! cannot start, times out or answers nothing usable, the caller keeps the answer it already
//! had. The prompts and the reading of the reply are `mason_landing::judge`.
//!
//! Tests script the reply with [`script`]: while a script is set no session is started.

use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::{SessionSpec, StepKind};
use mason_adapters::runner::{HoldReason, RunnerConfig, StepEnd, StepRunner};
use mason_core::*;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A scripted answerer: it reads the prompt and gives the reply (`None`: a session that gave none).
pub type Script = Box<dyn Fn(&str) -> Option<Value> + Send + Sync>;

static SCRIPTED: Mutex<Option<Script>> = Mutex::new(None);

/// Test seam: while set, no session is started and `f` answers every question. `None` ends it.
/// Shared by the whole process.
pub fn script(f: Option<Script>) {
    *SCRIPTED.lock().unwrap_or_else(|e| e.into_inner()) = f;
}

fn scripted(prompt: &str) -> Option<Option<Value>> {
    let g = SCRIPTED.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().map(|f| f(prompt))
}

/// Hears the account a session waits for, and why it waits.
pub type OnWait<'a> = &'a mut dyn FnMut(&str, Option<&str>);

/// Ask `prompt` of a light session reading `wt`, on behalf of `task` (whose project's account
/// pays). `None` when there is no usable reply.
///
/// The session waits for a slot of the account for as long as `wanted` says so. `on_wait` hears
/// why it waits, and `None` when a slot it waited for is granted.
#[allow(clippy::too_many_arguments)]
pub fn ask(
    d: &Arc<Daemon>,
    task: TaskId,
    p: &crate::config::ProjectCfg,
    wt: &Path,
    tag: &str,
    prompt: &str,
    wanted: &dyn Fn() -> bool,
    on_wait: OnWait<'_>,
) -> Option<Value> {
    crate::sidepick::run(d, p, true, task.0, |p, again| {
        let tag = format!("{tag}{again}");
        let mut refused = None;
        let said = ask_on(d, task, p, wt, &tag, prompt, wanted, on_wait, &mut refused);
        (said, refused)
    })
}

/// One session of [`ask`] on `p`'s account; `refused` says why the provider would not run it.
#[allow(clippy::too_many_arguments)]
fn ask_on(
    d: &Arc<Daemon>,
    task: TaskId,
    p: &crate::config::ProjectCfg,
    wt: &Path,
    tag: &str,
    prompt: &str,
    wanted: &dyn Fn() -> bool,
    on_wait: OnWait<'_>,
    refused: &mut Option<HoldReason>,
) -> Option<Value> {
    let needs = crate::sched::needs_of(&BTreeMap::new(), Some(&p.account));
    let rank = mason_scheduler::Rank::new(false, 0, 3, now_ms(), task.0, false).debt();
    let mut waited = false;
    let slot = d
        .broker
        .acquire(
            task,
            &format!("#{} {tag}", task.0),
            rank,
            needs,
            wanted,
            &mut |why| {
                waited = true;
                on_wait(&p.account, Some(why));
            },
        )
        .ok()?;
    if waited {
        on_wait(&p.account, None);
    }
    if let Some(r) = scripted(prompt) {
        return r;
    }
    let (agent, eff) = crate::jobs::session_agent_for(d, p);
    let mapped = crate::tier_uses::entry(&eff, "blame-judge");
    let contract = ContractHandle::new(StepKind::Judge, Box::new(NoChecks));
    let key = format!("judge{}x{}{}", task.0, now_ms(), tag.len());
    contract
        .serve_session(d, &d.cfg.sockets_dir().join(format!("{key}.sock")))
        .ok()?;
    let mut spec = SessionSpec::new(StepKind::Judge, prompt, wt);
    spec.model = crate::sidepick::account_model(d, &p.account)
        .or(mapped.model)
        .or_else(|| agent.ladder.first().cloned());
    spec.effort = mapped.effort;
    crate::tier_uses::record(
        d,
        "blame-judge",
        task.0,
        agent.provider.name(),
        &spec.model,
        &spec.effort,
    );
    spec.env = p.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    spec.tool_timeout = Duration::from_secs(120);
    spec.deadline = Some(Duration::from_secs(600));
    spec.run_key = Some(key);
    let adapter = crate::jobs::adapter_for(d, p, wt);
    let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
    let report = runner.run(spec, &contract);
    drop(slot);
    contract.shutdown();
    if let Some(u) = &report.usage {
        crate::usage::record_snapshot(d, &p.account, u);
    }
    *refused = report.hold().cloned();
    match report.end {
        StepEnd::Accepted { submission, .. } => Some(submission),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_sees_the_prompt_and_ends() {
        script(Some(Box::new(|p| {
            p.contains("x")
                .then(|| serde_json::json!({"verdict": "same"}))
        })));
        assert_eq!(
            scripted("x"),
            Some(Some(serde_json::json!({"verdict": "same"})))
        );
        assert_eq!(scripted("y"), Some(None));
        script(None);
        assert_eq!(scripted("x"), None);
    }
}
