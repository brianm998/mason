// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2102: what the pipeline learns is acted on. A fix that did not help files a proposal to
//! revert or replace it; rules with no hits, or whose blocks the owner overrides, are proposed
//! for removal; a corrected task that landed is offered as an eval case; the shadow routing logs
//! the measured preference and routes nothing. No timing assertions.

use crate::support;
use mason_core::introspect::Attempt;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::{introspect, learning, Daemon};
use mason_protocol::{ProviderMeasured, ProviderStats};
use mason_store::FindingRow;
use serde_json::json;
use std::sync::Arc;
use support::lw::*;
use support::*;

const LANDING: &str = "mode = \"direct\"\nwindow = \"0s\"\n";
const DAY: u64 = 24 * 3_600_000;

fn bodies(d: &Arc<Daemon>) -> Vec<(String, String)> {
    let w = d.world().unwrap();
    d.store
        .proposals()
        .unwrap()
        .iter()
        .filter_map(|p| w.tasks.get(&TaskId(p.task)))
        .map(|t| (t.title.clone(), t.body.clone()))
        .collect()
}

fn permanent_retry(task: u64, n: u64) -> Attempt {
    Attempt {
        task,
        project: "scratch".into(),
        step: "develop".into(),
        outcome: "fail".into(),
        reason: "the agent failed: unknown model m-x".into(),
        signature: "the agent failed unknown model m-x".into(),
        retry_n: 2,
        at: n,
    }
}

/// When the fix's Landed event was stamped, read from the event log, so the test's own clock
/// never has to agree with the daemon's.
fn landed_at(d: &Arc<Daemon>, t: TaskId) -> u64 {
    let mut at = 0;
    wait_for(
        "the Landed event in the log",
        60,
        || match introspect::replay(d, 0, now_ms() + DAY).lands.get(&t.0) {
            Some((a, _)) => {
                at = *a;
                true
            }
            None => false,
        },
    );
    at
}

/// Wait until the clock is past `ms`, so every stamp up to it is inside a window ending now.
fn wait_past(ms: u64) {
    wait_for("the clock to pass the last attempt", 60, || now_ms() > ms);
}

fn attempts_text(d: &Arc<Daemon>) -> String {
    let v: Vec<_> = d
        .store
        .attempts_between(None, 0, u64::MAX)
        .unwrap_or_default()
        .into_iter()
        .map(|a| (a.task, a.step, a.outcome, a.at))
        .collect();
    format!("{v:?}")
}

#[test]
fn a_fix_that_did_not_help_files_one_revert_proposal_with_both_numbers() {
    let w = world(LANDING, &[]);
    let d = &w.d;
    let t = w.task("The fix", &[("fix.txt", "x\n")]);
    wait_for("the fix to land", 60, || w.landed(t));
    let id = d
        .store
        .add_finding(&FindingRow {
            rule: "retry_loop".into(),
            subject: "m-x".into(),
            project: "scratch".into(),
            metric: "retry_loop_rate".into(),
            title: "Retries of an unknown model".into(),
            task: t.0,
            before_num: 1.0,
            before_den: 2.0,
            before_n: 10,
            at: 1,
            ..Default::default()
        })
        .unwrap();
    let landed = landed_at(d, t);
    // The fix's own landing round, stamped after Landed as a busy machine can do: it is no
    // evidence about the fix and stays out of the after count (task 3329).
    d.store
        .record_attempt(&Attempt {
            outcome: "green".into(),
            reason: String::new(),
            signature: String::new(),
            retry_n: 1,
            ..permanent_retry(t.0, now_ms())
        })
        .unwrap();
    for i in 0..6 {
        d.store
            .record_attempt(&permanent_retry(t.0, landed + 1 + i))
            .unwrap();
    }
    wait_past(landed + 10);
    let out = introspect::close_loops(d);
    let seen = attempts_text(d);
    assert_eq!(out.len(), 1, "{out:?} attempts {seen}");
    assert_eq!(out[0]["verdict"], "didnt_help", "{out:?} attempts {seen}");
    assert!(out[0]["revert_proposal"].as_u64().is_some(), "{out:?}");
    let prefix = format!("Revert or replace the fix from #{}", t.0);
    wait_for("the revert proposal's task", 30, || {
        bodies(d)
            .iter()
            .any(|(title, _)| title.starts_with(&prefix))
    });
    let revert: Vec<_> = bodies(d)
        .into_iter()
        .filter(|(title, _)| title.starts_with(&format!("Revert or replace the fix from #{}", t.0)))
        .collect();
    assert_eq!(revert.len(), 1);
    assert!(revert[0].1.contains("0.500"), "{}", revert[0].1);
    assert!(revert[0].1.contains("1.000"), "{}", revert[0].1);
    assert!(revert[0].1.contains("6 of 6"), "{}", revert[0].1);
    // The verdict is closed: a second cycle files nothing more.
    assert!(introspect::close_loops(d).is_empty());
    let row = d
        .store
        .findings()
        .unwrap()
        .into_iter()
        .find(|f| f.id == id)
        .unwrap();
    assert_eq!(row.verdict, "didnt_help");
}

