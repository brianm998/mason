// SPDX-License-Identifier: GPL-3.0-or-later

use super::{code, fail, owner_only, pool_err, store_err, who_of, Res};
use crate::daemon::{now_ms, Daemon};
use axum::extract::{Path, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/schedules", get(schedules_list))
        .route("/schedules/run", post(schedule_run))
        .route("/check/explain", post(check_explain))
        .route("/check/run", post(check_run))
        .route("/check/poll", post(check_poll))
        .route("/narrowing/replay", post(narrowing_replay))
        .route("/narrowing/poll", post(narrowing_poll))
        .route("/review", get(review_get).post(review_set))
        .route("/review/run", post(review_run))
        .route("/triage", get(triage_list))
        .route("/triage/{id}/review", post(triage_review))
}

async fn schedules_list(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let (v, runs) = d
        .pool
        .run(move || {
            // The runs first: a run that is over there has its row written already.
            let runs = crate::introspect::manual_runs(&d2);
            (
                crate::introspect::health(&d2)["schedules"].clone(),
                runs,
            )
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({"schedules": v, "manual_runs": runs})))
}

/// The pipeline review: its settings, last run, next run and whether one is running.
async fn review_get(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::review::status(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Change the review's settings (the owner only). Answers as `GET /v1/review`.
async fn review_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "change the pipeline review")?;
            crate::review::set(&d2, &b, &who).map_err(|(c, m)| fail(code(c), m))?;
            Ok::<_, (StatusCode, Json<Value>)>(crate::review::status(&d2))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// Run the pipeline review now (the owner only).
async fn review_run(Shared(d): Shared<Arc<Daemon>>, headers: axum::http::HeaderMap) -> Res {
    let who = who_of(&headers);
    let d2 = d.clone();
    let task = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "run the pipeline review")?;
            crate::review::file(&d2, now_ms()).map_err(|e| fail(StatusCode::CONFLICT, e))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(
        json!({"task": task.0, "said": format!("review task #{} filed", task.0)}),
    ))
}

/// `mason check --explain` (#2203): the suites the test step selects for a worktree's diff, each
/// with its reason. Runs nothing.
async fn check_explain(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let r =
        crate::checkcmd::Request::from_json(&b).map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::checkcmd::resolve(&d2, &r).map(|r| crate::checkcmd::explain_json(&r)))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(v))
}

/// `mason narrowing replay` (#2353): start the replay in the background; `/narrowing/poll` asks
/// for its report.
async fn narrowing_replay(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let days = b["since_s"].as_u64().unwrap_or(7 * 86_400);
    let since = (crate::daemon::now_ms() / 1000).saturating_sub(days);
    let project = b["project"].as_str().map(String::from);
    let id = crate::narrowing::start(&d, since, project);
    Ok(Json(json!({"id": id})))
}

async fn narrowing_poll(Json(b): Json<Value>) -> Res {
    match crate::narrowing::poll(b["id"].as_u64().unwrap_or(0)) {
        Some(v) => Ok(Json(v)),
        None => Err(fail(StatusCode::NOT_FOUND, "no such replay")),
    }
}

/// `mason check` (#2203): start running the selected suites; the run is polled with
/// `/check/poll`.
async fn check_run(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let r =
        crate::checkcmd::Request::from_json(&b).map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    let d2 = d.clone();
    let (id, explain) = d
        .pool
        .run(move || crate::checkcmd::resolve(&d2, &r).map(|r| crate::checkcmd::start(&d2, r)))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"id": id, "explain": explain})))
}

/// A `mason check` run's lines from `since` on, its verdicts so far and whether it is over.
async fn check_poll(Json(b): Json<Value>) -> Res {
    let id = b["id"].as_u64().unwrap_or(0);
    let since = b["since"].as_u64().unwrap_or(0) as usize;
    let job = crate::checkcmd::job(id).ok_or_else(|| {
        fail(
            StatusCode::NOT_FOUND,
            format!("no mason check run {id} in this daemon (it restarted, or the run is old)"),
        )
    })?;
    Ok(Json(job.poll(since)))
}

/// Run a recurring job now: `introspect`, `review` or `<project>/<schedule>`. A job that takes
/// time is only started here: the answer carries `started_at`, and `GET /schedules` lists how it
/// ended under `manual_runs`.
async fn schedule_run(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let name = b["name"].as_str().unwrap_or_default().to_string();
    let force = b["force"].as_bool().unwrap_or(false);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "run a recurring job")?;
            let started = crate::introspect::start_now(&d2, &name, force)
                .map_err(|e| fail(StatusCode::CONFLICT, e))?;
            Ok::<_, (StatusCode, Json<Value>)>(match started {
                crate::introspect::Started::Done(said) => json!({"said": said}),
                crate::introspect::Started::Running { started_at, log } => {
                    let log = log.map(|p| p.display().to_string());
                    // An older CLI prints `said` and nothing else.
                    let said = format!(
                        "started {name}; it runs in the daemon: `mason schedule list` shows how it goes{}",
                        log.as_ref().map_or(String::new(), |p| format!("; log {p}"))
                    );
                    json!({"said": said, "name": name, "started_at": started_at, "log": log})
                }
            })
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

async fn triage_list(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || d2.store.triage().unwrap_or_default())
        .await
        .map_err(pool_err)?;
    let v: Vec<Value> = rows
        .iter()
        .map(|t| {
            json!({"id": t.id, "task": t.task, "question": t.question, "action": t.action,
                        "answer": t.answer, "evidence": t.evidence, "status": t.status,
                        "verdict": t.verdict, "at": t.at})
        })
        .collect();
    Ok(Json(json!({"triage": v})))
}

async fn triage_review(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let agree = b["agree"].as_bool().unwrap_or(false);
    let d2 = d.clone();
    d.pool
        .run(move || {
            owner_only(&d2, &who, "review a triage answer")?;
            match d2.store.review_triage(id, agree).map_err(store_err)? {
                true => Ok(()),
                false => Err(fail(
                    StatusCode::CONFLICT,
                    format!("sample {id} is not waiting for review"),
                )),
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(
        json!({"reviewed": id, "verdict": if agree { "agree" } else { "disagree" }}),
    ))
}
