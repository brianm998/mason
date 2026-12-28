// SPDX-License-Identifier: GPL-3.0-or-later

//! #3577: Land now on every member of a red batch stops the search for the cause (or the
//! fix-forward session) and lands the tree the batch verified, with a debt per member. A base
//! that moved into a conflict sends the member back. Nothing releases the held runs: only Land
//! now ends them. No timing is asserted.

use crate::landing_fix_rung::{batch, fixture, pair};
use crate::landing_red_unblock::Held;
use crate::support;
use mason_core::TaskId;
use serde_json::{json, Value};
use support::lw::*;
use support::*;

fn post(w: &W, path: &str, body: Value) -> Value {
    let owner = w.d.cfg.owner_names[0].clone();
    let (code, reply) = crate::newproject::call(&w.d, "POST", &owner, path, body);
    assert_eq!(code, 200, "{reply}");
    reply
}

/// `mason task land-now <id> --batch`.
fn land_now_batch(w: &W, task: TaskId) -> Value {
    post(
        w,
        &format!("/tasks/{}/land-now", task.0),
        json!({"batch": true}),
    )
}

fn land_both(h: &Held) {
    wait_for("both members to land", 240, || {
        h.w.landed(h.good) && h.w.landed(h.bad) && h.red().finished_at.is_some()
    });
}

#[test]
fn land_now_on_a_batch_finding_the_cause_lands_it() {
    let h = Held::new();
    let first = h.red().id;
    let reply = land_now_batch(&h.w, h.good);
    let note = reply["note"].as_str().unwrap();
    assert!(note.contains("stopped finding the cause"), "{reply}");
    assert!(note.contains("round-1 tree"), "{reply}");
    land_both(&h);
    let row = h.w.d.store.batch(first).unwrap().unwrap();
    assert_eq!(row.phase, "landed", "{row:?}");
    assert!(row.parked.is_empty(), "{row:?}");
    assert!(row.note.contains("stopped finding the cause"), "{row:?}");
    assert!(row.note.contains("alpha"), "the reds are recorded: {row:?}");
    assert!(h.w.on_main("y/good.txt") && h.w.on_main("x/bad.red"));
    assert!(h.w.sent_back(h.good).is_none() && h.w.sent_back(h.bad).is_none());
}

#[test]
fn land_now_on_a_fixing_batch_stops_the_fix_session_and_lands() {
    let marks = tempfile::tempdir().unwrap();
    let started = marks.path().join("fixing");
    // A repair that never ends by itself (or with the test process).
    let w = fixture(
        json!([{"sh": format!(
            "touch '{}'; while kill -0 {} 2>/dev/null; do sleep 0.2; done",
            started.display(),
            std::process::id()
        )}]),
        false,
        false,
    );
    let (a, b) = pair(&w, "bad");
    wait_for("the fix-forward session to be under way", 240, || {
        started.exists()
    });
    assert_eq!(batch(&w).phase, "fixing");
    let reply = land_now_batch(&w, a);
    assert!(
        reply["note"]
            .as_str()
            .unwrap()
            .contains("stopped finding the cause"),
        "{reply}"
    );
    wait_for("both members to land", 240, || {
        w.landed(a) && w.landed(b) && batch(&w).finished_at.is_some()
    });
    let row = batch(&w);
    assert!(row.note.contains("stopped finding the cause"), "{row:?}");
    assert!(w.d.store.batch_splits(row.id).unwrap().is_empty());
    assert!(w.on_main("bad") && w.on_main("right") && !w.on_main("repair"));
}

#[test]
fn the_batch_mark_records_one_debt_per_member() {
    let h = Held::new();
    let id = h.red().id;
    let reply = post(&h.w, &format!("/batches/{id}/land-now"), json!({}));
    let ids: Vec<u64> = reply["debts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_u64)
        .collect();
    assert_eq!(ids.len(), 2, "{reply}");
    land_both(&h);
    for t in [h.good, h.bad] {
        let owed: Vec<_> =
            h.w.d
                .store
                .debts(Some(t.0), false)
                .unwrap()
                .into_iter()
                .filter(|x| x.scope.starts_with("landing:") || x.scope.starts_with("suite:"))
                .collect();
        assert_eq!(owed.len(), 1, "{owed:?}");
        assert_eq!(owed[0].scope, "landing:land_now", "{owed:?}");
        assert!(ids.contains(&owed[0].id), "{owed:?} {ids:?}");
    }
}

#[test]
fn a_rebase_conflict_after_land_now_sends_the_member_back() {
    let h = Held::new();
    // The base moves under the red batch, into one member's file.
    h.w.s
        .push_files(&[("y/good.txt", "the base's own")], "the base moves");
    land_now_batch(&h.w, h.good);
    wait_for("the conflict back and the other landed", 240, || {
        h.w.sent_back(h.good).is_some() && h.w.landed(h.bad)
    });
    let why = h.w.sent_back(h.good).unwrap();
    assert!(why.contains("conflicts"), "{why}");
    assert!(!h.w.landed(h.good));
    assert!(h.w.on_main("x/bad.red"));
}
