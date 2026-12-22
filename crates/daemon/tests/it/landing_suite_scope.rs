// SPDX-License-Identifier: GPL-3.0-or-later

use super::ci_schedule::{
    narrowing_world, narrowing_world_landing, narrowing_world_on, SUITES_SCHEDULE,
};
use crate::support::{describe_task, lw, sh, wait_for, wait_for_reporting};
use mason_core::TaskId;
use mason_daemon::{batch_suite, place, placetimes, selfguard, views::Ctx};
use mason_protocol::BatchSuiteRun;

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
        r.placed.contains("~13 min on marmot (p50-p90 13-13 min, 10 runs)"),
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
