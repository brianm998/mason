// SPDX-License-Identifier: GPL-3.0-or-later

//! The help chat of an owner-action task (task 2250). An owner stuck carrying out an
//! owner-action task (#1694) opens a chat that already knows the task, every item with its live
//! status, and the item they are stuck on. The agent advises only: it reads the repository in a
//! detached checkout of the base, it never ticks an item, and it never asks for, receives, writes
//! or repeats a secret's value. Its one tool, `revise_item`, corrects an item's instructions
//! (an `OwnerActionItemRevised` event), so the task view shows the fix at once.

use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use crate::owneraction::Row;
use crate::usersession::session_json;
use mason_adapter_api::contract::NoChecks;
use mason_adapter_api::{ContractHandle, StepKind};
use mason_core::*;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

/// The session kind of an owner-action help chat.
pub const KIND: &str = "owner-action";

/// The first line of a help session's transcript; the task's item is read back from it.
const OPENED: &str = "owner-action help: task #";

/// What the first prompt is built from. Names and instructions only, never a value.
pub struct Seed<'a> {
    pub task: u64,
    pub title: &'a str,
    pub body: &'a str,
    pub project: &'a str,
    pub repository: &'a str,
    pub items: &'a [Row],
    pub stuck: Option<&'a str>,
}

/// One item's status in words, from the task page's own status (#2249).
fn status_words(i: &Row) -> String {
    let word = match i.status {
        "present" => "present",
        "missing" => "missing",
        "ticked" => "ticked by the owner",
        _ => "can't verify",
    };
    if i.status_text.is_empty() {
        word.to_string()
    } else {
        format!("{word} ({})", i.status_text)
    }
}

/// One item as a few lines of text.
pub fn item_text(i: &Row) -> String {
    let it = &i.item;
    let mut t = format!(
        "- {} (scope {}): {}\n  how: {}",
        it.name,
        it.scope.text(),
        status_words(i),
        it.how
    );
    for b in &it.blocks {
        t.push_str(&format!("\n  block {:?}", b));
    }
    if !it.encode.is_empty() {
        t.push_str(&format!("\n  encode: {}", it.encode));
    }
    if !it.verify.is_empty() {
        t.push_str(&format!("\n  verify: {}", it.verify));
    }
    t
}

/// The first message of a help chat. Pure over its inputs.
pub fn seed_prompt(s: &Seed) -> String {
    let items: Vec<String> = s.items.iter().map(item_text).collect();
    let stuck = match s.stuck {
        Some(n) => format!("The owner is stuck on item {n}. Start there."),
        None => "The owner did not say which item; ask them where they are.".to_string(),
    };
    let body = if s.body.trim().is_empty() {
        "(no description beyond the checklist)"
    } else {
        s.body.trim()
    };
    format!(
        "The owner is carrying out owner-action task #{task}, \"{title}\": things only they can \
         do, such as adding a secret or a setting on a website. MASON re-checks the items by \
         their names and closes the task when every one is present or ticked.\n\n\
         # The task\n{body}\n\n\
         # The project\n{project}; {repository}\n\n\
         # Its items, with their status now\n{items}\n\n\
         # Where the owner is stuck\n{stuck}\n\n\
         # The rules\n\
         - You advise only. You may read the repository (for example the workflow that uses a \
         secret, docs/RELEASING.md, docs/ios-testflight.md); change no files and run no command \
         that changes anything.\n\
         - Never ask for, receive, write or repeat a secret's value. If the owner pastes \
         something that looks like one, tell them to rotate it at once and do not repeat it.\n\
         - Ticking an item is the owner's (in the task view, or `mason task tick`); never yours.\n\
         - When an item's instructions are wrong or missing, call revise_item with its name and \
         only the fields that change (how, encode, verify, blocks). Put every command the owner \
         runs in a `command` block and every file change in an `edit` block with the file's full \
         path; prose only in `text` blocks.",
        task = s.task,
        title = s.title,
        project = s.project,
        repository = s.repository,
        items = items.join("\n"),
    )
}

