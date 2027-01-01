// SPDX-License-Identifier: GPL-3.0-or-later

use super::{code, fail, owner_only, pool_err, store_err, who_of, Res};
use crate::daemon::Daemon;
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::TaskId;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/resources", get(resources))
        .route("/targets", get(targets))
        .route("/remote", get(remote_get).post(remote_set))
        .route("/remote/runs", get(remote_runs_get))
        .route("/resources/limit", post(resource_limit))
        .route("/resources/gate", post(resource_gate))
        .route("/leases", post(lease_open))
        .route("/leases/{id}", get(lease_poll))
        .route("/stall/waiting", get(stall_waiting))
        .route("/stall/event", post(stall_event))
        .route("/leases/{id}/release", post(lease_release))
        .route("/agent-resume/{task}", get(agent_resume))
}

/// The global switch for where runs go (#698), for `mason remote status` and the Settings page.
async fn remote_get(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::place::status(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Set the placement mode for all of MASON (`{"mode": "<mode>"}`; the old
/// `{"default": "github"|"local"}` still works) or, with `"project": "P"`, for one project (its
/// registration file is written and re-read). Owner only; read live by the next run, with no
/// restart.
async fn remote_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "change where runs go")?;
    let project = b["project"].as_str().map(str::to_string);
    // `default` for a project clears its own mode, so it follows MASON's.
    if let (Some(p), Some("default")) = (&project, b["mode"].as_str()) {
        let (d2, p) = (d.clone(), p.clone());
        let r = d
            .pool
            .run(move || crate::place::clear_project_mode(&d2, &p))
            .await
            .map_err(pool_err)?;
        return r.map(Json).map_err(|(c, m)| fail(code(c), m));
    }
    let to = b["mode"]
        .as_str()
        .or_else(|| b["default"].as_str())
        .and_then(crate::place::Mode::parse)
        .ok_or_else(|| {
            fail(
                StatusCode::BAD_REQUEST,
                "`mode` must be local, remote, favor-local or favor-remote",
            )
        })?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            let what = format!(
                "{} to {to:?}",
                project.as_deref().unwrap_or("every project")
            );
            let r = match project {
                Some(p) => crate::place::set_project_mode(&d2, &p, to),
                None => crate::place::set_global(&d2, to, &who),
            };
            // A candidate cause for the slowdown detector (task 2268).
            if r.is_ok() {
                let _ = d2
                    .store
                    .note_change(crate::daemon::now_ms(), "placement_mode", &what);
            }
            r
        })
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, m)| fail(code(c), m))
}

/// The runs MASON has on GitHub (`mason remote runs`): the home view's GitHub section.
async fn remote_runs_get(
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
            serde_json::to_value(h.github.unwrap_or_default())
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

async fn resources(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let mut v = d2.broker.snapshot();
            if let Some(g) = v.get_mut("gha").and_then(|g| g.as_object_mut()) {
                g.insert("runs".into(), crate::remote::holder_views(&d2).into());
                if let Some(v) = crate::remote::reconcile_view() {
                    g.insert(
                        "github".into(),
                        json!({
                            "running": v.github_running, "queued": v.github_queued,
                            "held": v.held, "mismatches": v.mismatches, "unowned": v.unowned,
                        }),
                    );
                }
            }
            if let Some(o) = v.as_object_mut() {
                o.insert("nodes".into(), crate::nodes::count_views(&d2).into());
                o.insert(
                    "github_api".into(),
                    mason_adapter_api::github_budget::snapshot(),
                );
                // Queued tasks waiting for a session: where the provider proxy would send each
                // one, or the accounts it skipped and why (task 1641).
                if let Ok(w) = d2.world() {
                    o.insert("flow".into(), d2.flow_view(&w).into());
                    o.insert(
                        "red_pause".into(),
                        crate::redlane::view(&d2, &w, crate::daemon::now_ms()).into(),
                    );
                    let rows: Vec<Value> = d2
                        .proxy_waits(&w)
                        .into_iter()
                        .map(|(t, c)| {
                            json!({
                                "task": t.0,
                                "account": c.account(),
                                "skipped": c.skipped().iter()
                                    .map(|(a, why)| json!({"account": a, "why": why}))
                                    .collect::<Vec<_>>(),
                            })
                        })
                        .collect();
                    o.insert("proxy".into(), rows.into());
                }
            }
            v
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Devices the provider lists, who holds each, and the size of each device pool.
async fn targets(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || d2.targets.view(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Change a resource's limit. Owner only (#1261): a monitor sends it as the owner's identity (a
/// paired viewer is refused before it gets here, and a LAN device's identity is its token's), and
/// `mason resources limit` says who it is the way `resources gate` does.
async fn resource_limit(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "change a resource limit")?;
    let (name, units) = (
        b["resource"].as_str().unwrap_or_default().to_string(),
        b["units"].as_u64(),
    );
    let Some(units) = units.filter(|_| !name.is_empty()) else {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "give a `resource` and `units`",
        ));
    };
    let d2 = d.clone();
    d.pool
        .run(move || {
            let r = d2.broker.set_limit(&name, units as u32);
            // A raised limit may free a session for a task that is queued.
            d2.admit();
            // The home page shows the limits.
            d2.poke();
            r
        })
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"ok": true})))
}

