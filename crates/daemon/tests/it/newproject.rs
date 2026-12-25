// SPDX-License-Identifier: GPL-3.0-or-later

//! The New Project session (task 2113): an owner session with no task and no project, a brief the
//! agent keeps, and Create, which makes the repository and registers the project. The agent is
//! the scripted fake; the host is a tiny GitHub API on loopback. Nothing here waits for a time,
//! only for the events the session stores.

use crate::support;
use mason_core::State;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use support::*;

pub(crate) fn call(
    d: &Arc<Daemon>,
    method: &str,
    who: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let d = d.clone();
    let (method, who, path) = (method.to_string(), who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method(method.as_str())
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", who)
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {:?}", o);
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// A GitHub API on loopback that knows `GET /user` and `POST /user/repos`. A repository is a
/// bare one under `dir/repos`; with `refuse` set, creating answers 422 as GitHub does for a name
/// that exists.
pub(crate) struct FakeGithub {
    _server: listener::Listener,
    dir: tempfile::TempDir,
    pub(crate) port: u16,
    pub(crate) refuse: Arc<AtomicBool>,
    pub(crate) log: Arc<Mutex<Vec<String>>>,
}

impl FakeGithub {
    pub(crate) fn start() -> FakeGithub {
        let dir = tempfile::tempdir().unwrap();
        let refuse = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(vec![]));
        let (root, r2, l2) = (dir.path().to_path_buf(), refuse.clone(), log.clone());
        let (addr, server) = listener::Listener::start(move |connections| {
            std::thread::scope(|scope| {
                for mut c in connections {
                    let (root, r2, l2) = (&root, &r2, &l2);
                    scope.spawn(move || serve(&mut c, root, r2, l2));
                }
            });
        });
        FakeGithub {
            _server: server,
            dir,
            port: addr.port(),
            refuse,
            log,
        }
    }

    pub(crate) fn bare(&self, name: &str) -> PathBuf {
        self.dir.path().join("repos").join(format!("{name}.git"))
    }
}

fn serve(c: &mut std::net::TcpStream, root: &Path, refuse: &AtomicBool, log: &Mutex<Vec<String>>) {
    let mut buf = vec![];
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = c.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let len: usize = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = c.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body: Value = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
    let first = head.lines().next().unwrap_or_default().to_string();
    log.lock().unwrap().push(first.clone());
    let (status, out) = if first.starts_with("GET /user ") {
        (200, json!({"login": "fakeme"}))
    } else if first.starts_with("POST /user/repos ") {
        let name = body["name"].as_str().unwrap_or("x").to_string();
        if refuse.load(Ordering::SeqCst) {
            (
                422,
                json!({"message": "Repository creation failed.",
                       "errors": [{"message": "name already exists on this account"}]}),
            )
        } else {
            let bare = root.join("repos").join(format!("{name}.git"));
            std::fs::create_dir_all(&bare).unwrap();
            git(&bare, &["init", "-q", "--bare", "-b", "main", "."]);
            let p = bare.display().to_string();
            (
                201,
                json!({"clone_url": p, "ssh_url": p, "default_branch": "main",
                       "html_url": format!("https://github.example/fakeme/{name}")}),
            )
        }
    } else {
        (404, json!({"message": "Not Found"}))
    };
    let text = out.to_string();
    let _ = write!(
        c,
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
        text.len()
    );
}

pub(crate) struct T {
    pub(crate) s: Scratch,
    pub(crate) d: Arc<Daemon>,
    pub(crate) root: tempfile::TempDir,
    pub(crate) owner: String,
}

/// Put throwaway `claude` and `codex` first on the PATH of this test process, which is the daemon's:
/// Create looks for the agent there, so what the machine has installed must not decide the result.
/// No test runs them; the projects' sessions use the scripted fake.
pub(crate) fn throwaway_agents() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("mason-test-agents-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["claude", "codex"] {
            let p = dir.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            mason_platform::fs::set_executable(&p, true).unwrap();
        }
        let mut dirs = vec![dir];
        dirs.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
    });
}

