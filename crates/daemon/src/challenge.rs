// SPDX-License-Identifier: GPL-3.0-or-later

//! The challenger (task 2272, decision 2071): a second, short, read-only session that tries to
//! disprove what a cause diagnosis (`diagcause`) or a health session (`health`) recommends,
//! before the owner reads it.
//!
//! It is given the facts the first session was given and the answer it submitted, and checks
//! counterfactuals: does the same failure appear on tasks that do not share the suspected cause,
//! at the base, did the metric move before the suspected change, did it recover when the change
//! was reverted. It ends with `submit_challenge`: `holds` or `refuted`, with the checks it made.
//!
//! `[challenge] mode` in a project's file:
//!
//! * `off`: no challenger.
//! * `shadow` (the default for the project with a `[self]` table, MASON's own): the challenge is
//!   run after the card is posted (or the verdict carried out) and stored beside it. Nothing
//!   changes: not the card, not what is applied, not when.
//! * `active`: the challenge runs before the card is posted. A `refuted` challenge sends the
//!   answer back to its session once, with the evidence; the second answer is posted with the
//!   challenge attached and is left to the owner (never applied by itself). A challenge that
//!   holds is attached to the card and changes nothing else.
//!
//! A challenge that cannot start, times out or answers nothing usable leaves the card as it was.
//! Each challenge counts against the project's daily cause budget ([`spent`]); when that is
//! spent, no challenge runs. Task-level failure cards (`diagnose.rs`) are not challenged.

use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use crate::holds::SideKind;
use mason_adapter_api::{SessionSpec, StepKind};
use mason_adapters::runner::{HoldReason, RunnerConfig, StepEnd, StepRunner};
use mason_core::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use toml_edit::DocumentMut;

/// The challenger's deadline: a short session.
pub const DEADLINE_S: u64 = 600;
const DAY_MS: u64 = 86_400_000;
/// The health log kind a health challenge is stored under.
pub const HEALTH_KIND: &str = "challenge";
/// Characters of the facts given to the challenger.
const FACTS_MAX: usize = 30_000;

// ---- configuration --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    Shadow,
    Active,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Shadow => "shadow",
            Mode::Active => "active",
        }
    }
}

/// `[challenge]` of a project file: `Some(mode)` when it names one.
pub fn parse_cfg(id: &str, doc: &DocumentMut) -> Result<Option<Mode>, String> {
    let Some(item) = doc.get("challenge") else {
        return Ok(None);
    };
    let t = item
        .as_table_like()
        .ok_or_else(|| format!("{id}: `[challenge]` is a table"))?;
    let mut mode = None;
    for (k, v) in t.iter() {
        match k {
            "mode" => {
                mode = Some(match v.as_str() {
                    Some("off") => Mode::Off,
                    Some("shadow") => Mode::Shadow,
                    Some("active") => Mode::Active,
                    _ => {
                        return Err(format!(
                            "{id}: `[challenge] mode` must be \"off\", \"shadow\" or \"active\""
                        ))
                    }
                })
            }
            other => return Err(format!("{id}: unknown key `[challenge] {other}`")),
        }
    }
    Ok(mode)
}

/// The mode when the file names none: shadow for MASON's own project, off for the rest.
pub fn default_mode(is_self: bool) -> Mode {
    if is_self {
        Mode::Shadow
    } else {
        Mode::Off
    }
}

impl crate::config::ProjectCfg {
    /// The challenger's mode (validated when the project loaded).
    pub fn challenge_mode(&self) -> Mode {
        self.overlay_text
            .parse::<DocumentMut>()
            .ok()
            .and_then(|d| parse_cfg(&self.id, &d).ok())
            .flatten()
            .unwrap_or_else(|| default_mode(self.self_cfg.is_some()))
    }
}

// ---- pure: the challenge and what follows from it -------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Holds,
    Refuted,
    /// The session failed, timed out or gave nothing usable.
    None,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Holds => "holds",
            Verdict::Refuted => "refuted",
            Verdict::None => "none",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub verdict: Verdict,
    pub reason: String,
    pub evidence: Vec<String>,
}

