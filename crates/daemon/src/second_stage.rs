// SPDX-License-Identifier: GPL-3.0-or-later

//! Second-stage recovery (task 1713, decision 1660).
//!
//! Recovery (task 1111) ends in a card, a repair or a hand-off. When it ends without the task
//! moving (a hand-off, a repair that made no commit or could not start), one more session runs at
//! the deep tier in the task's worktree: it gets the recovery brief, what the earlier sessions
//! were refused or asked, and the owner's answers, and it may commit a change, after which the
//! task is retried from the step after develop.
//!
//! Everything here is behind `[recovery] second_stage` in `daemon.toml`, off by default: the
//! session's wider reach is a trust change the owner approves first (decision 1660).
//!
//! Bounds: once per failure signature, [`PER_TASK`] per task ever and [`PER_DAY`] across
//! projects per 24 hours, read from the `recoveries` table (decision `second`), so there is no
//! migration. A session that cannot be started for a bound hands off, naming the bound.
//!
//! Also here: what a repair or second-stage session leaves when it ends short. A session that
//! asked leaves a card (a silent hand-off lost the question). A write the harness refused becomes
//! a card whose option, `apply_patch`, the daemon can carry out: it applies exactly the approved
//! change (path, old text, new text, checked against a hash) and commits it.

use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::{SessionSpec, StepKind};
use mason_adapters::runner::{RunnerConfig, StepEnd, StepRunner};
use mason_core::*;
use mason_store::RecoveryRow;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Second-stage sessions per task, ever.
pub const PER_TASK: usize = 2;
/// Second-stage sessions across all projects in 24 hours.
pub const PER_DAY: usize = 5;
const DAY_MS: u64 = 86_400_000;
/// The largest change an `apply_patch` option carries; a bigger one is not offered.
pub const PATCH_MAX: usize = 64 * 1024;

/// The cause a second stage is recorded under for a failure signature.
fn cause_of(sig: &str) -> String {
    format!("second:{sig}")
}

/// Whether a second stage may start for `task` now, given every recovery row. Pure.
pub fn budget(rows: &[RecoveryRow], task: u64, sig: &str, now: u64) -> Result<(), String> {
    let seconds = rows.iter().filter(|r| r.decision == "second");
    if seconds
        .clone()
        .any(|r| r.task == task && r.cause == cause_of(sig))
    {
        return Err("a second stage already ran for a failure like this one".into());
    }
    if seconds.clone().filter(|r| r.task == task).count() >= PER_TASK {
        return Err(format!(
            "the budget of {PER_TASK} second-stage sessions for this task is spent"
        ));
    }
    if seconds
        .filter(|r| now.saturating_sub(r.at_ms) < DAY_MS)
        .count()
        >= PER_DAY
    {
        return Err(format!(
            "the budget of {PER_DAY} second-stage sessions a day is spent"
        ));
    }
    Ok(())
}

/// What [`maybe_start`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    Started,
    /// `[recovery] second_stage` is off.
    Off,
    /// Not started, and why (a bound, or the task is not failed).
    Skipped(String),
}

