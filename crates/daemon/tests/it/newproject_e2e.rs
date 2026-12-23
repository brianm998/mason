// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the token file's mode is set with std::os::unix permissions.

//! The whole New Project flow in one test (task 2120): interview, machine assessment, setup steps
//! with checks, Create on a host, starter tasks approved, and the first task picked up by the
//! scheduler. Every outside party is a fake: the agent is the scripted fake Claude, the host is a
//! GitHub API on loopback with bare repositories behind it. Nothing here waits for a time, only
//! for the states the store and the world hold.

use crate::newproject::{call, git, local_brief, notices, wait_idle, world, FakeGithub, T};
use crate::support::*;
use mason_core::{State, TaskId};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;

const TOKEN: &str = "tok_e2e_9f3a7c51d2b84e60";

fn rescript(t: &T, turns: Vec<Value>) {
    std::fs::write(
        &t.s.script,
        json!({"steps": {"newproject": turns, "explore": [explore_turn()], "develop": [develop_turn()]}})
            .to_string(),
    )
    .unwrap();
}

fn files_call() -> Vec<Value> {
    vec![
        json!({"sh": "mkdir -p src && printf '# Notes\\n\\nA notes app.\\n' > README.md && printf 'fn main() {}\\n' > src/main.rs"}),
        json!({"call": {"tool": "draft_files", "args": {"files": [
            {"path": "README.md", "reason": "what it is"},
            {"path": "src/main.rs", "reason": "the entry point"}]}}}),
    ]
}

fn ready() -> Value {
    json!({"call": {"tool": "ready_to_create", "args": {"summary": "A notes app", "owner_confirmed": true}}})
}

fn assess() -> Vec<Value> {
    vec![
        json!({"call": {"tool": "assess_machines", "args": {}}}),
        json!({"call": {"tool": "record_assessment", "args": {
            "machines": [{"machine": "coordinator", "verdict": "can_build_and_test",
                          "why": "cargo is here", "missing": []}],
            "placement": "favor-remote", "blocking": false}}}),
    ]
}

fn tasks_call() -> Value {
    json!({"call": {"tool": "propose_tasks", "args": {"tasks": [
        {"title": "Task 1", "body": "Body 1\n\nTouches src/main.rs", "after": []},
        {"title": "Task 2", "body": "Body 2\n\nTouches src/two.rs", "after": ["task:1"]},
        {"title": "Task 3", "body": "Body 3\n\nTouches src/three.rs", "after": ["task:1"]}]}}})
}

fn post(t: &T, path: &str, body: Value) -> (u16, Value) {
    call(&t.d, "POST", &t.owner, path, body)
}

fn say(t: &T, id: u64, text: &str, turns: u32) {
    let (code, v) = post(
        t,
        &format!("/sessions/{id}/messages"),
        json!({"text": text}),
    );
    assert_eq!(code, 200, "{v}");
    wait_idle(&t.d, id, turns);
}

fn tick(t: &T, id: u64, n: usize) -> Value {
    let (code, v) = post(
        t,
        &format!("/newproject/{id}/steps/{n}"),
        json!({"state": "done"}),
    );
    assert_eq!(code, 200, "{v}");
    v
}

/// Neither the stored messages nor any file under the data directory holds the token's text.
fn assert_token_nowhere(t: &T, id: u64) {
    for m in t.d.store.owner_messages(id, 0).unwrap() {
        assert!(!m.text.contains(TOKEN) && !m.meta.contains(TOKEN), "{m:?}");
    }
    let mut dirs = vec![t.s.data_dir.clone()];
    while let Some(dir) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if let Ok(b) = std::fs::read(&p) {
                assert!(
                    !b.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()),
                    "the token is in {}",
                    p.display()
                );
            }
        }
    }
}

/// Point the registered project's agent at the scripted fake, as the test scratch projects do.
/// The top-level keys go before the overlay's first table, the `[agent_env]` table after it.
fn use_fake_agent(t: &T, project: &str) {
    let path =
        t.s.config_dir
            .join("projects")
            .join(format!("{project}.toml"));
    // Drop keys the overlay may already carry, so none is written twice.
    let text: String = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .filter(|l| {
            !["claude_bin", "step_timeout_s", "test_timeout_s"]
                .iter()
                .any(|k| l.starts_with(k))
        })
        .map(|l| format!("{l}\n"))
        .collect();
    let fake = bin("mason-adapters", "fake-claude");
    std::fs::write(
        &path,
        format!(
            "claude_bin = \"{}\"\nstep_timeout_s = 120\ntest_timeout_s = 60\n{text}\n[agent_env]\nFAKE_CLAUDE_SCRIPT = \"{}\"\n",
            fake.display(),
            t.s.script.display()
        ),
    )
    .unwrap();
}

