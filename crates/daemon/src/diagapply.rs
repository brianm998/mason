// SPDX-License-Identifier: GPL-3.0-or-later

//! A red base's diagnosis applies its recommended rerun or code fix without asking the owner
//! (task 3815, decision 3510, which amends 3133).
//!
//! [`settle`] looks once at a waiting problem card. It dismisses one whose problem is gone,
//! applies the recommended option when [`eligible`] allows it, and leaves every other card to the
//! owner. `[diagnose] apply_base_fixes = false` in `daemon.toml` turns it off.

use crate::daemon::{now_ms, Daemon};
use crate::diagproblem::{self, Ask, Done, Filing, Route};
use mason_adapters::github::ActionsRun;
use mason_core::{Priority, ProjectId, State, TaskId, TrustSource};
use serde_json::{json, Value};
use std::sync::Arc;

/// The reason stored on a card whose problem is gone.
pub const GONE: &str = "no longer a problem";

/// The freezes a red base causes: landing's two and the CI watch's.
const RED_FREEZES: [&str; 3] = ["post-land", "base-red", "ci"];

/// Whether the switch is on.
fn switched_on(d: &Daemon) -> bool {
    match std::fs::read_to_string(d.cfg.config_dir.join("daemon.toml")) {
        Ok(t) => crate::config::DiagnoseSwitch::parse(&t).apply_base_fixes,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Whether `key` is a red base of its project: a `base:` problem, or a `freeze:` one that a red
/// base caused.
pub fn is_red_base(d: &Daemon, key: &str) -> bool {
    match diagproblem::kind_of(key) {
        Some("base") => true,
        Some("freeze") => {
            let project = diagproblem::project_of(key).unwrap_or_default();
            let since = diagproblem::id_of(key);
            d.store.freezes().unwrap_or_default().iter().any(|f| {
                f.project == project
                    && f.since.to_string() == since
                    && RED_FREEZES.contains(&f.source.as_str())
            })
        }
        _ => false,
    }
}

/// Whether task `t` is an open task of `project`.
pub fn open_task_of(d: &Daemon, project: &str, t: u64) -> bool {
    let Some(pid) = d.project_id_by_name(project) else {
        return false;
    };
    d.world().is_ok_and(|w| {
        w.tasks.get(&TaskId(t)).is_some_and(|t| {
            t.project == pid && !t.state.is_terminal() && t.state != State::Failed
        })
    })
}

/// An open task that an earlier diagnosis of `project`'s red base filed or waits for. While there
/// is one, no other diagnosis of that base starts and nothing more is applied for it.
pub fn open_fix(d: &Daemon, project: &str) -> Option<u64> {
    let rows = d.store.diagnoses(Some(0)).ok()?;
    let w = d.world().ok()?;
    rows.iter()
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok())
        .filter(|a| a["kind"] == "problem" && a["project"].as_str() == Some(project))
        .filter(|a| {
            a["red_base"] == true || a["key"].as_str().is_some_and(|k| is_red_base(d, k))
        })
        .flat_map(|a| a["fixed"].as_array().cloned().unwrap_or_default())
        .filter_map(|t| t.as_u64())
        .find(|t| {
            w.tasks
                .get(&TaskId(*t))
                .is_some_and(|t| !t.state.is_terminal() && t.state != State::Failed)
        })
}

// ---- the run a problem names ------------------------------------------------------------------

/// Whether a later run of the same workflow replaced `r`.
fn replaced(runs: &[ActionsRun], r: &ActionsRun) -> bool {
    runs.iter()
        .any(|x| x.workflow == r.workflow && (x.created_ms, x.id) > (r.created_ms, r.id))
}

/// Whether run `id` is still the failed run it was: not run again, not replaced.
pub fn still_failed(runs: &[ActionsRun], id: u64) -> bool {
    runs.iter().any(|r| {
        r.id == id && r.conclusion.as_deref() == Some("failure") && !replaced(runs, r)
    })
}

/// The failed run problem `key` is about: at the commit a `base:` key names, else of a workflow
/// its text names, else the newest. Only runs nothing replaced count.
pub fn named_run(runs: &[ActionsRun], key: &str) -> Option<u64> {
    let id = diagproblem::id_of(key);
    let is_base = diagproblem::kind_of(key) == Some("base");
    let failed: Vec<&ActionsRun> = runs
        .iter()
        .filter(|r| r.conclusion.as_deref() == Some("failure") && !replaced(runs, r))
        .collect();
    let newest = |v: Vec<&ActionsRun>| v.iter().max_by_key(|r| (r.created_ms, r.id)).map(|r| r.id);
    if is_base && id.len() >= 7 && id.chars().all(|c| c.is_ascii_hexdigit()) {
        return newest(
            failed
                .into_iter()
                .filter(|r| {
                    !r.sha.is_empty() && (r.sha.starts_with(&id) || id.starts_with(&r.sha))
                })
                .collect(),
        );
    }
    let named: Vec<&ActionsRun> = failed
        .iter()
        .copied()
        .filter(|r| is_base && id.contains(&format!("{}/", r.workflow)))
        .collect();
    newest(if named.is_empty() { failed } else { named })
}

/// [`named_run`] over the runs of the project's base branch, as the CI reads now.
pub fn run_of(d: &Daemon, pid: ProjectId, key: &str) -> Option<u64> {
    let base = d.project(pid)?.base.clone();
    crate::diagcause::with_source(d, pid, |src| {
        named_run(&src?.runs(&base).ok()?, key)
    })
}

// ---- what may be applied ------------------------------------------------------------------------

/// The words of `text` that may be paths.
fn paths_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "`'\"()[]<>,;:=".contains(c))
        .map(|w| w.trim_end_matches('.').trim_start_matches("./"))
        .filter(|w| w.contains('/') || w.contains('.'))
}