/// Start the second-stage session for a failed task whose recovery ended short, unless the switch
/// is off or a bound is spent. The row is written before the session starts, so a second call for
/// the same failure does nothing.
pub fn maybe_start(d: &Arc<Daemon>, task: TaskId, why: &str) -> Start {
    if !d.cfg.second_stage {
        return Start::Off;
    }
    let (failed_at, sig, run) = {
        let Ok(w) = d.world() else {
            return Start::Skipped("the world is not readable".into());
        };
        let Some(t) = w.tasks.get(&task) else {
            return Start::Skipped("no such task".into());
        };
        if t.state != State::Failed {
            return Start::Skipped("the task is not failed".into());
        }
        (
            t.state_entered_at.0,
            crate::health::signature(t.failure.as_deref().unwrap_or("")),
            crate::http::latest_run(&w, task),
        )
    };
    let rows = d.store.recoveries(None).unwrap_or_default();
    if let Err(e) = budget(&rows, task.0, &sig, now_ms()) {
        return Start::Skipped(e);
    }
    let said = format!("a second-stage recovery session looks at it: {why}");
    let _ = d.store.add_recovery(
        task.0,
        &cause_of(&sig),
        "second",
        &said,
        failed_at,
        now_ms(),
    );
    let d2 = d.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("second-stage-{}", task.0))
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_session(&d2, task, StepRunId(run), failed_at, &sig)
            }));
            if r.is_err() {
                tracing::error!(task = task.0, "the second stage panicked");
                crate::recovery::handoff(
                    &d2,
                    task,
                    "the second-stage session failed inside the daemon",
                    None,
                );
            }
        });
    match spawned {
        Ok(_) => Start::Started,
        Err(e) => Start::Skipped(format!("the session thread did not start: {e}")),
    }
}

/// What the second-stage session is told. Pure.
pub fn prompt(task: u64, title: &str, brief: &str, history: &[String], steps: &[String]) -> String {
    let history = if history.is_empty() {
        "(nothing was recorded)".to_string()
    } else {
        history.join("\n")
    };
    format!(
        "Task #{task}, \"{title}\", failed, and the recovery before you stopped short of getting \
         it moving. You are in its worktree, on its branch. Your job is to get it moving again \
         with ordinary steps: finish and commit the work, fix a typo or an unmatchable pattern in \
         the task's own exit test or notes if that test has not landed yet, or put right what \
         the failure names.\n\n\
         {brief}\n\n\
         What earlier sessions were refused or asked, and what the owner answered:\n{history}\n\n\
         Commit the change, run `run_check` until it is green, and end with `submit_change` (the \
         summary and the hash of `git rev-parse HEAD`). Do not weaken or delete a test, a limit \
         or a gate, do not change an existing gate or a protected path, do not touch credentials \
         or releases, and do not push or land anything: MASON runs the task again from a later \
         step ({steps}), which tests and reviews your change. If only a decision that is truly \
         the owner's remains, call `ask` with it.",
        brief = crate::recovery::fenced_brief(brief),
        steps = steps.join(", ")
    )
}

/// What earlier sessions were refused or asked, and the owner's answers, from the rows kept.
fn history_of(d: &Daemon, task: u64) -> Vec<String> {
    let mut out = vec![];
    for r in d.store.recoveries(Some(task)).unwrap_or_default() {
        if matches!(r.decision.as_str(), "handoff" | "card") {
            out.push(format!("- recovery {}: {}", r.decision, r.why));
        }
    }
    for r in d.store.diagnoses(Some(task)).unwrap_or_default() {
        if matches!(r.status.as_str(), "applied" | "answered") {
            let a: Value = serde_json::from_str(&r.args).unwrap_or(Value::Null);
            out.push(format!(
                "- the owner chose on card #{} ({}): {}",
                r.id,
                r.status,
                crate::diagcause::cause_words(a["summary"].as_str().unwrap_or(""), 30)
            ));
        }
    }
    out
}