#[test]
fn a_project_from_nothing_goes_from_interview_to_a_running_first_task() {
    let gh = FakeGithub::start();
    let t = world(vec![], Some(format!("http://127.0.0.1:{}", gh.port)));
    let token = t.d.cfg.config_dir.join("github-token");
    let token_ref = format!("file:{}", token.display());

    let mut brief = local_brief();
    brief["host"] = json!("github");
    let mut t2 = vec![json!({"call": {"tool": "update_brief", "args": brief}})];
    t2.extend(files_call());
    t2.extend(assess());
    t2.push(ready());
    t2.push(json!({"say": "Press Create."}));
    let steps = json!([
        {"host": "any", "run": "chmod 600 github-token", "why": "keep the token private",
         "check": format!("file:{}", token.display())},
        {"host": "any", "url": "https://github.com/settings/personal-access-tokens/new",
         "why": "the token must work on GitHub",
         "check": format!("host_token:github:{token_ref}")}]);
    let mut t3 = vec![
        json!({"call": {"tool": "update_brief", "args": {"token_ref": token_ref}}}),
        json!({"call": {"tool": "propose_steps", "args": {"steps": steps, "why": "GitHub needs a token"}}}),
        ready(),
    ];
    t3.push(json!({"say": "Two steps for you."}));
    rescript(
        &t,
        vec![
            json!([{"say": "What do you want to build?"}]),
            Value::Array(t2),
            Value::Array(t3),
            json!([tasks_call(), {"say": "Three tasks."}]),
        ],
    );

    // 1. The interview: the session opens, two owner turns, brief, assessment.
    let (code, v) = post(&t, "/newproject", json!({}));
    assert_eq!(code, 200, "{v}");
    let id = v["session"]["id"].as_u64().unwrap();
    wait_idle(&t.d, id, 1);
    say(&t, id, "A notes command line tool in Rust, on GitHub.", 2);
    let (code, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}"),
        json!(null),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["brief"]["host"], "github");
    assert_eq!(v["brief"]["stack"], json!(["rust"]));
    assert_eq!(v["assessment"]["blocking"], false);
    assert_eq!(v["assessment"]["placement"], "favor-remote");
    assert_eq!(v["ready"], true);
    assert_eq!(notices(&t.d, id, "inventory").len(), 1);

    // 2. Create has no token yet: needs_setup, and nothing was asked of the host.
    let create = format!("/newproject/{id}/create");
    let (code, v) = post(&t, &create, json!({}));
    assert_eq!((code, &v["code"]), (409, &json!("needs_setup")), "{v}");
    assert!(gh.log.lock().unwrap().is_empty());

    // The agent proposes the two steps; Create waits for them.
    say(&t, id, "the token will be in the file it asked for", 3);
    let (code, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}/steps"),
        json!(null),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["steps"].as_array().unwrap().len(), 2, "{v}");
    assert_eq!(v["blocking"], json!([1, 2]));
    let (code, v) = post(&t, &create, json!({}));
    assert_eq!((code, &v["code"]), (409, &json!("steps_pending")), "{v}");
    assert!(gh.log.lock().unwrap().is_empty());

    // The owner writes the token file (0600) and ticks both steps: both checks pass.
    std::fs::write(&token, format!("{TOKEN}\n")).unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    let v = tick(&t, id, 1);
    assert_eq!(v["steps"][0]["check"]["status"], "ok", "{v}");
    let v = tick(&t, id, 2);
    assert_eq!(v["steps"][1]["check"]["status"], "ok", "{v}");
    assert_eq!(v["blocking"], json!([]));

    // 3. Create: the repository is on the fake host with the base branch, the project is
    // registered, and the session is linked to it.
    let (code, v) = post(&t, &create, json!({}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["project"], "notes");
    let log = gh.log.lock().unwrap().clone();
    assert!(
        log.iter().any(|l| l.starts_with("POST /user/repos ")),
        "{log:?}"
    );
    let tree = git(&gh.bare("notes"), &["ls-tree", "-r", "--name-only", "main"]);
    assert!(
        tree.contains(".mason/mason.toml") && tree.contains("src/main.rs"),
        "{tree}"
    );
    let overlay_path = t.s.config_dir.join("projects/notes.toml");
    let overlay = std::fs::read_to_string(&overlay_path).unwrap();
    assert!(overlay.contains("remote = \"origin\""), "{overlay}");
    let local = t.root.path().join("notes");
    assert_eq!(
        git(&local, &["remote", "get-url", "origin"]).trim(),
        gh.bare("notes").display().to_string()
    );
    let pid = t.d.project_id_by_name("notes").expect("registered");
    let row = t.d.store.owner_session(id).unwrap().unwrap();
    assert_eq!((row.project, row.state.as_str()), (Some(pid.0), "open"));
    let (_, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}"),
        json!(null),
    );
    assert_eq!(v["brief"]["_assessment"]["placement"], "favor-remote");

    // 4. The agent proposes three tasks; the owner approves them.
    say(&t, id, "now the starter tasks", 4);
    let (code, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}/tasks"),
        json!(null),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["tasks"].as_array().unwrap().len(), 3, "{v}");
    // The agent that works on the new project is the scripted fake.
    use_fake_agent(&t, "notes");
    t.d.reload_registration("notes").expect("reload");
    let (code, v) = post(&t, &format!("/newproject/{id}/tasks/approve"), json!({}));
    assert_eq!(code, 200, "{v}");
    let ids: Vec<u64> = v["filed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["task"].as_u64().unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    let w = t.d.world().unwrap();
    for (i, n) in ids.iter().enumerate() {
        let task = &w.tasks[&TaskId(*n)];
        assert_eq!((task.project, task.explored), (pid, true));
        assert_eq!(task.title, format!("Task {}", i + 1));
        let needs: Vec<u64> = task.needed.iter().map(|x| x.0).collect();
        assert_eq!(needs, if i == 0 { vec![] } else { vec![ids[0]] });
        if i > 0 {
            assert_eq!(task.state, State::Queued);
        }
    }
    let proof = w
        .tasks
        .values()
        .find(|x| x.project == pid && x.title == mason_onboard::PROOF_TITLE)
        .unwrap();
    assert_eq!(proof.state, State::Canceled);

    // 5. The scheduler picks the first task up: it runs its first step.
    let first = TaskId(ids[0]);
    wait_for("the first task to reach its first step", 60, || {
        !steps_run(&t.d, first).is_empty()
    });

    // 6. The token is nowhere; the session is open and linked to the project.
    assert_token_nowhere(&t, id);
    let row = t.d.store.owner_session(id).unwrap().unwrap();
    assert_eq!((row.project, row.state.as_str()), (Some(pid.0), "open"));
}

