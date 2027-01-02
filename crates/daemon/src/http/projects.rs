// SPDX-License-Identifier: GPL-3.0-or-later

use super::tasks::add_task;
use super::{code, fail, local_only_key, noted_by, owner_only, pool_err, store_err, who_of, Res};
use crate::daemon::{now_ms, Daemon};
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::ProjectId;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn routes() -> Router<Arc<Daemon>> {
    Router::new()
        .route("/projects/{name}/plan", get(project_plan))
        .route("/projects/{name}/definition", get(project_definition))
        .route(
            "/projects/{name}/nightly-lift",
            get(nightly_lift_gone)
                .post(nightly_lift_gone)
                .delete(nightly_lift_gone),
        )
        .route(
            "/projects/{name}/testing-pause",
            get(testing_pause_get)
                .post(testing_pause_set)
                .delete(testing_pause_off),
        )
        .route(
            "/projects/{name}/testing-pause/suggestion",
            post(testing_pause_suggestion),
        )
        .route(
            "/projects/{name}/standing-approval",
            get(standing_approval_get)
                .post(standing_approval_set)
                .delete(standing_approval_off),
        )
        .route("/projects/{name}/extensions", get(extensions_list))
        .route(
            "/projects/{name}/extensions/{ext}/approve",
            post(extension_approve),
        )
        .route("/notices", get(notices_list))
        .route("/notices/{project}/{name}/act", post(notice_act))
        .route("/projects/{name}/editor", get(editor_get))
        .route("/projects/{name}/editor/op", post(editor_op))
        .route("/projects/{name}/editor/simulate", post(editor_simulate))
        .route("/projects/{name}/editor/apply", post(editor_apply))
        .route("/projects/{name}/editor/{what}", post(editor_history))
        .route("/projects/{name}/reload", post(project_reload))
        .route("/projects/{name}/ci/setup/start", post(ci_setup_start))
        .route("/projects/{name}/ci/setup/open", post(ci_setup_open))
        .route("/projects/{name}/ci/setup/connect", post(ci_setup_connect))
        .route(
            "/projects/{name}/problems/{key}/diagnose",
            post(problem_diagnose),
        )
        .route(
            "/projects/{name}/problems/{key}/answer",
            post(problem_answer),
        )
        .route("/projects/{name}/register", post(project_register))
        .route("/projects/{name}/rename", post(project_rename))
        .route("/onboarding/candidates", get(onboarding_candidates))
        .route("/onboarding/plan", post(onboarding_plan))
        .route("/onboarding/apply", post(onboarding_apply))
        .route(
            "/projects/{name}/registration/reload",
            post(registration_reload),
        )
        .route("/projects/{name}/config", get(project_config))
        .route("/projects/{name}/placement-audit", get(placement_audit))
        .route(
            "/projects/{name}/overrides",
            get(overrides_list).post(overrides_add),
        )
        .route("/projects/{name}/overrides/remove", post(overrides_remove))
        .route("/projects/{name}/facts", get(facts_list))
        .route("/projects/{name}/facts/remove", post(facts_remove))
        .route("/projects/{name}/ssh-keys", get(ssh_keys_list))
        .route("/projects/{name}/ssh-key", post(ssh_key_choose))
        .route("/projects/{name}/ssh-remote", post(ssh_remote_use))
        .route(
            "/projects/{name}/settings",
            get(project_settings_get).post(project_settings_set),
        )
        .route("/projects/{name}/improve", post(improve_start))
}

async fn improve_start(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "ask MASON to change itself")?;
            let text = b["text"].as_str().unwrap_or_default();
            let (task, branch) = crate::improve::improve(&d2, &name, text).map_err(|(c, m)| fail(code(c), m))?;
            crate::attention::intervene(&d2, "improve", Some(task), &who, text, "");
            let access = d2.store.proposal(task.0).ok().flatten().map(|r| r.access).unwrap_or_default();
            Ok(json!({"task": task.0, "branch": branch, "access": access, "channel": crate::improve::switched(&d2)}))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// A project's standing approval as clients read it (#2496): whether it is on, who set it, when,
/// and when it ends (`expires_at` null: until turned off). An expired grant reads as off.
pub fn standing_json(d: &Daemon, pid: ProjectId, now: u64) -> Value {
    match d.store.standing_approval(pid.0, now).ok().flatten() {
        Some(s) => json!({"on": true, "by": s.by, "at": s.at, "expires_at": s.expires_at}),
        None => json!({"on": false, "by": null, "at": null, "expires_at": null}),
    }
}

