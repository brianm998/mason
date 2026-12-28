// SPDX-License-Identifier: GPL-3.0-or-later

use super::ci_schedule::{
    narrowing_world, narrowing_world_landing, narrowing_world_on, SUITES_SCHEDULE,
};
use crate::support::{describe_task, lw, sh, wait_for, wait_for_reporting};
use mason_core::TaskId;
use mason_daemon::{batch_suite, landing_eta, place, placetimes, selfguard, suites, views::Ctx};
use mason_protocol::{BatchSuiteRun, BatchSuiteSegment};

fn landed(w: &lw::W, task: TaskId) -> BatchSuiteRun {
    // A batch that never lands says where it stopped: the task's steps and logs, and the batches.
    wait_for_reporting(
        "batch to land",
        120,
        || w.landed(task),
        || {
            let batches = w.d.store.batches(Some("scratch"), 10).unwrap_or_default();
            format!("{}\nbatches: {batches:#?}", describe_task(&w.d, task))
        },
    );
    let batch =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .find(|b| b.tasks == task.0.to_string())
            .unwrap();
    let world = w.d.world().unwrap();
    let report = Ctx::new(&w.d, &world).batch_detail(batch.id);
    report
        .suite_runs
        .into_iter()
        .find(|r| r.suite == "cargo")
        .expect("cargo report")
}

#[test]
fn definition_then_one_crate_in_landing() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world_on(&dir.path().join("ran"), SUITES_SCHEDULE);
    let path = ".mason/mason.toml";
    let def = sh(&w.s.repo, &["show", "origin/main:.mason/mason.toml"]);
    let edit = def.replace("whole\"", "whole changed\"");
    assert_ne!(edit, def);
    let first = w.task("definition", &[(path, &edit)]);
    // A definition change waits for the owner before it lands: approve it as the owner would.
    wait_for("the definition hold", 120, || {
        w.d.store.hold(first.0).unwrap().is_some()
    });
    let owner = w.d.cfg.owner_names[0].clone();
    assert!(selfguard::approve(&w.d, first, &owner).unwrap());
    let whole = landed(&w, first);
    let why = format!("whole: {path} changed (#{})", first.0);
    assert!(whole.scope.contains(&why), "{whole:?}");
    assert!(whole.scope.contains("definition:"), "{whole:?}");
    assert!(whole.placed.contains("this Mac"), "{whole:?}");
    assert_eq!(whole.segments.last().unwrap().phase, "run");
    w.d.store
        .put_suite_size("scratch", "cargo", "", 20, 1)
        .unwrap();
    let second = w.task("crate", &[("crates/a/src/lib.rs", "// changed\n")]);
    let narrow = landed(&w, second);
    assert!(
        narrow.scope.contains("narrowed (1 of ~20 tests)"),
        "{narrow:?}"
    );
}

#[test]
fn forced_batch_names_the_rule() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world_landing(&dir.path().join("ran"),SUITES_SCHEDULE,
        "window = '1s'\n[[tier]]\nname = 'batch'\nsuites = ['cargo']\nnarrow = true\nwhole_every = { landings = 1, max_age = '24h' }\n");
    let run = landed(&w, w.task("one", &[("crates/a/src/lib.rs", "// one\n")]));
    assert!(
        run.scope.contains("whole: whole_every: 1 landings"),
        "{run:?}"
    );
}

