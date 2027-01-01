// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2518: a deferred answer to a failed task's diagnosis card, and (task 4302) an answer to an
//! agent's question that waits for other tasks. The pass is driven by hand
//! (`pass_waits`); nothing here asserts a duration.

use crate::support::*;
use mason_core::*;
use mason_daemon::{attention, diagcause, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;

fn world() -> (Scratch, Arc<Daemon>) {
    // The tests record the card by hand, so no background diagnosis may add a row.
    world_with("diagnose = false\n")
}

fn world_with(extra: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start();
    attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn file(d: &Arc<Daemon>, title: &str) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: String::new(),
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

fn fail(d: &Arc<Daemon>, t: TaskId) {
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: t,
        reason: "r".into(),
        class: None,
        cause: None,
    })
    .unwrap();
}

/// Option 1 cancels the task; option 2 is refused when carried out (a task cannot wait for itself).
fn card(t: TaskId, summary: &str) -> Value {
    json!({"summary": summary, "options": [
        {"label": "Cancel the task", "recommended": true, "action": "cancel"},
        {"label": "Wait for itself", "recommended": false, "action": "wait_for", "task": t.0}]})
}

/// A failed task holding a card, a queued blocker, and the card's hash.
fn setup(d: &Arc<Daemon>) -> (TaskId, TaskId, String) {
    let blocker = file(d, "blocker");
    let t = file(d, "failed one");
    fail(d, t);
    mason_daemon::diagnose::record_verdict(d, t, card(t, "first"));
    let hash = attention::card_of(d, &task_of(d, t)).expect("a card").1;
    (t, blocker, hash)
}

fn call(d: &Arc<Daemon>, t: TaskId, body: Value) -> (u16, Value) {
    let d = d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/tasks/{}/answer", t.0))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (status, serde_json::from_slice(&bytes).unwrap_or_default())
        })
}

fn defer(d: &Arc<Daemon>, t: TaskId, option: &str, hash: &str, after: u64) -> (u16, Value) {
    call(
        d,
        t,
        json!({"answer": option, "hash": hash, "as": d.cfg.owner_names[0], "after": after}),
    )
}

fn alert_of(d: &Arc<Daemon>, t: TaskId) -> Option<String> {
    let key = format!("deferred:{}", t.0);
    attention::alerts_now(d)
        .into_iter()
        .find(|a| a.0 == key)
        .map(|a| a.2)
}

fn statuses(d: &Arc<Daemon>, t: TaskId) -> Vec<String> {
    d.store
        .diagnoses(Some(t.0))
        .unwrap()
        .into_iter()
        .map(|r| r.status)
        .collect()
}

fn waiting_json(d: &Arc<Daemon>, t: TaskId) -> Value {
    let w = d.world().unwrap();
    let (c, h) = attention::card_of(d, &w.tasks[&t]).expect("a card");
    attention::card_json_for(d, t, &c, &h)
}

#[test]
fn a_deferred_answer_keeps_the_card_pending_and_holds_the_retry() {
    let (_s, d) = world();
    let (t, b, hash) = setup(&d);
    let (code, body) = defer(&d, t, "1", &hash, b.0);
    assert_eq!(code, 200, "{body}");
    assert_eq!(state_of(&d, t), State::Failed);
    assert_eq!(statuses(&d, t), ["pending"]);
    assert_eq!(
        waiting_json(&d, t)["waiting"],
        json!({"task": b.0, "option": 1})
    );
    assert!(diagcause::held(&d, t.0));
    // Nothing happens while the blocker is open.
    diagcause::pass_waits(&d);
    assert_eq!(statuses(&d, t), ["pending"]);
    assert!(alert_of(&d, t).is_none());
    // The owner has answered: not counted or alerted, still listed as failed, and the card
    // says what was picked.
    let failed = |d: &Arc<Daemon>| {
        let w = d.world().unwrap();
        let ctx = mason_daemon::views::Ctx::new(d, &w);
        let listed = ctx
            .home("")
            .failed
            .iter()
            .any(|a| a.task.as_ref().is_some_and(|r| r.id == t.0));
        (ctx.header("").attention, listed)
    };
    let alerted = |d: &Arc<Daemon>| {
        let key = format!("failed:{}", t.0);
        attention::alerts_now(d).iter().any(|a| a.0 == key)
    };
    assert_eq!(failed(&d), (0, true));
    assert!(!alerted(&d));
    assert_eq!(wait_on_page(&d, t).expect("a wait").tasks, vec![b.0]);
    let who = d.cfg.owner_names[0].clone();
    assert_eq!(call(&d, t, json!({"cancel_wait": true, "as": who})).0, 200);
    assert_eq!(failed(&d), (1, true));
    assert!(alerted(&d));
}

