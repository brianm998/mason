// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch goes to a node with room when this machine is full (owner, 2026-12-30).
//!
//! The only `test-suite` slot here is held throughout, and the fake node (`batch_suite_home`)
//! records the job it is asked for and refuses it. So a job that reaches the node shows both that
//! the batch was sent there and that it did not first wait for the slot here. Nothing asserts a
//! duration. What is not run: the suite's command on a real node.

use crate::batch_suite_home::{serve_node, Starts};
use crate::support;
use mason_core::TaskId;
use mason_daemon::sched::Lease;
use mason_daemon::{batch_home, place};
use mason_scheduler::{Needs, Rank};
use support::lw::*;
use support::wait_for;

const DEFINITION: &str = r#"schema = 1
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

[resource.test-suite]
count = 1

[impact]
"a/**" = ["alpha"]

[suite.alpha]
command = "sh checks.sh alpha"
parser = "tap"
min_tests = 1
level = "unit"
uses = { test-suite = 1 }
"#;

fn favor_local_world() -> W {
    std::env::set_var("MASON_NODE_POLL_MS", "10");
    let nodes = |s: &support::Scratch| {
        std::fs::write(
            s.config_dir.join("daemon.toml"),
            "[nodes]\nenabled = true\n",
        )
        .unwrap();
        String::new()
    };
    let w = world_with(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n",
        &nodes,
        &[(".mason/mason.toml", DEFINITION)],
    );
    place::set_global(&w.d, place::Mode::FavorLocal, "test").unwrap();
    w.d.broker.declare("test-suite", 1);
    w
}

/// Take the only `test-suite` slot of this machine.
fn fill(w: &W) -> Lease {
    w.d.broker
        .acquire(
            TaskId(900),
            "another suite",
            Rank::new(false, 3, 2, 900, 900, false),
            Needs::of(&[("test-suite", 1)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap()
}

#[test]
fn a_batch_goes_to_the_node_and_takes_no_slot_here_when_this_machine_is_full() {
    let w = favor_local_world();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let starts = Starts::default();
    let _dir = serve_node(&w.d, &rt, "n1", "marmot", &starts);
    let _held = fill(&w);
    let _t = w.task("alpha", &[("a/c.txt", "1")]);
    wait_for("the node to be asked for the batch's suite", 180, || {
        !starts.lock().unwrap().is_empty()
    });
    let starts = starts.lock().unwrap();
    assert!(
        starts[0].1.contains("checks.sh alpha"),
        "not the batch's suite: {}",
        starts[0].1
    );
}

#[test]
fn a_batch_gets_a_home_only_when_this_machine_is_full_and_keeps_what_it_has() {
    let w = favor_local_world();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _dir = serve_node(&w.d, &rt, "n1", "marmot", &Starts::default());
    let mut alpha = mason_testing::Suite::new("alpha", "true", mason_testing::ParserKind::Tap);
    alpha.uses.insert("test-suite".into(), 1);
    let mut stays = alpha.clone();
    stays.remote = false;
    let data = &w.d.cfg.data_dir;
    let ask = |batch, suite| place::home_batch_when_full(&w.d, "scratch", batch, &[suite]);
    // Room here: the batch stays, as before.
    assert_eq!(ask(1, &alpha), None);
    assert!(batch_home::get(data, "scratch", 1).is_none());
    let _held = fill(&w);
    // A suite that must stay here gives no home, however full this machine is.
    assert_eq!(ask(1, &stays), None);
    let line = ask(1, &alpha).expect("a home on the node");
    assert!(
        line.contains("no test-suite slot is free here") && line.contains("marmot"),
        "{line}"
    );
    let home = batch_home::get(data, "scratch", 1).unwrap();
    assert_eq!(home.name, "marmot");
    // It has one now, and one that left its home is not sent back.
    assert_eq!(ask(1, &alpha), None);
    let left = batch_home::Step::Leave {
        why: "it was full".into(),
    };
    batch_home::apply(data, "scratch", 1, &home, &left, home.last_ms);
    assert_eq!(ask(1, &alpha), None);
}
