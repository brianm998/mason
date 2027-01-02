// SPDX-License-Identifier: GPL-3.0-or-later

//! #5060: what the owner told a project is kept in the store.

use mason_store::{FactRow, Store};

fn fact(project: &str, question: &str, answer: &str, at_ms: u64) -> FactRow {
    FactRow {
        project: project.into(),
        text: answer.into(),
        answer: answer.into(),
        question: question.into(),
        who: "owner".into(),
        at_ms,
        ..Default::default()
    }
}

#[test]
fn project_facts_survive_a_restart() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("facts.db");
    let s = Store::open(&path).unwrap();
    s.add_fact(&fact("a", "Where is the corpus?", "/old", 1))
        .unwrap();
    // The same question again: the newer answer replaces the older one.
    let corpus = s
        .add_fact(&fact("a", "Where is the corpus?", "/new", 2))
        .unwrap();
    s.add_fact(&fact("a", "Which Xcode?", "Xcode 27.3", 3))
        .unwrap();
    s.add_fact(&fact("b", "Which Xcode?", "Xcode 26.0", 4))
        .unwrap();
    drop(s);

    let s = Store::open(&path).unwrap();
    let answers: Vec<String> = s
        .facts("a")
        .unwrap()
        .into_iter()
        .map(|f| f.answer)
        .collect();
    assert_eq!(answers, ["Xcode 27.3", "/new"]);
    // Only its own project removes a fact.
    assert!(!s.remove_fact("b", corpus).unwrap());
    assert!(s.remove_fact("a", corpus).unwrap());
    assert_eq!(s.facts("a").unwrap().len(), 1);
}