#[test]
fn landing_the_blocker_applies_the_option() {
    let (_s, d) = world();
    let (t, b, hash) = setup(&d);
    assert_eq!(defer(&d, t, "1", &hash, b.0).0, 200);
    d.emit(EventKind::ClosedNoChange {
        task: b,
        reason: "test".into(),
    })
    .unwrap();
    diagcause::pass_waits(&d);
    assert_eq!(statuses(&d, t), ["applied"]);
    assert_eq!(state_of(&d, t), State::Canceled);
    assert!(d.store.deferred_answers().unwrap().is_empty());
    assert!(alert_of(&d, t).is_none());
}

#[test]
fn a_replaced_card_ends_the_wait_with_an_alert() {
    let (_s, d) = world();
    let (t, b, hash) = setup(&d);
    assert_eq!(defer(&d, t, "1", &hash, b.0).0, 200);
    mason_daemon::diagnose::record_verdict(&d, t, card(t, "second"));
    let new_hash = attention::card_of(&d, &task_of(&d, t)).unwrap().1;
    assert_ne!(new_hash, hash);
    d.emit(EventKind::ClosedNoChange {
        task: b,
        reason: "test".into(),
    })
    .unwrap();
    diagcause::pass_waits(&d);
    let text = alert_of(&d, t).expect("an alert");
    assert!(text.contains("replaced"), "{text}");
    assert_eq!(state_of(&d, t), State::Failed);
    assert_eq!(statuses(&d, t).last().unwrap(), "pending");
    assert!(!diagcause::held(&d, t.0) || !d.store.deferred_answers().unwrap().is_empty());
}

#[test]
fn a_canceled_blocker_ends_the_wait_and_recovery_is_not_asked() {
    // Diagnosis and retry are off: a background diagnosis session started by `fail` would race
    // the cancel and could log a recovery row of its own, changing the count asserted below.
    let (_s, d) = world_with("auto_retry = false\ndiagnose = false");
    let (t, b, hash) = setup(&d);
    let before = d.store.recoveries(Some(t.0)).unwrap().len();
    assert_eq!(defer(&d, t, "1", &hash, b.0).0, 200);
    d.emit(EventKind::Canceled {
        task: b,
        delete_branch: false,
    })
    .unwrap();
    diagcause::pass_waits(&d);
    let text = alert_of(&d, t).expect("an alert");
    assert!(text.contains(&format!("#{}", b.0)), "{text}");
    assert_eq!(state_of(&d, t), State::Failed);
    assert_eq!(statuses(&d, t), ["pending"]);
    assert_eq!(d.store.recoveries(Some(t.0)).unwrap().len(), before);
}

#[test]
fn an_option_refused_at_apply_time_ends_the_wait_with_its_text() {
    let (_s, d) = world();
    let (t, b, hash) = setup(&d);
    // Option 2 is refused when carried out, yet it can be deferred.
    let (code, body) = defer(&d, t, "2", &hash, b.0);
    assert_eq!(code, 200, "{body}");
    d.emit(EventKind::ClosedNoChange {
        task: b,
        reason: "test".into(),
    })
    .unwrap();
    diagcause::pass_waits(&d);
    let text = alert_of(&d, t).expect("an alert");
    assert!(text.contains("not an open task to wait for"), "{text}");
    assert_eq!(statuses(&d, t), ["pending"]);
    let rows = d.store.diagnoses(Some(t.0)).unwrap();
    assert!(mason_daemon::diagnose::last_refusal(rows.last().unwrap())
        .is_some_and(|r| r.contains("not an open task")),);
}