impl Challenge {
    /// A `submit_challenge` submission as a challenge.
    pub fn from_submission(v: &Value) -> Challenge {
        let verdict = match v["verdict"].as_str() {
            Some("holds") => Verdict::Holds,
            Some("refuted") => Verdict::Refuted,
            _ => Verdict::None,
        };
        Challenge {
            verdict,
            reason: v["reason"].as_str().unwrap_or("").trim().to_string(),
            evidence: v["evidence"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }

    /// No usable answer, and why.
    pub fn failed(why: &str) -> Challenge {
        Challenge {
            verdict: Verdict::None,
            reason: why.to_string(),
            evidence: vec![],
        }
    }

    /// As stored beside a card or in the health log.
    pub fn to_json(&self, mode: Mode, at: u64) -> Value {
        json!({
            "verdict": self.verdict.name(),
            "reason": self.reason,
            "evidence": self.evidence,
            "mode": mode.name(),
            "at": at,
        })
    }

    /// The one line a card or a session's messages carry.
    pub fn card_line(&self) -> String {
        let checks = if self.evidence.is_empty() {
            String::new()
        } else {
            format!(" (checked: {})", self.evidence.join("; "))
        };
        match self.verdict {
            Verdict::Refuted => format!(
                "Challenger refuted the first answer: {}{checks}",
                self.reason
            ),
            Verdict::Holds => format!("Challenger could not disprove it: {}{checks}", self.reason),
            Verdict::None => format!("Challenger gave no answer: {}", self.reason),
        }
    }
}

/// What happens to a submitted answer after its challenge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Post it (with the challenge attached in active mode).
    Post,
    /// Send it back to its session once, with the challenge's evidence.
    Reask,
}

/// Only an active, refuting challenge of a first answer sends it back; the second answer is
/// posted whatever a challenge would say of it.
pub fn next(mode: Mode, c: &Challenge, reasked: bool) -> Next {
    if mode == Mode::Active && c.verdict == Verdict::Refuted && !reasked {
        Next::Reask
    } else {
        Next::Post
    }
}

/// Whether a health verdict is challenged: it carried something out or filed something.
pub fn health_challengeable(a: &Value) -> bool {
    ["acted", "proposed"]
        .iter()
        .any(|k| a[*k].as_array().is_some_and(|l| !l.is_empty()))
}

/// The recommended option's label of a card's submission, or its summary.
pub fn recommended_label(a: &Value) -> String {
    a["options"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["recommended"].as_bool() == Some(true))
        .and_then(|o| o["label"].as_str())
        .or_else(|| a["summary"].as_str())
        .unwrap_or("")
        .to_string()
}

/// The challenger's prompt: what it challenges, the facts the session was given, the answer.
pub fn prompt(what: &str, facts: &str, answer: &Value) -> String {
    let facts: String = facts.chars().take(FACTS_MAX).collect();
    let mut shown = answer.clone();
    if let Some(o) = shown.as_object_mut() {
        // The facts are given once, above.
        o.remove("facts");
    }
    format!(
        "You are the challenger. Another session read the facts below about {what} and \
         submitted the answer after them. Your job is to try to DISPROVE its recommendation, not \
         to agree with it. Check counterfactuals with the files in your working directory and the \
         state tools (task_state, batch_state, node_state, slot_state):\n\
         - Does the same failure appear on tasks that do not share the suspected cause?\n\
         - Is the same job or test red at the base, before the suspected change?\n\
         - Did the metric move before the suspected change, or was it already recovering?\n\
         - Did it recover when the change was reverted, or would the recommended action not \
           touch the cause at all?\n\
         Call submit_challenge once. `refuted` only when a check you made shows the \
         recommendation rests on a wrong cause or would not help; `holds` when you tried and \
         could not disprove it. Give each check you made as one `evidence` line, naming what \
         you read and what it showed. Change no files.\n\n\
         # The facts the session was given\n\n{facts}\n\n\
         # The answer it submitted\n\n{}\n",
        serde_json::to_string_pretty(&shown).unwrap_or_default()
    )
}

/// What a session re-asked after a refuting challenge is told, after its own prompt.
pub fn reask_block(c: &Challenge) -> String {
    let mut s = String::from(
        "NOTE: you already answered, and a challenger session tried to disprove your \
         recommendation and says it is refuted. Read its checks, verify them, and answer again \
         with the same tool. Keep your recommendation only if the checks are wrong or do not bear \
         on it, and say why in your evidence; otherwise change it. This is the only time you are \
         asked again: your answer goes to the owner with the challenge attached.\n\n\
         The challenger's reason: ",
    );
    s.push_str(&c.reason);
    s.push_str("\nIts checks:\n");
    for e in &c.evidence {
        s.push_str(&format!("- {e}\n"));
    }
    s
}

/// Attach a challenge to a cause card's submission. In shadow mode only `challenge` is set (the
/// card is not changed); in active mode the challenge's line is also put first in the card's
/// evidence (so the evidence cut keeps it), unless the challenger gave no answer.
pub fn attach(a: &mut Value, c: &Challenge, mode: Mode, first: Option<&Value>, at: u64) {
    let mut v = c.to_json(mode, at);
    v["reasked"] = json!(first.is_some());
    if let Some(f) = first {
        v["first_recommended"] = json!(recommended_label(f));
        v["first_summary"] = f["summary"].clone();
    }
    a["challenge"] = v;
    if mode == Mode::Active && c.verdict != Verdict::None {
        let mut lines = a["evidence_lines"].as_array().cloned().unwrap_or_default();
        lines.insert(0, json!(c.card_line()));
        a["evidence_lines"] = json!(lines);
    }
}

/// Whether a card's submission must wait for the owner because of its challenge: an active
/// challenge refuted its first answer.
pub fn keeps_for_owner(a: &Value) -> bool {
    a["challenge"]["mode"] == "active" && a["challenge"]["verdict"] == "refuted"
}

/// How many challenges `rows` (cause diagnoses' arguments, with when they were challenged) and
/// `health_challenges` (their times) count for since `since`.
pub fn count_since(cause_args: &[Value], health_at: &[u64], since: u64) -> usize {
    cause_args
        .iter()
        .filter(|a| a["challenge"]["at"].as_u64().is_some_and(|t| t >= since))
        .count()
        + health_at.iter().filter(|t| **t >= since).count()
}

/// The challenges counted against `project`'s daily cause budget at `now`: the ones stored on its
/// cause cards and, for MASON's own project, the health challenges.
pub fn spent(d: &Daemon, project: &str, now: u64) -> usize {
    let since = now.saturating_sub(DAY_MS);
    let args: Vec<Value> = d
        .store
        .diagnoses(None)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.args.contains("\"challenge\""))
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok())
        .filter(|a| a["kind"] == "cause" && a["project"] == project)
        .collect();
    let is_self = crate::proposals::self_project(d).is_some_and(|(_, p)| p.id == project);
    let health: Vec<u64> = if is_self {
        d.store
            .health_since(&[HEALTH_KIND], since)
            .unwrap_or_default()
            .iter()
            .map(|r| r.at_ms)
            .collect()
    } else {
        vec![]
    };
    count_since(&args, &health, since)
}