#[test]
fn node_placement_snapshots_busy_pool_and_history_before_the_run() {
    use mason_scheduler::{Needs, Rank, GHA};
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let d = &w.d;
    d.broker.set_limit(GHA, 1).unwrap();
    let Ok(_held) = d.broker.acquire(
        TaskId(500),
        "runner",
        Rank::new(false, 0, 0, 1, 1, false),
        Needs::of(&[(GHA, 1)]),
        &|| true,
        &mut |_| {},
    ) else {
        panic!("runner lease")
    };
    for _ in 0..10 {
        placetimes::record(d, "scratch", "cargo", "m", "marmot", 780_000, 0, false);
    }
    // A Linux host, the OS of the plain facts' `ubuntu-latest` runner, so the placement is the
    // same on any machine that runs the test.
    let mut facts = place::Facts::plain(place::Mode::Remote);
    facts.host_os = mason_daemon::nodes::Os::Linux;
    facts.nodes.push(place::NodeRoom {
        nid: "m".into(),
        name: "marmot".into(),
        free: 1,
        warm: false,
        die_c: None,
        ..Default::default()
    });
    let decision = place::decide(&facts);
    batch_suite::placed(d, "scratch", "b77-r", "cargo", &decision);
    batch_suite::segment(&d.store, "b77-r", "cargo", "wait", 723_000, None);
    batch_suite::segment(
        &d.store,
        "b77-r",
        "cargo",
        "run",
        2_110_000,
        Some("ran on node marmot (arm64), 35 min"),
    );
    let rows = batch_suite::read(&d.store, 77);
    let r = &rows[0];
    assert!(r.placed.contains(&decision.text()), "{r:?}");
    assert!(r.placed.contains("GitHub runner pool full"), "{r:?}");
    assert!(
        r.placed
            .contains("~13 min on marmot (p50-p90 13-13 min, 10 runs)"),
        "{r:?}"
    );
    assert_eq!(
        r.segments
            .iter()
            .map(|s| s.phase.as_str())
            .collect::<Vec<_>>(),
        ["wait", "run"]
    );
    assert_eq!(r.segments[1].host, "marmot");
    assert!(r.actual.contains("35 min"));
}

/// The stored segments of a batch's one suite run, as `(phase, ms, host)`.
fn segments(rows: &[BatchSuiteRun]) -> Vec<(&str, u64, &str)> {
    rows.iter()
        .flat_map(|r| &r.segments)
        .map(|s: &BatchSuiteSegment| (s.phase.as_str(), s.duration_ms, s.host.as_str()))
        .collect()
}

#[test]
fn a_batch_run_with_a_known_build_time_stores_build_and_run() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let store = &w.d.store;
    // 600 s ran of 900 s built and ran, in a span of 1,000,000 ms.
    batch_suite::run_segments(
        store,
        "b77-r",
        "cargo",
        1_000_000,
        Some(600),
        Some(900),
        "ran on node studio (arm64), 15 min",
    );
    let rows = batch_suite::read(store, 77);
    assert_eq!(
        segments(&rows),
        [("build", 300_000, "studio"), ("run", 700_000, "studio")]
    );
    assert!(rows[0].actual.ends_with("took 17 min"), "{rows:?}");
}

#[test]
fn a_batch_run_without_a_build_time_stores_only_run() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let store = &w.d.store;
    let cases = [
        (1, None, Some(900)),
        (2, Some(600), None),
        (3, None, None),
        // No build, and a build longer than the span: neither is split.
        (4, Some(900), Some(900)),
        (5, Some(1), Some(900)),
    ];
    for (batch, run_s, total_s) in cases {
        batch_suite::run_segments(
            store,
            &format!("b{batch}-r"),
            "cargo",
            500_000,
            run_s,
            total_s,
            "ran on GitHub (ubuntu-latest)",
        );
        let rows = batch_suite::read(store, batch);
        assert_eq!(segments(&rows), [("run", 500_000, "GitHub")], "{batch}");
    }
}

/// A suite that fails its whole run and passes a rerun by name, with a build of its own.
const FLAKY: &str = r#"#!/bin/sh
echo "1..1"
if [ "$1" = whole ]; then echo "not ok 1 - flaky"; exit 1; fi
echo "ok 1 - flaky"
"#;

