// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1382: a plan's size is checked between explore and develop. A real daemon; the fake
//! agent plays the explorer, the critic and the developer. Nothing here asserts a duration.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::*;

const DEF: &str = r#"schema = 1
start = "explore"

[step.explore]
type = "agent"
category = "exploring"
next = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
command = "true"
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"
"#;

/// A plan naming 30 files, over the default limit of 25.
fn big_plan(rec: &Path, n: u32) -> Value {
    let files: Vec<String> = (0..30).map(|i| format!("src/f{i}.rs")).collect();
    json!([
        {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {}/explore{n}.txt", rec.display())},
        {"sh": format!("while [ ! -f {}/go ] && kill -0 {owner} 2>/dev/null; do sleep 0.05; done", rec.display(), owner = std::process::id())},
        {"call": {"tool": "submit_plan", "args": {
            "summary": "a large change", "files": files, "approach": "1. write it all",
            "acceptance_criteria": [{"criterion": "it works", "check": "test it_works"}]}}}
    ])
}

fn critique(args: Value) -> Value {
    json!([{"call": {"tool": "submit_critique", "args": args}}])
}

fn split() -> Value {
    critique(
        json!({"estimated_minutes": 600, "verdict": "split", "subtasks": [
        {"title": "Part one", "body": "do the first half"},
        {"title": "Part two", "body": "do the second half"}]}),
    )
}

fn send_back(why: &str) -> Value {
    critique(json!({"estimated_minutes": 600, "verdict": "explore", "reasons": [why]}))
}

/// `develop_turn`, reporting on the plan's one criterion.
fn develop() -> Value {
    let mut turn = develop_turn();
    turn[1]["call"]["args"]["criteria"] = json!([{"status": "met", "evidence": "hello.txt"}]);
    turn
}

struct World {
    s: Scratch,
    d: Arc<mason_daemon::Daemon>,
    task: TaskId,
    rec: tempfile::TempDir,
}

impl World {
    /// A daemon with the critic in `mode` (`None`: not configured), and one task whose
    /// explorer waits until [`World::go`].
    fn new(mode: Option<&str>, critiques: Vec<Value>) -> World {
        let rec = tempfile::tempdir().unwrap();
        let explores = vec![big_plan(rec.path(), 1), big_plan(rec.path(), 2)];
        let mut steps = json!({"explore": explores, "develop": [develop()]});
        if !critiques.is_empty() {
            steps["critique"] = json!(critiques);
        }
        let s = Scratch::new("true", json!({ "steps": steps }));
        let critic = mode.map_or(String::new(), |m| format!("[critic]\nmode = \"{m}\"\n"));
        s.write_project(
            "scratch",
            "true",
            &format!("auto_retry = false\ntest_reruns = 0\n{critic}"),
        );
        s.push_files(&[(".mason/mason.toml", DEF)], "project setup");
        let d = s.start();
        let task = file_task(&d, "Large");
        World { s, d, task, rec }
    }

    fn go(&self) {
        std::fs::write(self.rec.path().join("go"), "").unwrap();
    }

    fn file(&self, name: &str) -> PathBuf {
        self.d.task_dir(self.task).join(name)
    }

    fn critiqued(&self) -> bool {
        let dir = self.s.script.parent().unwrap();
        std::fs::read_dir(dir).unwrap().flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("script.json.critique.")
        })
    }

    fn tasks(&self) -> Vec<Task> {
        let mut v: Vec<Task> = self.d.world().unwrap().tasks.values().cloned().collect();
        v.sort_by_key(|t| t.id.0);
        v
    }
}

#[test]
fn off_starts_no_critique_and_goes_on_to_develop() {
    let w = World::new(None, vec![split()]);
    w.go();
    wait_state(&w.d, w.task, State::Landed, 600);
    assert!(w.file("plan.json").exists());
    assert!(!w.file("critic.json").exists());
    assert!(!w.critiqued());
    assert_eq!(steps_run(&w.d, w.task)[..2], ["explore", "develop"]);
    assert_eq!(w.tasks().len(), 1);
}

