// SPDX-License-Identifier: GPL-3.0-or-later

use super::{fail, owner_only, pool_err, store_err, who_of, Res};
use crate::daemon::{now_ms, Daemon};
use axum::extract::{Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::{Route, State};
use mason_store::state_name;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/status", get(status))
        .route("/agents", get(agents))
        .route("/cpu", get(cpu_usage))
        .route("/cpu/history", get(cpu_history))
        .route("/disk/history", get(disk_history))
        .route("/disk/worktrees", get(disk_worktrees))
        .route("/disk/clean", post(disk_clean))
        .route("/views/home", get(home_view))
        .route("/views/task_graph", get(task_graph_view))
        .route("/views/landed", get(landed_view))
        .route("/views/projects", get(projects_view))
        .route("/views/timeline", get(timeline_view))
        .route("/health", get(health))
        .route("/digest", get(digest))
        .route("/report", get(report))
        .route("/health/pipeline", get(health_report))
        .route("/health/check", post(health_check))
        .route("/health/history", get(health_history))
        .route("/metrics", get(metrics))
}

async fn status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    // The view pool: `mason status` is how you find out the main pool is stuck.
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let mut counts = serde_json::Map::new();
            for s in State::ALL {
                counts.insert(
                    state_name(s).into(),
                    json!(w.tasks.values().filter(|t| t.state == s).count()),
                );
            }
            let (stalls, worst) = d2.stall_stats();
            // What each agent is doing, and what is out on GitHub: the home page's own view.
            let home = crate::views::Ctx::new(&d2, &w).home("");
            let agent: HashMap<u64, &mason_protocol::ActiveModel> =
                home.active.iter().map(|a| (a.task, a)).collect();
            let hosts = mason_step_host::registry::Registry::new(d2.cfg.hosts_dir())
                .scan()
                .unwrap_or_default();
            let running = hosts
                .iter()
                .filter(|h| h.state == mason_step_host::registry::HostState::Running)
                .count();
            Ok::<_, (StatusCode, Json<Value>)>(json!({
                "pid": std::process::id(),
                "uptime_s": d2.started.elapsed().as_secs(),
                // False while admission still waits for the first definitions pass.
                "admitting": d2.ready_to_admit(),
                "seq": d2.store.last_seq().unwrap_or(0),
                // Events the start-up reduced to rebuild the world: the tail after a world
                // snapshot, or the whole log when there was none to use.
                "replayed_events": d2.store.replayed_events(),
                "git_spawns": mason_landing::git::spawns_per_minute()
                    .into_iter()
                    .take(8)
                    .map(|(at, n)| json!({"at": at, "per_minute": n}))
                    .collect::<Vec<_>>(),
                "http_calls": mason_adapter_api::http::calls_per_minute()
                    .into_iter()
                    .take(8)
                    .map(|(at, n)| json!({"at": at, "per_minute": n}))
                    .collect::<Vec<_>>(),
                "tasks": counts,
                "jobs": d2.job_count(),
                "max_concurrent": d2.cfg.max_concurrent,
                "active": w.tasks.values().filter(|t| t.state.is_step()).filter_map(|t| {
                    crate::launchview::task_use(&d2, &w, t).map(|m| {
                        let a = agent.get(&t.id.0);
                        json!({
                            "task": t.id.0, "step": t.step, "display": m.display,
                            "model": crate::launchview::json_of(&m),
                            "state": a.map(|a| a.state.clone()),
                            "where": a.map(|a| a.place.clone()).filter(|p| !p.is_empty()),
                            "runs_on": a.map(|a| a.runs_on.clone()).filter(|p| !p.is_empty()),
                            "run_url": a.map(|a| a.run_url.clone()).filter(|p| !p.is_empty()),
                            "resource": a.map(|a| a.resource.clone()).filter(|p| !p.is_empty()),
                            "summary": a.map(|a| a.summary.clone()).filter(|p| !p.is_empty()),
                            "queue": a.map(|a| a.queue.clone()).filter(|p| !p.is_empty()),
                            "queue_place": a.map(|a| a.queue_place),
                            "queue_holders": a.map(|a| a.queue_holders.clone()),
                            "quiet_long": a.map(|a| a.quiet_long),
                            "detail": a.map(|a| a.detail.clone()),
                        })
                    })
                }).collect::<Vec<_>>(),
                "remote": home.remote.as_ref().map(|r| json!({
                    "pools": r.pools.iter().map(|p| json!({"name": p.name, "used": p.used, "limit": p.limit})).collect::<Vec<_>>(),
                    "checks": r.checks, "test_steps": r.test_steps, "batches": r.batches, "debts": r.debts,
                    "github": crate::remote::reconcile_view().map(|v| json!({
                        "running": v.github_running, "queued": v.github_queued, "held": v.held,
                        "mismatches": v.mismatches, "unowned": v.unowned,
                    })),
                    "stale_holds": crate::remote::hold_confirmation(crate::daemon::now_ms()).1.iter()
                        .map(|(l, w)| json!({"label": l, "why": w})).collect::<Vec<_>>(),
                    "runs": r.runs.iter().map(|x| json!({
                        "kind": x.kind, "task": x.task, "runs_on": x.runs_on, "url": x.url,
                        "units": x.units, "label": x.label,
                    })).collect::<Vec<_>>(),
                })),
                "places": crate::place::seen(None),
                "hosts": home.hosts.iter()
                    .map(|h| crate::running::host_json(h, crate::daemon::now_ms()))
                    .collect::<Vec<_>>(),
                "event_loop_stalls": stalls,
                "pools": {"blocking": d2.pool.stats(), "views": d2.view_pool.stats()},
                "readers": readers_json(d2.store.reader_stats()),
                "worst_stall_ms": worst,
                "bugs": d2.store.bugs().map_or(0, |b| b.len()),
                "thread_panics": d2.store.bugs().map_or(json!(0), |b| {
                    let p: Vec<_> = b.iter().filter(|x| x.1 == "thread_panic").collect();
                    json!({"count": p.len(), "last": p.last().map(|x| x.2.clone())})
                }),
                "stuck": d2.broker.disk_low().map(|g| json!({
                    "cause": "disk",
                    "free_mb": g.free_mb,
                    "floor_mb": g.floor_mb,
                    "tasks_waiting": d2.broker.disk_held(),
                })),
                "debt_budget": crate::repay::budget_line(&d2),
                "update_wait": crate::update::status_line_of(&d2),
                "narrowing": crate::narrowing::status_line(&d2),
                "projects": d2.projects().values().map(|p| p.id.clone()).collect::<Vec<_>>(),
                "step_hosts_running": running,
                "trackers": d2.projects().keys().map(|pid| crate::tracker::state_json(&d2, *pid)).collect::<Vec<_>>(),
                // The base-branch CI watch, for each project that has it on.
                "ci_watch": d2.projects().iter().filter_map(|(pid, p)| {
                    let v = crate::ci_watch::view(&d2, *pid);
                    (v["enabled"] == true).then(|| (p.id.clone(), v))
                }).collect::<serde_json::Map<String, Value>>(),
                // Scheduled CI runs being followed.
                "ci_runs": d2.store.schedules().unwrap_or_default().iter().filter_map(|r| {
                    crate::ci_schedule::follow_view(r).map(|mut v| {
                        v["name"] = json!(r.name);
                        v
                    })
                }).collect::<Vec<_>>(),
                // Each project's base verdict (#4318).
                "verdicts": d2.projects().values().filter_map(|p| {
                    let (v, line) = crate::base_verdict::summary(&d2, p, crate::daemon::now_ms())?;
                    Some((p.id.clone(), json!({
                        "sha": v.sha, "state": v.state.name(), "at_ms": v.at_ms, "line": line,
                    })))
                }).collect::<serde_json::Map<String, Value>>(),
                // The last full test of each project with a full-test schedule.
                "full_tests": crate::ci_schedule::full_views(&d2),
                "definitions": d2.projects().iter().map(|(pid, p)| json!({
                    "project": p.id,
                    "hash": d2.current_def(*pid).hash,
                    "origin": d2.current_origin(*pid).label(),
                    "refused": d2.definition_error(*pid),
                })).collect::<Vec<_>>(),
                // The digest's numbers on skipping exploration: how many tasks started
                // by each route, and how many of those came back.
                "exploring": {
                    "explored": w.tasks.values().filter(|t| t.route == Some(Route::Explore)).count(),
                    "skipped_by_flag": w.tasks.values().filter(|t| t.route == Some(Route::Flag)).count(),
                    "skipped_by_clarity": w.tasks.values().filter(|t| t.route == Some(Route::Clarity)).count(),
                    "skipped_by_classifier": w.tasks.values().filter(|t| t.route == Some(Route::Classifier)).count(),
                    "explore_anyway": w.tasks.values().filter(|t| t.route == Some(Route::ExploreAnyway)).count(),
                    "sent_back_to_exploring": w.tasks.values().map(|t| t.explore_returns).sum::<u32>(),
                },
            }))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The store's two sets of read connections, for `mason status`.
