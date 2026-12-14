// SPDX-License-Identifier: GPL-3.0-or-later

//! Design mode of the New Project session (task 2705): Create is refused until the owner approved
//! `STARTUP.md`, unless the owner fell back to a skeleton. The agent is the scripted fake; only
//! the events the session stores are waited for.

use crate::newproject::{call, git, local_brief, notices, wait_idle, world, T};
use serde_json::{json, Value};
use std::path::Path;

const SPEC: &str = "# Notes\n\n## Problem\nNotes get lost.\n\n## Goals\n- keep notes\n\n\
## Non-goals\n- sync\n\n## Approach\nA Rust CLI.\n\n## Decisions\n- Language: Rust\n\n\
## Open questions\nNone\n\n## Milestones\n### Milestone 1: add and list\nAcceptance criteria:\n\
- `notes add x` stores a note\n- `notes list` prints it\n\n## Acceptance criteria\n- builds\n\n\
## How to try it\nRun `notes add hi`.\n";

fn write_spec(text: &str) -> Value {
    json!({"sh": format!("cat > STARTUP.md <<'SPEC_EOF'\n{text}SPEC_EOF")})
}

fn first_turn(spec: &str, then: Vec<Value>) -> Value {
    let mut v = vec![
        json!({"call": {"tool": "update_brief", "args": local_brief()}}),
        json!({"sh": "printf '# Notes\\n' > README.md"}),
        json!({"call": {"tool": "draft_files", "args": {"files": [
            {"path": "README.md", "reason": "what it is"}]}}}),
        write_spec(spec),
    ];
    v.extend(then);
    v.push(json!({"say": "Done."}));
    Value::Array(v)
}

fn spec_ready() -> Value {
    json!({"call": {"tool": "spec_ready", "args": {"summary": "the spec"}}})
}

fn ready() -> Value {
    json!({"call": {"tool": "ready_to_create",
        "args": {"summary": "A notes app", "owner_confirmed": true}}})
}

fn open_mode(t: &T, mode: Option<&str>) -> (u16, Value) {
    let body = mode.map_or(json!({}), |m| json!({"mode": m}));
    call(&t.d, "POST", &t.owner, "/newproject", body)
}

fn open_design(t: &T) -> u64 {
    let (code, v) = open_mode(t, Some("design"));
    assert_eq!(code, 200, "{v}");
    v["session"]["id"].as_u64().unwrap()
}

fn post(t: &T, id: u64, path: &str) -> (u16, Value) {
    call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/{path}"),
        json!({}),
    )
}

fn get(t: &T, path: &str) -> Value {
    let (code, v) = call(&t.d, "GET", &t.owner, path, json!(null));
    assert_eq!(code, 200, "{v}");
    v
}

fn draft(t: &T, id: u64) -> std::path::PathBuf {
    mason_daemon::newproject::draft_dir(&t.d, id)
}

#[test]
fn design_mode_opens_and_stores_the_mode_and_an_unknown_mode_is_a_400() {
    let t = world(vec![json!([{"say": "Hi"}])], None);
    let id = open_design(&t);
    wait_idle(&t.d, id, 1);
    let v = get(&t, &format!("/newproject/{id}"));
    assert_eq!(v["mode"], "design");
    assert_eq!(v["brief"]["_mode"], "design");
    assert_eq!(v["spec"]["state"], "draft");

    let (code, v) = open_mode(&t, Some("plan"));
    assert_eq!(code, 400, "{v}");
    assert!(
        v.to_string().contains("skeleton") && v.to_string().contains("design"),
        "{v}"
    );
}

#[test]
fn without_a_mode_the_session_is_a_skeleton_session() {
    let t = world(vec![json!([{"say": "Hi"}])], None);
    let (code, v) = open_mode(&t, None);
    assert_eq!(code, 200, "{v}");
    let id = v["session"]["id"].as_u64().unwrap();
    wait_idle(&t.d, id, 1);
    let v = get(&t, &format!("/newproject/{id}"));
    assert_eq!(v["mode"], "skeleton");
    assert!(v["spec"].is_null());
    assert_eq!(post(&t, id, "spec/approve").0, 409);
    assert_eq!(post(&t, id, "fallback").0, 409);
}

