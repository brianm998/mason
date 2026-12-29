// SPDX-License-Identifier: GPL-3.0-or-later

use super::{acting, fail, last_lift, pool_err, store_err, Changed, Res};
use crate::daemon::{now_ms, Daemon};
use axum::extract::{Query, State as Shared};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/pause", post(pause_set))
        .route("/resume", post(pause_clear))
        .route("/pauses", get(pauses_list))
        .route("/demo", get(demo_status))
        .route("/demo/next", post(demo_next))
        .route("/debug/stall", post(debug_stall))
        .route("/debug/store-writes", post(debug_store_writes))
        .route("/debug/hold-repo-lock", post(debug_hold_repo_lock))
        .route("/debug/wait-repo", post(debug_wait_repo))
}

/// One pause row, as an intervention's detail names it.
fn pause_text(p: &mason_store::PauseRow) -> String {
    format!(
        "#{} {} for {}, expires {}",
        p.id,
        p.mode,
        if p.project.is_empty() {
            "everything"
        } else {
            &p.project
        },
        mason_core::local_time::date_hm(
            p.expires_at,
            crate::localtime::offset_min_at(p.expires_at)
        )
    )
}

/// What a resume did: the pauses in force that it lifted, then the ids of any rows that had
/// already expired and were only cleared away. Starts with `lifted #` only if it lifted one.
fn lifted_text(rows: &[mason_store::PauseRow], now: u64) -> String {
    let (live, expired): (Vec<_>, Vec<_>) = rows.iter().partition(|p| p.expires_at > now);
    let mut text = if live.is_empty() {
        "lifted nothing".to_string()
    } else {
        let each: Vec<String> = live.into_iter().map(pause_text).collect();
        format!("lifted {}", each.join("; "))
    };
    if !expired.is_empty() {
        let ids: Vec<String> = expired.iter().map(|p| format!("#{}", p.id)).collect();
        text.push_str(&format!("; cleared expired {}", ids.join(", ")));
    }
    text
}

async fn pause_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Result<axum::response::Response, (StatusCode, Json<Value>)> {
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let mode = b["mode"].as_str().unwrap_or("all").to_string();
    let owner = acting(&headers, b["owner"].as_str());
    let secs = b["for_s"].as_u64().unwrap_or(0);
    let d2 = d.clone();
    let made = d
        .pool
        .run(move || {
            crate::attention::pause(&d2, &project, &mode, &owner, secs)?;
            // The row just made: the newest one with these words.
            let rows = d2.store.pauses(now_ms()).unwrap_or_default();
            Ok::<_, String>(
                rows.into_iter()
                    .rev()
                    .find(|p| p.project == project && p.mode == mode && p.owner == owner),
            )
        })
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    let mut resp = Json(json!({"ok": true})).into_response();
    if let Some(p) = made {
        resp.extensions_mut()
            .insert(Changed(format!("paused {}", pause_text(&p))));
    }
    Ok(resp)
}

async fn pause_clear(
    Shared(d): Shared<Arc<Daemon>>,
    Json(b): Json<Value>,
) -> Result<axum::response::Response, (StatusCode, Json<Value>)> {
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let mode = b["mode"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || {
            // As `attention::resume`, but keeping the rows, in one write.
            let rows = d2.store.take_pauses(&project, &mode, now_ms())?;
            // Claims that were held back can go now.
            d2.admit();
            d2.poke();
            Ok::<_, mason_store::StoreError>(rows)
        })
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e.to_string()))?;
    let mut resp = Json(json!({"lifted": rows.len()})).into_response();
    resp.extensions_mut()
        .insert(Changed(lifted_text(&rows, now_ms())));
    Ok(resp)
}