fn readers_json(s: mason_store::ReaderStats) -> Value {
    let set = |x: mason_store::ReaderSet| json!({"connections": x.connections, "in_use": x.in_use, "waiting": x.waiting});
    json!({"shared": set(s.shared), "reserved": set(s.reserved)})
}

/// What each project's agent resolves to in this daemon's environment (`mason doctor`).
async fn agents(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || crate::agentbin::report(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// The pipeline's health as it is now (s432).
async fn health_report(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::health::report_json(&d2, crate::daemon::now_ms()))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Run one health check now; it may start a health session (owner only).
async fn health_check(Shared(d): Shared<Arc<Daemon>>, headers: axum::http::HeaderMap) -> Res {
    owner_only(&d, &who_of(&headers), "run a health check")?;
    let d2 = d.clone();
    let t = d
        .pool
        .run(move || crate::health::tick(&d2, crate::daemon::now_ms()))
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({
        "findings": t.findings.iter().map(crate::health::finding_json).collect::<Vec<_>>(),
        "fresh": t.fresh,
        "session": t.session,
        "held_back": t.held_back,
    })))
}

async fn health_history(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let n: usize = q.get("limit").and_then(|a| a.parse().ok()).unwrap_or(30);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::health::history_json(&d2, n))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

async fn metrics(Shared(d): Shared<Arc<Daemon>>, Query(q): Query<HashMap<String, String>>) -> Res {
    let days: u64 = q.get("days").and_then(|s| s.parse().ok()).unwrap_or(0);
    let since = if days == 0 {
        0
    } else {
        now_ms().saturating_sub(days * 86_400_000)
    };
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::attention::metrics(&d2, since))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

