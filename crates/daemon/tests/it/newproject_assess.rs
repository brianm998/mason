// SPDX-License-Identifier: GPL-3.0-or-later

//! The machine assessment of the New Project session (task 2114): the agent asks for the
//! inventory, judges it and records a verdict per machine; a machine that was never inventoried
//! is refused; a verdict that no machine can test the project disables Create. The agent is the
//! scripted fake. Only the events the session stores are waited for.

use crate::newproject::{call, full_turn, local_brief, notices, open, wait_idle, world};
use serde_json::{json, Value};

fn verdict(machine: &str, blocking: bool) -> Value {
    json!({"machines": [{"machine": machine, "verdict": if blocking { "cannot" } else { "can_build_and_test" },
                         "why": "judged from the list",
                         "missing": if blocking { json!([{"what": "a CUDA GPU", "how": "use a machine that has one"}]) } else { json!([]) }}],
           "placement": "favor-remote", "blocking": blocking})
}

fn turn_with_assessment(blocking: bool) -> Value {
    let mut v = full_turn(local_brief(), true);
    let l = v.as_array_mut().unwrap();
    let say = l.pop().unwrap();
    l.push(json!({"call": {"tool": "assess_machines", "args": {}}}));
    l.push(
        json!({"call": {"tool": "record_assessment", "args": verdict("coordinator", blocking)}}),
    );
    l.push(say);
    v
}

#[test]
fn the_agent_assesses_the_machines_and_a_blocking_verdict_disables_create() {
    let t = world(vec![turn_with_assessment(true)], None);
    let mut bus = t.d.session_bus.subscribe();
    let id = open(&t);
    wait_idle(&t.d, id, 1);

    // The inventory names the coordinator and lists git as found.
    let inv = notices(&t.d, id, "inventory");
    assert_eq!(inv.len(), 1);
    let me = &inv[0]["inventory"]["coordinator"]["inventory"];
    let git = me["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "git")
        .unwrap();
    assert_eq!(git["found"], "yes", "{me}");

    // The assessment is stored with the brief and was pushed.
    let (code, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}"),
        json!(null),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["assessment"]["placement"], "favor-remote");
    assert_eq!(v["assessment"]["blocking"], true);
    assert!(
        v["blocked"]
            .as_str()
            .unwrap()
            .contains("judged from the list"),
        "{v}"
    );
    let mut pushed = false;
    while let Ok(p) = bus.try_recv() {
        pushed |= p.session == id
            && p.rows
                .iter()
                .any(|r| r.kind == "notice" && r.meta.contains("\"what\":\"assessment\""));
    }
    assert!(pushed, "the assessment was not pushed");

    // Create is refused with the reason, and nothing was made.
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/create"),
        json!({}),
    );
    assert_eq!(code, 409, "{v}");
    assert_eq!(v["code"], "blocked_by_assessment");
    assert!(v["error"]
        .as_str()
        .unwrap()
        .contains("judged from the list"));
    assert!(!t.root.path().join("notes").exists());
}

#[test]
fn a_machine_that_was_not_inventoried_is_refused_and_a_valid_verdict_is_kept() {
    let t = world(vec![turn_with_assessment(false)], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let e =
        mason_daemon::newproject_assess::record(&t.d, id, &verdict("ghost", false)).unwrap_err();
    assert!(e.contains("ghost") && e.contains("coordinator"), "{e}");
    // The earlier, valid one stands and does not block; Create places the project as it said.
    let (_, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}"),
        json!(null),
    );
    assert_eq!(v["assessment"]["blocking"], false);
    assert!(v["blocked"].is_null());
    assert_eq!(notices(&t.d, id, "assessment").len(), 1);

    // The agent cannot write MASON's keys through update_brief.
    let e = mason_daemon::newproject::merge_brief(
        &v["brief"],
        &json!({"_assessment": {"blocking": false}, "_inventory": {"ghost": {}}}),
    );
    assert_eq!(e["_inventory"], v["brief"]["_inventory"]);
    assert_eq!(e["_assessment"], v["brief"]["_assessment"]);
}

#[test]
fn the_owner_can_ask_for_the_inventory_and_a_viewer_cannot() {
    let t = world(vec![json!([{"say": "ok"}])], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let (code, _) = call(
        &t.d,
        "POST",
        "viewer:7",
        &format!("/newproject/{id}/assess"),
        json!({}),
    );
    assert_eq!(code, 403);
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/assess"),
        json!({}),
    );
    assert_eq!(code, 200, "{v}");
    assert!(
        v["inventory"]["coordinator"]["inventory"]["tools"].is_array(),
        "{v}"
    );
}