/// Change a compile gate while masond runs (`value: null` goes back to resources.toml).
/// Owner only. Kept across restarts.
async fn resource_gate(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "change a compile gate")?;
    let name = b["name"].as_str().unwrap_or_default().to_string();
    let value = match &b["value"] {
        Value::Null => None,
        v => match v.as_i64() {
            Some(n) => Some(n),
            None => {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    "`value` must be a whole number, or null to go back to resources.toml",
                ))
            }
        },
    };
    if name.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "give a gate `name`"));
    }
    let d2 = d.clone();
    d.pool
        .run(move || {
            let r = d2.broker.set_gate(&name, value);
            // A looser gate may free a session for a task that is queued.
            d2.admit();
            d2.poke();
            r
        })
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"ok": true})))
}

/// An interactive caller asks for resources (`mason run --needs`).
async fn lease_open(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let mut uses = std::collections::BTreeMap::new();
    for (k, v) in b["uses"].as_object().into_iter().flatten() {
        match v.as_u64() {
            Some(n) => drop(uses.insert(k.clone(), n as u32)),
            None => {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    format!("`{k}` needs a count"),
                ))
            }
        }
    }
    if uses.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "name what it needs"));
    }
    // Under `[nodes] coordinator_only` a class with limit 0 is never granted on this Mac: say
    // so now instead of queueing for ever (#2198). A person's, an agent's and another
    // pipeline's request alike.
    if let Some(why) = crate::place::lease_refusal(&d, &uses) {
        return Err(refused(why));
    }
    let label = b["label"].as_str().unwrap_or("interactive").to_string();
    // On behalf of a task: ranked as that task's pipeline work. An id that is
    // not a live task is treated as no task at all (a person's request).
    let task = b["task"].as_u64();
    let pid = b["pid"].as_u64().unwrap_or(0) as u32;
    let shown = lease_origin(&b);
    // Who is really waiting (s552): `person` or any other origin (`agent`, `hook`, `task`,
    // `no-terminal`, ...). A request that names none is a person's, as before.
    let origin = b["origin"].as_str().map(str::to_string);
    // The run needs the machine to itself (#5011).
    let quiet = b["quiet"].as_bool().unwrap_or(false);
    // A request made again after a restart (#3989) keeps its place, within the broker's bound.
    let resume = &b["resume"];
    let since = resume["lease"]
        .as_u64()
        .zip(resume["since_ms"].as_u64())
        .and_then(|(old, since)| d.broker.resume_since(old, since));
    // A repeat of it (the reply was lost) replaces the copy made before, whatever its time.
    let arrival = crate::sched::Arrival {
        since,
        again_of: resume["lease"]
            .as_u64()
            .filter(|old| d.broker.earlier_boot(*old))
            .unwrap_or(0),
        pid,
    };
    // What the waiter needs to be made again after the next restart, and how long to wait.
    let answer = json!({
        "since_ms": since.unwrap_or_else(crate::daemon::now_ms),
        "resumed": since.is_some(),
        "serve_deadline_s": crate::update::UpdateCfg::load(&d.cfg.config_dir)
            .map_or(crate::update::DEFAULT_SERVE_DEADLINE_S, |c| c.serve_deadline_s),
    });
    // Another pipeline's work: ranked as pipeline work, never a person's, and
    // `task` is ignored (it names a MASON task).
    if let Some(name) = b["pipeline"].as_str() {
        let o = crate::outside::parse_request(name, b["priority"].as_str(), b["progress"].as_u64())
            .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
        let d2 = d.clone();
        let id = d
            .pool
            .run(move || {
                let (id, replaced) = d2
                    .broker
                    .lease_open_outside_resumed(&label, &uses, &o, arrival);
                if let Some(copy) = replaced {
                    forget_uses(&d2, copy);
                }
                d2.broker.lease_set_pid(id, pid);
                d2.broker.lease_set_origin(id, &shown);
                if quiet {
                    d2.broker.lease_set_quiet(id);
                }
                remember_uses(&d2, id, uses);
                id
            })
            .await
            .map_err(pool_err)?;
        let mut answer = answer;
        answer["id"] = json!(id);
        return Ok(Json(answer));
    }
    let cmd = run_command(&b);
    let d2 = d.clone();
    let (opened, th) = d
        .pool
        .run(move || {
            let standing = task.and_then(|t| d2.lease_standing(TaskId(t)));
            // How long this command took before (s400), so a drain it holds can be passed.
            let expected = cmd.as_ref().and_then(|(c, cwd)| {
                let (project, key) = run_key(&d2, task, c, cwd);
                d2.store
                    .suite_estimate(&project, &key, crate::runtimes::PHASE)
                    .ok()
                    .flatten()
            });
            let opened = d2.broker.lease_open_resumed(
                &label,
                &uses,
                standing,
                expected,
                origin.as_deref(),
                arrival,
            );
            let id = opened.id;
            if let Some(copy) = opened.replaced {
                forget_uses(&d2, copy);
            }
            remember_uses(&d2, id, uses);
            d2.broker.lease_set_pid(id, pid);
            d2.broker.lease_set_origin(id, &shown);
            if quiet {
                d2.broker.lease_set_quiet(id);
            }
            if let (Some(t), Some(_)) = (task, standing) {
                d2.broker.lease_set_task(id, TaskId(t));
            }
            let th = task
                .map(|t| d2.stall_thresholds(TaskId(t)))
                .unwrap_or_default();
            (opened, th)
        })
        .await
        .map_err(pool_err)?;
    let mut answer = answer;
    answer["id"] = json!(opened.id);
    answer["rank"] = json!(opened.rank);
    answer["origin"] = b["origin"].clone();
    answer["converted"] = json!(opened.converted);
    answer["cont_after_s"] = json!(th.cont_after_ms / 1000);
    answer["kill_after_s"] = json!(th.kill_after_ms / 1000);
    Ok(Json(answer))
}