#[test]
fn cancel_wait_and_a_new_answer_clear_it() {
    let (_s, d) = world();
    let (t, b, hash) = setup(&d);
    assert_eq!(defer(&d, t, "1", &hash, b.0).0, 200);
    let who = d.cfg.owner_names[0].clone();
    let (code, body) = call(&d, t, json!({"cancel_wait": true, "as": who}));
    assert_eq!(code, 200, "{body}");
    assert!(d.store.deferred_answers().unwrap().is_empty());
    assert!(!diagcause::held(&d, t.0));
    assert_eq!(waiting_json(&d, t).get("waiting"), None);
    // Nothing left to drop.
    assert_eq!(call(&d, t, json!({"cancel_wait": true, "as": who})).0, 409);
    // A new owner answer replaces a wait.
    assert_eq!(defer(&d, t, "1", &hash, b.0).0, 200);
    let (code, body) = call(&d, t, json!({"answer": "1", "hash": hash, "as": who}));
    assert_eq!(code, 200, "{body}");
    assert!(d.store.deferred_answers().unwrap().is_empty());
    assert_eq!(statuses(&d, t), ["applied"]);
}

#[test]
fn triage_and_the_clock_may_not_answer_while_a_wait_pends() {
    let (_s, d) = world();
    let (t, b, hash) = setup(&d);
    assert_eq!(defer(&d, t, "1", &hash, b.0).0, 200);
    assert_eq!(
        attention::answer_as_triage(&d, t, "1", &hash)
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        attention::answer_as_expiry(&d, t, "1", &hash)
            .unwrap_err()
            .0,
        403
    );
}

#[test]
fn a_deferred_answer_is_refused_when_it_cannot_be_kept() {
    let (_s, d) = world();
    let (t, b, hash) = setup(&d);
    assert_eq!(defer(&d, t, "1", "0000", b.0).0, 409, "stale hash");
    assert_eq!(defer(&d, t, "write words", &hash, b.0).0, 400, "free text");
    assert_eq!(defer(&d, t, "1", &hash, t.0).0, 400, "itself");
    assert_eq!(defer(&d, t, "1", &hash, 99_999).0, 400, "no such task");
    let done = file(&d, "done blocker");
    d.emit(EventKind::ClosedNoChange {
        task: done,
        reason: "test".into(),
    })
    .unwrap();
    assert_eq!(defer(&d, t, "1", &hash, done.0).0, 400, "landed");
    let (code, _) = call(
        &d,
        t,
        json!({"answer": "1", "hash": hash, "as": "nobody-here", "after": b.0}),
    );
    assert_eq!(code, 403);
    assert!(d.store.deferred_answers().unwrap().is_empty());
}

/// A task whose agent asked to hold it until `blocker` lands, and the card's hash.
fn asked(d: &Arc<Daemon>) -> (TaskId, TaskId, String) {
    let blocker = file(d, "blocker");
    let t = file(d, "asking one");
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    let card = mason_adapter_api::card::parse(&json!({
        "ask": "Hold this task?", "why": "the red is another task's",
        "options": [
            {"label": format!("Hold this task until #{} lands", blocker.0), "recommended": true,
             "wait_for": [blocker.0]},
            {"label": "Change the code here"}]}))
    .unwrap();
    d.emit(EventKind::QuestionAsked {
        task: t,
        question: card.to_text(),
    })
    .unwrap();
    let hash = attention::card_of(d, &task_of(d, t)).expect("a card").1;
    (t, blocker, hash)
}

