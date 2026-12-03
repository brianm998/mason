// SPDX-License-Identifier: GPL-3.0-or-later

//! The landing cards' data (#1568): the planned groups match the batches that then form, the
//! debt list carries project and state, a waiver needs the owner and a reason and takes the debt
//! off the list, and the batch history still lists the batches.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::sync::Arc;
use support::lw::*;
use support::*;

fn call(
    d: &Arc<mason_daemon::Daemon>,
    method: &str,
    who: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let d = d.clone();
    let (method, who, path) = (method.to_string(), who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method(method.as_str())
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
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

/// A 64-bit number in the protocol's JSON is a string.
fn num(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0)
}

fn planned(w: &W, projects: &[&str]) -> Vec<mason_protocol::ProjectLanding> {
    let world = w.d.world().unwrap();
    let mut ctx = mason_daemon::views::Ctx::new(&w.d, &world);
    ctx.projects = projects.iter().map(|p| p.to_string()).collect();
    ctx.landing("").cards
}

#[test]
fn the_planned_groups_are_the_batches_that_then_form_and_a_waived_debt_leaves_the_list() {
    let w = world(
        "window = \"600s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[],
    );
    let pid = w.d.project_id_by_name("scratch").unwrap();
    // Hold new batches back while the queue builds, so the preview is of the whole queue.
    w.d.landing().set_draining(true);
    let t: Vec<TaskId> = (1..=5)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("x/{i}.txt"), "1")]))
        .collect();
    wait_for("five queued", 60, || w.d.landing().queued(pid).len() == 5);

    let cards = planned(&w, &[]);
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].project, "scratch");
    let groups = &cards[0].planned;
    let sizes: Vec<usize> = groups.iter().map(|g| g.tasks.len()).collect();
    assert_eq!(sizes, [2, 2, 1]);
    let ends: Vec<&str> = groups.iter().map(|g| g.ends.as_str()).collect();
    assert_eq!(ends, ["max_size", "max_size", "window"]);
    assert_eq!(
        groups.iter().map(|g| g.ordinal).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(
        groups[0].starts.starts_with("held for the takeover"),
        "held while draining: {}",
        groups[0].starts
    );
    // A card for a project that is not selected is not there.
    assert!(planned(&w, &["elsewhere"]).is_empty());
    assert_eq!(planned(&w, &["scratch"]).len(), 1);

    // Let them form: the first two batches hold exactly the planned groups.
    w.d.landing().set_draining(false);
    w.d.landing().wake();
    let sorted = |s: &str| -> Vec<u64> {
        let mut v: Vec<u64> = s.split(',').filter_map(|x| x.parse().ok()).collect();
        v.sort_unstable();
        v
    };
    let want: Vec<Vec<u64>> = groups[..2]
        .iter()
        .map(|g| {
            let mut v = g.tasks.clone();
            v.sort_unstable();
            v
        })
        .collect();
    wait_for("both full batches to land", 120, || {
        let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
        want.iter().all(|g| {
            rows.iter()
                .any(|b| b.phase == "landed" && &sorted(&b.tasks) == g)
        })
    });
    assert!(want.concat().iter().all(|id| t.iter().any(|x| x.0 == *id)));

    // The history lists the finished batches, newest first, and pages.
    let (code, h) = call(
        &w.d,
        "GET",
        "",
        "/batches?project=scratch&limit=1",
        json!(null),
    );
    assert_eq!(code, 200, "{h}");
    assert_eq!(h["batches"].as_array().unwrap().len(), 1);
    let before = num(&h["nextBefore"]);
    assert!(before > 0, "{h}");
    let (_, h2) = call(
        &w.d,
        "GET",
        "",
        &format!("/batches?project=scratch&before={before}&limit=10"),
        json!(null),
    );
    assert!(num(&h2["batches"][0]["id"]) < before, "{h2}");
    let (code, detail) = call(&w.d, "GET", "", &format!("/batches/{before}"), json!(null));
    assert_eq!(code, 200, "{detail}");
    assert_eq!(detail["found"], json!(true));
    assert!(!detail["phases"].as_array().unwrap().is_empty(), "{detail}");

    // A debt is listed with its project and state; a waiver needs the owner and a reason.
    let debt =
        w.d.store
            .add_debt(t[0].0, "scratch", "suite:alpha", "skipped", "me", false, 1)
            .unwrap();
    let (_, l) = call(
        &w.d,
        "GET",
        "",
        "/debts?unresolved=1&project=scratch",
        json!(null),
    );
    let d0 = &l["debts"][0];
    assert_eq!(d0["project"], "scratch", "{l}");
    assert!(!d0["state"].as_str().unwrap().is_empty(), "{l}");
    let (_, other) = call(
        &w.d,
        "GET",
        "",
        "/debts?unresolved=1&project=nope",
        json!(null),
    );
    assert!(other["debts"].is_null() || other["debts"].as_array().unwrap().is_empty());

    let owner = w.d.cfg.owner_names[0].clone();
    let url = format!("/debts/{debt}/waive");
    let (code, _) = call(&w.d, "POST", &owner, &url, json!({}));
    assert_eq!(code, 400, "a reason is required");
    let (code, _) = call(&w.d, "POST", "someone", &url, json!({"reason": "x"}));
    assert_eq!(code, 403, "owner only");
    let (code, v) = call(
        &w.d,
        "POST",
        &owner,
        &url,
        json!({"reason": "suite is retired"}),
    );
    assert_eq!(code, 200, "{v}");
    let (_, l) = call(&w.d, "GET", "", "/debts?unresolved=1", json!(null));
    assert!(
        l["debts"].is_null() || l["debts"].as_array().unwrap().is_empty(),
        "{l}"
    );
    let all = w.d.store.debts(None, false).unwrap();
    assert_eq!(all.iter().find(|x| x.id == debt).unwrap().status, "waived");
    let (code, _) = call(&w.d, "POST", &owner, &url, json!({"reason": "again"}));
    assert_eq!(code, 409, "already resolved");
    // The batches are still in the history.
    let (_, h) = call(
        &w.d,
        "GET",
        "",
        "/batches?project=scratch&limit=50",
        json!(null),
    );
    assert!(h["batches"].as_array().unwrap().len() >= 2, "{h}");
}
