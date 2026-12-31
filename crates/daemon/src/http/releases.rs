// SPDX-License-Identifier: GPL-3.0-or-later

use super::{code, fail, owner_only, pool_err, store_err, who_of, Res};
use crate::daemon::Daemon;
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/releases", get(releases_list))
        .route("/releases/last", get(releases_last))
        .route("/releases/last-attempt", get(releases_last_attempt))
        .route("/releases/start", post(releases_start))
        .route("/releases/night", get(releases_night))
        .route("/releases/night/request", post(releases_night_request))
        .route("/releases/setup/start", post(release_setup_start))
        .route("/releases/setup/open", post(release_setup_open))
        .route("/releases/plans", get(plans_list).post(plans_create))
        .route("/releases/plans/{id}", get(plans_show))
        .route("/releases/plans/{id}/add", post(plans_add))
        .route("/releases/plans/{id}/drop", post(plans_drop))
        .route("/releases/plans/{id}/cancel", post(plans_cancel))
        .route("/releases/plans/{id}/answer", post(plans_answer))
        .route("/releases/clear-failed", post(releases_clear_failed))
        .route("/releases/{id}/cancel", post(releases_cancel))
        .route("/releases/{id}/retry", post(releases_retry))
        .route("/releases/{id}/watch", post(releases_watch))
        .route("/releases/{id}/notes-edit", post(releases_notes_edit))
        .route(
            "/releases/{id}/notes-regenerate",
            post(releases_notes_regenerate),
        )
        .route("/releases/secrets", get(releases_secrets))
        .route("/releases/version", get(releases_version))
        .route("/releases/accounting", get(releases_accounting))
        .route("/releases/downloads", get(releases_downloads))
        .route("/releases/cleanup", post(releases_cleanup))
        .route("/releases/{id}", get(releases_show))
}

fn missing(m: crate::releases::Missing) -> (StatusCode, Json<Value>) {
    fail(StatusCode::NOT_FOUND, m.to_string())
}

/// The build records, `?project=NAME&train=T` (both optional), oldest first.
async fn releases_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let w = d.world().map_err(store_err)?;
    crate::releases::list_json(
        &w,
        q.get("project").map(String::as_str),
        q.get("train").map(String::as_str),
    )
    .map(Json)
    .map_err(missing)
}

/// The newest build of a project's train (`?project=NAME&train=T`; the train may be left out
/// when the project has one).
async fn releases_last(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let Some(project) = q.get("project") else {
        return Err(fail(StatusCode::BAD_REQUEST, "project is required"));
    };
    let w = d.world().map_err(store_err)?;
    crate::releases::last_json(&w, project, q.get("train").map(String::as_str))
        .map(Json)
        .map_err(missing)
}

/// `?project=NAME&train=T&check=X.Y.Z`: the last public release, the newest build, the default
/// version and the next build number, and the verdict on a typed version. The train may be
/// left out when the project has one.
async fn releases_version(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let Some(project) = q.get("project").cloned() else {
        return Err(fail(StatusCode::BAD_REQUEST, "project is required"));
    };
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            crate::releases::version::version_json(
                &d2,
                &project,
                q.get("train").map(String::as_str),
                q.get("check").map(String::as_str),
            )
        })
        .await
        .map_err(pool_err)?;
    match v {
        Ok(v) => Ok(Json(v)),
        Err(crate::releases::version::Error::Missing(m)) => Err(missing(m)),
        Err(crate::releases::version::Error::Cannot(e)) => Err(fail(StatusCode::BAD_REQUEST, e)),
    }
}

/// `GET /releases/accounting?project=&train=`: the snapshot, never a computation (#1686).
async fn releases_accounting(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    use crate::releases::version::Error;
    let Some(project) = q.get("project") else {
        return Err(fail(StatusCode::BAD_REQUEST, "project is required"));
    };
    match crate::releases::accounting::accounting_json(
        &d,
        project,
        q.get("train").map(String::as_str),
    ) {
        Ok(v) => Ok(Json(v)),
        Err(Error::Missing(m)) => Err(missing(m)),
        Err(Error::Cannot(e)) => Err(fail(StatusCode::BAD_REQUEST, e)),
    }
}

