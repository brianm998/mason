// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2270: a `slowdown` finding starts one read-only cause session with the playbook and the
//! gathered facts; the card is answerable on the finding's proposal; the facts and the answer are
//! kept as `facts.json` and `answer.json`; a false alarm closes the finding; a second finding of
//! the same key joins the open card. The fake agent records its prompt; nothing asserts a
//! duration.

#![cfg(unix)]

use crate::support;
use mason_core::introspect::{utc_minute, TimingSample, HOUR_MS};
use mason_core::*;
use mason_daemon::diagcause::{self, Started};
use mason_daemon::{attention, Daemon};
use mason_store::FindingRow;
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

fn card() -> Value {
    json!({
        "summary": "The test step rose at the start hour; a takeover came 30 minutes before it.",
        "cause": "environment",
        "quote": "found the start at",
        "evidence_lines": ["the detector found the start at the hour the median doubled"],
        "options": [
            {"label": "You look at the takeover while MASON files the ticket", "recommended": true,
             "owner_steps": [{"host": "any", "run": "", "why": "read the takeover's commits",
                              "expect": "you know whether it caused the rise"}],
             "actions": [
                {"action": "file_task", "project": "scratch",
                 "title": "Find why the test step doubled",
                 "body": "The test step doubled.\n\n**Cause** the takeover",
                 "evidence": "the step:test median doubled at the start hour"},
                {"action": "open_session", "where": "base", "brief": "look at the takeover"}]},
            {"label": "False alarm", "recommended": false, "action": "close",
             "kind": "already_done", "evidence": "false alarm: one outlier day"}]
    })
}

struct W {
    /// Kept: it owns the scratch repositories and the directories.
    #[allow(dead_code)]
    s: Scratch,
    rec: tempfile::TempDir,
    d: Arc<Daemon>,
    start: u64,
}

fn world(cards: Vec<Value>) -> W {
    let rec = tempfile::tempdir().unwrap();
    let mut script = happy_script();
    script["steps"]["diagnose"] = json!(cards
        .into_iter()
        .map(|c| json!([
            {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {}/prompt-$$.txt", rec.path().display())},
            {"call": {"tool": "submit_diagnosis", "args": c}}
        ]))
        .collect::<Vec<_>>());
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project("scratch", "test -f hello.txt", "diagnose = false\n");
    let d = s.start_with(|_| {});
    let start = (now_ms() / HOUR_MS - 5) * HOUR_MS;
    W { s, rec, d, start }
}

impl W {
    fn pid(&self) -> ProjectId {
        self.d.project_id_by_name("scratch").unwrap()
    }
    /// A finding of `step:test` and the proposal it filed.
    fn finding(&self, n: u32) -> FindingRow {
        let body = format!(
            "The step series got slower.\n\nIt moved at **{}**: the hour that best splits the values.",
            utc_minute(self.start)
        );
        // Distinct words, so the proposals' own duplicate check lets both through.
        let title = ["Slower step `test`", "Ratio of review waits grew sharply"][(n - 1) as usize];
        let t = mason_daemon::proposals::file(
            &self.d,
            &mason_daemon::proposals::Filing {
                from_task: None,
                project: self.pid(),
                title: title.to_string(),
                body,
                evidence: "crates/daemon/src/timings.rs: timing_samples rows of step:test".into(),
                blocks_task: false,
                explored: false,
                estimate: None,
                lookback: None,
            },
        )
        .unwrap()
        .task;
        let id = self
            .d
            .store
            .add_finding(&FindingRow {
                rule: "slowdown".into(),
                subject: "step:test".into(),
                project: "scratch".into(),
                metric: "duration_median_ms".into(),
                title: title.to_string(),
                task: t.0,
                at: self.start,
                ..Default::default()
            })
            .unwrap();
        self.d
            .store
            .findings()
            .unwrap()
            .into_iter()
            .find(|f| f.id == id)
            .unwrap()
    }
    fn seed_samples(&self) {
        let rows: Vec<(String, TimingSample)> = (0..40u64)
            .map(|i| {
                let at = self.start - 40 * 60_000 * (i % 8 + 1) + i;
                let after = i % 2 == 0;
                let at = if after { self.start + i * 60_000 } else { at };
                (
                    format!("seed:{i}"),
                    TimingSample {
                        at,
                        project: "scratch".into(),
                        series: "step".into(),
                        key: "test".into(),
                        value: if after { 1_200_000 } else { 600_000 },
                    },
                )
            })
            .collect();
        self.d.store.add_timing_samples(&rows).unwrap();
    }
    fn rows(&self) -> Vec<mason_store::DiagnosisRow> {
        self.d.store.diagnoses(None).unwrap()
    }
    fn prompts(&self) -> Vec<String> {
        std::fs::read_dir(self.rec.path())
            .unwrap()
            .flatten()
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .collect()
    }
    fn card_for(&self, f: &FindingRow) -> (mason_adapter_api::card::Card, String) {
        attention::card_of(&self.d, &task_of(&self.d, TaskId(f.task))).expect("a card")
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[test]
fn a_slowdown_gets_one_card_with_the_playbook_and_its_facts_saved() {
    let w = world(vec![card()]);
    w.seed_samples();
    let f = w.finding(1);
    assert_eq!(diagcause::start_slowdown(&w.d, &f).unwrap(), Started::Began);
    wait_for("the card", 180, || {
        w.rows().iter().any(|r| r.status == "pending")
    });
    let rows = w.rows();
    assert_eq!(rows.len(), 1);
    let a: Value = serde_json::from_str(&rows[0].args).unwrap();
    assert_eq!(a["cause_key"], "slow:scratch:step:test");
    assert_eq!(a["slowdown"]["finding"], f.id);
    // The prompt carries the playbook and the facts.
    let prompt = w.prompts().join("\n");
    for want in [
        "1. When did it start?",
        "false alarm:",
        "found the start at",
        &utc_minute(w.start),
        "`test`: median 10.0 min to 20.0 min",
    ] {
        assert!(prompt.contains(want), "missing {want:?} in:\n{prompt}");
    }
    // facts.json names the series and its start; answer.json is the card as stored.
    let dir = diagcause::diagnosis_dir(&w.d, rows[0].id);
    let facts: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("facts.json")).unwrap()).unwrap();
    assert_eq!(facts["series"], "step");
    assert_eq!(facts["key"], "test");
    assert_eq!(facts["start"], w.start);
    assert_eq!(facts["start_utc"], utc_minute(w.start));
    let answer: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("answer.json")).unwrap()).unwrap();
    assert_eq!(answer["options"].as_array().unwrap().len(), 2);
    assert_eq!(answer["cause_key"], "slow:scratch:step:test");
    // The row keeps the facts text, which seeds a session opened from the card.
    assert!(a["facts"].as_str().is_some_and(|t| !t.is_empty()));
    assert!(answer["facts"].is_null());
}

