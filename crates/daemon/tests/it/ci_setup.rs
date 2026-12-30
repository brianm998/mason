// SPDX-License-Identifier: GPL-3.0-or-later

//! The CI setup chat (task 4596): an owner session about a project, with `file_task` in its
//! contract. The agent is scripted; nothing here waits for a time, only for the events the session
//! stores.

use crate::ci_fetch::Fake;
use crate::support;
use mason_adapter_api::http::Curl;
use mason_adapters::github::{GitHub, TokenRef};
use mason_core::access::Principal;
use mason_core::TrustSource;
use mason_daemon::daemon::now_ms;
use mason_daemon::views::Ctx;
use mason_daemon::{ci_connect, ci_setup as cs, setup_session, usersession as us, Daemon};
use mason_protocol::{CiSetup, ViewKind};
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

fn world(extra: &str, script: Value) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {"ci-setup": [script]}}));
    s.write_project("scratch", "true", extra);
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

fn sid_of(v: &Value) -> u64 {
    v["session"]["id"].as_u64().unwrap()
}

fn wait_idle(d: &Arc<Daemon>, id: u64) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= 1)
    });
}

/// `POST path` as `who`: the status and the body.
fn post(d: &Arc<Daemon>, who: &str, path: &str) -> (u16, Value) {
    let (d, who, path) = (d.clone(), who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("x-mason-as", who)
                .body(axum::body::Body::empty())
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

fn ids(d: &Arc<Daemon>, id: u64) -> Vec<u64> {
    d.store
        .owner_messages(id, 0)
        .unwrap()
        .iter()
        .map(|m| m.id)
        .collect()
}

#[test]
fn a_ci_setup_session_belongs_to_the_project_files_a_task_and_reopens_as_the_same_conversation() {
    let turn = json!([
        {"call": {"tool": "setup_progress", "args": {"step": "inventory", "state": "done"}}},
        {"call": {"tool": "file_task", "args": {"kind": "code", "title": "Connect CI to MASON",
            "body": "Add [watch.ci] to .mason/mason.toml."}}},
        {"say": "Filed one code task."}
    ]);
    let (_s, d) = world("", turn);
    let pid = d.project_id_by_name("scratch").unwrap();
    let started = cs::start(&d, "scratch", "brian").unwrap();
    let sid = sid_of(&started);
    assert_eq!(started["session"]["created"], true);
    let row = d.store.owner_session(sid).unwrap().unwrap();
    assert_eq!(row.kind, "ci-setup");
    assert_eq!((row.task, row.project), (None, Some(pid.0)));
    let again = cs::start(&d, "scratch", "brian").unwrap();
    assert_eq!(
        (sid_of(&again), again["session"]["created"].clone()),
        (sid, json!(false))
    );

    wait_idle(&d, sid);
    let w = d.world().unwrap();
    let titles: Vec<&str> = w.tasks.values().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, vec!["Connect CI to MASON"]);
    let items = setup_session::progress(
        &d,
        mason_adapter_api::contract::setup_steps(cs::SETUP.step),
        &d.store.owner_session(sid).unwrap().unwrap(),
    );
    assert_eq!(
        items,
        [
            ("inventory", "done"),
            ("decisions", "pending"),
            ("tasks_filed", "doing"),
            ("connected", "pending"),
            ("first_reading", "pending"),
        ]
        .map(|(a, b)| (a, b.to_string()))
    );
    assert!(d
        .store
        .owner_messages(sid, 0)
        .unwrap()
        .iter()
        .any(|m| m.text == "CI setup started for scratch"));

    // It ends by idle_end_h like any owner session, and open brings the same conversation back.
    let before = ids(&d, sid);
    let ended = us::end_idle(&d, now_ms() + 25 * 3_600_000);
    assert_eq!(ended, vec![sid]);
    let opened = cs::open(&d, "scratch", "brian").unwrap();
    assert_eq!(sid_of(&opened), sid);
    assert_eq!(d.store.owner_session(sid).unwrap().unwrap().state, "open");
    assert!(ids(&d, sid).starts_with(&before));
}

#[test]
fn a_filing_selfguard_refuses_makes_no_task() {
    let gate = tempfile::tempdir().unwrap();
    let gate_file = gate.path().join("go");
    let hold = json!([{"sh": crate::support::gate_loop(&gate_file, "0.05")}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"ci-setup": [[{"say": "ready"}]], "explore": [hold]}}),
    );
    s.write_project("scratch", "true", "[self]\nmax_open = 1\n");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    // One self-task is open, which is the whole allowance.
    file_task_as(
        &d,
        "A self task",
        "Hold.",
        false,
        TrustSource::OwnerAgent,
        false,
    );
    let sid = sid_of(&cs::start(&d, "scratch", "brian").unwrap());
    wait_idle(&d, sid);
    let before = d.world().unwrap().tasks.len();
    let code = json!({"kind": "code", "title": "Connect CI", "body": "Do it."});
    let e = cs::file_task(&d, sid, &code).unwrap_err();
    assert!(e.contains("self-tasks are open"), "{e}");
    assert_eq!(d.world().unwrap().tasks.len(), before);
    let said = d.store.owner_messages(sid, 0).unwrap();
    assert!(said.iter().any(|m| m.text.contains("filing refused")));
    std::fs::write(&gate_file, "").unwrap();
}

