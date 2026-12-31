// SPDX-License-Identifier: GPL-3.0-or-later

use super::projects::project_of;
use super::tasks::forget_red_runs;
use super::{acting, code, fail, noted_by, owner_only, pool_err, store_err, who_of, Res};
use crate::daemon::{now_ms, Daemon};
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::{State, TaskId};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/batches/{id}/land-now", post(land_now_batch))
        .route(
            "/projects/{name}/landing/close-window",
            post(landing_close_window),
        )
        .route(
            "/projects/{name}/landing/lift-post-land",
            post(landing_lift_post_land),
        )
        .route("/batches/{id}/abandon", post(abandon_batch))
        .route("/landing", get(landing_status))
        .route("/push", post(push_start))
        .route("/push/target", post(push_target))
        .route("/push/{id}", get(push_status))
        .route("/debts", get(debts_list))
        .route("/debts/{id}/waive", post(debt_waive))
        .route("/batches", get(batch_history))
        .route("/batches/{id}", get(batch_detail))
        .route("/debts/{id}/run", post(debt_run))
        .route("/quarantine", get(quarantine_list).post(quarantine_add))
        .route("/quarantine/remove", post(quarantine_remove))
        .route("/quarantine/rerun", post(quarantine_rerun))
}

/// `POST /push` (#4316): check a worktree's commits and push them to the base. Only the owner's
/// own process may: a step's agent never pushes.
async fn push_start(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(who): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    crate::principal::require_local(&who, "push to the base")
        .map_err(|crate::principal::Refusal(c, m)| fail(c, m))?;
    let req = crate::push::Request {
        cwd: b["cwd"].as_str().unwrap_or_default().into(),
        head: b["head"].as_str().unwrap_or_default().to_string(),
        override_reason: b["override"].as_str().map(str::to_string),
        who: who_of(&headers),
    };
    let id = d
        .clone()
        .pool
        .run(move || {
            let pid = crate::push::project_for(&d, b["project"].as_str(), &req.cwd)
                .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
            if req.head.is_empty() || req.head.starts_with('-') {
                return Err(fail(StatusCode::BAD_REQUEST, "give the commit to push"));
            }
            crate::push::start(&d, pid, req).map_err(|e| fail(StatusCode::SERVICE_UNAVAILABLE, e))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"id": id})))
}

async fn push_status(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let Some((lines, report)) = d.pushes.status(id) else {
        return Err(fail(
            StatusCode::NOT_FOUND,
            "no such push: the daemon restarted, so it did not finish",
        ));
    };
    Ok(Json(
        json!({"lines": lines, "report": report.map(|r| r.json())}),
    ))
}

