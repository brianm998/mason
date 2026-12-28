// SPDX-License-Identifier: GPL-3.0-or-later

//! Test groups in the daemon (`docs/test-groups.md`): they are set through the project settings
//! route as one change, `on_red` is the owner's with a confirmation, and what a step leaves out
//! or warns about follows each test's recorded times.

use crate::support::*;
use mason_core::test_groups::Step;
use mason_daemon::{test_groups, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

fn call(d: &Arc<Daemon>, method: &str, who: &str, paired: bool, body: Value) -> (u16, Value) {
    let d = d.clone();
    let (method, who) = (method.to_string(), who.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let mut req = axum::http::Request::builder()
                .method(method.as_str())
                .uri("/projects/scratch/settings")
                .header("content-type", "application/json")
                .header("x-mason-as", who);
            if paired {
                req = req.header("x-mason-paired", "1");
            }
            let req = req.body(axum::body::Body::from(body.to_string())).unwrap();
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

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".into()];
        c.reload_interval = Duration::from_secs(3600);
    });
    (s, d)
}

fn file(s: &Scratch) -> String {
    std::fs::read_to_string(s.config_dir.join("projects/scratch.toml")).unwrap()
}

fn three() -> Value {
    json!({
        "test_groups.fast.up_to_s": 1,
        "test_groups.fast.steps": ["develop", "testing", "nightly"],
        "test_groups.medium.up_to_s": 20,
        "test_groups.medium.steps": ["testing", "nightly"],
        "test_groups.slow.steps": ["nightly"],
        "test_groups.slow.on_red": "warn",
    })
}

fn record(d: &Daemon, test: &str, ms: u64) {
    d.store
        .record_test_times("scratch", "cargo", "local", &[(test.to_string(), ms)], 1)
        .unwrap();
}

/// The times recorded here are dated at the epoch, so date them now.
fn record_now(d: &Daemon, test: &str, ms: u64) {
    let now = mason_daemon::daemon::now_ms();
    d.store
        .record_test_times("scratch", "cargo", "local", &[(test.to_string(), ms)], now)
        .unwrap();
}

fn names(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| s.to_string()).collect()
}

#[test]
fn groups_are_set_as_one_change_by_the_owner_and_on_red_needs_confirmation() {
    let (s, d) = world();
    let before = file(&s);
    assert!(call(&d, "GET", "brian", false, json!(null)).1["test_groups"].is_null());
    // Half a change is not valid: no group without a border.
    let half = json!({"test_groups.fast.up_to_s": 1, "test_groups.fast.steps": ["nightly"]});
    let (code, v) = call(&d, "POST", "brian", false, json!({"set": half}));
    assert_eq!(code, 400, "{v}");
    assert!(v.to_string().contains("has no up_to_s"), "{v}");
    for (who, paired) in [("guest", false), ("brian", true)] {
        let body = json!({"set": three(), "confirm": true});
        let (code, v) = call(&d, "POST", who, paired, body);
        assert_eq!(code, 403, "{who}: {v}");
    }
    let (code, v) = call(&d, "POST", "brian", false, json!({"set": three()}));
    assert_eq!(code, 409, "{v}");
    assert_eq!(file(&s), before);

    let body = json!({"set": three(), "confirm": true});
    let (code, v) = call(&d, "POST", "brian", false, body);
    assert_eq!(code, 200, "{v}");
    let got = call(&d, "GET", "brian", false, json!(null)).1["test_groups"].clone();
    assert_eq!(got["groups"][2]["name"], "slow");
    assert_eq!(got["groups"][2]["on_red"], "warn");
    assert_eq!(got["groups"][0]["up_to_s"], 1.0);

    // A group goes, and its neighbour's border moves, in one change.
    let drop = json!({
        "test_groups.medium.up_to_s": null, "test_groups.medium.steps": null,
        "test_groups.fast.up_to_s": 5,
    });
    // Removing the group below the `warn` one widens the warning: confirmed like `on_red`.
    let (code, v) = call(&d, "POST", "brian", false, json!({"set": drop.clone()}));
    assert_eq!(code, 409, "{v}");
    let (code, v) = call(
        &d,
        "POST",
        "brian",
        false,
        json!({"set": drop, "confirm": true}),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        test_groups::groups_of(&d, "scratch").unwrap().all().len(),
        2
    );
}

