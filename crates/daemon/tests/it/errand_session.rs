// SPDX-License-Identifier: GPL-3.0-or-later

//! Task #5061: a question that only asks the owner to read or run something is tried by the
//! errand session first. The fake agent scripts it (`steps.errand`).

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::{attention, errand, Daemon};
use mason_store::TriageRow;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const ASK: &str = "What is the checksum of the built archive?";

fn errand_card(ask: &str) -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": ask,
        "why": "The ticket needs it and this session has no shell.",
        "options": [
            {"label": "You read it; then MASON goes on", "recommended": true, "owner_steps": [
                {"host": "coordinator", "run": "shasum -a 256 archive.log",
                 "why": "read the checksum", "expect": "a line of hex"}]},
            {"label": "Do without it"}
        ],
        "evidence": ["the ticket names the archive"],
        "key": ""}}}])
}

fn submit(args: Value) -> Value {
    json!({"call": {"tool": "submit_errand", "args": args}})
}

fn read(command: &str) -> Value {
    json!({"call": {"tool": "read_host", "args": {"command": command}}})
}

/// A world whose first develop turn asks `ask`; `errand` builds the errand's turn from the path
/// of a file in MASON's data folder.
fn start(ask: Value, errand: impl FnOnce(&str) -> Value) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("test -f hello.txt", json!({}));
    let file = s.data_dir.join("archive.log");
    let steps = json!({
        "explore": [explore_turn()],
        "develop": [ask, develop_turn()],
        "errand": [errand(&file.display().to_string())],
    });
    std::fs::write(&s.script, json!({ "steps": steps }).to_string()).unwrap();
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "auto_retry = false\n[triage]\nanswer = true\n",
    );
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = Duration::from_millis(100);
    });
    std::fs::write(&file, "built\n").unwrap();
    (s, d)
}

fn file_it(d: &Arc<Daemon>) -> TaskId {
    file_task_as(d, "Asks", "Please do it.", true, TrustSource::Owner, false)
}

fn rows(d: &Arc<Daemon>, t: TaskId) -> Vec<TriageRow> {
    d.store.triage_of(t.0).unwrap()
}

fn decisions(d: &Arc<Daemon>, t: TaskId) -> String {
    std::fs::read_to_string(d.cfg.task_dir(t.0).join("decisions.txt")).unwrap_or_default()
}

fn open_evidence(d: &Arc<Daemon>, t: TaskId) -> Vec<String> {
    let (card, _) = attention::card_of(d, &task_of(d, t)).expect("a card");
    card.evidence
}

#[test]
fn a_question_that_asks_the_owner_to_read_a_file_is_answered_by_the_errand_session() {
    let (_s, d) = start(errand_card(ASK), |file| {
        json!([
            read(&format!("sha256 {file}")),
            submit(json!({"outcome": "done", "answer": "the sum is 0f1e2d"})),
        ])
    });
    let t = file_it(&d);
    wait_state(&d, t, State::Landed, 120);
    let notes = decisions(&d, t);
    assert!(
        notes.contains("The pipeline answered: Other: the sum is 0f1e2d"),
        "{notes}"
    );
    assert!(notes.contains("read_host sha256 "), "{notes}");
    assert!(notes.contains(attention::ERRAND_NOTE), "{notes}");
    assert!(
        rows(&d, t).iter().any(|r| r.action == "errand_done"),
        "{:?}",
        rows(&d, t)
    );
    let answered_by_owner = d
        .store
        .interventions(0)
        .unwrap()
        .iter()
        .any(|i| i.kind == "answer");
    assert!(!answered_by_owner);
}

#[test]
fn a_question_that_is_a_decision_goes_to_the_owner_untouched() {
    // A topic the guard keeps for the owner: no session, whatever its steps say.
    let (_s, d) = start(errand_card("Should I skip the unit suite?"), |_| {
        json!([submit(json!({"outcome": "done", "answer": "yes"}))])
    });
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 120);
    wait_for("triage's row", 120, || !rows(&d, t).is_empty());
    assert!(!rows(&d, t).iter().any(|r| errand::is_row(&r.action)));
    assert_eq!(open_evidence(&d, t), ["the ticket names the archive"]);
    assert!(decisions(&d, t).is_empty());
}

#[test]
fn an_errand_that_cannot_be_done_reaches_the_owner_with_what_was_tried() {
    let (_s, d) = start(errand_card(ASK), |_| {
        json!([submit(
            json!({"outcome": "cannot", "tried": ["looked for the archive", "no tool builds it"]})
        )])
    });
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 120);
    let evidence = open_evidence(&d, t);
    assert!(
        evidence.contains(&"tried: looked for the archive; no tool builds it".to_string()),
        "{evidence:?}"
    );
    assert!(decisions(&d, t).is_empty());
}

#[test]
fn read_host_refuses_a_command_off_its_list() {
    let (s, d) = start(errand_card(ASK), |_| {
        json!([submit(json!({"outcome": "decision"}))])
    });
    let checkout = s.repo.clone();
    let run = |c: &str| mason_daemon::readhost::answer(&d, "scratch", &checkout, c);
    let log = d.cfg.data_dir.join("archive.log");
    assert!(run(&format!("tail {}", log.display()))
        .unwrap()
        .contains("built"));
    assert!(run(&format!("exists {}/nothing", d.cfg.data_dir.display()))
        .unwrap()
        .contains("absent"));
    std::fs::write(d.cfg.data_dir.join("owner-token.txt"), "t").unwrap();
    std::os::unix::fs::symlink("/etc/hosts", d.cfg.data_dir.join("out.log")).unwrap();
    let data = d.cfg.data_dir.display().to_string();
    for c in [
        "rm -rf /".to_string(),
        "mason project reload".to_string(),
        "exists /etc/hosts".to_string(),
        format!("exists {data}/../o.git"),
        format!("tail {data}/owner-token.txt"),
        format!("tail {data}/out.log"),
    ] {
        let why = run(&c).expect_err(&c);
        assert!(why.contains("read_host runs only"), "{c}: {why}");
    }
}

#[test]
fn the_errand_session_cannot_approve_or_write() {
    let (_s, d) = start(errand_card(ASK), |file| {
        let tool = |t: &str| json!({"call": {"tool": t, "args": {}}});
        json!([
            tool("submit_change"),
            tool("file_task"),
            tool("run_check"),
            tool("ask"),
            read(&format!("rm {file}")),
            submit(json!({"outcome": "cannot", "tried": ["every write was refused"]})),
        ])
    });
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 120);
    assert!(d.cfg.data_dir.join("archive.log").exists());
    assert!(rows(&d, t).iter().any(|r| r.action == "errand_cannot"));
    assert!(decisions(&d, t).is_empty());
}

#[test]
fn the_daily_limit_sends_further_errands_to_the_owner() {
    let (_s, d) = start(errand_card(ASK), |_| {
        json!([submit(
            json!({"outcome": "done", "answer": "the sum is 0f1e2d"})
        )])
    });
    let other = file_task_as(&d, "Other", "Later.", true, TrustSource::Owner, true);
    for n in 0..errand::PER_DAY {
        d.store
            .add_triage(&TriageRow {
                task: other.0,
                question: format!("q{n}"),
                action: errand::STARTED.into(),
                status: "unsampled".into(),
                at: mason_daemon::daemon::now_ms(),
                ..Default::default()
            })
            .unwrap();
    }
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 120);
    assert!(!rows(&d, t).iter().any(|r| errand::is_row(&r.action)));
    assert_eq!(open_evidence(&d, t), ["the ticket names the archive"]);
}
