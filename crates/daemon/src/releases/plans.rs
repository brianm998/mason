// SPDX-License-Identifier: GPL-3.0-or-later

//! Release plans (task 1700, decision 1848): the owner picks the tasks a build waits for, and
//! when the last of them has landed the plan starts the build or asks. The plans live in the
//! event log (`World::plans`); the rules (what to do next) are `ReleasePlan::next` in the core.
//!
//! `sync` is the one place that acts on a plan. It runs under one mutex, after every landing
//! (`after_landing`, called from jobs.rs next to the suites' own hook) and every few seconds
//! (`spawn`), which also covers a member that is cancelled, fails or is deferred. A start is
//! written as `ReleasePlanStarting` before it is made, under the mutex, so two looks cannot
//! start two builds. Cards are alerts keyed `release-plan:<id>`, raised as the release-failure
//! alerts are, and cleared when answered or when the plan is over.

use super::commands::{lock, project_of, world, Out, Refusal, StartReq};
use super::version::{config_in, Repo};
use crate::Daemon;
use mason_core::*;
use mason_engine::World;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const KIND: &str = "release";

/// Every change of a plan, and every look at one, takes this.
static PLANS: Mutex<()> = Mutex::new(());

pub fn alert_key(id: PlanId) -> String {
    format!("release-plan:{}", id.0)
}

fn state_of(w: &World) -> impl Fn(TaskId) -> Option<State> + '_ {
    move |t| w.tasks.get(&t).map(|x| x.state)
}

fn emit(d: &Arc<Daemon>, kind: EventKind) -> Result<(), Refusal> {
    d.emit(kind)
        .map(|_| ())
        .map_err(|e| Refusal::new(409, e.to_string()))
}

fn plan_of(w: &World, id: u64) -> Result<&ReleasePlan, Refusal> {
    w.plans
        .get(&PlanId(id))
        .ok_or_else(|| Refusal::new(404, format!("no plan {id}")))
}

fn tasks_of(v: &Value) -> Result<Vec<TaskId>, Refusal> {
    let mut out = vec![];
    for x in v["tasks"].as_array().into_iter().flatten() {
        let n = match x {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().trim_start_matches('#').parse().ok(),
            _ => None,
        };
        let n = n.ok_or_else(|| Refusal::new(400, format!("{x} is not a task number")))?;
        if !out.contains(&TaskId(n)) {
            out.push(TaskId(n));
        }
    }
    Ok(out)
}