/// A daemon whose New Project agent plays `turns` (one list of actions per turn).
pub(crate) fn world(turns: Vec<Value>, github_api: Option<String>) -> T {
    throwaway_agents();
    let s = Scratch::new("true", json!({"steps": {"newproject": turns}}));
    s.write_project("scratch", "true", "");
    let root = tempfile::tempdir().unwrap();
    let roots = vec![root.path().to_path_buf()];
    let d = s.start_with(|c| {
        c.onboarding.roots = roots;
        if let Some(a) = github_api {
            c.newproject.github_api = a;
        }
    });
    let owner = d.cfg.owner_names[0].clone();
    T { s, d, root, owner }
}

/// One turn: the brief, two starter files written in the draft directory, the list of them, and
/// `ready_to_create`.
pub(crate) fn full_turn(brief: Value, ready: bool) -> Value {
    let mut v = vec![
        json!({"call": {"tool": "update_brief", "args": brief}}),
        json!({"sh": "mkdir -p src && printf '# Notes\\n\\nA notes app.\\n' > README.md && printf 'fn main() {}\\n' > src/main.rs"}),
        json!({"call": {"tool": "draft_files", "args": {"files": [
            {"path": "README.md", "reason": "what it is"},
            {"path": "src/main.rs", "reason": "the entry point"}]}}}),
    ];
    if ready {
        v.push(json!({"call": {"tool": "ready_to_create", "args": {"summary": "A notes app", "owner_confirmed": true}}}));
    }
    v.push(json!({"say": "Press Create."}));
    Value::Array(v)
}

pub(crate) fn local_brief() -> Value {
    json!({"name": "Notes", "id": "notes", "summary": "A notes app", "audience": "me",
           "platforms": ["CLI"], "stack": ["rust"], "host": "local", "directory": "notes"})
}

pub(crate) fn open(t: &T) -> u64 {
    let (code, v) = call(&t.d, "POST", &t.owner, "/newproject", json!({}));
    assert_eq!(code, 200, "{v}");
    v["session"]["id"].as_u64().unwrap()
}

pub(crate) fn wait_idle(d: &Arc<Daemon>, id: u64, turns: u32) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= turns)
    });
}

pub(crate) fn notices(d: &Arc<Daemon>, id: u64, what: &str) -> Vec<Value> {
    d.store
        .owner_messages(id, 0)
        .unwrap()
        .iter()
        .filter(|m| m.kind == "notice")
        .filter_map(|m| serde_json::from_str::<Value>(&m.meta).ok())
        .filter(|m| m["what"] == what)
        .collect()
}

#[test]
fn a_session_has_no_task_and_no_project_keeps_the_brief_and_pushes_it() {
    let t = world(vec![full_turn(local_brief(), true)], None);
    let mut bus = t.d.session_bus.subscribe();
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let row = t.d.store.owner_session(id).unwrap().unwrap();
    assert_eq!(row.kind, "newproject");
    assert_eq!((row.task, row.project), (None, None));
    assert_eq!(row.access, "write");

    let (code, v) = call(
        &t.d,
        "GET",
        &t.owner,
        &format!("/newproject/{id}"),
        json!(null),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["brief"]["name"], "Notes");
    assert_eq!(v["brief"]["id"], "notes");
    assert_eq!(v["brief"]["host"], "local");
    assert_eq!(v["brief"]["private"], true);
    assert_eq!(v["ready"], true);
    assert_eq!(v["files"].as_array().unwrap().len(), 2);

    // The brief reached the clients that follow the session, as a notice with the brief in it.
    let mut pushed = false;
    while let Ok(p) = bus.try_recv() {
        pushed |= p.session == id
            && p.rows
                .iter()
                .any(|r| r.kind == "notice" && r.meta.contains("\"what\":\"brief\""));
    }
    assert!(pushed, "no brief update was pushed");
    assert_eq!(notices(&t.d, id, "brief").len(), 1);

    // A second message goes through the ordinary session endpoints.
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/sessions/{id}/messages"),
        json!({"text": "thanks"}),
    );
    assert_eq!(code, 200, "{v}");
    wait_idle(&t.d, id, 2);
}

