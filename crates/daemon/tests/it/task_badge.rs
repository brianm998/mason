// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

//! #2206: a running task whose progress record is older than its `stale_after_ms` shows a
//! `quiet` badge in TASK_GRAPH and in its task row, and the badge is gone when the record is
//! fresh. The view's clock is `Ctx::now`, so the test moves it and never sleeps.

use crate::support;
use mason_core::*;
use serde_json::json;
use support::*;

/// A develop turn that waits (up to about 120 s) for `release` to exist.
fn gated_develop(release: &std::path::Path) -> serde_json::Value {
    let gate = format!(
        "for i in $(seq 1 1200); do [ -f '{}' ] && exit 0; sleep 0.1; done",
        release.display()
    );
    let mut turn = vec![json!({"say": "working"}), json!({"sh": gate})];
    turn.extend(develop_turn().as_array().unwrap().iter().cloned());
    json!({"steps": {"explore": [explore_turn()], "develop": [turn]}})
}

#[test]
fn a_running_task_with_an_old_progress_record_is_quiet_and_a_fresh_one_is_not() {
    let release = std::env::temp_dir().join(format!("mason-task-badge-{}", std::process::id()));
    let _ = std::fs::remove_file(&release);
    let s = Scratch::new("test -f hello.txt", gated_develop(&release));
    let d = s.start();
    let t = file_task(&d, "Quiet task");
    let mut rec = None;
    wait_for("the develop step's record", 60, || {
        rec = d
            .progress_of_task(t)
            .into_iter()
            .find(|p| p.step == "develop" && p.updated_at_ms > 0);
        rec.is_some()
    });
    let rec = rec.unwrap();
    let world = d.world().unwrap();

    // The record as it is now: nothing is wrong.
    let mut ctx = mason_daemon::views::Ctx::new(&d, &world);
    ctx.now = rec.updated_at_ms.max(ctx.now);
    let fresh = ctx.row(world.tasks.get(&t).unwrap());
    assert_eq!(fresh.badge, None, "a fresh record has no badge");

    // Far enough on, the same record is past its `stale_after_ms`.
    ctx.now = mason_daemon::daemon::now_ms() + rec.stale_after_ms + 60_000;
    let row = ctx.row(world.tasks.get(&t).unwrap());
    let b = row.badge.clone().expect("a quiet badge on the row");
    assert_eq!((b.kind.as_str(), b.level.as_str()), ("quiet", "warn"));
    assert!(b.text.starts_with("No output for "), "{}", b.text);
    assert!(b.since_ms > 0);
    let g = mason_daemon::task_graph_view::task_graph(&ctx, "");
    let node = g.nodes.iter().find(|n| n.id == t.0).expect("the node");
    assert_eq!(node.badge, Some(b), "the node carries the row's badge");

    // Output arrives: the record moves, and a view at that time has no badge.
    ctx.now = rec.updated_at_ms;
    let row = ctx.row(world.tasks.get(&t).unwrap());
    assert_eq!(row.badge, None);

    std::fs::write(&release, b"go").unwrap();
    wait_state(&d, t, State::Landed, 90);
    let _ = std::fs::remove_file(&release);
}
