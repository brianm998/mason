// SPDX-License-Identifier: GPL-3.0-or-later

//! A round that repeats the same red gets a fresh-eyes diagnosis (task 1269, decision 1332).
//!
//! Two triggers, one action:
//!
//! * (a) circling: the last [`crate::circling::RUNS`] full `run_check` runs of one develop step
//!   ended red on the same failing tests;
//! * (b) the test step ended red on the same non-empty failing set as the task's previous test
//!   red.
//!
//! The action is one read-only session in `repeat` mode (the deep tier unless
//! `diagnose_repeat_model` / `diagnose_repeat_effort` say otherwise). It is shown the plan, both
//! reds' failing tests and log tails, what earlier rounds tried and gave up, the kept review
//! findings and `git diff <base>...HEAD`, and ends with `submit_diagnosis` carrying a `repeat`
//! note: why the last attempt did not fix the red, the root cause with file:line, what to change.
//!
//! The note is shown once, as `mason task retry --message` is. For (a) the develop round is
//! restarted as a fresh session with it, unless the round is still making progress (decision
//! 1447), when the note waits for the next round; for (b) it is in place before the next develop
//! round.
//!
//! Budget: one session per distinct failing set per task, counted against
//! [`crate::diagnose::MAX_PER_TASK`]. A session that gives no note changes nothing. The owner is
//! told only when the note says the check itself is at fault.

use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::StepKind;
use mason_adapters::runner::{RunnerConfig, StepEnd, StepRunner};
use mason_core::*;
use mason_store::DiagnosisRow;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

/// `args["kind"]` of a repeated-red row.
pub const KIND: &str = "repeat";
/// The status of such a row: not a card, not applied, so nothing that looks for either sees it.
pub const STATUS: &str = "noted";

/// What set the session off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// A develop step ran in circles.
    Circling,
    /// The test step was red on the same tests twice.
    TestRepeat,
}

impl Trigger {
    fn words(self) -> &'static str {
        match self {
            Trigger::Circling => "develop kept ending its full runs red on the same tests",
            Trigger::TestRepeat => "the test step was red on the same tests as the round before",
        }
    }
}

/// A failing set as it is compared: trimmed, sorted, without repeats or blanks.
pub fn failing_set(tests: &[String]) -> Vec<String> {
    let mut v: Vec<String> = tests
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Whether this red repeats the previous one: the same, non-empty failing set. A red whose tests
/// could not be read (empty) repeats nothing.
pub fn same_red(previous: &[String], current: &[String]) -> bool {
    let cur = failing_set(current);
    !cur.is_empty() && failing_set(previous) == cur
}

/// The failing set a repeated-red row diagnosed, if it is one.
pub fn row_set(r: &DiagnosisRow) -> Option<Vec<String>> {
    let a: Value = serde_json::from_str(&r.args).ok()?;
    if a["kind"].as_str() != Some(KIND) {
        return None;
    }
    let tests: Vec<String> = a["tests"]
        .as_array()?
        .iter()
        .filter_map(|t| t.as_str().map(String::from))
        .collect();
    Some(failing_set(&tests))
}

/// Whether a session may run for `set`, given the task's diagnosis rows: not past the per-task
/// limit, and not twice for one failing set (a session that gave no note counts: it is not
/// tried again and again).
pub fn budget(rows: &[DiagnosisRow], set: &[String]) -> Result<(), String> {
    let set = failing_set(set);
    if set.is_empty() {
        return Err("the failing tests are not known".into());
    }
    if !crate::diagnose::may_run(rows.len()) {
        return Err(format!(
            "this task has had {} diagnoses, the most there are",
            crate::diagnose::MAX_PER_TASK
        ));
    }
    if rows.iter().any(|r| row_set(r).as_ref() == Some(&set)) {
        return Err("this failing set has been diagnosed already".into());
    }
    Ok(())
}

/// What a session found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub summary: String,
    pub note: String,
    /// The check itself is at fault (red on develop too, or the environment).
    pub check_at_fault: bool,
    pub check_why: String,
}

