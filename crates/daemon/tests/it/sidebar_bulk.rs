// SPDX-License-Identifier: GPL-3.0-or-later

//! The sidebar reads its per-row store data once per build (bulk) and the rows are the same ones
//! each row would have read for itself.

use crate::support;
use mason_core::*;
use mason_daemon::views::Ctx;
use mason_store::ProposalRow;
use support::*;

fn file(
    d: &std::sync::Arc<mason_daemon::Daemon>,
    title: &str,
    proposed: bool,
    blockers: Vec<TaskId>,
) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: format!("{title} body"),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed,
            blockers,
            // Far ahead, so nothing is admitted while the test runs.
            not_before: Some(Timestamp(u64::MAX / 4)),
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

#[test]
fn the_bulk_sidebar_is_the_per_row_sidebar() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let queued = file(&d, "queued", false, vec![]);
    let held = file(&d, "held", false, vec![queued]);
    let prop = file(&d, "proposed", true, vec![]);
    let prop_held = file(&d, "proposed held", true, vec![queued]);
    let gone = file(&d, "gone", false, vec![]);
    d.emit(EventKind::Canceled {
        task: gone,
        delete_branch: false,
    })
    .unwrap();
    d.store
        .put_proposal(&ProposalRow {
            task: prop.0,
            project: "scratch".into(),
            source: "agent".into(),
            severity: "blocks".into(),
            route: "project".into(),
            filed_by: None,
            title: "proposed".into(),
            body: "proposed body".into(),
            evidence: String::new(),
            key: "k".into(),
            status: "open".into(),
            reject_reason: String::new(),
            publish_state: "local".into(),
            access: String::new(),
            branch: String::new(),
            pr: None,
            pr_state: String::new(),
            at: 1,
            decided_by: String::new(),
        })
        .unwrap();
    d.store.put_hold(held.0, "head", "diff", "[]", 5).unwrap();
    d.store
        .add_diagnosis(
            prop_held.0,
            "verdict",
            "{\"kind\":\"cause\",\"tasks\":[1]}",
            "pending",
            7,
            0,
        )
        .unwrap();
    let w = d.world().unwrap();
    // The same instant for both, since a row says how long it has been in its state.
    let bulk_ctx = Ctx::new(&d, &w);
    let mut per_ctx = Ctx::new(&d, &w).per_row();
    per_ctx.now = bulk_ctx.now;
    let bulk = bulk_ctx.sidebar("");
    let per = per_ctx.sidebar("");
    let rows: Vec<_> = bulk.sections.iter().flat_map(|s| s.rows.iter()).collect();
    assert!(rows.len() >= 5, "every kind of task is in the sidebar");
    assert!(
        rows.iter().any(|r| !r.proposal.is_empty()),
        "the proposal tag is read"
    );
    assert!(
        rows.iter().any(|r| !r.blocker_links.is_empty()),
        "blocker links are read"
    );
    assert_eq!(bulk, per, "same rows through either path");
}
