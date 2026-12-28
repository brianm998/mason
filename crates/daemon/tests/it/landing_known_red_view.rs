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
    let (s, d) = start();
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
