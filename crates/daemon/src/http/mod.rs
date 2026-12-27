// SPDX-License-Identifier: GPL-3.0-or-later

//! The loopback HTTP API the CLI talks to. Every handler that touches the
//! store, git or the filesystem runs on the bounded blocking pool, so the
//! event loop never waits on them. (Stage 11 moves the CLI and the monitors
//! onto the protobuf WebSocket; the shapes here are deliberately small.)

use crate::daemon::Daemon;
use crate::pool::PoolError;
use axum::extract::State as Shared;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use mason_core::TaskId;
use mason_store::StoreError;
use serde_json::{json, Value};
use std::sync::Arc;

mod admin;
mod intake;
mod landing;
mod newproject;
mod nodes;
mod notifications;
mod operations;
mod pairing;
mod projects;
mod proposals;
mod providers;
mod releases;
mod resources;
mod serve;
mod sessions;
mod status;
mod tasks;
pub(crate) use tasks::restart_landing_step;
mod update;

pub use notifications::alert_json;
pub use projects::standing_json;
pub use resources::LEASE_REFUSED;
pub use serve::{ensure_single, port_taken_message, serve, serve_until};
pub use tasks::{
    activity_text, check_after, forget_red_runs, land_now_outcome, last_log_lines, latest_run,
    log_signature, logs_from, mark_land_override, parse_state, render_logs, retry_task,
    retry_task_at, LandOverride, LogStamp, RetryAsk,
};
pub(crate) use tasks::{file_request, file_request_guarded, parse_after, record_testing};

type Res = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn fail(code: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (code, Json(json!({"error": msg.into()})))
}

fn pool_err(e: PoolError) -> (StatusCode, Json<Value>) {
    match e {
        PoolError::Busy => fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "the daemon is busy; try again",
        ),
        PoolError::Lost => fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

fn store_err(e: StoreError) -> (StatusCode, Json<Value>) {
    match e {
        StoreError::Rejected(mason_engine::ReduceError::BlockerCycle(path)) => fail(
            StatusCode::CONFLICT,
            format!(
                "not allowed: that would make a dependency cycle: {}",
                path.iter()
                    .map(|t| format!("#{}", t.0))
                    .collect::<Vec<_>>()
                    .join(" -> ")
            ),
        ),
        StoreError::Rejected(r) => fail(StatusCode::CONFLICT, format!("not allowed: {r:?}")),
        other => fail(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

fn owner_only(d: &Daemon, who: &str, what: &str) -> Result<(), (StatusCode, Json<Value>)> {
    if crate::attention::is_owner(d, who) {
        Ok(())
    } else {
        let msg = if who.is_empty() {
            format!("no identity was sent, and only the owner can {what}; pass --as <owner> (or set MASON_AS)")
        } else {
            format!("{who:?} is not the owner's identity; only the owner can {what}")
        };
        Err(fail(StatusCode::FORBIDDEN, msg))
    }
}

fn code(c: u16) -> StatusCode {
    StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST)
}

/// The reason a request body gives, when the `x-mason-reason` header (which the intervention
/// already records) did not carry it.
fn body_reason(headers: &axum::http::HeaderMap, body: Option<&Json<Value>>) -> Option<String> {
    let in_header = headers
        .get("x-mason-reason")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty());
    if in_header {
        return None;
    }
    body.and_then(|b| b["reason"].as_str())
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty())
}

/// The name to record with a change, for display: the one the caller wrote if it wrote one (an
/// override's `owner`, a skip's `owner`), else the derived identity. Only owner-only routes record
/// by this, and it decides nothing.
fn noted_by(h: &axum::http::HeaderMap, said: Option<&str>) -> String {
    match said.filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => who_of(h),
    }
}

/// Who is acting, as the daemon derived it (`principal::rewrite_identity`). The caller's own
/// words (a body field `as`, `owner`) are never authority: they are used only when the request
/// carries no derived identity at all, which happens only for a call made in-process, past no
/// guard.
fn acting(h: &axum::http::HeaderMap, said: Option<&str>) -> String {
    let w = who_of(h);
    if w.is_empty() {
        said.unwrap_or_default().to_string()
    } else {
        w
    }
}

/// The override keys that run a program: only the owner on this Mac sets them.
fn local_only_key(
    who: &mason_core::access::Principal,
    key: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    if matches!(key, "command" | "build") {
        crate::principal::require_local(who, &format!("set the override {key:?}"))
            .map_err(|crate::principal::Refusal(c, m)| fail(c, m))?;
    }
    Ok(())
}