/// Whether a challenge may run for `project` now: the cause diagnoses and the challenges of the
/// last day are under the daily cause budget.
pub fn budget(d: &Daemon, project: &str, now: u64) -> Result<(), String> {
    let causes = d
        .store
        .diagnoses(None)
        .unwrap_or_default()
        .iter()
        .filter(|r| now.saturating_sub(r.at_ms) < DAY_MS && r.args.contains("\"kind\":\"cause\""))
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok())
        .filter(|a| a["kind"] == "cause" && a["project"] == project)
        .count();
    crate::diagcause::day_budget(causes + spent(d, project, now))
}

// ---- the session ----------------------------------------------------------------------------

/// Run one challenger session reading `wt` and return what it said. `task` is the task whose
/// project's account pays and whose slot is taken; `None` (a health session) runs like the health
/// session, without a slot.
pub fn run(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    wt: &Path,
    task: Option<TaskId>,
    tag: &str,
    text: &str,
) -> Challenge {
    crate::sidepick::run(d, p, true, task.map_or(0, |t| t.0), |p, again| {
        run_on(d, p, wt, task, &format!("{tag}{again}"), text)
    })
}

/// [`run`] on `p`'s account, and why the provider refused the session, if it did.
fn run_on(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    wt: &Path,
    task: Option<TaskId>,
    tag: &str,
    text: &str,
) -> (Challenge, Option<HoldReason>) {
    // The one gate for side sessions (task 2930): a held or paused account defers the
    // challenge (no verdict, nothing charged), and its tokens count against the task's budget.
    let sess =
        match crate::holds::side_session(d, &p.account, task.map(|t| t.0), SideKind::Challenge) {
            Ok(s) => s,
            Err(why) => {
                return (
                    Challenge::failed(&format!("deferred, not run ({why})")),
                    None,
                )
            }
        };
    let (agent, eff) = crate::jobs::session_agent_for(d, p);
    let mapped = crate::tier_uses::entry(&eff, "challenger");
    let contract = crate::statetools::read_only_contract(StepKind::Challenge, d);
    let key = format!("challenge-{tag}-{}", now_ms());
    if contract
        .serve_session(d, &d.cfg.sockets_dir().join(format!("{key}.sock")))
        .is_err()
    {
        return (
            Challenge::failed("the contract socket could not be made"),
            None,
        );
    }
    let mut spec = SessionSpec::new(StepKind::Challenge, text, wt);
    spec.model = crate::sidepick::account_model(d, &p.account)
        .or(mapped.model)
        .or_else(|| agent.ladder.first().cloned());
    spec.effort = mapped.effort;
    crate::tier_uses::record(
        d,
        "challenger",
        task.map_or(0, |t| t.0),
        agent.provider.name(),
        &spec.model,
        &spec.effort,
    );
    spec.env = p.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    if let Some(t) = task {
        spec.env.push(("MASON_TASK".into(), t.0.to_string()));
    }
    spec.tool_timeout = Duration::from_secs(120);
    spec.deadline = Some(Duration::from_secs(DEADLINE_S));
    spec.run_key = Some(key.clone());
    spec.on_tokens = sess.sink(d);
    let slot = match task {
        Some(t) => {
            let needs = crate::sched::needs_of(&BTreeMap::new(), Some(&p.account));
            let rank = mason_scheduler::Rank::new(false, 0, 3, now_ms(), t.0, false).debt();
            match d.broker.acquire(
                t,
                &format!("#{} challenge", t.0),
                rank,
                needs,
                &crate::fallback::slot_alive(d, t),
                &mut |_why| {},
            ) {
                Ok(s) => Some(s),
                Err(_) => {
                    contract.shutdown();
                    return (Challenge::failed("no session slot"), None);
                }
            }
        }
        None => None,
    };
    let adapter = crate::jobs::adapter_for(d, p, wt);
    let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
    let started = std::time::Instant::now();
    let model = spec.model.clone();
    let report = runner.run(spec, &contract);
    drop(slot);
    contract.shutdown();
    if let Some(u) = &report.usage {
        crate::usage::record_snapshot(d, &p.account, u);
    }
    let refused = report.hold().cloned();
    sess.record(
        d,
        &p.id,
        &key,
        model.as_deref(),
        started.elapsed().as_millis() as u64,
        &report.tokens,
    );
    let challenge = match report.end {
        StepEnd::Accepted { submission, .. } => Challenge::from_submission(&submission),
        other => Challenge::failed(&format!(
            "the session ended without a verdict ({})",
            crate::diagnose::end_name(&other)
        )),
    };
    (challenge, refused)
}

