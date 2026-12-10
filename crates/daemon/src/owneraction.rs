// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner-action tasks (#1694): a checklist of things only a person can do, such as adding a
//! secret. No agent is ever given one (the engine keeps it `Waiting(On(OWNER_ACTION_WAIT))`).
//! A periodic re-check lists the secret and variable *names* (never values) through
//! `[services.secrets]`, and closes the task once every item is present. A token that may not
//! list names (401, 403) leaves an item "can't verify", and the owner ticks it by hand.

use crate::config::SecretsCfg;
use crate::daemon::Daemon;
use mason_adapter_api::http::Curl;
use mason_adapter_api::service::ErrorKind;
use mason_adapters::github::{ActionNames, GitHub, TokenRef};
use mason_core::owner_action::{ActionItem, ActionScope};
use mason_core::*;
use mason_engine::World;
use mason_releases::config::{Secret, SecretScope};
use mason_releases::secrets::{self, Need, Presence, Status};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// The keys an item may carry. Anything else (`value` above all) is refused.
const KEYS: [&str; 5] = ["name", "scope", "how", "encode", "verify"];

/// The checklist of a filing: a JSON array of `{name, scope, how, encode, verify}`.
pub fn parse_checklist(v: &Value) -> Result<Vec<ActionItem>, String> {
    let list = v
        .as_array()
        .filter(|l| !l.is_empty())
        .ok_or("an owner-action checklist is a non-empty list of items")?;
    let mut out: Vec<ActionItem> = vec![];
    for (n, x) in list.iter().enumerate() {
        let o = x
            .as_object()
            .ok_or_else(|| format!("item {}: not an object", n + 1))?;
        if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return Err(format!(
                "item {}: `{k}` is not allowed (an item names a secret, it never carries its value)",
                n + 1
            ));
        }
        let text = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").trim();
        let name = text("name");
        let how = text("how");
        if name.is_empty() || how.is_empty() {
            return Err(format!("item {}: `name` and `how` are required", n + 1));
        }
        let scope = ActionScope::parse(text("scope")).ok_or_else(|| {
            format!(
                "item {}: `scope` is `repo`, `var` or `env:<name>`, not {:?}",
                n + 1,
                text("scope")
            )
        })?;
        if out.iter().any(|i| i.name == name && i.scope == scope) {
            return Err(format!("item {}: {name} is listed twice", n + 1));
        }
        out.push(ActionItem {
            name: name.to_string(),
            scope,
            how: how.to_string(),
            encode: text("encode").to_string(),
            verify: text("verify").to_string(),
        });
    }
    Ok(out)
}

fn rscope(s: &ActionScope) -> SecretScope {
    match s {
        ActionScope::Repo => SecretScope::Repo,
        ActionScope::Var => SecretScope::Var,
        ActionScope::Env(e) => SecretScope::Env(e.clone()),
    }
}

/// An open owner-action task: queued, with a checklist.
fn open_tasks(w: &World, pid: ProjectId) -> impl Iterator<Item = (TaskId, &Vec<ActionItem>)> {
    w.owner_actions
        .iter()
        .filter(move |(id, _)| {
            w.tasks
                .get(id)
                .is_some_and(|t| t.project == pid && t.state == State::Queued)
        })
        .map(|(id, c)| (*id, c))
}

fn needs_of(w: &World, task: TaskId, items: &[ActionItem]) -> Vec<Need> {
    let ticks = w.owner_ticks.get(&task);
    items
        .iter()
        .map(|i| Need {
            name: i.name.clone(),
            scope: rscope(&i.scope),
            ticked: ticks.is_some_and(|t| t.contains(&i.name)),
        })
        .collect()
}

pub fn github_of(c: &SecretsCfg) -> Result<GitHub, String> {
    Ok(GitHub::new(
        Arc::new(Curl::default()),
        &c.api,
        &c.repo,
        TokenRef::parse(&c.token)?,
    ))
}

/// What listing one scope's names gives. Names only: the adapter reads the `name` field.
pub fn list(gh: &GitHub, scope: &SecretScope) -> Presence {
    let r = match scope {
        SecretScope::Repo => gh.action_names(ActionNames::Secrets),
        SecretScope::Var => gh.action_names(ActionNames::Variables),
        SecretScope::Env(e) => gh.action_names(ActionNames::EnvSecrets(e)),
    };
    match r {
        Ok(names) => Presence::Read(names),
        Err(e) => match e.kind {
            ErrorKind::Auth => Presence::Denied,
            // An environment that does not exist has none of the names.
            ErrorKind::NotFound if matches!(scope, SecretScope::Env(_)) => Presence::Read(vec![]),
            _ => Presence::Failed(e.to_string()),
        },
    }
}

