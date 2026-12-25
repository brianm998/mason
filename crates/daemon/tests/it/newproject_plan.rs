// SPDX-License-Identifier: GPL-3.0-or-later

//! The planning session after a design-mode Create (task 2706): a fresh `newproject_plan` owner
//! session in the new repository reads STARTUP.md and files the tasks with `file_plan`. The agent
//! is the scripted fake; only the events the session stores are waited for.

use crate::newproject::{call, local_brief, wait_idle, T};
use crate::support::*;
use mason_core::{State, TaskId};
use mason_store::Store;
use serde_json::{json, Value};
use std::path::Path;

const SPEC: &str = "# Notes\n\n## Problem\nNotes get lost.\n\n## Goals\n- keep notes\n\n\
## Non-goals\n- sync\n\n## Approach\nA Rust CLI.\n\n## Decisions\n- Language: Rust\n\n\
## Open questions\nNone\n\n## Milestones\n### Milestone 1: add and list\nAcceptance criteria:\n\
- `notes add x` stores a note\n- `notes list` prints it\n\n## Acceptance criteria\n- builds\n\n\
## How to try it\nRun `notes add hi`.\n";

fn design_turns() -> Vec<Value> {
    vec![
        json!([
            {"call": {"tool": "update_brief", "args": local_brief()}},
            {"sh": "printf '# Notes\\n' > README.md"},
            {"call": {"tool": "draft_files", "args": {"files": [
                {"path": "README.md", "reason": "what it is"}]}}},
            {"sh": format!("cat > STARTUP.md <<'SPEC_EOF'\n{SPEC}SPEC_EOF")},
            {"call": {"tool": "spec_ready", "args": {"summary": "the spec"}}},
            {"say": "Done."}
        ]),
        json!([
            {"call": {"tool": "ready_to_create",
                "args": {"summary": "A notes app", "owner_confirmed": true}}},
            {"say": "Press Create."}
        ]),
    ]
}

pub(crate) fn plan_args() -> Value {
    json!({"tasks": [
        {"key": "skeleton", "title": "Walking skeleton", "body": "Delivers STARTUP.md Approach. Touches src/main.rs",
         "milestone": 1},
        {"key": "add", "title": "Add a note", "body": "Delivers STARTUP.md Milestone 1. Touches src/add.rs",
         "milestone": 1, "after": ["skeleton"]},
        {"key": "sync", "title": "List notes", "body": "Delivers STARTUP.md Milestone 2. Touches src/list.rs",
         "milestone": 2, "after": ["add"], "priority": "low"}]})
}

pub(crate) fn file_plan(args: Value) -> Value {
    json!({"call": {"tool": "file_plan", "args": args}})
}

pub(crate) fn world(plan_turns: Vec<Value>) -> T {
    crate::newproject::throwaway_agents();
    let s = Scratch::new(
        "true",
        json!({"steps": {"newproject": design_turns(), "newproject_plan": plan_turns}}),
    );
    s.write_project("scratch", "true", "");
    let root = tempfile::tempdir().unwrap();
    let roots = vec![root.path().to_path_buf()];
    let d = s.start_with(|c| c.onboarding.roots = roots);
    let owner = d.cfg.owner_names[0].clone();
    T { s, d, root, owner }
}

fn post(t: &T, path: &str) -> (u16, Value) {
    call(&t.d, "POST", &t.owner, path, json!({}))
}

pub(crate) fn get(t: &T, path: &str) -> Value {
    let (code, v) = call(&t.d, "GET", &t.owner, path, json!(null));
    assert_eq!(code, 200, "{v}");
    v
}

/// Open a design session, approve its spec and press Create. Returns the design session's id.
pub(crate) fn design_and_create(t: &T) -> u64 {
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        "/newproject",
        json!({"mode": "design"}),
    );
    assert_eq!(code, 200, "{v}");
    let id = v["session"]["id"].as_u64().unwrap();
    wait_idle(&t.d, id, 1);
    assert_eq!(post(t, &format!("/newproject/{id}/spec/approve")).0, 200);
    wait_idle(&t.d, id, 2);
    let (code, v) = post(t, &format!("/newproject/{id}/create"));
    assert_eq!(code, 200, "{v}");
    id
}

