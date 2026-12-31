// SPDX-License-Identifier: GPL-3.0-or-later

use super::{fail, pool_err, store_err, Res};
use crate::daemon::{now_ms, Daemon};
use crate::principal::{Caller, Refusal};
use axum::extract::{Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::access::Principal;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/account/hold", post(account_hold))
        .route("/account/release", post(account_release))
        .route("/llm/policy", get(llm_policy_get).post(llm_policy_set))
        .route("/llm/routing", get(llm_routing_get).post(llm_routing_set))
        .route("/providers", get(providers_list).post(providers_add))
        .route("/providers/adapters", get(providers_adapters))
        .route("/providers/order", post(providers_order))
        // The `delete` is that of an account named "live", which this path would otherwise hide.
        .route(
            "/providers/live",
            get(providers_live).delete(|d| providers_remove(d, axum::extract::Path("live".into()))),
        )
        .route("/providers/mapping/{adapter}", post(providers_mapping_set))
        .route("/providers/reload", post(providers_reload))
        .route("/providers/{name}", axum::routing::delete(providers_remove))
        .route("/providers/{name}/models", get(providers_models))
        .route(
            "/providers/{name}/test",
            get(providers_test_get).post(providers_test_start),
        )
        .route("/providers/{name}/label", post(provider_label))
        .route("/providers/{name}/pause", post(provider_pause))
        .route("/providers/{name}/resume", post(provider_resume))
        .route("/providers/{name}/server/stop", post(provider_server_stop))
        .route(
            "/providers/{name}/server/start",
            post(provider_server_start),
        )
        .route("/usage", get(usage_status))
        .route("/provider/stats", get(provider_stats))
}

/// Who an account change is recorded as. These routes are owner-only in the access table, so the
/// caller is the owner whatever `by` says: the body's `by` is no longer read (#2378).
fn account_actor(d: &Daemon, _b: &Value) -> String {
    crate::lan::owner_identity(d)
}

/// Hold an account by hand (`mason account hold`).
async fn account_hold(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let account = b["account"].as_str().unwrap_or_default().to_string();
    let reason = b["reason"].as_str().unwrap_or_default().to_string();
    let for_s = b["for_s"].as_u64();
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    d.pool
        .run(move || crate::holds::hold(&d2, &account, &who, for_s, &reason))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"ok": true})))
}

/// Pause a provider by hand: no new session starts on it; running ones finish.
async fn provider_pause(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let reason = b["reason"].as_str().unwrap_or_default().to_string();
    let for_s = b["for_s"].as_u64();
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    d.pool
        .run(move || crate::holds::pause(&d2, &name, &who, for_s, &reason))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"ok": true})))
}

/// `POST /providers/{name}/server/stop`: `{"now": true}` does not wait for running sessions.
async fn provider_server_stop(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let at_once = b["now"].as_bool().unwrap_or(false);
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::localservice::stop(&d2, &name, at_once, &who))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

/// `POST /providers/{name}/server/start`.
async fn provider_server_start(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Res {
    let who = account_actor(&d, &Value::Null);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::localservice::start(&d2, &name, &who))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

fn api_err(e: crate::provider_api::ApiError) -> (StatusCode, Json<Value>) {
    fail(
        StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_REQUEST),
        e.message,
    )
}

/// The Providers screen's list (task 1647).
async fn providers_list(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || crate::provider_api::list(&d2))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

/// `GET /providers/live`: what the local model accounts' servers do now (task 4743).
async fn providers_live(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || serde_json::to_value(crate::locallive::view(&d2, now_ms())))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(v))
}

/// `GET /providers/{name}/models`: the account's tier mapping and the adapter's models.
async fn providers_models(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || crate::provider_api::models_view(&d2, &name))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

/// `POST /providers/mapping/{adapter}`: change which model a tier uses (owner only).
async fn providers_mapping_set(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(adapter): axum::extract::Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::provider_api::set_tier_model(&d2, &who, &adapter, &b))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

async fn providers_adapters() -> Res {
    Ok(Json(crate::provider_api::adapters()))
}

/// Put the accounts in the owner's order: `{"order": ["a", "b"]}`.
async fn providers_order(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let names: Vec<String> = b["order"]
        .as_array()
        .ok_or_else(|| {
            fail(
                StatusCode::BAD_REQUEST,
                "`order` is a list of account names",
            )
        })?
        .iter()
        .map(|n| n.as_str().map(String::from))
        .collect::<Option<_>>()
        .ok_or_else(|| {
            fail(
                StatusCode::BAD_REQUEST,
                "`order` is a list of account names",
            )
        })?;
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::provider_api::order(&d2, &who, &names))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

/// SR-16: keys of an add or a test that only the owner on this Mac sends.
const LOCAL_KEYS: [&str; 4] = ["bin", "endpoint", "env_file", "service"];

fn check_local_keys(p: &Principal, body: &Value) -> Result<(), (StatusCode, Json<Value>)> {
    for key in LOCAL_KEYS {
        if !body[key].is_null() {
            crate::principal::require_local(p, &format!("set `{key}`"))
                .map_err(|Refusal(c, m)| fail(c, m))?;
        }
    }
    Ok(())
}