async fn standing_approval_get(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            crate::selfguard::expire_standing_approvals(&d2, now_ms());
            standing_json(&d2, pid, now_ms())
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// `{"hours": N}` (1 to 168) or `{"hours": null}` (until turned off).
async fn standing_approval_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = who_of(&headers);
    let hours = match body.get("hours") {
        Some(Value::Null) => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| {
            fail(
                StatusCode::BAD_REQUEST,
                "hours must be a whole number from 1 to 168, or null".to_string(),
            )
        })?),
        None => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                "say hours: N (1 to 168) or hours: null (until turned off)".to_string(),
            ))
        }
    };
    let d2 = d.clone();
    d.pool
        .run(move || {
            crate::selfguard::set_standing_approval(&d2, pid, hours, &who, now_ms())
                .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(standing_json(&d, pid, now_ms())))
}

async fn standing_approval_off(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = who_of(&headers);
    let d2 = d.clone();
    let was = d
        .pool
        .run(move || {
            crate::selfguard::end_standing_approval(&d2, pid, &who)
                .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    let mut v = standing_json(&d, pid, now_ms());
    v["was_on"] = json!(was);
    Ok(Json(v))
}

/// The route of the removed nightly-red hold (#3744): an older client that still calls it is
/// told so, whatever the method.
async fn nightly_lift_gone() -> Res {
    Err(fail(
        StatusCode::GONE,
        "there is no nightly hold any more: a red full test stops no task from starting"
            .to_string(),
    ))
}

/// `GET /projects/{name}/testing-pause`: the latest pause, its set and its counts (#2811).
async fn testing_pause_get(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::testing_pause::status_json(&d2, pid))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// `{"scope": "landing"|"all", "set": "waiting"|..., "task_ids": [..], "hours": 1..24,
/// "reason": "..."}`; owner only.
async fn testing_pause_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = who_of(&headers);
    let text = |k: &str, default: &str| {
        body.get(k)
            .and_then(Value::as_str)
            .unwrap_or(default)
            .to_string()
    };
    let (scope, set, reason) = (
        text("scope", "landing"),
        text("set", "waiting"),
        text("reason", ""),
    );
    let hours = body.get("hours").and_then(Value::as_u64).unwrap_or(24);
    let batch_size = body
        .get("batch_size")
        .and_then(Value::as_u64)
        .unwrap_or(crate::testing_pause::DEFAULT_BATCH);
    let ids: Vec<u64> = body
        .get("task_ids")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let d2 = d.clone();
    d.pool
        .run(move || {
            crate::testing_pause::start_sized(
                &d2,
                pid,
                &scope,
                &set,
                &ids,
                hours,
                &reason,
                &who,
                now_ms(),
                batch_size,
            )
            .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    testing_pause_get(Shared(d), Path(name)).await
}

/// `{"answer": "pause"|"later"|"episode"}`: the owner answers the testing-pause suggestion (#2817).
async fn testing_pause_suggestion(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = who_of(&headers);
    let choice = body
        .get("answer")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let d2 = d.clone();
    let msg = d
        .pool
        .run(move || {
            crate::testing_pause_suggest::answer(&d2, pid, &choice, &who, now_ms())
                .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "message": msg})))
}

async fn testing_pause_off(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = who_of(&headers);
    let d2 = d.clone();
    let was = d
        .pool
        .run(move || {
            crate::testing_pause::end(&d2, pid, Some(&who), "owner")
                .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    let d3 = d.clone();
    let mut v = d
        .pool
        .run(move || crate::testing_pause::status_json(&d3, pid))
        .await
        .map_err(pool_err)?;
    v["was_on"] = json!(was);
    Ok(Json(v))
}

pub(super) fn project_of(d: &Daemon, name: &str) -> Result<ProjectId, (StatusCode, Json<Value>)> {
    d.project_id_by_name(name)
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no project {name:?}")))
}

async fn project_definition(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let def = d2.current_def(pid);
            json!({
                "hash": def.hash,
                "origin": d2.current_origin(pid).label(),
                "start": def.start,
                "explored_entry": def.explored_entry,
                "steps": def.steps.iter().map(|s| json!({
                    "name": s.name, "type": s.kind.name(), "category": mason_definition::model::category_name(s.category),
                    "next": s.next, "on_red": s.on_red, "max_rounds": s.max_rounds,
                })).collect::<Vec<_>>(),
                "error": d2.definition_error(pid),
            })
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

// ---- the graphical editor (Part 18) -----------------------------------------------------------

/// The canvas model of a project's draft (`?step=NAME` selects a step for the inspector).
async fn editor_get(
    Shared(d): Shared<Arc<Daemon>>,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let step = q.get("step").cloned().unwrap_or_default();
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::editor::model(&d2, pid, &step))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// One operation on the draft. Refused edits answer 422 with the reasons.
async fn editor_op(
    Shared(d): Shared<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::editor::operate(&d2, pid, &b))
        .await
        .map_err(pool_err)?;
    d.poke();
    match r {
        Ok(()) => Ok(Json(json!({"ok": true}))),
        Err(reasons) => Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": reasons.join("; "), "reasons": reasons})),
        )),
    }
}

async fn editor_history(
    Shared(d): Shared<Arc<Daemon>>,
    Path((name, what)): Path<(String, String)>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let changed = d
        .pool
        .run(move || match what.as_str() {
            "undo" => Ok(crate::editor::undo(&d2, pid)),
            "redo" => Ok(crate::editor::redo(&d2, pid)),
            "discard" => {
                crate::editor::discard(&d2, pid);
                Ok(true)
            }
            _ => Err(()),
        })
        .await
        .map_err(pool_err)?
        .map_err(|()| fail(StatusCode::NOT_FOUND, "not found"))?;
    d.poke();
    Ok(Json(json!({"ok": true, "changed": changed})))
}

/// Walk scripted tasks through the draft (the standard set, or the one in the body).
async fn editor_simulate(
    Shared(d): Shared<Arc<Daemon>>,
    Path(name): Path<String>,
    body: Option<Json<Value>>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let custom = body.map(|b| b.0).filter(|b| {
        b.get("results").is_some() || b.get("explored").is_some() || b.get("clear").is_some()
    });
    let v = d
        .pool
        .run(move || crate::editor::simulate(&d2, pid, custom.as_ref()))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    d.poke();
    Ok(Json(v))
}

/// Commit the draft to the base branch (or open a pull request). Owner only.
async fn editor_apply(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<Value>>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = who_of(&headers);
    let message = body
        .as_ref()
        .and_then(|b| b["message"].as_str())
        .unwrap_or_default()
        .to_string();
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::editor::apply(&d2, pid, &who, &message))
        .await
        .map_err(pool_err)?
        .map_err(|(code, msg)| {
            fail(
                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
                msg,
            )
        })?;
    Ok(Json(v))
}

