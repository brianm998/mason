// SPDX-License-Identifier: GPL-3.0-or-later

//! #3155: a task's checks and suites keep one home host instead of bouncing between a node and
//! GitHub.
//!
//! A project in `remote` mode with a seeded node and a fake GitHub (as `gha_hop`). The clock is
//! given to `place_of_at`, so nothing waits; no assertion measures a duration. What is not run:
//! a check on a real node or runner (`gha_hop` and `tests/nodes.rs` cover the lease and the run).

use crate::gha_hop::{hold, status, suite, world, NID, ON};
use mason_core::TaskId;
use mason_daemon::place::{place_of_at, Place};
use mason_daemon::{nodes, step_home};
use std::sync::Arc;

const T: u64 = 1;
const WAIT_MS: u64 = 300_000;

fn free_node(d: &Arc<mason_daemon::Daemon>) {
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker.set_pool_units(&nodes::resource(NID), 2);
}

/// Every job slot of the node is in use: two held units, and the node reports two jobs.
fn fill_node(
    d: &Arc<mason_daemon::Daemon>,
) -> (mason_daemon::sched::Lease, mason_daemon::sched::Lease) {
    d.nodes.seed(NID, "marmot", status(2, false));
    d.broker.set_pool_units(&nodes::resource(NID), 2);
    (
        hold(d, &nodes::resource(NID), 901),
        hold(d, &nodes::resource(NID), 902),
    )
}

fn named(name: &str) -> mason_testing::Suite {
    let mut s = (*suite(None)).clone();
    s.name = name.to_string();
    s
}

fn at(d: &Arc<mason_daemon::Daemon>, s: &mason_testing::Suite, now: u64) -> Place {
    place_of_at(d, "scratch", Some(T), s, "check", now)
}

fn data(d: &Arc<mason_daemon::Daemon>) -> String {
    d.cfg.data_dir.to_string_lossy().to_string()
}

fn is_node(p: &Place) -> bool {
    matches!(p, Place::Node { name, .. } if name == "marmot")
}

#[test]
fn later_checks_of_a_step_go_to_its_home_node() {
    let (_s, d) = world(ON);
    free_node(&d);
    assert!(is_node(&at(&d, &named("a"), 1_000)));
    // The node fills up; the next check of the step still queues for it, not for GitHub.
    let _a = hold(&d, &nodes::resource(NID), 901);
    let _b = hold(&d, &nodes::resource(NID), 902);
    d.nodes.seed(NID, "marmot", status(2, false));
    let p = at(&d, &named("b"), 2_000);
    assert!(is_node(&p), "{p:?}");
    assert!(step_home::switches(&data(&d), "scratch", T).is_empty());
}

#[test]
fn a_step_moves_home_only_after_the_home_is_full_past_the_wait() {
    let (_s, d) = world(ON);
    free_node(&d);
    assert!(is_node(&at(&d, &named("a"), 0)));
    let full = fill_node(&d);
    // Full, but not for longer than the wait: it stays.
    assert!(is_node(&at(&d, &named("b"), 10_000)));
    assert!(is_node(&at(&d, &named("c"), 10_000 + WAIT_MS)));
    assert!(step_home::switches(&data(&d), "scratch", T).is_empty());
    // Past the wait: the home moves to GitHub, once, with the reason.
    let p = at(&d, &named("d"), 10_001 + WAIT_MS);
    assert!(matches!(p, Place::GitHub { .. }), "{p:?}");
    let sw = step_home::switches(&data(&d), "scratch", T);
    assert_eq!(sw.len(), 1, "{sw:?}");
    assert!(sw[0].contains("full for"), "{sw:?}");
    // The node frees up: the step does not go back suite by suite.
    free_node(&d);
    drop(full);
    assert!(matches!(
        at(&d, &named("e"), 20_000 + WAIT_MS),
        Place::GitHub { .. }
    ));
    assert_eq!(step_home::switches(&data(&d), "scratch", T).len(), 1);
}

