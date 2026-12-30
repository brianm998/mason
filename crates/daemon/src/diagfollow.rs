// SPDX-License-Identifier: GPL-3.0-or-later

//! What follows a red base's diagnosis (task 4322, decision 4195): a recommended dismissal is
//! proved on the tip before it closes anything ([`check_dismissal`]), and an incident whose fix
//! gets nowhere gets one session at the strong tier ([`escalate_at`]), whose failure or question
//! is the owner's ([`alerts`]).

use crate::daemon::{now_ms, Daemon};
use crate::diagproblem::{self, lock, Route};
use crate::incident::{self, Incident, Status};
use mason_core::{Effect, EventKind, Priority, State, StepOutcome, TaskId, TrustSource};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// How long an incident is open, and its current fix filed, before a fix that has not reached
/// landing counts as stuck.
pub const NO_PROGRESS_MS: u64 = 2 * 3_600_000;

/// The diagnoses whose dismissal is being proved now, by (data directory, id).
static CHECKING: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

/// What running the failing names on the tip said.
enum Tip {
    Green {
        checked: Vec<Incident>,
        names: Vec<String>,
        sha: String,
    },
    Red {
        names: Vec<String>,
        sha: String,
    },
    Unknown(String),
}

/// Run the failing names of the project's unclosed incidents at the tip.
fn run_tip(d: &Arc<Daemon>, project: &str) -> Tip {
    let unknown = |why: &str| Tip::Unknown(why.to_string());
    let Some(pid) = d.project_id_by_name(project) else {
        return unknown("no such project");
    };
    let Some(p) = d.project(pid).cloned() else {
        return unknown("no such project");
    };
    let open = incident::open_of(d, project);
    if open.is_empty() || open.iter().any(|i| i.names.is_empty()) {
        return unknown("there are no failing names to run on the tip");
    }
    let rev = format!("{}^{{commit}}", p.base_ref());
    let Ok(sha) = mason_landing::git::rev_parse(&p.path, &rev) else {
        return unknown("the tip cannot be read");
    };
    let sha = sha.trim().to_string();
    let (mut names, mut red) = (vec![], vec![]);
    for i in &open {
        let Some(failing) = incident::run_on_tip(d, pid, &i.suite, &i.names, &sha) else {
            return unknown("the failing names could not be run on the tip");
        };
        red.extend(failing);
        names.extend(i.names.clone());
    }
    if red.is_empty() {
        Tip::Green {
            checked: open,
            names,
            sha,
        }
    } else {
        Tip::Red { names: red, sha }
    }
}

/// The card of diagnosis `id` recommends `option`, a dismissal. Run the failing names on the tip
/// on a thread of its own: all green closes the incidents and the card; any red says the
/// diagnosis is wrong and starts one more.
pub(crate) fn check_dismissal(d: &Arc<Daemon>, id: u64, option: Value) {
    let me = (d.cfg.data_dir.display().to_string(), id);
    {
        let mut checking = lock(&CHECKING);
        if checking.contains(&me) {
            return;
        }
        checking.push(me.clone());
    }
    // Dropped however the thread ends, so the card is looked at again after a panic.
    let mut work = Some((Checking(me), option));
    // One pass: `spawn_loop` catches a panic and keeps the thread tracked for shutdown.
    crate::bg::spawn_loop(d, format!("dismiss-check-{id}"), move |owner| {
        let (Some(d), Some((guard, option))) = (owner.upgrade(), work.take()) else {
            return false;
        };
        let again = finish_dismissal(&d, id, &option);
        drop(guard);
        if let Some(key) = again {
            if let Err(e) = diagproblem::start(&d, &key, false) {
                tracing::info!(key, "no further diagnosis: {}", e.why);
            }
        }
        d.poke();
        false
    });
}

struct Checking((String, u64));

impl Drop for Checking {
    fn drop(&mut self) {
        lock(&CHECKING).retain(|c| *c != self.0);
    }
}