/// The project's extensions and whether each may run (Part 12).
async fn extensions_list(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            d2.project(pid)
                .map(|p| crate::plugins::list(&d2, p))
                .unwrap_or_default()
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Approve the extension's current content. Owner only.
async fn extension_approve(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((name, ext)): Path<(String, String)>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = who_of(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || match d2.project(pid) {
            Some(p) => crate::plugins::approve(&d2, p, &ext, &who),
            None => Err((404, "no such project".to_string())),
        })
        .await
        .map_err(pool_err)?
        .map_err(|(code, msg)| {
            fail(
                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
                msg,
            )
        })?;
    Ok(Json(v))
}

/// The button of an extension notice (s1752): runs `notice.act` of the extension that provides
/// `notice:<name>` on this machine, then checks again. Owner only.
async fn notice_act(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((project, name)): Path<(String, String)>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "run a notice's action")?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::notices::act(&d2, &project, &name))
        .await
        .map_err(pool_err)?
        .map_err(|(code, msg)| {
            fail(
                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
                msg,
            )
        })?;
    d.poke();
    Ok(Json(v))
}

/// Every extension notice with its last answer (`?project=` narrows).
async fn notices_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let project = q.get("project").cloned().unwrap_or_default();
    Ok(Json(crate::notices::list_json(&d, &project)))
}