fn run_session(d: &Arc<Daemon>, task: TaskId, run: StepRunId, failed_at: u64, sig: &str) {
    let fail = |why: String| crate::recovery::handoff(d, task, &why, None);
    if let Err(e) = crate::worktrees::restore(d, task) {
        return fail(format!(
            "the second stage could not add the worktree again: {e}"
        ));
    }
    let Ok(c) = crate::jobs::ctx(d, task, run) else {
        return fail("the second stage could not be set up: the step's context is gone".into());
    };
    if !c.wt.exists() {
        return fail("the task has no worktree for a second stage".into());
    }
    let title = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.title.clone()))
        .unwrap_or_default();
    let brief = d
        .store
        .recovery_brief(task.0)
        .ok()
        .flatten()
        .map(|(b, _)| b)
        .unwrap_or_default();
    let steps = crate::jobs::task_step_names(d, task);
    let to = crate::recovery::default_to_step(&steps);
    let text = prompt(task.0, &title, &brief, &history_of(d, task.0), &steps);
    let agent = c.project.agent();
    let eff = crate::tiermap::effective(&d.cfg.config_dir, agent.provider, &c.project.overlay_text);
    let (diag, _) = crate::diagnose::repeat_session_spec(&text, &c.wt, &c.project, &eff);
    let mut spec = SessionSpec::new(StepKind::Develop, &text, &c.wt);
    spec.model = diag.model.clone();
    spec.effort = diag.effort.clone();
    let contract = crate::jobs::repair_contract(&c);
    let key = format!("t{}r{}second", task.0, run.0);
    if contract
        .serve_session(d, &d.cfg.sockets_dir().join(format!("{key}.sock")))
        .is_err()
    {
        return fail("the second stage's contract could not be served".into());
    }
    spec.env = c.project.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    spec.env.push(("MASON_TASK".into(), task.0.to_string()));
    spec.tool_timeout = crate::jobs::tool_timeout_for(StepKind::Develop, c.live());
    spec.deadline = Some(std::time::Duration::from_secs(
        crate::diagcause::SESSION_DEADLINE_S,
    ));
    spec.run_key = Some(key);
    let adapter = crate::jobs::adapter(&c);
    let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
    let Ok(slot) = crate::jobs::acquire_llm(&c) else {
        contract.shutdown();
        return fail("the second stage could not get a session slot".into());
    };
    let report = runner.run(spec, &contract);
    drop(slot);
    contract.shutdown();
    if let Some(said) = crate::agentbin::could_not_start(&report.end) {
        crate::agentbin::launch_failed(d, c.project_id, said);
        return fail(format!("the second stage could not start: {said}"));
    }
    match report.end {
        StepEnd::Accepted { submission, .. } => {
            let head = submission["head"].as_str().unwrap_or_default().to_string();
            let summary = submission["summary"]
                .as_str()
                .unwrap_or("a second-stage change")
                .to_string();
            if let Err(why) = crate::recovery::retry_after_repair(
                d,
                task,
                failed_at,
                &format!("repair:{sig}"),
                &format!("repaired by the second stage: {summary}"),
                &head,
                to,
                true,
            ) {
                fail(why);
            }
        }
        end => crate::recovery::ended_short(
            d,
            task,
            failed_at,
            end,
            &report.denied,
            "the second-stage session ended without a committed change",
        ),
    }
}

// ---- a session that asked, and a write the harness refused -----------------------------------

/// A pending card for a session that asked the owner, so the question is not lost. Each option
/// retries the task with the option's words as the note the next round is shown.
pub fn card_from_question(d: &Arc<Daemon>, task: TaskId, failed_at: u64, q: &Value) {
    let options: Vec<Value> = q["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| {
            let label = o["label"].as_str().unwrap_or("").to_string();
            json!({"label": label, "recommended": o["recommended"] == true,
                   "action": "retry", "note": format!("The owner chose: {label}")})
        })
        .collect();
    let summary = format!(
        "{} {}",
        q["ask"]
            .as_str()
            .unwrap_or("A recovery session asked a question."),
        q["why"].as_str().unwrap_or("")
    );
    let args = json!({
        "summary": summary.trim(),
        "cause": "other",
        "kind": "recovery_ask",
        "options": options,
        "evidence_lines": q["evidence"].clone(),
    });
    store_card(d, task, failed_at, args, "the session asked the owner");
}

