// SPDX-License-Identifier: GPL-3.0-or-later

//! Setup steps of a New Project session (task 2115, New Project wizard series). The agent
//! proposes the things only the owner can do (a token, a host setting, a toolchain on a node) with
//! `propose_steps` and corrects them with `revise_steps`; the Instructions dialog lists them; the
//! owner ticks each one and the daemon runs the step's `check`, which is read-only and from a
//! closed list (see [`crate::stepcheck`]). MASON runs none of the steps' commands.
//!
//! The steps belong to the session, not to a decision card: they are versioned in
//! `newproject_step_versions`, and what the owner did with each is kept under a hash of the step,
//! so a revision keeps the ticks of the steps it did not change. A failed check is posted to the
//! chat as a notice, so the agent sees it on the owner's next message, and every turn the agent is
//! given the list with each step's state and last check result.
//!
//! Create stays refused while a step that has a check is neither passed nor skipped.

use crate::daemon::{now_ms, Daemon};
use crate::stepcheck::{self, Outcome};
use mason_adapter_api::card::{self, OwnerStep};
use mason_store::newproject::StepStateRow;
use serde_json::{json, Value};
use std::sync::Arc;

/// The longest note the owner may leave on a step.
pub const NOTE_MAX: usize = 500;

/// A step's identity across versions: a hash of everything the agent wrote in it.
pub fn step_key(s: &OwnerStep) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.to_json().to_string().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn parse_stored(text: &str) -> Vec<OwnerStep> {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(OwnerStep::from_json)
        .collect()
}

/// Read, check and store a list of steps as the next version. `revise`: there must be an earlier
/// list. The answer is what the agent is told.
fn store(d: &Daemon, id: u64, a: &Value, revise: bool) -> Result<String, String> {
    let tool = if revise {
        "revise_steps"
    } else {
        "propose_steps"
    };
    let mut p = vec![];
    let steps = card::parse_steps(a.get("steps"), "steps", &mut p);
    if steps.is_empty() {
        p.push("steps: at least one".into());
    }
    for (i, s) in steps.iter().enumerate() {
        if !s.check.is_empty() {
            if let Err(e) = stepcheck::validate(&s.check, &d.cfg.config_dir) {
                p.push(format!("steps[{i}].{e}"));
            }
        }
        if s.run.trim().is_empty() && s.url.is_empty() {
            p.push(format!("steps[{i}]: needs a run command or a url"));
        }
    }
    if !p.is_empty() {
        return Err(format!("{tool}: {}", p.join("; ")));
    }
    let why = a["why"].as_str().unwrap_or_default();
    let before = d
        .store
        .newproject_steps(id)
        .map_err(|e| e.to_string())?
        .map(|r| parse_stored(&r.steps));
    if revise && before.is_none() {
        return Err("revise_steps: there are no steps yet; call propose_steps first".into());
    }
    let json = Value::Array(steps.iter().map(OwnerStep::to_json).collect()).to_string();
    let v = d
        .store
        .add_newproject_steps(id, &json, why, now_ms())
        .map_err(|e| e.to_string())?;
    let kept = before.map_or(0, |b| {
        let old: Vec<String> = b.iter().map(step_key).collect();
        steps.iter().filter(|s| old.contains(&step_key(s))).count()
    });
    crate::newproject::stage(
        d,
        id,
        &format!(
            "The setup steps are now version {v} ({} steps). Open the Instructions to see them.",
            steps.len()
        ),
        json!({"what": "steps", "version": v, "count": steps.len()}),
    );
    Ok(format!(
        "stored version {v}: {} steps, {kept} unchanged and keeping the owner's ticks. The owner \
         sees them in the Instructions dialog and ticks each one; a failed check comes back to \
         you as a notice on their next message.",
        steps.len()
    ))
}

pub fn propose(d: &Daemon, id: u64, a: &Value) -> Result<String, String> {
    store(d, id, a, false)
}

pub fn revise(d: &Daemon, id: u64, a: &Value) -> Result<String, String> {
    store(d, id, a, true)
}