/// Prove the dismissal and write what came of it. Returns the key another diagnosis is due for.
fn finish_dismissal(d: &Arc<Daemon>, id: u64, option: &Value) -> Option<String> {
    let pending = || {
        d.store
            .diagnoses(Some(0))
            .unwrap_or_default()
            .into_iter()
            .find(|r| r.id == id && r.status == "pending")
    };
    let row = pending()?;
    let key = diagproblem::key_of_row(&row)?;
    let project = diagproblem::project_of(&key)?;
    let tip = run_tip(d, &project);
    let _apply = lock(&diagproblem::APPLY);
    // The owner may have answered while the tests ran.
    let row = pending()?;
    let mut a: Value = serde_json::from_str(&row.args).unwrap_or_default();
    let label = option["label"].as_str().unwrap_or("").to_string();
    let short = crate::basecheck::short;
    let wrong_before = d
        .store
        .diagnoses(Some(0))
        .unwrap_or_default()
        .iter()
        .any(|r| diagproblem::key_of_row(r).as_deref() == Some(&key) && diagproblem::refuted(r));
    let said = match tip {
        Tip::Green {
            checked,
            names,
            sha,
        } => {
            // Leave the card pending for a fresh run if the evidence has changed.
            if !incident::close_green(d, &project, &checked, &sha) {
                return None;
            }
            let said = format!("{} passed at {}", names.join(", "), short(&sha));
            a["auto"] = json!({"applied": true});
            a["answered"] = json!({"by": "mason", "option": label, "at": now_ms()});
            a["reason"] = json!(said);
            format!("dismissed: {said}")
        }
        Tip::Red { names, sha } if !wrong_before => {
            let said = format!("{} still fail at {}", names.join(", "), short(&sha));
            a["auto"] = json!({"refuted": said});
            a["refuted"] = json!(said);
            format!("the dismissal was wrong: {said}")
        }
        Tip::Red { names, sha } => {
            let why = format!(
                "a second dismissal of a red that stands: {} fail at {}",
                names.join(", "),
                short(&sha)
            );
            a["auto"] = json!({"left": why});
            let _ = d.store.set_diagnosis_args(id, &a.to_string());
            return None;
        }
        Tip::Unknown(why) => {
            a["auto"] = json!({"left": why});
            let _ = d.store.set_diagnosis_args(id, &a.to_string());
            return None;
        }
    };
    let again = a["refuted"].is_string().then(|| key.clone());
    let _ = d.store.set_diagnosis_args(id, &a.to_string());
    let _ = d.store.set_diagnosis_status(id, "dismissed", now_ms());
    diagproblem::log(d, "problem_answered", &project, "daemon", &key, &said);
    // Only a project with automatic sessions starts one.
    again.filter(|_| {
        d.project_id_by_name(&project)
            .and_then(|i| d.project(i))
            .is_some_and(|p| p.diagnose)
    })
}

// ---- no progress ------------------------------------------------------------------------------

/// The strong session of incident `id` of `project`: the task it is.
fn session_of(rows: &[mason_store::DiagnosisRow], project: &str, id: u64) -> Option<u64> {
    rows.iter()
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok())
        .find(|a| a["project"].as_str() == Some(project) && a["incident"].as_u64() == Some(id))
        .and_then(|a| a["fixed"][0].as_u64())
}

/// Whether incident `i` has been open, and its current fix filed, long enough with that fix not
/// having reached landing. A fix in its test step that has not failed there is being proved. A fix
/// the owner holds back (proposed, deferred, canceled) is the owner's.
fn stuck(d: &Daemon, i: &Incident, now: u64) -> bool {
    if i.state != Status::Open {
        return false;
    }
    let w = d.world().ok();
    let fix = w
        .as_ref()
        .zip(i.fix)
        .and_then(|(w, n)| Some((w, w.tasks.get(&TaskId(n))?)));
    let since = fix.map_or(i.opened_ms, |(_, t)| i.opened_ms.max(t.enqueued_at.0));
    if now.saturating_sub(since) < NO_PROGRESS_MS {
        return false;
    }
    let Some((w, t)) = fix else { return true };
    match t.state {
        State::Testing => w.step_runs.values().any(|r| {
            r.task == t.id
                && r.step == State::Testing
                && matches!(r.outcome, Some(StepOutcome::SentBack | StepOutcome::Failed))
        }),
        State::Landing | State::Landed | State::Proposed | State::Deferred | State::Canceled => {
            false
        }
        _ => true,
    }
}