fn answer(d: &Arc<Daemon>, t: TaskId, option: &str, hash: &str) -> (u16, Value) {
    call(
        d,
        t,
        json!({"answer": option, "hash": hash, "as": d.cfg.owner_names[0]}),
    )
}

fn question_alert(d: &Arc<Daemon>, t: TaskId) -> bool {
    let key = format!("question:{}", t.0);
    attention::alerts_now(d).iter().any(|a| a.0 == key)
}

/// Every place that lists or counts what needs the owner, for one asking task.
struct Owner {
    section: bool,
    queued: bool,
    home: bool,
    count: u32,
    tile: u32,
    project: u32,
    graph: bool,
    badge: String,
}

fn owner_view(d: &Arc<Daemon>, t: TaskId) -> Owner {
    let w = d.world().unwrap();
    let ctx = mason_daemon::views::Ctx::new(d, &w);
    let sidebar = ctx.sidebar("");
    let listed = |state: &str| {
        sidebar
            .sections
            .iter()
            .filter(|s| s.state == state)
            .any(|s| s.rows.iter().any(|r| r.id == t.0))
    };
    let header = ctx.header("");
    Owner {
        section: listed("needs_attention"),
        queued: listed("queued"),
        home: ctx
            .home("")
            .attention
            .iter()
            .any(|a| a.task.as_ref().is_some_and(|r| r.id == t.0)),
        count: header.attention,
        tile: header
            .counts
            .iter()
            .find(|c| c.state == "needs_attention")
            .map_or(0, |c| c.count),
        project: mason_daemon::projects_view::projects(&ctx)
            .cards
            .iter()
            .flat_map(|p| p.counts.iter())
            .filter(|c| c.state == "needs_attention")
            .map(|c| c.count)
            .sum(),
        graph: mason_daemon::task_graph_view::task_graph(&ctx, "")
            .zones
            .iter()
            .any(|z| z.state == "needs_attention" && z.count > 0),
        badge: ctx
            .row(&w.tasks[&t])
            .badge
            .map_or_else(String::new, |b| b.kind),
    }
}

#[track_caller]
fn needs_the_owner(d: &Arc<Daemon>, t: TaskId) {
    let o = owner_view(d, t);
    assert!(
        o.section && o.home && o.graph,
        "listed as needing the owner"
    );
    assert!(!o.queued);
    assert_eq!((o.count, o.tile, o.project), (1, 1, 1));
    assert_eq!(o.badge, "needs_you");
    assert!(question_alert(d, t));
    assert_eq!(wait_on_page(d, t), None);
}

#[track_caller]
fn held_not_asking(d: &Arc<Daemon>, t: TaskId, blocker: TaskId) {
    let o = owner_view(d, t);
    assert!(!o.section && !o.home && !o.graph, "nothing for the owner");
    assert!(o.queued, "still listed, with the tasks that wait");
    assert_eq!((o.count, o.tile, o.project), (0, 0, 0));
    assert_eq!(o.badge, "held");
    assert!(!question_alert(d, t));
    let wait = wait_on_page(d, t).expect("the card carries the wait");
    assert_eq!((wait.option, wait.tasks), (1, vec![blocker.0]));
    assert_eq!(
        wait.text,
        format!("Option 1 chosen, waits for #{} to land", blocker.0)
    );
}

/// The wait on the card of the task's page.
fn wait_on_page(d: &Arc<Daemon>, t: TaskId) -> Option<mason_protocol::CardWait> {
    let w = d.world().unwrap();
    let ctx = mason_daemon::views::Ctx::new(d, &w);
    ctx.task_detail(t.0)
        .and_then(|v| v.card)
        .expect("a card on the page")
        .waiting
}

fn land(d: &Arc<Daemon>, t: TaskId) {
    d.emit(EventKind::ClosedNoChange {
        task: t,
        reason: "test".into(),
    })
    .unwrap();
}

fn decisions(d: &Arc<Daemon>, t: TaskId) -> String {
    std::fs::read_to_string(d.cfg.task_dir(t.0).join("decisions.txt")).unwrap_or_default()
}