/// The project a `mason push --install-hook` in `cwd` is for.
async fn push_target(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let v = d
        .clone()
        .pool
        .run(move || {
            let cwd = std::path::PathBuf::from(b["cwd"].as_str().unwrap_or_default());
            let pid = crate::push::project_for(&d, b["project"].as_str(), &cwd)
                .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
            let p = d
                .project(pid)
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, "no such project"))?;
            Ok::<_, (StatusCode, Json<Value>)>(
                json!({"project": p.id, "path": p.path, "base": p.base}),
            )
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

pub(super) fn debt_json(d: &Daemon, x: &mason_store::DebtRow) -> Value {
    let landed = !x.landed.is_empty();
    let (state, state_why) = crate::views::debt_state_at(
        x,
        crate::suites::debt_running(d, x.id),
        landed,
        d.debt_pay_queue.position(x.id),
    );
    json!({
        "state": state, "state_why": state_why,
        "id": x.id, "task": x.task, "project": x.project, "scope": x.scope,
        "reason": x.reason, "owner": x.owner, "deferred": x.deferred,
        "status": x.status, "at": x.at, "how": x.how, "landed": x.landed,
        "owed": x.owed, "head": x.head,
        "repay_task": crate::repay::open_task_for(d, x.id),
    })
}

/// Batches, freezes, queue idle time and what is waiting, per project.
async fn landing_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let world = d2.world().ok();
            let projects: Vec<Value> = d2
                .projects()
                .iter()
                .map(|(pid, p)| {
                    let known = world
                        .as_ref()
                        .map(|w| crate::known_red_view::develop_known(&d2, w, *pid))
                        .unwrap_or_default();
                    json!({
                        "develop_red": known.red.map(|r| r.json()),
                        "develop_flaky": known.flaky.as_ref().map(crate::known_red_view::flaky_json),
                        "develop_confirming": known.confirming.map(|c| c.json()),
                        "goes_on": world
                            .as_ref()
                            .and_then(|w| crate::redlane::goes_on(&d2, w, *pid, crate::daemon::now_ms())),
                        "project": p.id,
                        "config": match crate::landing::load_config(&d2, *pid) {
                            Ok(c) => json!({
                                "mode": c.mode.name(),
                                "window_s": c.window.as_secs(),
                                "max_size": c.max_size,
                                "parallel": c.parallel,
                                "speculate": c.speculate,
                                "ignored": c.ignored,
                            }),
                            Err(e) => json!({"error": e}),
                        },
                        "batch_tests": match crate::landing::load_config(&d2, *pid)
                            .ok()
                            .map(|c| c.narrows())
                        {
                            Some(true) => json!("narrowed to the batch's tests by changed files and measured coverage; the scheduled full test is the backstop"),
                            _ => json!("whole suite"),
                        },
                        "queued": d2.landing().queued(*pid).iter().map(|t| t.0).collect::<Vec<_>>(),
                        "in_base_marked": d2.landing().in_base_marked(*pid),
                        "pause": crate::attention::paused(&d2, &p.id, crate::attention::What::Landing)
                            .map(|x| json!({
                                "by": x.owner,
                                "until_ms": x.expires_at,
                                "text": format!(
                                    "landing is {} until {}",
                                    crate::attention::pause_words(&x),
                                    crate::update::clock_at(x.expires_at)
                                ),
                            })),
                        "running_batches": d2.landing().running_batches(*pid),
                        "queue_idle_ms": d2.landing().idle_ms(*pid),
                        "collecting_for": d2.landing().collecting(*pid),
                        "update_hold": d2.landing().holds_batch_work(*pid),
                        "express": crate::testing_pause::express_text(&d2, *pid),
                        "combined": crate::landing::combine_note(&d2, *pid),
                        "unproven": crate::landing::load_config(&d2, *pid)
                            .ok()
                            .and_then(|c| crate::landing::unproven_note(&d2, *pid, &c)),
                    })
                })
                .collect();
            // What each live batch's suites are doing, as the monitor's header says it, and what
            // looks wrong with it, as its badge says (a count past the whole suite, #2258).
            type Shown = (
                Vec<String>,
                String,
                Vec<Value>,
                Value,
                Option<mason_protocol::BatchCurrentStep>,
                (u32, u32, u32),
                String,
                Value,
            );
            let mut suites: std::collections::HashMap<u64, Shown> = d2
                .world()
                .map(|w| {
                    crate::views::Ctx::new(&d2, &w)
                        .landing("")
                        .batches
                        .iter()
                        .map(|b| {
                            let lines = b.suites.iter().map(crate::batch_progress::line);
                            let warning = if b.severity == "ok" {
                                String::new()
                            } else {
                                b.severity_reason.clone()
                            };
                            let links = b
                                .github_links
                                .iter()
                                .map(|l| json!({"label": l.label, "url": l.url, "kind": l.kind}))
                                .collect();
                            let ci = b
                                .ci
                                .as_ref()
                                .and_then(|c| serde_json::to_value(c).ok())
                                .unwrap_or(Value::Null);
                            (
                                b.id,
                                (
                                    lines.collect(),
                                    warning,
                                    links,
                                    ci,
                                    b.current_step.clone(),
                                    (b.verify_round, b.round_limit, b.split_round),
                                    b.stuck_step.clone(),
                                    // #3010: when the batch lands if green, and what a red
                                    // round adds.
                                    json!({
                                        "eta_green_ms": (b.eta_green_ms > 0).then_some(b.eta_green_ms),
                                        "eta_red_round_ms": (b.eta_red_round_ms > 0).then_some(b.eta_red_round_ms),
                                        "eta_text": b.eta_text,
                                        // #2826: how the batch was chosen.
                                        "plan_note": b.plan_note,
                                        "held_out": b.held_out,
                                    }),
                                ),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let batches: Vec<Value> = d2
                .store
                .batches(None, 50)
                .unwrap_or_default()
                .iter()
                .map(|b| {
                    let (lines, warning, links, ci, shown_step, rounds, stuck_step, eta) =
                        suites.remove(&b.id).unwrap_or_default();
                    // The repair's live line or result, and the round's rungs (s2959).
                    let (fix_line, rung_line, fix_results, rungs_json) = {
                        let data = &d2.cfg.data_dir;
                        let fixes = crate::fixvisible::results(data, b.id);
                        let live = if b.finished_at.is_some() {
                            None
                        } else {
                            let now = now_ms();
                            crate::fixvisible::live(data, &format!("b{}", b.id), now).or_else(
                                || crate::fixvisible::live(data, &format!("p{}", b.project), now),
                            )
                        };
                        let splits: Vec<(u32, Vec<u64>)> = d2
                            .store
                            .batch_splits(b.id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|r| (r.round as u32, r.tasks))
                            .collect();
                        let rungs = crate::fixvisible::rungs(
                            b.id,
                            &crate::batch_suite::read(&d2.store, b.id),
                            &fixes,
                            &splits,
                        );
                        (
                            crate::fixvisible::fix_line(live.as_ref(), &fixes),
                            crate::fixvisible::rung_line(&rungs, &fixes),
                            serde_json::to_value(&fixes).unwrap_or(Value::Null),
                            serde_json::to_value(&rungs).unwrap_or(Value::Null),
                        )
                    };
                    // Land now pressed on a member of a live batch (#2536): shown from the click
                    // until the batch lands or gives the task back.
                    let land_now_at = if b.finished_at.is_none() {
                        b.tasks
                            .split(|c: char| !c.is_ascii_digit())
                            .filter_map(|t| t.parse::<u64>().ok())
                            .filter_map(|t| {
                                d2.store
                                    .landing_flag_at(t, crate::suites::LAND_NOW_RUNNING)
                                    .ok()
                                    .flatten()
                            })
                            .min()
                    } else {
                        None
                    };
                    let mut red_tests = crate::batch_red_tests::read(&d2.store, b.id);
                    crate::known_red_view::annotate(
                        &d2,
                        &b.project,
                        b.id,
                        b.finished_at.is_none(),
                        &mut red_tests,
                    );
                    let splits = if red_tests.is_empty() {
                        vec![]
                    } else {
                        crate::views::split_tree(&d2.store.batch_splits(b.id).unwrap_or_default())
                    };
                    // The canonical landing step the batch is in, and every step it plans or
                    // has entered (#2657).
                    let entries = crate::landing::step_entries(
                        &d2.store.batch_steps(b.id).unwrap_or_default(),
                    );
                    let (cur, steps) = crate::views::step_report(&entries);
                    let step_line = mason_core::landing_step::line(&entries);
                    // The view's step carries landing's progress and detail (#2658).
                    let cur = shown_step.or(cur);
                    let step = cur.map(|c| json!({
                        "id": c.id, "name": c.name, "index": c.index, "total": c.total,
                        "round": c.round, "entered_ms": c.entered_ms,
                        "waiting": c.waiting, "detail": c.detail, "typical_ms": c.typical_ms,
                        "progress": c.progress.map(|p| json!({
                            "done": p.done, "total": p.total, "unit": p.unit,
                            "approximate": p.approximate,
                        })),
                    }));
                    let ended = entries
                        .iter()
                        .find(|e| e.step == mason_core::landing_step::StepId::Ended)
                        .map(|e| e.outcome.clone());
                    let steps: Vec<Value> = steps
                        .iter()
                        .map(|x| json!({
                            "id": x.id, "name": x.name, "state": x.state, "round": x.round,
                            "entered_ms": x.entered_ms, "left_ms": x.left_ms, "outcome": x.outcome,
                        }))
                        .collect();
                    json!({
                        "land_now_at": land_now_at,
                        // Every live GitHub piece of the batch, each with a link (#2663).
                        "github_links": links,
                        "ci": ci,
                        "stuck_step": stuck_step,
                        "step": step, "step_line": step_line, "steps": steps, "ended": ended,
                        "eta_green_ms": eta["eta_green_ms"], "eta_red_round_ms": eta["eta_red_round_ms"],
                        "eta_text": eta["eta_text"],
                        "plan_note": eta["plan_note"], "held_out": eta["held_out"],
                        "verify_round": rounds.0, "round_limit": rounds.1, "split_round": rounds.2,
                        "id": b.id, "project": b.project, "phase": b.phase, "tasks": b.tasks,
                        "landed": b.landed, "parked": b.parked, "note": b.note, "head": b.head,
                        "at": b.at, "finished_at": b.finished_at,
                        "suites": lines,
                        "red_tests": red_tests,
                        "suite_runs": crate::batch_suite::read(&d2.store, b.id),
                        "fix_line": fix_line, "rung_line": rung_line,
                        "fix_results": fix_results, "rungs": rungs_json,
                        "splits": splits,
                        "warning": warning,
                        // What a promoting batch is doing about a moving base (#2183).
                        "promote": crate::batch_progress::promote_of(b.id)
                            .filter(|_| b.finished_at.is_none() && b.phase == "promoting")
                            .map(|p| p.words()),
                    })
                })
                .collect();
            let freezes: Vec<Value> = d2
                .store
                .freezes()
                .unwrap_or_default()
                .iter()
                .map(|f| json!({"project": f.project, "reason": f.reason, "fix_task": f.fix_task, "since": f.since, "source": f.source}))
                .collect();
            // #3010: per project, when each planned group lands and how far off the recent
            // first estimates were.
            let now = now_ms();
            let projects: Vec<Value> = projects
                .into_iter()
                .map(|mut p| {
                    let name = p["project"].as_str().unwrap_or_default().to_string();
                    let running: Vec<u64> = batches
                        .iter()
                        .filter(|b| b["project"] == name.as_str() && b["finished_at"].is_null())
                        .filter_map(|b| b["eta_green_ms"].as_u64())
                        .collect();
                    let pid = d2.project_id_by_name(&name);
                    let groups = pid.map(|pid| crate::landing::planned_groups(&d2, pid));
                    let lands = crate::landing_eta::queue_texts(
                        &d2,
                        &name,
                        &pid.map_or_else(Vec::new, |pid| {
                            crate::landing::group_kinds(&d2, pid, groups.as_deref().unwrap_or(&[]))
                        }),
                        &running,
                        now,
                    );
                    p["queue_eta"] = json!(groups
                        .unwrap_or_default()
                        .iter()
                        .zip(lands)
                        .map(|(g, t)| json!({"tasks": g.tasks, "lands_text": t}))
                        .collect::<Vec<_>>());
                    // #2826: the conflict graph, and a line per waiting task that has a conflict.
                    if let Some(pid) = pid {
                        let cfg = crate::landing::load_config(&d2, pid).ok();
                        let g = crate::landing::conflict_graph(&d2, pid, cfg.as_ref(), true);
                        p["conflicts"] = json!(g
                            .edges
                            .iter()
                            .map(|e| json!({
                                "task": e.task,
                                "other": e.other.map_or(json!("base"), |o| json!(o)),
                                "files": e.files, "kind": e.kind, "evidence": e.evidence,
                            }))
                            .collect::<Vec<_>>());
                        p["conflict_lines"] = json!(d2
                            .landing()
                            .queued(pid)
                            .iter()
                            .filter_map(|t| {
                                let l = g.line(t.0);
                                (!l.is_empty()).then(|| json!({"task": t.0, "line": l}))
                            })
                            .collect::<Vec<_>>());
                    }
                    p["eta_accuracy"] =
                        json!(crate::landing_eta::accuracy_text(&d2, &name).unwrap_or_default());
                    p
                })
                .collect();
            let drain = crate::update::drain_page_line(&d2).map(|l| l.0);
            json!({"projects": projects, "batches": batches, "freezes": freezes, "drain": drain,
                   "runs": crate::place::landing_runs()})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

async fn debts_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let open = q.get("open").is_some_and(|v| v != "0");
    let project = q.get("project").cloned().unwrap_or_default();
    // The typed list (#1568): unresolved debts only, as the protocol's `DebtList`.
    if q.get("unresolved").is_some_and(|v| v != "0") {
        let d2 = d.clone();
        let v = d
            .view_pool
            .run(move || {
                let w = d2.world().map_err(store_err)?;
                let l = crate::views::Ctx::new(&d2, &w).debt_list(&project);
                serde_json::to_value(&l)
                    .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
            })
            .await
            .map_err(pool_err)??;
        return Ok(Json(v));
    }
    let d2 = d.clone();
    let budget = d
        .pool
        .run(move || crate::repay::budget_line(&d2))
        .await
        .map_err(pool_err)?;
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || {
            let rows = d2.store.debts(None, open)?;
            Ok::<_, mason_store::StoreError>(
                rows.iter()
                    .filter(|x| project.is_empty() || x.project == project)
                    .map(|x| {
                        let mut v = debt_json(&d2, x);
                        v["no_effect"] = json!(crate::suites::skip_has_no_effect(&d2, x));
                        v
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    Ok(Json(json!({"debts": rows, "budget": budget})))
}

/// Write a debt off (#1568). Owner only, and a reason is required: it is recorded with who and
/// when, shown in the debt's history, and the debt is never listed as owed again.
async fn debt_waive(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let who = who_of(&headers);
    let reason = body
        .as_ref()
        .and_then(|b| b["reason"].as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    let d2 = d.clone();
    d.pool
        .run(move || {
            owner_only(&d2, &who, "waive a debt")?;
            if reason.is_empty() {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    "a waiver needs a reason: say why the skipped check is not owed",
                ));
            }
            let row = d2
                .store
                .debts(None, false)
                .map_err(store_err)?
                .into_iter()
                .find(|x| x.id == id)
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no debt #{id}")))?;
            if row.status != "open" {
                return Err(fail(
                    StatusCode::CONFLICT,
                    format!("debt #{id} is already {}", row.status),
                ));
            }
            d2.store
                .waive_debt(id, now_ms(), &who, &reason)
                .map_err(store_err)?;
            // It is no longer owed: what waited on it is looked at again.
            d2.poke();
            Ok(Json(json!({"waived": true, "debt": id, "by": who})))
        })
        .await
        .map_err(pool_err)?
}

/// A page of a project's batches, newest first, finished ones too (#1568).
async fn batch_history(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").cloned().unwrap_or_default();
    let num = |k: &str| q.get(k).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let (before, limit) = (num("before"), num("limit") as u32);
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let h = crate::views::Ctx::new(&d2, &w).batch_history(&project, before, limit);
            serde_json::to_value(&h)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// Everything the daemon knows about one batch (#1568).
async fn batch_detail(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let b = crate::views::Ctx::new(&d2, &w).batch_detail(id);
            if !b.found {
                return Err(fail(StatusCode::NOT_FOUND, format!("no batch #{id}")));
            }
            serde_json::to_value(&b)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// Pay a debt by filing a repay task (#3119) and answer at once with its id: the task travels the
/// pipeline like any task, starting at its test step, and its run pays the debt. One repay task is
/// open per debt: a second request names it.
async fn debt_run(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || debt_run_answer(&d2, id))
        .await
        .map_err(pool_err)?;
    Ok(Json(r))
}

/// The route's answer for one request (see [`debt_run`]).
pub(crate) fn debt_run_answer(d: &Arc<Daemon>, id: u64) -> Value {
    crate::repay::request(d, id, "debt run")
}

async fn quarantine_list(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let (rows, ledger, flaky, owed) = d
        .pool
        .run(move || {
            let now = now_ms();
            let owed: std::collections::BTreeMap<(String, String), u64> = d2
                .world()
                .map(|w| {
                    d2.store
                        .ledger()
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|r| {
                            crate::attention::owed_landed_at(&w, r)
                                .map(|at| ((r.suite.clone(), r.test.clone()), at))
                        })
                        .collect()
                })
                .unwrap_or_default();
            (
                d2.store.quarantined(now).unwrap_or_default(),
                d2.store.ledger().unwrap_or_default(),
                d2.store
                    .flaky_since(now.saturating_sub(7 * 86_400_000))
                    .unwrap_or_default(),
                owed,
            )
        })
        .await
        .map_err(pool_err)?;
    let candidates =
        mason_testing::gates::quarantine_candidates(&flaky, now_ms(), 7 * 86_400_000, 3);
    Ok(Json(json!({
        "quarantined": rows.iter().map(|(s, t, o, e, r)| json!({"suite": s, "test": t, "owner": o, "expires_at": e, "reason": r, "probation": crate::autoquarantine::probation_of(r), "probation_passes": crate::autoquarantine::PROBATION_PASSES})).collect::<Vec<_>>(),
        "ledger": ledger.iter().filter(|r| r.source != "owner").map(|r| json!({
            "suite": r.suite, "test": r.test, "source": r.source, "fix_task": r.fix_task,
            "first_base": r.first_base, "since": r.at, "last_seen_ms": r.last_seen_ms, "note": r.note,
            "fix_landed": owed.contains_key(&(r.suite.clone(), r.test.clone())),
            "fix_landed_at": owed.get(&(r.suite.clone(), r.test.clone())),
        })).collect::<Vec<_>>(),
        "candidates": candidates.iter().map(|(s, t)| json!({"suite": s, "test": t})).collect::<Vec<_>>(),
    })))
}

/// Quarantine a test: always with an owner and an expiry.
async fn quarantine_add(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let now = now_ms();
    let q = mason_testing::gates::Quarantine {
        suite: b["suite"].as_str().unwrap_or_default().to_string(),
        test: b["test"].as_str().unwrap_or_default().to_string(),
        owner: noted_by(&headers, b["owner"].as_str()),
        expires_at_ms: now + b["days"].as_u64().unwrap_or(0) * 86_400_000,
        reason: b["reason"].as_str().unwrap_or_default().to_string(),
    };
    if q.suite.is_empty() || q.test.is_empty() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "name the `suite` and the `test`",
        ));
    }
    mason_testing::gates::check_quarantine(&q, now, 90)
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    let d2 = d.clone();
    d.pool
        .run(move || {
            d2.store
                .put_quarantine(&q.suite, &q.test, &q.owner, q.expires_at_ms, &q.reason, now)
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    Ok(Json(json!({"ok": true})))
}

/// Start the ledger re-runs a project's landed fixes still owe, now (owner only, #2978).
async fn quarantine_rerun(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = acting(&headers, b["as"].as_str());
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    let started = d
        .pool
        .run(move || {
            crate::attention::rerun_owed(&d2, &who, &project).map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"started": started})))
}

async fn quarantine_remove(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let (s, t) = (
        b["suite"].as_str().unwrap_or_default().to_string(),
        b["test"].as_str().unwrap_or_default().to_string(),
    );
    let d2 = d.clone();
    let n = d
        .pool
        .run(move || d2.store.remove_quarantine(&s, &t))
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    Ok(Json(json!({"removed": n})))
}

/// `POST /batches/{id}/abandon`: the owner stops a running landing batch and its tasks queue
/// again, with no strike, failure, debt or send-back. The batch's runs are stopped, its resume
/// record is marked so a restart does not reopen it, and its integration slot is given back when
/// its thread ends. 404 for an unknown or finished batch, 409 for one that is promoting (it may
/// already be pushing and cannot be stopped safely), 400 without a reason.
async fn abandon_batch(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let who = acting(&headers, body.as_ref().and_then(|b| b["as"].as_str()));
    owner_only(&d, &who, "abandon a landing batch")?;
    let reason = body
        .as_ref()
        .and_then(|b| b["reason"].as_str())
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if reason.is_empty() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "a reason is required to abandon a batch",
        ));
    }
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let row = d2
                .store
                .batch(id)
                .map_err(store_err)?
                .filter(|b| b.finished_at.is_none())
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no running batch #{id}")))?;
            let refuse = |phase: &str| {
                fail(
                    StatusCode::CONFLICT,
                    format!("batch #{id} is {phase}: it cannot be stopped safely; wait for it to end"),
                )
            };
            if row.phase == "promoting" {
                return Err(refuse(&row.phase));
            }
            let pid = d2.project_id_by_name(&row.project);
            // The mark first, then the phase again: a batch that entered promoting meanwhile
            // checks the mark before it pushes, and one past that point is refused here.
            let running = pid.is_some_and(|p| d2.landing.abandon_running(p, id, &reason));
            let again = d2
                .store
                .batch(id)
                .map_err(store_err)?
                .filter(|b| b.finished_at.is_none())
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no running batch #{id}")))?;
            if again.phase == "promoting" {
                if let (true, Some(p)) = (running, pid) {
                    d2.landing.unabandon_running(p, id);
                }
                return Err(refuse(&again.phase));
            }
            let note = format!("abandoned by the owner: {reason}");
            // A restart must not reopen it, whatever happens before its thread ends.
            crate::reopen::mark_not_to_reopen(
                &d2.store,
                id,
                &row.project,
                "abandoned by the owner",
            );
            let tasks: Vec<u64> = row
                .tasks
                .split(',')
                .filter_map(|x| x.trim().parse().ok())
                .collect();
            for t in &tasks {
                // The Land now marks go (a force mark stays: it is the owner's own);
                // nothing else is recorded against the task.
                if matches!(
                    d2.store.landing_flag(*t).ok().flatten().as_deref(),
                    Some(crate::suites::LAND_NOW_RUNNING | "now")
                ) {
                    let _ = d2.store.clear_landing_flag(*t);
                }
            }
            if !running {
                // Nothing runs it (an offered batch of a dead daemon, or a row left behind):
                // end the row here, and its tasks wait in the queue as they were.
                if let Some(p) = pid {
                    d2.landing.remove_offer(p, id);
                }
                let _ = d2.store.abandon_batch(id, &note, now_ms());
                let _ = d2.store.set_progress_message(
                    &tasks,
                    &format!("waiting to land again (batch #{id} abandoned by the owner)"),
                );
            }
            d2.stop_hosts(&format!("b{id}-"));
            d2.landing.wake();
            d2.poke();
            Ok::<_, (StatusCode, Json<Value>)>(json!({
                "applied": true,
                "batch": id,
                "phase": row.phase,
                "running": running,
                "tasks": tasks,
                "note": if row.phase == "fixing" && running {
                    format!(
                        "batch #{id} abandoned ({reason}): its repair session is being stopped and its tasks go back in the landing queue; the next batch forms on the current base"
                    )
                } else {
                    format!(
                        "batch #{id} abandoned ({reason}): its runs are stopped and its tasks go back in the landing queue; the next batch forms on the current base"
                    )
                },
            }))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// `POST /projects/{name}/landing/close-window`: stop waiting for the batch window. The next
/// planned group forms at once, with the members it would have had, and lands the normal way:
/// suites, split on red, no override, no debt. 409 when no planned group waits on the window.
async fn landing_close_window(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<Value>>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = acting(&headers, body.as_ref().and_then(|b| b["as"].as_str()));
    let d2 = d.clone();
    let tasks = d
        .pool
        .run(move || {
            crate::landing::close_window(&d2, pid, &who)
                .map_err(|why| fail(StatusCode::CONFLICT, why))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"applied": true, "tasks": tasks})))
}

/// `POST /projects/{name}/landing/lift-post-land` `{reason}`: the owner ends the project's
/// post-land hold, in memory and in the store (#3388). A reason is required. 409 when the
/// project has no hold.
async fn landing_lift_post_land(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<Value>>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = acting(&headers, body.as_ref().and_then(|b| b["as"].as_str()));
    let reason = body
        .as_ref()
        .and_then(|b| b["reason"].as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if reason.is_empty() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "lifting a post-land hold needs a reason",
        ));
    }
    let d2 = d.clone();
    let was = d
        .pool
        .run(move || {
            let was = d2.landing.lift_post_land_hold_stored(&d2, pid);
            if was {
                tracing::info!(project = pid.0, "post-land hold lifted by {who}: {reason}");
            }
            Ok::<bool, (StatusCode, Json<Value>)>(was)
        })
        .await
        .map_err(pool_err)??;
    if !was {
        return Err(fail(
            StatusCode::CONFLICT,
            "the project has no post-land hold",
        ));
    }
    Ok(Json(json!({"applied": true})))
}