/// Where the project's repository is, in words (local only: nothing reaches the network).
fn repository_text(p: &crate::config::ProjectCfg) -> String {
    let mut t = format!("its repository is checked out at {}", p.path.display());
    if let Some(r) = &p.remote {
        let url = mason_landing::git::run(&p.path, &["remote", "get-url", r])
            .map(|u| u.trim().to_string())
            .unwrap_or_default();
        if url.is_empty() {
            t.push_str(&format!(", remote {r}"));
        } else {
            t.push_str(&format!(", remote {r} ({url})"));
        }
    }
    if let Some(sc) = &p.services.secrets {
        t.push_str(&format!(
            "; MASON lists the secret names of GitHub repository {}",
            sc.repo
        ));
    }
    t
}

/// The task, checked to be an open owner-action task.
fn open_task(w: &mason_engine::World, task: TaskId) -> Result<&Task, (u16, String)> {
    let t = w
        .tasks
        .get(&task)
        .ok_or((404, format!("no task #{}", task.0)))?;
    if !w.owner_actions.contains_key(&task) {
        return Err((
            409,
            format!(
                "task #{} is not an owner-action task; `mason session open` talks about a code task",
                task.0
            ),
        ));
    }
    if t.state != State::Queued {
        return Err((409, format!("task #{} is closed", task.0)));
    }
    Ok(t)
}

/// The first prompt for `task` with `item` as the one the owner is stuck on; checks that the task
/// is an open owner-action task and the item one of its items.
pub fn prompt_for(d: &Daemon, task: TaskId, item: Option<&str>) -> Result<String, (u16, String)> {
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = open_task(&w, task)?;
    let items = w
        .owner_actions
        .get(&task)
        .map(|items| crate::owneraction::rows(d, &w, task, items))
        .unwrap_or_default();
    if let Some(n) = item {
        if !items.iter().any(|i| i.item.name == n) {
            return Err((404, format!("task #{} has no item {n:?}", task.0)));
        }
    }
    let p = d
        .project(t.project)
        .ok_or((404, "the task's project is gone".to_string()))?;
    Ok(seed_prompt(&Seed {
        task: task.0,
        title: &t.title,
        body: &t.body,
        project: &p.id,
        repository: &repository_text(p),
        items: &items,
        stuck: item,
    }))
}

/// The item a help session was opened for (`None`: no item named).
fn session_item(d: &Daemon, session: u64) -> Option<String> {
    let first = d
        .store
        .owner_messages(session, 0)
        .ok()?
        .into_iter()
        .next()?;
    let rest = first.text.strip_prefix(OPENED)?;
    let (_, item) = rest.split_once(", item ")?;
    Some(item.to_string())
}

/// The seed for a help session's first turn, from the task as it stands.
pub fn seed_for_session(d: &Daemon, session: u64) -> Option<String> {
    let s = d.store.owner_session(session).ok()??;
    let item = session_item(d, session);
    prompt_for(d, TaskId(s.task?), item.as_deref()).ok()
}

/// The open help session of a task.
pub fn open_of(d: &Daemon, task: TaskId) -> Option<mason_store::owner_sessions::OwnerSessionRow> {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|s| s.kind == KIND && s.task == Some(task.0))
}