async fn project_reload(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let what = name.clone();
    let r = d
        .pool
        .run(move || {
            let r = d2.reload_definition(pid);
            // A candidate cause for the slowdown detector (task 2268).
            if let crate::defs::Reload::Applied { hash, .. } = &r {
                let _ = d2.store.note_change(
                    crate::daemon::now_ms(),
                    "project_reload",
                    &format!("{what}: definition {hash}"),
                );
            }
            r
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(match r {
        crate::defs::Reload::Unchanged => json!({"result": "unchanged"}),
        crate::defs::Reload::Applied { hash, origin } => {
            json!({"result": "applied", "hash": hash, "origin": origin})
        }
        crate::defs::Reload::Refused(errors) => json!({"result": "refused", "errors": errors}),
    }))
}

/// Re-read the project's registration file for tasks admitted from now on.
async fn registration_reload(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    project_of(&d, &name)?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            let had = crate::ssh_keys::credential_problem_of(&name).is_some();
            let r = d2.reload_registration(&name);
            let cleared = had && crate::ssh_keys::credential_problem_of(&name).is_none();
            // A hold the reload lifted lets claims go at once.
            d2.admit();
            (r, cleared)
        })
        .await
        .map_err(pool_err)?;
    let (r, cleared) = r;
    let mut v = match r {
        Ok(changed) if changed.is_empty() => json!({"result": "unchanged"}),
        Ok(changed) => json!({"result": "applied", "changed": changed}),
        Err(errors) => json!({"result": "refused", "errors": errors}),
    };
    if cleared {
        v["credentials_cleared"] = json!(true);
    }
    Ok(Json(v))
}

/// Git repositories the owner could add (`[onboarding] roots`). Owner only.
async fn onboarding_candidates(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
) -> Res {
    owner_only(&d, &who_of(&headers), "add a project")?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::onboarding::candidates(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// The next question and the files an Add Project would write. Writes nothing. Owner only.
async fn onboarding_plan(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "add a project")?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::onboarding::plan(&d2, &b))
        .await
        .map_err(pool_err)?
        .map_err(|(c, m)| fail(code(c), m))?;
    Ok(Json(v))
}

/// Set a project up, register it and file the proof task. Owner only.
async fn onboarding_apply(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(caller): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "add a project")?;
    let d2 = d.clone();
    let a = d
        .pool
        .run(move || crate::onboarding::apply(&d2, &b))
        .await
        .map_err(pool_err)?
        .map_err(|(c, m)| fail(code(c), m))?;
    let mut out = a.body;
    if a.prove && a.registered && a.proof_hold.is_none() {
        let task = json!({"project": a.id, "title": mason_onboard::PROOF_TITLE,
            "body": mason_onboard::PROOF_BODY, "priority": "normal", "proposed": false,
            "explored": true, "after": []});
        match add_task(
            Shared(d.clone()),
            crate::principal::Caller(caller),
            headers.clone(),
            Json(task),
        )
        .await
        {
            Ok(Json(v)) => out["proof_task"] = v["task"].clone(),
            Err((_, Json(e))) => out["proof_error"] = e["error"].clone(),
        }
    }
    Ok(Json(out))
}

/// Register a project that has a registration file but that masond did not start with.
async fn project_register(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            let r = d2.register_project(&name);
            d2.admit();
            r
        })
        .await
        .map_err(pool_err)?;
    match r {
        Ok((pid, new)) => Ok(Json(
            json!({"result": if new {"registered"} else {"known"}, "project": pid.0}),
        )),
        Err(e) => Ok(Json(json!({"result": "refused", "errors": [e]}))),
    }
}