#[test]
fn shadow_records_the_score_and_changes_nothing() {
    let w = World::new(Some("shadow"), vec![split()]);
    w.go();
    wait_state(&w.d, w.task, State::Landed, 600);
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(w.file("critic.json")).unwrap()).unwrap();
    assert_eq!(v["action"], "split", "{v}");
    assert_eq!(v["size"]["files"], 30, "{v}");
    assert_eq!(v["critique"]["estimated_minutes"], 600, "{v}");
    assert_eq!(steps_run(&w.d, w.task)[..2], ["explore", "develop"]);
    assert_eq!(w.tasks().len(), 1);
    let log = std::fs::read_to_string(w.file("critic-log.jsonl")).unwrap();
    let line: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(line["predicted_minutes"], 600, "{line}");
    assert_eq!(line["outcome"], "submitted", "{line}");
    assert!(line["actual_working_minutes"].is_u64(), "{line}");
}

#[test]
fn active_splits_an_oversized_plan_before_develop_starts() {
    let w = World::new(Some("active"), vec![split()]);
    // Something already waits on the task: it must wait for the last part instead.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    w.d.emit(EventKind::TaskFiled {
        project: pid,
        title: "Dependent".into(),
        body: "after the large one".into(),
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![w.task],
        not_before: None,
    })
    .unwrap();
    w.go();
    wait_state(&w.d, w.task, State::Landed, 600);
    let parent = task_of(&w.d, w.task);
    assert_eq!(parent.landed, Some(LandedOutcome::ClosedNoChange));
    assert_eq!(steps_run(&w.d, w.task), ["explore"]);
    let tasks = w.tasks();
    assert_eq!(tasks.len(), 4, "{tasks:?}");
    let (dependent, one, two) = (&tasks[1], &tasks[2], &tasks[3]);
    assert_eq!(
        (one.title.as_str(), two.title.as_str()),
        ("Part one", "Part two")
    );
    assert!(one.blockers.is_empty());
    assert_eq!(two.blockers.iter().copied().collect::<Vec<_>>(), [one.id]);
    assert_eq!(
        dependent.blockers.iter().copied().collect::<Vec<_>>(),
        [two.id]
    );
    for part in [one, two] {
        assert_eq!(part.state, State::Proposed);
        assert_eq!(part.trust, TrustSource::OwnerAgent);
        assert!(!part.explored);
    }
    assert!(one.body.contains("do the first half"), "{}", one.body);
    let note =
        w.d.store
            .read_since(0, 1000)
            .unwrap()
            .into_iter()
            .find_map(|e| match e.event.kind {
                EventKind::ClosedNoChange { task, reason } if task == w.task => Some(reason),
                _ => None,
            })
            .unwrap();
    assert!(
        note.contains(&format!("#{}, #{}", one.id.0, two.id.0)),
        "{note}"
    );
}

#[test]
fn active_sends_a_plan_back_to_explore_with_the_reasons_only_once() {
    let w = World::new(
        Some("active"),
        vec![send_back("WHICH-API"), send_back("STILL-UNSURE")],
    );
    w.go();
    wait_state(&w.d, w.task, State::Landed, 600);
    assert_eq!(task_of(&w.d, w.task).landed, Some(LandedOutcome::Merged));
    assert_eq!(
        steps_run(&w.d, w.task)[..3],
        ["explore", "explore", "develop"]
    );
    let reasons: Vec<String> =
        w.d.store
            .read_since(0, 1000)
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.event.kind {
                EventKind::ExplorationRequested { reason, .. } => Some(reason),
                _ => None,
            })
            .collect();
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(reasons[0].contains("WHICH-API"), "{reasons:?}");
    let again = std::fs::read_to_string(w.rec.path().join("explore2.txt")).unwrap();
    assert!(again.contains("- WHICH-API"), "{again}");
}

#[test]
fn a_critique_with_no_answer_changes_nothing() {
    // The fake has no "critique" turns, so the session ends without submitting.
    let w = World::new(Some("active"), vec![]);
    w.go();
    wait_state(&w.d, w.task, State::Landed, 600);
    assert!(!w.file("critic.json").exists());
    assert_eq!(steps_run(&w.d, w.task)[..2], ["explore", "develop"]);
    assert_eq!(w.tasks().len(), 1);
}
