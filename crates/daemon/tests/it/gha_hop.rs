// SPDX-License-Identifier: GPL-3.0-or-later

//! #1956: a test step waiting for a GitHub runner moves to a node that has room.
//!
//! A project in `remote` mode with a node. The (fake) GitHub pool is full, so a step's request for
//! a runner unit waits in the broker's line. The fake node goes from full to free: the next sweep
//! (what each node status poll runs) re-opens the waiting request for the node's unit and the
//! step is granted it, without the GitHub pool ever granting it. Nothing here asserts a duration:
//! each step waits for the state it names. What is not run: the suite's command on a node (the
//! two-daemon rig in `tests/nodes.rs` covers a run on a node), only the lease the run holds.

use crate::support::*;
use mason_core::TaskId;
use mason_daemon::sched::{HopTarget, Lease};
use mason_daemon::Daemon;
use mason_scheduler::{Needs, Rank};
use mason_testing::{ParserKind, Suite};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub(crate) const NID: &str = "n1";

pub(crate) fn status(running: u64, xcode: bool) -> Value {
    json!({
        "accepting": true,
        "jobs": {"max": 2, "running": running},
        "toolchains": {"rust": ["1.96.0"], "xcode": if xcode { json!(["16.0"]) } else { json!([]) }},
        "needs": {},
    })
}

/// A scratch world whose project goes to GitHub or a node (`remote` mode), with `[nodes]` on.
pub(crate) fn world(nodes_toml: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", happy_script());
    let (url, _, _server) = crate::landing::silent_github();
    std::env::set_var("MASON_T1956_TOKEN", "x");
    s.write_project(
        "scratch",
        "true",
        &format!(
            "[remote_runs]\nkind = \"github-actions\"\napi = \"{url}\"\nrepo = \"o/r\"\n\
             token = \"env:MASON_T1956_TOKEN\"\nruns_on = \"ubuntu-latest\"\n"
        ),
    );
    std::fs::write(s.config_dir.join("remote.toml"), "mode = \"remote\"\n").unwrap();
    std::fs::write(s.config_dir.join("daemon.toml"), nodes_toml).unwrap();
    let d = s.start();
    // The GitHub pool has one unit, and another project's run holds it: the account is full.
    d.broker.set_limit("gha", 1).unwrap();
    d.broker.set_limit("gha-macos", 1).unwrap();
    (s, d)
}

pub(crate) fn suite(runs_on: Option<&str>) -> Arc<Suite> {
    let mut s = Suite::new("cargo-workspace", "cargo test", ParserKind::Regex);
    s.runs_on = runs_on.map(String::from);
    Arc::new(s)
}

/// The step's request for a runner unit, on a thread; the lease comes back when granted.
pub(crate) fn ask(
    d: &Arc<Daemon>,
    task: u64,
    suite: Arc<Suite>,
    units: &[(&str, u32)],
) -> std::sync::mpsc::Receiver<Lease> {
    let (tx, rx) = std::sync::mpsc::channel();
    let d = d.clone();
    let units: Vec<(String, u32)> = units.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    std::thread::spawn(move || {
        let needs = Needs {
            exclusive: false,
            amounts: units.into_iter().collect(),
            ..Default::default()
        };
        let lease = d
            .broker
            .acquire_hopping(
                TaskId(task),
                &format!("#{task}"),
                Rank::new(false, 3, 2, task, task, false),
                needs,
                &|| true,
                &mut |_| {},
                false,
                None,
                HopTarget {
                    project: "scratch".into(),
                    task: Some(TaskId(task)),
                    suite,
                },
            )
            .unwrap();
        let _ = tx.send(lease);
    });
    rx
}