/// The processes of lease requests still waiting, for a `mason run` watching its own tree, and
/// (`held`, also among `pids`) the processes the heat shed holds stopped: the watcher spares
/// those and does not continue them.
async fn stall_waiting(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let held: Vec<u32> = d.shed.held_pids().into_iter().collect();
    let mut pids: Vec<u32> = d.broker.waiting_pids().into_iter().collect();
    pids.extend(&held);
    Ok(Json(json!({"pids": pids, "held": held})))
}

/// A `mason run` child's watcher says what it did, so `mason health` counts it.
async fn stall_event(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    use std::sync::atomic::Ordering;
    match b["event"].as_str() {
        Some("cont") => d.stall_conts.fetch_add(1, Ordering::SeqCst),
        Some("kill") => d.stall_kills.fetch_add(1, Ordering::SeqCst),
        _ => return Err(fail(StatusCode::BAD_REQUEST, "event is cont or kill")),
    };
    Ok(Json(json!({"ok": true})))
}

/// The HTTP status of a `mason run` this Mac refuses (#2198); `mason run` exits with its own
/// code for it, without running the command.
pub const LEASE_REFUSED: StatusCode = StatusCode::CONFLICT;

fn refused(why: String) -> (StatusCode, Json<Value>) {
    (
        LEASE_REFUSED,
        Json(json!({"error": why, "refused": "coordinator_only"})),
    )
}

/// Keep what lease `id` asked for while it is open, for the refusal on poll.
fn remember_uses(d: &Daemon, id: u64, uses: std::collections::BTreeMap<String, u32>) {
    if let Ok(mut m) = d.lease_uses.lock() {
        m.insert(id, uses);
    }
}

fn forget_uses(d: &Daemon, id: u64) -> Option<std::collections::BTreeMap<String, u32>> {
    d.lease_uses.lock().ok().and_then(|mut m| m.remove(&id))
}

