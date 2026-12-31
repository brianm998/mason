// SPDX-License-Identifier: GPL-3.0-or-later

//! #3572: the landing views show the base branch's known red set and, for each red of a batch,
//! what is known of the base. The ledger, the batch and its reds are written to the store
//! directly: nothing here runs a suite or waits for a batch.

use crate::support::*;
use mason_daemon::cross_batch_red::{self, Sighting};
use mason_daemon::daemon::now_ms;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn start() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    (s, d)
}

/// [`start`] with a definition that holds the `integration` suite: a quarantine names no
/// project, so it is this project's through its suite.
fn start_with_suite() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let definition = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.integration]
command = "true"
parser = "tap"
level = "unit"
"#;
    s.push_files(&[(".mason/mason.toml", definition)], "project setup");
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start();
    (s, d)
}

fn serve(d: &Arc<Daemon>) -> u16 {
    let d2 = d.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(mason_daemon::http::serve(d2));
    });
    let info = d.cfg.info_path();
    let mut port = 0;
    wait_for("the socket to be served", 20, || {
        std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["port"].as_u64())
            .map(|p| port = p as u16)
            .is_some()
    });
    remember_secret(port, d);
    port
}

fn landing(port: u16) -> Value {
    serde_json::from_str(&http_get(port, "/landing")).unwrap()
}

/// A running batch whose reds are `(test, what the batch saw at the base)`.
fn batch(d: &Daemon, reds: &[(&str, &str)]) -> u64 {
    let id = d.store.add_batch("scratch", "901,902", now_ms()).unwrap();
    let rows: Vec<(String, String, String)> = reds
        .iter()
        .map(|(test, base)| {
            let row = json!({"suite": "integration", "name": test, "base": base});
            ("integration".into(), test.to_string(), row.to_string())
        })
        .collect();
    d.store.edit_batch_red_tests(id, move |_| rows).unwrap();
    id
}

/// `test` is in the known-red ledger, first seen at `0123…`, with fix task `fix`.
fn known(d: &Daemon, test: &str, fix: u64) {
    let now = now_ms();
    d.store
        .ledger_seen_red_with(
            "integration",
            test,
            "base",
            "0123456789abcdef",
            now,
            "boom",
            "scratch",
            now + 3_600_000,
        )
        .unwrap();
    d.store.ledger_set_fix("integration", test, fix).unwrap();
}

/// `test` is quarantined by `owner`; `passes` puts it on probation.
fn quarantined(d: &Daemon, test: &str, owner: &str, fix: u64, passes: Option<u32>) {
    let now = now_ms();
    let mut reason = format!("auto: flaky in 3 tasks since 2026-12-01; task #{fix}");
    if let Some(n) = passes {
        reason = mason_daemon::autoquarantine::with_probation(&reason, n);
    }
    d.store
        .put_flaky_quarantine(
            "integration",
            test,
            owner,
            now + 3_600_000,
            &reason,
            "",
            now,
        )
        .unwrap();
}

/// `(develop_red, develop_confirming)` of the scratch project.
fn both(port: u16) -> (Value, Value) {
    let v = landing(port);
    let p = v["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project"] == "scratch")
        .expect("the project");
    (p["develop_red"].clone(), p["develop_confirming"].clone())
}

#[test]
fn only_tests_being_confirmed_leave_the_base_not_red() {
    let (_s, d) = start_with_suite();
    let port = serve(&d);
    quarantined(&d, "c::one", "mason", 7, Some(17));
    known(&d, "held", 9);
    let (red, confirming) = both(port);
    assert_eq!(red["tests"].as_array().unwrap().len(), 1, "{red}");
    assert_eq!(
        confirming["tests"].as_array().unwrap().len(),
        1,
        "{confirming}"
    );

    d.store
        .ledger_lift("integration", &["held".into()])
        .unwrap();
    let (red, confirming) = both(port);
    assert!(red.is_null(), "{red}");
    assert!(
        confirming["line"].as_str().unwrap().ends_with("(#7 17/20)"),
        "{confirming}"
    );
    assert_eq!(
        confirming["tests"][0],
        json!({"suite": "integration", "test": "c::one",
               "fix": "auto: flaky in 3 tasks since 2026-12-01; task #7",
               "passes": 17, "needed": 20}),
        "{confirming}"
    );

    // Red at the base again, under `~ledger`; and a person's quarantine, probation mark or not.
    let now = now_ms();
    d.store
        .ledger_seen_red_with(
            "integration~ledger",
            "c::one",
            "base",
            "abc",
            now,
            "boom",
            "scratch",
            now + 3_600_000,
        )
        .unwrap();
    quarantined(&d, "mine", "brian", 8, Some(3));
    let (red, confirming) = both(port);
    assert_eq!(names(&red), ["c::one"], "{red}");
    assert!(confirming.is_null(), "{confirming}");
    let flaky = scratch(port)["develop_flaky"].clone();
    assert_eq!(names(&flaky), ["mine"], "{flaky}");
}

