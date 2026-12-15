// SPDX-License-Identifier: GPL-3.0-or-later

//! Starter tasks of a New Project session (task 2116, New Project wizard series). The agent
//! proposes a short, ordered set of tasks with `propose_tasks`; the owner reviews them (edit a
//! title or body, remove one, or ask the agent in chat for changes); `approve` files the approved
//! ones in the new project, in dependency order, as queued and explored tasks, and cancels the
//! proof task Create filed as a proposal.
//!
//! The proposal lives in the session's brief under `_tasks`, a key of MASON's own that the agent
//! cannot write (see `merge_brief`): `{version, tasks: [{key, title, body, after, priority}],
//! filed: {key: task id}}`. A key is `task:N`, the Nth task of the call, which is how the tool
//! names `after`. The proof task's id is kept under `_proof_task`.

use crate::daemon::Daemon;
use mason_core::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// Fewest and most starter tasks.
pub const MIN_TASKS: usize = 3;
pub const MAX_TASKS: usize = 8;

/// One proposed task.
#[derive(Clone, Debug, PartialEq)]
pub struct Starter {
    pub key: String,
    pub title: String,
    pub body: String,
    pub after: Vec<String>,
    pub priority: String,
}

impl Starter {
    fn to_json(&self) -> Value {
        json!({"key": self.key, "title": self.title, "body": self.body,
               "after": self.after, "priority": self.priority})
    }

    fn from_json(v: &Value) -> Option<Starter> {
        Some(Starter {
            key: v["key"].as_str()?.to_string(),
            title: v["title"].as_str()?.to_string(),
            body: v["body"].as_str().unwrap_or_default().to_string(),
            after: v["after"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|k| k.as_str().map(String::from))
                .collect(),
            priority: v["priority"].as_str().unwrap_or("normal").to_string(),
        })
    }
}

/// What the daemon refuses in a proposal, in words. Pure.
pub fn validate(tasks: &[Starter]) -> Result<(), Vec<String>> {
    let mut p = vec![];
    if tasks.len() < MIN_TASKS || tasks.len() > MAX_TASKS {
        p.push(format!(
            "tasks: {} given, but a proposal has {MIN_TASKS} to {MAX_TASKS} tasks",
            tasks.len()
        ));
    }
    p.extend(task_problems(tasks));
    if p.is_empty() {
        Ok(())
    } else {
        Err(p)
    }
}

/// The checks every list of tasks shares, whatever its size: a title, a key used once, and
/// `after` naming only earlier tasks of the list (which also rules out a cycle). Pure.
pub fn task_problems(tasks: &[Starter]) -> Vec<String> {
    let mut p = vec![];
    for (i, t) in tasks.iter().enumerate() {
        let n = i + 1;
        if t.title.trim().is_empty() {
            p.push(format!("task {n}: the title is empty"));
        }
        if tasks[..i].iter().any(|e| e.key == t.key) {
            p.push(format!("task {n}: the key {:?} is used twice", t.key));
        }
        if i == 0 && !t.after.is_empty() {
            p.push("task 1: the first task (the walking skeleton) cannot wait for another".into());
        }
        for a in &t.after {
            if *a == t.key {
                p.push(format!("task {n}: waits for itself ({a})"));
            } else if tasks[..i].iter().any(|e| e.key == *a) {
                // fine: an earlier key
            } else if tasks[i + 1..].iter().any(|e| e.key == *a) {
                p.push(format!(
                    "task {n}: after {a:?} names a later task; tasks may wait only for earlier ones (this also rules out a cycle)"
                ));
            } else {
                p.push(format!(
                    "task {n}: after {a:?} is not a task of this proposal"
                ));
            }
        }
    }
    p
}

