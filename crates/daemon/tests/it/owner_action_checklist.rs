// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2249: an owner-action task carries readable steps and each item's status. Filed through
//! the release setup's `file_task` in a project without `[services.secrets]`: the body names
//! every item and its tick command, the task page says "cant_verify" for each until the owner
//! ticks it, and the last tick closes the task. Nothing waits for a time, only for state.

use crate::owner_actions::{fake_api, Fake};
use crate::support;
use crate::support::release_fake::FakeRelease;
use mason_core::*;
use mason_daemon::releases::commands::{self, DaemonJudge, Kit, StartReq};
use mason_daemon::releases::githost::Judge;
use mason_daemon::{owneraction, release_setup as rs, Daemon};
use mason_releases::Train;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new(
        "true",
        json!({"steps": {"release-setup": [json!([{"say": "ready"}])]}}),
    );
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

fn session(d: &Arc<Daemon>) -> u64 {
    let id = rs::start(d, "scratch", "brian").unwrap()["session"]["id"]
        .as_u64()
        .unwrap();
    wait_for("the setup reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= 1)
    });
    id
}

fn detail(d: &Arc<Daemon>, t: u64) -> mason_protocol::TaskDetailView {
    let w = d.world().unwrap();
    mason_daemon::views::Ctx::new(d, &w)
        .task_detail(t)
        .expect("task detail")
}

fn statuses(d: &Arc<Daemon>, t: u64) -> Vec<(String, String)> {
    detail(d, t)
        .owner_action
        .iter()
        .map(|i| (i.name.clone(), i.status.clone()))
        .collect()
}

#[test]
fn an_owner_action_task_shows_its_items_until_the_last_tick_closes_it() {
    let (_s, d) = world();
    let sid = session(&d);
    let checklist = json!([
        {"name": "SIGNING_KEY", "scope": "repo", "how": "Export the key from the keychain",
         "encode": "base64"},
        {"name": "Publish the draft", "scope": "manual", "how": "Press Publish on the draft",
         "verify": "the release page is public"}
    ]);

    // Without a summary the filing is refused, with what to send.
    let before = d.world().unwrap().tasks.len();
    let e = rs::file_task(
        &d,
        sid,
        &json!({"kind": "owner_action", "title": "Release secrets", "checklist": checklist}),
    )
    .unwrap_err();
    assert!(e.contains("summary"), "{e}");
    assert_eq!(d.world().unwrap().tasks.len(), before);

    let filed = rs::file_task(
        &d,
        sid,
        &json!({"kind": "owner_action", "title": "Release secrets",
                "summary": "The first release signs with this key; only the owner holds it.",
                "checklist": checklist}),
    )
    .unwrap();
    let t: u64 = filed
        .strip_prefix("filed owner-action task #")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{filed}"));

    // The body: the summary, every item, its tick command and the can't-verify note.
    let v = detail(&d, t);
    assert!(
        v.body.starts_with("The first release signs with this key"),
        "{}",
        v.body
    );
    for want in [
        "SIGNING_KEY".to_string(),
        "Publish the draft".to_string(),
        format!("mason task tick {t} <NAME>"),
        "no `[services.secrets]` token".to_string(),
        "Value encoding: base64".to_string(),
    ] {
        assert!(v.body.contains(&want), "{want}\n{}", v.body);
    }
    assert!(!v.body.contains("- Done:"), "{}", v.body);

    // Every item can't be verified: no token can list names here.
    assert_eq!(
        statuses(&d, t),
        vec![
            ("SIGNING_KEY".to_string(), "cant_verify".to_string()),
            ("Publish the draft".to_string(), "cant_verify".to_string()),
        ]
    );
    let first = &v.owner_action[0];
    assert_eq!(
        (first.scope.as_str(), first.encode.as_str(), first.ticked),
        ("repo", "base64", false)
    );
    assert_eq!(
        first.tick_command,
        format!("mason task tick {t} SIGNING_KEY")
    );
    assert!(!first.status_text.is_empty());
    assert_eq!(v.owner_action[1].verify, "the release page is public");

    // The re-check closes nothing; a tick marks its item, the task stays open.
    assert!(owneraction::recheck_all(&d).is_empty());
    owneraction::tick(&d, TaskId(t), "SIGNING_KEY").unwrap();
    assert_eq!(statuses(&d, t)[0].1, "ticked");
    assert_eq!(statuses(&d, t)[1].1, "cant_verify");
    assert_eq!(d.world().unwrap().tasks[&TaskId(t)].state, State::Queued);
    // The JSON view says the same.
    let w = d.world().unwrap();
    let j = owneraction::view(&d, &w, TaskId(t), &w.owner_actions[&TaskId(t)]);
    assert_eq!(j[0]["status"], "ticked", "{j}");
    assert_eq!(j[1]["status"], "cant_verify", "{j}");

    // Ticking the last item closes the task.
    owneraction::tick(&d, TaskId(t), "Publish the draft").unwrap();
    // ... after the grace (#2328), which the test's clock jumps over.
    d.set_clock_ms(d.clock_ms() + d.owner_close_grace_ms() + 1);
    owneraction::close_graced(&d);
    let task = d.world().unwrap().tasks[&TaskId(t)].clone();
    assert_eq!(task.state, State::Landed);
    assert_eq!(task.landed, Some(LandedOutcome::ClosedNoChange));
}