#[test]
fn an_agents_card_with_wait_for_holds_the_task_until_the_blocker_lands() {
    let (_s, d) = world();
    let (t, b, hash) = asked(&d);
    needs_the_owner(&d, t);
    // Only the owner starts the wait.
    assert_eq!(
        attention::answer_as_triage(&d, t, "1", &hash)
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        attention::answer_as_expiry(&d, t, "1", &hash)
            .unwrap_err()
            .0,
        403
    );
    let (code, body) = answer(&d, t, "1", &hash);
    assert_eq!(code, 200, "{body}");
    diagcause::pass_waits(&d);
    assert_eq!(state_of(&d, t), State::NeedsAttention);
    held_not_asking(&d, t, b);
    let wait = mason_daemon::deferred::card_wait(&d, &task_of(&d, t)).expect("a wait");
    assert_eq!(
        wait.text(),
        format!("answered: option 1, waits for #{} to land", b.0)
    );
    let w = d.world().unwrap();
    let row = mason_daemon::views::Ctx::new(&d, &w).row(&w.tasks[&t]);
    assert_eq!(row.why_waiting, wait.text());
    assert_eq!(waiting_json(&d, t)["waiting"]["tasks"], json!([b.0]));
    assert!(decisions(&d, t).is_empty(), "not delivered yet");
    land(&d, b);
    diagcause::pass_waits(&d);
    assert_ne!(state_of(&d, t), State::NeedsAttention);
    assert!(decisions(&d, t).contains(&format!("until #{} lands", b.0)));
    assert!(d.store.deferred_answers().unwrap().is_empty());
}

#[test]
fn a_wait_on_an_agents_card_survives_a_restart() {
    let (s, d) = world();
    let (t, b, hash) = asked(&d);
    assert_eq!(answer(&d, t, "1", &hash).0, 200);
    drop(d);
    let d = s.start();
    diagcause::pass_waits(&d);
    assert_eq!(state_of(&d, t), State::NeedsAttention);
    assert!(!question_alert(&d, t));
    land(&d, b);
    diagcause::pass_waits(&d);
    assert_ne!(state_of(&d, t), State::NeedsAttention);
    assert!(decisions(&d, t).contains("lands"));
}

#[test]
fn a_canceled_blocker_gives_an_agents_card_back_to_the_owner() {
    let (_s, d) = world();
    let (t, b, hash) = asked(&d);
    assert_eq!(answer(&d, t, "1", &hash).0, 200);
    d.emit(EventKind::Canceled {
        task: b,
        delete_branch: false,
    })
    .unwrap();
    diagcause::pass_waits(&d);
    let text = alert_of(&d, t).expect("an alert");
    assert!(text.contains(&format!("#{}", b.0)), "{text}");
    assert_eq!(state_of(&d, t), State::NeedsAttention);
    needs_the_owner(&d, t);
    assert_eq!(waiting_json(&d, t).get("waiting"), None);
    // Picking the wait again is refused; a new answer replaces the ended wait.
    assert_eq!(answer(&d, t, "1", &hash).0, 409);
    let (code, body) = answer(&d, t, "2", &hash);
    assert_eq!(code, 200, "{body}");
    assert_ne!(state_of(&d, t), State::NeedsAttention);
    assert!(d.store.deferred_answers().unwrap().is_empty());
    assert!(alert_of(&d, t).is_none());
}

#[test]
fn dropping_the_wait_gives_an_agents_card_back_to_the_owner() {
    let (_s, d) = world();
    let (t, b, hash) = asked(&d);
    assert_eq!(answer(&d, t, "1", &hash).0, 200);
    held_not_asking(&d, t, b);
    let who = d.cfg.owner_names[0].clone();
    let (code, body) = call(&d, t, json!({"cancel_wait": true, "as": who}));
    assert_eq!(code, 200, "{body}");
    needs_the_owner(&d, t);
}
