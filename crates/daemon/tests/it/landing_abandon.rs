// SPDX-License-Identifier: GPL-3.0-or-later

//! #2949: the owner abandons a running landing batch (`POST /batches/{id}/abandon`): its runs
//! stop, the row ends as `abandoned` with the reason, and its members queue again with no
//! strike, debt or send-back. Nothing here asserts a duration.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn post_as(
    d: &std::sync::Arc<mason_daemon::Daemon>,
    who: &str,
    path: String,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let d = d.clone();
    let who = who.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", who)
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

pub(crate) fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

pub(crate) fn abandon(w: &W, batch: u64, reason: &str) -> (u16, serde_json::Value) {
    post_as(
        &w.d,
        &owner(w),
        format!("/batches/{batch}/abandon"),
        serde_json::json!({"reason": reason}),
    )
}

/// `checks.sh` whose `integration` suite blocks until the file `gate` exists.
fn gated_checks(gate: &std::path::Path) -> String {
    CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            "[ \"$n\" = integration ] && while [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\necho \"1..1\"\n",
            gate.display(), owner = std::process::id()
        ),
        1,
    )
}

const TOML: &str =
    "window = \"3s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
const IDLE_TOML: &str =
    "window = \"600s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// A batch row nothing runs, in `phase`, over task ids no task has.
fn orphan(w: &W, phase: &str) -> u64 {
    let id = w.d.store.add_batch("scratch", "9001,9002", 1).unwrap();
    w.d.store
        .set_batch(id, phase, "", "", "", "", false, 2)
        .unwrap();
    id
}

#[test]
fn abandoning_a_verifying_batch_stops_it_and_queues_its_members_again() {
    let gate_dir = tempfile::tempdir().unwrap().keep();
    let gate = gate_dir.join("gate");
    let w = world(TOML, &[("checks.sh", &gated_checks(&gate))]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both tasks in one verifying batch", 90, || {
        w.d.store
            .batches(Some("scratch"), 5)
            .unwrap()
            .iter()
            .any(|b| b.finished_at.is_none() && b.phase == "verifying" && b.tasks.contains(','))
    });
    let first =
        w.d.store
            .batches(Some("scratch"), 5)
            .unwrap()
            .into_iter()
            .find(|b| b.finished_at.is_none())
            .unwrap();
    let (code, body) = abandon(&w, first.id, "rebuild on the new base");
    assert_eq!(code, 200, "{body}");
    wait_for("the batch to end as abandoned", 90, || {
        w.d.store
            .batch(first.id)
            .unwrap()
            .is_some_and(|b| b.finished_at.is_some() && b.phase == "abandoned")
    });
    let row = w.d.store.batch(first.id).unwrap().unwrap();
    assert!(
        row.note
            .contains("abandoned by the owner: rebuild on the new base"),
        "{}",
        row.note
    );
    // A restart never reopens it: its resume record says so, and the row is finished.
    let resume = w.d.store.batch_resume(first.id).unwrap().unwrap();
    assert!(
        resume.heads.starts_with(mason_daemon::reopen::SKIPPED),
        "{}",
        resume.heads
    );
    let mut unfinished = row.clone();
    unfinished.finished_at = None;
    unfinished.phase = "verifying".into();
    assert!(mason_daemon::reopen::classify(&unfinished, Some(&resume), 0).is_err());
    // The members wait to land again, with nothing held against them.
    for t in [t1, t2] {
        assert_eq!(state_of(&w.d, t), State::Landing);
        assert!(w.sent_back(t).is_none(), "task {} was sent back", t.0);
        assert!(w.d.store.debts(Some(t.0), false).unwrap().is_empty());
        assert!(w.d.store.landing_flag(t.0).unwrap().is_none());
    }
    // The next batch forms on the current base and lands them once the suite can pass.
    std::fs::write(&gate, "").unwrap();
    wait_for("the members to land in a new batch", 120, || {
        w.landed(t1) && w.landed(t2)
    });
    assert!(w
        .d
        .store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .any(|b| b.id > first.id && b.phase == "landed"));
}

#[test]
fn abandoning_clears_the_land_now_marks_of_the_members() {
    let w = world(IDLE_TOML, &[("checks.sh", CHECKS)]);
    let id = orphan(&w, "verifying");
    let s = &w.d.store;
    s.set_landing_flag(9001, "now_running", "owner", 1, None, None)
        .unwrap();
    s.set_landing_flag(9002, "now", "owner", 1, None, None)
        .unwrap();
    let (code, body) = abandon(&w, id, "stuck");
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["running"], false);
    assert!(s.landing_flag(9001).unwrap().is_none());
    assert!(s.landing_flag(9002).unwrap().is_none());
    let row = s.batch(id).unwrap().unwrap();
    assert_eq!(row.phase, "abandoned");
    assert!(row.finished_at.is_some());
    assert!(row.note.contains("abandoned by the owner: stuck"));
}

#[test]
fn only_the_owner_may_abandon_and_only_a_running_batch_that_can_be_stopped() {
    let w = world(IDLE_TOML, &[("checks.sh", CHECKS)]);
    let id = orphan(&w, "verifying");
    let body = serde_json::json!({"reason": "r"});
    let (code, _) = post_as(&w.d, "stranger", format!("/batches/{id}/abandon"), body);
    assert_eq!(code, 403);
    assert!(w.d.store.batch(id).unwrap().unwrap().finished_at.is_none());
    // A reason is required.
    let (code, _) = post_as(
        &w.d,
        &owner(&w),
        format!("/batches/{id}/abandon"),
        serde_json::json!({}),
    );
    assert_eq!(code, 400);
    // Promoting: it may be pushing, so it is refused and the phase is named.
    let pushing = orphan(&w, "promoting");
    let (code, body) = abandon(&w, pushing, "r");
    assert_eq!(code, 409, "{body}");
    assert!(body["error"].as_str().unwrap().contains("promoting"));
    assert!(w
        .d
        .store
        .batch(pushing)
        .unwrap()
        .unwrap()
        .finished_at
        .is_none());
    // Unknown, then finished.
    let (code, _) = abandon(&w, 424_242, "r");
    assert_eq!(code, 404);
    let (code, _) = abandon(&w, id, "r");
    assert_eq!(code, 200);
    let (code, _) = abandon(&w, id, "r");
    assert_eq!(code, 404);
}
