// SPDX-License-Identifier: GPL-3.0-or-later

use super::projects::standing_json;
use super::{fail, pool_err, who_of, Res};
use crate::daemon::{now_ms, Daemon};
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::TrustSource;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/self", get(self_status))
        .route("/update", get(update_status).post(update_start))
        .route("/update/ack", post(update_ack))
        .route("/update/takeovers", get(update_takeovers))
        .route("/update/takeovers/{id}", get(update_takeover_show))
        .route("/update/now", post(update_now))
        .route("/update/monitor", post(monitor_update_start))
        .route("/update/monitor/cancel", post(monitor_update_cancel))
}

/// Where the daemon's own code stands: the runtime it runs from, the runtimes it
/// has, any rollback alert, and the update in progress.
async fn update_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let rt = crate::update::Runtimes::new(&d2.cfg.data_dir);
            let s = d2.update_status.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let c = d2.update_check.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let (waiting, daemon_button, daemon_confirm) = crate::update::wait_view(&s, c.outdated);
            let held = *d2.update_held.lock().unwrap_or_else(|e| e.into_inner());
            json!({
                "waiting": waiting, "daemon_button": daemon_button, "daemon_confirm": daemon_confirm,
                "latest": c.latest, "behind": c.behind, "outdated": c.outdated,
                "checked_at_ms": c.at_ms, "check_error": c.error,
                "running": d2.cfg.runtime_sha,
                "current": rt.current(),
                "previous": rt.previous(),
                "bad": rt.bad(),
                "backups": rt.backups_json(),
                "rollback_rule": rt.rollback_rule(),
                "last_milestone": d2.cfg.runtime_sha.as_deref().and_then(|s| crate::update::last_milestone(&crate::update::Boots::new(&rt).all(), s)),
                "alert": rt.alert(),
                "channel": crate::update::UpdateCfg::load(&d2.cfg.config_dir).ok().map(|c| c.channel.name()),
                "held_since_ms": held.map(|h| h.0), "next_window_ms": held.map(|h| h.1),
                "plan": crate::update_plan::status_lines(&d2, now_ms()),
                "cost_now": crate::update_plan::cost_line(&d2),
                "advice": crate::update_plan::advice_now(&d2, &c).map(|a| json!({
                    "advice": a.advice, "headline": a.headline, "why": a.why, "next_cycle": a.next_cycle,
                })),
                "expected_downtime_ms": crate::takeover_cost::expected_downtime_ms(&d2.store.takeovers(10).unwrap_or_default()),
                "phase": s.phase, "target": s.target, "error": s.error, "log": s.log,
                // Where the build ran and how long it took (#1953).
                "build_where": s.build_where, "build_secs": s.build_secs,
                // A built update waiting for landing, and whether a replacement is building (#3033).
                "holding": s.holding, "replacing": s.replacing,
                // Where each paired node's update stands (`node_fleet`).
                "nodes": crate::node_fleet::states_json(&d2),
            })
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Start an update: it builds, proves itself and takes over in the background.
/// `{"channel": .., "sha": .., "rollback": bool, "check": bool}`.
async fn monitor_update_start(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let kind =
        crate::update::monitor_kind(b["kind"].as_str().unwrap_or_default()).ok_or_else(|| {
            fail(
                StatusCode::BAD_REQUEST,
                "a monitor kind is `swift` or `compose`",
            )
        })?;
    // A monitor that is a bare binary in a checkout is rebuilt in place; any other (the
    // bundled app) gets the bundle the daemon builds.
    if let Some(target) = (kind.name == "swift")
        .then(|| b["own_path"].as_str())
        .flatten()
        .and_then(|p| crate::monitor_inplace::locate(std::path::Path::new(p)))
    {
        let own = b["own_version"].as_str().unwrap_or_default().to_string();
        crate::monitor_inplace::start(&d, kind, target, own)
            .map_err(|e| fail(StatusCode::CONFLICT, e))?;
        return Ok(Json(json!({"started": true, "in_place": true})));
    }
    crate::update::start_monitor_build(&d, kind).map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({"started": true})))
}

/// The owner's Cancel while a monitor is being built in place.
async fn monitor_update_cancel(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let kind = b["kind"].as_str().unwrap_or_default().to_string();
    let stopped = crate::monitor_inplace::cancel(&d, &kind);
    Ok(Json(json!({"cancelled": stopped})))
}

/// The owner's "Update now": an update waiting for landing batches stops waiting and takes
/// over. 409 when no update is waiting.
async fn update_now(Shared(d): Shared<Arc<Daemon>>) -> Res {
    crate::update::update_now(&d).map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({"taking_over": true})))
}

