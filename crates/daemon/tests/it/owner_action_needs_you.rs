// SPDX-License-Identifier: GPL-3.0-or-later

//! An owner-action task that waits on the owner counts as stuck / Needs you (#2711): the tile,
//! the header count, Home's list, the task graph and the alert all agree, and it leaves the
//! pile once paused or every item is done.

use crate::support::*;
use mason_core::*;
use mason_daemon::views::Ctx;
use mason_daemon::{attention, owneraction};
use serde_json::{json, Value};
use std::sync::Arc;

fn world() -> (Scratch, Arc<mason_daemon::Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn file(d: &Arc<mason_daemon::Daemon>, pid: ProjectId) -> TaskId {
    let v: Value = json!([
        {"name": "SECRETS", "scope": "manual", "how": "add the secrets\nthen say so"},
        {"name": "DRY_RUN", "scope": "manual", "how": "run the dry run"}
    ]);
    let list = owneraction::parse_checklist(&v).unwrap();
    owneraction::file(d, pid, "first release", "Do these by hand.", list, vec![]).unwrap()
}

fn stuck_count(ctx: &Ctx) -> u32 {
    ctx.header("")
        .counts
        .iter()
        .find(|c| c.state == "needs_attention")
        .map_or(0, |c| c.count)
}

fn owner_alerts(d: &Arc<mason_daemon::Daemon>) -> Vec<(String, String, String)> {
    attention::alerts_now(d)
        .into_iter()
        .filter(|a| a.0.starts_with("owner_action:"))
        .collect()
}

#[test]
fn an_open_owner_action_task_is_stuck_counted_listed_and_alerted() {
    let (_s, d, pid) = world();
    let t = file(&d, pid);
    let w = d.world().unwrap();
    let ctx = Ctx::new(&d, &w);
    assert_eq!(task_of(&d, t).state, State::Queued);
    assert_eq!(stuck_count(&ctx), 1);
    assert_eq!(ctx.header("").attention, 1);
    let home = ctx.home("");
    assert_eq!(home.attention.len(), 1);
    let n = home.attention[0].owner_action.clone().expect("a need");
    assert_eq!((n.done, n.total), (0, 2));
    assert_eq!(n.name, "SECRETS");
    assert_eq!(n.kind, "manual");
    assert_eq!(n.how, "add the secrets");
    assert!(n.summary.contains("Do these by hand"), "{}", n.summary);
    let a = owner_alerts(&d);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(a[0].0, format!("owner_action:{}", t.0));
    assert_eq!(a[0].1, "needs_you");
    assert!(
        a[0].2.contains("2 of 2 steps left, next SECRETS"),
        "{}",
        a[0].2
    );
    let g = mason_daemon::task_graph_view::task_graph(&ctx, "scratch");
    let node = g.nodes.iter().find(|n| n.id == t.0).unwrap();
    assert_eq!(node.status, "problem", "{node:?}");
}

#[test]
fn a_ticked_task_leaves_the_pile_in_the_grace_and_a_paused_one_is_never_in_it() {
    let (_s, d, pid) = world();
    let t = file(&d, pid);
    owneraction::tick(&d, t, "SECRETS").unwrap();
    {
        let w = d.world().unwrap();
        let ctx = Ctx::new(&d, &w);
        assert_eq!(stuck_count(&ctx), 1);
        assert_eq!(
            ctx.home("").attention[0]
                .owner_action
                .as_ref()
                .unwrap()
                .done,
            1
        );
    }
    owneraction::tick(&d, t, "DRY_RUN").unwrap();
    {
        let w = d.world().unwrap();
        let ctx = Ctx::new(&d, &w);
        assert_eq!(stuck_count(&ctx), 0);
        assert_eq!(ctx.header("").attention, 0);
        assert!(ctx.home("").attention.is_empty());
        assert!(owner_alerts(&d).is_empty());
    }
    let t2 = file(&d, pid);
    d.emit(EventKind::Paused { task: t2 }).unwrap();
    let w = d.world().unwrap();
    let ctx = Ctx::new(&d, &w);
    assert_eq!(stuck_count(&ctx), 0);
    assert!(ctx.home("").attention.is_empty());
    assert!(owner_alerts(&d).is_empty());
}

#[test]
fn a_plain_queued_task_is_not_in_the_pile() {
    let (_s, d, pid) = world();
    let t = file_plain(&d, pid);
    assert_eq!(task_of(&d, t).state, State::Queued);
    let w = d.world().unwrap();
    let ctx = Ctx::new(&d, &w);
    assert_eq!(stuck_count(&ctx), 0);
    assert!(ctx.home("").attention.is_empty());
}