pub(crate) fn hold(d: &Arc<Daemon>, resource: &str, task: u64) -> Lease {
    d.broker
        .acquire(
            TaskId(task),
            "other",
            Rank::new(false, 3, 2, task, task, false),
            Needs::of(&[(resource, 1)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap()
}

pub(crate) fn queued(d: &Arc<Daemon>, n: usize) {
    wait_for("the request queued for runner units", 60, || {
        d.broker.hop_candidates().len() >= n
    });
}

pub(crate) fn node_full(d: &Arc<Daemon>) -> Lease {
    let res = mason_daemon::nodes::resource(NID);
    d.nodes.seed(NID, "marmot", status(1, false));
    d.broker.set_pool_units(&res, 1);
    hold(d, &res, 900)
}

pub(crate) const ON: &str = "[nodes]\nenabled = true\n";

#[test]
fn a_step_waiting_for_a_full_github_pool_moves_to_the_node_when_it_has_room() {
    let (_s, d) = world(ON);
    let _other = hold(&d, "gha", 901);
    let busy = node_full(&d);
    let rx = ask(&d, 7, suite(None), &[("gha", 1)]);
    queued(&d, 1);
    // The node is full: nothing moves.
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0);
    assert!(rx.try_recv().is_err());
    // The node frees a unit; its poll updates the pool and runs the sweep.
    drop(busy);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 1);
    let lease = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("granted the node's unit");
    assert_eq!(lease.node().as_deref(), Some(NID));
    assert!(
        lease.units().is_empty(),
        "no runner unit was ever granted to it"
    );
    assert_eq!(
        d.broker.used("gha"),
        1,
        "only the other project's run holds the pool"
    );
    let seen = mason_daemon::place::seen(Some(7));
    let text = seen[0]["why"].as_str().unwrap();
    assert!(
        text.contains("moved from the GitHub line to node marmot: it had room after"),
        "{text}"
    );
    assert_eq!(seen[0]["where"], "node");
}

/// A move is remembered for the daemon that made it only. Every scratch world has a project
/// `scratch` with tasks from 0, and one world's move sent another world's cargo suite to a node it
/// did not have (`step_slot_idle` then waited 900 s for a line that never formed).
#[test]
fn a_move_in_one_daemon_places_nothing_in_another() {
    let (_s, d) = world(ON);
    let _other = hold(&d, "gha", 901);
    let rx = ask(&d, 0, suite(None), &[("gha", 1)]);
    queued(&d, 1);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 1);
    let _lease = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("granted the node's unit");
    let at = |d: &Daemon| {
        let p = mason_daemon::place::place_of(d, "scratch", Some(0), &suite(None), "suite");
        matches!(p, mason_daemon::place::Place::Node { .. })
    };
    assert!(at(&d));
    // A plain local world, as `step_slot_idle` has: a task's home host is not picked for it, so the
    // remembered move is what decides.
    let s2 = Scratch::new("true", happy_script());
    s2.write_project("scratch", "true", "");
    let other = s2.start();
    assert!(!at(&other));
}

#[test]
fn nothing_moves_when_nodes_prefer_github() {
    let (_s, d) = world("[nodes]\nenabled = true\nprefer = \"github\"\n");
    let _other = hold(&d, "gha", 901);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    let rx = ask(&d, 7, suite(None), &[("gha", 1)]);
    queued(&d, 1);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0);
    assert!(rx.try_recv().is_err());
    assert_eq!(d.broker.hop_candidates().len(), 1);
}

#[test]
fn a_macos_suite_moves_only_to_a_node_with_xcode() {
    let (_s, d) = world(ON);
    let _other = hold(&d, "gha", 901);
    let _other_macos = hold(&d, "gha-macos", 902);
    let res = mason_daemon::nodes::resource(NID);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker.set_pool_units(&res, 2);
    let rx = ask(
        &d,
        7,
        suite(Some("macos-latest")),
        &[("gha", 1), ("gha-macos", 1)],
    );
    queued(&d, 1);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0, "no Xcode on the node");
    assert!(rx.try_recv().is_err());
    d.nodes.seed(NID, "marmot", status(0, true));
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 1);
    let lease = rx.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(lease.node().as_deref(), Some(NID));
}

#[test]
fn a_suite_the_node_refused_lately_does_not_move_to_it() {
    let (_s, d) = world(ON);
    let _other = hold(&d, "gha", 901);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert!(d
        .nodes
        .refuse(NID, "scratch", "cargo-workspace", "t7r1-a", now));
    let rx = ask(&d, 7, suite(None), &[("gha", 1)]);
    queued(&d, 1);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0);
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_run_already_granted_a_runner_is_not_moved_when_the_node_frees() {
    let (_s, d) = world(ON);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    // The pool has room, so the request is granted at once: it is never waiting.
    let rx = ask(&d, 7, suite(None), &[("gha", 1)]);
    let lease = rx.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0);
    assert!(lease.node().is_none() && !lease.units().is_empty());
}