/// Open the help chat of owner-action task `task`, or return the one that is open. With `item`,
/// the chat starts at that item; an open chat is told the owner moved on to it.
pub fn open_session(
    d: &Arc<Daemon>,
    task: TaskId,
    item: Option<&str>,
    who: &str,
) -> Result<Value, (u16, String)> {
    let item = item.map(str::trim).filter(|i| !i.is_empty());
    // Checks the task and the item.
    prompt_for(d, task, item)?;
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = open_task(&w, task)?;
    let (session, created) = match open_of(d, task) {
        Some(s) => {
            if let Some(n) = item.filter(|n| session_item(d, s.id).as_deref() != Some(*n)) {
                let _ = d.store.add_owner_message(
                    s.id,
                    "tool",
                    &format!("the owner is now stuck on item {n}"),
                    now_ms(),
                );
                d.poke();
            }
            (s, false)
        }
        None => {
            let account = d.account_of_task(t);
            let id = d
                .store
                .add_owner_session(Some(task.0), KIND, &account, who, now_ms())
                .map_err(|e| (500, e.to_string()))?;
            let _ = d.store.add_owner_message(
                id,
                "tool",
                &match item {
                    Some(n) => format!("{OPENED}{}, item {n}", task.0),
                    None => format!("{OPENED}{}", task.0),
                },
                now_ms(),
            );
            crate::attention::intervene(
                d,
                "open_owner_action_help",
                Some(task),
                who,
                item.unwrap_or(""),
                "",
            );
            d.poke();
            let s = d
                .store
                .owner_session(id)
                .ok()
                .flatten()
                .ok_or((500, "the session was not stored".to_string()))?;
            (s, true)
        }
    };
    let mut v = session_json(&session);
    v["created"] = json!(created);
    v["item"] = json!(item);
    v["title"] = json!(format!("Help: {}", t.title));
    Ok(json!({"session": v}))
}

/// `revise_item` from a help session's agent: correct one item's instructions. The agent cannot
/// tick, and no field may carry a value.
pub fn revise(d: &Arc<Daemon>, session: u64, args: &Value) -> Result<String, String> {
    let s = d
        .store
        .owner_session(session)
        .map_err(|e| e.to_string())?
        .ok_or("no such session")?;
    if s.kind != KIND || s.state == "ended" {
        return Err("this session is not an open owner-action help chat".into());
    }
    if let Err(p) = mason_adapter_api::contract::validate("revise_item", args) {
        return Err(p.join("\n"));
    }
    let task = TaskId(s.task.ok_or("the session has no task")?);
    let w = d.world().map_err(|e| e.to_string())?;
    open_task(&w, task).map_err(|(_, e)| e)?;
    let name = args["name"].as_str().unwrap_or("").trim().to_string();
    if !w.owner_actions[&task].iter().any(|i| i.name == name) {
        return Err(format!("task #{} has no item {name:?}", task.0));
    }
    let field = |k: &str| args[k].as_str().map(|v| v.trim().to_string());
    let (how, encode, verify) = (field("how"), field("encode"), field("verify"));
    let blocks = args
        .get("blocks")
        .map(|b| crate::owneraction::parse_blocks(b, "blocks"))
        .transpose()?;
    let mut changed: Vec<&str> = [("how", &how), ("encode", &encode), ("verify", &verify)]
        .iter()
        .filter(|(_, v)| v.is_some())
        .map(|(k, _)| *k)
        .collect();
    if blocks.is_some() {
        changed.push("blocks");
    }
    d.emit(EventKind::OwnerActionItemRevised {
        task,
        item: name.clone(),
        how,
        encode,
        verify,
        blocks,
    })
    .map_err(|e| e.to_string())?;
    let _ = d.store.add_owner_message(
        session,
        "tool",
        &format!("instructions revised: {name} ({})", changed.join(", ")),
        now_ms(),
    );
    d.poke();
    Ok(format!(
        "{name}: {} revised; the owner sees it in the task now",
        changed.join(", ")
    ))
}

/// The contract a help chat's agent talks to: `revise_item` alone. `None` if its socket could
/// not be made.
pub fn contract(d: &Arc<Daemon>, id: u64, turns: u32) -> Option<ContractHandle> {
    let contract = ContractHandle::new(StepKind::OwnerActionHelp, Box::new(NoChecks));
    let weak = Arc::downgrade(d);
    contract.set_on_state(Arc::new(move |tool, args| {
        let d = weak.upgrade().ok_or("MASON is shutting down")?;
        if tool == "revise_item" {
            revise(&d, id, args)
        } else {
            Err(format!(
                "{tool} is not available in an owner-action help chat"
            ))
        }
    }));
    contract
        .serve_session(
            d,
            &d.cfg.sockets_dir().join(format!("oahelp{id}x{turns}.sock")),
        )
        .ok()?;
    Some(contract)
}