/// One step as the dialog and the agent see it.
fn view(n: usize, s: &OwnerStep, st: Option<&StepStateRow>) -> Value {
    let state = st.map_or("pending", |r| r.state.as_str());
    let status = st.map_or("", |r| r.check_status.as_str());
    let mut v = json!({
        "n": n, "step": s.to_json(), "state": state, "note": st.map_or("", |r| r.note.as_str()),
        "passed": passed(s, st),
    });
    if !status.is_empty() {
        v["check"] = json!({"status": status, "text": st.map_or("", |r| r.check_text.as_str())});
    }
    v
}

/// A step with a check passes when the owner skipped it, or ticked it and the check did not fail
/// (it said ok, or could not tell and the owner ticked it by hand). A step with no check never
/// holds anything up.
fn passed(s: &OwnerStep, st: Option<&StepStateRow>) -> bool {
    if s.check.is_empty() {
        return true;
    }
    match st {
        Some(r) if r.state == "skipped" => true,
        Some(r) => matches!(r.state.as_str(), "done" | "changed") && r.check_status != "failed",
        None => false,
    }
}

/// `GET /newproject/{id}/steps`: the newest version with each step's state and last check.
pub fn show(d: &Daemon, id: u64) -> Result<Value, (u16, String)> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| (500, e.to_string()))?
        .filter(|s| s.kind == crate::newproject::KIND)
        .ok_or((404, "no such New Project session".to_string()))?;
    let Some(row) = d
        .store
        .newproject_steps(s.id)
        .map_err(|e| (500, e.to_string()))?
    else {
        return Ok(json!({"version": 0, "why": "", "steps": [], "blocking": []}));
    };
    let steps = parse_stored(&row.steps);
    let states = d.store.newproject_step_states(id).unwrap_or_default();
    let views: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let k = step_key(s);
            view(i + 1, s, states.iter().find(|r| r.key == k))
        })
        .collect();
    let blocking: Vec<usize> = views
        .iter()
        .filter(|v| v["passed"] == false)
        .filter_map(|v| v["n"].as_u64().map(|n| n as usize))
        .collect();
    Ok(json!({"version": row.version, "why": row.why, "steps": views, "blocking": blocking}))
}

