// SPDX-License-Identifier: GPL-3.0-or-later

//! `run_workflow` (task 4303): a develop agent starts a listed workflow on its own head,
//! against `fake-github`.

use crate::ci_fetch::Fake;
use crate::support;
use mason_core::*;
use mason_daemon::agentrun::Request;
use mason_daemon::Daemon;
use mason_definition::builtin::BUILTIN;
use mason_definition::AgentRun;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use support::*;

/// A world with `fake-github` as the project's CI and `wgpu.yml` listed on the base branch.
fn world(test_cmd: &str, script: Value) -> (Scratch, Fake) {
    let f = Fake::start();
    let s = Scratch::new(test_cmd, script);
    f.put("origin-path", s.origin.display().to_string());
    s.write_project("scratch", test_cmd, &f.ci_section());
    let def =
        format!("{BUILTIN}\n[ci.agent_runs.\"wgpu.yml\"]\ninputs = {{ dry_run = \"true\" }}\n");
    s.push_files(&[(".mason/mason.toml", &def)], "list wgpu.yml");
    (s, f)
}

/// The run the next dispatch makes, and its jobs.
fn prepare_run(f: &Fake, conclusion: Option<&str>) {
    f.put("dispatch-run.json", run_json(conclusion, "$REF"));
    f.put(
        "jobs-700.json",
        json!([
            {"id": 7001, "name": "linux", "status": "completed", "conclusion": "success"},
            {"id": 7002, "name": "windows", "status": "completed", "conclusion": "failure"},
        ])
        .to_string(),
    );
    f.put("log-7002.txt", "the windows build broke\n");
}

fn run_json(conclusion: Option<&str>, sha: &str) -> String {
    json!({"id": 700, "name": "wgpu", "head_sha": sha, "event": "workflow_dispatch",
           "status": if conclusion.is_some() { "completed" } else { "in_progress" },
           "conclusion": conclusion, "html_url": "https://github.com/o/r/actions/runs/700",
           "created_at": "2026-01-01T00:00:00Z"})
    .to_string()
}

fn read(f: &Fake, name: &str) -> String {
    std::fs::read_to_string(f.dir.path().join(name)).unwrap_or_default()
}

