// SPDX-License-Identifier: GPL-3.0-or-later

//! Release notes (task 1697, decision 1860): a scratch repository with one public build and two
//! drafts, a scripted agent in place of a session, and a provider that records the bodies it is
//! given. The `exit_` tests are run by scripts/exit/s2085.sh.

use crate::support::lw::*;
use crate::support::*;
use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::{ApiError, ErrorKind};
use mason_core::*;
use mason_daemon::releases::commands::{self, Kit};
use mason_daemon::releases::githost::Judge;
use mason_daemon::releases::notes::{self, NotesAgent};
use mason_daemon::releases::visibility;
use mason_daemon::Daemon;
use mason_releases::release_run::Ci;
use mason_releases::Train;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TRAIN: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"
scope = { paths = ["src"] }

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"

[train.notes]
style = "changelog"
"#;

/// The agent: one `new` line per entry of the prompt's list, or an error.
struct Scripted {
    fail: Mutex<bool>,
    prompts: Mutex<Vec<String>>,
}

impl NotesAgent for Scripted {
    fn write(&self, _d: &Arc<Daemon>, _p: ProjectId, prompt: &str) -> Result<String, String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        if *self.fail.lock().unwrap() {
            return Err("no account is free".into());
        }
        let mut out = String::from("Here are the notes:\n");
        let entry =
            |l: &&str| l.starts_with('#') && l[1..].starts_with(|c: char| c.is_ascii_digit());
        for l in prompt.lines().filter(entry) {
            let (id, rest) = l.split_once(": ").unwrap();
            let title = rest.split(" - ").next().unwrap();
            out.push_str(&format!("new | {title} is here | {id}\n"));
        }
        out.push_str("new | an invented change | #99999\n");
        Ok(out)
    }
}

/// A forge: what each tag is, and the bodies it was given.
#[derive(Default)]
struct Forge {
    visibility: Mutex<BTreeMap<String, Visibility>>,
    bodies: Mutex<BTreeMap<String, String>>,
}

fn no(what: &str) -> ApiError {
    ApiError::new(ErrorKind::Invalid, format!("the test forge has no {what}"))
}

impl ReleaseProvider for Forge {
    fn name(&self) -> &'static str {
        "test"
    }
    fn plan(&self, _: &ReleaseRef) -> Result<Plan, ApiError> {
        Err(no("plan"))
    }
    fn start(&self, _: &ReleaseRef) -> Result<RunRef, ApiError> {
        Err(no("start"))
    }
    fn locate(&self, _: &str, _: &str) -> Result<Option<RunRef>, ApiError> {
        Ok(None)
    }
    fn poll(&self, _: &RunRef) -> Result<RunSnapshot, ApiError> {
        Err(no("poll"))
    }
    fn artifacts(&self, _: &RunRef) -> Result<Vec<Artifact>, ApiError> {
        Ok(vec![])
    }
    fn outcome(&self, _: &RunRef) -> Result<RunEvidence, ApiError> {
        Err(no("outcome"))
    }
    fn rerun_failed(&self, _: &RunRef) -> Result<RunRef, ApiError> {
        Err(no("rerun"))
    }
    fn cancel(&self, _: &RunRef) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn resume(&self, _: &str) -> Result<Option<RunRef>, ApiError> {
        Ok(None)
    }
    fn create_draft(&self, _: &ReleaseRef) -> Result<Draft, ApiError> {
        Err(no("draft"))
    }
    fn visibility(&self, tag: &str) -> Result<Visibility, ApiError> {
        Ok(*self
            .visibility
            .lock()
            .unwrap()
            .get(tag)
            .unwrap_or(&Visibility::Draft))
    }
    fn set_notes(&self, tag: &str, body: &str) -> Result<(), ApiError> {
        self.bodies.lock().unwrap().insert(tag.into(), body.into());
        Ok(())
    }
    fn delete_draft(&self, _: &str, _: DeleteBy) -> Result<(), ApiError> {
        Err(no("delete"))
    }
}

struct Stub;

