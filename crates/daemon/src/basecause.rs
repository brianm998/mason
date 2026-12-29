// SPDX-License-Identifier: GPL-3.0-or-later

//! The cause of a red base (task 3816, decision 3631): what names its problem key across
//! landings, what its diagnosis is told, and whether an applied fix cleared it. The rules that
//! keep a cause or start a new one are pure, in `mason_core::project_health`.

use crate::ci_watch::Saved;
use crate::daemon::Daemon;
use mason_core::project_health::{push_cause, RedCause, RedUnit};
use mason_core::{LandedOutcome, State, TaskId};
use mason_store::DiagnosisRow;
use serde_json::{json, Value};

pub fn encode(c: &RedCause) -> Value {
    json!({"id": c.id, "full": c.full, "sha": c.sha, "jobs": c.jobs, "runs": c.runs})
}

pub fn decode(v: &Value) -> Option<RedCause> {
    let text = |x: &Value| x.as_str().unwrap_or_default().to_string();
    let list = |x: &Value| x.as_array().cloned().unwrap_or_default();
    v.is_object().then(|| RedCause {
        id: text(&v["id"]),
        full: v["full"].as_bool().unwrap_or(false),
        sha: text(&v["sha"]),
        jobs: list(&v["jobs"])
            .iter()
            .map(|j| (text(&j[0]), text(&j[1])))
            .collect(),
        runs: list(&v["runs"]).iter().map(text).collect(),
    })
}

/// The push runs' cause once a poll's rules have run over the watch's state.
pub(crate) fn after_poll(saved: &Saved, rules: &mason_core::ci_watch::Rules) -> Option<RedCause> {
    let red: Vec<RedUnit> = saved
        .state
        .workflows
        .iter()
        .filter(|(w, _)| rules.workflows.is_empty() || rules.workflows.contains(w))
        .flat_map(|(w, ws)| {
            ws.jobs
                .iter()
                .filter(|(_, j)| j.red)
                .map(move |(name, j)| RedUnit {
                    name: format!("{w}/{name}"),
                    since_sha: j.first_red_sha.clone(),
                    since_ms: j.red_since,
                    at_sha: j.last_red.sha.clone(),
                    full: j.full,
                })
        })
        .collect();
    let (state, tip) = saved
        .card
        .as_ref()
        .map_or(("", ""), |c| (c.push_state.as_str(), c.sha.as_str()));
    push_cause(saved.red.as_ref(), &red, state, tip)
}

fn full_of(saved: &Saved) -> Option<RedCause> {
    let f = saved.card.as_ref()?.full.as_ref()?;
    (f.state == "red").then(|| RedCause::full_run(&f.workflow, &f.sha))
}

/// The cause the project's base is red from now: the push runs', else the full run's.
pub fn present(d: &Daemon, project: &str) -> Option<RedCause> {
    let saved = crate::ci_watch::load(d, project);
    saved.red.clone().or_else(|| full_of(&saved))
}

/// The cause named `id`, while it still stands (also when the other one names the problem).
pub fn of_id(d: &Daemon, project: &str, id: &str) -> Option<RedCause> {
    let saved = crate::ci_watch::load(d, project);
    let full = full_of(&saved);
    saved.red.into_iter().chain(full).find(|c| c.id == id)
}

/// Whether what `id` names is still red.
pub fn standing(d: &Daemon, project: &str, id: &str) -> bool {
    of_id(d, project, id).is_some()
}

fn repo(d: &Daemon, project: &str) -> Option<crate::config::ProjectCfg> {
    d.project_id_by_name(project)
        .and_then(|i| d.project(i))
        .cloned()
}