/// The fix's own landing attempt can be stamped after its Landed event (the two are written
/// separately); it is no evidence about the fix and must not count in the after-window.
#[test]
fn the_fix_tasks_own_late_landing_attempt_is_not_after_evidence() {
    let w = world(LANDING, &[]);
    let d = &w.d;
    let t = w.task("The fix", &[("fix.txt", "x\n")]);
    wait_for("the fix to land", 60, || w.landed(t));
    let id = d
        .store
        .add_finding(&FindingRow {
            rule: "retry_loop".into(),
            subject: "m-x".into(),
            project: "scratch".into(),
            metric: "retry_loop_rate".into(),
            title: "Retries of an unknown model".into(),
            task: t.0,
            before_num: 1.0,
            before_den: 2.0,
            before_n: 10,
            at: 1,
            ..Default::default()
        })
        .unwrap();
    let landed = landed_at(d, t);
    // A landing attempt stamped after the Landed event, for the fix task itself.
    d.store
        .record_attempt(&Attempt {
            task: t.0,
            project: "scratch".into(),
            step: "land".into(),
            outcome: "green".into(),
            reason: String::new(),
            signature: String::new(),
            retry_n: 1,
            at: now_ms(),
        })
        .unwrap();
    for i in 0..6 {
        d.store
            .record_attempt(&permanent_retry(t.0, landed + 2 + i))
            .unwrap();
    }
    wait_past(landed + 10);
    let out = introspect::close_loops(d);
    let seen = attempts_text(d);
    assert_eq!(out.len(), 1, "{out:?} attempts {seen}");
    assert_eq!(out[0]["verdict"], "didnt_help", "{out:?} attempts {seen}");
    let row = d
        .store
        .findings()
        .unwrap()
        .into_iter()
        .find(|f| f.id == id)
        .unwrap();
    assert_eq!(
        (row.after_num, row.after_den),
        (6.0, 6.0),
        "{row:?} attempts {seen}"
    );
}

#[test]
fn source_keys_are_kept_on_the_finding() {
    let w = world(LANDING, &[]);
    let id =
        w.d.store
            .add_finding(&FindingRow {
                rule: "review".into(),
                subject: "lesson".into(),
                project: "scratch".into(),
                metric: "correction_recurrence".into(),
                title: "t".into(),
                task: 1,
                source_keys: "cargo fmt\nhang guard".into(),
                ..Default::default()
            })
            .unwrap();
    let row =
        w.d.store
            .findings()
            .unwrap()
            .into_iter()
            .find(|f| f.id == id)
            .unwrap();
    assert_eq!(learning::keys_of(&row), ["cargo fmt", "hang guard"]);
}

fn hit(rule: &str, action: &str, at: u64) -> String {
    json!({"at_ms": at, "run": 1, "step": "develop", "rule": rule, "action": action, "path": "a.rs"})
        .to_string()
}