/// The tasks must exist and belong to the project.
fn check_tasks(w: &World, pid: ProjectId, tasks: &[TaskId]) -> Result<(), Refusal> {
    for t in tasks {
        match w.tasks.get(t) {
            None => return Err(Refusal::new(404, format!("no task #{t}"))),
            Some(x) if x.project != pid => {
                return Err(Refusal::new(
                    400,
                    format!("task #{t} belongs to another project"),
                ))
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn train_of(d: &Arc<Daemon>, pid: ProjectId, train: Option<&str>) -> Result<String, Refusal> {
    let p = d
        .project(pid)
        .ok_or_else(|| Refusal::new(404, "no such project"))?;
    let cfg = config_in(&Repo::from(p)).map_err(Refusal::conflict)?;
    match train {
        Some(n) => cfg
            .train(n)
            .map(|t| t.name.clone())
            .ok_or_else(|| Refusal::new(404, format!("no train {n:?}"))),
        None if cfg.trains.len() == 1 => Ok(cfg.trains[0].name.clone()),
        None => Err(Refusal::new(
            400,
            format!(
                "the project has {} trains; name one ({})",
                cfg.trains.len(),
                cfg.trains
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

fn text(v: &Value, k: &str) -> Option<String> {
    v[k].as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// The JSON of one plan.
pub fn plan_json(w: &World, p: &ReleasePlan) -> Value {
    let st = state_of(w);
    let (landed, total) = p.progress(&st);
    let name = w.projects.get(&p.project).map_or("", |x| x.name.as_str());
    let members: Vec<Value> = p
        .members
        .iter()
        .map(|(t, dropped)| {
            json!({
                "task": t.0,
                "state": st(*t).map_or("gone", |s| mason_store::state_name(s)),
                "dropped": dropped,
            })
        })
        .collect();
    let (phase, outcome) = match &p.phase {
        PlanPhase::Open => ("open", ""),
        PlanPhase::Starting => ("starting", ""),
        PlanPhase::Closed(o) => ("closed", o.as_str()),
    };
    json!({
        "id": p.id.0,
        "project": name,
        "train": p.train,
        "version": p.version,
        "action": p.action.name(),
        "ci_override": p.ci_override,
        "members": members,
        "progress": {"landed": landed, "total": total},
        "phase": phase,
        "outcome": outcome,
        "build": p.build,
        "paused": p.paused,
        "card": p.card.as_ref().map(|c| json!({
            "kind": c.kind.name(), "task": c.task.map(|t| t.0),
            "question": c.question, "options": c.options(),
        })),
    })
}

/// `GET /releases/plans?project=&train=`: the plans of a project or train, newest first.
pub fn list(d: &Daemon, project: Option<&str>, train: Option<&str>) -> Out {
    let w = world(d)?;
    let pid = project.map(|p| project_of(d, p)).transpose()?;
    let mut rows: Vec<&ReleasePlan> = w
        .plans
        .values()
        .filter(|p| pid.is_none_or(|x| x == p.project) && train.is_none_or(|t| t == p.train))
        .collect();
    rows.sort_by_key(|p| std::cmp::Reverse(p.id));
    Ok(json!({"plans": rows.iter().map(|p| plan_json(&w, p)).collect::<Vec<_>>()}))
}

/// `GET /releases/plans/{id}`.
pub fn show(d: &Daemon, id: u64) -> Out {
    let w = world(d)?;
    Ok(plan_json(&w, plan_of(&w, id)?))
}

/// `POST /releases/plans` `{project, train?, tasks, version?, action?, ci_override?}`.
pub fn create(d: &Arc<Daemon>, v: &Value) -> Out {
    let _g = lock(&PLANS);
    let pid = project_of(d, text(v, "project").unwrap_or_default().as_str())?;
    let train = train_of(d, pid, text(v, "train").as_deref())?;
    let tasks = tasks_of(v)?;
    if tasks.is_empty() {
        return Err(Refusal::new(400, "a plan needs at least one task"));
    }
    let action = match text(v, "action").as_deref() {
        None => PlanAction::Ask,
        Some(a) => PlanAction::from_name(a)
            .ok_or_else(|| Refusal::new(400, "the action is `start` or `ask`"))?,
    };
    let w = world(d)?;
    check_tasks(&w, pid, &tasks)?;
    if let Some(p) = w
        .plans
        .values()
        .find(|p| p.project == pid && p.train == train && p.phase.is_open())
    {
        return Err(Refusal::new(
            409,
            format!("train {train} already has an open plan: {}", p.id),
        ));
    }
    let id = w.next_plan_id();
    emit(
        d,
        EventKind::ReleasePlanCreated {
            plan: id,
            project: pid,
            train,
            members: tasks,
            version: text(v, "version"),
            action,
            ci_override: text(v, "ci_override"),
        },
    )?;
    drop(_g);
    sync(d);
    show(d, id.0)
}

/// `POST /releases/plans/{id}/add` and `/drop` `{tasks}`.
pub fn change(d: &Arc<Daemon>, id: u64, v: &Value, add: bool) -> Out {
    let g = lock(&PLANS);
    let w = world(d)?;
    let p = plan_of(&w, id)?;
    if p.phase != PlanPhase::Open {
        return Err(Refusal::new(409, "the plan is starting or over"));
    }
    let tasks = tasks_of(v)?;
    if tasks.is_empty() {
        return Err(Refusal::new(400, "name at least one task"));
    }
    let (added, dropped) = if add {
        check_tasks(&w, p.project, &tasks)?;
        (tasks, vec![])
    } else {
        if let Some(t) = tasks.iter().find(|t| !p.members.contains_key(t)) {
            return Err(Refusal::new(404, format!("task #{t} is not in the plan")));
        }
        (vec![], tasks)
    };
    emit(
        d,
        EventKind::ReleasePlanMembersChanged {
            plan: p.id,
            added,
            dropped,
        },
    )?;
    drop(g);
    sync(d);
    show(d, id)
}

/// `POST /releases/plans/{id}/cancel`.
pub fn cancel(d: &Arc<Daemon>, id: u64) -> Out {
    let g = lock(&PLANS);
    let w = world(d)?;
    let p = plan_of(&w, id)?;
    match p.phase {
        PlanPhase::Open => {}
        PlanPhase::Starting => return Err(Refusal::new(409, "the plan is starting its build")),
        PlanPhase::Closed(_) => return Err(Refusal::new(409, "the plan is over")),
    }
    emit(
        d,
        EventKind::ReleasePlanCancelled {
            plan: p.id,
            reason: "cancelled by the owner".into(),
        },
    )?;
    drop(g);
    sync(d);
    show(d, id)
}

/// `POST /releases/plans/{id}/answer` `{answer}`: `drop`, `wait` or `build`.
pub fn answer(d: &Arc<Daemon>, id: u64, v: &Value) -> Out {
    let g = lock(&PLANS);
    let w = world(d)?;
    let p = plan_of(&w, id)?;
    let a = text(v, "answer").unwrap_or_default();
    if p.phase != PlanPhase::Open {
        return Err(Refusal::new(409, "the plan is starting or over"));
    }
    match (&p.card, a.as_str()) {
        (Some(c), "drop" | "wait" | "build") if c.options().contains(&a.as_str()) => {}
        (Some(c), _) => {
            return Err(Refusal::new(
                400,
                format!("answer {}", c.options().join(", ")),
            ))
        }
        (None, "build") => {}
        (None, _) => {
            return Err(Refusal::new(
                409,
                "the plan has no card; `build` starts the build now",
            ))
        }
    }
    emit(
        d,
        EventKind::ReleasePlanCardAnswered {
            plan: p.id,
            answer: a,
        },
    )?;
    drop(g);
    sync(d);
    show(d, id)
}

/// Look at every plan and do what its rules say; keep the cards true.
pub fn sync(d: &Arc<Daemon>) {
    let _g = lock(&PLANS);
    let Ok(w) = d.world() else {
        return;
    };
    let st = state_of(&w);
    for p in w.plans.values() {
        if p.phase == PlanPhase::Starting && !lock(&d.release_cmds.starting).contains(&p.id.0) {
            let card = PlanCard {
                kind: CardKind::Refused,
                task: None,
                question: format!(
                    "Release plan {}: a restart cut off the start of the build. Look at \
                     `mason release list`; build again?",
                    p.id
                ),
            };
            let _ = d.emit(EventKind::ReleasePlanCardRaised { plan: p.id, card });
            continue;
        }
        match p.next(&st) {
            PlanStep::Wait => {}
            PlanStep::Raise(card) => {
                let _ = d.emit(EventKind::ReleasePlanCardRaised { plan: p.id, card });
            }
            PlanStep::Cancel(reason) => {
                let _ = d.emit(EventKind::ReleasePlanCancelled { plan: p.id, reason });
            }
            PlanStep::Start => start(d, &w, p),
        }
    }
    // The alerts say what is true now.
    if let Ok(w) = d.world() {
        for p in w.plans.values() {
            match (&p.card, p.phase.is_open()) {
                (Some(c), true) => d.landing().raise(
                    p.project,
                    &alert_key(p.id),
                    KIND,
                    &format!(
                        "{} Answer with `mason release plan answer {} {}`.",
                        c.question,
                        p.id,
                        c.options().join("|")
                    ),
                ),
                _ => d.landing().clear(p.project, &alert_key(p.id)),
            }
        }
    }
}

/// Write `Starting`, then make the start on a thread.
fn start(d: &Arc<Daemon>, w: &World, p: &ReleasePlan) {
    if d.emit(EventKind::ReleasePlanStarting { plan: p.id })
        .is_err()
    {
        return;
    }
    lock(&d.release_cmds.starting).insert(p.id.0);
    let req = StartReq {
        project: w
            .projects
            .get(&p.project)
            .map(|x| x.name.clone())
            .unwrap_or_default(),
        train: Some(p.train.clone()),
        version: p.version.clone(),
        ci_override: p.ci_override.clone(),
        trigger: Some("plan".into()),
        ..Default::default()
    };
    let (d2, id) = (d.clone(), p.id);
    let spawned = std::thread::Builder::new()
        .name("release-plan-start".into())
        .spawn(move || {
            let out = super::commands::start(&d2, &req);
            let kind = match out {
                Ok(v) => EventKind::ReleasePlanBuildStarted {
                    plan: id,
                    build: v["build"].as_u64().unwrap_or(0),
                },
                Err(r) => EventKind::ReleasePlanCardRaised {
                    plan: id,
                    card: PlanCard {
                        kind: CardKind::Refused,
                        task: None,
                        question: format!(
                            "Release plan {id}: the build was refused: {}. Wait, or build again?",
                            r.reason
                        ),
                    },
                },
            };
            if let Err(e) = d2.emit(kind) {
                tracing::warn!(plan = id.0, error = %e, "a plan's start could not be recorded");
            }
            lock(&d2.release_cmds.starting).remove(&id.0);
            // The card (or the end) shows now, not at the next look.
            sync(&d2);
        });
    if spawned.is_err() {
        lock(&d.release_cmds.starting).remove(&p.id.0);
    }
}

/// A task landed: look at the plans now. Called next to `suites::after_landing`, on a thread,
/// so the landing does not wait for it.
pub fn after_landing(d: &Arc<Daemon>) {
    let d = d.clone();
    let _ = std::thread::Builder::new()
        .name("release-plan-landed".into())
        .spawn(move || sync(&d));
}

/// Keep the plans true: look every few seconds.
pub fn spawn(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "release-plans", move |weak| {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        sync(&d);
        true
    });
}