// ---- the checkout --------------------------------------------------------------------------

fn checkout_dir(d: &Daemon, id: u64) -> PathBuf {
    d.cfg
        .data_dir
        .join("owner-action-help")
        .join(id.to_string())
}

/// The read-only checkout a help session reads: a detached worktree at the project's base, made
/// on first use. The project's own directory when the worktree cannot be made.
pub fn checkout(d: &Daemon, id: u64, p: &crate::config::ProjectCfg) -> PathBuf {
    let dir = checkout_dir(d, id);
    if dir.exists() {
        return dir;
    }
    let _ = std::fs::create_dir_all(dir.parent().unwrap_or(&dir));
    let ok = mason_landing::git::ok(
        &p.path,
        &[
            "worktree",
            "add",
            "--detach",
            &dir.to_string_lossy(),
            &p.base_ref(),
        ],
    );
    if ok {
        dir
    } else {
        p.path.clone()
    }
}

/// Remove a help session's checkout when it ends.
pub fn remove_checkout(d: &Daemon, id: u64) {
    let dir = checkout_dir(d, id);
    if !dir.exists() {
        return;
    }
    let project = d
        .store
        .owner_session(id)
        .ok()
        .flatten()
        .and_then(|s| s.task)
        .and_then(|t| {
            let w = d.world().ok()?;
            let pid = w.tasks.get(&TaskId(t))?.project;
            d.project(pid).cloned()
        });
    if let Some(p) = project {
        let _ = mason_landing::git::run(
            &p.path,
            &["worktree", "remove", "--force", &dir.to_string_lossy()],
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::owner_action::{ActionItem, ActionScope};

    fn items() -> Vec<Row> {
        vec![
            Row {
                item: ActionItem {
                    name: "APPLE_P12".into(),
                    scope: ActionScope::Env("release".into()),
                    how: "Export the certificate from Keychain Access".into(),
                    encode: "base64".into(),
                    verify: "the release workflow signs".into(),
                    blocks: vec![],
                },
                ticked: false,
                status: "cant_verify",
                status_text: "no token".into(),
            },
            Row {
                item: ActionItem {
                    name: "ASC_KEY_ID".into(),
                    scope: ActionScope::Var,
                    how: "Copy the key id from App Store Connect".into(),
                    encode: String::new(),
                    verify: String::new(),
                    blocks: vec![],
                },
                ticked: true,
                status: "ticked",
                status_text: String::new(),
            },
        ]
    }

    fn seed(stuck: Option<&str>) -> String {
        let items = items();
        seed_prompt(&Seed {
            task: 2246,
            title: "Release secrets",
            body: "",
            project: "mason",
            repository: "its repository is checked out at /r",
            items: &items,
            stuck,
        })
    }

    #[test]
    fn the_prompt_names_the_task_the_items_their_status_and_the_stuck_item() {
        let t = seed(Some("APPLE_P12"));
        assert!(
            t.contains("task #2246") && t.contains("Release secrets"),
            "{t}"
        );
        assert!(t.contains("- APPLE_P12 (scope env:release): can't verify (no token)"));
        assert!(t.contains("encode: base64"));
        assert!(t.contains("- ASC_KEY_ID (scope var): ticked by the owner"));
        assert!(t.contains("stuck on item APPLE_P12"));
        assert!(t.contains("mason; its repository is checked out at /r"));
        assert!(t.contains("revise_item") && t.contains("rotate"));
        assert!(seed(None).contains("did not say which item"));
    }

    #[test]
    fn the_prompt_never_carries_a_value_key() {
        for t in [seed(Some("APPLE_P12")), seed(None)] {
            let lower = t.to_lowercase();
            assert!(!lower.contains("\"value\""), "{t}");
            assert!(!lower.contains("value:"), "{t}");
            assert!(!lower.contains("value ="), "{t}");
        }
    }
}