#[test]
fn a_fully_local_project_needs_no_setup_and_one_approved_task_is_filed() {
    let t = world(vec![], None);
    let mut t1 = vec![json!({"call": {"tool": "update_brief", "args": local_brief()}})];
    t1.extend(files_call());
    t1.push(ready());
    t1.push(tasks_call());
    t1.push(json!({"say": "Press Create."}));
    rescript(&t, vec![Value::Array(t1)]);

    let (code, v) = post(&t, "/newproject", json!({}));
    assert_eq!(code, 200, "{v}");
    let id = v["session"]["id"].as_u64().unwrap();
    wait_idle(&t.d, id, 1);
    let (_, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}/steps"),
        json!(null),
    );
    assert_eq!(v["steps"], json!([]), "{v}");

    let (code, v) = post(&t, &format!("/newproject/{id}/create"), json!({}));
    assert_eq!(code, 200, "{v}");
    let warnings = v["warnings"].to_string();
    assert!(warnings.contains("sandbox: off"), "{v}");
    let pid = t.d.project_id_by_name("notes").expect("registered");
    assert!(t.root.path().join("notes/src/main.rs").is_file());

    let (code, v) = post(
        &t,
        &format!("/newproject/{id}/tasks/approve"),
        json!({"keys": ["task:1"]}),
    );
    assert_eq!(code, 200, "{v}");
    let filed = v["filed"].as_array().unwrap();
    assert_eq!(filed.len(), 1, "{v}");
    let w = t.d.world().unwrap();
    let task = &w.tasks[&TaskId(filed[0]["task"].as_u64().unwrap())];
    assert_eq!((task.project, task.title.as_str()), (pid, "Task 1"));
    assert!(task.needed.is_empty());
    let row = t.d.store.owner_session(id).unwrap().unwrap();
    assert_eq!((row.project, row.state.as_str()), (Some(pid.0), "open"));
}