#[test]
fn choices_offer_the_roots_local_and_github() {
    let t = world(vec![], None);
    let (code, v) = call(&t.d, "GET", &t.owner, "/newproject/choices", json!(null));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["roots"][0], t.root.path().display().to_string());
    assert_eq!(v["hosts"][0]["name"], "local");
    assert!(v["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|h| h["name"] == "github"));
    assert!(!v["accounts"].as_array().unwrap().is_empty(), "{v}");
}

#[test]
fn a_viewer_is_refused_everywhere() {
    let t = world(vec![], None);
    for who in ["viewer:7", ""] {
        for (m, p) in [
            ("GET", "/newproject/choices"),
            ("POST", "/newproject"),
            ("GET", "/newproject/1"),
            ("POST", "/newproject/1/create"),
        ] {
            let (c, _) = call(&t.d, m, who, p, json!({}));
            assert_eq!(c, 403, "{m} {p} as {who:?}");
        }
    }
}

#[test]
fn create_local_makes_the_repository_registers_the_project_and_files_the_proof_task() {
    let t = world(vec![full_turn(local_brief(), true)], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/create"),
        json!({}),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["project"], "notes");
    let dir = t.root.path().join("notes");
    assert!(dir.join("README.md").is_file() && dir.join("src/main.rs").is_file());
    let tree = git(&dir, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(tree.contains(".mason/mason.toml"), "{tree}");
    assert!(tree.contains("src/main.rs"), "{tree}");
    assert!(t.s.config_dir.join("projects/notes.toml").is_file());

    let pid = t.d.project_id_by_name("notes").expect("registered");
    let row = t.d.store.owner_session(id).unwrap().unwrap();
    assert_eq!(row.project, Some(pid.0));
    assert_eq!(row.state, "open", "the session stays open");

    // The proof task, as a proposal.
    let w = t.d.world().unwrap();
    let proof: Vec<_> = w
        .tasks
        .values()
        .filter(|x| x.project == pid && x.title == mason_onboard::PROOF_TITLE)
        .collect();
    assert_eq!(proof.len(), 1);
    assert_eq!(proof[0].state, State::Proposed);
    assert_eq!(v["proof_task"], proof[0].id.0);

    // Each stage is a notice in the transcript.
    for what in ["registered", "proof_filed", "repo_local"] {
        assert_eq!(notices(&t.d, id, what).len(), 1, "{what}");
    }
    // A second Create of the same session is refused.
    let (code, _) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/create"),
        json!({}),
    );
    assert_eq!(code, 409);
}

#[test]
fn create_before_ready_to_create_is_refused() {
    let t = world(vec![full_turn(local_brief(), false)], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/create"),
        json!({}),
    );
    assert_eq!(code, 409, "{v}");
    assert_eq!(v["code"], "not_ready");
    assert!(!t.root.path().join("notes").exists());
    assert!(t.d.project_id_by_name("notes").is_none());
}

#[test]
fn a_github_brief_without_a_readable_token_answers_needs_setup_and_makes_nothing() {
    let gh = FakeGithub::start();
    let mut brief = local_brief();
    brief["host"] = json!("github");
    let t = world(
        vec![full_turn(brief.clone(), true)],
        Some(format!("http://127.0.0.1:{}", gh.port)),
    );
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/newproject/{id}/create"),
        json!({}),
    );
    assert_eq!(code, 409, "{v}");
    assert_eq!(v["code"], "needs_setup");
    assert_eq!(v["needs_setup"][0]["item"], "token_ref");
    let file = t.d.cfg.config_dir.join("github-token");
    assert_eq!(
        v["needs_setup"][0]["file"],
        file.display().to_string(),
        "{v}"
    );
    assert_eq!(notices(&t.d, id, "needs_setup").len(), 1);
    assert!(
        gh.log.lock().unwrap().is_empty(),
        "nothing was asked of the host"
    );
    assert!(!t.root.path().join("notes").exists());
}

/// Replace what the agent plays, before a session is opened.
fn rescript(t: &T, turns: Vec<Value>) {
    std::fs::write(
        &t.s.script,
        json!({"steps": {"newproject": turns}}).to_string(),
    )
    .unwrap();
}