/// File `tasks` in order in the project as queued, explored tasks, each waiting for the new ids
/// of the tasks it waited for (an edge to a task that is not filed is dropped). `only` limits it
/// to some keys; a key already in `filed` is skipped. Returns the tasks filed now and, if one was
/// refused, why it stopped. Shared by `approve` and the planning session's `file_plan`.
pub(crate) fn file_in_order(
    d: &Arc<Daemon>,
    pid: ProjectId,
    tasks: &[Starter],
    only: Option<&[String]>,
    filed: &mut serde_json::Map<String, Value>,
) -> (Vec<(String, u64)>, Option<String>) {
    let mut ids: Vec<(String, u64)> = vec![];
    let mut stopped: Option<String> = None;
    for t in tasks {
        if only.is_some_and(|w| !w.contains(&t.key)) || filed.contains_key(&t.key) {
            continue;
        }
        let after: Vec<u64> = t
            .after
            .iter()
            .filter_map(|a| {
                filed
                    .get(a)
                    .and_then(Value::as_u64)
                    .or_else(|| ids.iter().find(|(k, _)| k == a).map(|(_, n)| *n))
            })
            .collect();
        let req = json!({"title": t.title, "body": t.body, "priority": t.priority,
            "explored": true, "proposed": false, "after": after});
        match crate::http::file_request(d, pid, &req, TrustSource::Owner) {
            Ok((Some(n), _)) => {
                ids.push((t.key.clone(), n));
                filed.insert(t.key.clone(), json!(n));
            }
            Ok((None, _)) => {
                stopped = Some(format!("{:?} was not filed", t.title));
                break;
            }
            Err((_, j)) => {
                stopped = Some(format!(
                    "{:?} was refused: {}",
                    t.title,
                    j.0["error"].as_str().unwrap_or("refused")
                ));
                break;
            }
        }
    }
    (ids, stopped)
}

/// Cancel the proof task Create filed as a proposal, when it is still one: the first filed task
/// proves what it proves, and more. The id when it was canceled.
pub(crate) fn cancel_proof(d: &Arc<Daemon>, brief: &Value) -> Option<u64> {
    let p = brief["_proof_task"].as_u64()?;
    let proposed = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(p)).map(|t| t.state == State::Proposed))
        .unwrap_or(false);
    (proposed
        && d.emit(EventKind::Canceled {
            task: TaskId(p),
            delete_branch: false,
        })
        .is_ok())
    .then_some(p)
}

fn read(brief: &Value) -> (u64, Vec<Starter>, serde_json::Map<String, Value>) {
    let t = &brief["_tasks"];
    (
        t["version"].as_u64().unwrap_or(0),
        t["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Starter::from_json)
            .collect(),
        t["filed"].as_object().cloned().unwrap_or_default(),
    )
}

fn write(
    d: &Daemon,
    id: u64,
    version: u64,
    tasks: &[Starter],
    filed: serde_json::Map<String, Value>,
) -> Result<(), String> {
    let (mut brief, files, ready) = crate::newproject::stored(d, id);
    brief["_tasks"] = json!({
        "version": version,
        "tasks": tasks.iter().map(Starter::to_json).collect::<Vec<_>>(),
        "filed": filed,
    });
    crate::newproject::save(d, id, &brief, &files, ready)
}

/// `propose_tasks`: check, store as the next version (replacing the last) and push. The answer is
/// what the agent is told.
pub fn propose(d: &Daemon, id: u64, a: &Value) -> Result<String, String> {
    let (brief, _, _) = crate::newproject::stored(d, id);
    if crate::newproject_spec::mode_of(&brief) == "design" {
        return Err("propose_tasks: this session is in design mode: the tasks come from the approved STARTUP.md after Create. Carry on with the spec".into());
    }
    if let Some(why) = crate::newproject_assess::blocking_reason(&brief) {
        return Err(format!(
            "propose_tasks: {why}. Tasks that no machine can test would never pass; resolve that first"
        ));
    }
    let tasks: Vec<Starter> = a["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, t)| Starter {
            key: t["key"]
                .as_str()
                .map_or_else(|| format!("task:{}", i + 1), String::from),
            title: t["title"].as_str().unwrap_or_default().trim().to_string(),
            body: t["body"].as_str().unwrap_or_default().to_string(),
            after: t["after"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|k| k.as_str().map(String::from))
                .collect(),
            priority: t["priority"].as_str().unwrap_or("normal").to_string(),
        })
        .collect();
    validate(&tasks).map_err(|p| format!("propose_tasks: {}", p.join("; ")))?;
    let (old, _, _) = read(&brief);
    let version = old + 1;
    // A new proposal replaces the old one; what was filed from an earlier version stays filed.
    write(d, id, version, &tasks, serde_json::Map::new())?;
    crate::newproject::stage(
        d,
        id,
        &format!(
            "The starter tasks are now version {version} ({} tasks). Review them and approve.",
            tasks.len()
        ),
        json!({"what": "tasks", "version": version, "count": tasks.len()}),
    );
    Ok(format!(
        "stored version {version}: {} starter tasks. The owner reviews them, may edit or remove \
         some, and approves; if they ask for changes, call propose_tasks again with the whole list.",
        tasks.len()
    ))
}

