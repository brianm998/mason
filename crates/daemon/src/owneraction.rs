// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner-action tasks (#1694): a checklist of things only a person can do, such as adding a
//! secret. No agent is ever given one (the engine keeps it `Waiting(On(OWNER_ACTION_WAIT))`).
//! A periodic re-check lists the secret and variable *names* (never values) through
//! `[services.secrets]`, and closes the task once every item is present. A token that may not
//! list names (401, 403) leaves an item "can't verify", and the owner ticks it by hand.

use crate::config::SecretsCfg;
use crate::daemon::Daemon;
use crate::releases::version::Repo;
use mason_adapter_api::http::Curl;
use mason_adapter_api::service::ErrorKind;
use mason_adapters::github::{ActionNames, GitHub, TokenRef};
use mason_core::owner_action::{ActionBlock, ActionItem, ActionScope, EditAction};
use mason_core::*;
use mason_engine::World;
use mason_releases::config::{Secret, SecretScope};
use mason_releases::secrets::{self, Need, Presence, Status};
use mason_releases::Train;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the last listing of each project's scopes gave (names only): the task views read it,
/// so building one never calls GitHub.
pub type PresenceCache = Mutex<HashMap<ProjectId, Vec<(SecretScope, Presence)>>>;

/// The keys an item may carry. Anything else (`value` above all) is refused.
const KEYS: [&str; 6] = ["name", "scope", "how", "encode", "verify", "blocks"];

/// The typed blocks of an item (#2327), checked by the one validator the tool contract uses
/// ([`mason_adapter_api::card::check_blocks`]); an error names `who` and the block's number.
pub fn parse_blocks(v: &Value, who: &str) -> Result<Vec<ActionBlock>, String> {
    let mut p = vec![];
    mason_adapter_api::card::check_blocks(v, who, &mut p);
    if !p.is_empty() {
        return Err(p.join("; "));
    }
    let list = v.as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(list
        .iter()
        .filter_map(|b| {
            let g = |k: &str| {
                b.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            Some(match g("kind").as_str() {
                "text" => ActionBlock::Text { text: g("text") },
                "command" => ActionBlock::Command {
                    run: g("run"),
                    host: g("host"),
                    dir: g("dir"),
                },
                "edit" => ActionBlock::Edit {
                    file: g("file"),
                    content: b.get("content")?.as_str()?.trim_end().to_string(),
                    action: EditAction::parse(&g("action"))?,
                },
                "content" => ActionBlock::Content {
                    label: g("label"),
                    text: g("text"),
                },
                _ => return None,
            })
        })
        .collect())
}

/// The checklist of a filing: a JSON array of `{name, scope, how, encode, verify, blocks}`;
/// an item needs `how` or `blocks`.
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
        let blocks = match o.get("blocks") {
            None | Some(Value::Null) => vec![],
            Some(b) => parse_blocks(b, &format!("item {}", n + 1))?,
        };
        if name.is_empty() || (how.is_empty() && blocks.is_empty()) {
            return Err(format!(
                "item {}: `name` and `how` or `blocks` are required",
                n + 1
            ));
        }
        let scope = ActionScope::parse(text("scope")).ok_or_else(|| {
            format!(
                "item {}: `scope` is `repo`, `var`, `env:<name>` or `manual` (a step by hand \
                 that is not a secret), not {:?}",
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
            blocks,
        });
    }
    Ok(out)
}

/// The scope MASON can list for an item; `None` for a step by hand, which is never looked up.
fn rscope(s: &ActionScope) -> Option<SecretScope> {
    match s {
        ActionScope::Repo => Some(SecretScope::Repo),
        ActionScope::Var => Some(SecretScope::Var),
        ActionScope::Env(e) => Some(SecretScope::Env(e.clone())),
        ActionScope::Manual => None,
    }
}