/// `?project=NAME&train=T&by=day|week|month&release=TAG&other=1&since=MS`: download totals and
/// buckets from the snapshot rows (decision 1786).
async fn releases_downloads(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let Some(project) = q.get("project").cloned() else {
        return Err(fail(StatusCode::BAD_REQUEST, "project is required"));
    };
    let ask = crate::releases::downloads::Query {
        train: q.get("train").cloned(),
        by: q.get("by").cloned(),
        release: q.get("release").cloned(),
        other: matches!(q.get("other").map(String::as_str), Some("1" | "true")),
        since: q.get("since").and_then(|s| s.parse().ok()).unwrap_or(0),
    };
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::releases::downloads::downloads_json(&d2, &project, &ask))
        .await
        .map_err(pool_err)?;
    match v {
        Ok(v) => Ok(Json(v)),
        Err(crate::releases::version::Error::Missing(m)) => Err(missing(m)),
        Err(crate::releases::version::Error::Cannot(e)) => Err(fail(StatusCode::BAD_REQUEST, e)),
    }
}

/// Run an owner command of the release runner on the pool and turn its answer into a reply: a
/// refusal is the status it names with the reason in `error`.
async fn release_cmd<F>(d: Arc<Daemon>, f: F) -> Res
where
    F: FnOnce(&Arc<Daemon>) -> crate::releases::commands::Out + Send + 'static,
{
    let d2 = d.clone();
    let out = d.pool.run(move || f(&d2)).await.map_err(pool_err)?;
    match out {
        Ok(v) => Ok(Json(v)),
        Err(r) => Err((code(r.status), Json(r.body()))),
    }
}

/// `POST /releases/start` `{project, train?, version?, allow_empty?, dry_run?, ci_override?}`.
async fn releases_start(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "start a release build")?;
    let req = crate::releases::commands::StartReq::from_json(&b);
    release_cmd(d, move |d| crate::releases::commands::start(d, &req)).await
}

/// `GET /releases/night`: the mode, the window, tonight's ordered list and last night's
/// outcomes (task 4299); `{mode: "off"}` and empty lists while the scheduler is off.
async fn releases_night(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let night = crate::release_night::card::view(
        &d,
        crate::daemon::now_ms(),
        crate::ci_schedule::local_offset_min(),
    )
    .unwrap_or_else(|| mason_protocol::ReleaseNight {
        mode: "off".into(),
        ..Default::default()
    });
    serde_json::to_value(night)
        .map(Json)
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// `POST /releases/night/request` `{request: "first"|"skip"|"clear", projects: [NAME]}`: what
/// the owner asks of the nightly scheduler for one night (task 4292).
async fn releases_night_request(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "ask something of the release night")?;
    release_cmd(d, move |d| {
        crate::release_night::requests::from_json(
            d,
            &b,
            crate::daemon::now_ms(),
            crate::ci_schedule::local_offset_min(),
        )
    })
    .await
}

/// `POST /releases/setup/start` `{project}`: the open release-setup session of the project, or a
/// new one (task 1692). Only the owner may start a session that files tasks.
async fn release_setup_start(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "start a release setup session")?;
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::release_setup::start(&d2, &project, &who))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, e)| fail(code(c), e))
}

/// `POST /releases/setup/open` `{project}`: the same conversation again, reopening an ended one.
async fn release_setup_open(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "open a release setup session")?;
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::release_setup::open(&d2, &project, &who))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, e)| fail(code(c), e))
}

/// `POST /releases/plans` `{project, train?, tasks, version?, action?, ci_override?}`.
async fn plans_create(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "make a release plan")?;
    release_cmd(d, move |d| crate::releases::plans::create(d, &b)).await
}

/// `GET /releases/plans?project=&train=`.
async fn plans_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").filter(|p| !p.is_empty()).cloned();
    let train = q.get("train").filter(|t| !t.is_empty()).cloned();
    release_cmd(d, move |d| {
        crate::releases::plans::list(d, project.as_deref(), train.as_deref())
    })
    .await
}

async fn plans_show(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    release_cmd(d, move |d| crate::releases::plans::show(d, id)).await
}

async fn plans_add(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "add tasks to a release plan")?;
    release_cmd(d, move |d| crate::releases::plans::change(d, id, &b, true)).await
}