/// Rename a project and keep its history (`mason project rename`). Without `"yes": true` it
/// answers with the plan and changes nothing.
async fn project_rename(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let yes = b["yes"].as_bool().unwrap_or(false);
            if yes {
                owner_only(&d2, &who, "rename a project")?;
            }
            let new = b["name"].as_str().unwrap_or_default().to_string();
            Ok::<_, (StatusCode, Json<Value>)>(match d2.rename_project(&name, &new, yes) {
                Ok(v) => v,
                Err(errors) => json!({"result": "refused", "errors": errors}),
            })
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// Every step's settings after the five layers, and where each came from.
async fn project_config(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let def = d2.current_def(pid);
            let overlay = d2.overlay(pid);
            let now = now_ms();
            let runtime: Vec<mason_definition::layers::RuntimeOverride> = d2
                .store
                .overrides(&name, now)
                .unwrap_or_default()
                .into_iter()
                .map(|o| mason_definition::layers::RuntimeOverride { key: o.key, value: o.value, owner: o.owner, expires_at: o.expires_at })
                .collect();
            let attr = |a: Option<(String, mason_definition::layers::Source)>| a.map_or(Value::Null, |(v, s)| json!({"value": v, "from": s.label()}));
            let steps: Vec<Value> = def
                .steps
                .iter()
                .map(|s| match mason_definition::layers::resolve(&def, s, &overlay, &runtime, &[], now) {
                    Ok(r) => json!({
                        "step": s.name, "type": s.kind.name(),
                        "tier": attr(r.tier.map(|a| (a.value.name().to_string(), a.source))),
                        "level": attr(r.level.map(|a| (a.value.name().to_string(), a.source))),
                        "model": attr(r.model.map(|a| (a.value, a.source))),
                        "effort": attr(r.effort.map(|a| (a.value, a.source))),
                        "budget": attr(r.budget.map(|a| (format!("{}s", a.value.as_secs()), a.source))),
                        "max_rounds": attr(r.max_rounds.map(|a| (a.value.to_string(), a.source))),
                        "command": attr(r.command.map(|a| (a.value, a.source))),
                        "build": attr(r.build.map(|a| (a.value, a.source))),
                    }),
                    Err(e) => json!({"step": s.name, "error": e.iter().map(|p| p.to_string()).collect::<Vec<_>>()}),
                })
                .collect();
            let file = d2.project(pid).map(|p| {
                json!({
                    "path": d2.cfg.config_dir.join("projects").join(format!("{}.toml", p.id)).display().to_string(),
                    "settings": p.file_settings().into_iter().map(|(k, v)| json!({"key": k, "value": v})).collect::<Vec<_>>(),
                })
            });
            let places = crate::place::config_view(&d2, &name);
            json!({"definition": def.hash, "steps": steps, "project_file": file, "places": places})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// `mason placement audit` (#3460): where each suite goes with a node free. Read only.
async fn placement_audit(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    project_of(&d, &name)?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::placement_audit::audit_view(&d2, &name))
        .await
        .map_err(pool_err)?;
    v.map(Json)
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "no such project"))
}

async fn overrides_list(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    project_of(&d, &name)?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            d2.store.overrides(&name, now_ms()).map(|os| {
                json!({"overrides": os.iter().map(|o| json!({"key": o.key, "value": o.value, "owner": o.owner, "expires_at": o.expires_at})).collect::<Vec<_>>()})
            })
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    Ok(Json(v))
}

/// Set a runtime override. It needs an owner and an expiry, and it can only
/// set a step attribute, never change the graph.
async fn overrides_add(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(who): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    local_only_key(&who, b["key"].as_str().unwrap_or_default())?;
    let owner_name = noted_by(&headers, b["owner"].as_str());
    let pid = project_of(&d, &name)?;
    let d2 = d.clone();
    d.pool
        .run(move || {
            let (key, value) = (
                b["key"].as_str().unwrap_or_default(),
                b["value"].as_str().unwrap_or_default(),
            );
            let owner = owner_name.as_str();
            let secs = b["expires_in_s"].as_u64().ok_or_else(|| {
                fail(
                    StatusCode::BAD_REQUEST,
                    "an override must say when it expires (expires_in_s)",
                )
            })?;
            if key == mason_definition::layers::RUN_ON {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    "run_on belongs to one task: use `mason task run-on <id> <mode>|default`",
                ));
            }
            mason_definition::layers::check_override(&d2.current_def(pid), key, value)
                .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
            let now = now_ms();
            d2.store
                .add_override(&name, key, value, owner, now, now + secs * 1000)
                .map_err(|e| fail(StatusCode::BAD_REQUEST, e.to_string()))?;
            Ok::<_, (StatusCode, Json<Value>)>(())
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true})))
}

async fn overrides_remove(
    Shared(d): Shared<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    project_of(&d, &name)?;
    let d2 = d.clone();
    let n = d
        .pool
        .run(move || {
            d2.store
                .remove_override(&name, b["key"].as_str().unwrap_or_default())
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    Ok(Json(json!({"removed": n})))
}

/// What the owner has told a project, newest first (#5060).
async fn facts_list(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    project_of(&d, &name)?;
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || d2.store.facts(&name))
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    let rows: Vec<Value> = rows
        .iter()
        .map(|f| {
            json!({"id": f.id, "text": f.text, "question": f.question, "who": f.who, "at_ms": f.at_ms})
        })
        .collect();
    Ok(Json(json!({"facts": rows})))
}

/// Forget one of a project's facts (owner only).
async fn facts_remove(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "remove a project fact")?;
    project_of(&d, &name)?;
    let id = b["id"]
        .as_u64()
        .ok_or_else(|| fail(StatusCode::BAD_REQUEST, "id is a fact's number"))?;
    let d2 = d.clone();
    let removed = d
        .pool
        .run(move || d2.store.remove_fact(&name, id))
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    if !removed {
        return Err(fail(StatusCode::NOT_FOUND, format!("no fact #{id}")));
    }
    Ok(Json(json!({"removed": id})))
}