fn ticked(w: &World, task: TaskId, name: &str) -> bool {
    w.owner_ticks
        .get(&task)
        .is_some_and(|t| t.iter().any(|n| n == name))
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

/// The items MASON can look up, as needs (a step by hand is left out).
fn needs_of(w: &World, task: TaskId, items: &[ActionItem]) -> Vec<Need> {
    items
        .iter()
        .filter_map(|i| {
            Some(Need {
                name: i.name.clone(),
                scope: rscope(&i.scope)?,
                ticked: ticked(w, task, &i.name),
            })
        })
        .collect()
}

/// Every step by hand of the task is ticked.
fn manual_done(w: &World, task: TaskId, items: &[ActionItem]) -> bool {
    items
        .iter()
        .filter(|i| i.scope == ActionScope::Manual)
        .all(|i| ticked(w, task, &i.name))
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

const NO_TOKEN: &str = "no `[services.secrets]` token in the registration";

/// The presence of every scope in `scopes` (each listed once). Without a `[services.secrets]`
/// nothing can be listed. What it lists goes into the cache the task views read.
fn presence(d: &Daemon, pid: ProjectId, scopes: &[SecretScope]) -> Vec<(SecretScope, Presence)> {
    let out = presence_live(d, pid, scopes);
    let mut c = d.secret_presence.lock().unwrap_or_else(|e| e.into_inner());
    let known = c.entry(pid).or_default();
    for (s, p) in &out {
        known.retain(|(o, _)| o != s);
        known.push((s.clone(), p.clone()));
    }
    out
}

/// [`presence`] from the cache only: never a request. A project without `[services.secrets]`
/// needs none to know nothing can be listed; a scope the re-check has not listed yet is absent
/// (so its items read "can't verify" until it has).
fn presence_cached(
    d: &Daemon,
    pid: ProjectId,
    scopes: &[SecretScope],
) -> Vec<(SecretScope, Presence)> {
    if d.project(pid).is_some_and(|p| p.services.secrets.is_none()) {
        return scopes
            .iter()
            .map(|s| (s.clone(), Presence::Failed(NO_TOKEN.into())))
            .collect();
    }
    let c = d.secret_presence.lock().unwrap_or_else(|e| e.into_inner());
    c.get(&pid)
        .map(|l| {
            l.iter()
                .filter(|(s, _)| scopes.contains(s))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn presence_live(
    d: &Daemon,
    pid: ProjectId,
    scopes: &[SecretScope],
) -> Vec<(SecretScope, Presence)> {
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
            None => Presence::Failed(NO_TOKEN.into()),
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
        let manual = w
            .owner_actions
            .get(&id)
            .is_none_or(|items| manual_done(&w, id, items));
        if manual
            && secrets::evaluate(&needs, &seen).complete
            && grace_passed(d, &w, id)
            && d.emit(EventKind::ClosedNoChange {
                task: id,
                reason: "every item of the checklist is present or ticked".into(),
            })
            .is_ok()
        {
            closed.push(id);
            d.owner_tick_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
    }
    closed
}

/// A task the owner ticked into completion closes only after the grace (`[owner_action]
/// close_grace_s`) since the last tick, so an Undo still applies (#2328). One completed only by
/// presence (no tick) closes at once. After a restart the grace starts when this first looks.
fn grace_passed(d: &Daemon, w: &World, task: TaskId) -> bool {
    if w.owner_ticks.get(&task).is_none_or(|t| t.is_empty()) {
        return true;
    }
    let now = d.clock_ms();
    let mut m = d.owner_tick_at.lock().unwrap_or_else(|e| e.into_inner());
    let at = *m.entry(task).or_insert(now);
    now >= at.saturating_add(d.owner_close_grace_ms)
}

/// When an open owner-action task closes (ms): 0 unless every item is done, the owner ticked at
/// least one, and the grace is running. From the presence cache, never a request.
pub fn closes_at_ms(d: &Daemon, w: &World, task: TaskId) -> u64 {
    let Some(items) = w.owner_actions.get(&task) else {
        return 0;
    };
    if w.tasks.get(&task).is_none_or(|t| t.state != State::Queued)
        || w.owner_ticks.get(&task).is_none_or(|t| t.is_empty())
    {
        return 0;
    }
    if !rows(d, w, task, items)
        .iter()
        .all(|r| matches!(r.status, "present" | "ticked"))
    {
        return 0;
    }
    let m = d.owner_tick_at.lock().unwrap_or_else(|e| e.into_inner());
    m.get(&task)
        .map_or(0, |at| at.saturating_add(d.owner_close_grace_ms))
}

/// Re-check the projects whose owner-action task is past its grace: the scheduled re-check at
/// the grace's end (the periodic one may be minutes away).
pub fn close_graced(d: &Arc<Daemon>) -> Vec<TaskId> {
    let Ok(w) = d.world() else { return vec![] };
    let now = d.clock_ms();
    let ticked: Vec<TaskId> = d
        .owner_tick_at
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .copied()
        .collect();
    let due: Vec<ProjectId> = ticked
        .into_iter()
        .filter(|t| {
            let at = closes_at_ms(d, &w, *t);
            at != 0 && now >= at
        })
        .filter_map(|t| w.tasks.get(&t).map(|t| t.project))
        .collect();
    let mut closed = vec![];
    for pid in due {
        closed.extend(recheck_project(d, pid));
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

/// What a filing without a summary is told.
pub const NO_SUMMARY: &str = "an owner-action task needs a `summary`: one paragraph on what these \
     items unlock and why only the owner can do them; it opens the task's body, above the \
     checklist";

/// File an owner-action task. The caller has checked that the owner asks. The body is written
/// here, once: the `summary`, how to tick each item, whether MASON can check them, and the
/// items ([`mason_core::owner_action::render_body`]). The live state comes from [`rows`].
pub fn file(
    d: &Arc<Daemon>,
    pid: ProjectId,
    title: &str,
    summary: &str,
    checklist: Vec<ActionItem>,
    blockers: Vec<TaskId>,
) -> Result<TaskId, String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("an owner-action task needs a title".into());
    }
    if summary.trim().is_empty() {
        return Err(NO_SUMMARY.into());
    }
    let can_list = d.project(pid).is_some_and(|p| p.services.secrets.is_some());
    let body = mason_core::owner_action::render_body(summary, &checklist, can_list);
    let a = d
        .emit(EventKind::OwnerActionFiled {
            project: pid,
            title: title.to_string(),
            checklist,
            blockers,
            body,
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
    let scopes: Vec<SecretScope> = hits.iter().filter_map(|i| rscope(&i.scope)).collect();
    let seen = presence(d, t.project, &scopes);
    for i in &hits {
        let Some(scope) = rscope(&i.scope) else {
            continue;
        };
        if matches!(secrets::status(&i.name, &scope, &seen), Status::Missing) {
            return Err(missing_text(item));
        }
    }
    let pid = t.project;
    d.emit(EventKind::OwnerActionTicked {
        task,
        item: item.to_string(),
    })
    .map_err(|e| e.to_string())?;
    d.owner_tick_at
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(task, d.clock_ms());
    recheck_project(d, pid);
    Ok(())
}

/// The owner takes a tick back. Allowed only while the task is open and the owner ticked the
/// item: an item done because the token found it is not ticked and has nothing to undo.
pub fn untick(d: &Arc<Daemon>, task: TaskId, item: &str) -> Result<(), String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w
        .tasks
        .get(&task)
        .filter(|_| w.owner_actions.contains_key(&task))
        .ok_or_else(|| format!("task #{} is not an owner-action task", task.0))?;
    if t.state != State::Queued {
        return Err(format!("task #{} is already closed", task.0));
    }
    if !w.owner_actions[&task].iter().any(|i| i.name == item) {
        return Err(format!("task #{} has no item {item:?}", task.0));
    }
    if !ticked(&w, task, item) {
        return Err(format!(
            "{item} is not ticked: it is done because MASON found it, or it is not done yet, \
             so there is nothing to undo"
        ));
    }
    d.emit(EventKind::OwnerActionUnticked {
        task,
        item: item.to_string(),
    })
    .map_err(|e| e.to_string())?;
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

fn missing_text(item: &str) -> String {
    format!(
        "{item} is missing and the token can read the names: add it, it is checked again on its own"
    )
}

/// One checklist item as the clients show it (#2249).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub item: ActionItem,
    pub ticked: bool,
    /// `present`, `missing`, `cant_verify` or `ticked`.
    pub status: &'static str,
    /// The status in words, for the owner.
    pub status_text: String,
}

/// The status of one item from what was listed: the same check [`recheck_project`] uses.
pub fn item_status(
    item: &ActionItem,
    ticked: bool,
    seen: &[(SecretScope, Presence)],
) -> (&'static str, String) {
    let Some(scope) = rscope(&item.scope) else {
        return if ticked {
            ("ticked", "you marked it done".into())
        } else {
            (
                "cant_verify",
                "a step by hand: MASON never looks it up, so tick it once it is done".into(),
            )
        };
    };
    match secrets::status(&item.name, &scope, seen) {
        Status::Present => ("present", "MASON found it".into()),
        Status::Missing => ("missing", missing_text(&item.name)),
        Status::CantVerify(why) if ticked => ("ticked", format!("you marked it done ({why})")),
        Status::CantVerify(why) => ("cant_verify", format!("{why}: tick it once it is added")),
    }
}

/// The checklist of a task with each item's status, from the presence cache (no request).
pub fn rows(d: &Daemon, w: &World, task: TaskId, items: &[ActionItem]) -> Vec<Row> {
    let pid = w.tasks.get(&task).map(|t| t.project);
    let scopes: Vec<SecretScope> = items.iter().filter_map(|i| rscope(&i.scope)).collect();
    let seen = match pid {
        Some(pid) if !scopes.is_empty() => presence_cached(d, pid, &scopes),
        _ => vec![],
    };
    items
        .iter()
        .map(|i| {
            let t = ticked(w, task, &i.name);
            let (status, status_text) = item_status(i, t, &seen);
            Row {
                item: i.clone(),
                ticked: t,
                status,
                status_text,
            }
        })
        .collect()
}

/// The checklist of a task for clients: each item, whether the owner ticked it, and its status.
pub fn view(d: &Daemon, w: &World, task: TaskId, items: &[ActionItem]) -> Value {
    let open = w.tasks.get(&task).is_some_and(|t| t.state == State::Queued);
    json!(rows(d, w, task, items)
        .iter()
        .map(|r| json!({
            "name": r.item.name,
            "scope": r.item.scope.text(),
            "how": r.item.how,
            "encode": r.item.encode,
            "verify": r.item.verify,
            "blocks": r.item.view_blocks().iter().map(block_json).collect::<Vec<_>>(),
            "ticked": r.ticked,
            "can_untick": r.ticked && open,
            "untick": mason_core::owner_action::untick_command(&task.0.to_string(), &r.item.name),
            "status": r.status,
            "status_text": r.status_text,
            "tick": mason_core::owner_action::tick_command(&task.0.to_string(), &r.item.name),
        }))
        .collect::<Vec<_>>())
}

fn block_json(b: &ActionBlock) -> Value {
    let p = block_proto(b);
    json!({"kind": p.kind, "text": p.text, "run": p.run, "host": p.host, "dir": p.dir,
           "file": p.file, "action": p.action, "label": p.label})
}

/// A block for the wire: an edit's content travels in `text`.
pub fn block_proto(b: &ActionBlock) -> mason_protocol::OwnerActionBlock {
    let mut o = mason_protocol::OwnerActionBlock {
        kind: b.kind().into(),
        ..Default::default()
    };
    match b {
        ActionBlock::Text { text } => o.text = text.clone(),
        ActionBlock::Command { run, host, dir } => {
            o.run = run.clone();
            o.host = host.clone();
            o.dir = dir.clone();
        }
        ActionBlock::Edit {
            file,
            content,
            action,
        } => {
            o.file = file.clone();
            o.text = content.clone();
            o.action = action.text().into();
        }
        ActionBlock::Content { label, text } => {
            o.label = label.clone();
            o.text = text.clone();
        }
    }
    o
}

/// The filer's summary of an owner-action task: its body without MASON's generated sections.
pub fn summary_of(body: &str) -> String {
    mason_core::owner_action::summary_of_body(body)
}

/// The checklist for the task page (`TaskDetailView.owner_action`).
pub fn items_proto(d: &Daemon, w: &World, task: TaskId) -> Vec<mason_protocol::OwnerActionItem> {
    let Some(items) = w.owner_actions.get(&task) else {
        return vec![];
    };
    let open = w.tasks.get(&task).is_some_and(|t| t.state == State::Queued);
    rows(d, w, task, items)
        .into_iter()
        .map(|r| mason_protocol::OwnerActionItem {
            blocks: r.item.view_blocks().iter().map(block_proto).collect(),
            name: r.item.name.clone(),
            scope: r.item.scope.text(),
            how: r.item.how,
            encode: r.item.encode,
            verify: r.item.verify,
            ticked: r.ticked,
            can_untick: r.ticked && open,
            status: r.status.into(),
            status_text: r.status_text,
            tick_command: mason_core::owner_action::tick_command(&task.0.to_string(), &r.item.name),
        })
        .collect()
}

fn status_json(s: &Status) -> (&'static str, String) {
    match s {
        Status::Present => ("present", String::new()),
        Status::Missing => ("missing", String::new()),
        Status::CantVerify(t) => ("cant_verify", t.clone()),
    }
}

/// Each train's own `secrets` list, with its scopes, judged by one listing of them: the lookup
/// of `mason release secrets`, the `releasable` gate and the filing below. A tick in an open
/// checklist counts for a name that cannot be verified, never for one read as missing.
fn judge_trains(d: &Daemon, w: &World, pid: ProjectId, trains: &[Train]) -> Vec<secrets::Verdict> {
    let listed = |t: &'_ Train| -> Vec<Need> {
        t.secrets
            .iter()
            .map(|s: &Secret| Need {
                name: s.name.clone(),
                scope: s.scope.clone(),
                ticked: open_tasks(w, pid).any(|(id, _)| ticked(w, id, &s.name)),
            })
            .collect()
    };
    let needs: Vec<Vec<Need>> = trains.iter().map(listed).collect();
    let scopes: Vec<SecretScope> = needs
        .iter()
        .flat_map(|n: &Vec<Need>| scopes_of(n))
        .collect();
    let seen = presence(d, pid, &scopes);
    needs.iter().map(|n| secrets::evaluate(n, &seen)).collect()
}

/// The owner-action task that asks, or asked, for `name`: an open one, else a canceled one. A
/// closed (landed) checklist asks for nothing any more.
fn asking_task(w: &World, pid: ProjectId, name: &str) -> Option<TaskId> {
    if let Some((id, _)) = open_tasks(w, pid).find(|(_, l)| l.iter().any(|i| i.name == name)) {
        return Some(id);
    }
    w.owner_actions
        .iter()
        .filter(|(_, l)| l.iter().any(|i| i.name == name))
        .map(|(id, _)| *id)
        .rfind(|id| {
            w.tasks
                .get(id)
                .is_some_and(|t| t.project == pid && t.state != State::Landed)
        })
}

/// What the `releasable` step refuses `train` for (#4332): every listed secret that the token
/// reads as missing, and every one that cannot be verified while an open checklist names it and
/// it is not ticked. `None`: nothing refuses.
pub fn release_gate(d: &Arc<Daemon>, pid: ProjectId, train: &Train) -> Option<String> {
    let w = d.world().ok()?;
    let verdict = judge_trains(d, &w, pid, std::slice::from_ref(train)).pop()?;
    let mut names: Vec<String> = vec![];
    for r in verdict.rows {
        let refuses = match r.status {
            Status::Present => false,
            Status::Missing => true,
            // An outage or a project without a token refuses no more than the checklists do.
            Status::CantVerify(_) => gate(d, pid, std::slice::from_ref(&r.name)).is_err(),
        };
        if refuses && !names.contains(&r.name) {
            names.push(r.name);
        }
    }
    if names.is_empty() {
        return None;
    }
    let mut tasks: Vec<u64> = names
        .iter()
        .filter_map(|n| asking_task(&w, pid, n).map(|t| t.0))
        .collect();
    tasks.sort_unstable();
    tasks.dedup();
    let asked = match tasks.as_slice() {
        [] => "no owner-action task names them".to_string(),
        [t] => format!("task #{t}"),
        l => format!(
            "tasks {}",
            l.iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let what = if names.len() == 1 {
        "secret"
    } else {
        "secrets"
    };
    Some(format!("missing {what} {} ({asked})", names.join(", ")))
}

/// Where the owner adds a secret of `scope`.
fn where_to_add(name: &str, scope: &SecretScope, repo: &str) -> String {
    match scope {
        SecretScope::Repo => {
            format!("Add `{name}` to the Actions secrets of the repository {repo}")
        }
        SecretScope::Var => {
            format!("Add `{name}` to the Actions variables of the repository {repo}")
        }
        SecretScope::Env(e) => {
            format!("Add `{name}` to the secrets of the environment `{e}` of the repository {repo}")
        }
    }
}

/// File one owner-action task for every secret `trains` list that the token reads as missing
/// and no checklist asks for (#4332). A name in an open checklist is already asked for; one in a
/// canceled checklist is not asked for again. Returns the task it filed.
pub fn ask_for_secrets(d: &Arc<Daemon>, pid: ProjectId, trains: &[Train]) -> Option<TaskId> {
    // Only a token can read a name as missing.
    let repo = d.project(pid)?.services.secrets.as_ref()?.repo.clone();
    // The loop and a refused build may look at once: one of them files.
    let _filing = d.secret_filing.lock().unwrap_or_else(|e| e.into_inner());
    let w = d.world().ok()?;
    let mut items: Vec<ActionItem> = vec![];
    let mut needing: Vec<&str> = vec![];
    for (t, v) in trains.iter().zip(judge_trains(d, &w, pid, trains)) {
        for r in v.rows {
            if r.status != Status::Missing || asking_task(&w, pid, &r.name).is_some() {
                continue;
            }
            if !needing.contains(&t.name.as_str()) {
                needing.push(&t.name);
            }
            let scope = match &r.scope {
                SecretScope::Repo => ActionScope::Repo,
                SecretScope::Var => ActionScope::Var,
                SecretScope::Env(e) => ActionScope::Env(e.clone()),
            };
            if items.iter().any(|i| i.name == r.name && i.scope == scope) {
                continue;
            }
            items.push(ActionItem {
                how: where_to_add(&r.name, &r.scope, &repo),
                encode: if r.name.ends_with("_BASE64") {
                    "base64".into()
                } else {
                    String::new()
                },
                name: r.name,
                scope,
                verify: String::new(),
                blocks: vec![],
            });
        }
    }
    if items.is_empty() {
        return None;
    }
    let trains = needing.join(", ");
    let summary = format!(
        "`.mason/release.toml` lists these secrets for the release train(s) {trains}, and the \
         repository does not have them. Builds of those trains are refused until they are there. \
         Only you hold their values."
    );
    let title = format!("Add the missing release secrets for {trains}");
    match file(d, pid, &title, &summary, items, vec![]) {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!("cannot file the release secrets checklist: {e}");
            None
        }
    }
}

/// [`ask_for_secrets`] for the trains of the base's `.mason/release.toml`, for the loop.
pub fn ask_for_release_secrets(d: &Arc<Daemon>, pid: ProjectId) -> Option<TaskId> {
    let p = d.project(pid)?;
    p.services.secrets.as_ref()?;
    let cfg = crate::releases::version::config_in(&Repo::from(p)).ok()?;
    ask_for_secrets(d, pid, &cfg.trains)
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
    let verdicts = judge_trains(d, &w, pid, &cfg.trains);
    let tasks: Vec<Value> = open_tasks(&w, pid).map(|(id, _)| json!(id.0)).collect();
    let mut trains = vec![];
    for (t, v) in cfg.trains.iter().zip(verdicts) {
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
        close_graced(&d);
        for (pid, p) in &d.projects() {
            if due.get(pid).is_some_and(|at| now < *at) {
                continue;
            }
            let every = p.services.secrets.as_ref().map_or(60, |c| c.recheck_s);
            due.insert(*pid, now.saturating_add(every.saturating_mul(1000)));
            recheck_project(&d, *pid);
            ask_for_release_secrets(&d, *pid);
        }
        drop(d);
        crate::bg::sleep(Duration::from_secs(1));
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manual_item_parses_and_a_value_or_unknown_scope_is_refused() {
        let l = parse_checklist(&json!([
            {"name": "KEY", "scope": "repo", "how": "add it"},
            {"name": "Publish the draft", "scope": "manual", "how": "press Publish",
             "verify": "the release page is public"}
        ]))
        .unwrap();
        assert_eq!(l[1].scope, ActionScope::Manual);
        assert_eq!(l[1].verify, "the release page is public");
        let e = parse_checklist(&json!([{"name": "A", "scope": "web", "how": "h"}])).unwrap_err();
        assert!(e.contains("`manual`"), "{e}");
        assert!(
            parse_checklist(&json!([{"name": "A", "scope": "manual", "how": "h",
                                          "value": "x"}]))
            .is_err()
        );
    }

    fn one(blocks: Value) -> Result<Vec<ActionItem>, String> {
        parse_checklist(&json!([{"name": "A", "scope": "manual", "blocks": blocks}]))
    }

    #[test]
    fn every_block_kind_parses_and_a_bad_one_is_refused_with_its_item_and_block() {
        let l = one(json!([
            {"kind": "text", "text": "go `here`"},
            {"kind": "command", "run": "ls", "host": "marmot", "dir": "~/x"},
            {"kind": "edit", "file": "~/a.toml", "content": "[a]\nb = 1\n", "action": "replace"},
            {"kind": "content", "label": "URL", "text": "https://x"}
        ]))
        .unwrap();
        let b = &l[0].blocks;
        assert_eq!(b.len(), 4);
        assert_eq!(
            b[2],
            ActionBlock::Edit {
                file: "~/a.toml".into(),
                content: "[a]\nb = 1".into(),
                action: EditAction::Replace
            }
        );
        // `how` alone, `blocks` alone, or both; neither is refused.
        assert!(parse_checklist(&json!([{"name": "A", "scope": "manual", "how": "h"}])).is_ok());
        assert!(parse_checklist(&json!([{"name": "A", "scope": "manual"}])).is_err());
        for (bad, want) in [
            (json!([{"kind": "shell", "run": "x"}]), "block 1"),
            (
                json!([{"kind": "text", "text": "t"}, {"kind": "edit", "content": "c", "action": "add"}]),
                "item 1, block 2",
            ),
            (json!([{"kind": "command"}]), "needs `run`"),
            (
                json!([{"kind": "edit", "file": "f", "content": "c", "action": "append"}]),
                "`action`",
            ),
            (
                json!([{"kind": "text", "text": "t", "value": "s"}]),
                "`value` is not allowed",
            ),
        ] {
            let e = one(bad.clone()).unwrap_err();
            assert!(e.contains(want) && e.contains("item 1"), "{bad}: {e}");
        }
        let many: Vec<Value> = (0..13)
            .map(|_| json!({"kind": "text", "text": "t"}))
            .collect();
        assert!(one(json!(many)).unwrap_err().contains("at most 12"));
        let long = "x".repeat(2001);
        assert!(one(json!([{"kind": "command", "run": long}])).is_err());
        assert!(parse_checklist(
            &json!([{"name": "A", "scope": "manual", "how": "h", "value": "v"}])
        )
        .is_err());
    }

    #[test]
    fn blocks_are_always_filled_for_clients_and_an_old_item_gets_derived_ones() {
        let old = ActionItem {
            name: "A".into(),
            scope: ActionScope::Manual,
            how: "Run:\n```bash\nls\n```".into(),
            encode: String::new(),
            verify: String::new(),
            blocks: vec![],
        };
        let b: Vec<_> = old.view_blocks().iter().map(block_proto).collect();
        assert_eq!(b.len(), 2);
        assert_eq!(
            (b[0].kind.as_str(), b[1].kind.as_str()),
            ("text", "command")
        );
        assert_eq!(b[1].run, "ls");
        let e = block_proto(&ActionBlock::Edit {
            file: "~/f".into(),
            content: "c".into(),
            action: EditAction::Add,
        });
        assert_eq!(
            (e.file.as_str(), e.text.as_str(), e.action.as_str()),
            ("~/f", "c", "add")
        );
        let body = mason_core::owner_action::render_body("The summary.", &[old], false);
        assert_eq!(summary_of(&body), "The summary.");
    }

    #[test]
    fn statuses_follow_the_listing_and_the_ticks() {
        let item = |name: &str, scope: ActionScope| ActionItem {
            name: name.into(),
            scope,
            how: "h".into(),
            encode: String::new(),
            verify: String::new(),
            blocks: vec![],
        };
        let manual = item("Publish", ActionScope::Manual);
        assert_eq!(item_status(&manual, false, &[]).0, "cant_verify");
        assert_eq!(item_status(&manual, true, &[]).0, "ticked");
        let key = item("KEY", ActionScope::Repo);
        let read = |names: &[&str]| {
            vec![(
                SecretScope::Repo,
                Presence::Read(names.iter().map(|n| n.to_string()).collect()),
            )]
        };
        assert_eq!(item_status(&key, false, &read(&["KEY"])).0, "present");
        let (s, text) = item_status(&key, true, &read(&[]));
        assert_eq!(s, "missing");
        assert!(text.starts_with("KEY is missing and the token can read the names"));
        let denied = vec![(SecretScope::Repo, Presence::Denied)];
        assert_eq!(item_status(&key, false, &denied).0, "cant_verify");
        assert_eq!(item_status(&key, true, &denied).0, "ticked");
        // Nothing listed yet: can't verify.
        assert_eq!(item_status(&key, false, &[]).0, "cant_verify");
    }
}