#[test]
fn a_github_brief_creates_the_repository_then_pushes_and_a_refusal_leaves_nothing() {
    let gh = FakeGithub::start();
    let t = world(vec![], Some(format!("http://127.0.0.1:{}", gh.port)));
    let token = t.d.cfg.config_dir.join("github-token");
    std::fs::write(&token, "not-a-real-token\n").unwrap();
    // The brief names the token by reference, as the agent would.
    let mut brief = local_brief();
    brief["host"] = json!("github");
    brief["token_ref"] = json!(format!("file:{}", token.display()));
    rescript(&t, vec![full_turn(brief, true)]);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let create = format!("/newproject/{id}/create");

    // GitHub refuses (422): no local directory, no project, the session is open and the error is
    // in the transcript.
    gh.refuse.store(true, Ordering::SeqCst);
    let (code, v) = call(&t.d, "POST", &t.owner, &create, json!({}));
    assert_eq!(code, 409, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("already exists"),
        "{v}"
    );
    assert!(!t.root.path().join("notes").exists(), "{v}");
    assert!(t.d.project_id_by_name("notes").is_none());
    assert!(!t.s.config_dir.join("projects/notes.toml").exists());
    assert_eq!(t.d.store.owner_session(id).unwrap().unwrap().state, "open");
    assert_eq!(notices(&t.d, id, "create_failed").len(), 1);
    assert!(!gh.bare("notes").exists());

    // Pressed again once GitHub accepts: create_repo, then the push.
    gh.refuse.store(false, Ordering::SeqCst);
    let (code, v) = call(&t.d, "POST", &t.owner, &create, json!({}));
    assert_eq!(code, 200, "{v}");
    let log = gh.log.lock().unwrap().clone();
    let at = |what: &str| log.iter().position(|l| l.starts_with(what));
    assert!(
        at("GET /user ").is_some() && at("POST /user/repos ").is_some(),
        "{log:?}"
    );
    assert!(at("GET /user ") < at("POST /user/repos "), "{log:?}");
    assert_eq!(v["url"], "https://github.example/fakeme/notes");
    // The base branch, with .mason/, is on the host's repository.
    let tree = git(&gh.bare("notes"), &["ls-tree", "-r", "--name-only", "main"]);
    assert!(
        tree.contains(".mason/mason.toml") && tree.contains("README.md"),
        "{tree}"
    );
    let local = t.root.path().join("notes");
    assert_eq!(
        git(&local, &["remote", "get-url", "origin"]).trim(),
        gh.bare("notes").display().to_string()
    );
    let pid = t.d.project_id_by_name("notes").expect("registered");
    assert_eq!(
        t.d.store.owner_session(id).unwrap().unwrap().project,
        Some(pid.0)
    );
}

#[test]
fn a_pasted_token_is_not_kept_in_the_transcript() {
    let t = world(vec![json!([{"say": "ok"}]), json!([{"say": "ok"}])], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let leak = format!("ghp_{}", "a1".repeat(20));
    let (code, v) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/sessions/{id}/messages"),
        json!({"text": format!("my token is {leak} ok?")}),
    );
    assert_eq!(code, 200, "{v}");
    wait_idle(&t.d, id, 2);
    for m in t.d.store.owner_messages(id, 0).unwrap() {
        assert!(!m.text.contains(&leak) && !m.meta.contains(&leak), "{m:?}");
    }
    assert_eq!(notices(&t.d, id, "secret_removed").len(), 1);
    let owner_text =
        t.d.store
            .owner_messages(id, 0)
            .unwrap()
            .into_iter()
            .rfind(|m| m.kind == "owner")
            .unwrap()
            .text;
    assert!(owner_text.contains("[secret removed]"), "{owner_text}");
}

#[test]
fn ending_the_session_removes_its_scratch_directory() {
    let t = world(vec![full_turn(local_brief(), true)], None);
    let id = open(&t);
    wait_idle(&t.d, id, 1);
    let scratch = mason_daemon::newproject::scratch_dir(&t.d, id);
    assert!(scratch.join("draft/README.md").is_file());
    let (code, _) = call(
        &t.d,
        "POST",
        &t.owner,
        &format!("/sessions/{id}/end"),
        json!({}),
    );
    assert_eq!(code, 200);
    assert!(!scratch.exists());
    assert!(!t.root.path().join("notes").exists(), "nothing was created");
}