pub(crate) fn plan_session(t: &T, id: u64) -> u64 {
    get(t, &format!("/newproject/{id}"))["plan"]["session"]
        .as_u64()
        .expect("a planning session was opened")
}

#[test]
fn a_design_create_opens_a_fresh_planning_session_in_the_new_repository() {
    let out = tempfile::tempdir().unwrap();
    let seen = format!(
        "pwd -P > '{0}/cwd.txt'; printf '%s' \"$FAKE_PROMPT\" > '{0}/prompt.txt'",
        out.path().display()
    );
    let t = world(vec![json!([{"sh": seen}, {"say": "Reading."}])]);
    let id = design_and_create(&t);
    let plan = plan_session(&t, id);
    wait_idle(&t.d, plan, 1);

    let row = t.d.store.owner_session(plan).unwrap().unwrap();
    let design = t.d.store.owner_session(id).unwrap().unwrap();
    assert_eq!(row.kind, "newproject_plan");
    assert_eq!(row.project, design.project);
    assert_eq!(
        (
            row.account.as_str(),
            row.model.as_str(),
            row.effort.as_str()
        ),
        (
            design.account.as_str(),
            design.model.as_str(),
            design.effort.as_str()
        )
    );
    let repo =
        t.d.project(mason_core::ProjectId(row.project.unwrap()))
            .unwrap()
            .path
            .clone();
    let cwd = std::fs::read_to_string(out.path().join("cwd.txt")).unwrap();
    assert_eq!(
        Path::new(cwd.trim()).canonicalize().unwrap(),
        repo.canonicalize().unwrap()
    );
    let prompt = std::fs::read_to_string(out.path().join("prompt.txt")).unwrap();
    assert!(
        prompt.contains(&repo.join("STARTUP.md").display().to_string()),
        "{prompt}"
    );
    // A fresh session: the design conversation is not in it.
    assert!(
        !prompt.contains("Please begin the design conversation"),
        "{prompt}"
    );
    assert_eq!(
        get(&t, &format!("/newproject/{id}"))["plan"]["state"],
        "planning"
    );
    // It is listed among the open sessions.
    assert!(t
        .d
        .store
        .open_owner_sessions()
        .unwrap()
        .iter()
        .any(|s| s.id == plan));
}

