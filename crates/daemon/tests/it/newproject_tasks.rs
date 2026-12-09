// SPDX-License-Identifier: GPL-3.0-or-later

//! Starter tasks of the New Project session (task 2116): the agent proposes them, the owner
//! approves them after Create, and they are filed in order with the right `after` edges. The
//! agent is the scripted fake; only the events the session stores are waited for.

use crate::newproject::{call, full_turn, local_brief, notices, open, wait_idle, world, T};
use mason_core::State;
use serde_json::{json, Value};

fn tasks_call(n: usize) -> Value {
    let list: Vec<Value> = (1..=n)
        .map(|i| {
            let after: Vec<String> = (1..i).map(|j| format!("task:{j}")).take(1).collect();
            json!({"title": format!("Task {i}"), "body": format!("Body {i}\n\nTouches src/{i}.rs"),
                   "after": after})
        })
        .collect();
    json!({"call": {"tool": "propose_tasks", "args": {"tasks": list}}})
}

fn turn_with(extra: Value) -> Value {
    let mut v = full_turn(local_brief(), true);
    let l = v.as_array_mut().unwrap();
    let say = l.pop().unwrap();
    l.push(extra);
    l.push(say);
    v
}

fn get_tasks(t: &T, id: u64) -> Value {
    let (code, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}/tasks"),
        json!(null),
    );
    assert_eq!(code, 200, "{v}");
    v
}

fn create(t: &T, id: u64) {
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/create"),
        json!({}),
    );
    assert_eq!(code, 200, "{v}");
}

fn approve(t: &T, id: u64, body: Value) -> (u16, Value) {
    call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/tasks/approve"),
        body,
    )
}

#[test]
fn approve_files_the_tasks_in_order_queued_and_explored_and_cancels_the_proof_task() {
    let t = world(vec![turn_with(tasks_call(3))], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    assert_eq!(get_tasks(&t, id)["tasks"].as_array().unwrap().len(), 3);
    create(&t, id);
    let (code, v) = approve(&t, id, json!({}));
    assert_eq!(code, 200, "{v}");
    let filed = v["filed"].as_array().unwrap();
    assert_eq!(filed.len(), 3);
    let ids: Vec<u64> = filed.iter().map(|f| f["task"].as_u64().unwrap()).collect();

    let w = t.d.world().unwrap();
    let pid = t.d.project_id_by_name("notes").unwrap();
    for (i, n) in ids.iter().enumerate() {
        let task = &w.tasks[&mason_core::TaskId(*n)];
        assert_eq!(task.project, pid);
        assert_eq!(task.title, format!("Task {}", i + 1));
        // The first may already be running; the others wait for it.
        assert!(
            task.explored && task.state != State::Proposed,
            "{:?}",
            task.state
        );
        if i > 0 {
            assert_eq!(task.state, State::Queued);
        }
    }
    assert!(w.tasks[&mason_core::TaskId(ids[0])].needed.is_empty());
    let needs = |i: usize| -> Vec<u64> {
        w.tasks[&mason_core::TaskId(ids[i])]
            .needed
            .iter()
            .map(|t| t.0)
            .collect()
    };
    assert_eq!(needs(1), vec![ids[0]]);
    assert_eq!(needs(2), vec![ids[0]]);

    let proof = w
        .tasks
        .values()
        .find(|x| x.project == pid && x.title == mason_onboard::PROOF_TITLE)
        .unwrap();
    assert_eq!(proof.state, State::Canceled);
    assert_eq!(notices(&t.d, id, "tasks_approved").len(), 1);
    let v = get_tasks(&t, id);
    assert_eq!(v["tasks"][1]["filed"], json!(ids[1]));
}

#[test]
fn approving_a_subset_drops_the_edges_to_removed_tasks_and_keeps_the_proof_task_if_none() {
    let t = world(vec![turn_with(tasks_call(3))], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    create(&t, id);
    // Approving none leaves the proof task alone.
    let (code, v) = approve(&t, id, json!({"keys": []}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["filed"], json!([]));
    let pid = t.d.project_id_by_name("notes").unwrap();
    let proof_state = |t: &T| {
        t.d.world()
            .unwrap()
            .tasks
            .values()
            .find(|x| x.project == pid && x.title == mason_onboard::PROOF_TITLE)
            .unwrap()
            .state
    };
    assert_eq!(proof_state(&t), State::Proposed);

    // Task 3 (after task 1 only) and task 2 (after 1): approve 2 and 3 without 1.
    let (code, v) = approve(&t, id, json!({"keys": ["task:2", "task:3"]}));
    assert_eq!(code, 200, "{v}");
    let ids: Vec<u64> = v["filed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["task"].as_u64().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    let w = t.d.world().unwrap();
    for n in ids {
        assert!(w.tasks[&mason_core::TaskId(n)].needed.is_empty());
    }
    assert_eq!(proof_state(&t), State::Canceled);
}

#[test]
fn a_second_proposal_replaces_the_first_and_an_edit_or_removal_changes_the_list() {
    let t = world(
        vec![
            turn_with(tasks_call(3)),
            json!([tasks_call(4), {"say": "ok"}]),
        ],
        None,
    );
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    assert_eq!(get_tasks(&t, id)["version"], 1);
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/tasks/2"),
        json!({"title": "Renamed"}),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["tasks"][1]["title"], "Renamed");
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/tasks/1"),
        json!({"remove": true}),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["tasks"].as_array().unwrap().len(), 2);
    assert_eq!(
        v["tasks"][0]["after"],
        json!([]),
        "the edge to the removed task is gone"
    );

    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/sessions/{id}/messages"),
        json!({"text": "one more task please"}),
    );
    assert_eq!(code, 200, "{v}");
    wait_idle(&t.d, id, 2);
    let v = get_tasks(&t, id);
    assert_eq!(v["version"], 2);
    assert_eq!(v["tasks"].as_array().unwrap().len(), 4);
}

#[test]
fn approve_before_create_is_refused_and_an_invalid_proposal_is_not_stored() {
    let t = world(vec![turn_with(tasks_call(2))], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    assert_eq!(get_tasks(&t, id)["version"], 0, "two tasks are too few");
    let (code, v) = approve(&t, id, json!({}));
    assert_eq!(code, 409, "{v}");

    let t = world(vec![turn_with(tasks_call(3))], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let (code, v) = approve(&t, id, json!({}));
    assert_eq!((code, &v["code"]), (409, &json!("no_project")), "{v}");
    // A viewer cannot see or approve.
    let (code, _) = call(
        &t.d,
        "POST",
        "stranger",
        &format!("/newproject/{id}/tasks/approve"),
        json!({}),
    );
    assert_eq!(code, 403);
}
