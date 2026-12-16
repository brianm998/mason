// SPDX-License-Identifier: GPL-3.0-or-later

use super::tasks::who_header;
use super::{fail, owner_only, pool_err, Res};
use crate::daemon::Daemon;
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/hooks/github", post(github_hook))
        .route("/pending-issues", get(pending_issues))
        .route("/intake", get(intake))
        .route("/intake/{project}/{number}/{act}", post(intake_act))
}

/// A webhook from GitHub (directly, or through a relay such as `gh webhook
/// forward`). Only a delivery whose signature verifies, under the secret the
/// project names, is acted on, and acting is only to look again now.
async fn github_hook(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Res {
    let sig = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let repo = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v["repository"]["full_name"].as_str().map(String::from))
        .unwrap_or_default();
    let d2 = d.clone();
    let hit = d
        .pool
        .run(move || {
            for (pid, p) in &d2.projects() {
                let Some(t) = &p.services.tracker else {
                    continue;
                };
                if t.repo != repo {
                    continue;
                }
                let Some(secret) = t
                    .webhook_secret
                    .as_deref()
                    .and_then(|r| crate::services::token(r).ok())
                    .and_then(|r| r.read().ok())
                else {
                    continue;
                };
                if mason_adapter_api::webhook::verify(&secret, &body, &sig) {
                    d2.tracker.refresh(*pid);
                    return true;
                }
            }
            false
        })
        .await
        .map_err(pool_err)?;
    if hit {
        Ok(Json(json!({"refreshing": true})))
    } else {
        // Unknown repository, no secret, or a signature that does not verify: all the same answer.
        Err(fail(
            StatusCode::UNAUTHORIZED,
            "the delivery was not verified",
        ))
    }
}

/// The intake candidates of every project (or `?project=`): open issues not taken that the
/// owner may want to look at, with why.
async fn intake(Shared(d): Shared<Arc<Daemon>>, Query(q): Query<HashMap<String, String>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let mut out = vec![];
            let mut counts = serde_json::Map::new();
            for (pid, p) in &d2.projects() {
                if q.get("project").is_some_and(|n| *n != p.id) {
                    continue;
                }
                if let Some(r) = d2.tracker.record(*pid) {
                    counts.insert(
                        p.id.clone(),
                        json!({"candidates": r.summary.candidates, "filtered": r.summary.filtered, "dismissed": r.summary.dismissed}),
                    );
                }
                for c in d2.tracker.candidates(*pid) {
                    out.push(json!({
                        "project": p.id, "number": c.number, "title": c.title,
                        "author": c.author, "labels": c.labels, "created_ms": c.created_ms,
                        "updated_ms": c.updated_ms, "url": c.url, "reason": c.reason,
                        "outsider": c.outsider,
                    }));
                }
            }
            json!({"candidates": out, "counts": counts})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// The owner's action on one intake candidate: `take`, `dismiss` or `undismiss`.
/// Body: `{as?: "proposed"|"queued", priority?, reason?, comment?}`. Owner only.
async fn intake_act(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((project, number, act)): Path<(String, u64, String)>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_header(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "act on intake candidates")?;
            let (pid, p) = d2
                .projects()
                .into_iter()
                .find(|(_, p)| p.id == project)
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no project {project:?}")))?;
            let (adapter, cfg) = crate::services::tracker(p)
                .map_err(|e| fail(StatusCode::CONFLICT, e))?
                .ok_or_else(|| {
                    fail(
                        StatusCode::CONFLICT,
                        format!("{project} has no tracker, so it has no intake"),
                    )
                })?;
            let sync = |r: Result<crate::tracker::Summary, String>| match r {
                Ok(s) => json!({"imported": s.imported, "candidates": s.candidates, "dismissed": s.dismissed}),
                Err(e) => json!({"error": e}),
            };
            let conflict = |e: String| fail(StatusCode::CONFLICT, e);
            match act.as_str() {
                "take" => {
                    let as_ = match b["as"].as_str() {
                        None => None,
                        Some("proposed") => Some(crate::config::ImportAs::Proposed),
                        Some("queued") => Some(crate::config::ImportAs::Queued),
                        Some(o) => {
                            return Err(fail(
                                StatusCode::BAD_REQUEST,
                                format!("as must be proposed or queued, not {o:?}"),
                            ))
                        }
                    };
                    let t = crate::intake::take(
                        &d2,
                        pid,
                        adapter.as_ref(),
                        &cfg,
                        number,
                        as_,
                        b["priority"].as_str(),
                        &who,
                    )
                    .map_err(conflict)?;
                    crate::attention::intervene(&d2, "intake_take", None, &who, &format!("{project} #{number}"), "");
                    Ok(json!({"ok": true, "labelled": t.labelled, "label_error": t.label_error, "sync": sync(t.sync)}))
                }
                "dismiss" => {
                    let r = crate::intake::dismiss(
                        &d2,
                        pid,
                        adapter.as_ref(),
                        &cfg,
                        number,
                        b["reason"].as_str().unwrap_or_default(),
                        b["comment"].as_bool().unwrap_or(false),
                        &who,
                    )
                    .map_err(conflict)?;
                    crate::attention::intervene(&d2, "intake_dismiss", None, &who, &format!("{project} #{number}"), b["reason"].as_str().unwrap_or_default());
                    Ok(json!({"ok": true, "sync": sync(r)}))
                }
                "undismiss" => {
                    let r = crate::intake::undismiss(&d2, pid, adapter.as_ref(), &cfg, number, &who)
                        .map_err(conflict)?;
                    Ok(json!({"ok": true, "sync": sync(r)}))
                }
                other => Err(fail(
                    StatusCode::NOT_FOUND,
                    format!("intake {other}? use take, dismiss or undismiss"),
                )),
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// Open issues the tracker has not imported (or whose task was canceled), with why.
async fn pending_issues(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let mut out = vec![];
            for (pid, p) in &d2.projects() {
                if q.get("project").is_some_and(|n| *n != p.id) {
                    continue;
                }
                for w in d2.tracker.pending(*pid) {
                    out.push(json!({"project": p.id, "number": w.number, "title": w.title, "reason": w.reason}));
                }
            }
            json!({"pending": out})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}