const RELEASE: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "mac"
tag = "v{version}-{build}"
provider = "github-actions"
destinations = [{ kind = "github-draft" }]
secrets = [
  { name = "API_KEY", scope = "repo" },
  { name = "CERT_BASE64", scope = "repo" },
  { name = "PROFILE_BASE64", scope = "env:store" },
]

[train.version]
scheme = "semver"
files = [{ path = "VERSION", pattern = '^(\d+\.\d+\.\d+)$' }]

[train.build]
files = [{ path = "BUILD", pattern = '^(\d+)$' }]

[train.github]
workflows = [{ file = ".github/workflows/release.yml", required = true }]
"#;

const LISTED: [&str; 3] = ["API_KEY", "CERT_BASE64", "PROFILE_BASE64"];

struct Rel {
    _s: Scratch,
    _tok: tempfile::TempDir,
    d: Arc<Daemon>,
    pid: ProjectId,
    fake: Arc<Mutex<Fake>>,
    _server: listener::Listener,
}

impl Drop for Rel {
    fn drop(&mut self) {
        // The kit's judge holds the daemon.
        self.d.release_cmds.set_kit(None);
    }
}

/// A project whose base lists [`LISTED`], on a fake GitHub that has `have`. With a token the
/// loop's first pass is over when this returns (it has listed the names), and the next is an hour
/// away.
fn release_world(token: bool, have: &[&str]) -> Rel {
    let (api, fake, _server) = fake_api();
    fake.lock().unwrap().secrets = have.iter().map(|n| n.to_string()).collect();
    let tok = tempfile::tempdir().unwrap();
    let tf = tok.path().join("token");
    std::fs::write(&tf, "ghp_fake\n").unwrap();
    let extra = if token {
        format!(
            "[services.secrets]\napi = \"{api}\"\nrepo = \"o/r\"\ntoken = \"file:{}\"\n\
             recheck_s = 3600\n",
            tf.display()
        )
    } else {
        String::new()
    };
    let s = Scratch::new("true", json!({"steps": {}}));
    s.push_files(
        &[
            (".mason/release.toml", RELEASE),
            ("VERSION", "0.1.0\n"),
            ("BUILD", "0\n"),
        ],
        "release setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    sh(&s.repo, &["update-ref", "refs/heads/main", "origin/main"]);
    sh(&s.repo, &["reset", "-q", "--hard", "HEAD"]);
    s.write_project("scratch", "true", &extra);
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let pid = d.project_id_by_name("scratch").unwrap();
    if token {
        wait_for("the first look at the names", 60, || {
            fake.lock()
                .unwrap()
                .seen
                .iter()
                .any(|l| l.contains("/environments/store/secrets"))
        });
    }
    Rel {
        _s: s,
        _tok: tok,
        d,
        pid,
        fake,
        _server,
    }
}

impl Rel {
    fn have(&self, names: &[&str]) {
        self.fake.lock().unwrap().secrets = names.iter().map(|n| n.to_string()).collect();
    }

    fn refusal(&self) -> Option<String> {
        let train: Train = mason_releases::parse(RELEASE).unwrap().trains.remove(0);
        let judge = DaemonJudge {
            d: self.d.clone(),
            pid: self.pid,
        };
        judge.secret_missing(&train).unwrap()
    }

    fn checklists(&self) -> Vec<(TaskId, Vec<String>)> {
        let w = self.d.world().unwrap();
        w.owner_actions
            .iter()
            .map(|(id, l)| (*id, l.iter().map(|i| i.name.clone()).collect()))
            .collect()
    }

    fn file(&self, name: &str) -> TaskId {
        let list = owneraction::parse_checklist(
            &json!([{"name": name, "scope": "repo", "how": "add it"}]),
        )
        .unwrap();
        owneraction::file(&self.d, self.pid, "add it", "Needed.", list, vec![]).unwrap()
    }

    fn start(&self, dry_run: bool) -> Result<Value, String> {
        self.d.release_cmds.set_kit(Some(Kit {
            provider: Arc::new(FakeRelease::new()),
            judge: Arc::new(DaemonJudge {
                d: self.d.clone(),
                pid: self.pid,
            }),
            poll: Duration::from_millis(5),
        }));
        let req = StartReq {
            project: "scratch".into(),
            dry_run,
            ..Default::default()
        };
        commands::start(&self.d, &req).map_err(|r| r.reason)
    }
}

#[test]
fn release_gate_refuses_a_listed_secret_no_checklist_names() {
    let r = release_world(true, &LISTED);
    assert_eq!(r.refusal(), None);
    r.have(&["API_KEY", "PROFILE_BASE64"]);
    let why = r.refusal().expect("refused");
    assert!(why.starts_with("missing secret CERT_BASE64 ("), "{why}");
    // A refused real build files the checklist and names it.
    let why = r.start(false).unwrap_err();
    let filed = r.checklists();
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert_eq!(filed[0].1, ["CERT_BASE64"]);
    assert!(
        why.contains("CERT_BASE64") && why.contains(&format!("task #{}", filed[0].0 .0)),
        "{why}"
    );
}

#[test]
fn release_gate_names_every_missing_secret() {
    let r = release_world(true, &LISTED);
    // Ticked while the token may not list, then readable and missing: the tick hides nothing.
    let t = r.file("API_KEY");
    r.fake.lock().unwrap().status = 403;
    owneraction::tick(&r.d, t, "API_KEY").unwrap();
    r.fake.lock().unwrap().status = 200;
    r.have(&[]);
    let why = r.refusal().expect("refused");
    for want in LISTED {
        assert!(why.contains(want), "{want}: {why}");
    }
    assert!(why.contains(&format!("task #{}", t.0)), "{why}");
}

#[test]
fn release_gate_does_not_block_on_names_it_cannot_verify() {
    // No token: only an open checklist that is not ticked refuses, as before.
    let r = release_world(false, &[]);
    assert_eq!(r.refusal(), None);
    let t = r.file("CERT_BASE64");
    let why = r.refusal().expect("an open checklist refuses");
    assert!(
        why == format!("missing secret CERT_BASE64 (task #{})", t.0),
        "{why}"
    );
    owneraction::tick(&r.d, t, "CERT_BASE64").unwrap();
    assert_eq!(r.refusal(), None);
    // A token that may not list, and an outage, block nothing either.
    let r = release_world(true, &LISTED);
    for status in [403, 500] {
        r.fake.lock().unwrap().status = status;
        assert_eq!(r.refusal(), None, "{status}");
        assert_eq!(owneraction::ask_for_release_secrets(&r.d, r.pid), None);
    }
    assert!(r.checklists().is_empty());
}

#[test]
fn missing_release_secrets_file_one_checklist_and_only_once() {
    // The loop files it on its own.
    let r = release_world(true, &["API_KEY"]);
    wait_for("the checklist", 60, || !r.checklists().is_empty());
    let filed = r.checklists();
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert_eq!(filed[0].1, ["CERT_BASE64", "PROFILE_BASE64"]);
    let t = filed[0].0;
    let w = r.d.world().unwrap();
    let items = &w.owner_actions[&t];
    assert_eq!(items[0].encode, "base64");
    assert!(items[0].how.contains("repository o/r"), "{}", items[0].how);
    assert_eq!(items[1].scope.text(), "env:store");
    assert!(
        items[1].how.contains("environment `store`"),
        "{}",
        items[1].how
    );
    let body = &w.tasks[&t].body;
    assert!(body.contains("train(s) mac"), "{body}");
    assert!(body.contains("refused until they are there"), "{body}");

    assert_eq!(owneraction::ask_for_release_secrets(&r.d, r.pid), None);
    assert!(r.start(false).is_err());
    assert_eq!(r.checklists().len(), 1);
}

#[test]
fn a_canceled_secrets_checklist_is_not_filed_again() {
    let r = release_world(true, &LISTED);
    r.have(&["API_KEY", "PROFILE_BASE64"]);
    let t = owneraction::ask_for_release_secrets(&r.d, r.pid).expect("filed");
    r.d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    assert_eq!(owneraction::ask_for_release_secrets(&r.d, r.pid), None);
    let why = r.start(false).unwrap_err();
    assert!(why.contains("CERT_BASE64"), "{why}");
    assert_eq!(r.checklists().len(), 1);
}

#[test]
fn a_dry_run_reports_missing_secrets_and_files_nothing() {
    let r = release_world(true, &LISTED);
    r.have(&[]);
    let v = r.start(true).unwrap();
    let gate = v["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["gate"] == "releasable")
        .unwrap();
    assert_eq!(gate["ok"], false, "{v}");
    let why = gate["reason"].as_str().unwrap();
    for want in LISTED {
        assert!(why.contains(want), "{want}: {why}");
    }
    assert!(r.checklists().is_empty());
}
