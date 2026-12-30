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

/// A task that could be admitted now.
fn file_now(d: &std::sync::Arc<mason_daemon::Daemon>, title: &str) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: format!("{title} body"),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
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

/// The entry that puts an admitted task into `step`.
fn entry(step: &str, state: State) -> Entry {
    Entry {
        def: mason_definition::builtin::builtin().hash.clone(),
        step: step.into(),
        state,
        route: Route::Explore,
    }
}

fn admit(d: &std::sync::Arc<mason_daemon::Daemon>, task: TaskId, step: &str, state: State) {
    d.emit(EventKind::Admitted {
        task,
        entry: Some(entry(step, state)),
    })
    .unwrap();
}

#[test]
fn the_bulk_views_are_the_per_row_views_under_pauses_freezes_caps_and_overrides() {
    let s = Scratch::new("true", happy_script());
    s.write_project("scratch", "true", "max_in_flight = 1\n");
    let d = s.start();
    let forever = u64::MAX / 4;
    // Nothing is claimed or run, so every task stays where the test puts it.
    d.store
        .add_pause("scratch", "all", "owner", 1, forever)
        .unwrap();
    let launched = file_now(&d, "launched");
    admit(&d, launched, "develop", State::Developing);
    let expected = file_now(&d, "not launched yet");
    admit(&d, expected, "develop", State::Developing);
    let landing = file_now(&d, "landing");
    admit(&d, landing, "land", State::Landing);
    let fix = file_now(&d, "fix of the freeze");
    let entry_fix = file_now(&d, "fix of the entry");
    let held = file_now(&d, "held by the cap");
    for t in [launched, expected] {
        d.store
            .set_task_override(t.0, "step.develop.model", "opus", "owner", 1)
            .unwrap();
    }
    let w = d.world().unwrap();
    let run = w
        .step_runs
        .iter()
        .find(|(_, r)| r.task == launched)
        .map(|(id, _)| id.0)
        .unwrap();
    d.store
        .record_launch(mason_store::LaunchRow {
            run,
            task: launched.0,
            step: "develop".into(),
            kind: "launch".into(),
            model: "sonnet".into(),
            provider: "claude".into(),
            ..Default::default()
        })
        .unwrap();
    d.store
        .set_base_red_freeze("scratch", "the base is red", Some(fix.0), 1)
        .unwrap();
    d.store
        .ledger_seen_red_with("only", "a::b", "base", "abc", 1, "boom", "scratch", forever)
        .unwrap();
    d.store.ledger_set_fix("only", "a::b", entry_fix.0).unwrap();
    d.store
        .add_batch("scratch", &landing.0.to_string(), 1)
        .unwrap();

    // Each admitted task's step thread turns it from running to waiting on the pause, at its own
    // time, and a running row differs from a waiting one: build the views only once all have.
    wait_for("the admitted tasks to wait on the pause", 60, || {
        let w = d.world().unwrap();
        [launched, expected, landing]
            .iter()
            .all(|t| matches!(w.tasks[t].activity, Activity::Waiting(_)) && w.waits.contains_key(t))
    });
    let w = d.world().unwrap();
    let bulk = Ctx::new(&d, &w);
    let mut per = Ctx::new(&d, &w).per_row();
    per.now = bulk.now;
    let sidebar = bulk.sidebar("");
    assert_eq!(sidebar, per.sidebar(""), "same sidebar through either path");
    assert_eq!(bulk.home(""), per.home(""), "same home through either path");
    assert_eq!(
        bulk.landing(""),
        per.landing(""),
        "same landing through either path"
    );

    let rows: Vec<_> = sidebar.sections.iter().flat_map(|s| &s.rows).collect();
    let row = |t: TaskId| rows.iter().find(|r| r.id == t.0).unwrap();
    assert_eq!(row(held).activity, mason_daemon::inflight::sentence(1));
    for t in [fix, entry_fix] {
        assert_eq!(row(t).activity, mason_daemon::inflight::FREEZE_ADMIT);
    }
    let model = |t: TaskId| row(t).model_use.clone().unwrap();
    assert_eq!(
        (model(launched).model.as_str(), model(launched).expected),
        ("sonnet", false)
    );
    assert_eq!(
        (model(expected).model.as_str(), model(expected).expected),
        ("opus", true)
    );
    let badge = row(launched).badge.clone().unwrap();
    assert!(badge.text.contains("paused"), "{badge:?}");
}

/// A project at its in-flight cap with `queued` tasks behind it, and the reads of one sidebar.
fn reads_of_a_sidebar(queued: usize) -> u64 {
    let s = Scratch::new("true", happy_script());
    s.write_project("scratch", "true", "max_in_flight = 1\n");
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    // Nothing is claimed or run, so every task stays where the test puts it.
    d.store
        .add_pause("scratch", "all", "owner", 1, u64::MAX / 4)
        .unwrap();
    let running = file_now(&d, "running");
    d.emit(EventKind::Admitted {
        task: running,
        entry: Some(Entry {
            def: mason_definition::builtin::builtin().hash.clone(),
            step: "develop".into(),
            state: State::Developing,
            route: Route::Explore,
        }),
    })
    .unwrap();
    for i in 0..queued {
        file_now(&d, &format!("queued {i}"));
    }
    // The daemon's own thread turns the admitted task from running to waiting on the pause, and
    // a running row reads other store rows than a waiting one: measure only once it has.
    wait_for("the admitted task to wait on the pause", 60, || {
        let w = d.world().unwrap();
        matches!(w.tasks[&running].activity, Activity::Waiting(_)) && w.waits.contains_key(&running)
    });
    let w = d.world().unwrap();
    assert!(
        d.in_flight_hold(&w, pid).is_some(),
        "the project is at its cap"
    );
    let before = mason_store::reads_on_this_thread();
    let view = Ctx::new(&d, &w).sidebar("");
    let reads = mason_store::reads_on_this_thread() - before;
    let rows = view.sections.iter().flat_map(|s| s.rows.iter()).count();
    assert!(rows > queued, "every task is in the sidebar: {rows}");
    reads
}

#[test]
fn store_reads_do_not_grow_with_the_number_of_rows() {
    assert_eq!(reads_of_a_sidebar(5), reads_of_a_sidebar(50));
}

#[test]
fn reads_are_stable_at_one_size() {
    assert_eq!(reads_of_a_sidebar(5), reads_of_a_sidebar(5));
}