async fn pauses_list(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let (rows, lift) = d
        .pool
        .run(move || {
            let now = now_ms();
            Ok::<_, mason_store::StoreError>((d2.store.pauses(now)?, last_lift(&d2, now)))
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    Ok(Json(json!({
        "pauses": rows.iter().map(|p| json!({
            "project": p.project, "mode": p.mode, "owner": p.owner,
            "since": p.created_at, "expires_at": p.expires_at,
        })).collect::<Vec<_>>(),
        "last_lift": lift.map(|l| json!({
            "at": l.at, "who": l.who, "via": l.via, "what": l.what,
        })),
    })))
}

/// Deliberately blocks the event loop, to prove the watchdog notices.
async fn debug_stall(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    if !d.cfg.debug {
        return Err(fail(StatusCode::NOT_FOUND, "not found"));
    }
    let ms: u64 = q.get("ms").and_then(|s| s.parse().ok()).unwrap_or(800);
    std::thread::sleep(std::time::Duration::from_millis(ms));
    Ok(Json(json!({"blocked_ms": ms})))
}

/// Makes the alert and delivery writes fail, or work again (`?refuse=1` / `?refuse=0`), to show
/// the alerts surviving a store that cannot be written.
async fn debug_store_writes(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    if !d.cfg.debug {
        return Err(fail(StatusCode::NOT_FOUND, "not found"));
    }
    let on = q.get("refuse").is_none_or(|v| v != "0");
    crate::notify::refuse_writes(&d, on);
    Ok(Json(json!({"refuse": on})))
}

/// Holds a project's repository lock for `ms` milliseconds, to show that alerts go on while git
/// work is stuck. With `fetch=1` it holds the project's fetch lock too, as a hung fetch would
/// (since s81 the fetch has a lock of its own, so the repository lock alone stalls no fetch).
/// Returns at once; a thread holds the locks.
async fn debug_hold_repo_lock(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    if !d.cfg.debug {
        return Err(fail(StatusCode::NOT_FOUND, "not found"));
    }
    let ms: u64 = q.get("ms").and_then(|s| s.parse().ok()).unwrap_or(10_000);
    let pid = q
        .get("project")
        .and_then(|n| d.project_id_by_name(n))
        .or_else(|| d.projects().keys().next().copied())
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "no project"))?;
    let lock = d.repo_lock(pid);
    let fetch = (q.get("fetch").map(String::as_str) == Some("1")).then(|| d.fetch_lock(pid));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let _f = fetch
            .as_ref()
            .map(|f| f.lock().unwrap_or_else(|e| e.into_inner()));
        let _ = tx.send(());
        std::thread::sleep(std::time::Duration::from_millis(ms));
    });
    let _ = rx.recv_timeout(std::time::Duration::from_millis(100));
    Ok(Json(json!({"holding_ms": ms})))
}

/// Runs on the blocking pool and waits on the repository lock (debug daemons
/// only): the shape of `reload_definition` and `jobs::cleanup`.
async fn debug_wait_repo(Shared(d): Shared<Arc<Daemon>>) -> Res {
    if !d.cfg.debug {
        return Err(fail(StatusCode::NOT_FOUND, "not found"));
    }
    let pid = d
        .projects()
        .keys()
        .next()
        .copied()
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "no project"))?;
    let d2 = d.clone();
    d.pool
        .run(move || {
            let lock = d2.repo_lock(pid);
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({"waited": true})))
}

async fn demo_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    if !d.demo {
        return Err(fail(StatusCode::NOT_FOUND, "not a demo daemon"));
    }
    Ok(Json(json!({
        "position": d.demo_position(),
        "total": crate::demo::checkpoints(),
    })))
}

/// Play the next step of the demo script (demo daemons only).
async fn demo_next(Shared(d): Shared<Arc<Daemon>>) -> Res {
    if !d.demo {
        return Err(fail(StatusCode::NOT_FOUND, "not a demo daemon"));
    }
    let d2 = d.clone();
    let (at, seq) = d
        .pool
        .run(move || {
            let at = d2.demo_next();
            (at, d2.store.last_seq().unwrap_or(0))
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({
        "position": d.demo_position(),
        "total": crate::demo::checkpoints(),
        "advanced": at.is_some(),
        // The store's seq after the step's events: what a client waits to have absorbed.
        "seq": seq,
    })))
}
