// SPDX-License-Identifier: GPL-3.0-or-later

//! #5060: a question is asked once per project, and what the owner answered is kept as a
//! project fact. The scripted agent asks; nothing here asserts a duration.

use crate::support;
use mason_core::*;
use mason_daemon::{attention, questiononce, Daemon};
use mason_store::FactRow;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const CORPUS: &str = "/Volumes/data/corpus";

fn ask_turn(ask: &str, key: &str, first: &str) -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": ask,
        "why": "The ticket does not say and the notes are silent on it.",
        "options": [
            {"label": first, "recommended": true},
            {"label": "Go on with a small sample"}
        ],
        "evidence": ["the folder named in the notes is empty"],
        "key": key}}}])
}

fn corpus_turn() -> Value {
    ask_turn(
        "Where is the corpus for this?",
        "corpus",
        "Fetch the corpus again",
    )
}

fn start(explore: Value, ask: Value) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore], "develop": [ask, develop_turn()]}}),
    );
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = Duration::from_millis(100);
    });
    (s, d)
}

fn file_it(d: &Arc<Daemon>, title: &str) -> TaskId {
    file_task_as(d, title, "Please do it.", true, TrustSource::Owner, false)
}

fn answer_on(d: &Arc<Daemon>, t: TaskId, said: &str) {
    let (_, h) = attention::card_of(d, &task_of(d, t)).expect("an open question");
    attention::answer(d, t, said, &h, "brian").unwrap();
}

fn decisions(d: &Arc<Daemon>, t: TaskId) -> String {
    std::fs::read_to_string(d.cfg.task_dir(t.0).join("decisions.txt")).unwrap_or_default()
}

/// Two tasks with the same question open, the second filed once the first has asked.
fn two_asking(d: &Arc<Daemon>) -> (TaskId, TaskId) {
    let a = file_it(d, "First to ask");
    wait_state(d, a, State::NeedsAttention, 60);
    let b = file_it(d, "Second to ask");
    wait_state(d, b, State::NeedsAttention, 60);
    (a, b)
}

#[test]
fn a_second_task_asking_the_same_key_joins_the_open_card() {
    let (_s, d) = start(explore_turn(), corpus_turn());
    let (a, b) = two_asking(&d);
    assert_eq!(questiononce::primary_of(&d, b), Some(a));
    assert_eq!(questiononce::primary_of(&d, a), None);
    let questions: Vec<String> = attention::alerts_now(&d)
        .into_iter()
        .filter(|(k, _, _)| k.starts_with("question:"))
        .map(|(k, _, text)| format!("{k} {text}"))
        .collect();
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert!(
        questions[0].starts_with(&format!("question:{} ", a.0))
            && questions[0].contains(&format!("also asked by #{}", b.0)),
        "{questions:?}"
    );
    let card = |t| {
        let (c, h) = attention::card_of(&d, &task_of(&d, t)).unwrap();
        attention::card_json_for(&d, t, &c, &h)
    };
    assert_eq!(card(a)["tasks"], json!([a.0, b.0]));
    assert_eq!(card(b)["joined_to"], json!(a.0));
}

#[test]
fn one_answer_resumes_every_task_on_the_card() {
    let (_s, d) = start(explore_turn(), corpus_turn());
    let (a, b) = two_asking(&d);
    answer_on(&d, a, "2");
    wait_state(&d, a, State::Landed, 120);
    wait_state(&d, b, State::Landed, 120);
    let told = decisions(&d, b);
    assert!(
        told.contains("The owner answered: Go on with a small sample"),
        "{told}"
    );
}

#[test]
fn a_path_answer_becomes_a_project_fact_and_reaches_the_next_prompt() {
    let rec = tempfile::tempdir().unwrap();
    let seen = rec.path().join("explore.txt");
    let mut explore =
        vec![json!({"sh": format!("printf '%s\\n' \"$FAKE_PROMPT\" >> {}", seen.display())})];
    explore.extend(explore_turn().as_array().unwrap().clone());
    let (_s, d) = start(Value::Array(explore), corpus_turn());
    // Not `file_it`: a task that claims to be explored gets no explore prompt.
    let explored =
        |title| file_task_as(&d, title, "Please do it.", false, TrustSource::Owner, false);
    let a = explored("Asks where");
    wait_state(&d, a, State::NeedsAttention, 60);
    assert!(!std::fs::read_to_string(&seen)
        .unwrap()
        .contains("=== Project facts ==="));
    answer_on(&d, a, CORPUS);
    wait_state(&d, a, State::Landed, 120);
    let facts = d.store.facts("scratch").unwrap();
    assert_eq!(facts.len(), 1, "{facts:?}");
    assert_eq!(facts[0].answer, CORPUS);
    assert_eq!(facts[0].who, "brian");

    std::fs::remove_file(&seen).unwrap();
    explored("Next one");
    wait_for("the next explore prompt", 120, || {
        std::fs::read_to_string(&seen)
            .is_ok_and(|p| p.contains("=== Project facts ===") && p.contains(CORPUS))
    });
}

fn fact(qkey: &str, question: &str, answer: &str) -> FactRow {
    FactRow {
        project: "scratch".into(),
        text: answer.into(),
        answer: answer.into(),
        question: question.into(),
        qkey: qkey.into(),
        who: "brian".into(),
        at_ms: 1,
        ..Default::default()
    }
}

#[test]
fn a_question_a_fact_answers_does_not_reach_the_owner() {
    let (_s, d) = start(
        explore_turn(),
        ask_turn("Where is the corpus for this?", "corpus", CORPUS),
    );
    d.store
        .add_fact(&fact("corpus", "Where are the sequences?", CORPUS))
        .unwrap();
    let t = file_it(&d, "Asks what is known");
    // Nobody answers: it lands only if the fact did.
    wait_state(&d, t, State::Landed, 120);
    let told = decisions(&d, t);
    assert!(
        told.contains(&format!("A project fact answered: {CORPUS}")),
        "{told}"
    );
    assert!(told.contains(attention::FACT_NOTE), "{told}");
    let owners = d.store.interventions(0).unwrap();
    assert!(owners.iter().all(|i| i.kind != "answer"));
}

#[test]
fn a_fact_never_answers_a_question_the_guard_refuses() {
    let ask = "Should I skip the unit suite here?";
    let (_s, d) = start(
        explore_turn(),
        ask_turn(ask, "units", "Yes, go on without them"),
    );
    d.store
        .add_fact(&fact("units", ask, "Yes, go on without them"))
        .unwrap();
    let before = d.store.facts("scratch").unwrap();
    let t = file_it(&d, "Asks to skip");
    wait_state(&d, t, State::NeedsAttention, 60);
    let (card, hash) = attention::card_of(&d, &task_of(&d, t)).unwrap();
    assert!(questiononce::fact_for(&d, t, &card).is_none());
    let refused = attention::answer_from_fact(&d, t, "1", &hash, before[0].id);
    assert_eq!(refused.unwrap_err().0, 403);
    assert!(decisions(&d, t).is_empty());
    // Nor is the owner's answer to it remembered, path or not.
    answer_on(&d, t, CORPUS);
    assert_eq!(d.store.facts("scratch").unwrap(), before);
}