async fn update_start(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    // `now` while an update is waiting for landing batches is the same as "Update now".
    if b["now"].as_bool().unwrap_or(false) && crate::update::is_waiting(&d) {
        crate::update::update_now(&d).map_err(|e| fail(StatusCode::CONFLICT, e))?;
        let who = who_of(&headers);
        let who = if who.is_empty() {
            d.cfg.owner_names.first().cloned().unwrap_or_default()
        } else {
            who
        };
        crate::attention::intervene(&d, "update_now", None, &who, "/update", "");
        return Ok(Json(json!({"started": false, "taking_over": true})));
    }
    let channel = match b["channel"].as_str() {
        Some(c) => {
            Some(crate::update::Channel::parse(c).map_err(|e| fail(StatusCode::BAD_REQUEST, e))?)
        }
        None => None,
    };
    let sha = b["sha"].as_str().map(String::from);
    if sha.as_deref().is_some_and(|s| {
        s.is_empty()
            || s.starts_with('-')
            || !s
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/_.-".contains(c))
    }) {
        return Err(fail(StatusCode::BAD_REQUEST, "that is not a commit name"));
    }
    let req = crate::update::Request {
        channel,
        sha,
        rollback: b["rollback"].as_bool().unwrap_or(false),
        restore: b["restore"].as_bool().unwrap_or(false),
        check_only: b["check"].as_bool().unwrap_or(false),
        now: b["now"].as_bool().unwrap_or(false),
        auto: b["auto"].as_bool().unwrap_or(false),
        ..Default::default()
    };
    let phase = d
        .update_status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        .clone();
    // A request while a built update waits for landing replaces it (#3033).
    if crate::update::is_replaceable(&d) {
        let d2 = d.clone();
        let said = d
            .pool
            .run(move || crate::update::accept_replacement(&d2, req))
            .await
            .map_err(pool_err)?
            .map_err(|e| fail(StatusCode::CONFLICT, e))?;
        return Ok(Json(json!({"started": false, "replaces": said})));
    }
    if matches!(
        phase.as_str(),
        "fetching" | "building" | "testing" | "waiting for landing" | "taking over"
    ) {
        return Err(fail(
            StatusCode::CONFLICT,
            "an update is already in progress",
        ));
    }
    let d2 = d.clone();
    let check = req.check_only;
    let now = req.now;
    let _ = std::thread::Builder::new()
        .name("update".into())
        .spawn(move || {
            let d3 = d2.clone();
            crate::update_plan::guard_update(&d3, "update", || {
                if let Ok(sha) = crate::update::run(&d2, &req) {
                    if !check {
                        // Let the answer to `mason update` and any open request leave first.
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        crate::update::drain_and_take_over(&d2, &sha, now);
                    }
                }
            });
        });
    Ok(Json(json!({"started": true})))
}

/// What the latest takeovers cost the work in flight (#2088).
async fn update_takeovers(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let n: usize = q.get("limit").and_then(|a| a.parse().ok()).unwrap_or(30);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::takeover_cost::history_json(&d2, n))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// One takeover with its detail.
async fn update_takeover_show(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::takeover_cost::show_json(&d2, id))
        .await
        .map_err(pool_err)?;
    match v {
        Some(v) => Ok(Json(v)),
        None => Err(fail(StatusCode::NOT_FOUND, format!("no takeover #{id}"))),
    }
}

/// The owner has seen the rollback alert.
async fn update_ack(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    d.pool
        .run(move || {
            crate::update::Runtimes::new(&d2.cfg.data_dir).take_alert();
            d2.poke();
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({"acknowledged": true})))
}

/// MASON working on itself: the limits and where they stand, and the changes held for you.
async fn self_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let now = now_ms();
            let projects: Vec<Value> = d2
                .projects()
                .iter()
                .filter_map(|(pid, p)| p.self_cfg.as_ref().map(|c| (pid, p, c)))
                .map(|(pid, p, c)| {
                    let u = crate::selfguard::usage(&d2, *pid, c, now);
                    let s = u.status.clone();
                    json!({
                        "project": p.id,
                        "open": s.open, "held": s.held, "max_open": c.max_open,
                        "week": s.week, "per_week": c.per_week, "yours_not_counted": u.yours, "yours_open": u.yours_open,
                        "steps": s.steps, "yours_steps": u.yours_steps, "max_steps": c.max_steps, "period_h": c.period_h,
                        "cooldown_until_ms": s.cooldown_until_ms,
                        "blocked": crate::selfguard::check_as(&s, u.yours, c, TrustSource::Owner).err(),
                        "protect_extra": c.protect,
                    })
                })
                .collect();
            let holds: Vec<Value> = d2
                .store
                .holds()
                .unwrap_or_default()
                .iter()
                .map(|h| json!({"task": h.task, "head": h.head, "reasons": h.reasons, "since": h.at, "approved_by": h.approved_by}))
                .collect();
            let now = now_ms();
            let standing: Vec<Value> = d2
                .projects()
                .iter()
                .filter_map(|(pid, p)| {
                    let mut v = standing_json(&d2, *pid, now);
                    v["on"].as_bool()?.then(|| {
                        v["project"] = json!(p.id);
                        v
                    })
                })
                .collect();
            let week_ms = 7 * 24 * 3600 * 1000;
            let reviews = crate::trustreview::self_json(&d2, now.saturating_sub(week_ms));
            json!({"projects": projects, "holds": holds, "standing_approvals": standing, "reviews": reviews})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}