/// The presence of every scope in `scopes` (each listed once). Without a `[services.secrets]`
/// nothing can be listed.
fn presence(d: &Daemon, pid: ProjectId, scopes: &[SecretScope]) -> Vec<(SecretScope, Presence)> {
    let gh = d
        .project(pid)
        .and_then(|p| p.services.secrets.as_ref())
        .map(github_of);
    let mut out: Vec<(SecretScope, Presence)> = vec![];
    for s in scopes {
        if out.iter().any(|(o, _)| o == s) {
            continue;
        }
        let p = match &gh {
            Some(Ok(g)) => list(g, s),
            Some(Err(e)) => Presence::Failed(e.clone()),
            None => Presence::Failed("no `[services.secrets]` token in the registration".into()),
        };
        out.push((s.clone(), p));
    }
    out
}

fn scopes_of(needs: &[Need]) -> Vec<SecretScope> {
    needs.iter().map(|n| n.scope.clone()).collect()
}

/// One re-check of a project's open owner-action tasks: every task whose items are all
/// present (or unverifiable and ticked) is closed. Returns the tasks it closed.
pub fn recheck_project(d: &Arc<Daemon>, pid: ProjectId) -> Vec<TaskId> {
    let Ok(w) = d.world() else { return vec![] };
    let open: Vec<(TaskId, Vec<Need>)> = open_tasks(&w, pid)
        .map(|(id, items)| (id, needs_of(&w, id, items)))
        .collect();
    if open.is_empty() {
        return vec![];
    }
    let scopes: Vec<SecretScope> = open.iter().flat_map(|(_, n)| scopes_of(n)).collect();
    let seen = presence(d, pid, &scopes);
    let mut closed = vec![];
    for (id, needs) in open {
        if secrets::evaluate(&needs, &seen).complete
            && d.emit(EventKind::ClosedNoChange {
                task: id,
                reason: "every item of the checklist is present or ticked".into(),
            })
            .is_ok()
        {
            closed.push(id);
        }
    }
    closed
}

/// [`recheck_project`] for every project.
pub fn recheck_all(d: &Arc<Daemon>) -> Vec<TaskId> {
    let mut closed = vec![];
    for pid in d.projects().keys() {
        closed.extend(recheck_project(d, *pid));
    }
    closed
}

/// File an owner-action task. The caller has checked that the owner asks.
pub fn file(
    d: &Arc<Daemon>,
    pid: ProjectId,
    title: &str,
    checklist: Vec<ActionItem>,
    blockers: Vec<TaskId>,
) -> Result<TaskId, String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("an owner-action task needs a title".into());
    }
    let a = d
        .emit(EventKind::OwnerActionFiled {
            project: pid,
            title: title.to_string(),
            checklist,
            blockers,
        })
        .map_err(|e| e.to_string())?;
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .ok_or_else(|| "the task was not created".into())
}

/// The owner ticks an item by hand. Allowed only for an item the token cannot verify: one it
/// can read and finds missing is not done, whatever is ticked. The task is re-checked at once,
/// so ticking the last item closes it.
pub fn tick(d: &Arc<Daemon>, task: TaskId, item: &str) -> Result<(), String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w
        .tasks
        .get(&task)
        .filter(|_| w.owner_actions.contains_key(&task))
        .ok_or_else(|| format!("task #{} is not an owner-action task", task.0))?;
    if t.state != State::Queued {
        return Err(format!("task #{} is already closed", task.0));
    }
    let items = &w.owner_actions[&task];
    let hits: Vec<&ActionItem> = items.iter().filter(|i| i.name == item).collect();
    if hits.is_empty() {
        return Err(format!("task #{} has no item {item:?}", task.0));
    }
    let seen = presence(
        d,
        t.project,
        &hits.iter().map(|i| rscope(&i.scope)).collect::<Vec<_>>(),
    );
    for i in &hits {
        if matches!(
            secrets::status(&i.name, &rscope(&i.scope), &seen),
            Status::Missing
        ) {
            return Err(format!(
                "{item} is missing and the token can read the names: add it, it is checked again on its own"
            ));
        }
    }
    let pid = t.project;
    d.emit(EventKind::OwnerActionTicked {
        task,
        item: item.to_string(),
    })
    .map_err(|e| e.to_string())?;
    recheck_project(d, pid);
    Ok(())
}

/// The gate the runner calls (#1695) before it needs `names` of `pid`: `Ok` when no open
/// owner-action task still waits for one of them, else the first missing name and its task.
pub fn gate(d: &Arc<Daemon>, pid: ProjectId, names: &[String]) -> Result<(), secrets::Missing> {
    let Ok(w) = d.world() else { return Ok(()) };
    for (id, items) in open_tasks(&w, pid) {
        if !items.iter().any(|i| names.contains(&i.name)) {
            continue;
        }
        let needs = needs_of(&w, id, items);
        let seen = presence(d, pid, &scopes_of(&needs));
        let wanted: Vec<Need> = needs
            .into_iter()
            .filter(|n| names.contains(&n.name))
            .collect();
        secrets::gate(&wanted, &seen, id.0)?;
    }
    Ok(())
}

/// The checklist of a task for clients: each item and whether the owner ticked it.
pub fn view(w: &World, task: TaskId, items: &[ActionItem]) -> Value {
    let ticks = w.owner_ticks.get(&task);
    json!(items
        .iter()
        .map(|i| json!({
            "name": i.name,
            "scope": i.scope.text(),
            "how": i.how,
            "encode": i.encode,
            "verify": i.verify,
            "ticked": ticks.is_some_and(|t| t.contains(&i.name)),
        }))
        .collect::<Vec<_>>())
}