/// The steps that keep Create from going ahead: the numbers of those with a check that is neither
/// passed nor skipped.
pub fn blocking(d: &Daemon, id: u64) -> Vec<usize> {
    show(d, id)
        .ok()
        .and_then(|v| {
            v["blocking"].as_array().map(|l| {
                l.iter()
                    .filter_map(Value::as_u64)
                    .map(|n| n as usize)
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// `POST /newproject/{id}/steps/{n}`: the owner says what they did with step `n` of the newest
/// version. For `done` and `changed` the step's check is run and its result stored; a failed
/// check is also posted to the chat.
pub fn mark(
    d: &Arc<Daemon>,
    id: u64,
    n: usize,
    b: &Value,
    probe: &dyn stepcheck::Probe,
) -> Result<Value, (u16, String)> {
    let state = b["state"].as_str().unwrap_or_default();
    if !["done", "skipped", "changed"].contains(&state) {
        return Err((400, "state: one of done, skipped, changed".into()));
    }
    let note = b["note"].as_str().unwrap_or_default();
    let (note, _) = crate::newproject::redact(note);
    let note: String = note.chars().take(NOTE_MAX).collect();
    show(d, id)?;
    let row = d
        .store
        .newproject_steps(id)
        .map_err(|e| (500, e.to_string()))?
        .ok_or((404, "this session has no setup steps yet".to_string()))?;
    let steps = parse_stored(&row.steps);
    let step = n
        .checked_sub(1)
        .and_then(|i| steps.get(i))
        .ok_or((404, format!("no step {n} in version {}", row.version)))?;
    let outcome = if state == "skipped" || step.check.is_empty() {
        None
    } else {
        let o = match stepcheck::validate(&step.check, &d.cfg.config_dir) {
            Ok(c) => stepcheck::run(&c, &d.cfg.config_dir, probe),
            Err(e) => Outcome::Unknown(e),
        };
        Some(o)
    };
    d.store
        .put_newproject_step_state(
            id,
            &StepStateRow {
                key: step_key(step),
                state: state.into(),
                note: note.clone(),
                check_status: outcome.as_ref().map_or("", Outcome::status).into(),
                check_text: outcome.as_ref().map_or("", Outcome::text).into(),
                at_ms: now_ms(),
            },
        )
        .map_err(|e| (500, e.to_string()))?;
    if let Some(Outcome::Failed(text)) = &outcome {
        crate::newproject::stage(
            d,
            id,
            &format!("Step {n} was ticked {state}, but its check failed: {text}"),
            json!({"what": "step_check_failed", "step": n, "version": row.version, "check": text}),
        );
    }
    d.poke();
    show(d, id)
}

/// What the agent is told with every message of the owner: the steps, each with its state and its
/// last check. Empty when there are none.
pub fn context(d: &Daemon, id: u64) -> String {
    let Ok(v) = show(d, id) else {
        return String::new();
    };
    let Some(steps) = v["steps"].as_array().filter(|s| !s.is_empty()) else {
        return String::new();
    };
    let mut t = format!(
        "# The setup steps (data from the store; the owner sees them in the Instructions dialog)\n\
         Version {}. Call revise_steps with the whole list if one is wrong.\n",
        v["version"]
    );
    for s in steps {
        let st = &s["step"];
        let what = if st["run"].as_str().unwrap_or_default().is_empty() {
            format!("open {}", st["url"].as_str().unwrap_or_default())
        } else {
            format!(
                "on {}: {}",
                st["host"].as_str().unwrap_or("any"),
                st["run"].as_str().unwrap_or_default()
            )
        };
        let check = match (s["check"]["status"].as_str(), st["check"].as_str()) {
            (Some(c), _) => format!(
                "check {}: {}",
                c,
                s["check"]["text"].as_str().unwrap_or_default()
            ),
            (None, Some(c)) => format!("check not run yet ({c})"),
            (None, None) => "no check".to_string(),
        };
        let note = s["note"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(|n| format!("; the owner says: {n}"))
            .unwrap_or_default();
        t.push_str(&format!(
            "{}. [{}] {what} ({check}){note}\n",
            s["n"],
            s["state"].as_str().unwrap_or("pending")
        ));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(run: &str, check: &str) -> OwnerStep {
        OwnerStep {
            host: "any".into(),
            run: run.into(),
            why: "w".into(),
            check: check.into(),
            ..Default::default()
        }
    }

    fn row(state: &str, status: &str) -> StepStateRow {
        StepStateRow {
            key: String::new(),
            state: state.into(),
            note: String::new(),
            check_status: status.into(),
            check_text: String::new(),
            at_ms: 0,
        }
    }

    #[test]
    fn a_checked_step_passes_when_ticked_without_a_failure_or_skipped() {
        let c = step("x", "env:A_TOKEN");
        assert!(!passed(&c, None));
        assert!(!passed(&c, Some(&row("done", "failed"))));
        assert!(passed(&c, Some(&row("done", "ok"))));
        assert!(passed(&c, Some(&row("done", "unknown"))));
        assert!(passed(&c, Some(&row("changed", "ok"))));
        assert!(passed(&c, Some(&row("skipped", ""))));
        // A step with no check never holds Create up.
        assert!(passed(&step("x", ""), None));
    }

    #[test]
    fn a_step_keeps_its_key_and_changes_it_when_edited() {
        let a = step("x", "env:A_TOKEN");
        assert_eq!(step_key(&a), step_key(&a.clone()));
        assert_ne!(step_key(&a), step_key(&step("y", "env:A_TOKEN")));
        assert_ne!(step_key(&a), step_key(&step("x", "env:B_TOKEN")));
    }
}