/// Store a shadow challenge on a cause card's row, reading the row's arguments again so a task
/// that joined the card meanwhile is kept. The card itself is not written.
pub fn store_on_row(d: &Daemon, id: u64, c: &Challenge, mode: Mode) {
    let Some(row) = d
        .store
        .diagnoses(None)
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.id == id)
    else {
        return;
    };
    let mut a: Value = serde_json::from_str(&row.args).unwrap_or(json!({}));
    a["challenge"] = c.to_json(mode, now_ms());
    a["challenge"]["reasked"] = json!(false);
    let _ = d.store.set_diagnosis_args(id, &a.to_string());
}

/// Record on a challenged card's row which option the owner chose, for the report: `picked` an
/// option's index, `None` the owner's own words.
pub fn note_answer(d: &Daemon, row: &mason_store::DiagnosisRow, picked: Option<usize>) {
    if !row.args.contains("\"challenge\"") {
        return;
    }
    // The row as it is now: carrying out the answer may have written it.
    let args = d
        .store
        .diagnoses(Some(row.task))
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.id == row.id)
        .map_or_else(|| row.args.clone(), |r| r.args);
    let Ok(mut a) = serde_json::from_str::<Value>(&args) else {
        return;
    };
    if a["challenge"].is_null() {
        return;
    }
    let card: Value = serde_json::from_str(&row.card).unwrap_or(Value::Null);
    let recommended = picked
        .map(|i| card["options"][i]["recommended"].as_bool() == Some(true))
        .unwrap_or(false);
    a["owner_pick"] = json!({"option": picked, "recommended": recommended});
    let _ = d.store.set_diagnosis_args(row.id, &a.to_string());
}