/// Whether the fixes of an applied diagnosis have all ended and a run on a commit that holds
/// them is still red for its cause.
pub fn unhelped(d: &Daemon, row: &DiagnosisRow) -> bool {
    let a: Value = serde_json::from_str(&row.args).unwrap_or_default();
    let (Some(project), Some(key)) = (a["project"].as_str(), a["key"].as_str()) else {
        return false;
    };
    let fixed: Vec<u64> = a["fixed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .collect();
    let id = crate::diagproblem::id_of(key);
    let (Some(cause), Some(p), Ok(w)) = (of_id(d, project, &id), repo(d, project), d.world())
    else {
        return false;
    };
    let tasks: Vec<_> = fixed
        .iter()
        .filter_map(|t| w.tasks.get(&TaskId(*t)))
        .collect();
    if tasks.is_empty()
        || tasks
            .iter()
            .any(|t| !t.state.is_terminal() && t.state != State::Failed)
    {
        return false;
    }
    // The landing's merge of each fix that changed something.
    let merges: Vec<String> = fixed
        .iter()
        .filter_map(|t| {
            let subject = format!("{}'", p.branch(TaskId(*t).0));
            let args = [
                "log",
                "-n",
                "1",
                "--fixed-strings",
                "--grep",
                &subject,
                "--format=%H",
            ];
            mason_landing::git::run(&p.path, &[&args[..], &[&p.base_ref()]].concat())
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .collect();
    if merges.is_empty() {
        // Closed with no change: any red run is one with all there is of the fix.
        return tasks
            .iter()
            .any(|t| t.landed == Some(LandedOutcome::ClosedNoChange));
    }
    cause.runs.iter().any(|run| {
        merges
            .iter()
            .all(|m| crate::anc::is_ancestor(&p.path, m, run))
    })
}

/// Rows stored under the old `base:<project>:<newest commit>` keys: a waiting or applied one whose
/// commit lies between the start of the present red and the newest commit takes the cause's key.
pub fn rekey_old_rows(d: &Daemon) {
    for row in d.store.diagnoses(Some(0)).unwrap_or_default() {
        if !matches!(row.status.as_str(), "pending" | "applied") {
            continue;
        }
        let Some(key) = crate::diagproblem::key_of_row(&row) else {
            continue;
        };
        let old = crate::diagproblem::id_of(&key);
        let hex = old.len() >= 7 && old.chars().all(|c| c.is_ascii_hexdigit());
        if crate::diagproblem::kind_of(&key) != Some("base") || !hex {
            continue;
        }
        let Some(project) = crate::diagproblem::project_of(&key) else {
            continue;
        };
        let (Some(cause), Some(p)) = (present(d, &project), repo(d, &project)) else {
            continue;
        };
        let tip = crate::ci_watch::load(d, &project)
            .card
            .map_or_else(String::new, |c| c.sha);
        if !crate::anc::is_ancestor(&p.path, &cause.sha, &old)
            || !crate::anc::is_ancestor(&p.path, &old, &tip)
        {
            continue;
        }
        let mut a: Value = serde_json::from_str(&row.args).unwrap_or_default();
        a["key"] = json!(format!("base:{project}:{}", cause.id));
        let _ = d.store.set_diagnosis_args(row.id, &a.to_string());
    }
}

/// The session's facts about the red: which run, since which commit, and the newest push runs.
pub fn facts(d: &Daemon, project: &str, id: &str) -> String {
    let Some(c) = of_id(d, project, id) else {
        return String::new();
    };
    let card = crate::ci_watch::load(d, project).card.unwrap_or_default();
    let mut s = "\n# What is red\n".to_string();
    if c.full {
        let url = card.full.as_ref().map_or("", |f| f.url.as_str());
        s.push_str(&format!(
            "a full run of `{}` at {} {url}\n",
            c.jobs[0].0, c.sha
        ));
    } else {
        let jobs: Vec<&str> = c.jobs.iter().map(|j| j.0.as_str()).collect();
        s.push_str(&format!(
            "push runs, jobs {}, red since {}\n",
            jobs.join(", "),
            c.sha
        ));
    }
    s.push_str(&format!(
        "the newest push run ({}) is {}\n",
        card.sha,
        if card.push_state.is_empty() {
            "unknown"
        } else {
            &card.push_state
        }
    ));
    s
}

/// The earlier diagnoses of `key`: what each said, what was answered and what came of it.
pub fn earlier(d: &Daemon, key: &str) -> String {
    let w = d.world().ok();
    let mut s = String::new();
    for r in d.store.diagnoses(Some(0)).unwrap_or_default() {
        if r.status == "running" || crate::diagproblem::key_of_row(&r).as_deref() != Some(key) {
            continue;
        }
        let a: Value = serde_json::from_str(&r.args).unwrap_or_default();
        if r.status == "none" {
            s.push_str(&format!("- #{}: ended with no verdict\n", r.id));
            continue;
        }
        s.push_str(&format!(
            "- #{} ({}): {}\n",
            r.id,
            r.status,
            a["summary"].as_str().unwrap_or("")
        ));
        if let Some(o) = a["answered"]["option"].as_str() {
            s.push_str(&format!("  answered: {o}\n"));
        }
        if let Some(why) = a["refuted"].as_str() {
            s.push_str(&format!("  its dismissal was wrong: {why}\n"));
        }
        for t in a["fixed"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
        {
            if let Some(t) = w.as_ref().and_then(|w| w.tasks.get(&TaskId(t))) {
                s.push_str(&format!(
                    "  fix #{} ({}): {}\n",
                    t.id.0,
                    mason_store::state_name(t.state),
                    t.title
                ));
            }
        }
    }
    if s.is_empty() {
        s
    } else {
        format!("\n# Earlier diagnoses of this problem, which did not clear it\n{s}")
    }
}