/// Whether a plan reads as removing or loosening a test, a limit or a gate: such a verb within a
/// few words of such a thing, in one sentence. It errs towards the owner.
pub fn loosens(text: &str) -> bool {
    const VERBS: [&str; 17] = [
        "remov", "delet", "drop", "disabl", "skip", "ignor", "loosen", "relax", "rais", "increas",
        "lower", "weaken", "quarantin", "bump", "extend", "widen", "allow",
    ];
    const THINGS: [&str; 12] = [
        "test", "assert", "limit", "timeout", "gate", "budget", "threshold", "check", "lint",
        "deadline", "guard", "cap",
    ];
    let text = text.to_lowercase();
    if text.contains("#[ignore") || text.contains("#[allow") {
        return true;
    }
    text.split(['\n', ';', '!', '?'])
        .flat_map(|l| l.split(". "))
        .any(|sentence| {
            let words: Vec<&str> = sentence
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|w| !w.is_empty())
                .collect();
            let at = |f: &dyn Fn(&str) -> bool| -> Vec<usize> {
                (0..words.len()).filter(|i| f(words[*i])).collect()
            };
            let verbs = at(&|w| VERBS.iter().any(|v| w.starts_with(v)));
            let things = at(&|w| {
                THINGS
                    .iter()
                    .any(|t| w == *t || w.strip_suffix('s') == Some(*t) || w == format!("{t}ed"))
            });
            verbs
                .iter()
                .any(|v| things.iter().any(|t| v != t && v.abs_diff(*t) <= 6))
        })
}

/// Why a plan stays with the owner: a protected path, or a looser test, limit or gate.
fn plan_is_the_owners(files: &[String], text: &str, protect: &[String]) -> Result<(), String> {
    for p in files.iter().map(String::as_str).chain(paths_in(text)) {
        if let Some(why) = crate::protect::protected_because(p, protect) {
            return Err(format!("`{p}` is protected ({why})"));
        }
    }
    if loosens(text) {
        return Err("the plan removes or loosens a test, a limit or a gate".into());
    }
    Ok(())
}

/// The option of card `a` that MASON applies by itself, or why the card stays the owner's.
fn eligible(d: &Daemon, project: &str, key: &str, a: &Value) -> Result<Value, String> {
    if !(a["red_base"] == true || is_red_base(d, key)) {
        return Err("it is not a red base".into());
    }
    if crate::challenge::keeps_for_owner(a) {
        return Err("a challenge refuted the diagnosis".into());
    }
    if crate::diagnose::recommended_who(a).owner_acts() {
        return Err("the owner acts on the recommended option".into());
    }
    let o = a["options"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["recommended"].as_bool() == Some(true))
        .ok_or("no option is recommended")?;
    let protect = d
        .project_id_by_name(project)
        .and_then(|i| d.project(i))
        .and_then(|p| p.self_cfg.as_ref().map(|c| c.protect.clone()))
        .unwrap_or_default();
    for act in diagproblem::actions_of(o) {
        match act["action"].as_str().unwrap_or("none") {
            "rerun_ci" => {}
            "fix" => {
                for p in diagproblem::parse_parts(&act)? {
                    let text = format!("{}\n{}", p.title, p.plan);
                    plan_is_the_owners(&p.files, &text, &protect)?;
                }
            }
            "file_task" => {
                if act["project"].as_str().is_some_and(|p| p != project) {
                    return Err("the ticket is for another project".into());
                }
                let text = format!(
                    "{}\n{}",
                    act["title"].as_str().unwrap_or(""),
                    act["body"].as_str().unwrap_or("")
                );
                plan_is_the_owners(&[], &text, &protect)?;
            }
            "wait_for" => {
                if !act["task"]
                    .as_u64()
                    .is_some_and(|t| open_task_of(d, project, t))
                {
                    return Err(format!("it waits for no open task of {project}"));
                }
            }
            other => return Err(format!("`{other}` is the owner's to choose")),
        }
    }
    if let Some(t) = open_fix(d, project) {
        return Err(format!("#{t} is fixing the red base"));
    }
    Ok(o.clone())
}