/// What Land now on a whole batch did.
pub struct BatchMark {
    /// The tasks flagged.
    pub tasks: Vec<u64>,
    /// One debt per flagged member, when it stopped a search for the cause (#3577).
    pub debts: Vec<u64>,
    /// What happens now, for the reply.
    pub note: String,
}

/// Flag every member of the running batch `id` for Land now. The whole-batch form: the batch
/// skips its remaining suites for all of them (the form for one member takes that member out
/// instead). A batch searching for the cause of a red stops and lands, and each member gets a
/// debt for the landing tier.
pub fn land_now_whole_batch(
    d: &Arc<Daemon>,
    id: u64,
    who: &str,
    reason: &str,
) -> Result<BatchMark, (StatusCode, Json<Value>)> {
    let row = d
        .store
        .batches(None, 100_000)
        .map_err(store_err)?
        .into_iter()
        .find(|b| b.id == id && b.finished_at.is_none())
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no running batch #{id}")))?;
    let tasks: Vec<u64> = row
        .tasks
        .split(',')
        .filter_map(|x| x.trim().parse().ok())
        .collect();
    let w = d.world().map_err(store_err)?;
    // Read before the flags: the batch acts on them at once.
    let hunt = d
        .project_id_by_name(&row.project)
        .and_then(|p| d.landing.red_hunt(p, id));
    let stops = hunt.filter(|h| h.held.is_none());
    let mut flagged = vec![];
    let mut debts = vec![];
    for t in tasks {
        let Some(task) = w.tasks.get(&TaskId(t)) else {
            continue;
        };
        if task.state != State::Landing || crate::landing_hold::of(d, task.id).is_some() {
            continue;
        }
        if stops.is_some() {
            let open = d.store.debts(Some(t), true).map_err(store_err)?;
            let debt = match open
                .iter()
                .find(|x| x.scope == crate::landing::BATCH_MARK_SCOPE)
            {
                Some(x) => x.id,
                None => d
                    .store
                    .add_debt(
                        t,
                        &row.project,
                        crate::landing::BATCH_MARK_SCOPE,
                        &format!(
                            "{}{id}, red: {} {reason}",
                            crate::landing::BATCH_MARK_REASON,
                            row.note
                        ),
                        who,
                        false,
                        now_ms(),
                    )
                    .map_err(store_err)?,
            };
            debts.push(debt);
        }
        // Queued members too: their batch of one skips the suites (#2819).
        let flag = crate::suites::LAND_NOW_RUNNING;
        forget_red_runs(d, TaskId(t));
        d.store
            .set_landing_flag(t, flag, who, now_ms(), None, None)
            .map_err(store_err)?;
        flagged.push(t);
    }
    d.landing.wake();
    d.poke();
    let n = flagged.len();
    let note = match hunt {
        Some(h) => match h.held {
            None => format!(
                "marked the whole batch ({n} tasks); stopped finding the cause; landing on the round-{} tree; the red and unfinished suites run after the merge, as debts",
                h.round
            ),
            Some(what) => format!(
                "marked the whole batch ({n} tasks); Land now does not pass {what}: the search for the cause goes on"
            ),
        },
        None => format!(
            "marked the whole batch ({n} tasks); it stops its remaining testing and lands; the stopped suites run after the merge, as debts"
        ),
    };
    Ok(BatchMark {
        tasks: flagged,
        debts,
        note,
    })
}

/// Land now for a whole batch: flags every member of the running batch.
async fn land_now_batch(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let who = acting(&headers, body.as_ref().and_then(|b| b["as"].as_str()));
    let reason = body
        .as_ref()
        .and_then(|b| b["reason"].as_str())
        .unwrap_or_default()
        .to_string();
    let d2 = d.clone();
    let mark = d
        .pool
        .run(move || land_now_whole_batch(&d2, id, &who, &reason))
        .await
        .map_err(pool_err)??;
    if mark.tasks.is_empty() {
        return Err(fail(
            StatusCode::CONFLICT,
            format!("batch #{id} has no task waiting to land"),
        ));
    }
    Ok(Json(
        json!({"applied": true, "tasks": mark.tasks, "debts": mark.debts, "note": mark.note}),
    ))
}