fn who_of(h: &axum::http::HeaderMap) -> String {
    h.get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// The client a request or a WebSocket hello names, as an intervention records it:
/// `monitor` for the monitors' hello names, else the name itself (`cli`, `mcp`, `agent:7`)
/// reduced to a short plain word, and `unknown` for none. It is a note of what made a
/// change, not an identity: nothing is allowed or refused by it.
pub(crate) fn client_marker(name: &str) -> String {
    if name.starts_with("mason-monitor") {
        return "monitor".into();
    }
    let word: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        .take(40)
        .collect();
    // (A trailing colon would run into the one that starts what changed.)
    let word = word.trim_end_matches(':');
    if word.is_empty() {
        "unknown".into()
    } else {
        word.into()
    }
}

/// What a handler changed, put in its response's extensions for the intervention's detail.
#[derive(Clone)]
struct Changed(String);

/// How long after a lift `mason pause list` and the monitors still say who did it.
const LAST_LIFT_SHOWN_MS: u64 = 10 * 60_000;

/// The newest resume that lifted a pause, if it was within the last ten minutes.
pub(crate) struct LastLift {
    pub at: u64,
    pub who: String,
    pub via: String,
    pub what: String,
}

pub(crate) fn last_lift(d: &Daemon, now: u64) -> Option<LastLift> {
    d.store
        .interventions(now.saturating_sub(LAST_LIFT_SHOWN_MS))
        .ok()?
        .into_iter()
        .rev()
        .filter(|r| r.kind == "resume")
        .find_map(|r| {
            let (via, what) = r.detail.strip_prefix("/resume via ")?.split_once(": ")?;
            what.starts_with("lifted #").then(|| LastLift {
                at: r.at,
                via: via.to_string(),
                what: what.to_string(),
                who: r.who.clone(),
            })
        })
}

/// Every successful override leaves a record, whichever client made it: the
/// "interventions per landed task" metric counts these (Part 10). Its detail is the path and
/// the client (`/resume via monitor`), then for a pause or a resume what changed.
async fn record_interventions(
    Shared(d): Shared<Arc<Daemon>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let post = req.method() == axum::http::Method::POST;
    let path = req.uri().path().to_string();
    let (who, reason, client, said) = {
        let get = |h: &axum::http::HeaderMap, name: &str| {
            h.get(name).and_then(|v| v.to_str().ok()).map(String::from)
        };
        let h = req.headers();
        (
            get(h, "x-mason-as")
                .unwrap_or_else(|| d.cfg.owner_names.first().cloned().unwrap_or_default()),
            get(h, "x-mason-reason").unwrap_or_default(),
            client_marker(&get(h, "x-mason-client").unwrap_or_default()),
            // What the caller wrote about itself: a note on the record, never authority.
            get(h, "x-mason-display").filter(|s| !s.is_empty()),
        )
    };
    let resp = next.run(req).await;
    if post && resp.status().is_success() {
        if let Some((kind, task)) = override_kind(&path) {
            let mut detail = format!("{path} via {client}");
            if let Some(Changed(what)) = resp.extensions().get::<Changed>() {
                detail = format!("{detail}: {what}");
            }
            if let Some(s) = said.as_deref().filter(|s| *s != who) {
                let s: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
                detail = format!("{detail} (the caller wrote {s:?})");
            }
            let d2 = d.clone();
            let record = move || {
                crate::attention::intervene(&d2, kind, task.map(TaskId), &who, &detail, &reason)
            };
            if matches!(kind, "pause" | "resume") {
                // Written before the answer, so a list asked for next already shows it;
                // then the views are rebuilt with it.
                let _ = d.pool.run(record).await;
                d.poke();
            } else {
                let _ = d.pool.spawn(record);
            }
        }
    }
    resp
}

/// Which override a POST is, and its task. (Answers record themselves.)
fn override_kind(path: &str) -> Option<(&'static str, Option<u64>)> {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    match parts.as_slice() {
        ["tasks", id, what] => {
            let kind = match *what {
                "cancel" => "cancel",
                "move" => "move",
                "retry" => "retry",
                "approve" => "approve",
                "reject" => "reject",
                "defer" => "defer",
                "undefer" => "undefer",
                "explore-anyway" => "explore_anyway",
                "overrides" => "task_override",
                "priority" => "task_priority",
                "skip" => "skip_test",
                "land-now" => "land_now",
                "force" => "force",
                _ => return None,
            };
            Some((kind, id.parse().ok()))
        }
        ["batches", _, "land-now"] => Some(("land_now_batch", None)),
        ["projects", _, "landing", "close-window"] => Some(("close_window", None)),
        ["projects", _, "landing", "lift-post-land"] => Some(("lift_post_land", None)),
        ["batches", _, "abandon"] => Some(("batch_abandon", None)),
        ["debts", _, "waive"] => Some(("debt_waive", None)),
        ["notices", _, _, "act"] => Some(("notice-act", None)),
        ["pause"] => Some(("pause", None)),
        ["update", "now"] => Some(("update_now", None)),
        ["resources", "gate"] => Some(("gate", None)),
        ["resume"] => Some(("resume", None)),
        ["projects", _, "overrides"] => Some(("override", None)),
        _ => None,
    }
}

/// Every operation of the API, without the socket. The socket runs its
/// commands through this same router, so there is one implementation of each.
pub fn api_router(d: Arc<Daemon>) -> Router {
    Router::new()
        .merge(admin::routes())
        .merge(intake::routes())
        .merge(landing::routes())
        .merge(newproject::routes())
        .merge(nodes::routes())
        .merge(notifications::routes())
        .merge(operations::routes())
        .merge(pairing::routes())
        .merge(projects::routes())
        .merge(proposals::routes())
        .merge(providers::routes())
        .merge(releases::routes())
        .merge(resources::routes())
        .merge(sessions::routes())
        .merge(status::routes())
        .merge(tasks::routes())
        .merge(update::routes())
        .layer(axum::middleware::from_fn_with_state(
            d.clone(),
            record_interventions,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            d.clone(),
            crate::loop_label::label_route,
        ))
        .with_state(d)
}

/// The whole thing: the API and the client socket.
pub fn router(d: Arc<Daemon>) -> Router {
    api_router(d.clone()).merge(
        Router::new()
            .route("/ws", get(crate::ws::handler))
            .with_state(d),
    )
}