/// Develop: commit, start the workflow, end the turn; resumed, keep the note and submit.
fn script(note: &std::path::Path) -> Value {
    json!({"steps": {"explore": [explore_turn()], "develop": [
        [
            {"sh": TASK_SCRIPT_COMMIT},
            {"call": {"tool": "run_workflow", "args": {"workflow": "wgpu.yml"}}}
        ],
        [
            {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > '{}'", note.display())},
            {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
        ]
    ]}})
}

fn landed(d: &Arc<Daemon>, t: TaskId) -> bool {
    task_of(d, t).landed == Some(LandedOutcome::Merged)
}

#[test]
fn a_listed_workflow_runs_on_the_branch_head_with_the_listed_inputs() {
    let out = tempfile::tempdir().unwrap();
    let note = out.path().join("note");
    let (s, f) = world("true", script(&note));
    prepare_run(&f, Some("failure"));
    let d = s.start();
    let t = file_task(&d, "Add hello");
    wait_for("the task to land", 180, || landed(&d, t));

    let dispatches = read(&f, "dispatch.log");
    let body: Value = serde_json::from_str(dispatches.trim()).expect("one dispatch");
    assert_eq!(body["inputs"], json!({"dry_run": "true"}));
    assert_eq!(body["ref"], format!("mason/agent-run/scratch/t{}-1", t.0));
    let tested = read(&f, "dispatch-refs.log").trim().to_string();
    let said = std::fs::read_to_string(&note).unwrap();
    assert!(said.contains(&format!("tested commit {tested}.")), "{said}");
    assert!(!said.contains("did not test"), "{said}");
    assert!(said.contains("`linux`: success"), "{said}");
    assert!(said.contains("`windows`: failure; log: "), "{said}");
    let log = d.task_dir(t).join("ci/run-700/job-7002.log");
    assert!(said.contains(&log.display().to_string()), "{said}");
    // The run ref is gone once the run is answered.
    assert_eq!(
        sh(&s.origin, &["for-each-ref", "refs/heads/mason/agent-run"]).trim(),
        ""
    );
}

#[test]
fn an_unlisted_workflow_an_unapproved_workflow_edit_and_an_outside_task_are_refused() {
    let (s, f) = world("true", json!({"steps": {}}));
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let wt = s.repo.clone();
    sh(&wt, &["checkout", "-q", "-b", "work"]);
    let commit = |path: &str, text: &str| {
        std::fs::create_dir_all(wt.join(path).parent().unwrap()).unwrap();
        std::fs::write(wt.join(path), text).unwrap();
        sh(&wt, &["add", "-A"]);
        sh(&wt, &["commit", "-q", "-m", path]);
    };
    commit("a.txt", "a");
    let request = |trust| Request {
        d: d.clone(),
        project: d.project(pid).unwrap().clone(),
        listed: BTreeMap::from([(
            "wgpu.yml".to_string(),
            AgentRun {
                inputs: vec![],
                max_per_task: 1,
            },
        )]),
        task: 999,
        run: 1,
        trust,
        wt: wt.clone(),
    };
    let r = request(TrustSource::Owner);
    let card = |file: &str| json!({"options": [{"owner_steps": [{"run": format!("gh workflow run {file} -R o/r")}]}]});

    let e = r.start("release.yml").unwrap_err();
    assert!(
        e.contains("not a workflow") && e.contains("wgpu.yml"),
        "{e}"
    );
    let e = request(TrustSource::Outside).start("wgpu.yml").unwrap_err();
    assert!(e.contains("outside"), "{e}");
    std::fs::write(wt.join("dirty.txt"), "x").unwrap();
    let e = r.start("wgpu.yml").unwrap_err();
    assert!(e.contains("uncommitted"), "{e}");
    std::fs::remove_file(wt.join("dirty.txt")).unwrap();

    let why = r.ask_refusal(&card("wgpu.yml")).expect("refused");
    assert!(why.contains("run_workflow"), "{why}");
    assert_eq!(r.ask_refusal(&card("release.yml")), None);

    for path in [".github/workflows/wgpu.yml", ".mason/extra.toml"] {
        commit(path, "one");
        let e = r.start("wgpu.yml").unwrap_err();
        assert!(e.contains("approve-protected 999"), "{e}");
        // The owner may be asked while MASON would refuse.
        assert_eq!(r.ask_refusal(&card("wgpu.yml")), None);
    }
    assert_eq!(read(&f, "dispatch.log"), "");

    let approve = |by: &str| {
        mason_daemon::submit::record_workflow_approval(
            &d,
            999,
            &wt,
            "origin/main",
            Some("HEAD"),
            by,
        )
        .unwrap()
    };
    // A model's approval is not the owner's.
    approve("reviewer:model");
    assert!(r.start("wgpu.yml").is_err());
    approve("owner");
    commit(".mason/extra.toml", "two");
    let e = r.start("wgpu.yml").unwrap_err();
    assert!(e.contains("approve-protected 999"), "changed since: {e}");
    approve("owner");
    r.start("wgpu.yml").unwrap();
    assert_eq!(read(&f, "dispatch.log").lines().count(), 1);

    commit("b.txt", "b");
    let e = r.start("wgpu.yml").unwrap_err();
    assert!(e.contains("the most it may"), "{e}");
    assert_eq!(read(&f, "dispatch.log").lines().count(), 1);
}

#[test]
fn the_wait_survives_a_restart_and_the_run_is_not_started_twice() {
    let out = tempfile::tempdir().unwrap();
    let note = out.path().join("note");
    let (s, f) = world("true", script(&note));
    prepare_run(&f, None);
    let first = s.masond(&[], &[]);
    wait_for("the daemon to answer", 60, || {
        s.mason(&["status", "--json"]).status.success()
    });
    let added = s.mason(&["task", "add", "Add hello", "--project", "scratch"]);
    assert!(added.status.success(), "{added:?}");
    wait_for("MASON to look at the run", 180, || {
        read(&f, "requests.log").contains("/actions/workflows/wgpu.yml/runs")
    });
    drop(first);
    let _second = s.masond(&[], &[]);
    let sha = read(&f, "dispatch-refs.log").trim().to_string();
    f.put(
        "wf-runs.json",
        format!("[{}]", run_json(Some("success"), &sha)),
    );
    wait_for("the task to land", 180, || {
        s.origin_log().iter().any(|m| m == "add hello")
    });
    assert_eq!(read(&f, "dispatch.log").lines().count(), 1);
    let said = std::fs::read_to_string(&note).unwrap();
    assert!(said.contains(&format!("tested commit {sha}.")), "{said}");
}

#[test]
fn a_green_run_does_not_satisfy_the_test_step() {
    let out = tempfile::tempdir().unwrap();
    let note = out.path().join("note");
    let (s, f) = world("test -f never.txt", script(&note));
    prepare_run(&f, Some("success"));
    let d = s.start();
    let t = file_task(&d, "Add hello");
    wait_for("the test step to have run and been red", 180, || {
        steps_run(&d, t).iter().filter(|n| *n == "develop").count() >= 2
    });
    let said = std::fs::read_to_string(&note).unwrap();
    assert!(said.contains("ended: success"), "{said}");
    assert!(steps_run(&d, t).iter().any(|n| n == "test"));
    assert!(!landed(&d, t));
}

/// A card whose owner step starts `pr-gate.yml`, which nothing lists.
fn gate_card() -> Value {
    json!({"call": {"tool": "ask", "args": {
        "ask": "Should the gate be proved by a run before this lands?",
        "why": "Only a pr-gate.yml run can prove it and no listed workflow does.",
        "options": [
            {"label": "Say wait for the nightly run", "recommended": true},
            {"label": "You start pr-gate.yml on the branch", "owner_steps": [{
                "host": "coordinator",
                "run": "gh workflow run pr-gate.yml -R o/r",
                "why": "start the gate",
                "expect": "a run appears"
            }]}
        ],
        "evidence": ["pr-gate.yml is not listed"],
        "key": "low-risk:gate"
    }}})
}

const GATE: &str = "on:\n  workflow_dispatch:\njobs: {}\n";

/// A task waiting on the gate card, then `then` once answered.
fn asked(then: Vec<Value>) -> (Scratch, Fake, Arc<Daemon>, TaskId) {
    let mut turns = vec![json!([{"sh": TASK_SCRIPT_COMMIT}, gate_card()])];
    turns.extend(then);
    let (s, f) = world(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": turns}}),
    );
    s.push_files(&[(".github/workflows/pr-gate.yml", GATE)], "add pr-gate");
    prepare_run(&f, Some("success"));
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = std::time::Duration::from_millis(100);
    });
    let t = file_task_as(&d, "Add hello", "Please.", true, TrustSource::Owner, false);
    wait_state(&d, t, State::NeedsAttention, 120);
    (s, f, d, t)
}