impl Found {
    /// Read the `submit_diagnosis` arguments of a repeat-mode session.
    pub fn of(a: &Value) -> Option<Found> {
        let r = a.get("repeat")?;
        let note = r["note"].as_str()?.trim().to_string();
        if note.is_empty() {
            return None;
        }
        Some(Found {
            summary: a["summary"].as_str().unwrap_or("").trim().to_string(),
            note,
            check_at_fault: r["check_at_fault"].as_bool() == Some(true),
            check_why: r["check_why"].as_str().unwrap_or("").trim().to_string(),
        })
    }
}

/// The text the next round is told: the note under a line that says where it comes from.
pub fn note_text(f: &Found) -> String {
    format!(
        "A fresh-eyes diagnosis of the repeated red found this. The last attempt did not fix \
         it, so do not repeat it; start from this: {}",
        f.note.trim()
    )
}

/// Put the note where the next agent round reads it, once (`jobs::take_retry_note`). A note
/// already waiting (the owner's) stays, and this follows it.
pub fn deliver(task_dir: &Path, note: &str) {
    let p = task_dir.join(crate::jobs::RETRY_NOTE);
    let _ = std::fs::create_dir_all(task_dir);
    let text = match std::fs::read_to_string(&p) {
        Ok(old) if !old.trim().is_empty() => format!("{}\n\n{note}", old.trim_end()),
        _ => note.to_string(),
    };
    let _ = std::fs::write(p, text);
}

// ---- the test step's trigger -------------------------------------------------------------

const LAST_RED: &str = "repeat-red.json";

/// The failing set of the task's previous test red, if one was kept.
pub fn last_red(task_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(task_dir.join(LAST_RED))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default()
}

/// Keep `set` as the task's latest test red, for the next red to be compared with.
pub fn keep_last_red(task_dir: &Path, set: &[String]) {
    let _ = std::fs::write(task_dir.join(LAST_RED), json!(failing_set(set)).to_string());
}

/// The test step of `task` just ended red on `current` (the tests that failed on every run, and
/// are still the change's). Compare with the red before; when it is the same, ask for a note and
/// put it in place for the next develop round. Runs the session here, before the red is
/// concluded, so the note is there when the round starts. Nothing here can fail the step.
pub fn on_test_red(d: &Arc<Daemon>, task: TaskId, run: StepRunId, current: &[String]) {
    let dir = d.task_dir(task);
    let previous = last_red(&dir);
    keep_last_red(&dir, current);
    if !same_red(&previous, current) {
        return;
    }
    if let Some(f) = session(d, task, run, Trigger::TestRepeat, &previous, current) {
        deliver(&dir, &note_text(&f));
    }
}

// ---- the develop step's trigger ----------------------------------------------------------

/// A develop step of `task` (step run `run`) ran in circles on `set`: ask for a note on a thread
/// of its own, and when it comes, restart the round as a fresh session with it.
pub fn on_circling(d: &Arc<Daemon>, task: TaskId, run: StepRunId, set: Vec<String>) {
    let rows = d.store.diagnoses(Some(task.0)).unwrap_or_default();
    if budget(&rows, &set).is_err() {
        return;
    }
    let d = d.clone();
    let _ = std::thread::Builder::new()
        .name(format!("repeat-{}", task.0))
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(f) = session(&d, task, run, Trigger::Circling, &set, &set) {
                    restart(&d, task, run, &set, &f);
                }
            }));
            if r.is_err() {
                tracing::error!(task = task.0, "the repeated-red diagnosis panicked");
            }
        });
}

