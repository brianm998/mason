// SPDX-License-Identifier: GPL-3.0-or-later

use super::{code, fail, owner_only, pool_err, store_err, who_of, Res};
use crate::daemon::Daemon;
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::TaskId;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route(
            "/cards/{task}/{option}/steps-session",
            post(steps_session_open),
        )
        .route("/diagnoses/{id}", get(diagnosis_show))
        .route("/diagnoses/{id}/chat", post(diagnosis_chat))
        .route("/sessions", get(owner_sessions_list))
        .route("/sessions/choices", get(owner_session_choices))
        .route("/sessions/review", post(review_session_open))
        .route("/sessions/review/draft", get(review_session_draft))
        .route("/sessions/{id}", get(owner_session_show))
        .route("/sessions/{id}/handoff", post(owner_session_handoff))
        .route("/sessions/{id}/done", post(owner_session_done))
        .route("/sessions/{id}/messages", post(owner_session_post))
        .route("/sessions/{id}/stop", post(owner_session_stop))
        .route("/sessions/{id}/end", post(owner_session_end))
        .route("/sessions/{id}/settings", post(owner_session_settings))
        .route("/sessions/{id}/reopen", post(owner_session_reopen))
}

/// Open an owner session about one option's owner steps (task 1622), or return the one open.
/// The agent in it advises only; its `revise_steps` stores a new version of the steps.
async fn steps_session_open(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((task, option)): Path<(u64, usize)>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "open a steps session")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::ownersteps::open_session(&d2, TaskId(task), option, &who))
        .await
        .map_err(pool_err)?;
    match r {
        Ok(v) => Ok(Json(v)),
        Err((code, msg)) => Err(fail(
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
            msg,
        )),
    }
}

/// One diagnosis, by its number or its live key: subject, state, model, times, the transcript
/// (`?after=N` keeps the lines past line N) and the card (task 3291).
async fn diagnosis_show(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let after: u64 = q.get("after").and_then(|a| a.parse().ok()).unwrap_or(0);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::diagview::view(&d2, &id, after, usize::MAX).ok_or(id))
        .await
        .map_err(pool_err)?;
    match v {
        Ok(v) => Ok(Json(v)),
        Err(id) => Err(fail(StatusCode::NOT_FOUND, format!("no diagnosis {id}"))),
    }
}

/// Open the owner session about a diagnosis, or return the one open (owner only): read-only unless
/// the body says `"access": "write"`. A running diagnosis is not stopped.
async fn diagnosis_chat(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "chat about a diagnosis")?;
    let b = body.map_or(json!({}), |Json(b)| b);
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::diagview::chat(&d2, &id, &who, &b))
        .await
        .map_err(pool_err)?;
    match r {
        Ok((s, created)) => {
            let mut v = crate::usersession::session_json_in(&d, &s);
            v["created"] = json!(created);
            Ok(Json(json!({"session": v})))
        }
        Err((c, msg)) => Err(fail(code(c), msg)),
    }
}

/// The open sessions; `?state=all` adds the ended ones and `?task=N` keeps one task's.
async fn owner_sessions_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let all = match q.get("state").map(String::as_str) {
        None | Some("open") => false,
        Some("all") => true,
        Some(other) => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                format!("state is open or all, not {other:?}"),
            ))
        }
    };
    let task: Option<u64> = q.get("task").and_then(|t| t.parse().ok());
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || crate::usersession::list(&d2, all, task))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({
        "sessions": rows.iter().map(|s| crate::usersession::session_json_in(&d, s)).collect::<Vec<_>>(),
    })))
}

/// The accounts a chat can use, with each one's provider, models and effort levels.
async fn owner_session_choices(Shared(d): Shared<Arc<Daemon>>) -> Res {
    Ok(Json(crate::usersession::choices(&d)))
}

/// The pipeline-review chat's default prompt and choice (task 2081).
async fn review_session_draft(Shared(d): Shared<Arc<Daemon>>) -> Res {
    Ok(Json(crate::reviewchat::draft(&d)))
}

/// Open the pipeline-review chat with the owner's choice and prompt, or return the one open
/// (owner only). Nothing is created or sent before this call.
async fn review_session_open(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "open a review chat")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::reviewchat::open(&d2, &who, &b))
        .await
        .map_err(pool_err)?;
    match r {
        Ok((s, created)) => {
            let mut v = crate::usersession::session_json_in(&d, &s);
            v["created"] = json!(created);
            Ok(Json(json!({"session": v})))
        }
        Err((c, msg)) => Err(fail(code(c), msg)),
    }
}