#[test]
fn a_batch_rerun_names_the_host_it_ran_on() {
    let def = r#"schema = 1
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

[impact]
"src/**" = ["cargo"]

[suite.cargo]
build = "true"
command = "sh flaky.sh whole"
rerun = "sh flaky.sh rerun {tests}"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let w = lw::world(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\n",
        &[
            (".mason/mason.toml", def),
            ("flaky.sh", FLAKY),
            ("src/a.txt", ""),
        ],
    );
    let run = landed(&w, w.task("flaky", &[("src/a.txt", "changed\n")]));
    let hosts: Vec<(&str, &str)> = run
        .segments
        .iter()
        .filter(|s| s.phase != "wait")
        .map(|s| (s.phase.as_str(), s.host.as_str()))
        .collect();
    // The batch's run builds the suite before it runs it (#4153).
    assert_eq!(
        hosts,
        [
            ("build", "this Mac"),
            ("run", "this Mac"),
            ("rerun", "this Mac")
        ],
        "{run:?}"
    );

    // The failing tests run alone, after the suite's own build.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let project = w.d.project(pid).unwrap().clone();
    let failing = [("cargo".to_string(), vec!["flaky".to_string()])].into();
    let logs = tempfile::tempdir().unwrap();
    let tree = tempfile::tempdir().unwrap();
    std::fs::write(tree.path().join("flaky.sh"), FLAKY).unwrap();
    let out = suites::run_alone(
        &w.d,
        &project,
        &w.d.current_def(pid),
        &failing,
        tree.path(),
        logs.path(),
        "b88-r1xn",
        None,
        true,
        true,
        &suites::BatchCover::default(),
    );
    assert!(out.green, "{:?}", out.notes);
    let alone = batch_suite::read(&w.d.store, 88);
    let hosts: Vec<(&str, &str)> = segments(&alone).iter().map(|s| (s.0, s.2)).collect();
    assert_eq!(hosts, [("build", "this Mac"), ("rerun", "this Mac")]);

    // Reruns on two hosts are a segment each, and leave the suite's own run as it was.
    for on in [
        "ran on node studio (arm64), 5 s",
        "ran on GitHub (ubuntu-latest)",
    ] {
        batch_suite::hosted_segment(&w.d.store, "b99-r", "cargo", "rerun", 5_000, Some(on), None);
    }
    let two = batch_suite::read(&w.d.store, 99);
    assert_eq!(
        segments(&two),
        [("rerun", 5_000, "studio"), ("rerun", 5_000, "GitHub")]
    );
    assert!(two[0].actual.is_empty(), "{two:?}");
}

#[test]
fn the_eta_counts_build_as_part_of_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let d = &w.d;
    for m in [15, 20, 10, 16, 22, 15, 31, 13, 24, 19] {
        placetimes::record(
            d,
            "scratch",
            "cargo",
            placetimes::GITHUB,
            placetimes::GITHUB,
            m * 60_000,
            60_000,
            false,
        );
    }
    let estimate = |run_s: Option<u64>| {
        let id = d.store.add_batch("scratch", "1", 1_000_000).unwrap();
        d.store.add_batch_step(id, "suites", 1, 1_000_000).unwrap();
        batch_suite::run_segments(
            &d.store,
            &format!("b{id}-r"),
            "cargo",
            900_000,
            run_s,
            Some(900),
            "ran on GitHub (ubuntu-latest)",
        );
        let row = d
            .store
            .batches(Some("scratch"), 50)
            .unwrap()
            .into_iter()
            .find(|b| b.id == id)
            .unwrap();
        let entries = [mason_core::landing_step::Entry {
            step: mason_core::landing_step::StepId::Suites,
            round: 1,
            entered_ms: 1_000_000,
            left_ms: None,
            outcome: String::new(),
        }];
        let running = [mason_protocol::BatchSuiteProgress {
            name: "cargo".into(),
            place: "GitHub".into(),
            activity: "step 2 of 5".into(),
            ..Default::default()
        }];
        let est = landing_eta::for_batch(d, &row, &entries, &running, 1_000_000 + 5 * 60_000)
            .expect("estimate");
        let phases = batch_suite::read(&d.store, id)[0].segments.len();
        (phases, est.green_ms.expect("green"))
    };
    let (split, with_build) = estimate(Some(600));
    let (whole, without) = estimate(None);
    assert_eq!((split, whole), (2, 1));
    assert_eq!(with_build, without);
}