async fn plans_drop(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "drop tasks from a release plan")?;
    release_cmd(d, move |d| crate::releases::plans::change(d, id, &b, false)).await
}

async fn plans_cancel(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    owner_only(&d, &who_of(&headers), "cancel a release plan")?;
    release_cmd(d, move |d| crate::releases::plans::cancel(d, id)).await
}

async fn plans_answer(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "answer a release plan")?;
    release_cmd(d, move |d| crate::releases::plans::answer(d, id, &b)).await
}

/// `POST /releases/clear-failed` `{project, train?}`.
async fn releases_clear_failed(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "clear a failed release build")?;
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let train = b["train"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(String::from);
    release_cmd(d, move |d| {
        crate::releases::commands::clear_failed(d, &project, train.as_deref())
    })
    .await
}

/// `POST /releases/{id}/cancel`, `/retry` and `/watch`; `id` is the record's id or the tag.
async fn releases_cancel(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Res {
    owner_only(&d, &who_of(&headers), "cancel a release build")?;
    release_cmd(d, move |d| crate::releases::commands::cancel(d, &id)).await
}

async fn releases_retry(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Res {
    owner_only(&d, &who_of(&headers), "retry a release build")?;
    // An optional `{ci_override}` body; an empty or unreadable one means none.
    let why = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v["ci_override"].as_str().map(String::from));
    release_cmd(d, move |d| {
        crate::releases::commands::retry(d, &id, why.as_deref())
    })
    .await
}

/// `POST /releases/{id}/notes-edit` `{text}`: the owner's own words for a build's notes.
async fn releases_notes_edit(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "edit release notes")?;
    release_cmd(d, move |d| {
        crate::releases::commands::notes_edit(d, &id, b["text"].as_str().unwrap_or_default())
    })
    .await
}

/// `POST /releases/{id}/notes-regenerate` `{force?}`: the notes written again; an edited body
/// is refused unless `force`.
async fn releases_notes_regenerate(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Res {
    owner_only(&d, &who_of(&headers), "regenerate release notes")?;
    let force = body.is_some_and(|Json(b)| b["force"].as_bool().unwrap_or(false));
    release_cmd(d, move |d| {
        crate::releases::commands::notes_regenerate(d, &id, force)
    })
    .await
}

async fn releases_watch(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Res {
    owner_only(&d, &who_of(&headers), "watch a release build")?;
    release_cmd(d, move |d| crate::releases::commands::watch(d, &id)).await
}

/// `?project=NAME&train=T`: the last refused or failed attempt of a train.
async fn releases_last_attempt(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").cloned().unwrap_or_default();
    let train = q.get("train").filter(|t| !t.is_empty()).cloned();
    release_cmd(d, move |d| {
        crate::releases::commands::last_attempt(d, &project, train.as_deref())
    })
    .await
}

/// The owner's cleanup of superseded drafts (task 1696). The body is `{project, train?,
/// confirm?}`. Without `"confirm": true` it only lists what it would delete; nothing calls it
/// on a timer. The same route is reachable as a protocol `raw` command.
async fn releases_cleanup(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let Some(project) = b["project"].as_str().map(String::from) else {
        return Err(fail(StatusCode::BAD_REQUEST, "project is required"));
    };
    let train = b["train"].as_str().map(String::from);
    let confirm = b["confirm"].as_bool().unwrap_or(false);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "delete superseded drafts")?;
            crate::releases::visibility::cleanup_json_for(&d2, &project, train.as_deref(), confirm)
                .map_err(|e| match e {
                    crate::releases::version::Error::Missing(m) => missing(m),
                    crate::releases::version::Error::Cannot(e) => fail(StatusCode::BAD_REQUEST, e),
                })
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

async fn releases_show(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let w = d.world().map_err(store_err)?;
    crate::releases::show_json(&w, id)
        .map(Json)
        .map_err(missing)
}

/// `?project=NAME`: which secrets of each train exist (names only).
async fn releases_secrets(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").cloned().unwrap_or_default();
    let Some(pid) = d.project_id_by_name(&project) else {
        return Err(fail(
            StatusCode::NOT_FOUND,
            format!("no project {project:?}"),
        ));
    };
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::owneraction::survey(&d2, pid))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(v))
}
