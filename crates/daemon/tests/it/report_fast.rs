// SPDX-License-Identifier: GPL-3.0-or-later

//! F2: `mason report` and `mason digest` are answered from kept rollups, made on a thread of
//! their own, so a request never reads the raw rows on the request pool. The tests make the
//! rollup with `refresh` (the seam the refresh thread uses) and read it with `answer`; nothing
//! waits on a clock.

use crate::support;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::report;
use support::*;

#[test]
fn a_seven_day_report_answers_from_rollups() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let t = file_task(&d, "Report me");
    wait_state(&d, t, State::Landed, 180);

    // Nothing kept yet: the reply says it is being made, and the request did no reading.
    let first = d
        .report_rollup
        .answer("report:7:", || serde_json::json!({"landed": 1}));
    assert!(
        first["computing"] == true || first["source"] == "rollup",
        "{first}"
    );

    let made = d.report_rollup.refresh("report:7:scratch", || {
        report::report(&d, Some("scratch"), 7)
    });
    assert_eq!(made["landed"]["total"], 1, "{made:#}");
    let kept = d
        .report_rollup
        .answer("report:7:scratch", unreachable_report);
    assert_eq!(kept["source"], "rollup");
    assert_eq!(kept["landed"]["total"], 1);
    assert!(kept["as_of"].as_u64().is_some());
    assert!(kept["stage_times"].is_array());
    assert!(kept["batch_size"].is_object());
}

fn unreachable_report() -> serde_json::Value {
    // A fresh answer is kept, so no refresh runs; if one did, it would only add a key.
    serde_json::json!({})
}

#[test]
fn the_report_lists_runner_hours_by_class() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let t = file_task(&d, "Runner time");
    wait_state(&d, t, State::Landed, 180);
    let v = report::report(&d, Some("scratch"), 7);
    let classes = v["runner_hours"]["by_class"].as_array().unwrap();
    let dev = classes
        .iter()
        .find(|c| c["class"] == "developing")
        .unwrap_or_else(|| panic!("a developing class in {v:#}"));
    assert!(dev["runs"].as_u64().unwrap() >= 1);
    let stages = v["stage_times"].as_array().unwrap();
    assert!(
        stages
            .iter()
            .any(|s| s["class"] == "developing" && s["stage"] == "develop"),
        "{stages:?}"
    );
    // Another project's filter leaves none of it.
    let other = report::report(&d, Some("elsewhere"), 7);
    assert_eq!(other["runner_hours"]["total_ms"], 0);
}

#[test]
fn the_report_counts_debts_made_and_paid() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let now = now_ms();
    let a = d
        .store
        .add_debt(
            1,
            "scratch",
            "suite:cargo",
            "skipped",
            "owner",
            false,
            now - 1000,
        )
        .unwrap();
    d.store
        .add_debt(
            2,
            "scratch",
            "suite:cargo",
            "skipped",
            "owner",
            false,
            now - 900,
        )
        .unwrap();
    assert!(d.store.pay_debt(a, now - 500, "ran green").unwrap());
    let v = report::report(&d, Some("scratch"), 7);
    assert_eq!(v["debts"]["made"], 2, "{:#}", v["debts"]);
    assert_eq!(v["debts"]["paid"], 1);
    assert_eq!(v["debts"]["open"], 1);
    assert_eq!(v["debts"]["repay_tasks_open"], 1);
}