/// The body of the strong session's task: all there is of the red.
fn evidence(d: &Arc<Daemon>, project: &str, key: &str, i: &Incident) -> (String, Option<String>) {
    let w = d.world().ok();
    let old = i
        .fix
        .and_then(|n| w.as_ref().and_then(|w| w.tasks.get(&TaskId(n))));
    let mut s = "The base branch is red and its fix has not reached landing after 2 hours. Find \
                 the cause and fix it."
        .to_string();
    s.push_str(&format!("\n\n{}\n", diagproblem::NO_WEAKENING));
    s.push_str("\n# The red\n");
    for n in &i.names {
        s.push_str(&format!("- `{n}`\n"));
    }
    for e in &i.errors {
        s.push_str(&format!("error: {e}\n"));
    }
    s.push_str(&format!(
        "first bad commit: {}\nlast seen red at: {}\n",
        i.first_bad, i.last_bad
    ));
    if let Some(t) = old {
        s.push_str(&format!(
            "\n# The attempt so far: #{} ({})\n{}\n\n{}\n",
            t.id.0,
            mason_store::state_name(t.state),
            t.title,
            crate::jobs::tail(&t.body, 200)
        ));
    }
    let mut keys: Vec<String> = d
        .store
        .diagnoses(Some(0))
        .unwrap_or_default()
        .iter()
        .filter_map(diagproblem::key_of_row)
        .filter(|k| {
            diagproblem::project_of(k).as_deref() == Some(project) && diagproblem::is_red_base(d, k)
        })
        .collect();
    keys.sort();
    keys.dedup();
    for k in keys {
        s.push_str(&crate::basecause::earlier(d, &k));
    }
    if let Some(pid) = d.project_id_by_name(project) {
        s.push('\n');
        s.push_str(&crate::diagcause::with_source(d, pid, |src| {
            diagproblem::gather(d, key, src)
        }));
    }
    let mark = old
        .and_then(|t| crate::redfix::signature_of(&t.body))
        .map(crate::redfix::mark_line);
    (s, mark)
}