/// The red-fix marker of a fix for `key`, when the red is the project's gate.
fn red_mark(d: &Daemon, project: &str, key: &str, run: Option<u64>) -> Option<String> {
    let pid = d.project_id_by_name(project)?;
    let frozen = d
        .store
        .freezes()
        .unwrap_or_default()
        .iter()
        .any(|f| f.project == project && RED_FREEZES.contains(&f.source.as_str()));
    let gate_job = crate::ci_watch::load(d, &d.project(pid)?.id)
        .state
        .workflows
        .values()
        .flat_map(|w| w.jobs.values())
        .any(|j| j.red && j.freeze);
    if !(frozen || gate_job) {
        return None;
    }
    let base = d.project(pid)?.base.clone();
    let workflow = run.and_then(|id| {
        crate::diagcause::with_source(d, pid, |src| {
            let runs = src?.runs(&base).ok()?;
            runs.into_iter().find(|r| r.id == id).map(|r| r.workflow)
        })
    });
    Some(crate::redfix::mark_line(&crate::redfix::signature(
        workflow.as_deref().unwrap_or("base"),
        &diagproblem::id_of(key),
    )))
}

// ---- settling a card ----------------------------------------------------------------------------

/// The keys of the project's red problems now; `None` when they cannot be read.
fn current_keys(d: &Daemon, project: &str) -> Option<Vec<String>> {
    d.world().ok()?;
    Some(
        diagproblem::current(d, project)
            .into_iter()
            .map(|p| p.key)
            .collect(),
    )
}

/// Look once at the waiting card of diagnosis `id`: dismiss it when its problem is gone, apply its
/// recommended option when that is MASON's to do, else leave it to the owner. A card that was
/// looked at carries `auto` and is not looked at again.
pub fn settle(d: &Arc<Daemon>, id: u64) {
    if !switched_on(d) {
        return;
    }
    let _apply = diagproblem::lock(&diagproblem::APPLY);
    let Some(row) = d
        .store
        .diagnoses(Some(0))
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.id == id && r.status == "pending")
    else {
        return;
    };
    let mut a: Value = serde_json::from_str(&row.args).unwrap_or_default();
    if !a["auto"].is_null() {
        return;
    }
    let Some(key) = diagproblem::key_of_row(&row) else {
        return;
    };
    let Some(project) = diagproblem::project_of(&key) else {
        return;
    };
    let Some(keys) = current_keys(d, &project) else {
        return;
    };
    if !keys.contains(&key) {
        a["auto"] = json!({"left": GONE});
        a["reason"] = json!(GONE);
        let _ = d.store.set_diagnosis_args(id, &a.to_string());
        let _ = d.store.set_diagnosis_status(id, "dismissed", now_ms());
        diagproblem::log(d, "problem_answered", &project, "daemon", &key, &format!("dismissed: {GONE}"));
        d.poke();
        return;
    }
    let o = match eligible(d, &project, &key, &a) {
        Ok(o) => o,
        Err(why) => {
            a["auto"] = json!({"left": why});
            let _ = d.store.set_diagnosis_args(id, &a.to_string());
            return;
        }
    };
    let files = diagproblem::actions_of(&o)
        .iter()
        .any(|x| x["action"] == "fix" || x["action"] == "file_task");
    let mark = files
        .then(|| red_mark(d, &project, &key, a["run"].as_u64()))
        .flatten();
    let ask = Ask {
        project: &project,
        key: &key,
        route: Some(Route::Tasks),
        context: "",
        filing: Filing {
            priority: Priority::Urgent,
            // The text comes from a session that read CI logs.
            trust: TrustSource::OwnerAgent,
            mark,
        },
    };
    let mut done = Done::default();
    let label = o["label"].as_str().unwrap_or("").to_string();
    match diagproblem::carry_out(d, &row, &a, &o, &ask, &mut done) {
        Ok(()) => {
            a["auto"] = json!({"applied": true});
            a["answered"] = json!({"by": "mason", "option": label, "at": now_ms()});
            let said = done.said.join(" | ");
            diagproblem::store_answer(d, id, a, &done);
            diagproblem::log(
                d,
                "problem_answered",
                &project,
                "daemon",
                &key,
                &format!("option {label:?}: {said}"),
            );
        }
        Err((_, why)) => {
            tracing::warn!(key, "a red base's recommended option could not be applied: {why}");
            a["auto"] = json!({"failed": why});
            a["fixed"] = json!(done.fixed);
            if let Some(run) = done.reran {
                a["reran"] = json!(run);
            }
            let mut lines = vec![json!(format!("MASON could not apply it: {why}"))];
            lines.extend(a["evidence_lines"].as_array().cloned().unwrap_or_default());
            a["evidence_lines"] = json!(lines);
            let _ = d.store.set_diagnosis_args(id, &a.to_string());
            if let Some(card) = crate::diagnose::build_card(id, 0, &a) {
                let _ = d.store.set_diagnosis_card(id, &card.to_string());
            }
        }
    }
    d.poke();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_that_loosens_something_is_seen() {
        for text in [
            "Raise the step timeout to 900 s.",
            "Delete the flaky test",
            "mark it #[ignore]",
            "Skip these checks on macOS",
        ] {
            assert!(loosens(text), "{text}");
        }
        for text in [
            "change x.rs so the build passes",
            "Fix the parser. Add a test for it.",
            "Remove the unused import in the module that the compiler names, then run the test",
        ] {
            assert!(!loosens(text), "{text}");
        }
    }
}