/// `GET /newproject/{id}/tasks`.
pub fn show(d: &Daemon, id: u64) -> Result<Value, (u16, String)> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| (500, e.to_string()))?
        .filter(|s| s.kind == crate::newproject::KIND)
        .ok_or((404, "no such New Project session".to_string()))?;
    let (brief, _, _) = crate::newproject::stored(d, s.id);
    let (version, tasks, filed) = read(&brief);
    Ok(json!({
        "version": version,
        "tasks": tasks.iter().map(|t| {
            let mut v = t.to_json();
            if let Some(f) = filed.get(&t.key) {
                v["filed"] = f.clone();
            }
            v
        }).collect::<Vec<_>>(),
        "project": s.project.and_then(|p| d.project(ProjectId(p))).map(|p| p.id.clone()),
        "proof_task": brief["_proof_task"],
    }))
}

/// `POST /newproject/{id}/tasks/{n}`: the owner edits the title or body of task `n`, or removes
/// it (`{"remove": true}`); what waited for a removed task loses that edge.
pub fn edit(d: &Daemon, id: u64, n: usize, b: &Value) -> Result<Value, (u16, String)> {
    crate::newproject::open_session(d, id).map_err(|e| (409, e))?;
    let (brief, _, _) = crate::newproject::stored(d, id);
    let (version, mut tasks, filed) = read(&brief);
    let i = n
        .checked_sub(1)
        .filter(|i| *i < tasks.len())
        .ok_or((404, format!("no task {n} in version {version}")))?;
    if filed.contains_key(&tasks[i].key) {
        return Err((409, format!("task {n} is already filed; change it there")));
    }
    if b["remove"].as_bool() == Some(true) {
        let gone = tasks.remove(i).key;
        for t in &mut tasks {
            t.after.retain(|a| *a != gone);
        }
    } else {
        if let Some(t) = b["title"].as_str() {
            let t = crate::newproject::redact(t.trim()).0;
            if t.is_empty() || t.chars().count() > 120 {
                return Err((400, "title: 1 to 120 characters".into()));
            }
            tasks[i].title = t;
        }
        if let Some(t) = b["body"].as_str() {
            if t.trim().is_empty() || t.len() > 20_000 {
                return Err((400, "body: not empty, at most 20,000 bytes".into()));
            }
            tasks[i].body = crate::newproject::redact(t).0;
        }
    }
    write(d, id, version, &tasks, filed).map_err(|e| (500, e))?;
    d.poke();
    show(d, id)
}

