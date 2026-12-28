// SPDX-License-Identifier: GPL-3.0-or-later

//! #2771: a node's own job list is shown by owner beside the broker's count, and a node that runs
//! more than the broker holds says which jobs are not held.
//!
//! Not run: a real node (its status is seeded) and the real poll cadence (the poll counter is
//! driven by calling `release_stale_holds` directly).

use crate::gha_hop::{hold, world, NID, ON};
use mason_daemon::nodes;
use serde_json::json;

fn status_with(jobs: &[(&str, u64, bool)]) -> serde_json::Value {
    json!({
        "accepting": true,
        "jobs": {
            "max": 10, "running": jobs.len(),
            "list": jobs.iter().map(|(id, quiet, mine)| json!({
                "id": id, "project": "scratch", "phase": "cargo-workspace",
                "started_ms": 1, "quiet_s": quiet, "mine": mine,
            })).collect::<Vec<_>>(),
        },
        "toolchains": {"rust": ["1.96.0"], "xcode": []},
        "needs": {},
    })
}

#[test]
fn a_node_running_three_jobs_with_one_held_lists_two_as_not_held() {
    let (_s, d) = world(ON);
    let res = nodes::resource(NID);
    d.broker.set_pool_units(&res, 10);
    d.nodes.seed(
        NID,
        "marmot",
        status_with(&[
            ("t2650r1", 0, true),
            ("t2651r1", 0, true),
            ("t77r1", 700, false),
        ]),
    );
    let _h = hold(&d, &res, 2650);
    let views = nodes::count_views(&d);
    let jobs = views[0]["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 3);
    assert_eq!(
        jobs.iter().filter(|j| j["held"] == false).count(),
        2,
        "{jobs:?}"
    );
    let gap = views[0]["gap"].as_str().expect("a gap line");
    assert!(
        gap.starts_with("marmot runs 3 jobs, broker holds 1: 2 not held"),
        "{gap}"
    );
    assert!(gap.contains("suite #2651 cargo-workspace"), "{gap}");
    assert!(gap.contains("other coordinator"), "{gap}");
    let quiet: Vec<_> = jobs.iter().filter(|j| j["quiet"] == true).collect();
    assert_eq!(quiet.len(), 1, "only the job silent past the rule is quiet");
}

#[test]
fn the_gap_is_a_notice_only_once_it_outlasts_one_poll_cycle() {
    let (_s, d) = world(ON);
    let res = nodes::resource(NID);
    d.broker.set_pool_units(&res, 10);
    d.nodes
        .seed(NID, "marmot", status_with(&[("t2651r1", 0, true)]));
    nodes::release_stale_holds(&d, 0);
    assert_eq!(nodes::count_views(&d)[0]["gap_notice"], false);
    nodes::release_stale_holds(&d, 1);
    assert_eq!(nodes::count_views(&d)[0]["gap_notice"], true);
    // The node reports nothing running: the gap and its count go.
    d.nodes.seed(NID, "marmot", status_with(&[]));
    nodes::release_stale_holds(&d, 2);
    let v = &nodes::count_views(&d)[0];
    assert_eq!(v["gap_notice"], false);
    assert!(v["gap"].is_null());
}

#[test]
fn a_holder_with_no_job_is_released_though_jobs_without_a_unit_fill_the_node() {
    let (_s, d) = world(ON);
    let res = nodes::resource(NID);
    d.broker.set_pool_units(&res, 10);
    // Two units held and two jobs running: #2650's own, and one of another coordinator.
    d.nodes.seed(
        NID,
        "marmot",
        status_with(&[("t2650r1", 0, true), ("t77r1", 0, false)]),
    );
    let _running = hold(&d, &res, 2650);
    let _idle = hold(&d, &res, 3647);
    assert!(nodes::release_stale_holds(&d, 0).is_empty(), "grace begins");
    assert!(nodes::release_stale_holds(&d, 179_999).is_empty());
    let out = nodes::release_stale_holds(&d, 180_000);
    assert_eq!(
        out.iter().map(|r| (r.task, r.units)).collect::<Vec<_>>(),
        [(Some(3647), 1)],
        "{out:?}"
    );
    assert_eq!(d.broker.used(&res), 1);
    assert_eq!(
        nodes::count_views(&d)[0]["released"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
