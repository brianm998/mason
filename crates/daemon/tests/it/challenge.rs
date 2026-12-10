// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2272 (decision 2071): a challenger session tries to disprove a cause card's
//! recommendation. Shadow stores the challenge beside the card and changes nothing; active with
//! `refuted` asks the cause session once more and posts the second answer with the challenge;
//! a challenger that gives no answer leaves the card as it was. The fake agent plays the
//! sessions and records their prompts; nothing here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::*;
use mason_daemon::ci_watch::Source;
use mason_daemon::diagcause::{self, Started, Trigger};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use support::*;

/// No CI at all.
struct NoCi;

impl Source for NoCi {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(vec![])
    }
    fn jobs(&self, _run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![])
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
}

fn reject_pushes(s: &Scratch) {
    let hook = s.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\necho 'rejected by the hook' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A turn that records its prompt as `<tag>-<pid>.txt`, then calls `tool` with `args`.
fn turn(rec: &Path, tag: &str, tool: &str, args: Value) -> Value {
    json!([
        {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {}/{tag}-$$.txt", rec.display())},
        {"call": {"tool": tool, "args": args}}
    ])
}

/// A turn that ends without a verdict.
fn silent() -> Value {
    json!([{"sh": "true"}])
}

/// A cause card whose recommendation is a compound, so it is left for the owner.
fn card(summary: &str, label: &str) -> Value {
    json!({
        "summary": summary,
        "quote": "Rejected",
        "cause": "environment",
        "evidence_lines": ["rejected by the hook"],
        "options": [
            {"label": label, "recommended": true, "actions": [
                {"action": "retry", "note": "again"},
                {"action": "wait_for", "task": 999}]},
            {"label": "Cancel", "recommended": false, "action": "cancel"}]
    })
}

fn refuting() -> Value {
    json!({"verdict": "refuted",
        "reason": "the push is refused for every task, also ones the suspected cause does not touch",
        "evidence": ["REFUTE-CHECK: task #9 shares no change and was refused the same way"]})
}

struct World {
    #[allow(dead_code)]
    s: Scratch,
    rec: tempfile::TempDir,
    d: Arc<Daemon>,
}

fn world(diagnose: Vec<Value>, challenge: Vec<Value>, mode: &str) -> World {
    let rec = tempfile::tempdir().unwrap();
    let mut script = happy_script();
    script["steps"]["diagnose"] = json!(diagnose
        .into_iter()
        .map(|c| if c.is_array() {
            c
        } else {
            turn(rec.path(), "diagnose", "submit_diagnosis", c)
        })
        .collect::<Vec<_>>());
    script["steps"]["challenge"] = json!(challenge
        .into_iter()
        .map(|c| if c.is_array() {
            c
        } else {
            turn(rec.path(), "challenge", "submit_challenge", c)
        })
        .collect::<Vec<_>>());
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!("auto_retry = true\ndiagnose = false\n[challenge]\nmode = \"{mode}\"\n"),
    );
    reject_pushes(&s);
    let d = s.start_with(|c| {
        c.auto_retry_delays = vec![Duration::ZERO, Duration::ZERO];
        c.auto_retry_tick = Duration::from_secs(3600);
    });
    diagcause::set_source(&d, Arc::new(NoCi));
    World { s, rec, d }
}

impl World {
    fn failed_task(&self) -> TaskId {
        let t = file_task(&self.d, "Rejected");
        wait_for("the outside failure", 180, || {
            let k = task_of(&self.d, t);
            k.state == State::Failed && k.failure_class == Some(FailClass::Outside)
        });
        t
    }
    fn start(&self, t: TaskId) {
        let k = task_of(&self.d, t);
        let r = diagcause::start_cause(
            &self.d,
            diagcause::key_for_failure("scratch", &k.failure.unwrap_or_default()),
            self.d.project_id_by_name("scratch").unwrap(),
            vec![t.0],
            StepRunId(mason_daemon::http::latest_run(&self.d.world().unwrap(), t)),
            Trigger::Landing,
        );
        assert_eq!(r.unwrap(), Started::Began);
    }
    fn rows(&self) -> Vec<mason_store::DiagnosisRow> {
        self.d.store.diagnoses(None).unwrap()
    }
    fn pending(&self) -> mason_store::DiagnosisRow {
        wait_for("the card", 180, || {
            self.rows().iter().any(|r| r.status == "pending")
        });
        self.rows()
            .into_iter()
            .find(|r| r.status == "pending")
            .unwrap()
    }
    fn prompts(&self, tag: &str) -> Vec<String> {
        std::fs::read_dir(self.rec.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(tag))
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .collect()
    }
}

fn args(r: &mason_store::DiagnosisRow) -> Value {
    serde_json::from_str(&r.args).unwrap()
}

fn evidence(r: &mason_store::DiagnosisRow) -> Vec<String> {
    let card: Value = serde_json::from_str(&r.card).unwrap();
    card["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn shadow_stores_the_challenge_beside_the_card_and_changes_nothing() {
    let w = world(
        vec![card("FIRST-SUMMARY the hook refuses pushes", "Retry now")],
        vec![refuting()],
        "shadow",
    );
    let t = w.failed_task();
    w.start(t);
    let posted = w.pending();
    wait_for("the stored challenge", 180, || {
        w.rows()
            .iter()
            .any(|r| r.id == posted.id && !args(r)["challenge"].is_null())
    });
    let row = w.rows().into_iter().find(|r| r.id == posted.id).unwrap();
    let a = args(&row);
    assert_eq!(a["challenge"]["verdict"], "refuted");
    assert_eq!(a["challenge"]["mode"], "shadow");
    assert!(a["challenge"]["evidence"][0]
        .as_str()
        .unwrap()
        .starts_with("REFUTE-CHECK"));
    // Nothing changed: the card, its status, the recommendation; one session, not re-asked.
    assert_eq!(row.card, posted.card);
    assert_eq!(row.status, "pending");
    assert_eq!(a["evidence_lines"], json!(["rejected by the hook"]));
    assert_eq!(w.rows().len(), 1);
    assert_eq!(w.prompts("diagnose").len(), 1);
    // The challenger was given the facts and the answer.
    let cp = w.prompts("challenge").join("\n");
    assert!(cp.contains("FIRST-SUMMARY"), "{cp}");
    assert!(cp.contains("DISPROVE"), "{cp}");
    // It is reported.
    let rep = mason_daemon::challenge::report_json(&w.d, 0);
    assert_eq!(rep["refuted"], 1);
}

#[test]
fn active_refuted_reasks_once_and_posts_the_second_answer_with_the_challenge() {
    let w = world(
        vec![
            card("FIRST-SUMMARY the change broke pushes", "Retry now"),
            card(
                "SECOND-SUMMARY the hook refuses every push",
                "Retry after the hook",
            ),
        ],
        vec![refuting(), refuting()],
        "active",
    );
    let t = w.failed_task();
    w.start(t);
    let row = w.pending();
    // Re-asked once: two cause sessions, the second told the challenger's checks; one challenge.
    let prompts = w.prompts("diagnose");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts.iter().any(|p| p.contains("REFUTE-CHECK")),
        "the second session was told the checks"
    );
    assert_eq!(w.prompts("challenge").len(), 1);
    assert_eq!(w.rows().len(), 1, "one card");
    // The posted card is the second answer and carries the challenge's evidence first.
    let a = args(&row);
    assert!(a["summary"].as_str().unwrap().starts_with("SECOND-SUMMARY"));
    assert_eq!(a["challenge"]["verdict"], "refuted");
    assert_eq!(a["challenge"]["reasked"], true);
    assert_eq!(a["challenge"]["first_recommended"], "Retry now");
    let ev = evidence(&row);
    assert!(
        ev[0].starts_with("Challenger refuted the first answer"),
        "{ev:?}"
    );
    assert!(ev[0].contains("REFUTE-CHECK"), "{ev:?}");
    // The owner decides; the report counts the challenge and, once answered, the owner's pick.
    let who = w.d.cfg.owner_names[0].clone();
    let (_, hash) =
        mason_daemon::attention::card_of(&w.d, &task_of(&w.d, t)).expect("the card is shown");
    let _ = mason_daemon::attention::answer_with(&w.d, t, "2", &hash, &who, None);
    let rep = mason_daemon::challenge::report_json(&w.d, 0);
    assert_eq!(rep["refuted"], 1);
    if w.rows()[0].status != "pending" {
        assert_eq!(rep["refuted_answered"], 1);
        assert_eq!(rep["refuted_owner_differed"], 1);
    }
}

#[test]
fn a_challenger_without_an_answer_leaves_the_card_as_it_was() {
    let w = world(
        vec![card("FIRST-SUMMARY the hook refuses pushes", "Retry now")],
        vec![silent(), silent(), silent()],
        "active",
    );
    let t = w.failed_task();
    w.start(t);
    let row = w.pending();
    assert_eq!(w.prompts("diagnose").len(), 1, "not re-asked");
    assert_eq!(evidence(&row), vec!["rejected by the hook".to_string()]);
    let a = args(&row);
    assert!(a["summary"].as_str().unwrap().starts_with("FIRST-SUMMARY"));
    assert_eq!(a["challenge"]["verdict"], "none");
}

#[test]
fn off_runs_no_challenger() {
    let w = world(
        vec![card("FIRST-SUMMARY the hook refuses pushes", "Retry now")],
        vec![refuting()],
        "off",
    );
    let t = w.failed_task();
    w.start(t);
    let row = w.pending();
    assert!(args(&row)["challenge"].is_null());
    assert!(w.prompts("challenge").is_empty());
}