fn names(group: &Value) -> Vec<String> {
    group["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| t["test"].as_str().unwrap().to_string())
        .collect()
}

fn scratch(port: u16) -> Value {
    landing(port)["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project"] == "scratch")
        .expect("the project")
        .clone()
}

#[test]
fn only_flaky_tests_leave_the_base_not_red_and_are_listed_apart() {
    let (_s, d) = start_with_suite();
    let port = serve(&d);
    // Task ids start at 0, which the view's `fix_task` reads as none.
    file_task(&d, "another");
    let fix = file_task(&d, "flaky: integration b::auto").0;
    quarantined(&d, "b::auto", "mason", fix, None);
    quarantined(&d, "b::mine", "brian", 999_999, None);
    let now = now_ms();
    for task in [1, 2, 2] {
        d.store
            .record_flaky("integration", "b::auto", task, now - 1000, false)
            .unwrap();
    }
    d.store
        .record_base_flaky("integration", "b::auto", "abc", "scratch", "", now)
        .unwrap();

    let p = scratch(port);
    assert!(p["develop_red"].is_null(), "{p}");
    let flaky = &p["develop_flaky"];
    let line =
        format!("1 flaky test being fixed on main (#{fix}); 1 flaky test on main has no fix task");
    assert_eq!(flaky["line"], line.as_str(), "{flaky}");
    assert_eq!(names(flaky), ["b::auto", "b::mine"], "{flaky}");
    let t = &flaky["tests"][0];
    assert_eq!(
        (&t["flakes"], &t["last_seen_ms"], &t["fix_task"]),
        (&json!(3), &json!(now), &json!(fix)),
        "{t}"
    );
    assert_eq!(
        (&t["cause"], &t["by_person"]),
        (&json!("unknown"), &json!(false)),
        "{t}"
    );
    assert!(!t["fix_state"].as_str().unwrap().is_empty(), "{t}");
    assert_eq!(flaky["tests"][1]["fix_task"], 0, "{flaky}");
    assert_eq!(flaky["tests"][1]["by_person"], true, "{flaky}");

    // The monitors' card says the same.
    let world = d.world().unwrap();
    let view = Ctx::new(&d, &world).landing("");
    let card = view.cards.iter().find(|c| c.project == "scratch").unwrap();
    assert_eq!(card.develop_red, "");
    assert_eq!(card.develop_flaky.as_ref().unwrap().line, line);
}

#[test]
fn a_quarantined_test_that_is_also_red_at_the_base_is_red() {
    let (_s, d) = start_with_suite();
    let port = serve(&d);
    quarantined(&d, "d::both", "mason", 7, None);
    let now = now_ms();
    d.store
        .ledger_seen_red_with(
            "integration~ledger",
            "d::both",
            "base",
            "abc",
            now,
            "boom",
            "scratch",
            now + 3_600_000,
        )
        .unwrap();
    d.store
        .ledger_set_fix("integration~ledger", "d::both", 8)
        .unwrap();
    let p = scratch(port);
    assert_eq!(names(&p["develop_red"]), ["d::both"], "{p}");
    assert_eq!(p["develop_red"]["tests"][0]["fix"], "task #8", "{p}");
    assert!(p["develop_flaky"].is_null(), "{p}");
}