/// Stop the develop round that circled and start it again, fresh, with the note. Only if the
/// round is still the one that circled: a task that moved on, or whose red changed, is left. A
/// round that is still making progress is refused the restart and gets the note next time.
fn restart(d: &Arc<Daemon>, task: TaskId, run: StepRunId, set: &[String], f: &Found) {
    let (latest, step) = {
        let Ok(w) = d.world() else { return };
        let Some(t) = w.tasks.get(&task) else { return };
        if t.state != State::Developing {
            return;
        }
        (
            crate::http::latest_run(&w, task),
            crate::jobs::first_step_in(d, t, State::Developing),
        )
    };
    let still = crate::circling::of_task(d, task).is_some_and(|c| same_red(&c.tests, set));
    if latest != run.0 || !still {
        return;
    }
    let step = step.unwrap_or_else(|| "develop".into());
    let r = crate::http::retry_task(
        d,
        task.0,
        crate::http::RetryAsk {
            to: Some(step),
            seen: Some(latest),
            restart: true,
            auto: true,
            message: Some(note_text(f)),
            ..Default::default()
        },
    );
    match r {
        Ok((_, step)) => tracing::info!(
            task = task.0,
            "the circling round was restarted from `{step}` with a diagnosis note"
        ),
        Err((_, e)) => {
            // A round that is still working is not restarted (decision 1447): the note waits
            // for the next one.
            deliver(&d.task_dir(task), &note_text(f));
            tracing::info!(
                task = task.0,
                "the circling round was not restarted, and the note waits for the next one: {}",
                e.0["error"]
            );
        }
    }
}

// ---- the session -------------------------------------------------------------------------