// ---- the report -----------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub holds: u64,
    pub refuted: u64,
    /// Challenges that gave no answer.
    pub failed: u64,
    /// Refuted cards the owner answered.
    pub refuted_answered: u64,
    /// Of those, the ones where the owner did not choose the posted recommendation.
    pub refuted_differed: u64,
}

impl Stats {
    /// `holds / (holds + refuted)`: how often the challenger agreed.
    pub fn agreement_rate(&self) -> Option<f64> {
        mason_core::introspect::agreement_rate(self.holds, self.holds + self.refuted)
    }
}

/// Count challenges stored on cause cards' arguments and health challenges' details.
pub fn stats_of(cause_args: &[Value], health_details: &[Value]) -> Stats {
    let mut s = Stats::default();
    for c in cause_args
        .iter()
        .map(|a| &a["challenge"])
        .chain(health_details.iter())
        .filter(|c| c.is_object())
    {
        match c["verdict"].as_str() {
            Some("holds") => s.holds += 1,
            Some("refuted") => s.refuted += 1,
            _ => s.failed += 1,
        }
    }
    for a in cause_args {
        if a["challenge"]["verdict"] == "refuted" && a["owner_pick"].is_object() {
            s.refuted_answered += 1;
            if a["owner_pick"]["recommended"].as_bool() != Some(true) {
                s.refuted_differed += 1;
            }
        }
    }
    s
}

/// The challenges since `since`, every project.
pub fn stats(d: &Daemon, since: u64) -> Stats {
    let args: Vec<Value> = d
        .store
        .diagnoses(None)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.args.contains("\"challenge\""))
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok())
        .filter(|a| a["challenge"]["at"].as_u64().is_some_and(|t| t >= since))
        .collect();
    let health: Vec<Value> = d
        .store
        .health_since(&[HEALTH_KIND], since)
        .unwrap_or_default()
        .iter()
        .filter_map(|r| serde_json::from_str(&r.detail).ok())
        .collect();
    stats_of(&args, &health)
}

