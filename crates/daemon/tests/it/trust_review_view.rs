// SPDX-License-Identifier: GPL-3.0-or-later

//! #2941: the owner's card for a protected change carries the trust reviewer's words, and a
//! change the reviewer approved shows only as a quiet line that asks for nothing.

use mason_core::*;
use mason_daemon::views::Ctx;
use support::lw::*;
use support::*;

use crate::support;

fn held_world() -> (W, TaskId) {
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\nreview = \"owner\"\n".to_string(),
        &[("crates/daemon/src/protect.rs", "// the rules\n")],
    );
    let t = w.task(
        "edit a verdict",
        &[("crates/testing/src/verdict.rs", "// weaker\n")],
    );
    wait_for("the hold", 30, || w.d.store.hold(t.0).unwrap().is_some());
    wait_for("the wait to show", 30, || {
        task_of(&w.d, t).activity != Activity::Running
    });
    (w, t)
}

/// Record a review of the held diff the way the gate does.
fn record(w: &W, t: TaskId, verdict: &str, hash: &str) {
    let json = serde_json::json!({
        "verdict": verdict, "model": "strong-model",
        "summary": "It lowers the weakening scan's threshold.",
        "concerns": ["The threshold drops from 3 to 1", "No test covers it"],
        "recommendation": "Send it back and keep the threshold.", "hash": hash,
    })
    .to_string();
    w.d.store
        .record_intervention(
            "trust_review",
            Some(t.0),
            "p",
            "reviewer:strong-model",
            "x",
            &json,
            1,
        )
        .unwrap();
}

#[test]
fn an_objection_card_carries_the_summary_concerns_and_recommendation() {
    let (w, t) = held_world();
    let hash = w.d.store.hold(t.0).unwrap().unwrap().diff_hash;
    record(&w, t, "object", &hash);
    let world = w.d.world().unwrap();
    let ctx = Ctx::new(&w.d, &world);
    let detail = ctx.task_detail(t.0).unwrap();
    let a = detail.approval.expect("an approval view");
    assert_eq!(a.kind, "review-objection");
    let r = a.review.expect("the reviewer's words");
    assert_eq!(r.verdict, "object");
    assert_eq!(r.model, "strong-model");
    assert_eq!(r.summary, "It lowers the weakening scan's threshold.");
    assert_eq!(r.concerns.len(), 2);
    assert_eq!(r.recommendation, "Send it back and keep the threshold.");
    // The raw details stay available.
    assert_eq!(a.diff_hash, hash);
    assert!(a.diff_command.contains("git "));
    assert!(a
        .lines
        .iter()
        .any(|l| l.contains("crates/testing/src/verdict.rs")));
    assert_eq!(ctx.header("").attention, 1);
    let home = ctx.home("");
    assert_eq!(
        home.attention[0].approval.as_ref().unwrap().kind,
        "review-objection"
    );
}

#[test]
fn an_unsure_review_and_a_failed_one_have_their_own_kinds() {
    let (w, t) = held_world();
    let hash = w.d.store.hold(t.0).unwrap().unwrap().diff_hash;
    record(&w, t, "unsure", &hash);
    let kind = |w: &W| {
        let world = w.d.world().unwrap();
        Ctx::new(&w.d, &world)
            .task_detail(t.0)
            .unwrap()
            .approval
            .unwrap()
            .kind
    };
    assert_eq!(kind(&w), "review-unsure");
    record(&w, t, "failed", &hash);
    assert_eq!(kind(&w), "review-failed");
}

#[test]
fn a_review_of_another_diff_is_not_shown() {
    let (w, t) = held_world();
    record(&w, t, "object", "not-this-diff");
    let world = w.d.world().unwrap();
    let a = Ctx::new(&w.d, &world)
        .task_detail(t.0)
        .unwrap()
        .approval
        .unwrap();
    assert_eq!(a.kind, "hold");
    assert!(a.review.is_none());
}

#[test]
fn an_approved_review_is_a_quiet_line_that_asks_for_nothing() {
    let (w, t) = held_world();
    let hash = w.d.store.hold(t.0).unwrap().unwrap().diff_hash;
    record(&w, t, "approve", &hash);
    w.d.store
        .approve_hold(t.0, "reviewer:strong-model", 2)
        .unwrap();
    let world = w.d.world().unwrap();
    let ctx = Ctx::new(&w.d, &world);
    let detail = ctx.task_detail(t.0).unwrap();
    assert!(detail.approval.is_none(), "nothing to decide");
    let r = detail.review.expect("the quiet line's data");
    assert_eq!(
        (r.verdict.as_str(), r.model.as_str()),
        ("approve", "strong-model")
    );
    assert_eq!(ctx.header("").attention, 0, "never in the needs-you list");
    assert!(ctx.home("").attention.is_empty());
}
