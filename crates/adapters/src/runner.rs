// SPDX-License-Identifier: GPL-3.0-or-later

//! The step runner: drives one agent step to an end the pipeline can act on.
//! Code moves tasks; the model works inside the step (Part 1).
//!
//! * A turn that ends with no accepted submission is nudged, up to a limit,
//!   then the step fails.
//! * A usage limit or an outage is a *hold*, never a failure.
//! * `ask` and a long `run_check` end the turn on purpose; the step is then
//!   `Asked` or `Suspended`, holds no agent process, and is resumed later with
//!   a note saying what happened.
//! * Token figures are exactly what the stream reported.

use mason_adapter_api::contract::ContractHandle;
use mason_adapter_api::{
    AgentAdapter, AgentEvent, Outcome, SessionSpec, StepKind, TokenReport, UsageSnapshot,
};
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct RunnerConfig {
    /// How many times a turn that ended with no submission is continued.
    pub max_nudges: u32,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        RunnerConfig { max_nudges: 2 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum HoldReason {
    UsageLimit {
        resets_at: Option<String>,
    },
    ProviderDown {
        detail: String,
    },
    /// The agent cannot authenticate; the owner has to log in again.
    NotLoggedIn {
        detail: String,
    },
    /// The account's prepaid credits are used up.
    CreditsExhausted {
        detail: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum FailReason {
    NoResult {
        nudges: u32,
    },
    Timeout,
    Crash {
        detail: String,
    },
    /// The CLI refused its commands for a reason of the host; the owner fixes the host.
    HostRefusal {
        detail: String,
    },
    /// The step host is gone or never came up: the agent CLI did not crash and
    /// nothing was judged. The daemon starts the step again; it is not a verdict.
    HostLost {
        detail: String,
    },
}

/// What a failed launch or resume ends as: a host that did not come up is a lost
/// host, anything else (the CLI would not start) is a crash.
fn fail_reason_of(e: mason_adapter_api::AdapterError) -> FailReason {
    match e {
        mason_adapter_api::AdapterError::HostStart(io) => FailReason::HostLost {
            detail: format!("the step host did not start: {io}"),
        },
        other => FailReason::Crash {
            detail: other.to_string(),
        },
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StepEnd {
    Accepted {
        tool: String,
        submission: Value,
    },
    /// The developing agent found the task does not hold up. No failure charged.
    ExplorationRequested {
        reason: String,
    },
    /// The agent asked the owner and ended its turn.
    Asked {
        question: Value,
    },
    /// A long check is running under the scheduler; the session is suspended.
    Suspended {
        check_id: String,
    },
    /// A provider-wide wait. Charged to no task.
    Hold(HoldReason),
    Failed(FailReason),
}

/// Would a stronger model help? Yes after an agent that ended its turns with no
/// result or crashed; no after a lost host (a bigger model is the wrong answer to
/// a lost process), a timeout (more model is not more time), a hold
/// (a wait), a question (the owner's turn) or anything that succeeded.
pub fn worth_a_stronger_model(end: &StepEnd) -> bool {
    matches!(
        end,
        StepEnd::Failed(FailReason::NoResult { .. } | FailReason::Crash { .. })
    )
}

#[cfg(test)]
mod ladder_tests {
    use super::*;

    #[test]
    fn only_no_result_and_a_crash_move_up_a_model() {
        assert!(worth_a_stronger_model(&StepEnd::Failed(
            FailReason::NoResult { nudges: 2 }
        )));
        assert!(worth_a_stronger_model(&StepEnd::Failed(
            FailReason::Crash { detail: "x".into() }
        )));
        for end in [
            StepEnd::Failed(FailReason::Timeout),
            StepEnd::Failed(FailReason::HostLost { detail: "x".into() }),
            StepEnd::Hold(HoldReason::UsageLimit { resets_at: None }),
            StepEnd::Hold(HoldReason::ProviderDown { detail: "d".into() }),
            StepEnd::Asked {
                question: serde_json::json!({}),
            },
            StepEnd::Accepted {
                tool: "t".into(),
                submission: serde_json::json!({}),
            },
            StepEnd::ExplorationRequested { reason: "r".into() },
        ] {
            assert!(!worth_a_stronger_model(&end), "{end:?}");
        }
    }
}

/// Sums of what the stream reported. A field is `None` unless some invocation
/// reported it, so a provider that reports nothing shows nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TokenTotals {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_create: Option<u64>,
    pub cost_usd: Option<f64>,
    pub invocations: u32,
    pub invocations_reporting: u32,
}

fn add(a: &mut Option<u64>, b: Option<u64>) {
    if let Some(b) = b {
        *a = Some(a.unwrap_or(0) + b);
    }
}

impl TokenTotals {
    pub fn add(&mut self, t: &TokenReport) {
        add(&mut self.input, t.input);
        add(&mut self.output, t.output);
        add(&mut self.cache_read, t.cache_read);
        add(&mut self.cache_create, t.cache_create);
        if let Some(c) = t.cost_usd {
            self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + c);
        }
        self.invocations_reporting += 1;
    }
}

/// What one CLI run of a step reported (task 2182). A step's session may run the CLI several
/// times (a nudge, a resume, a fresh continuation after a long check); each run's figures are
/// kept apart so the daemon can record every one, and record one again (a run followed anew
/// after a restart) without counting it twice.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunUsage {
    /// The run's own identity: the step host's id (`t7r2-3`) when there is one, else one made
    /// unique in this process.
    pub id: String,
    pub tokens: TokenTotals,
    /// Wall-clock milliseconds this run took.
    pub elapsed_ms: u64,
}

/// An identity for a run whose adapter gives none: unique within this process and, with the
/// clock, across restarts.
fn local_run_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    format!(
        "local-{}-{ms}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    )
}

/// How full the context window got, in tokens, as the stream reported it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextStats {
    /// The fullest and the latest message input. `window` is 0 when nothing was reported.
    pub peak_used: u64,
    pub final_used: u64,
    /// The largest window the events carried, so a stated window replaces a smaller
    /// assumed one.
    pub window: u64,
    pub compactions: u32,
}

impl ContextStats {
    /// Take a [`AgentEvent::Context`] or [`AgentEvent::Compacted`]; other events pass.
    pub fn observe(&mut self, ev: &AgentEvent) {
        match ev {
            AgentEvent::Context { used, window } => {
                self.peak_used = self.peak_used.max(*used);
                self.final_used = *used;
                self.window = self.window.max(*window);
            }
            AgentEvent::Compacted { before, after, .. } => {
                self.compactions += 1;
                // What was in use just before counts toward the peak.
                self.peak_used = self.peak_used.max(before.unwrap_or(0));
                if let Some(a) = after {
                    self.final_used = *a;
                }
            }
            _ => {}
        }
    }

    /// Did the stream say anything?
    pub fn reported(&self) -> bool {
        self.window > 0 || self.compactions > 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StepReport {
    pub end: StepEnd,
    pub session_id: Option<String>,
    pub tokens: TokenTotals,
    pub context: ContextStats,
    pub nudges: u32,
    pub rejections: u32,
    pub api_retries: u32,
    /// The latest usage snapshot the provider gave, stamped on receipt.
    pub usage: Option<UsageSnapshot>,
    pub tool_calls: Vec<String>,
    pub progress: Vec<String>,
    pub proposals: Vec<Value>,
    /// Writes the harness refused: `{tool, path, old, new, detail}` each (task 1713).
    pub denied: Vec<Value>,
    /// Wall-clock milliseconds the session ran, summed over its turns (task 1646).
    pub elapsed_ms: u64,
    /// Each CLI run's own figures, oldest first; `tokens` is their sum (task 2182).
    pub runs: Vec<RunUsage>,
    /// Efforts the provider refused and the adapter replaced: `(asked, used, detail)` (task 2793).
    pub effort_retries: Vec<(String, String, String)>,
    /// Notes the adapter made about its launch, e.g. a dropped foreign model name (task 2961).
    pub warnings: Vec<String>,
    /// The model the session last reported running, when it did (task 3794).
    pub model: Option<String>,
    /// Set when the session ended badly after its submission was accepted: the step ends
    /// as accepted all the same (task 3997).
    pub after_accept: Option<AfterAccept>,
}

/// How a session ended after its submission had been accepted.
#[derive(Clone, Debug, PartialEq)]
pub struct AfterAccept {
    /// For the log and the step's message.
    pub how: String,
    /// The provider hold the end stands for, if it is one: the account is still held.
    pub hold: Option<HoldReason>,
}

impl StepReport {
    /// The provider hold this session ran into, whether or not its work was accepted.
    pub fn hold(&self) -> Option<&HoldReason> {
        match &self.end {
            StepEnd::Hold(reason) => Some(reason),
            _ => self.after_accept.as_ref()?.hold.as_ref(),
        }
    }

    /// A report that says only how a session ended: for one whose result was kept on disk
    /// across a restart, where the session itself is not followed again.
    pub fn ended(end: StepEnd, proposals: Vec<Value>) -> StepReport {
        StepReport {
            end,
            proposals,
            ..StepReport::empty()
        }
    }

    fn empty() -> StepReport {
        StepReport {
            after_accept: None,
            end: StepEnd::Failed(FailReason::NoResult { nudges: 0 }),
            session_id: None,
            tokens: TokenTotals::default(),
            context: ContextStats::default(),
            nudges: 0,
            rejections: 0,
            api_retries: 0,
            usage: None,
            tool_calls: vec![],
            progress: vec![],
            proposals: vec![],
            denied: vec![],
            elapsed_ms: 0,
            runs: vec![],
            effort_retries: vec![],
            warnings: vec![],
            model: None,
        }
    }
}

pub struct StepRunner<'a> {
    adapter: &'a dyn AgentAdapter,
    cfg: RunnerConfig,
}

/// The note sent when a turn ended with no accepted submission. It says what
/// happened and to verify the tree, never to replay the original prompt.
pub fn nudge_note(step: StepKind, nudge: u32) -> String {
    format!(
        "Your turn ended without an accepted submission (reminder {nudge}). Check where the work \
         stands first (look at the files and run git status and git log), then finish it and call {}. \
         Do not stop to ask whether to continue: no human is watching.",
        step.terminal_tools().join(" or ")
    )
}

pub fn check_result_note(check: &str, passed: bool, summary: &str) -> String {
    format!(
        "The check you started ({check}) has finished: {}. {summary}\nVerify the current state of \
         the tree, then continue and finish the step.",
        if passed { "PASSED" } else { "FAILED" }
    )
}

pub fn answer_note(answer: &str) -> String {
    format!(
        "The owner answered your question: {answer}\nVerify the current state of the tree, then \
         continue and finish the step."
    )
}

pub fn hold_note() -> String {
    "The provider was unavailable for a while and your session was paused; nothing was lost. \
     Verify the current state of the tree, then continue and finish the step."
        .into()
}

impl<'a> StepRunner<'a> {
    pub fn new(adapter: &'a dyn AgentAdapter, cfg: RunnerConfig) -> Self {
        StepRunner { adapter, cfg }
    }

    /// Run a step from the start. The contract is wired into the spec here.
    pub fn run(&self, mut spec: SessionSpec, contract: &ContractHandle) -> StepReport {
        spec.accepted = contract.flag();
        spec.contract = Some(contract.clone());
        let report = StepReport::empty();
        match self.adapter.start(spec.clone()) {
            Ok(h) => self.drive(report, h, spec, contract),
            Err(e) => self.fail(report, fail_reason_of(e)),
        }
    }

    /// Take over a session that is already running, found again after the
    /// controller restarted. Nudge and failure counts start afresh.
    pub fn adopt(
        &self,
        handle: Box<dyn mason_adapter_api::SessionHandle>,
        mut spec: SessionSpec,
        contract: &ContractHandle,
    ) -> StepReport {
        spec.accepted = contract.flag();
        spec.contract = Some(contract.clone());
        self.drive(StepReport::empty(), handle, spec, contract)
    }

    /// Continue a step that ended `Asked`, `Suspended` or `Hold`, with a note
    /// saying what happened. Totals accumulate onto `prior`.
    pub fn resume(
        &self,
        prior: StepReport,
        note: String,
        mut spec: SessionSpec,
        contract: &ContractHandle,
    ) -> StepReport {
        spec.accepted = contract.flag();
        spec.contract = Some(contract.clone());
        contract.clear_pending();
        let Some(id) = prior.session_id.clone() else {
            return self.fail(
                prior,
                FailReason::Crash {
                    detail: "no session id to resume".into(),
                },
            );
        };
        match self.adapter.resume(&id, note, spec.clone()) {
            Ok(h) => self.drive(prior, h, spec, contract),
            Err(e) => self.fail(prior, fail_reason_of(e)),
        }
    }

    fn fail(&self, mut r: StepReport, why: FailReason) -> StepReport {
        r.end = StepEnd::Failed(why);
        r
    }

    fn drive(
        &self,
        r: StepReport,
        handle: Box<dyn mason_adapter_api::SessionHandle>,
        spec: SessionSpec,
        contract: &ContractHandle,
    ) -> StepReport {
        let started = std::time::Instant::now();
        let mut r = self.drive_turns(r, handle, spec, contract);
        r.elapsed_ms = r
            .elapsed_ms
            .saturating_add(started.elapsed().as_millis() as u64);
        r
    }

    fn drive_turns(
        &self,
        mut r: StepReport,
        mut handle: Box<dyn mason_adapter_api::SessionHandle>,
        spec: SessionSpec,
        contract: &ContractHandle,
    ) -> StepReport {
        loop {
            r.tokens.invocations += 1;
            let run_started = std::time::Instant::now();
            let mut run = RunUsage {
                id: handle.invocation_id().unwrap_or_else(local_run_id),
                ..Default::default()
            };
            let mut live = false;
            let mut go_live = |spec: &SessionSpec| {
                if !live {
                    live = true;
                    if let Some(f) = &spec.on_live {
                        f();
                    }
                }
            };
            let outcome = loop {
                match handle.next_event() {
                    Some(AgentEvent::Tokens(t)) => {
                        if t.output.unwrap_or(0) > 0 {
                            go_live(&spec);
                        }
                        r.tokens.add(&t);
                        run.tokens.add(&t);
                    }
                    Some(AgentEvent::Model(m)) => {
                        if let Some(f) = &spec.on_model {
                            f(&m);
                        }
                        r.model = Some(m);
                    }
                    Some(AgentEvent::Usage(mut u)) => {
                        u.observed_at = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .ok()
                            .map(|d| d.as_secs());
                        r.usage = Some(u);
                    }
                    Some(AgentEvent::ApiRetry { .. }) => r.api_retries += 1,
                    Some(AgentEvent::Warning(w)) => r.warnings.push(w),
                    Some(AgentEvent::EffortRetry {
                        asked,
                        used,
                        detail,
                    }) => r.effort_retries.push((asked, used, detail)),
                    Some(ev @ AgentEvent::ToolCall { .. }) => {
                        go_live(&spec);
                        if let Some(f) = &spec.on_agent_event {
                            f(&ev);
                        }
                        if let AgentEvent::ToolCall { name, .. } = ev {
                            r.tool_calls.push(name);
                        }
                    }
                    Some(AgentEvent::Denied {
                        tool,
                        path,
                        old,
                        new,
                        detail,
                    }) => {
                        r.denied.push(serde_json::json!({
                            "tool": tool, "path": path, "old": old, "new": new, "detail": detail
                        }));
                    }
                    Some(
                        ev @ (AgentEvent::Plan { .. }
                        | AgentEvent::Skill { .. }
                        | AgentEvent::ToolError { .. }
                        | AgentEvent::FileEdit { .. }),
                    ) => {
                        if let Some(f) = &spec.on_agent_event {
                            f(&ev);
                        }
                    }
                    Some(ev @ AgentEvent::Text(_)) => {
                        go_live(&spec);
                        // The daemon keeps the last messages for a handoff (task 1645).
                        if let Some(f) = &spec.on_agent_event {
                            f(&ev);
                        }
                    }
                    // Pieces of a text whose whole arrives as `Text`: nothing to keep.
                    Some(AgentEvent::TextDelta(_)) => {}
                    Some(ev @ (AgentEvent::Context { .. } | AgentEvent::Compacted { .. })) => {
                        r.context.observe(&ev);
                        if let (Some(f), AgentEvent::Context { .. }) = (&spec.on_agent_event, &ev) {
                            f(&ev);
                        }
                    }
                    Some(
                        ev @ (AgentEvent::CacheTurn { .. } | AgentEvent::ReplayedCacheTurn { .. }),
                    ) => {
                        if let Some(f) = &spec.on_agent_event {
                            f(&ev);
                        }
                    }
                    Some(AgentEvent::Finished(o)) => break o,
                    None => {
                        break Outcome::Crash {
                            detail: "stream ended without Finished".into(),
                        }
                    }
                }
            };
            r.session_id = handle.session_id().or(r.session_id);
            run.tokens.invocations = 1;
            run.elapsed_ms = run_started.elapsed().as_millis() as u64;
            r.runs.push(run);
            let st = contract.state();
            r.rejections = st.rejections;
            r.progress = st.progress.clone();
            r.proposals = st.proposals.clone();
            // What the contract accepted stays accepted, however the session ended after it.
            let outcome = match st.accepted.as_ref().and_then(|_| after_accept(&outcome)) {
                Some(end) => {
                    r.after_accept = Some(end);
                    Outcome::Accepted
                }
                None => outcome,
            };
            match outcome {
                Outcome::Accepted => {
                    let (tool, submission) = st.accepted.unwrap_or_default_pair();
                    r.end = if tool == "request_exploration" {
                        StepEnd::ExplorationRequested {
                            reason: submission["reason"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string(),
                        }
                    } else {
                        StepEnd::Accepted { tool, submission }
                    };
                    return r;
                }
                Outcome::NoResult => {
                    // Ending the turn is the instruction after `ask` and after a long check.
                    if let Some(check_id) = st.suspended_check {
                        r.end = StepEnd::Suspended { check_id };
                        return r;
                    }
                    if let Some(question) = st.asked {
                        r.end = StepEnd::Asked { question };
                        return r;
                    }
                    if r.nudges >= self.cfg.max_nudges {
                        let nudges = r.nudges;
                        return self.fail(r, FailReason::NoResult { nudges });
                    }
                    let Some(id) = r.session_id.clone() else {
                        return self.fail(
                            r,
                            FailReason::Crash {
                                detail: "no session id to nudge".into(),
                            },
                        );
                    };
                    r.nudges += 1;
                    match self
                        .adapter
                        .resume(&id, nudge_note(spec.step, r.nudges), spec.clone())
                    {
                        Ok(h) => handle = h,
                        Err(e) => return self.fail(r, fail_reason_of(e)),
                    }
                }
                Outcome::Timeout => return self.fail(r, FailReason::Timeout),
                Outcome::UsageLimit { resets_at } => {
                    r.end = StepEnd::Hold(HoldReason::UsageLimit { resets_at });
                    return r;
                }
                Outcome::ProviderDown { detail } => {
                    r.end = StepEnd::Hold(HoldReason::ProviderDown { detail });
                    return r;
                }
                Outcome::NotLoggedIn { detail } => {
                    r.end = StepEnd::Hold(HoldReason::NotLoggedIn { detail });
                    return r;
                }
                Outcome::CreditsExhausted { detail } => {
                    r.end = StepEnd::Hold(HoldReason::CreditsExhausted { detail });
                    return r;
                }
                Outcome::Crash { detail } => return self.fail(r, FailReason::Crash { detail }),
                Outcome::HostRefusal { detail } => {
                    return self.fail(r, FailReason::HostRefusal { detail })
                }
                Outcome::HostLost { detail } => {
                    return self.fail(r, FailReason::HostLost { detail })
                }
            }
        }
    }
}

/// `Some` for an end that would lose work already accepted. A host's refusal is not one: it
/// outranks anything the agent submitted.
fn after_accept(end: &Outcome) -> Option<AfterAccept> {
    let (how, hold) = match end {
        Outcome::Timeout => ("it ran out of time".to_string(), None),
        Outcome::Crash { detail } => (format!("the agent crashed: {detail}"), None),
        Outcome::HostLost { detail } => (format!("its host was lost: {detail}"), None),
        Outcome::UsageLimit { resets_at } => (
            "it hit a usage limit".to_string(),
            Some(HoldReason::UsageLimit {
                resets_at: resets_at.clone(),
            }),
        ),
        Outcome::ProviderDown { detail } => (
            format!("the provider was down: {detail}"),
            Some(HoldReason::ProviderDown {
                detail: detail.clone(),
            }),
        ),
        Outcome::NotLoggedIn { detail } => (
            format!("the agent was not logged in: {detail}"),
            Some(HoldReason::NotLoggedIn {
                detail: detail.clone(),
            }),
        ),
        Outcome::CreditsExhausted { detail } => (
            format!("the credits ran out: {detail}"),
            Some(HoldReason::CreditsExhausted {
                detail: detail.clone(),
            }),
        ),
        Outcome::Accepted | Outcome::NoResult | Outcome::HostRefusal { .. } => return None,
    };
    Some(AfterAccept { how, hold })
}

trait OrDefaultPair {
    fn unwrap_or_default_pair(self) -> (String, Value);
}

impl OrDefaultPair for Option<(String, Value)> {
    fn unwrap_or_default_pair(self) -> (String, Value) {
        self.unwrap_or_else(|| ("unknown".into(), Value::Null))
    }
}