#[test]
fn a_second_finding_of_the_same_key_joins_the_card_and_a_false_alarm_closes_both() {
    let w = world(vec![card()]);
    w.seed_samples();
    let f1 = w.finding(1);
    diagcause::start_slowdown(&w.d, &f1).unwrap();
    wait_for("the card", 180, || {
        w.rows().iter().any(|r| r.status == "pending")
    });
    let f2 = w.finding(2);
    match diagcause::start_slowdown(&w.d, &f2).unwrap() {
        Started::Joined(_) => {}
        other => panic!("expected a join, got {other:?}"),
    }
    assert_eq!(w.rows().len(), 1, "no second session or card");
    let a: Value = serde_json::from_str(&w.rows()[0].args).unwrap();
    assert_eq!(a["slowdown"]["also"], json!([f2.id]));
    // The owner marks it a false alarm: option 2 of the card.
    let (c, hash) = w.card_for(&f1);
    assert!(c.options[0].recommended);
    let who = w.d.cfg.owner_names[0].clone();
    attention::answer_with(&w.d, TaskId(f1.task), "2", &hash, &who, None).unwrap();
    let after = w.d.store.findings().unwrap();
    for id in [f1.id, f2.id] {
        let r = after.iter().find(|r| r.id == id).unwrap();
        assert_eq!(r.verdict, "false_alarm", "{r:?}");
        assert_eq!(r.verdict_text, "one outlier day");
    }
    assert_eq!(w.rows()[0].status, "applied");
}

#[test]
fn the_card_asks_about_the_series_and_puts_the_recommended_option_first() {
    let w = world(vec![card()]);
    w.seed_samples();
    let f = w.finding(1);
    diagcause::start_slowdown(&w.d, &f).unwrap();
    wait_for("the card", 180, || {
        w.rows().iter().any(|r| r.status == "pending")
    });
    let (c, _) = w.card_for(&f);
    assert!(c.ask.contains("`step` `test` got slower"), "{}", c.ask);
    assert!(c.options[0].label.contains("files the ticket"));
}