/// Add an account: `{"name": ..., "adapter": ..., "billing": ..., ...}`.
async fn providers_add(
    Shared(d): Shared<Arc<Daemon>>,
    Caller(p): Caller,
    Json(b): Json<Value>,
) -> Res {
    check_local_keys(&p, &b)?;
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::provider_api::add(&d2, &who, &b))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

/// `POST /providers/{name}/label`: `{"label": "text"}`; an empty label clears it.
async fn provider_label(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let label = b["label"].as_str().unwrap_or_default().to_string();
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::provider_api::set_label(&d2, &who, &name, &label))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

/// `POST /providers/reload`: read `providers.toml` again after an edit by hand.
async fn providers_reload(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let who = account_actor(&d, &Value::Null);
    let d2 = d.clone();
    let n = d
        .pool
        .run(move || crate::provider_api::reload_as(&d2, &who))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(json!({"reloaded": n})))
}

async fn providers_remove(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Res {
    let who = account_actor(&d, &Value::Null);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::provider_api::remove(&d2, &who, &name))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

async fn providers_test_start(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    Caller(p): Caller,
    Json(opts): Json<Value>,
) -> Res {
    check_local_keys(&p, &opts)?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::provider_api::start_test(&d2, &name, &opts))
        .await
        .map_err(pool_err)?
        .map_err(api_err)?;
    Ok(Json(v))
}

async fn providers_test_get(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Res {
    Ok(Json(crate::provider_api::test_state(&d, &name)))
}

/// The daemon-wide LLM spend policy.
async fn llm_policy_get(Shared(d): Shared<Arc<Daemon>>) -> Res {
    Ok(Json(json!({"policy": d.llm_policy().name()})))
}

/// Change it (`mason llm policy speed|fiscal-restraint`); recorded as an owner intervention.
/// The old name `spending` is still accepted; the answer and the record use `fiscal-restraint`.
async fn llm_policy_set(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let policy = b["policy"]
        .as_str()
        .and_then(crate::proxy::Policy::parse)
        .ok_or_else(|| {
            fail(
                StatusCode::BAD_REQUEST,
                "policy is speed or fiscal-restraint".to_string(),
            )
        })?;
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    d.pool
        .run(move || crate::llmpolicy::set(&d2, &who, policy))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"policy": policy.name()})))
}

/// The daemon-wide LLM routing mode (task 2192).
async fn llm_routing_get(Shared(d): Shared<Arc<Daemon>>) -> Res {
    Ok(Json(json!({"routing": d.llm_routing().name()})))
}

/// Change it (`mason llm routing <mode>`); recorded as an owner intervention.
async fn llm_routing_set(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let mode = b["routing"]
        .as_str()
        .and_then(crate::proxy::Routing::parse)
        .ok_or_else(|| {
            fail(
                StatusCode::BAD_REQUEST,
                "routing is preferred-always, preferred-normally, preferred or balanced"
                    .to_string(),
            )
        })?;
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    d.pool
        .run(move || crate::llmpolicy::set_routing(&d2, &who, mode))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"routing": mode.name()})))
}

/// Resume a paused provider now.
async fn provider_resume(
    Shared(d): Shared<Arc<Daemon>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    let was = d
        .pool
        .run(move || crate::holds::release(&d2, &name, &who))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"resumed": was})))
}

/// Release a hold now: try again at once (`mason account release`).
async fn account_release(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let account = b["account"].as_str().unwrap_or_default().to_string();
    let who = account_actor(&d, &b);
    let d2 = d.clone();
    let was = d
        .pool
        .run(move || crate::holds::release(&d2, &account, &who))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"released": was})))
}

/// The LLM usage view, as the monitors get it (proto3 JSON).
async fn usage_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let u = crate::views::Ctx::new(&d2, &w).usage();
            serde_json::to_value(&u)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// What MASON measured on each account's steps over `?days=` (default 14), as proto3 JSON.
async fn provider_stats(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let days = match q.get("days") {
        None => crate::provider_stats::DEFAULT_DAYS,
        Some(v) => match v.parse::<u32>() {
            Ok(n) if n > 0 => n,
            _ => {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    "days must be a positive number",
                ))
            }
        },
    };
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let unread = || {
                fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "the store cannot be read",
                )
            };
            let now = now_ms() / 1000;
            let mut s = crate::provider_stats::view(&d2, now, days).ok_or_else(unread)?;
            s.groups = crate::provider_stats::groups(&d2, now, days).ok_or_else(unread)?;
            let mut v = serde_json::to_value(&s)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            // Task 2102: how often the measured preference agreed with the proxy's choice.
            v["shadowRouting"] = crate::learning::shadow_json(&d2);
            // Task 2272: how often the challenger agreed with a card, and the owner with it.
            v["challenges"] = crate::challenge::report_json(
                &d2,
                now_ms().saturating_sub(u64::from(days) * 86_400_000),
            );
            Ok::<_, (StatusCode, Json<Value>)>(v)
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}