/// `POST /newproject/{id}/tasks/approve {keys?}`: file the approved tasks (default all), in
/// order, each waiting for the new ids of the approved tasks it waited for.
pub fn approve(d: &Arc<Daemon>, id: u64, b: &Value) -> Result<Value, (u16, Value)> {
    let err = |c: u16, m: String| (c, json!({"error": m}));
    let s = crate::newproject::open_session(d, id).map_err(|e| err(409, e))?;
    let Some(pid) = s.project.map(ProjectId) else {
        return Err((
            409,
            json!({"error": "there is no project yet: press Create first, then approve the tasks",
                   "code": "no_project"}),
        ));
    };
    let (brief, _, _) = crate::newproject::stored(d, id);
    let (version, tasks, mut filed) = read(&brief);
    if tasks.is_empty() {
        return Err(err(
            404,
            "there are no starter tasks to approve: ask the agent to propose some".into(),
        ));
    }
    let want: Option<Vec<String>> = b["keys"].as_array().map(|l| {
        l.iter()
            .filter_map(|k| k.as_str().map(String::from))
            .collect()
    });
    if let Some(w) = &want {
        if let Some(bad) = w.iter().find(|k| !tasks.iter().any(|t| &t.key == *k)) {
            return Err(err(
                400,
                format!("keys: {bad:?} is not a task of version {version}"),
            ));
        }
    }
    let (ids, stopped) = file_in_order(d, pid, &tasks, want.as_deref(), &mut filed);
    write(d, id, version, &tasks, filed).map_err(|e| err(500, e))?;
    // Task 1 proves what the proof task proves, and more.
    let mut canceled = None;
    if !ids.is_empty() {
        canceled = cancel_proof(d, &brief);
        let list = ids
            .iter()
            .map(|(_, n)| format!("#{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        let name = d.project(pid).map(|p| p.id.clone()).unwrap_or_default();
        crate::newproject::stage(
            d,
            id,
            &format!("filed the starter tasks {list} in {name}; watch them on the project's page"),
            json!({"what": "tasks_approved", "tasks": ids.iter().map(|(_, n)| n).collect::<Vec<_>>(),
                   "project": name, "open": {"page": "project", "project": name},
                   "canceled_proof": canceled}),
        );
    }
    d.poke();
    let mut out = json!({
        "filed": ids.iter().map(|(k, n)| json!({"key": k, "task": n})).collect::<Vec<_>>(),
        "canceled_proof": canceled,
    });
    if let Some(s) = stopped {
        out["stopped"] = json!(s);
        return Err((
            409,
            json!({"error": format!("some tasks were not filed: {s}"), "partial": out}),
        ));
    }
    Ok(out)
}

/// What the agent is told with every message of the owner: the proposal as it now stands, so the
/// owner's edits are not lost when it proposes again. Empty when there is none.
pub fn context(d: &Daemon, id: u64) -> String {
    let (brief, _, _) = crate::newproject::stored(d, id);
    let (version, tasks, filed) = read(&brief);
    if tasks.is_empty() {
        return String::new();
    }
    let mut t = format!(
        "# The starter tasks (data from the store; the owner reviews them)\nVersion {version}. \
         Call propose_tasks with the whole list if the owner wants changes.\n"
    );
    for s in &tasks {
        let f = filed
            .get(&s.key)
            .and_then(Value::as_u64)
            .map(|n| format!(" [filed as #{n}]"))
            .unwrap_or_default();
        t.push_str(&format!(
            "{}. {}{f} (after: {}) {}\n",
            s.key,
            s.title,
            if s.after.is_empty() {
                "none".to_string()
            } else {
                s.after.join(", ")
            },
            s.body.lines().next().unwrap_or_default()
        ));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(key: &str, after: &[&str]) -> Starter {
        Starter {
            key: key.into(),
            title: format!("title {key}"),
            body: "b".into(),
            after: after.iter().map(|s| s.to_string()).collect(),
            priority: "normal".into(),
        }
    }

    fn three() -> Vec<Starter> {
        vec![t("a", &[]), t("b", &["a"]), t("c", &["a", "b"])]
    }

    fn refused(v: Vec<Starter>) -> String {
        validate(&v).unwrap_err().join("; ")
    }

    #[test]
    fn a_good_proposal_passes() {
        assert!(validate(&three()).is_ok());
    }

    #[test]
    fn each_kind_of_bad_proposal_is_refused_with_words() {
        let mut dup = three();
        dup[2].key = "a".into();
        assert!(refused(dup).contains("used twice"));

        let mut cycle = three();
        cycle[0].after = vec!["c".into()];
        let m = refused(cycle);
        assert!(m.contains("cannot wait for another"), "{m}");

        let mut later = three();
        later[1].after = vec!["c".into()];
        assert!(refused(later).contains("names a later task"));

        let mut selfw = three();
        selfw[1].after = vec!["b".into()];
        assert!(refused(selfw).contains("waits for itself"));

        let mut unknown = three();
        unknown[1].after = vec!["zzz".into()];
        assert!(refused(unknown).contains("not a task of this proposal"));

        let nine: Vec<Starter> = (0..9).map(|i| t(&format!("k{i}"), &[])).collect();
        let mut nine = nine;
        for x in nine.iter_mut().skip(1) {
            x.after.clear();
        }
        assert!(refused(nine).contains("3 to 8"));

        assert!(refused(three()[..2].to_vec()).contains("3 to 8"));

        let mut empty = three();
        empty[1].title = "  ".into();
        assert!(refused(empty).contains("title is empty"));
    }
}