fn open_card(d: &Arc<Daemon>, t: TaskId) -> (mason_adapter_api::card::Card, String) {
    mason_daemon::attention::card_of(d, &task_of(d, t)).expect("an open question")
}

fn second_question() -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": "Is the gate proof enough now?",
        "why": "Only the owner can say whether one run is enough for this gate.",
        "options": [{"label": "Say yes", "recommended": true}, {"label": "Say no"}],
        "evidence": ["one run is in"],
        "key": "enough"
    }}}])
}

fn commit_in(wt: &std::path::Path, path: &str) {
    std::fs::create_dir_all(wt.join(path).parent().unwrap()).unwrap();
    std::fs::write(wt.join(path), path).unwrap();
    sh(wt, &["add", "-A"]);
    sh(
        wt,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            path,
        ],
    );
}

fn request_for(d: &Arc<Daemon>, t: TaskId) -> Request {
    let project = d.project(task_of(d, t).project).unwrap().clone();
    Request {
        d: d.clone(),
        wt: project.worktree(&d.cfg, t.0),
        project,
        listed: BTreeMap::new(),
        task: t.0,
        run: 1,
        trust: TrustSource::Owner,
    }
}

#[test]
fn an_owner_grant_on_the_card_lets_the_agent_start_an_unlisted_workflow() {
    let out = tempfile::tempdir().unwrap();
    let note = out.path().join("note");
    let start = json!([
        {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > '{}'", note.display())},
        {"call": {"tool": "run_workflow", "args": {"workflow": "pr-gate.yml"}}}
    ]);
    let (_s, f, d, t) = asked(vec![start, second_question()]);
    let (c, hash) = open_card(&d, t);
    assert_eq!(c.options.len(), 3, "{c:?}");
    assert!(c.options[0].recommended && !c.options[2].recommended);
    let label = &c.options[2].label;
    assert!(
        label.starts_with("Let MASON start `pr-gate.yml` on this branch, up to 3 runs")
            && label.contains("secrets"),
        "{label}"
    );
    mason_daemon::attention::answer(&d, t, "3", &hash, "brian").unwrap();
    wait_for("the run and the next question", 180, || {
        task_of(&d, t).state == State::NeedsAttention
            && open_card(&d, t).0.ask.contains("enough now")
    });
    let told = std::fs::read_to_string(&note).unwrap();
    assert!(told.contains("call run_workflow"), "{told}");
    let r = request_for(&d, t);
    let branch = sh(&r.wt, &["rev-parse", "HEAD"]);
    assert_eq!(read(&f, "dispatch-refs.log").trim(), branch.trim());
    for n in 2..=3 {
        commit_in(&r.wt, &format!("more-{n}.txt"));
        r.start("pr-gate.yml").unwrap();
    }
    commit_in(&r.wt, "more-4.txt");
    let e = r.start("pr-gate.yml").unwrap_err();
    assert!(e.contains("the most it may"), "{e}");
    assert_eq!(read(&f, "dispatch.log").lines().count(), 3);
}

#[test]
fn a_grant_ends_when_the_protected_files_change_and_covers_no_other_workflow() {
    let (_s, f, d, t) = asked(vec![second_question()]);
    let (_, hash) = open_card(&d, t);
    mason_daemon::attention::answer(&d, t, "3", &hash, "brian").unwrap();
    wait_for("the next question", 120, || {
        task_of(&d, t).state == State::NeedsAttention
            && open_card(&d, t).0.ask.contains("enough now")
    });
    let r = request_for(&d, t);
    let card =
        json!({"options": [{"owner_steps": [{"run": "gh workflow run pr-gate.yml -R o/r"}]}]});
    assert!(r.ask_refusal(&card).is_some(), "granted: do not ask");
    let e = r.start("other.yml").unwrap_err();
    assert!(e.contains("lists no workflow"), "{e}");
    commit_in(&r.wt, ".mason/extra.toml");
    let e = r.start("pr-gate.yml").unwrap_err();
    assert!(e.contains("grant") && e.contains("ended"), "{e}");
    assert_eq!(r.ask_refusal(&card), None);
    assert_eq!(read(&f, "dispatch.log"), "");
}

#[test]
fn no_grant_is_offered_to_an_outside_task_or_taken_by_triage_or_expiry() {
    let (s, f, d, t) = asked(vec![second_question()]);
    let request = |trust| {
        let mut r = request_for(&d, t);
        r.trust = trust;
        r
    };
    let asked_card = || {
        let mut c = open_card(&d, t).0;
        c.options.truncate(2);
        c
    };
    let mut c = asked_card();
    mason_daemon::agentrun::offer_grant(&request(TrustSource::Outside), &mut c);
    assert_eq!(c.options.len(), 2);

    let (card, hash) = open_card(&d, t);
    assert_eq!(card.options.len(), 3);
    let (code, why) = mason_daemon::attention::answer_as_triage(&d, t, "3", &hash).unwrap_err();
    assert!(code == 403 && why.contains("only the owner"), "{why}");
    let (code, why) = mason_daemon::attention::answer_as_expiry(&d, t, "3", &hash).unwrap_err();
    assert!(code == 403 && why.contains("only the owner"), "{why}");
    mason_daemon::owner_wait::expire(&d, mason_daemon::daemon::now_ms() + 25 * 3_600_000);
    assert!(d
        .store
        .task_override_row(t.0, "agent_runs.granted")
        .unwrap()
        .is_none());
    assert_eq!(read(&f, "dispatch.log"), "");
    drop(s);
}