fn store_card(d: &Arc<Daemon>, task: TaskId, failed_at: u64, args: Value, why: &str) {
    let now = now_ms();
    let card_args = args.clone();
    let id = d.store.add_diagnosis_with_card(
        task.0,
        "retry",
        &args.to_string(),
        "pending",
        (now, failed_at),
        move |id| crate::diagnose::build_card(id, task.0, &card_args).map(|c| c.to_string()),
    );
    if id.is_err() {
        crate::recovery::handoff(d, task, why, None);
        return;
    }
    let _ = d
        .store
        .add_recovery(task.0, "recovery_card", "card", why, failed_at, now);
    crate::attention::intervene(d, "recovery_card", Some(task), "recovery", why, "");
    d.poke();
}

/// The hash an `apply_patch` option is approved by: the path, the old text (`None` for a whole
/// file) and the new text. Pure.
pub fn patch_hash(path: &str, old: Option<&str>, new: &str) -> String {
    let mut h = Sha256::new();
    h.update(path.as_bytes());
    h.update([0]);
    match old {
        Some(o) => {
            h.update([1]);
            h.update(o.as_bytes());
        }
        None => h.update([0]),
    }
    h.update([0]);
    h.update(new.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The path of a refused write relative to the worktree, when it is inside it and not in `.git`.
pub fn relative_path(wt: &Path, path: &str) -> Result<PathBuf, String> {
    let p = Path::new(path);
    let rel = if p.is_absolute() {
        let canon = wt.canonicalize().unwrap_or_else(|_| wt.to_path_buf());
        p.strip_prefix(wt)
            .or_else(|_| p.strip_prefix(&canon))
            .map_err(|_| format!("{path} is outside the task's worktree"))?
            .to_path_buf()
    } else {
        p.to_path_buf()
    };
    if rel.as_os_str().is_empty()
        || rel
            .components()
            .any(|c| !matches!(c, Component::Normal(n) if n != ".git"))
    {
        return Err(format!("{path} is not a path inside the worktree"));
    }
    Ok(rel)
}

/// Whether the change can be made in `wt` now: the path is inside it, a whole-file write is
/// small enough, and an edit's old text is there exactly once. Returns the file's new text.
pub fn check_patch(wt: &Path, rel: &Path, old: Option<&str>, new: &str) -> Result<String, String> {
    if new.len() > PATCH_MAX || old.is_some_and(|o| o.len() > PATCH_MAX) {
        return Err("the change is too large to approve as a card".into());
    }
    let file = wt.join(rel);
    match old {
        None => Ok(new.to_string()),
        Some(o) => {
            if o.is_empty() {
                return Err("an edit with no old text".into());
            }
            let text = std::fs::read_to_string(&file)
                .map_err(|e| format!("{} cannot be read: {e}", rel.display()))?;
            match text.matches(o).count() {
                1 => Ok(text.replacen(o, new, 1)),
                0 => Err(format!("the old text is not in {}", rel.display())),
                n => Err(format!(
                    "the old text is in {} {n} times, not once",
                    rel.display()
                )),
            }
        }
    }
}

/// A card for the first refused write that can be carried out. Its option `apply_patch` carries
/// the exact change and its hash; the other option retries without it. Returns whether a card was
/// made: a refusal MASON could not carry out is never offered.
pub fn denial_card(d: &Arc<Daemon>, task: TaskId, failed_at: u64, denied: &[Value]) -> bool {
    let Some(wt) = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.project))
        .and_then(|p| d.project(p))
        .map(|p| p.worktree(&d.cfg, task.0))
    else {
        return false;
    };
    for den in denied {
        let (Some(path), Some(new)) = (den["path"].as_str(), den["new"].as_str()) else {
            continue;
        };
        let old = den["old"].as_str();
        let Ok(rel) = relative_path(&wt, path) else {
            continue;
        };
        if check_patch(&wt, &rel, old, new).is_err() {
            continue;
        }
        let rel_s = rel.display().to_string();
        let hash = patch_hash(&rel_s, old, new);
        let mut patch = json!({
            "label": format!("Allow the edit to {rel_s}: exactly the change the session asked for"),
            "recommended": true,
            "action": "apply_patch", "path": rel_s, "new": new, "hash": hash,
        });
        if let Some(o) = old {
            patch["old"] = json!(o);
        }
        let args = json!({
            "summary": format!(
                "A recovery session was refused a write to {rel_s} ({}). MASON can make exactly \
                 that change itself and run the task on.",
                den["detail"].as_str().unwrap_or("permission denied")
            ),
            "cause": "environment",
            "kind": "denied_write",
            "options": [patch, {
                "label": "Do not make the edit: run the task again without it",
                "recommended": false, "action": "retry",
                "note": format!("The owner declined the edit to {rel_s}."),
            }],
            "evidence_lines": [format!("{} {rel_s}", den["tool"].as_str().unwrap_or("write")),
                               format!("hash {hash}")],
        });
        store_card(
            d,
            task,
            failed_at,
            args,
            &format!("a write to {rel_s} was refused: the owner can allow exactly that edit"),
        );
        return true;
    }
    false
}

