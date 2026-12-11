// SPDX-License-Identifier: GPL-3.0-or-later

//! Question cards and suggested replies in an owner chat (task 2263): a task chat's agent calls
//! `offer_choices` and `suggest_reply`, the rows are stored and pushed with their meta, and a reply
//! that answers a card names it. The agent is scripted; every wait is on a stored row.

use crate::support;
use mason_daemon::usersession as us;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

/// A world with a task that has run no agent, and an open chat about it.
fn world(chat: Value) -> (Scratch, Arc<Daemon>, u64) {
    let s = Scratch::new("true", json!({"steps": {"chat": chat}}));
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let t = file_task_as(
        &d,
        "Pick a way",
        "Body.",
        false,
        mason_core::TrustSource::Owner,
        true,
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let wt = d.project(pid).unwrap().worktree(&d.cfg, t.0);
    std::fs::create_dir_all(&wt).unwrap();
    let id = match us::open_for_task(&d, t, "brian", true) {
        Ok(o) => o.session.id,
        Err(_) => panic!("the session did not open"),
    };
    (s, d, id)
}

fn wait_idle(d: &Arc<Daemon>, id: u64, turns: u32) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= turns)
    });
}

fn meta(m: &mason_store::owner_sessions::OwnerMessageRow) -> Value {
    serde_json::from_str(&m.meta).unwrap_or(json!({}))
}

#[test]
fn a_task_chat_stores_and_pushes_a_card_then_a_suggestion_and_an_answer_names_the_card() {
    let card = json!({"question": "Which way?", "recommended": 1, "options": [
        {"label": "Left"}, {"label": "Right", "detail": "shorter"}, {"label": "Neither"}]});
    let (_s, d, id) = world(json!([
        [{"say": "Two ways are open. Which way?"},
         {"call": {"tool": "offer_choices", "args": card}}],
        [{"say": "Going right."},
         {"call": {"tool": "suggest_reply", "args": {"text": "Thanks, carry on."}}}],
        // A card that does not fit is refused and stores nothing.
        [{"call": {"tool": "offer_choices", "args":
            {"question": "q", "recommended": 0, "options": [{"label": "only"}]}}},
         {"say": "ok"}]
    ]));
    let mut bus = d.session_bus.subscribe();
    us::post(&d, id, "what now?", "brian").unwrap();
    wait_idle(&d, id, 1);
    let rows = d.store.owner_messages(id, 0).unwrap();
    let cards: Vec<_> = rows.iter().filter(|m| m.kind == "choices").collect();
    assert_eq!(cards.len(), 1, "{rows:?}");
    let c = cards[0];
    assert_eq!(
        c.text,
        "Which way?\n1. Left\n2. Right (recommended)\n3. Neither"
    );
    assert_eq!(
        meta(c),
        json!({"question": "Which way?", "recommended": 1, "multi_select": false, "options": [
            {"label": "Left"}, {"label": "Right", "detail": "shorter"}, {"label": "Neither"}]})
    );
    assert!(!rows.iter().any(|m| m.kind == "suggestion"));
    // The sockets were sent the card with its meta, as clients get it.
    let mut pushed = vec![];
    while let Ok(p) = bus.try_recv() {
        pushed.extend(p.rows.iter().map(us::message_json));
    }
    let sent = pushed
        .iter()
        .find(|m| m["kind"] == "choices")
        .expect("the card was pushed");
    assert_eq!(sent["meta"]["options"][1]["label"], "Right");
    assert_eq!(sent["meta"]["recommended"], 1);
    assert_eq!(sent["id"], c.id);

    // The answer names a card of this session, or it is refused.
    let err = us::post_answering(&d, id, "Right", "brian", Some(c.id + 1000)).unwrap_err();
    assert!(err.contains("not a question card"), "{err}");
    us::post_answering(&d, id, "Right", "brian", Some(c.id)).unwrap();
    wait_idle(&d, id, 2);
    let rows = d.store.owner_messages(id, 0).unwrap();
    let answer = rows
        .iter()
        .find(|m| m.kind == "owner" && m.text == "Right")
        .expect("the answer was stored");
    assert_eq!(meta(answer), json!({"answers": c.id}));
    let s: Vec<_> = rows.iter().filter(|m| m.kind == "suggestion").collect();
    assert_eq!(s.len(), 1, "{rows:?}");
    assert_eq!(s[0].text, "Thanks, carry on.");
    assert_eq!(meta(s[0]), json!({"text": "Thanks, carry on."}));
    // Replay leaves the suggestion out and keeps the card as one line.
    let t = us::render_transcript(&rows, us::REPLAY_MAX_CHARS);
    assert!(
        t.contains("(offered choices) Which way?: 1. Left 2. Right (recommended) 3. Neither"),
        "{t}"
    );
    assert!(!t.contains("Thanks, carry on."), "{t}");

    us::post(&d, id, "again", "brian").unwrap();
    wait_idle(&d, id, 3);
    let rows = d.store.owner_messages(id, 0).unwrap();
    assert_eq!(rows.iter().filter(|m| m.kind == "choices").count(), 1);
}
