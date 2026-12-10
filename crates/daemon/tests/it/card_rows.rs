// SPDX-License-Identifier: GPL-3.0-or-later

//! #2215: a graph node and a landing item carry the task's `TaskRow`, equal to the sidebar's
//! row for the same task with `body` empty.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn expect(ctx: &mason_daemon::views::Ctx, id: u64) -> mason_protocol::TaskRow {
    let t = ctx.w.tasks.get(&TaskId(id)).unwrap();
    let mut r = ctx.row(t);
    r.body.clear();
    r
}

#[test]
fn graph_nodes_and_landing_items_carry_the_sidebar_row_without_the_body() {
    let w = world(
        "window = \"600s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[],
    );
    let pid = w.d.project_id_by_name("scratch").unwrap();
    w.d.landing().set_draining(true);
    let t: Vec<TaskId> = (1..=2)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("x/{i}.txt"), "1")]))
        .collect();
    wait_for("two queued", 60, || w.d.landing().queued(pid).len() == 2);

    let world = w.d.world().unwrap();
    let ctx = mason_daemon::views::Ctx::new(&w.d, &world);
    let g = mason_daemon::task_graph_view::task_graph(&ctx, "");
    assert!(!g.nodes.is_empty());
    for n in &g.nodes {
        let row = n.row.clone().expect("graph node row");
        assert!(row.body.is_empty());
        assert_eq!(row, expect(&ctx, n.id), "node {}", n.key);
    }
    for id in &t {
        assert!(g.nodes.iter().any(|n| n.id == id.0));
    }

    let items = ctx.landing("").items;
    assert!(!items.is_empty());
    for l in &items {
        let row = l.row.clone().expect("landing row");
        assert!(row.body.is_empty());
        assert_eq!(row, expect(&ctx, l.task), "item {}", l.key);
    }
}
