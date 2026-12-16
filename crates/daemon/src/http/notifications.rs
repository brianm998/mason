// SPDX-License-Identifier: GPL-3.0-or-later

use super::{acting, code, fail, owner_only, pool_err, store_err, who_of, Res};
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
        .route("/alerts", get(alerts_list))
        .route("/alerts/ack", post(alert_ack_body))
        .route("/alerts/{key}/ack", post(alert_ack))
        .route("/announce/claim", post(announce_claim))
        .route("/notify", get(notify_status))
        .route("/notify/test", post(notify_test))
        .route(
            "/notify/settings",
            get(notify_settings_get).post(notify_settings_set),
        )
}

/// One alert as `/alerts` serves it; `command` is empty unless the alert has one to copy.
pub fn alert_json(a: &mason_store::AlertRow) -> Value {
    json!({
        "key": a.key, "kind": a.kind, "text": a.text, "since": a.since, "cleared_at": a.cleared_at,
        "acked_at": a.acked_at, "reminded_at": a.reminded_at, "command": a.command,
    })
}

async fn alerts_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let all = q.get("all").is_some_and(|v| v != "0");
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || {
            crate::attention::sync_alerts(&d2);
            crate::notify::live_alerts(&d2, !all)
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    let unwritable = crate::notify::store_unwritable(&d);
    let mut out = json!({"alerts": rows.iter().map(alert_json).collect::<Vec<_>>()});
    if unwritable {
        out["store_writable"] = json!(false);
        out["note"] = json!(crate::notify::UNWRITABLE_NOTE);
    }
    Ok(Json(out))
}

/// Acknowledge an alert (owner only): its noise stops, it stays visible while its condition holds.
async fn ack_alert_key(d: Arc<Daemon>, key: String, who: Option<String>) -> Res {
    let who = who
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| d.cfg.owner_names.first().cloned().unwrap_or_default());
    owner_only(&d, &who, "acknowledge an alert")?;
    let (d2, k2) = (d.clone(), key.clone());
    let done = d
        .pool
        .run(move || crate::notify::ack(&d2, &k2))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !done {
        return Err(fail(
            StatusCode::NOT_FOUND,
            format!("no live alert {key:?} (it may have cleared)"),
        ));
    }
    let d3 = d.clone();
    let _ = d
        .pool
        .spawn(move || crate::attention::intervene(&d3, "acknowledged", None, &who, &key, ""));
    d.poke();
    Ok(Json(json!({"acknowledged": true})))
}

async fn alert_ack(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(key): Path<String>,
    body: Option<Json<Value>>,
) -> Res {
    let who = Some(acting(
        &headers,
        body.as_ref().and_then(|b| b["as"].as_str()),
    ));
    ack_alert_key(d, key, who).await
}

async fn alert_ack_body(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let key = b["key"].as_str().unwrap_or_default().to_string();
    let who = Some(acting(&headers, b["as"].as_str()));
    ack_alert_key(d, key, who).await
}

/// A monitor asks whether it is the one that speaks, and is given what is waiting if so.
async fn announce_claim(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let client = b["client"].as_str().unwrap_or_default().to_string();
    if client.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "a claim names its client"));
    }
    let muted = b["muted"].as_bool().unwrap_or(false);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::notify::claim(&d2, &client, muted))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

async fn notify_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::notify::status(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// The notification settings the Settings page edits (routes, quiet hours, reminders, speech, stall).
async fn notify_settings_get(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::settings::get_notify(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Change `notify.toml` in place. Owner only; the next notify tick uses it.
async fn notify_settings_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "change notification settings")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::settings::set_notify(&d2, &b))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, m)| fail(code(c), m))
}

async fn notify_test(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(
        &d,
        &acting(&headers, b["as"].as_str()),
        "send a test notification",
    )?;
    let channel = b["channel"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::notify::test(&d2, &channel))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|e| fail(StatusCode::BAD_REQUEST, e))
}
