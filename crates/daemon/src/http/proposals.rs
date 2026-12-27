// SPDX-License-Identifier: GPL-3.0-or-later

use super::{code, fail, owner_only, pool_err, store_err, who_of, Res};
use crate::daemon::Daemon;
use crate::principal::Caller;
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::access::Principal;
use mason_core::{EventKind, State, TaskId};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/proposals", get(proposals_list).post(proposal_file))
        .route("/proposals/poll", post(proposals_poll))
        .route("/proposals/held", get(proposals_held))
        .route("/proposals/held/{id}/drop", post(proposals_held_drop))
        .route("/proposals/{task}", get(proposal_show))
        .route("/proposals/{task}/{act}", post(proposal_act))
}

async fn proposals_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let open = q.get("open").is_some_and(|v| v != "0");
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::proposals::list_json(&d2, open))
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({"proposals": v})))
}

async fn proposals_held(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let v = crate::proposals::held_json(&d);
    Ok(Json(json!({"held": v})))
}

async fn proposals_held_drop(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let gone = d.store.drop_held_proposal(id).map_err(store_err)?;
    Ok(Json(json!({"dropped": gone})))
}

async fn proposal_show(Shared(d): Shared<Arc<Daemon>>, Path(task): Path<u64>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            match d2.store.proposal(task).map_err(store_err)? {
                Some(r) => Ok(crate::proposals::row_json(&w, &r)),
                None => Err(fail(
                    StatusCode::NOT_FOUND,
                    format!("task #{task} is not a proposal"),
                )),
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The task a filing comes from (SR-15).
fn filing_task(who: Principal, b: &Value) -> Result<Option<TaskId>, (StatusCode, Json<Value>)> {
    let Principal::Agent { task, .. } = who else {
        return Ok(b["task"].as_u64().map(TaskId));
    };
    let named = &b["task"];
    let other_task = !named.is_null() && named.as_u64() != Some(task);
    let project_alone = named.is_null() && !b["project"].is_null();
    if other_task || project_alone {
        return Err(fail(
            StatusCode::FORBIDDEN,
            format!("an agent may file only as its own task, #{task}"),
        ));
    }
    Ok(Some(TaskId(task)))
}

/// File a proposal as the agent of task `task` would: every rule applies, and a refusal is the
/// error. (An agent's own `file_proposal` calls are filed the same way when its step ends.)
async fn proposal_file(
    Shared(d): Shared<Arc<Daemon>>,
    Caller(caller): Caller,
    Json(b): Json<Value>,
) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let from = filing_task(caller, &b)?;
            let w = d2.world().map_err(store_err)?;
            let project = match from.and_then(|t| w.tasks.get(&t)) {
                Some(t) => t.project,
                None => b["project"]
                    .as_str()
                    .and_then(|n| d2.project_id_by_name(n))
                    .ok_or_else(|| fail(StatusCode::BAD_REQUEST, "name the task the proposal comes from (`task`), or a `project`"))?,
            };
            let text = |k: &str| b[k].as_str().unwrap_or_default().to_string();
            let f = crate::proposals::Filing {
                from_task: from,
                project,
                title: text("title"),
                body: text("body"),
                evidence: text("evidence"),
                blocks_task: b["blocks_task"].as_bool().unwrap_or(false),
                explored: b["explored"].as_bool().unwrap_or(false),
                           estimate: None,
                           lookback: None,
            };
            match crate::proposals::file(&d2, &f) {
                Ok(done) => Ok(json!({"task": done.task.0, "route": done.route, "proposed": done.proposed, "project": done.project})),
                Err(why) => {
                    crate::attention::intervene(&d2, "proposal_refused", from, "pipeline", &f.title, &why);
                    Err(fail(StatusCode::UNPROCESSABLE_ENTITY, why))
                }
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

async fn proposal_act(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((task, act)): Path<(u64, String)>,
    body: Option<Json<Value>>,
) -> Res {
    let who = who_of(&headers);
    let b = body.map_or(json!({}), |b| b.0);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "decide on or publish a proposal")?;
            if act != "edit" && d2.store.proposal(task).map_err(store_err)?.is_none() {
                return Err(fail(
                    StatusCode::NOT_FOUND,
                    format!("task #{task} is not a proposal"),
                ));
            }
            let s = |k: &str| b[k].as_str();
            match act.as_str() {
                "approve" | "reject" => {
                    let w = d2.world().map_err(store_err)?;
                    let st = w.tasks.get(&TaskId(task)).map(|t| t.state);
                    if !matches!(st, Some(State::Proposed | State::Deferred)) {
                        return Err(fail(
                            StatusCode::CONFLICT,
                            format!("task #{task} is not waiting for you ({st:?})"),
                        ));
                    }
                    let approve = act == "approve";
                    let reason = s("reason").unwrap_or("no reason given").to_string();
                    d2.emit(if approve {
                        EventKind::Approved { task: TaskId(task) }
                    } else {
                        EventKind::Rejected { task: TaskId(task) }
                    })
                    .map_err(store_err)?;
                    crate::proposals::note_decision(&d2, task, approve, &reason);
                    crate::attention::intervene(
                        &d2,
                        &format!("proposal_{act}"),
                        Some(TaskId(task)),
                        &who,
                        &reason,
                        &reason,
                    );
                    Ok(json!({"ok": true}))
                }
                "edit" => {
                    crate::proposals::edit(&d2, task, s("title"), s("body"), s("evidence"))
                        .map_err(|(c, m)| fail(code(c), m))?;
                    Ok(json!({"ok": true}))
                }
                "publish" => {
                    let confirm = b["confirm"].as_bool().unwrap_or(false);
                    crate::improve::publish(&d2, task, confirm).map_err(|(c, m)| fail(code(c), m))
                }
                other => Err(fail(StatusCode::NOT_FOUND, format!("no action {other:?}"))),
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

async fn proposals_poll(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    d.pool
        .run(move || crate::improve::poll(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({"ok": true})))
}