async fn lease_poll(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    use crate::sched::LeaseState;
    let d2 = d.clone();
    if mason_scheduler::Ledger::epoch_of(id) != d.broker.epoch() {
        // An id from before this daemon started names nothing here.
        return Ok(Json(json!({"state": "gone", "stale_epoch": true})));
    }
    let s = d
        .pool
        .run(move || {
            let s = d2.broker.lease_poll(id);
            // A request still waiting when `[nodes] coordinator_only` was switched on, or a
            // class it needs was set to 0 under it, ends now with the refusal it would get
            // if it asked again (#2198).
            let why = match &s {
                LeaseState::Waiting { .. } => {
                    let uses = d2.lease_uses.lock().ok().and_then(|m| m.get(&id).cloned());
                    uses.and_then(|u| crate::place::lease_refusal(&d2, &u))
                }
                LeaseState::Gone => {
                    forget_uses(&d2, id);
                    None
                }
                LeaseState::Granted { .. } => None,
            };
            if why.is_some() {
                d2.broker.lease_close(id);
                forget_uses(&d2, id);
            }
            (s, why)
        })
        .await
        .map_err(pool_err)?;
    let s = match s {
        (_, Some(why)) => {
            return Ok(Json(
                json!({"state": "refused", "error": why, "refused": "coordinator_only"}),
            ))
        }
        (s, None) => s,
    };
    Ok(Json(match s {
        LeaseState::Waiting { explain } => json!({"state": "waiting", "explain": explain}),
        LeaseState::Granted {
            classes,
            exclusive,
            capacity,
            locks_dir,
        } => json!({
            "state": "granted", "classes": classes, "exclusive": exclusive,
            "capacity": capacity, "locks_dir": locks_dir.display().to_string(),
        }),
        LeaseState::Gone => json!({"state": "gone"}),
    }))
}

/// The command and working directory a `mason run` request or release names.
/// Where a `mason run` came from: its `origin` ("starpipe", "hook"), then the working
/// directory it ran in, as "origin in /dir" when both are given (s527).
fn lease_origin(b: &Value) -> String {
    let origin = b["origin"].as_str().unwrap_or("").trim();
    let cwd = b["cwd"].as_str().unwrap_or("").trim();
    match (origin.is_empty(), cwd.is_empty()) {
        (false, false) => format!("{origin} in {cwd}"),
        (false, true) => origin.to_string(),
        (true, false) => format!("cli in {cwd}"),
        (true, true) => String::new(),
    }
}

fn run_command(b: &Value) -> Option<(Vec<String>, String)> {
    let cmd: Vec<String> = b["cmd"]
        .as_array()?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    (!cmd.is_empty()).then(|| (cmd, b["cwd"].as_str().unwrap_or_default().to_string()))
}

/// The project and normalized command a `mason run` time is kept under (s400).
fn run_key(d: &Daemon, task: Option<u64>, cmd: &[String], cwd: &str) -> (String, String) {
    let project = task
        .and_then(|t| d.task_project_name(TaskId(t)))
        .unwrap_or_else(|| "-".to_string());
    (project, crate::runtimes::normalize(cmd, cwd))
}

async fn lease_release(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let d2 = d.clone();
    let epoch_ok = mason_scheduler::Ledger::epoch_of(id) == d.broker.epoch();
    if !epoch_ok {
        // An old client's id from before this daemon started: already released, as far as
        // this daemon is concerned. Nothing here is touched.
        return Ok(Json(json!({
            "released": false, "stale_epoch": true, "resume_task": null, "stopped": null,
        })));
    }
    let closed = d
        .pool
        .run(move || {
            if d2.broker.external_check_id(id).is_err() {
                return None;
            }
            // A command that ran to the end on its own says how long it took (s400).
            if let (Some((cmd, cwd)), Some(ms)) = (run_command(&b), b["ran_ms"].as_u64()) {
                let (project, key) = run_key(&d2, b["task"].as_u64(), &cmd, &cwd);
                let _ = d2.store.record_suite_time(
                    &project,
                    &key,
                    crate::runtimes::PHASE,
                    ms,
                    crate::daemon::now_ms(),
                );
            }
            let task = d2.broker.lease_task(id);
            let stopped = d2.broker.take_stopped(id);
            let shared = d2.broker.take_shared(id);
            let had = match d2.broker.lease_close_external(id) {
                Ok(had) => had,
                Err(_) => return None,
            };
            forget_uses(&d2, id);
            // An agent that gave its session back for the command takes one before the
            // command returns to it (decision 1485).
            let resume = task.filter(|t| d2.resume_after_run(*t)).map(|t| t.0);
            Some((had, resume, stopped, shared))
        })
        .await
        .map_err(pool_err)?;
    let Some((had, resume, stopped, shared)) = closed else {
        return Err(fail(
            StatusCode::CONFLICT,
            "that lease is not a `mason run` lease; nothing was released",
        ));
    };
    Ok(Json(
        json!({"released": had, "resume_task": resume, "stopped": stopped, "shared": shared}),
    ))
}

/// Does the agent of this task hold its session again? A `mason run` waits for it (1485).
async fn agent_resume(Shared(d): Shared<Arc<Daemon>>, Path(task): Path<u64>) -> Res {
    let ready = d.agent_may_continue(TaskId(task));
    Ok(Json(json!({"ready": ready})))
}