#[test]
fn only_the_owner_starts_one_and_only_for_a_known_project() {
    let (_s, d) = world("", json!([{"say": "ready"}]));
    assert_eq!(cs::start(&d, "nope", "brian").unwrap_err().0, 404);
    assert_eq!(cs::open(&d, "scratch", "brian").unwrap_err().0, 404);
    for action in ["start", "open"] {
        let path = format!("/projects/scratch/ci/setup/{action}");
        let (code, body) = post(&d, "mallory", &path);
        assert_eq!(code, 403, "{body}");
    }
    assert!(d.store.all_owner_sessions(None).unwrap().is_empty());
    let (code, body) = post(&d, "brian", "/projects/scratch/ci/setup/start");
    assert_eq!(code, 200, "{body}");
    wait_idle(&d, body["session"]["id"].as_u64().unwrap());
}

#[test]
fn the_seed_names_the_base_branchs_workflows_and_open_tasks() {
    let (s, d) = world("", json!([{"say": "ready"}]));
    s.push_files(
        &[(
            ".github/workflows/ci.yml",
            "name: Build and test\non:\n  push:\n    branches: [main]\njobs: {}\n",
        )],
        "Add CI",
    );
    // The clone's view of the base branch, which the seed reads.
    sh(&s.repo, &["fetch", "-q", "origin"]);
    file_task_as(
        &d,
        "An open task",
        "Do it.",
        false,
        TrustSource::Owner,
        true,
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let seed = cs::seed(&d, d.project(pid).unwrap());
    assert!(
        seed.contains(
            "- .github/workflows/ci.yml (name: Build and test): runs on pushes to main or pull \
             requests into it: yes"
        ),
        "{seed}"
    );
    assert!(seed.contains("An open task"), "{seed}");
    assert!(
        !seed.contains("{test_cmd}") && !seed.contains("{project}"),
        "{seed}"
    );
}

// ---- connect_ci (task 4597) ------------------------------------------------------------------

const TOKEN: &str = "ghp_fetch_test_token_0123456789";

/// A project whose remote reads as `o/r` on GitHub and whose `[tracker]` holds a token reference for it, against a fake GitHub.
struct Connect {
    s: Scratch,
    d: Arc<Daemon>,
    fake: Fake,
    sid: u64,
}

fn connect_world(tracker: bool, definition: &str, turns: Value) -> Connect {
    let fake = Fake::start();
    let s = Scratch::new("true", json!({"steps": {"ci-setup": turns}}));
    let token = fake.dir.path().join("token");
    // The fake's address, as `[ci] api` will carry it.
    let section = fake.ci_section();
    let api = section
        .lines()
        .find_map(|l| l.strip_prefix("api = "))
        .unwrap()
        .to_string();
    let extra = if tracker {
        format!(
            "# the tracker of this project\n[tracker]\nkind = \"github\"\napi = {api}\n\
             repo = \"o/r\"\ntoken = \"file:{}\"\n",
            token.display()
        )
    } else {
        "# no token reference here\n".to_string()
    };
    s.write_project("scratch", "true", &extra);
    if !definition.is_empty() {
        s.push_files(&[(".mason/mason.toml", definition)], "Watch CI");
        sh(&s.repo, &["fetch", "-q", "origin"]);
    }
    // Nothing fetches from GitHub here: the proxy refuses it.
    sh(
        &s.repo,
        &["config", "remote.origin.proxy", "http://127.0.0.1:1"],
    );
    let url = "https://github.com/o/r.git";
    sh(&s.repo, &["remote", "set-url", "origin", url]);
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let sid = sid_of(&cs::start(&d, "scratch", "brian").unwrap());
    wait_idle(&d, sid);
    Connect { s, d, fake, sid }
}

impl Connect {
    fn file(&self) -> String {
        std::fs::read_to_string(self.s.config_dir.join("projects/scratch.toml")).unwrap()
    }

    fn has_ci(&self) -> bool {
        let pid = self.d.project_id_by_name("scratch").unwrap();
        self.d.project(pid).unwrap().services.ci.is_some()
    }

    /// The owner (or `who`) sends `text`, answering `card`; waits for the turn that follows.
    fn say(&self, who: &str, text: &str, card: Option<u64>) {
        let turns = self.turns();
        us::post_answering(&self.d, self.sid, text, who, card).unwrap();
        wait_for("the reply to the message", 60, || {
            self.turns() > turns
                && self.d.store.owner_session(self.sid).unwrap().unwrap().state == "open"
        });
    }

    fn turns(&self) -> u32 {
        self.d.store.owner_session(self.sid).unwrap().unwrap().turns
    }

    /// The ids of the proposal cards, oldest first.
    fn proposals(&self) -> Vec<u64> {
        let rows = self.d.store.owner_messages(self.sid, 0).unwrap();
        rows.iter()
            .filter(|m| m.kind == "choices" && m.meta.contains("connect_ci"))
            .map(|m| m.id)
            .collect()
    }

    fn chat(&self) -> String {
        let rows = self.d.store.owner_messages(self.sid, 0).unwrap();
        rows.iter()
            .map(|m| format!("{} {}\n", m.text, m.meta))
            .collect()
    }

    fn progress(&self, step: &str) -> String {
        let row = self.d.store.owner_session(self.sid).unwrap().unwrap();
        ci_connect::progress(&self.d, &row)
            .into_iter()
            .find(|(n, _)| *n == step)
            .unwrap()
            .1
    }

    fn card_setup(&self) -> CiSetup {
        let world = self.d.world().unwrap();
        let view = Ctx::new(&self.d, &world)
            .view(ViewKind::Projects, "", 0, "", 0, 0)
            .and_then(|v| v.body);
        match view {
            Some(mason_protocol::view::Body::Projects(mut p)) => {
                p.cards.remove(0).ci.unwrap().setup()
            }
            other => panic!("no projects view: {other:?}"),
        }
    }
}

fn propose_turn() -> Value {
    json!([
        {"call": {"tool": "connect_ci", "args": {"workflow": "ci.yml"}}},
        {"say": "Connect CI"}
    ])
}

#[test]
fn connect_writes_the_ci_section_only_after_the_owner_chooses_it() {
    let other = json!([
        {"call": {"tool": "offer_choices", "args": {"question": "Unrelated?",
            "options": [{"label": "Connect CI"}, {"label": "No"}], "recommended": 0}}},
        {"say": "Asked."}
    ]);
    let c = connect_world(
        true,
        "",
        json!([propose_turn(), other, [{"say": "ok"}], [{"say": "ok"}], [{"say": "done"}]]),
    );
    // The agent's call and its own words changed nothing.
    let before = c.file();
    assert!(!before.contains("[ci]"), "{before}");
    let card = c.proposals()[0];
    let chat = c.chat();
    assert!(chat.contains("+ kind = \"github-actions\""), "{chat}");
    assert!(!chat.contains(TOKEN), "{chat}");
    // A message that is not from the owner applies nothing, and neither does the owner's click
    // on another card that happens to offer the same words.
    let _ = us::post_answering(&c.d, c.sid, "Connect CI", "mallory", Some(card));
    wait_idle(&c.d, c.sid);
    let others =
        c.d.store
            .owner_messages(c.sid, 0)
            .unwrap()
            .iter()
            .filter(|m| m.kind == "choices" && !m.meta.contains("connect_ci"))
            .map(|m| m.id)
            .next_back()
            .expect("the agent's own card");
    c.say("brian", "Connect CI", Some(others));
    // Typed words answer the newest card only, which is not the proposal.
    c.say("brian", "Connect CI", None);
    assert_eq!(c.file(), before);
    assert!(!c.has_ci());

    c.say("brian", "Connect CI", Some(card));
    let after = c.file();
    assert!(after.starts_with(&before), "{after}");
    assert!(after.contains("# the tracker of this project"), "{after}");
    for line in [
        "[ci]",
        "kind = \"github-actions\"",
        "repo = \"o/r\"",
        "poll_s = 60",
        "workflow = \"ci.yml\"",
    ] {
        assert!(after.contains(line), "{line}: {after}");
    }
    assert!(c.has_ci(), "loaded without a restart");
    assert_eq!(c.progress("connected"), "done");
}

#[test]
fn connect_refuses_when_the_runs_cannot_be_read_and_writes_nothing() {
    let none = connect_world(false, "", json!([propose_turn()]));
    assert!(none.proposals().is_empty());
    assert!(
        none.chat().contains("no token reference for o/r"),
        "{}",
        none.chat()
    );
    assert!(!none.file().contains("[ci]"));

    let c = connect_world(true, "", json!([[{"say": "ready"}], propose_turn()]));
    c.fake.put("runs-floor-fault", "status:403");
    let before = c.file();
    c.say("brian", "Connect it", None);
    assert!(c.proposals().is_empty());
    let chat = c.chat();
    let reference = format!("file:{}", c.fake.dir.path().join("token").display());
    assert!(chat.contains("CI not connected"), "{chat}");
    assert!(chat.contains(&reference), "{chat}");
    assert!(!chat.contains(TOKEN), "{chat}");
    assert_eq!(c.file(), before);
    assert!(!c.has_ci());
}

#[test]
fn connect_never_replaces_a_ci_section_or_applies_a_stale_proposal() {
    let c = connect_world(
        true,
        "",
        json!([propose_turn(), [{"say": "ok"}], [{"say": "ok"}], [{"say": "ok"}]]),
    );
    let path = c.s.config_dir.join("projects/scratch.toml");
    let first = c.proposals()[0];
    // The registration changes after the preview: a new preview, nothing written.
    let edited = format!("# edited after the preview\n{}", c.file());
    std::fs::write(&path, &edited).unwrap();
    c.say("brian", "Connect CI", Some(first));
    assert_eq!(c.file(), edited);
    let cards = c.proposals();
    assert_eq!(cards.len(), 2, "{}", c.chat());
    // The older proposal applies nothing.
    c.say("brian", "Connect CI", Some(first));
    assert_eq!(c.file(), edited);

    // A [ci] the owner wrote meanwhile stays, from the chat and from the terminal.
    let theirs =
        format!("{edited}\n[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\n");
    std::fs::write(&path, &theirs).unwrap();
    c.say("brian", "Connect CI", Some(cards[1]));
    assert_eq!(c.file(), theirs);
    let e = ci_connect::connect(&c.d, "scratch", "brian", &Principal::OwnerLocal).unwrap_err();
    assert_eq!(e.0, 409, "{}", e.1);
    let e = ci_connect::propose(&c.d, c.sid, &json!({})).unwrap_err();
    assert!(e.contains("already"), "{e}");
    assert_eq!(c.file(), theirs);
}

#[test]
fn the_first_reading_ends_the_setup_on_the_card() {
    let definition = format!("{}\n[watch.ci]\nenabled = true\n", support::lw::def());
    let c = connect_world(true, &definition, json!([propose_turn()]));
    let run = json!([{"id": 7, "name": "CI", "head_sha": "abc", "status": "completed",
        "conclusion": "success", "event": "push", "created_at": "2026-12-01T00:00:00Z",
        "html_url": "https://github.com/o/r/actions/runs/7"}]);
    c.fake.put("runs.json", run.to_string());
    c.fake.put(
        "jobs-7.json",
        json!([{"id": 70, "name": "linux", "status": "completed", "conclusion": "success"}])
            .to_string(),
    );
    assert_eq!(c.card_setup(), CiSetup::SettingUp);
    // From the terminal, owner only.
    let agent = Principal::Agent { run: 1, task: 1 };
    let e = ci_connect::connect(&c.d, "scratch", "brian", &agent).unwrap_err();
    assert_eq!(e.0, 403);
    ci_connect::connect(&c.d, "scratch", "brian", &Principal::OwnerLocal).unwrap();
    assert!(c.has_ci());
    assert_eq!(c.progress("connected"), "done");

    let pid = c.d.project_id_by_name("scratch").unwrap();
    let rules =
        c.d.current_def(pid)
            .watch_ci
            .clone()
            .expect("the watch is on");
    let section = c.fake.ci_section();
    let api = section
        .lines()
        .find_map(|l| l.strip_prefix("api = "))
        .unwrap()
        .trim_matches('"');
    let token = TokenRef::File(c.fake.dir.path().join("token"));
    let gh = GitHub::new(Arc::new(Curl::default()), api, "o/r", token);
    mason_daemon::ci_watch::pass(&c.d, pid, &rules, &gh, now_ms()).unwrap();
    assert_eq!(c.progress("first_reading"), "done");
    assert_eq!(
        c.d.store.owner_session(c.sid).unwrap().unwrap().state,
        "open"
    );
    assert_eq!(c.card_setup(), CiSetup::Configured);
}