async fn health(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let mut v = crate::introspect::health(&d2);
            v["pipeline"] = crate::health::report_json(&d2, now_ms());
            v["slow_views"] = d2.slow_views.json(now_ms());
            v
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

async fn digest(Shared(d): Shared<Arc<Daemon>>, Query(q): Query<HashMap<String, String>>) -> Res {
    let days: u64 = q
        .get("days")
        .and_then(|s| s.parse().ok())
        .unwrap_or(7)
        .max(1);
    let project = q.get("project").cloned();
    let key = format!("digest:{days}:{}", project.as_deref().unwrap_or(""));
    let v = crate::report::cached(&d, key, move |d| {
        let now = now_ms();
        crate::introspect::digest(
            d,
            project.as_deref(),
            now.saturating_sub(days * 86_400_000),
            now,
        )
    });
    Ok(Json(v))
}

async fn report(Shared(d): Shared<Arc<Daemon>>, Query(q): Query<HashMap<String, String>>) -> Res {
    let days: u64 = q
        .get("days")
        .and_then(|s| s.parse().ok())
        .unwrap_or(7)
        .max(1);
    let project = q.get("project").cloned();
    let key = format!("report:{days}:{}", project.as_deref().unwrap_or(""));
    let mut v = crate::report::cached(&d, key, move |d| {
        crate::report::report(d, project.as_deref(), days)
    });
    // Where each step's checks ran and why its home host moved (#3155); live, so not cached.
    v["host_switches"] = crate::step_home::report(&d.cfg.data_dir.to_string_lossy());
    Ok(Json(v))
}

/// Where the machine's CPU goes, by task (proto3 JSON, as the monitors get it).
async fn cpu_usage(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let u = crate::views::Ctx::new(&d2, &w).cpu_usage();
            serde_json::to_value(&u)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The CPU readings over `?span=` (ms, or 5m / 1h / 6h / 24h; default 1h), oldest
/// first, as proto3 JSON. The monitors ask while the graph is on screen.
async fn cpu_history(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let span = match q.get("span") {
        None => 3_600_000,
        Some(s) => crate::cpuhistory::parse_span(s)
            .ok_or_else(|| fail(StatusCode::BAD_REQUEST, format!("span {s:?} is not a span")))?,
    };
    let h = d.cpu_history(crate::daemon::now_ms(), span);
    serde_json::to_value(&h)
        .map(Json)
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// The free space per volume over `?span=` (as `/cpu/history`), oldest first, as proto3 JSON.
async fn disk_history(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let span = match q.get("span") {
        None => 3_600_000,
        Some(s) => crate::diskhistory::parse_span(s)
            .ok_or_else(|| fail(StatusCode::BAD_REQUEST, format!("span {s:?} is not a span")))?,
    };
    let h = d.disk_history(crate::daemon::now_ms(), span);
    serde_json::to_value(&h)
        .map(Json)
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// What the pipeline's worktrees take and what the next sweep would free (`mason disk`): the
/// last measurement, with `measuring` true while a new one is being made.
async fn disk_worktrees(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || crate::worktrees::report_async(&d2, crate::daemon::now_ms()))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// `mason disk clean [--dry-run]`: run the worktree sweep now. Removing is the owner's.
async fn disk_clean(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    body: Option<Json<Value>>,
) -> Res {
    let dry_run = body.is_some_and(|b| b.0["dry_run"].as_bool() == Some(true));
    if !dry_run {
        owner_only(&d, &who_of(&headers), "remove worktrees")?;
    }
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::worktrees::clean(&d2, crate::daemon::now_ms(), dry_run))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// The home view, as the monitors get it (proto3 JSON).
async fn home_view(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").cloned().unwrap_or_default();
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let h = crate::views::Ctx::new(&d2, &w).home(&project);
            serde_json::to_value(&h)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The task dependency graph, laid out (debugging and tooling): `?project=` filters, `?layout=`
/// is `auto`, `timeline` or `board`.
async fn task_graph_view(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").cloned().unwrap_or_default();
    let layout = q.get("layout").cloned().unwrap_or_default();
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let mut ctx = crate::views::Ctx::new(&d2, &w);
            ctx.graph_layout = layout;
            let g = crate::task_graph_view::task_graph(&ctx, &project);
            serde_json::to_value(&g)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The landed tasks per project, grouped by release (debugging and tooling): `?project=` filters.
/// The Project view's cards as JSON (`mason project problems`): every red problem of each
/// project with who is on it.
async fn projects_view(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let g = crate::projects_view::projects(&crate::views::Ctx::new(&d2, &w));
            serde_json::to_value(&g)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

async fn landed_view(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").cloned().unwrap_or_default();
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let g = crate::landed_view::landed(&crate::views::Ctx::new(&d2, &w), &project);
            serde_json::to_value(&g)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The state history of the tasks (debugging and tooling): `?project=` filters, `?span_ms=` sets
/// the window (default 24 hours).
async fn timeline_view(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").cloned().unwrap_or_default();
    let span: u64 = q.get("span_ms").and_then(|x| x.parse().ok()).unwrap_or(0);
    let d2 = d.clone();
    let v = d
        .view_pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let mut ctx = crate::views::Ctx::new(&d2, &w);
            ctx.timeline_span_ms = span;
            let g = crate::timeline_view::timeline(&ctx, &project);
            serde_json::to_value(&g)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}