/// The keys that could be used for the project's remote (owner only).
async fn ssh_keys_list(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
) -> Res {
    owner_only(&d, &who_of(&headers), "list SSH keys")?;
    project_of(&d, &name)?;
    let d2 = d.clone();
    let keys = d
        .pool
        .run(move || crate::ssh_keys::list(&d2, &name))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "keys": keys.iter().map(|k| k.to_json()).collect::<Vec<_>>(),
        "host": hostname(),
    })))
}

fn hostname() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// `POST /projects/{name}/ssh-remote`: switch a GitHub https remote to its SSH form (owner
/// only). Nothing in the request is written: the URL is derived from the existing remote.
async fn ssh_remote_use(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "switch a remote to SSH")?;
    project_of(&d, &name)?;
    let d2 = d.clone();
    let n2 = name.clone();
    let r = d
        .pool
        .run(move || crate::ssh_keys::use_ssh(&d2, &n2))
        .await
        .map_err(pool_err)?;
    match r {
        Ok(v) => {
            crate::attention::intervene(
                &d,
                "ssh_remote",
                None,
                &who,
                &format!("{name}: {}", v["url"].as_str().unwrap_or_default()),
                "",
            );
            Ok(Json(v))
        }
        Err(e) => Err(fail(StatusCode::BAD_REQUEST, e)),
    }
}

/// Use a key for the project's remote: write the project's `ssh_command` in its registration file, unlock the key
/// (a dialog on this host), probe. A probe that gets through lifts the hold. No passphrase is
/// ever a field of this request.
async fn ssh_key_choose(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "choose an SSH key")?;
    project_of(&d, &name)?;
    let path = b["path"].as_str().unwrap_or_default().to_string();
    if path.is_empty() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "path is the private key's file",
        ));
    }
    let d2 = d.clone();
    let n2 = name.clone();
    let p2 = path.clone();
    let r = d
        .pool
        .run(move || crate::ssh_keys::choose(&d2, &n2, &p2))
        .await
        .map_err(pool_err)?;
    match r {
        Ok(v) => {
            crate::attention::intervene(&d, "ssh_key", None, &who, &format!("{name}: {path}"), "");
            Ok(Json(v))
        }
        Err(e) => Err(fail(StatusCode::BAD_GATEWAY, e)),
    }
}

/// Who is asking, for the Project page: the identity the request names, and whether it came
/// through a paired device (the LAN guard and the relay set `x-mason-paired`; this Mac's own
/// loopback requests never carry it).
fn caller_of(
    h: &axum::http::HeaderMap,
    p: &mason_core::access::Principal,
) -> crate::projsettings::Caller {
    crate::projsettings::Caller {
        who: who_of(h),
        principal: *p,
    }
}

async fn project_settings_get(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(principal): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
) -> Res {
    project_of(&d, &name)?;
    let caller = caller_of(&headers, &principal);
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::settings::get_project_as(&d2, &name, &caller))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, m)| fail(code(c), m))
}

/// Change a project's proposal policy, schedule cadence or tracker settings in its
/// registration file, and apply them without a restart. Owner only.
async fn project_settings_set(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(principal): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "change project settings")?;
    project_of(&d, &name)?;
    let caller = caller_of(&headers, &principal);
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::settings::set_project_as(&d2, &name, &b, &caller))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, m)| fail(code(c), m))
}

/// `GET /projects/{name}/plan`: the plan a planning session filed, with each task's milestone and
/// state.
async fn project_plan(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    crate::newproject_plan::project_plan(&d, &name)
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
}

