// SPDX-License-Identifier: GPL-3.0-or-later

use super::{code, fail, owner_only, pool_err, who_of, Res};
use crate::daemon::Daemon;
use axum::extract::{Path, State as Shared};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::Value;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/newproject/{id}/plan/retry", post(newproject_plan_retry))
        .route("/newproject", post(newproject_open))
        .route("/newproject/choices", get(newproject_choices))
        .route("/newproject/{id}", get(newproject_show))
        .route("/newproject/{id}/create", post(newproject_create))
        .route("/newproject/{id}/assess", post(newproject_assess))
        .route("/newproject/{id}/spec", get(newproject_spec_show))
        .route(
            "/newproject/{id}/spec/approve",
            post(newproject_spec_approve),
        )
        .route("/newproject/{id}/fallback", post(newproject_fallback))
        .route("/newproject/{id}/steps", get(newproject_steps))
        .route("/newproject/{id}/tasks", get(newproject_tasks))
        .route(
            "/newproject/{id}/tasks/approve",
            post(newproject_tasks_approve),
        )
        .route("/newproject/{id}/tasks/{n}", post(newproject_task_edit))
        .route("/newproject/{id}/steps/{n}", post(newproject_step_mark))
}

/// `GET /newproject/choices`: where a new project may go, the hosts that can create a repository
/// and the accounts and models the chat offers (task 2113). Owner only.
async fn newproject_choices(Shared(d): Shared<Arc<Daemon>>, headers: axum::http::HeaderMap) -> Res {
    owner_only(&d, &who_of(&headers), "start a new project")?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::newproject::choices(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// `POST /newproject`: open a New Project session (owner only).
async fn newproject_open(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "start a new project")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::newproject::open(&d2, &who, &b))
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// `GET /newproject/{id}`: the session with its brief and drafted files.
async fn newproject_show(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    owner_only(&d, &who_of(&headers), "see a new project's brief")?;
    crate::newproject::show(&d, id)
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// `POST /newproject/{id}/create`: make the repository and register the project (owner only).
async fn newproject_create(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "create a new project")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::newproject::create(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, v)| (code(c), Json(v)))
}

/// `GET /newproject/{id}/spec`: the design-mode spec's state, text and problems.
async fn newproject_spec_show(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    owner_only(&d, &who_of(&headers), "see a new project's spec")?;
    crate::newproject_spec::show_spec(&d, id)
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// `POST /newproject/{id}/spec/approve`: the owner approves the proposed spec (owner only).
async fn newproject_spec_approve(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "approve a new project's spec")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::newproject_spec::approve(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, v)| (code(c), Json(v)))
}

/// `POST /newproject/{id}/fallback`: leave design mode for a skeleton (owner only).
async fn newproject_fallback(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "fall back to a skeleton")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::newproject_spec::fallback(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, v)| (code(c), Json(v)))
}

/// `POST /newproject/{id}/assess`: gather what this Mac and every paired node have, store it with
/// the brief and give it to the agent (owner only; the agent's own call is the `assess_machines`
/// tool).
async fn newproject_assess(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "assess the machines for a new project")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::newproject_assess::assess_for_owner(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// `GET /newproject/{id}/tasks`: the proposed starter tasks.
async fn newproject_tasks(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    owner_only(&d, &who_of(&headers), "see a new project's starter tasks")?;
    crate::newproject_tasks::show(&d, id)
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// `POST /newproject/{id}/tasks/{n}`: the owner edits (`title`, `body`) or removes (`remove`)
/// proposed task `n`.
async fn newproject_task_edit(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((id, n)): Path<(u64, usize)>,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "edit a new project's starter tasks")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::newproject_tasks::edit(&d2, id, n, &b))
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// `POST /newproject/{id}/tasks/approve {keys?}`: file the approved starter tasks (owner only).
async fn newproject_tasks_approve(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    owner_only(
        &d,
        &who_of(&headers),
        "approve a new project's starter tasks",
    )?;
    let b = body.map_or(Value::Null, |Json(b)| b);
    let d2 = d.clone();
    d.pool
        .run(move || crate::newproject_tasks::approve(&d2, id, &b))
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, v)| (code(c), Json(v)))
}

/// `GET /newproject/{id}/steps`: the setup steps with each one's state and last check.
async fn newproject_steps(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    owner_only(&d, &who_of(&headers), "see a new project's setup steps")?;
    crate::newproject_steps::show(&d, id)
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// `POST /newproject/{id}/steps/{n}`: the owner ticks step `n` done, skipped or changed; the
/// daemon runs its check (read-only) and stores the result.
async fn newproject_step_mark(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((id, n)): Path<(u64, usize)>,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "tick a setup step")?;
    let d2 = d.clone();
    d.pool
        .run(move || {
            crate::newproject_steps::mark(&d2, id, n, &b, &crate::stepcheck::Live { d: &d2 })
        })
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// `POST /newproject/{id}/plan/retry`: open a fresh planning session after a failed plan (owner
/// only).
async fn newproject_plan_retry(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "retry a new project's planning session")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::newproject_plan::retry(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}