/// The verdict of each red of batch `id`, as `/landing` and the batch page both give it.
fn verdicts(d: &Arc<Daemon>, port: u16, id: u64) -> Vec<(String, String)> {
    let v = landing(port);
    let row = v["batches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == id)
        .expect("the batch");
    let listed: Vec<(String, String)> = row["red_tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let s = |k: &str| t[k].as_str().unwrap_or_default().to_string();
            (s("name"), s("baseVerdict"))
        })
        .collect();
    let world = d.world().unwrap();
    let page: Vec<(String, String)> = Ctx::new(d, &world)
        .batch_detail(id)
        .red_tests
        .into_iter()
        .map(|t| (t.name, t.base_verdict))
        .collect();
    assert_eq!(listed, page);
    listed
}

fn pair(test: &str, verdict: &str) -> (String, String) {
    (test.into(), verdict.into())
}

#[test]
fn the_landing_view_shows_develops_known_red_set() {
    let (s, d) = start_with_suite();
    let port = serve(&d);
    let project = |v: &Value| {
        v["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["project"] == "scratch")
            .expect("the project")
            .clone()
    };
    assert!(project(&landing(port))["develop_red"].is_null());

    known(&d, "a::one", 7);
    known(&d, "a::two", 9);
    // Another project's entry is not this one's.
    let now = now_ms();
    d.store
        .ledger_seen_red_with(
            "integration",
            "other::three",
            "base",
            "abc",
            now,
            "",
            "elsewhere",
            now + 3_600_000,
        )
        .unwrap();
    quarantined(&d, "a::fixed", "mason", 4, Some(17));
    let confirming_line = "1 fixed test being confirmed on main (#4 17/20)";
    let tip = sh(&s.repo, &["rev-parse", "origin/main"]);
    let line = format!("main red at {}: 2 tests (fix #7, #9)", &tip.trim()[..10]);
    let red = project(&landing(port))["develop_red"].clone();
    assert_eq!(red["line"], line.as_str(), "{red}");
    assert_eq!(
        red["tests"][0],
        json!({"suite": "integration", "test": "a::one",
               "first_base": "0123456789abcdef", "fix": "task #7"}),
        "{red}"
    );
    assert_eq!(red["tests"].as_array().unwrap().len(), 2, "{red}");
    // The monitors' card carries the same line.
    let world = d.world().unwrap();
    let view = Ctx::new(&d, &world).landing("");
    let card = view.cards.iter().find(|c| c.project == "scratch").unwrap();
    assert_eq!(card.develop_red, line);
    assert_eq!(card.develop_confirming, confirming_line);
    let confirming = project(&landing(port))["develop_confirming"].clone();
    assert_eq!(confirming["line"], confirming_line, "{confirming}");
    assert_eq!(confirming["tests"][0]["test"], "a::fixed", "{confirming}");
}

#[test]
fn a_batch_red_line_says_its_base_verdict() {
    let (_s, d) = start();
    let port = serve(&d);
    known(&d, "held", 7);
    let id = batch(
        &d,
        &[
            ("held", "not_run"),
            ("fine", "green"),
            ("unread", "not_run"),
        ],
    );
    let mut got = verdicts(&d, port, id);
    got.sort();
    assert_eq!(
        got,
        vec![
            pair("fine", "green at the base"),
            pair("held", "red at the base (ledger, fix #7)"),
            pair("unread", "unknown at the base"),
        ]
    );
    // Once the batch is over, what the ledger holds now says nothing of what it saw.
    d.store.abandon_batch(id, "over", now_ms()).unwrap();
    assert!(verdicts(&d, port, id).contains(&pair("held", "unknown at the base")));
}

#[test]
fn a_red_known_from_another_batch_names_it() {
    let (_s, d) = start();
    let port = serve(&d);
    let id = batch(&d, &[("shared", "not_run")]);
    let other = id + 100;
    cross_batch_red::edit(&d, "scratch", move |all| {
        all.push(Sighting {
            batch: other,
            suite: "integration".into(),
            test: "shared".into(),
            at_ms: now_ms(),
            ..Default::default()
        });
    });
    assert_eq!(
        verdicts(&d, port, id),
        vec![pair(
            "shared",
            &format!("known in another batch (#{other})")
        )]
    );
}