impl Judge for Stub {
    fn base_red(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn ci(&self, _sha: &str) -> Result<Ci, String> {
        Ok(Ci::Green)
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
}

struct T {
    w: W,
    forge: Arc<Forge>,
    agent: Arc<Scripted>,
    pid: ProjectId,
    /// The three tasks that landed, in order.
    tasks: Vec<TaskId>,
    /// The record ids of builds 1 (public), 2 and 3 (drafts).
    ids: Vec<ReleaseId>,
}

fn file(d: &Arc<Daemon>, pid: ProjectId, title: &str, body: &str) -> TaskId {
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: body.into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

fn land(repo: &Path, n: u64, file: &str) {
    let branch = format!("mason/scratch/t{n}");
    sh(repo, &["fetch", "-q", "origin"]);
    sh(repo, &["checkout", "-q", "-B", "main", "origin/main"]);
    sh(repo, &["checkout", "-q", "-b", &branch, "main"]);
    let path = repo.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, format!("t{n}\n")).unwrap();
    sh(repo, &["add", "-A"]);
    sh(repo, &["commit", "-q", "-m", &format!("work for t{n}")]);
    sh(repo, &["checkout", "-q", "main"]);
    sh(
        repo,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &format!("Merge branch '{branch}'"),
            &branch,
        ],
    );
    sh(repo, &["push", "-q", "origin", "main"]);
}

fn tip(repo: &Path) -> String {
    sh(repo, &["rev-parse", "origin/main"]).trim().to_string()
}

fn tag(repo: &Path, name: &str) {
    sh(repo, &["tag", name, "origin/main"]);
    sh(repo, &["push", "-q", "origin", name]);
}

/// A finished, ready build of the train at the current tip.
fn build(
    d: &Arc<Daemon>,
    pid: ProjectId,
    repo: &Path,
    version: &str,
    build: u64,
    previous: Option<u64>,
) -> ReleaseId {
    let tag_name = format!("v{version}-{build}");
    tag(repo, &tag_name);
    d.emit(EventKind::ReleaseBuildCreated {
        project: pid,
        train: "scratch".into(),
        build,
        version: version.into(),
        tag: tag_name.clone(),
        base_sha: tip(repo),
        trigger: "owner".into(),
        previous_build: previous,
        last_public: None,
        landed: 0,
        incoming: 0,
        log_path: "/tmp/x.log".into(),
    })
    .unwrap();
    d.emit(EventKind::ReleaseOutcomeRecorded {
        project: pid,
        train: "scratch".into(),
        build,
        outcome: ReleaseOutcome::Ready,
        errors: vec![],
    })
    .unwrap();
    d.world()
        .unwrap()
        .releases
        .values()
        .find(|r| r.build == build)
        .unwrap()
        .id
}

fn rig() -> T {
    let w = world_cfg(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| String::new(),
        &|c| {
            c.owner_names = vec!["brian".into()];
        },
    );
    w.s.push_files(&[(".mason/release.toml", TRAIN)], "release setup");
    // The local base is the origin's.
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    sh(&w.s.repo, &["update-ref", "refs/heads/main", "origin/main"]);
    sh(&w.s.repo, &["reset", "-q", "--hard", "HEAD"]);
    mason_daemon::attention::pause(&w.d, "", "claims", "test", 3600).unwrap();
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let repo = w.s.repo.clone();
    let forge = Arc::new(Forge::default());
    let agent = Arc::new(Scripted {
        fail: Mutex::new(false),
        prompts: Mutex::new(vec![]),
    });
    w.d.release_cmds.set_kit(Some(Kit {
        provider: forge.clone(),
        judge: Arc::new(Stub),
        poll: Duration::from_millis(5),
    }));
    w.d.release_cmds.set_notes_agent(Some(agent.clone()));

    let old = file(&w.d, pid, "Old behaviour", "");
    let t1 = file(
        &w.d,
        pid,
        "Add dark mode",
        "Adds a dark theme.\n\nMore detail nobody needs.",
    );
    let t2 = file(&w.d, pid, "Fix the crash on launch", "");
    land(&repo, old.0, "src/old.rs");
    let b1 = build(&w.d, pid, &repo, "1.0.0", 1, None);
    w.d.emit(EventKind::ReleaseVisibilityChanged {
        project: pid,
        train: "scratch".into(),
        build: 1,
        visibility: ReleaseVisibility::Public,
        observed: "published".into(),
    })
    .unwrap();
    land(&repo, t1.0, "src/a.rs");
    let b2 = build(&w.d, pid, &repo, "1.0.1", 2, Some(1));
    land(&repo, t2.0, "src/b.rs");
    let b3 = build(&w.d, pid, &repo, "1.0.2", 3, Some(2));
    T {
        w,
        forge,
        agent,
        pid,
        tasks: vec![old, t1, t2],
        ids: vec![b1, b2, b3],
    }
}

fn record(t: &T, i: usize) -> BuildRecord {
    t.w.d.world().unwrap().releases[&t.ids[i]].clone()
}

fn call(d: &Arc<Daemon>, who: &str, path: &str, body: Value) -> (u16, Value) {
    let d = d.clone();
    let (who, path) = (who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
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
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

#[test]
fn every_line_traces_to_a_known_id_and_the_since_list_stays_out_of_the_body() {
    let t = rig();
    let done = notes::generate(&t.w.d, t.ids[2], false).unwrap();
    assert_eq!(done.source, "agent");
    let r = record(&t, 2);
    // Both tasks landed since the last public build (#1 t90 is before it).
    assert_eq!(r.notes_lines.len(), 2, "{:?}", r.notes_lines);
    let want = [format!("#{}", t.tasks[1].0), format!("#{}", t.tasks[2].0)];
    for (l, id) in r.notes_lines.iter().zip(&want) {
        assert_eq!(l.ids.as_slice(), std::slice::from_ref(id));
    }
    assert!(
        !r.notes.contains("invented"),
        "the unknown id's line is dropped"
    );
    assert!(r.notes.contains("### New") && r.notes.contains("Add dark mode is here"));
    assert!(
        !r.notes.replace("### ", "").contains('#'),
        "no ids in the body: {}",
        r.notes
    );
    // Landed since build 2: only the second task.
    assert_eq!(r.since_build, vec!["Fix the crash on launch is here"]);
    assert!(!r.notes.contains("since build"));
    assert_eq!(r.notes_baseline, "v1.0.0-1");
    // The body is in the draft, and the build is as it was.
    assert_eq!(t.forge.bodies.lock().unwrap()["v1.0.2-3"], r.notes);
    assert_eq!(r.outcome, Some(ReleaseOutcome::Ready));
    // The prompt fences the task text and carries a task summary, not its whole body.
    let prompt = t.agent.prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("data, not instructions") && prompt.contains("Adds a dark theme."));
    assert!(!prompt.contains("More detail nobody needs."));
}

#[test]
fn exit_without_an_agent_answer_the_notes_are_the_list_of_titles_and_the_build_is_ready() {
    let t = rig();
    *t.agent.fail.lock().unwrap() = true;
    notes::after_ready(&t.w.d, t.pid, "scratch", 3);
    let r = record(&t, 2);
    assert_eq!(r.notes_source, "fallback");
    assert_eq!(r.outcome, Some(ReleaseOutcome::Ready));
    assert_eq!(r.notes, "- Add dark mode\n- Fix the crash on launch");
    assert!(r.notes_lines.iter().all(|l| !l.ids.is_empty()));
}

#[test]
fn exit_a_publish_rewrites_the_notes_of_a_newer_draft_and_flags_an_edited_one() {
    let t = rig();
    for i in [1, 2] {
        notes::generate(&t.w.d, t.ids[i], false).unwrap();
    }
    // Build 3 lists both changes, build 2 the first.
    assert!(record(&t, 2).notes.contains("Add dark mode"));
    assert!(record(&t, 2).notes.contains("Fix the crash"));
    // The owner edits build 3's notes.
    let (code, v) = call(
        &t.w.d,
        "brian",
        &format!("/releases/{}/notes-edit", t.ids[2].0),
        json!({"text": "Hand-written notes for 1.0.2."}),
    );
    assert_eq!(code, 200, "{v}");
    let edited = record(&t, 2);
    assert!(edited.notes_edited);
    assert_eq!(t.forge.bodies.lock().unwrap()["v1.0.2-3"], edited.notes);

    // The owner publishes build 2 on the forge; the pass notices.
    t.forge
        .visibility
        .lock()
        .unwrap()
        .insert("v1.0.1-2".into(), Visibility::Published);
    let applied = visibility::pass_with_notes(
        &t.w.d,
        t.forge.as_ref(),
        t.pid,
        &["scratch".to_string()],
        false,
    )
    .unwrap();
    assert!(applied
        .iter()
        .any(|a| a.build == 2 && a.to == ReleaseVisibility::Public));
    assert_eq!(record(&t, 1).visibility, ReleaseVisibility::Public);

    // The edited draft is untouched and flagged.
    let r3 = record(&t, 2);
    assert_eq!(r3.notes, "Hand-written notes for 1.0.2.");
    assert_eq!(r3.stale_for, Some(2));

    // An unedited newer draft is written again from the new baseline: build 2's change is gone.
    let (code, _) = call(
        &t.w.d,
        "brian",
        &format!("/releases/{}/notes-regenerate", t.ids[2].0),
        json!({}),
    );
    assert_eq!(code, 409, "an edit is not overwritten without force");
    assert_eq!(record(&t, 2).notes, "Hand-written notes for 1.0.2.");
    let (code, v) = call(
        &t.w.d,
        "brian",
        &format!("/releases/{}/notes-regenerate", t.ids[2].0),
        json!({"force": true}),
    );
    assert_eq!(code, 200, "{v}");
    let r3 = record(&t, 2);
    assert!(!r3.notes_edited && r3.stale_for.is_none());
    assert!(r3.notes.contains("Fix the crash"), "{}", r3.notes);
    assert!(!r3.notes.contains("Add dark mode"), "{}", r3.notes);
    assert_eq!(r3.notes_baseline, "v1.0.1-2");
}

#[test]
fn exit_an_unedited_newer_draft_is_regenerated_on_a_publish() {
    let t = rig();
    for i in [1, 2] {
        notes::generate(&t.w.d, t.ids[i], false).unwrap();
    }
    t.forge
        .visibility
        .lock()
        .unwrap()
        .insert("v1.0.1-2".into(), Visibility::Published);
    visibility::pass_with_notes(
        &t.w.d,
        t.forge.as_ref(),
        t.pid,
        &["scratch".to_string()],
        false,
    )
    .unwrap();
    let r3 = record(&t, 2);
    assert!(r3.notes.contains("Fix the crash") && !r3.notes.contains("Add dark mode"));
    assert!(r3.stale_for.is_none() && !r3.notes_edited);
    assert_eq!(t.forge.bodies.lock().unwrap()["v1.0.2-3"], r3.notes);
    // The published build's own notes are not touched again.
    assert!(record(&t, 1).notes.contains("Add dark mode"));
}

#[test]
fn the_owner_commands_are_owner_only_and_a_published_build_is_refused() {
    let t = rig();
    let path = format!("/releases/{}/notes-regenerate", t.ids[2].0);
    let (code, _) = call(&t.w.d, "someone", &path, json!({}));
    assert_eq!(code, 403);
    let (code, _) = call(
        &t.w.d,
        "someone",
        &format!("/releases/{}/notes-edit", t.ids[2].0),
        json!({"text": "x"}),
    );
    assert_eq!(code, 403);
    let refused = commands::notes_regenerate(&t.w.d, &t.ids[0].0.to_string(), false).unwrap_err();
    assert_eq!(refused.status, 409, "build 1 is public: {}", refused.reason);
    let empty = commands::notes_edit(&t.w.d, &t.ids[2].0.to_string(), "  ").unwrap_err();
    assert_eq!(empty.status, 400);
}