/// Start the strong session of incident `i`: one urgent task, its develop step at the strong tier,
/// at once. A diagnosis row records it, so it counts in the day's budget and is the only one.
fn start_session(d: &Arc<Daemon>, project: &str, i: &Incident, now: u64) -> Result<u64, String> {
    let pid = d.project_id_by_name(project).ok_or("no such project")?;
    let key = format!("base:{project}:incident-{}", i.id);
    let (mut body, mark) = evidence(d, project, &key, i);
    if let Some(m) = mark {
        body = format!("{}\n\n{m}\n", body.trim_end());
    }
    let entry = d.project(pid).and_then(|p| {
        let (_, eff) = crate::jobs::session_agent_for(d, p);
        diagproblem::route_entry(&eff.mapping, Route::Strong)
    });
    let what = i
        .names
        .first()
        .or_else(|| i.errors.first())
        .map_or("the base", String::as_str);
    let title: String = format!("Red for 2 hours: {what}")
        .chars()
        .take(120)
        .collect();
    // Gathering CI evidence may take a while. Recheck the incident and share the
    // daily budget lock with ordinary diagnosis starts through recording this one.
    let _gate = lock(&diagproblem::GATE);
    let rows = d.store.diagnoses(Some(0)).map_err(|e| e.to_string())?;
    if session_of(&rows, project, i.id).is_some()
        || diagproblem::spent_today(&rows, project, now) >= diagproblem::limits(d).0
        || !incident::open_of(d, project).contains(i)
        || !stuck(d, i, now)
    {
        return Err("incident or available budget changed".into());
    }
    let task = d.with_admission_held(|| {
        let appended = d
            .emit(EventKind::TaskFiled {
                project: pid,
                title,
                body,
                priority: Priority::Urgent,
                // The text holds CI logs.
                trust: TrustSource::OwnerAgent,
                explored: true,
                proposed: false,
                blockers: vec![],
                not_before: None,
            })
            .map_err(|e| e.to_string())?;
        let task = appended
            .effects
            .iter()
            .find_map(|e| match e {
                Effect::TaskCreated { task } => Some(*task),
                _ => None,
            })
            .ok_or("the task was not created")?;
        crate::selfguard::note_weekly_exempt(
            d,
            project,
            task.0,
            crate::selfguard::Exempt::Session,
            now_ms(),
        );
        if let Some(e) = &entry {
            diagproblem::set_develop_entry(d, task, e);
        }
        if let Err(why) = d.admit_now(task) {
            tracing::warn!("#{} waits in the queue: {why}", task.0);
        }
        Ok::<TaskId, String>(task)
    })?;
    incident::take_over(d, project, i.id, task.0);
    let label = "Strong session";
    let args = json!({
        "kind": "problem", "key": key, "project": project, "owner": false,
        "red_base": true, "incident": i.id, "fixed": [task.0],
        "summary": format!("no progress: #{} is a session at the strong tier", task.0),
        "options": [{"label": label, "recommended": true, "action": "file_task"}],
        "answered": {"by": "mason", "option": label, "at": now},
    });
    d.store
        .add_diagnosis(0, "problem", &args.to_string(), "applied", now, now)
        .map_err(|e| e.to_string())?;
    diagproblem::log(
        d,
        "problem_answered",
        project,
        "daemon",
        &key,
        &format!("no progress: started #{} at the strong tier", task.0),
    );
    Ok(task.0)
}

/// At time `now`, give every stuck incident its one strong session, while the project's day
/// budget of problem sessions lasts.
pub fn escalate_at(d: &Arc<Daemon>, now: u64) {
    if !diagproblem::switched_on(d) {
        return;
    }
    let (cap, _) = diagproblem::limits(d);
    let names: Vec<String> = d
        .projects()
        .values()
        .filter(|p| p.diagnose)
        .map(|p| p.id.clone())
        .collect();
    for project in names {
        if diagproblem::account_held(d, &project) {
            continue;
        }
        for i in incident::open_of(d, &project) {
            let rows = d.store.diagnoses(Some(0)).unwrap_or_default();
            if session_of(&rows, &project, i.id).is_some()
                || !stuck(d, &i, now)
                || diagproblem::spent_today(&rows, &project, now) >= cap
            {
                continue;
            }
            if let Err(why) = start_session(d, &project, &i, now) {
                tracing::warn!(project, incident = i.id, "no strong session: {why}");
            }
        }
    }
}

/// One alert for each open incident whose strong session failed or asks.
pub(crate) fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let Ok(w) = d.world() else { return vec![] };
    let rows = d.store.diagnoses(Some(0)).unwrap_or_default();
    let mut out = vec![];
    for p in d.projects().values() {
        for i in incident::open_of(d, &p.id) {
            let Some(t) = session_of(&rows, &p.id, i.id).and_then(|n| w.tasks.get(&TaskId(n)))
            else {
                continue;
            };
            let what = match t.state {
                State::Failed => "failed",
                State::NeedsAttention => "asks you",
                _ => continue,
            };
            out.push((
                format!("incident-stuck:{}:{}", p.id, i.id),
                "needs_you".to_string(),
                format!(
                    "{}: {}. The strong session #{} {what}.",
                    p.id,
                    i.line(&p.base, now_ms()),
                    t.id.0
                ),
            ));
        }
    }
    out
}