/// The prompt: the repeated-red framing in front of the diagnosis prompt, whose inputs it
/// reuses (`diagnose::prompt`). Pure over its inputs.
#[allow(clippy::too_many_arguments)]
pub fn prompt(
    trigger: Trigger,
    previous: &[String],
    current: &[String],
    number: u64,
    title: &str,
    body: &str,
    plan: Option<&Value>,
    history: &str,
    tried: Option<&str>,
    logs: &str,
    diffstat: &str,
    steps: &[String],
) -> String {
    let list = |s: &[String]| {
        s.iter()
            .map(|t| format!("- {}", t.replace('\t', " :: ")))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let reason = format!(
        "Not a failure yet: {}. The same tests are red again, so what was tried did not fix \
         them.\n\nThe tests of the earlier red:\n{}\n\nThe tests of this red:\n{}",
        trigger.words(),
        list(previous),
        list(current)
    );
    let base = crate::diagnose::prompt(
        number,
        title,
        body,
        plan,
        &reason,
        history,
        tried,
        logs,
        diffstat,
        steps,
        &[],
    );
    format!(
        "THIS IS A REPEATED RED, NOT A FAILED TASK. You are a fresh pair of eyes: the agent \
         before you went round in circles on one failure, and you are not bound by what it \
         believed. Ignore the instructions below about options, cards and actions. End with \
         exactly one call of `submit_diagnosis` whose arguments are a `summary` of why the last \
         attempt did not fix the red, `repeat` (`note`: the root cause with file:line and what to \
         change, written for the next agent, who sees only this note and the task; \
         `check_at_fault`: true only when the check itself is at fault, red on the base branch \
         too or caused by the environment, with `check_why` saying what shows it), `cause` (what \
         went wrong: one of the causes listed below, with `cause_note` for `other`), \
         `evidence_lines` (1 to 10 lines that back the cause) and `quote` (1 to 10 lines copied \
         exactly from the logs or code you blame). Give no `options`. You may not change any \
         file.\n\n{base}"
    )
}

/// One repeat-mode session. Records the row (counted against the per-task limit) and returns
/// what it found; `None` when no session could run or it gave no note. A check at fault is
/// told to the owner here.
fn session(
    d: &Arc<Daemon>,
    task: TaskId,
    run: StepRunId,
    trigger: Trigger,
    previous: &[String],
    current: &[String],
) -> Option<Found> {
    let set = failing_set(current);
    let rows = d.store.diagnoses(Some(task.0)).ok()?;
    if let Err(why) = budget(&rows, &set) {
        tracing::debug!(task = task.0, "no repeated-red diagnosis: {why}");
        return None;
    }
    let c = crate::jobs::ctx(d, task, run).ok()?;
    if crate::agentbin::check(d, c.project_id) || !c.wt.exists() {
        return None;
    }
    let mark = crate::diagnose::take_mark(d, task.0)?;
    let dir = c.task_dir();
    let plan: Option<Value> = std::fs::read_to_string(dir.join("plan.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let history = std::fs::read_to_string(dir.join("feedback-history.txt")).unwrap_or_default();
    let base = c.project.base_ref();
    let diffstat = mason_landing::git::run(&c.wt, &["diff", "--stat", &format!("{base}...HEAD")])
        .unwrap_or_default();
    let steps = crate::jobs::task_step_names(d, task);
    let tried = {
        let change: Option<Value> = std::fs::read_to_string(dir.join("change.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        [
            crate::criteria::block(plan.as_ref(), change.as_ref()),
            crate::prompts::tried_block(&crate::tried::rounds(&dir)),
            crate::reviewrounds::prompt_block(&dir),
            crate::prompts::edits_block(&dir),
        ]
        .into_iter()
        .flatten()
        .reduce(|a, b| format!("{a}\n\n{b}"))
    };
    let text = prompt(
        trigger,
        previous,
        current,
        task.0,
        &c.title,
        &c.body,
        plan.as_ref(),
        &history,
        tried.as_deref(),
        &crate::diagnose::log_tails(&dir, 6, 40),
        &diffstat,
        &steps,
    );
    // The account (task 4593): the task's recorded one while it accepts.
    let first = crate::sidepick::pick(d, &c.project, true);
    let spec_on = |p: &crate::config::ProjectCfg| {
        let (agent, eff) = crate::jobs::session_agent_for(d, p);
        let (mut spec, ran_on) =
            crate::diagnose::repeat_session_spec(&text, &c.wt, p, &eff, agent.provider);
        spec.model = crate::sidepick::account_model(d, &p.account).or(spec.model);
        (spec, ran_on)
    };
    let mut ran_on = spec_on(&first).1;
    mark.ran_on(&ran_on);
    let materials = {
        let diff = mason_landing::git::run(&c.wt, &["diff", &format!("{base}...HEAD")])
            .unwrap_or_default();
        vec![
            (
                "the task text and plan".to_string(),
                format!(
                    "{}\n{}\n{}",
                    c.title,
                    c.body,
                    plan.as_ref()
                        .map_or(String::new(), |p| p.to_string().replace("\\n", "\n"))
                ),
            ),
            ("what each round was told".to_string(), history.clone()),
            (
                "the test logs".to_string(),
                crate::diagnose::log_tails(&dir, 20, 200_000),
            ),
            (format!("the diff against {base}"), diff),
        ]
    };
    let report = crate::sidepick::run_from(d, &c.project, first, true, task.0, |p, moved| {
        let materials = materials.clone();
        let (mut spec, said) = spec_on(p);
        ran_on = said;
        let validator: mason_adapter_api::contract::Validator = Box::new(move |tool, args| {
            if tool != "submit_diagnosis" {
                return Ok(());
            }
            if args.get("repeat").is_none() {
                return Err(vec![
                "repeat: this is a repeated-red diagnosis; give `repeat` with a `note`, not options"
                    .into(),
            ]);
            }
            match args["quote"].as_str() {
                Some(q) => mason_adapter_api::contract::check_quote(q, &materials)
                    .map_err(|why| vec![format!("quote: {why}")]),
                None => Ok(()),
            }
        });
        let contract =
            ContractHandle::with_validator(StepKind::Diagnose, Box::new(NoChecks), Some(validator));
        crate::statetools::attach(&contract, d);
        let key = format!("t{}r{}rep{}{moved}", task.0, run.0, rows.len());
        if contract
            .serve_session(d, &d.cfg.sockets_dir().join(format!("{key}.sock")))
            .is_err()
        {
            return (None, None);
        }
        spec.env = c.project.agent_env.clone();
        spec.env.retain(|(k, _)| k != "MASON_TASK");
        spec.env.push(("MASON_TASK".into(), task.0.to_string()));
        spec.tool_timeout = std::time::Duration::from_secs(120);
        spec.deadline = Some(std::time::Duration::from_secs(900));
        spec.run_key = Some(key);
        let Ok(slot) = crate::jobs::acquire_llm_on(&c, &p.account) else {
            contract.shutdown();
            return (None, None);
        };
        let adapter = crate::jobs::adapter_in(&c, p);
        let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
        let report = runner.run(spec, &contract);
        drop(slot);
        contract.shutdown();
        let refused = report.hold().cloned();
        (Some(report), refused)
    })?;
    if let Some(said) = crate::agentbin::could_not_start(&report.end) {
        crate::agentbin::launch_failed(d, c.project_id, said);
        return None;
    }
    let found = match report.end {
        StepEnd::Accepted { submission, .. } => Found::of(&submission).map(|f| (f, submission)),
        _ => None,
    };
    let args = |extra: Value| {
        let mut a = json!({"kind": KIND, "tests": set, "trigger": format!("{trigger:?}"), "ran_on": ran_on});
        if let (Some(m), Some(e)) = (a.as_object_mut(), extra.as_object()) {
            m.extend(e.clone());
        }
        a.to_string()
    };
    let Some((f, submission)) = found else {
        tracing::info!(task = task.0, "the repeated-red diagnosis gave no note");
        // Counted all the same, so a session that never answers is not tried again and again.
        let _ = d
            .store
            .add_diagnosis(task.0, "none", &args(json!({})), STATUS, now_ms(), 0);
        return None;
    };
    let _ = d.store.add_diagnosis(
        task.0,
        "repeat",
        &args(json!({
            "summary": f.summary, "note": f.note, "check_at_fault": f.check_at_fault,
            "check_why": f.check_why, "quote": submission["quote"],
            "cause": submission["cause"], "cause_note": submission["cause_note"],
            "evidence_lines": submission["evidence_lines"],
        })),
        STATUS,
        now_ms(),
        0,
    );
    if f.check_at_fault {
        tell_owner(d, task, &f);
    }
    d.poke();
    Some(f)
}

/// The diagnosis says the check, not the code, is at fault: the owner is told through the
/// recovery hand-off, the one way a task that has not failed reaches them.
fn tell_owner(d: &Arc<Daemon>, task: TaskId, f: &Found) {
    let why = format!(
        "the check itself looks at fault, not the code: {}",
        crate::diagcause::cause_words(&f.check_why, 20)
    );
    let brief = format!("{}\n\n{}", f.summary, f.note);
    crate::recovery::handoff(d, task, &why, Some(&brief));
}

/// The id of the repeated-red diagnosis made for `set`, for the attention item that says one ran.
pub fn ran_for(d: &Daemon, task: TaskId, set: &[String]) -> Option<u64> {
    let set = failing_set(set);
    d.store
        .diagnoses(Some(task.0))
        .ok()?
        .iter()
        .find(|r| row_set(r).as_ref() == Some(&set))
        .map(|r| r.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn row(id: u64, tests: &[&str], verdict: &str) -> DiagnosisRow {
        DiagnosisRow {
            id,
            task: 1,
            at_ms: 0,
            verdict: verdict.into(),
            args: json!({"kind": KIND, "tests": tests}).to_string(),
            status: STATUS.into(),
            decided_ms: 0,
            card: String::new(),
            failed_at: 0,
        }
    }

    #[test]
    fn the_same_failing_set_repeats_in_any_order() {
        assert!(same_red(&s(&["a", "b"]), &s(&["b", "a", "a"])));
    }

    #[test]
    fn a_different_set_repeats_nothing() {
        assert!(!same_red(&s(&["a", "b"]), &s(&["a"])));
        assert!(!same_red(&s(&["a"]), &s(&["a", "c"])));
    }

    #[test]
    fn an_unreadable_red_triggers_nothing() {
        assert!(!same_red(&[], &[]));
        assert!(!same_red(&s(&["a"]), &[]));
        assert!(!same_red(&s(&[" "]), &s(&[""])));
        assert!(!same_red(&[], &s(&["a"])));
    }

    #[test]
    fn one_session_per_failing_set_and_a_session_without_a_note_counts() {
        let rows = vec![row(1, &["a", "b"], "repeat"), row(2, &["c"], "none")];
        assert!(budget(&rows, &s(&["b", "a"])).is_err());
        assert!(budget(&rows, &s(&["c"])).is_err());
        assert!(budget(&rows, &s(&["a"])).is_ok());
        assert!(budget(&rows, &[]).is_err());
    }

    #[test]
    fn the_budget_is_the_per_task_limit_shared_with_failure_diagnoses() {
        let mut rows: Vec<DiagnosisRow> = (0..crate::diagnose::MAX_PER_TASK as u64)
            .map(|i| {
                let mut r = row(i, &["x"], "retry");
                r.args = "{}".into();
                r
            })
            .collect();
        assert!(budget(&rows, &s(&["new"])).is_err());
        rows.pop();
        assert!(budget(&rows, &s(&["new"])).is_ok());
    }

    #[test]
    fn a_diagnosis_row_of_a_failure_is_not_a_repeated_red_row() {
        let mut r = row(1, &["a"], "retry");
        r.args = json!({"tests": ["a"]}).to_string();
        assert_eq!(row_set(&r), None);
    }

    #[test]
    fn a_note_is_read_from_the_submission_and_an_empty_one_is_none() {
        let a = json!({"summary": "why", "repeat": {"note": " fix foo.rs:3 ", "check_at_fault": true, "check_why": "red on develop"}});
        let f = Found::of(&a).unwrap();
        assert_eq!(f.note, "fix foo.rs:3");
        assert!(f.check_at_fault);
        assert!(Found::of(&json!({"summary": "x", "repeat": {"note": " "}})).is_none());
        assert!(Found::of(&json!({"summary": "x", "options": []})).is_none());
        assert!(
            !Found::of(&json!({"repeat": {"note": "n"}}))
                .unwrap()
                .check_at_fault
        );
    }

    #[test]
    fn the_note_is_shown_once_and_follows_one_that_waits() {
        let d = tempfile::tempdir().unwrap();
        deliver(d.path(), "first");
        deliver(d.path(), "second");
        let n = crate::jobs::take_retry_note(d.path()).unwrap();
        assert!(n.find("first") < n.find("second"));
        assert!(crate::jobs::take_retry_note(d.path()).is_none());
        deliver(d.path(), "third");
        assert_eq!(crate::jobs::take_retry_note(d.path()).unwrap(), "third");
    }

    #[test]
    fn the_previous_red_is_kept_between_rounds() {
        let d = tempfile::tempdir().unwrap();
        assert!(last_red(d.path()).is_empty());
        keep_last_red(d.path(), &s(&["b", "a"]));
        assert!(same_red(&last_red(d.path()), &s(&["a", "b"])));
    }

    #[test]
    fn the_prompt_names_both_reds_and_asks_for_a_note() {
        let p = prompt(
            Trigger::TestRepeat,
            &s(&["suite\told_test"]),
            &s(&["suite\tnew_test"]),
            7,
            "t",
            "b",
            None,
            "",
            Some("TRIED"),
            "LOGS",
            "",
            &s(&["develop"]),
        );
        assert!(p.contains("old_test") && p.contains("new_test"));
        assert!(p.contains("`repeat`") && p.contains("TRIED") && p.contains("LOGS"));
        assert!(p.contains("Task #7"));
    }
}