#[test]
fn a_change_that_puts_more_time_under_warn_needs_the_owner_and_a_confirmation() {
    let (s, d) = world();
    let body = json!({"set": three(), "confirm": true});
    assert_eq!(call(&d, "POST", "brian", false, body).0, 200);
    let lower = json!({"test_groups.medium.up_to_s": 10});
    let before = file(&s);
    for (who, paired) in [("guest", false), ("brian", true)] {
        let body = json!({"set": lower.clone(), "confirm": true});
        let (code, v) = call(&d, "POST", who, paired, body);
        assert_eq!(code, 403, "{who}: {v}");
    }
    let (code, v) = call(&d, "POST", "brian", false, json!({"set": lower.clone()}));
    assert_eq!(code, 409, "{v}");
    assert_eq!(file(&s), before);
    // Narrowing it needs none.
    let higher = json!({"test_groups.medium.up_to_s": 40});
    let (code, v) = call(&d, "POST", "brian", false, json!({"set": higher}));
    assert_eq!(code, 200, "{v}");
    let body = json!({"set": lower, "confirm": true});
    assert_eq!(call(&d, "POST", "brian", false, body).0, 200);
}

#[test]
fn what_is_left_out_and_what_only_warns_follow_the_recorded_times() {
    let (_s, d) = world();
    let all = names(&["quick", "middle", "long", "new"]);
    record_now(&d, "quick", 100);
    record_now(&d, "middle", 5_000);
    record_now(&d, "long", 60_000);
    // Without groups nothing is left out or warned about.
    assert!(test_groups::left_out(&d, "scratch", "cargo", &all, Step::Develop).is_empty());
    let body = json!({"set": three(), "confirm": true});
    assert_eq!(call(&d, "POST", "brian", false, body).0, 200);

    let out = |step| test_groups::left_out(&d, "scratch", "cargo", &all, step);
    assert_eq!(out(Step::Develop), names(&["middle", "long", "new"]));
    assert_eq!(out(Step::Testing), names(&["long"]));
    assert!(out(Step::Nightly).is_empty());
    // A suite with no recorded times is not grouped.
    assert!(test_groups::left_out(&d, "scratch", "guards", &all, Step::Develop).is_empty());

    let warn = |n: &[&str]| test_groups::all_warn(&d, "scratch", "cargo", &names(n));
    assert!(warn(&["long"]));
    for red in [&[][..], &["long", "quick"], &["long", "new"]] {
        assert!(!warn(red), "{red:?}");
    }

    let sum = test_groups::summary(&d, "scratch").unwrap();
    let rows: Vec<(&str, usize, u64, u64)> = sum
        .times
        .iter()
        .map(|t| (t.group.as_str(), t.tests, t.total_ms, t.wall_ms))
        .collect();
    assert_eq!(
        rows,
        [
            ("fast", 1, 100, 100),
            ("medium", 1, 5_000, 5_000),
            ("slow", 1, 60_000, 60_000)
        ]
    );

    // An untimed run is counted as unmeasured; a test last run long ago is not counted.
    record(&d, "gone", 100);
    test_groups::refresh(&d, "scratch", "cargo", &names(&["new"]));
    let sum = test_groups::summary(&d, "scratch").unwrap();
    assert_eq!(sum.unmeasured, 1);
    assert_eq!(sum.times[0].tests, 1);

    // A mean of (100 + 2000) / 2 = 1050 ms is within a tenth of the border: it stays fast.
    record_now(&d, "quick", 2_000);
    test_groups::refresh(&d, "scratch", "cargo", &[]);
    let group = || {
        d.store
            .test_group_rows("scratch", Some("cargo"))
            .unwrap()
            .into_iter()
            .find(|r| r.test == "quick")
            .unwrap()
            .group
    };
    assert_eq!(group(), "fast");
    // A moved border sorts every test afresh, so the same mean is now past it.
    let moved = json!({"test_groups.medium.up_to_s": 30});
    assert_eq!(
        call(&d, "POST", "brian", false, json!({"set": moved})).0,
        200
    );
    assert_eq!(group(), "medium");
}