/// Change a session's account, model, effort or access between turns (owner only).
async fn owner_session_settings(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "change a session's settings")?;
    let chosen = crate::usersession::Settings::from_json(&b);
    let d2 = d.clone();
    let s = d
        .pool
        .run(move || crate::usersession::settings(&d2, id, &chosen, &who))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(
        json!({"session": crate::usersession::session_json_in(&d, &s)}),
    ))
}

/// Open an ended session again (owner only).
async fn owner_session_reopen(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "reopen a session")?;
    let d2 = d.clone();
    let s = d
        .pool
        .run(move || crate::usersession::reopen(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(
        json!({"session": crate::usersession::session_json_in(&d, &s)}),
    ))
}

/// A session and its messages after `?after=<message id>` (default: all).
async fn owner_session_show(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let after: u64 = q.get("after").and_then(|a| a.parse().ok()).unwrap_or(0);
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            let s = d2.store.owner_session(id)?;
            let m = d2.store.owner_messages(id, after)?;
            Ok::<_, mason_store::StoreError>((s, m))
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    let (Some(s), m) = r else {
        return Err(fail(StatusCode::NOT_FOUND, "no such session"));
    };
    let mut v = crate::usersession::session_json_in(&d, &s);
    v["messages"] = json!(m
        .iter()
        .map(crate::usersession::message_json)
        .collect::<Vec<_>>());
    // The text the agent is writing now (not stored), and what its adapter can do.
    v["partial"] = json!(d
        .owner_partial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
        .unwrap_or_default());
    let d3 = d.clone();
    let p = d
        .pool
        .run(move || crate::usersession::provider_json(&d3, &s))
        .await
        .map_err(pool_err)?;
    v["provider"] = p.as_ref().map_or(Value::Null, |p| p["provider"].clone());
    v["caps"] = p.map_or(Value::Null, |p| p["caps"].clone());
    Ok(Json(json!({"session": v})))
}

async fn owner_session_post(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(principal): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "write in a session")?;
    let text = b["text"].as_str().unwrap_or_default().to_string();
    // A reply to a question card names the card's row (task 2263).
    let answers = b["answers"].as_u64();
    let d2 = d.clone();
    d.pool
        .run(move || crate::usersession::post_from(&d2, id, &text, &who, answers, &principal))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({"accepted": true})))
}

/// Stop the turn in flight; the session stays open and the next message resumes it.
async fn owner_session_stop(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    owner_only(&d, &who_of(&headers), "stop a turn")?;
    let d2 = d.clone();
    let stopped = d
        .pool
        .run(move || crate::usersession::stop(&d2, id))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({"stopped": stopped})))
}

async fn owner_session_end(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "end a session")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::usersession::end(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({"ended": true})))
}

/// Without `opened`: what to open in the provider's app (409 and `step_running` beside a running
/// step, unless `confirm`). With `{"opened": true}`, once the app is open: mark the session as
/// handed off.
async fn owner_session_handoff(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    owner_only(&d, &who_of(&headers), "hand off a session")?;
    let b = body.map_or(json!({}), |Json(b)| b);
    let daemon = d.clone();
    let r = d
        .pool
        .run(move || {
            if b["opened"].as_bool() == Some(true) {
                crate::usersession::handed_off(&daemon, id)
                    .map(|s| json!({"session": crate::usersession::session_json_in(&daemon, &s)}))
            } else {
                crate::usersession::handoff(&daemon, id, b["confirm"].as_bool() == Some(true))
            }
        })
        .await
        .map_err(pool_err)?;
    match r {
        Ok(v) => Ok(Json(v)),
        Err((c, msg)) if msg == crate::usersession::STEP_RUNNING => {
            Err((code(c), Json(json!({"error": msg, "step_running": true}))))
        }
        Err((c, msg)) => Err(fail(code(c), msg)),
    }
}

/// End a hand-off: the session is open in MASON again (owner only).
async fn owner_session_done(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "end a hand-off")?;
    let daemon = d.clone();
    let s = d
        .pool
        .run(move || crate::usersession::done(&daemon, id, &who))
        .await
        .map_err(pool_err)?
        .map_err(|(c, msg)| fail(code(c), msg))?;
    Ok(Json(
        json!({"session": crate::usersession::session_json_in(&d, &s)}),
    ))
}