/// The Fix button (task 3292): start the strong-tier diagnosis of a red problem, past the day's
/// cap. For a failed task's problem it starts that task's diagnosis, one request past its budget
/// for each failure. 409 with the running diagnosis when one runs.
async fn problem_diagnose(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((name, key)): Path<(String, String)>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "ask for a diagnosis of a problem")?;
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            if let Some(task) = key
                .strip_prefix("task:")
                .and_then(|r| r.split(':').next())
                .and_then(|n| n.parse::<u64>().ok())
            {
                let latest = {
                    let w = d2.world().map_err(store_err)?;
                    if !w.tasks.contains_key(&mason_core::TaskId(task)) {
                        return Err(fail(StatusCode::NOT_FOUND, format!("no task #{task}")));
                    }
                    crate::http::latest_run(&w, mason_core::TaskId(task))
                };
                crate::diagnose::start_with(
                    &d2,
                    mason_core::TaskId(task),
                    mason_core::StepRunId(latest),
                    crate::diagnose::Opts {
                        manual: true,
                        past_budget: true,
                        ..Default::default()
                    },
                )
                .map_err(|e| fail(StatusCode::CONFLICT, e))?;
                crate::diagproblem::log(
                    &d2,
                    "problem_diagnosis_started",
                    &name,
                    "owner",
                    &key,
                    "the task's diagnosis",
                );
                return Ok(json!({"ok": true, "task": task}));
            }
            if crate::diagproblem::project_of(&key).as_deref() != Some(name.as_str()) {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    format!("{key} is not a problem of {name}"),
                ));
            }
            match crate::diagproblem::start(&d2, &key, true) {
                Ok(id) => Ok(json!({"ok": true, "diagnosis": id})),
                Err(r) => {
                    let mut body = json!({"error": r.why});
                    if let Some(id) = r.running {
                        body["running"] = json!(id);
                    }
                    Err((
                        StatusCode::from_u16(r.status).unwrap_or(StatusCode::CONFLICT),
                        Json(body),
                    ))
                }
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// Answer a problem's card (task 3292): `{option, route, context}`. The route is `tasks`, `deep`
/// or `strong`, for an option that changes code.
async fn problem_answer(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((name, key)): Path<(String, String)>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "answer a problem's card")?;
    let route = match b["route"].as_str() {
        None | Some("") => None,
        Some(r) => Some(
            crate::diagproblem::Route::parse(r)
                .ok_or_else(|| fail(StatusCode::BAD_REQUEST, "route is tasks, deep or strong"))?,
        ),
    };
    // The monitors send the option's number, the CLI a number or a label as a string.
    let option = b["option"]
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| b["option"].as_str().map(String::from))
        .unwrap_or_default();
    let context = b["context"].as_str().unwrap_or_default().to_string();
    if option.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "option is required"));
    }
    let d2 = d.clone();
    let answered = d
        .pool
        .run(move || {
            if !key.starts_with("task:")
                && crate::diagproblem::project_of(&key).as_deref() != Some(name.as_str())
            {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    format!("{key} is not a problem of {name}"),
                ));
            }
            crate::diagproblem::answer(&d2, &key, &option, route, &context)
                .map_err(|(s, e)| fail(StatusCode::from_u16(s).unwrap_or(StatusCode::CONFLICT), e))
        })
        .await
        .map_err(pool_err)??;
    let mut v = json!({"ok": true, "said": answered.said});
    if let Some(s) = answered.session {
        v["session"] = json!(s);
    }
    Ok(Json(v))
}

/// `POST /projects/{name}/ci/setup/start`: the open CI setup session of the project, or a new one
/// (task 4596). Only the owner may start a session that files tasks.
async fn ci_setup_start(
    Shared(d): Shared<Arc<Daemon>>,
    Path(name): Path<String>,
    headers: axum::http::HeaderMap,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "start a CI setup session")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::ci_setup::start(&d2, &name, &who))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, e)| fail(code(c), e))
}

/// `POST /projects/{name}/ci/setup/open`: the same conversation again, reopening an ended one.
async fn ci_setup_open(
    Shared(d): Shared<Arc<Daemon>>,
    Path(name): Path<String>,
    headers: axum::http::HeaderMap,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "open a CI setup session")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::ci_setup::open(&d2, &name, &who))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, e)| fail(code(c), e))
}

/// `POST /projects/{name}/ci/setup/connect`: apply the pending `[ci]` proposal of the project's
/// CI setup chat (task 4597). Only the owner.
async fn ci_setup_connect(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(principal): crate::principal::Caller,
    Path(name): Path<String>,
    headers: axum::http::HeaderMap,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "connect CI")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::ci_connect::connect(&d2, &name, &who, &principal))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, e)| fail(code(c), e))
}