#[test]
fn create_is_refused_until_the_spec_is_approved_then_commits_startup_md() {
    let t = world(
        vec![
            first_turn(SPEC, vec![spec_ready()]),
            json!([ready(), {"say": "Press Create."}]),
        ],
        None,
    );
    let id = open_design(&t);
    wait_idle(&t.d, id, 1);
    assert_eq!(
        get(&t, &format!("/newproject/{id}/spec"))["state"],
        "proposed"
    );
    assert_eq!(notices(&t.d, id, "spec").len(), 1);

    let (code, v) = post(&t, id, "create");
    assert_eq!(code, 409, "{v}");
    assert_eq!(v["code"], "spec_not_approved");

    let (code, v) = post(&t, id, "spec/approve");
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["state"], "approved");
    wait_idle(&t.d, id, 2);
    assert_eq!(
        get(&t, &format!("/newproject/{id}/spec"))["state"],
        "approved"
    );

    let (code, v) = post(&t, id, "create");
    assert_eq!(code, 200, "{v}");
    let dir = v["dir"].as_str().unwrap().to_string();
    let files = git(Path::new(&dir), &["ls-files"]);
    assert!(files.lines().any(|l| l == "STARTUP.md"), "{files}");
    assert_eq!(
        std::fs::read_to_string(Path::new(&dir).join("STARTUP.md")).unwrap(),
        SPEC
    );
}

#[test]
fn a_change_to_the_file_after_approval_puts_the_spec_back_to_draft_and_create_is_refused() {
    let t = world(
        vec![
            first_turn(SPEC, vec![spec_ready()]),
            json!([{"say": "Thanks."}]),
        ],
        None,
    );
    let id = open_design(&t);
    wait_idle(&t.d, id, 1);
    assert_eq!(post(&t, id, "spec/approve").0, 200);
    wait_idle(&t.d, id, 2);
    std::fs::write(draft(&t, id).join("STARTUP.md"), format!("{SPEC}\nMore.\n")).unwrap();
    assert_eq!(get(&t, &format!("/newproject/{id}/spec"))["state"], "draft");
    let (code, v) = post(&t, id, "create");
    assert_eq!(code, 409, "{v}");
    assert_eq!(v["code"], "spec_not_approved");
    // It cannot be approved again until the agent proposes the new text.
    let (code, v) = post(&t, id, "spec/approve");
    assert_eq!(code, 409, "{v}");
    assert_eq!(v["code"], "spec_not_proposed");
}

#[test]
fn an_unready_spec_stays_a_draft_and_the_problems_are_listed() {
    let bad = SPEC.replace("## Open questions\nNone", "## Open questions\n- which db?");
    let t = world(vec![first_turn(&bad, vec![spec_ready()])], None);
    let id = open_design(&t);
    wait_idle(&t.d, id, 1);
    let v = get(&t, &format!("/newproject/{id}/spec"));
    assert_eq!(v["state"], "draft");
    assert!(v["problems"].to_string().contains("Open questions"), "{v}");
    assert_eq!(post(&t, id, "spec/approve").0, 409);
    assert_eq!(post(&t, id, "create").0, 409);
}

#[test]
fn a_blocked_spec_shows_why_and_falling_back_lets_create_run_as_a_skeleton() {
    let t = world(
        vec![
            first_turn(
                SPEC,
                vec![json!({"call": {"tool": "spec_blocked", "args": {"why": "no machine fits"}}})],
            ),
            json!([ready(), {"say": "Press Create."}]),
        ],
        None,
    );
    let id = open_design(&t);
    wait_idle(&t.d, id, 1);
    let v = get(&t, &format!("/newproject/{id}/spec"));
    assert_eq!(v["state"], "blocked");
    assert_eq!(v["why"], "no machine fits");
    assert_eq!(notices(&t.d, id, "spec_blocked").len(), 1);
    assert_eq!(post(&t, id, "create").1["code"], "spec_not_approved");

    let (code, v) = post(&t, id, "fallback");
    assert_eq!(code, 200, "{v}");
    wait_idle(&t.d, id, 2);
    let v = get(&t, &format!("/newproject/{id}"));
    assert_eq!(v["mode"], "skeleton");
    assert!(
        draft(&t, id).join("STARTUP.md").is_file(),
        "the draft stays"
    );
    let (code, v) = post(&t, id, "create");
    assert_eq!(code, 200, "{v}");
}

#[test]
fn only_the_owner_may_approve_or_fall_back() {
    let t = world(vec![], None);
    for p in ["spec/approve", "fallback"] {
        let (c, _) = call(
            &t.d,
            "POST",
            "viewer:7",
            &format!("/newproject/1/{p}"),
            json!({}),
        );
        assert_eq!(c, 403, "{p}");
    }
}