/// The challenger as the digest and the providers view show it.
pub fn report_json(d: &Daemon, since: u64) -> Value {
    let s = stats(d, since);
    json!({
        "challenged": s.holds + s.refuted + s.failed,
        "holds": s.holds,
        "refuted": s.refuted,
        "failed": s.failed,
        "agreement_rate": s.agreement_rate(),
        "refuted_answered": s.refuted_answered,
        "refuted_owner_differed": s.refuted_differed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(t: &str) -> DocumentMut {
        t.parse().unwrap()
    }

    #[test]
    fn the_mode_is_read_and_defaults_by_project() {
        assert_eq!(parse_cfg("p", &doc("")).unwrap(), None);
        assert_eq!(
            parse_cfg("p", &doc("[challenge]\nmode = \"active\"\n")).unwrap(),
            Some(Mode::Active)
        );
        assert!(parse_cfg("p", &doc("[challenge]\nmode = \"loud\"\n")).is_err());
        assert!(parse_cfg("p", &doc("[challenge]\nother = 1\n")).is_err());
        assert_eq!(default_mode(true), Mode::Shadow);
        assert_eq!(default_mode(false), Mode::Off);
    }

    fn refuting() -> Challenge {
        Challenge::from_submission(&json!({"verdict": "refuted",
            "reason": "the job is red at the base before the change",
            "evidence": ["base run 200: trd red", " "]}))
    }

    #[test]
    fn only_an_active_refutation_of_a_first_answer_reasks() {
        let r = refuting();
        assert_eq!(r.evidence, vec!["base run 200: trd red".to_string()]);
        assert_eq!(next(Mode::Active, &r, false), Next::Reask);
        assert_eq!(next(Mode::Active, &r, true), Next::Post);
        assert_eq!(next(Mode::Shadow, &r, false), Next::Post);
        let h = Challenge::from_submission(&json!({"verdict": "holds", "reason": "r"}));
        assert_eq!(next(Mode::Active, &h, false), Next::Post);
        assert_eq!(
            next(Mode::Active, &Challenge::failed("x"), false),
            Next::Post
        );
    }

    #[test]
    fn shadow_attaches_the_challenge_and_leaves_the_card_alone() {
        let card = json!({"summary": "s", "evidence_lines": ["a"],
            "options": [{"label": "Retry", "recommended": true, "action": "retry"}]});
        let mut a = card.clone();
        attach(&mut a, &refuting(), Mode::Shadow, None, 5);
        assert_eq!(a["evidence_lines"], card["evidence_lines"]);
        assert_eq!(a["options"], card["options"]);
        assert_eq!(a["challenge"]["verdict"], "refuted");
        assert_eq!(a["challenge"]["mode"], "shadow");
        assert!(!keeps_for_owner(&a));
    }

    #[test]
    fn active_puts_the_challenge_first_in_the_evidence_and_keeps_it_for_the_owner() {
        let first = json!({"summary": "first",
            "options": [{"label": "Land now", "recommended": true}]});
        let mut a = json!({"summary": "second", "evidence_lines": ["a"]});
        attach(&mut a, &refuting(), Mode::Active, Some(&first), 5);
        let lines = a["evidence_lines"].as_array().unwrap();
        assert!(lines[0]
            .as_str()
            .unwrap()
            .starts_with("Challenger refuted the first answer: the job is red at the base"));
        assert!(lines[0].as_str().unwrap().contains("base run 200"));
        assert_eq!(a["challenge"]["first_recommended"], "Land now");
        assert_eq!(a["challenge"]["reasked"], true);
        assert!(keeps_for_owner(&a));
        // No answer: nothing is added to the card.
        let mut b = json!({"evidence_lines": ["a"]});
        attach(
            &mut b,
            &Challenge::failed("deadline"),
            Mode::Active,
            None,
            5,
        );
        assert_eq!(b["evidence_lines"], json!(["a"]));
        assert!(!keeps_for_owner(&b));
    }

    #[test]
    fn the_prompt_carries_the_facts_and_the_answer_once() {
        let p = prompt(
            "a cause",
            "FACT-LINE",
            &json!({"summary": "S-LINE", "facts": "FACT-LINE"}),
        );
        assert_eq!(p.matches("FACT-LINE").count(), 1);
        assert!(p.contains("S-LINE") && p.contains("submit_challenge"));
        let b = reask_block(&refuting());
        assert!(b.contains("base run 200") && b.contains("red at the base"));
    }

    #[test]
    fn health_verdicts_that_act_or_file_are_challenged() {
        assert!(health_challengeable(
            &json!({"acted": [{"action": "retry"}]})
        ));
        assert!(health_challengeable(&json!({"proposed": [{}]})));
        assert!(!health_challengeable(&json!({"acted": []})));
        assert!(!health_challengeable(&json!({"false_alarm": {}})));
    }

    #[test]
    fn counts_and_stats() {
        let a = vec![
            json!({"challenge": {"verdict": "refuted", "at": 10},
                   "owner_pick": {"option": 1, "recommended": false}}),
            json!({"challenge": {"verdict": "refuted", "at": 10},
                   "owner_pick": {"option": 0, "recommended": true}}),
            json!({"challenge": {"verdict": "holds", "at": 1}}),
            json!({"summary": "never challenged"}),
        ];
        let h = vec![json!({"verdict": "none"}), json!({"verdict": "holds"})];
        assert_eq!(count_since(&a, &[3, 20], 5), 3);
        let s = stats_of(&a, &h);
        assert_eq!(
            s,
            Stats {
                holds: 2,
                refuted: 2,
                failed: 1,
                refuted_answered: 2,
                refuted_differed: 1
            }
        );
        assert_eq!(s.agreement_rate(), Some(0.5));
    }
}
