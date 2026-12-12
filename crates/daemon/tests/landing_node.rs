// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the fixtures use permission bits and git.

//! A landing batch's lint tier and build floor can run on a paired node. With `where = "remote"`
//! (the lint tier) or `floor_where = "remote"` (the build floor) the check is placed as any
//! other: a project whose mode is `remote` and that has a node sends it there. The node's unit
//! is what the check holds while it is out, not a slot on this Mac, and the batch note says
//! which machine ran it ("on node b").
//!
//! This is its own target because it sets environment variables (as `nodes.rs` does). Nothing
//! about timing is asserted.

mod support;
use axum::extract::State;
use axum::Json;
use mason_daemon::{node_serve, nodes};
use serde_json::json;
use support::*;

/// The worlds are a limited set (`support::world_limit`): one test at a time holds two.
static WORLDS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A node paired with the coordinator of `w`, accepting work. Both returned values must outlive
/// the runs: the node's directories and the runtime its listener is on.
fn node_for(w: &support::lw::W) -> (Scratch, tokio::runtime::Runtime) {
    let sb = Scratch::new("true", json!({"steps": {}}));
    let b = sb.start_with(|c| {
        c.node.serve = true;
        c.node.port = 0;
        c.node.bind = vec![std::net::IpAddr::from([127, 0, 0, 1])];
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let port = rt.block_on(node_serve::start(b.clone())).unwrap();
    std::fs::write(
        w.s.config_dir.join("daemon.toml"),
        "[nodes]\nenabled = true\n",
    )
    .unwrap();
    let v = rt
        .block_on(node_serve::issue_code(State(b.clone())))
        .unwrap()
        .0;
    let _ = rt
        .block_on(nodes::add(
            State(w.d.clone()),
            Json(json!({
                "host": format!("127.0.0.1:{port}"), "fp": v["fingerprint"], "code": v["code"],
                "name": "b",
            })),
        ))
        .map_err(|e| e.1 .0["error"].clone())
        .unwrap();
    let _ = rt
        .block_on(node_serve::accept(
            State(b.clone()),
            axum::http::HeaderMap::new(),
            Json(json!({"on": true})),
        ))
        .unwrap();
    rt.block_on(nodes::poll_once(&w.d));
    (sb, rt)
}

fn env() {
    // The checks script reads MASON_NODE to tell where it ran. When this test itself runs on a
    // node the variable is inherited, so every local run would look remote.
    std::env::remove_var("MASON_NODE");
    std::env::set_var(
        "MASON_NODE_TOOLCHAINS",
        r#"{"rust":["1.96.0"],"xcode":[],"java":[]}"#,
    );
    std::env::set_var("MASON_NODE_POLL_MS", "50");
    std::env::set_var("MASON_NO_MDNS", "1");
    // The node here is in-process and would judge the host's own swap and memory pressure, and
    // refuse the job on a busy Mac. Pin both readings (1 = normal pressure).
    std::env::set_var("MASON_TEST_SWAP_USED_MB", "0");
    std::env::set_var("MASON_TEST_MEM_PRESSURE", "1");
}

fn remote_mode(w: &support::lw::W) {
    let name = w.d.projects().values().next().unwrap().id.clone();
    mason_daemon::place::set_project_mode(&w.d, &name, mason_daemon::place::Mode::Remote).unwrap();
}

/// The notes of every batch of the project, as the monitor shows them.
fn notes(w: &support::lw::W) -> String {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every suite appends its name to `ran` when it runs where `MASON_NODE` is set; `lint` is red
/// when a file `red.lint` is in the tree.
fn checks(ran: &std::path::Path) -> String {
    format!(
        "#!/bin/sh\nn=\"$1\"\nif [ -n \"$MASON_NODE\" ]; then echo \"$n\" >> {}; fi\necho 1..1\nif [ \"$n\" = lint ] && [ -n \"$(find . -name red.lint -not -path './.git/*')\" ]; then\n  echo \"not ok 1 - lint\"\n  exit 1\nfi\necho \"ok 1 - $n\"\n",
        ran.display()
    )
}

#[test]
fn a_lint_tier_sent_remote_runs_on_the_node_and_the_note_names_it() {
    env();
    let _one_at_a_time = WORLDS.lock().unwrap_or_else(|e| e.into_inner());
    let marks = tempfile::tempdir().unwrap();
    let ran = marks.path().join("ran-on-node");
    let w = support::lw::world(
        "window = \"1s\"\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\nwhere = \"remote\"\n",
        &[("checks.sh", &checks(&ran))],
    );
    let (_sb, _rt) = node_for(&w);
    remote_mode(&w);

    let t = w.task("clean", &[("x/ok.txt", "1")]);
    support::wait_for_reporting(
        "the batch to land",
        240,
        || w.landed(t),
        || {
            format!(
                "batch notes:\n{}\n{}",
                notes(&w),
                support::describe_task(&w.d, t)
            )
        },
    );
    let why = notes(&w);
    assert!(
        why.contains("lint: clean (on node b,"),
        "the note names the node: {why}"
    );
    let text = std::fs::read_to_string(&ran).unwrap_or_default();
    assert!(
        text.lines().any(|l| l == "lint"),
        "the lint ran on the node: {text:?}"
    );
}

#[test]
fn a_lint_tier_left_local_still_runs_here_whatever_the_project_mode() {
    env();
    let _one_at_a_time = WORLDS.lock().unwrap_or_else(|e| e.into_inner());
    let marks = tempfile::tempdir().unwrap();
    let ran = marks.path().join("ran-on-node");
    let w = support::lw::world(
        "window = \"1s\"\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n",
        &[("checks.sh", &checks(&ran))],
    );
    let (_sb, _rt) = node_for(&w);
    remote_mode(&w);

    let t = w.task("clean", &[("x/ok.txt", "1")]);
    support::wait_for_reporting(
        "the batch to land",
        240,
        || w.landed(t),
        || {
            format!(
                "batch notes:\n{}\n{}",
                notes(&w),
                support::describe_task(&w.d, t)
            )
        },
    );
    let why = notes(&w);
    assert!(why.contains("lint: clean (on this Mac,"), "{why}");
    let text = std::fs::read_to_string(&ran).unwrap_or_default();
    assert!(!text.lines().any(|l| l == "lint"), "ran here: {text:?}");
}

#[test]
fn a_build_floor_sent_remote_builds_on_the_node_and_the_note_names_it() {
    env();
    let _one_at_a_time = WORLDS.lock().unwrap_or_else(|e| e.into_inner());
    let marks = tempfile::tempdir().unwrap();
    let built = marks.path().join("built");
    let build = format!(
        "#!/bin/sh\nif [ -n \"$MASON_NODE\" ]; then echo \"$1\" >> {}; fi\nif [ -n \"$(find . -name \"red.build.$1\" -not -path './.git/*')\" ]; then\n  echo \"error[E0061]: this function takes 6 arguments but 5 arguments were supplied\"\n  exit 1\nfi\n",
        built.display()
    );
    // No batch tier: the floor is the only thing that builds the union.
    let w = support::lw::world_built(
        "window = \"1s\"\nfloor_where = \"remote\"\n",
        &[("build.sh", &build)],
    );
    let (_sb, _rt) = node_for(&w);
    remote_mode(&w);

    let t = w.task("fine", &[("a/ok.txt", "1")]);
    support::wait_for_reporting(
        "the batch to land",
        240,
        || w.landed(t),
        || {
            format!(
                "batch notes:\n{}\n{}",
                notes(&w),
                support::describe_task(&w.d, t)
            )
        },
    );
    let why = notes(&w);
    assert!(
        why.contains("builds (on node b,"),
        "the note names the node: {why}"
    );
    let text = std::fs::read_to_string(&built).unwrap_or_default();
    assert!(
        text.lines().any(|l| l == "alpha"),
        "the build ran on the node: {text:?}"
    );
}