#[test]
fn a_good_plan_is_filed_in_order_queued_explored_with_the_proof_task_canceled() {
    let t = world(vec![json!([file_plan(plan_args()), {"say": "Filed."}])]);
    let id = design_and_create(&t);
    let plan = plan_session(&t, id);
    wait_idle(&t.d, plan, 1);

    let v = get(&t, &format!("/newproject/{id}"));
    assert_eq!(v["plan"]["state"], "filed", "{v}");
    let tasks = v["plan"]["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 3);
    let ids: Vec<u64> = tasks.iter().map(|x| x["id"].as_u64().unwrap()).collect();
    assert_eq!(
        tasks
            .iter()
            .map(|x| x["milestone"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![1, 1, 2]
    );
    let w = t.d.world().unwrap();
    let pid = t.d.project_id_by_name("notes").unwrap();
    for n in &ids {
        let task = &w.tasks[&TaskId(*n)];
        assert_eq!(task.project, pid);
        assert!(
            task.explored && task.state != State::Proposed,
            "{:?}",
            task.state
        );
    }
    let needs = |i: usize| -> Vec<u64> {
        w.tasks[&TaskId(ids[i])]
            .needed
            .iter()
            .map(|t| t.0)
            .collect()
    };
    assert!(needs(0).is_empty());
    assert_eq!(needs(1), vec![ids[0]]);
    assert_eq!(needs(2), vec![ids[1]]);
    let proof = w
        .tasks
        .values()
        .find(|x| x.project == pid && x.title == mason_onboard::PROOF_TITLE)
        .unwrap();
    assert_eq!(proof.state, State::Canceled);
    assert_eq!(crate::newproject::notices(&t.d, id, "plan_filed").len(), 1);

    // By project, with each task's milestone and state.
    let p = get(&t, "/projects/notes/plan");
    assert_eq!(p["state"], "filed");
    assert_eq!(p["tasks"][2]["milestone"], 2);
    assert!(p["tasks"][2]["state"].is_string(), "{p}");

    // Durable: a second store handle on the same file reads the same plan.
    let store = Store::open(t.s.data_dir.join("store.db")).unwrap();
    let brief: Value =
        serde_json::from_str(&store.newproject_brief(id).unwrap().unwrap().brief).unwrap();
    assert_eq!(brief["_plan"]["state"], "filed");
    assert_eq!(brief["_plan"]["tasks"][1]["milestone"], 1);
    assert_eq!(brief["_plan"]["tasks"][1]["id"], ids[1]);
}

#[test]
fn a_refused_plan_files_nothing_and_lists_every_problem() {
    let bad = json!({"tasks": [
        {"key": "a", "title": "A", "body": "b", "milestone": 2},
        {"key": "b", "title": "B", "body": "b", "after": ["zzz"]}]});
    let t = world(vec![json!([file_plan(bad), {"say": "Refused."}])]);
    let id = design_and_create(&t);
    let plan = plan_session(&t, id);
    wait_idle(&t.d, plan, 1);
    assert_eq!(
        get(&t, &format!("/newproject/{id}"))["plan"]["state"],
        "planning"
    );
    let pid = t.d.project_id_by_name("notes").unwrap();
    let w = t.d.world().unwrap();
    assert!(w
        .tasks
        .values()
        .filter(|x| x.project == pid)
        .all(|x| x.title == mason_onboard::PROOF_TITLE));
}

#[test]
fn a_session_that_ends_without_filing_fails_and_retry_opens_a_new_one() {
    let t = world(vec![
        json!([{"say": "I looked."}]),
        json!([{"say": "Again."}]),
    ]);
    let id = design_and_create(&t);
    let plan = plan_session(&t, id);
    wait_idle(&t.d, plan, 1);
    let (code, v) = post(&t, &format!("/sessions/{plan}/end"));
    assert_eq!(code, 200, "{v}");
    let v = get(&t, &format!("/newproject/{id}"));
    assert_eq!(v["plan"]["state"], "failed", "{v}");
    assert!(v["plan"]["why"].as_str().unwrap().contains("ended"));
    assert_eq!(crate::newproject::notices(&t.d, id, "plan_failed").len(), 1);

    let (code, v) = post(&t, &format!("/newproject/{id}/plan/retry"));
    assert_eq!(code, 200, "{v}");
    let again = v["session"].as_u64().unwrap();
    assert_ne!(again, plan);
    wait_idle(&t.d, again, 1);
    assert_eq!(
        t.d.store.owner_session(again).unwrap().unwrap().kind,
        "newproject_plan"
    );
    assert_eq!(
        get(&t, &format!("/newproject/{id}"))["plan"]["state"],
        "planning"
    );
    // Only a failed plan can be retried.
    assert_eq!(post(&t, &format!("/newproject/{id}/plan/retry")).0, 409);
}

#[test]
fn an_agent_that_cannot_plan_says_so_and_the_plan_fails_with_its_reason() {
    let t = world(vec![json!([
        {"call": {"tool": "plan_blocked", "args": {"why": "the spec contradicts itself"}}},
        {"say": "Sorry."}
    ])]);
    let id = design_and_create(&t);
    wait_idle(&t.d, plan_session(&t, id), 1);
    let v = get(&t, &format!("/newproject/{id}"));
    assert_eq!(v["plan"]["state"], "failed");
    assert_eq!(v["plan"]["why"], "the spec contradicts itself");
}

#[test]
fn a_skeleton_create_opens_no_planning_session() {
    let turns = vec![crate::newproject::full_turn(local_brief(), true)];
    let t = crate::newproject::world(turns, None);
    let id = crate::newproject::open(&t);
    wait_idle(&t.d, id, 1);
    let (code, v) = post(&t, &format!("/newproject/{id}/create"));
    assert_eq!(code, 200, "{v}");
    assert!(t
        .d
        .store
        .all_owner_sessions(None)
        .unwrap()
        .iter()
        .all(|s| s.kind != "newproject_plan"));
    assert!(get(&t, &format!("/newproject/{id}"))["plan"].is_null());
}