#[test]
fn idle_and_overridden_rules_are_proposed_for_removal_once() {
    let w = world(LANDING, &[]);
    let d = &w.d;
    let now = now_ms();
    // One old hit shows hits have been recorded for over 30 days.
    let t0 = file_task(d, "history");
    std::fs::create_dir_all(d.task_dir(t0)).unwrap();
    let mut lines = vec![hit("busy", "warn", now - 40 * DAY)];
    lines.extend((0..3).map(|i| hit("busy", "warn", now - DAY + i)));
    std::fs::write(
        d.task_dir(t0).join("rule-hits.jsonl"),
        lines.join("\n") + "\n",
    )
    .unwrap();
    // Four blocks of `ignored`, three of them answered by a retry note naming it.
    for i in 0..4 {
        let t = file_task(d, &format!("blocked {i}"));
        std::fs::create_dir_all(d.task_dir(t)).unwrap();
        std::fs::write(
            d.task_dir(t).join("rule-hits.jsonl"),
            hit("ignored", "block", now - 1000) + "\n",
        )
        .unwrap();
        if i < 3 {
            d.store
                .record_intervention(
                    "retry_note",
                    Some(t.0),
                    "scratch",
                    "owner",
                    "",
                    "the ignored rule is wrong here, go ahead",
                    now,
                )
                .unwrap();
        }
    }
    let ids: Vec<String> = ["idle", "busy", "ignored"].map(String::from).to_vec();
    let filed = learning::file_rule_expiry(d, "scratch", &ids, now);
    assert_eq!(filed.len(), 2);
    let titles: Vec<String> = bodies(d).into_iter().map(|b| b.0).collect();
    assert!(
        titles.iter().any(|t| t.starts_with("Remove rule `idle`")),
        "{titles:?}"
    );
    assert!(
        titles
            .iter()
            .any(|t| t.starts_with("Remove rule `ignored`")),
        "{titles:?}"
    );
    assert!(!titles.iter().any(|t| t.contains("`busy`")), "{titles:?}");
    // A rule is proposed once.
    assert!(learning::file_rule_expiry(d, "scratch", &ids, now).is_empty());
}

#[test]
fn a_rule_is_not_idle_before_hits_have_been_recorded_for_30_days() {
    let w = world(LANDING, &[]);
    let ids = vec!["quiet".to_string()];
    assert!(learning::file_rule_expiry(&w.d, "scratch", &ids, now_ms()).is_empty());
}

#[test]
fn a_landed_task_the_owner_corrected_is_offered_once_as_an_eval_case() {
    let w = world(LANDING, &[]);
    let d = &w.d;
    let t = w.task("Corrected work", &[("c.txt", "x\n")]);
    wait_for("it to land", 60, || w.landed(t));
    d.store
        .record_intervention(
            "retry_note",
            Some(t.0),
            "scratch",
            "owner",
            "",
            "use the hang guard in every test",
            now_ms(),
        )
        .unwrap();
    let filed = learning::file_eval_cases(d, now_ms());
    assert_eq!(filed.len(), 1);
    let body = bodies(d)
        .into_iter()
        .find(|b| b.0.contains("eval case"))
        .unwrap()
        .1;
    assert!(
        body.contains(&format!(".mason/evals/explore/{}.toml", t.0)),
        "{body}"
    );
    assert!(body.contains("use the hang guard in every test"), "{body}");
    assert!(learning::file_eval_cases(d, now_ms()).is_empty());
}

fn stats(rows: &[(&str, u32, u32)]) -> ProviderStats {
    ProviderStats {
        days: 14,
        providers: rows
            .iter()
            .map(|(a, landed, first)| ProviderMeasured {
                account: (*a).into(),
                landed: *landed,
                first_try: *first,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn shadow_routing_logs_the_preference_and_reports_the_agreement() {
    let w = world(LANDING, &[]);
    let d = &w.d;
    let peers: Vec<String> = ["a", "b"].map(String::from).to_vec();
    let s = stats(&[("a", 10, 4), ("b", 10, 9)]);
    // The proxy chose `a`; the measurements prefer `b`.
    learning::shadow_record(d, TaskId(1), "a", &peers, &s);
    learning::shadow_record(d, TaskId(2), "b", &peers, &s);
    // Too little data to prefer either: nothing is logged.
    learning::shadow_record(
        d,
        TaskId(3),
        "a",
        &peers,
        &stats(&[("a", 1, 1), ("b", 1, 0)]),
    );
    assert_eq!(learning::shadow_counts(d), (1, 2));
    let v = learning::shadow_json(d);
    assert_eq!(v["agreement_rate"], 0.5);
    assert_eq!(v["routing_by_statistics"], false);
    let digest = introspect::digest(d, None, 0, now_ms());
    assert_eq!(digest["shadow_routing"]["comparisons"], 2);
}

#[test]
fn the_digest_reports_the_critic_estimate_error() {
    let w = world(LANDING, &[]);
    let d = &w.d;
    let t = file_task(d, "estimated");
    std::fs::create_dir_all(d.task_dir(t)).unwrap();
    std::fs::write(
        d.task_dir(t).join("critic-log.jsonl"),
        json!({"task": t.0, "predicted_minutes": 30, "actual_working_minutes": 50}).to_string()
            + "\n",
    )
    .unwrap();
    let digest = introspect::digest(d, None, 0, now_ms());
    assert_eq!(digest["critic_estimate"]["tasks"], 1);
    assert_eq!(digest["critic_estimate"]["mean_error_min"], 20.0);
}