/// `apply_patch`: make the approved change in the task's worktree, commit it and retry the task
/// from the step after develop. Refused unless the hash matches what the card showed and the
/// change still applies exactly.
pub fn apply_patch(d: &Arc<Daemon>, task: u64, a: &Value) -> Result<String, String> {
    let path = a["path"].as_str().ok_or("apply_patch needs a path")?;
    let new = a["new"].as_str().ok_or("apply_patch needs the new text")?;
    let old = a["old"].as_str();
    let hash = a["hash"].as_str().ok_or("apply_patch needs its hash")?;
    if patch_hash(path, old, new) != hash {
        return Err("the patch does not match the hash the owner approved: refused".into());
    }
    let wt = {
        let w = d.world().map_err(|e| e.to_string())?;
        let t = w.tasks.get(&TaskId(task)).ok_or("no such task")?;
        if t.state != State::Failed {
            return Err(format!("#{task} is not failed"));
        }
        d.project(t.project)
            .ok_or("no such project")?
            .worktree(&d.cfg, task)
    };
    crate::worktrees::restore(d, TaskId(task))?;
    let rel = relative_path(&wt, path)?;
    let text = check_patch(&wt, &rel, old, new)?;
    let file = wt.join(&rel);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&file, text).map_err(|e| format!("{path} could not be written: {e}"))?;
    let rel_s = rel.display().to_string();
    let git = |args: &[&str]| {
        mason_landing::git::run(&wt, args).map_err(|e| format!("git {}: {e}", args[0]))
    };
    git(&["add", "--", &rel_s])?;
    git(&[
        "-c",
        "user.name=MASON",
        "-c",
        "user.email=mason@localhost",
        "commit",
        "-q",
        "-s",
        "-m",
        &format!("Make the edit to {rel_s} the owner approved"),
    ])?;
    let head = mason_landing::git::rev_parse(&wt, "HEAD").unwrap_or_default();
    let steps = crate::jobs::task_step_names(d, TaskId(task));
    let to = a["step"]
        .as_str()
        .map(str::to_string)
        .or_else(|| crate::recovery::default_to_step(&steps));
    let failed_at = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(task)).map(|t| t.state_entered_at.0))
        .unwrap_or(0);
    crate::recovery::retry_after_repair(
        d,
        TaskId(task),
        failed_at,
        &format!("patch:{hash}"),
        &format!("applied the approved edit to {rel_s}"),
        &head,
        to,
        false,
    )?;
    Ok(format!("edited {rel_s} as approved and retried the task"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(task: u64, cause: &str, decision: &str, at_ms: u64) -> RecoveryRow {
        RecoveryRow {
            id: 1,
            task,
            at_ms,
            cause: cause.into(),
            decision: decision.into(),
            why: String::new(),
            failed_at: 1,
        }
    }

    #[test]
    fn the_budget_is_two_a_task_five_a_day_and_one_a_signature() {
        let now = 10 * DAY_MS;
        assert!(budget(&[], 1, "a", now).is_ok());
        // Once per signature, whatever else.
        let same = [row(1, "second:a", "second", now - 5 * DAY_MS)];
        assert!(budget(&same, 1, "a", now).unwrap_err().contains("already"));
        assert!(budget(&same, 1, "b", now).is_ok());
        assert!(budget(&same, 2, "a", now).is_ok(), "another task's own");
        // Two per task ever, however old.
        let two = [
            row(1, "second:a", "second", now - 5 * DAY_MS),
            row(1, "second:b", "second", now - 6 * DAY_MS),
        ];
        let e = budget(&two, 1, "c", now).unwrap_err();
        assert!(e.contains("2 second-stage sessions for this task"), "{e}");
        // Five a day across tasks; older rows do not count.
        let mut day: Vec<RecoveryRow> = (10..15)
            .map(|t| row(t, "second:x", "second", now - 1000))
            .collect();
        let e = budget(&day, 1, "c", now).unwrap_err();
        assert!(e.contains("5 second-stage sessions a day"), "{e}");
        day[0].at_ms = now - 2 * DAY_MS;
        assert!(budget(&day, 1, "c", now).is_ok());
        // Other decisions are not second stages.
        assert!(budget(&[row(1, "second:a", "handoff", now)], 1, "a", now).is_ok());
    }

    #[test]
    fn a_patch_hash_covers_path_old_and_new() {
        let h = patch_hash("a.txt", Some("x"), "y");
        assert_eq!(h, patch_hash("a.txt", Some("x"), "y"));
        assert_ne!(h, patch_hash("b.txt", Some("x"), "y"));
        assert_ne!(h, patch_hash("a.txt", Some("x2"), "y"));
        assert_ne!(h, patch_hash("a.txt", Some("x"), "z"));
        assert_ne!(h, patch_hash("a.txt", None, "y"));
        assert_ne!(
            patch_hash("a", Some("bc"), "d"),
            patch_hash("ab", Some("c"), "d"),
            "the fields cannot slide into each other"
        );
    }

    #[test]
    fn a_path_outside_the_worktree_or_in_git_is_refused() {
        let wt = Path::new("/w/t1");
        assert_eq!(
            relative_path(wt, "/w/t1/gradle/a.properties").unwrap(),
            PathBuf::from("gradle/a.properties")
        );
        assert_eq!(
            relative_path(wt, "src/a.rs").unwrap(),
            PathBuf::from("src/a.rs")
        );
        assert!(relative_path(wt, "/etc/passwd").is_err());
        assert!(relative_path(wt, "../x").is_err());
        assert!(relative_path(wt, "/w/t1/../x").is_err());
        assert!(relative_path(wt, "/w/t1/.git/config").is_err());
        assert!(relative_path(wt, ".git/hooks/pre-commit").is_err());
    }

    #[test]
    fn an_edit_applies_only_when_its_old_text_is_there_once() {
        let dir = std::env::temp_dir().join(format!("second-stage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f.txt"), "a b a\nc\n").unwrap();
        let rel = Path::new("f.txt");
        assert_eq!(
            check_patch(&dir, rel, Some("c"), "d").unwrap(),
            "a b a\nd\n"
        );
        assert!(check_patch(&dir, rel, Some("a"), "z")
            .unwrap_err()
            .contains("2 times"));
        assert!(check_patch(&dir, rel, Some("q"), "z")
            .unwrap_err()
            .contains("not in"));
        assert!(check_patch(&dir, rel, Some(""), "z").is_err());
        assert_eq!(check_patch(&dir, rel, None, "whole").unwrap(), "whole");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_prompt_fences_the_brief_and_forbids_pushing() {
        let p = prompt(
            7,
            "T",
            "brief text",
            &["- earlier".into()],
            &["testing".into()],
        );
        assert!(p.contains("=== BEGIN recovery brief ["));
        assert!(p.contains("- earlier") && p.contains("do not push"));
    }
}