#[test]
fn a_suite_the_home_cannot_run_goes_elsewhere_without_moving_home() {
    let (_s, d) = world(ON);
    free_node(&d);
    assert!(is_node(&at(&d, &named("a"), 0)));
    // `remote = false`: this suite may not go to a node; the step's home is still the node.
    let mut stays = named("stays");
    stays.remote = false;
    let p = at(&d, &stays, 1_000);
    // (Here, or GitHub where this machine's OS cannot run it: never the home node.)
    assert!(!is_node(&p), "{p:?}");
    let h = step_home::get(&data(&d), "scratch", T).unwrap();
    assert!(matches!(h.host, step_home::Host::Node { .. }), "{h:?}");
    assert!(h.switches.is_empty());
    assert!(is_node(&at(&d, &named("b"), 2_000)));

    // A GitHub home: a suite with `github = false` does not go to GitHub, and the home stays.
    let (_s2, d2) = world(ON);
    let _full = fill_node(&d2);
    // The node is full from the first look, so the step picks GitHub... unless the node is the
    // only suite-capable host; a suite that is not for GitHub never moves the home.
    let mut no_gh = named("no-github");
    no_gh.github = false;
    let _ = place_of_at(&d2, "scratch", Some(T), &no_gh, "check", 0);
    let before = step_home::get(&data(&d2), "scratch", T).map(|h| h.switches);
    let _ = place_of_at(&d2, "scratch", Some(T), &named("x"), "check", 1_000);
    let _ = place_of_at(&d2, "scratch", Some(T), &no_gh, "check", 2_000);
    let after = step_home::get(&data(&d2), "scratch", T).map(|h| h.switches);
    assert_eq!(before.unwrap_or_default(), Vec::<String>::new());
    assert_eq!(after.unwrap_or_default(), Vec::<String>::new());
}

#[test]
fn a_queued_github_check_moves_to_the_home_node_when_it_has_room() {
    let (_s, d) = world(ON);
    let full = fill_node(&d);
    let s = named("a");
    // The node is full at the first check: the step's home is GitHub and the check queues there.
    assert!(matches!(at(&d, &s, 0), Place::GitHub { .. }));
    let mv = nodes::queued_check_move(&d, "scratch", Some(T), Some(&s)).expect("a move is set");
    assert!(
        (mv.reserve)().is_none(),
        "no node has room, so the check stays queued"
    );
    // The node frees up: the queued check may move, and the step's home goes with it, once.
    drop(full);
    free_node(&d);
    let mut unit = (mv.reserve)().expect("the node's unit is taken");
    assert_eq!(d.broker.used(&nodes::resource(NID)), 1);
    // The home goes with the run only once the run is cancelled.
    assert!(step_home::switches(&data(&d), "scratch", T).is_empty());
    unit.on_move.take().expect("the home moves with the run")();
    drop(unit);
    assert_eq!(d.broker.used(&nodes::resource(NID)), 0);
    let h = step_home::get(&data(&d), "scratch", T).unwrap();
    assert!(matches!(h.host, step_home::Host::Node { .. }), "{h:?}");
    assert_eq!(h.switches.len(), 1, "{h:?}");
    assert!(is_node(&at(&d, &named("b"), 1_000)));
}

#[test]
fn the_progress_names_the_host_a_check_runs_on() {
    // Under `coordinator_only`, the words never say "this Mac".
    let (s, d) = world("[nodes]\nenabled = true\ncoordinator_only = true\n");
    let spec = |suite: &mason_testing::Suite| mason_daemon::hostedcheck::CheckSpec {
        id_prefix: "t1-check-".into(),
        log_dir: s.data_dir.join("logs"),
        cmd: "true".into(),
        build: None,
        cwd: s.repo.clone(),
        env: vec![],
        limit: std::time::Duration::from_secs(60),
        tree: "t".into(),
        stop: None,
        holds: Default::default(),
        label: "#1 check".into(),
        place: Some((Some(TaskId(T)), Box::new(suite.clone()))),
        global: false,
        reuse_delivered: false,
    };
    free_node(&d);
    let on_node = mason_daemon::hostedcheck::where_ran(&d, &spec(&named("a")));
    assert!(on_node.contains("marmot"), "{on_node}");
    assert!(!on_node.contains("this Mac"), "{on_node}");
    // A suite that stays here on a normal Mac says so; on a coordinator it names a node or GitHub.
    let mut stays = named("stays");
    stays.remote = false;
    let said = mason_daemon::hostedcheck::where_ran(&d, &spec(&stays));
    assert!(
        !said.contains("this Mac)") || said.contains("only coordinates"),
        "{said}"
    );
    assert!(!said.starts_with("on this Mac"), "{said}");
}