/// One item of an owner-action task with its live status, for the help chat (task 2250).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemStatus {
    pub item: ActionItem,
    /// `present`, `missing` or `cant_verify`.
    pub status: &'static str,
    /// Why it cannot be verified; empty otherwise.
    pub detail: String,
    pub ticked: bool,
}

/// Every item of an owner-action task with its status as the token sees it now (names only:
/// the listing never reads a value). Empty for a task that is not an owner-action task.
pub fn item_statuses(d: &Daemon, w: &World, task: TaskId) -> Vec<ItemStatus> {
    let (Some(t), Some(items)) = (w.tasks.get(&task), w.owner_actions.get(&task)) else {
        return vec![];
    };
    let ticks = w.owner_ticks.get(&task);
    let scopes: Vec<SecretScope> = items.iter().map(|i| rscope(&i.scope)).collect();
    let seen = presence(d, t.project, &scopes);
    items
        .iter()
        .map(|i| {
            let (status, detail) = live_status(i, &seen);
            ItemStatus {
                item: i.clone(),
                status,
                detail,
                ticked: ticks.is_some_and(|t| t.contains(&i.name)),
            }
        })
        .collect()
}

/// The status of one item from what was listed, as `status_json` words it.
fn live_status(i: &ActionItem, seen: &[(SecretScope, Presence)]) -> (&'static str, String) {
    let scope = rscope(&i.scope);
    status_json(&secrets::status(&i.name, &scope, seen))
}

fn status_json(s: &Status) -> (&'static str, String) {
    match s {
        Status::Present => ("present", String::new()),
        Status::Missing => ("missing", String::new()),
        Status::CantVerify(t) => ("cant_verify", t.clone()),
    }
}

/// `mason release secrets <project>`: per train, which of its secrets (`secrets` of
/// `.mason/release.toml` at the base) are present, missing or cannot be told.
pub fn survey(d: &Arc<Daemon>, pid: ProjectId) -> Result<Value, String> {
    let p = d.project(pid).ok_or("no such project")?;
    let spec = format!("{}:.mason/release.toml", p.base_ref());
    let text = mason_landing::git::run(&p.path, &["show", &spec])
        .map_err(|_| "the base has no .mason/release.toml".to_string())?;
    let cfg = mason_releases::parse(&text).map_err(|ps| {
        ps.iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    let w = d.world().map_err(|e| e.to_string())?;
    let ticked: Vec<(TaskId, String)> = open_tasks(&w, pid)
        .flat_map(|(id, _)| {
            w.owner_ticks
                .get(&id)
                .into_iter()
                .flatten()
                .map(move |n| (id, n.clone()))
        })
        .collect();
    let scopes: Vec<SecretScope> = cfg
        .trains
        .iter()
        .flat_map(|t| t.secrets.iter().map(|s: &Secret| s.scope.clone()))
        .collect();
    let seen = presence(d, pid, &scopes);
    let tasks: Vec<Value> = open_tasks(&w, pid).map(|(id, _)| json!(id.0)).collect();
    let mut trains = vec![];
    for t in &cfg.trains {
        let needs: Vec<Need> = t
            .secrets
            .iter()
            .map(|s| Need {
                name: s.name.clone(),
                scope: s.scope.clone(),
                ticked: ticked.iter().any(|(_, n)| *n == s.name),
            })
            .collect();
        let v = secrets::evaluate(&needs, &seen);
        let rows: Vec<Value> = v
            .rows
            .iter()
            .map(|r| {
                let (st, why) = status_json(&r.status);
                json!({
                    "name": r.name,
                    "scope": match &r.scope {
                        SecretScope::Repo => "repo".to_string(),
                        SecretScope::Var => "var".to_string(),
                        SecretScope::Env(e) => format!("env:{e}"),
                    },
                    "status": st,
                    "detail": why,
                    "ticked": r.ticked,
                })
            })
            .collect();
        trains.push(json!({"train": t.name, "open": v.open, "secrets": rows}));
    }
    Ok(json!({"project": p.id, "trains": trains, "owner_action_tasks": tasks}))
}

/// The re-check loop. A project with `[services.secrets]` is looked at every `recheck_s`; one
/// without it every minute (no request is made, so only ticks can close its tasks).
pub fn spawn(d: &Arc<Daemon>) {
    let mut due: std::collections::HashMap<ProjectId, u64> = Default::default();
    crate::bg::spawn_loop(d, "owner-actions", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        let now = crate::daemon::now_ms();
        for (pid, p) in &d.projects() {
            if due.get(pid).is_some_and(|at| now < *at) {
                continue;
            }
            let every = p.services.secrets.as_ref().map_or(60, |c| c.recheck_s);
            due.insert(*pid, now.saturating_add(every.saturating_mul(1000)));
            recheck_project(&d, *pid);
        }
        drop(d);
        crate::bg::sleep(Duration::from_secs(1));
        true
    });
}
