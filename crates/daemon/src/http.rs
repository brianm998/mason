// SPDX-License-Identifier: GPL-3.0-or-later

//! The loopback HTTP API the CLI talks to. Every handler that touches the
//! store, git or the filesystem runs on the bounded blocking pool, so the
//! event loop never waits on them. (Stage 11 moves the CLI and the monitors
//! onto the protobuf WebSocket; the shapes here are deliberately small.)

use crate::daemon::{now_ms, Daemon};
use crate::pool::PoolError;
use axum::extract::{Path, Query, State as Shared};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use mason_core::*;
use mason_definition::Definition;
use mason_engine::World;
use mason_store::{state_name, StoreError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

type Res = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn fail(code: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (code, Json(json!({"error": msg.into()})))
}

fn pool_err(e: PoolError) -> (StatusCode, Json<Value>) {
    match e {
        PoolError::Busy => fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "the daemon is busy; try again",
        ),
        PoolError::Lost => fail(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

fn store_err(e: StoreError) -> (StatusCode, Json<Value>) {
    match e {
        StoreError::Rejected(mason_engine::ReduceError::BlockerCycle(path)) => fail(
            StatusCode::CONFLICT,
            format!(
                "not allowed: that would make a dependency cycle: {}",
                path.iter()
                    .map(|t| format!("#{}", t.0))
                    .collect::<Vec<_>>()
                    .join(" -> ")
            ),
        ),
        StoreError::Rejected(r) => fail(StatusCode::CONFLICT, format!("not allowed: {r:?}")),
        other => fail(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

pub fn parse_state(s: &str) -> Option<State> {
    State::ALL.into_iter().find(|x| state_name(*x) == s)
}

pub fn activity_text(a: &Activity) -> String {
    match a {
        Activity::Idle => "idle".into(),
        Activity::Running => "running".into(),
        Activity::Paused => "paused".into(),
        Activity::Held(by) => {
            format!(
                "held, blocked by {}",
                by.iter()
                    .map(|t| format!("#{}", t.0))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Activity::Waiting(WaitReason::Slot) => "waiting for a free slot".into(),
        Activity::Waiting(WaitReason::NotBefore(t)) => format!("waiting until {}", t.0),
        Activity::Waiting(WaitReason::Owner) => "waiting for an answer from the owner".into(),
        Activity::Waiting(WaitReason::On(w)) => format!("waiting on {w}"),
    }
}

fn task_json(d: &Daemon, w: &World, t: &Task, detail: bool) -> Value {
    let project = d.project(t.project);
    let mut v = json!({
        "id": t.id.0,
        "project": project.map_or_else(
            || w.projects.get(&t.project).map_or("?".to_string(), |p| p.name.clone()),
            |p| p.id.clone(),
        ),
        "title": t.title,
        "state": state_name(t.state),
        "activity": d.queued_wait_text(w, t).unwrap_or_else(|| activity_text(&t.activity)),
        "landed": t.landed.map(|l| match l { LandedOutcome::Merged => "merged", LandedOutcome::ClosedNoChange => "closed with no change" }),
        "enqueued_at": t.enqueued_at.0,
        "failures": t.failures,
        "step": t.step,
        "route": t.route.map(Route::name),
        "skipped_exploring": t.route.is_some_and(Route::skipped_exploring),
        "explore_returns": t.explore_returns,
    });
    v["can_set_priority"] = json!(t.state.priority_changeable());
    if let Some((m, state, left)) = crate::landing::force_status(d, t.id, now_ms()) {
        v["force"] = json!({
            "state": state, "head": m.head, "at": m.at, "owner": m.owner,
            "expires_at": m.expires_at, "left_ms": left,
        });
    }
    if detail {
        // Every state the task entered, with how long it stayed (the last: until now).
        let now = w.now.0;
        v["states"] = Value::Array(
            t.state_log
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let end = t.state_log.get(i + 1).map_or(now, |n| n.at.0);
                    json!({"state": state_name(m.state), "at": m.at.0,
                           "ms": end.saturating_sub(m.at.0)})
                })
                .collect(),
        );
        // The task health badge, from the same row every view carries (#2206).
        if let Some(b) = crate::views::Ctx::new(d, w).row(t).badge {
            v["badge"] = json!({
                "kind": b.kind, "level": b.level, "text": b.text, "detail": b.detail,
                "since_ms": b.since_ms, "also": b.also,
            });
        }
    }
    if let Some(items) = w.owner_actions.get(&t.id) {
        v["owner_action"] = crate::owneraction::view(d, w, t.id, items);
        v["owner_action_summary"] = json!(crate::owneraction::summary_of(&t.body));
        v["owner_action_closes_at_ms"] = json!(crate::owneraction::closes_at_ms(d, w, t.id));
    }
    if t.state == State::Failed {
        v["retry_to"] = json!(retry_default(&task_def(d, t), t));
        if let Some((done, next)) = crate::autoretry::status(d, t) {
            v["auto_retries"] = json!(done);
            v["next_auto_retry_ms"] = json!(next);
        }
        // A diagnosis session is running: when it started and on what model and effort.
        v["diagnosis_running"] = crate::diagnose::running(d, t.id.0).map_or(
            Value::Null,
            |(at, on)| json!({"started_ms": at, "ran_on": on}),
        );
    }
    // What the recovery entry point decided for this failure or stall (task 1111).
    if let Some(r) = crate::recovery::view(d, t) {
        v["recovery"] = r;
    }
    if detail {
        v["recovery_brief"] = d
            .store
            .recovery_brief(t.id.0)
            .ok()
            .flatten()
            .map_or(Value::Null, |(b, _)| json!(b));
        v["body"] = json!(t.body);
        // A branch handed over with `mason task submit`: from where, by whom, reviewed or not.
        if let Some(branch) = crate::submit::branch_of(d, t.id.0) {
            let o: HashMap<String, String> = d
                .store
                .task_overrides(t.id.0)
                .unwrap_or_default()
                .into_iter()
                .collect();
            v["submitted"] = json!({
                "branch": branch,
                "by": o.get(crate::submit::BY),
                "tip": o.get(crate::submit::TIP),
                "review": o.get(crate::submit::REVIEW).map(String::as_str) != Some("0"),
            });
        }
        let edits = crate::taskedit::history(d, t.id.0);
        if let Some(last) = edits.last() {
            v["edited"] = json!({"count": edits.len(), "at": last["at"], "who": last["who"],
                "reason": last["reason"], "original_title": edits[0]["title"], "original_body": edits[0]["body"]});
        }
        v["triage"] = crate::triage::view(d, t.id.0);
        v["owner_notes"] = json!(crate::ownernotes::list(&d.task_dir(t.id)));
        v["refine"] = crate::refine::view(d, t);
        v["reply_wait"] = crate::replies::view(d, t, crate::daemon::now_ms());
        v["review_findings"] = json!(crate::reviewfindings::lines(&d.task_dir(t.id)));
        v["review_rounds"] = json!(crate::reviewrounds::lines(&d.task_dir(t.id)));
        v["review_cap"] = crate::reviewcap::view(d, t);
        v["task_budget"] = crate::task_budget::view(d, t.id);
        v["blocked"] = json!(crate::jobs::blocked_connections(&d.task_dir(t.id)));
        v["send_backs"] = json!(crate::roundbudget::lines(&d.task_dir(t.id)));
        v["priority"] = json!(format!("{:?}", t.priority).to_lowercase());
        // Where each test step's time went, per suite and phase (#1587).
        v["step_phases"] = json!(d
            .store
            .step_phases(t.id.0)
            .unwrap_or_default()
            .iter()
            .map(|p| json!({
                "run": p.run, "suite": p.suite, "phase": p.phase,
                "start_ms": p.start_ms, "end_ms": p.end_ms,
                "granted": p.granted, "wanted": p.wanted,
            }))
            .collect::<Vec<_>>());
        v["attempts"] = json!(t
            .attempts
            .iter()
            .map(|(s, n)| (state_name(*s).to_string(), json!(n)))
            .collect::<serde_json::Map<_, _>>());
        if let Some(p) = project {
            v["branch"] = json!(p.branch(t.id.0));
            v["worktree"] = json!(p.worktree(&d.cfg, t.id.0).display().to_string());
        }
        v["definition"] = json!(t.def);
        if let Some(r) = d
            .store
            .diagnoses(Some(t.id.0))
            .ok()
            .and_then(|v| v.into_iter().next_back())
            .and_then(|r| serde_json::from_str::<Value>(&r.args).ok())
            .and_then(|a| a["ran_on"].as_str().map(String::from))
        {
            v["diagnosis_ran_on"] = json!(r);
        }
        v["cpu_permille"] = json!(d
            .cpu_reading()
            .by_task
            .get(&t.id.0)
            .map_or(-1, |p| *p as i32));
        v["progress"] = json!({"now_ms": crate::daemon::now_ms(), "runs": progress_runs(d, t.id)});
        v["numbers"] = json!(d
            .number_lines(t)
            .iter()
            .map(|n| json!({
                "kind": n.kind,
                "number": n.number,
                "released": n.released,
                "path": n.path,
                "source": n.source,
            }))
            .collect::<Vec<_>>());
        // The tier and the real model in use (or, before it starts, expected).
        v["model"] = crate::launchview::task_use(d, w, t)
            .map_or(Value::Null, |m| crate::launchview::json_of(&m));
        v["blocked_by"] = json!(t.blockers.iter().map(|b| b.0).collect::<Vec<_>>());
        v["held_by"] = crate::blockers::links_json(d, w, t);
        v["unblock_credit"] = d
            .unblock_credit_line(t.id)
            .map_or(Value::Null, |s| json!(s));
        v["held_line"] = crate::blockers::held_line(w, t).map_or(Value::Null, |s| json!(s));
        // An open diagnosis wait: the task is held until another lands, then retried (#2744).
        if let Some((_, blocker, then)) = d
            .store
            .diagnosis_waits()
            .unwrap_or_default()
            .into_iter()
            .find(|x| x.0 == t.id.0)
        {
            let then: Value = then
                .and_then(|x| serde_json::from_str(&x).ok())
                .unwrap_or(Value::Null);
            v["waits_for"] = json!({
                "task": blocker,
                "then": then,
                "text": format!(
                    "waits for #{blocker} to land{}",
                    crate::diagcause::then_words(&then)
                ),
            });
        }
        v["places"] = json!(crate::place::seen(Some(t.id.0)));
        let now = crate::daemon::now_ms();
        // Every host is read once for both uses below.
        let runs = crate::running::runs(d, w);
        v["running_on"] = json!(crate::views::Ctx::new(d, w)
            .running_on_in(t.id.0, &runs)
            .iter()
            .map(|r| crate::running::run_json(r, now))
            .collect::<Vec<_>>());
        v["run_on"] = crate::place::effective_line(d, t.id.0);
        // The live GitHub runs of its step and of its landing batch, each with a link (#2663).
        v["active_github"] = json!(crate::views::Ctx::new(d, w)
            .row(t)
            .active_github
            .iter()
            .map(|l| json!({"label": l.label, "url": l.url, "kind": l.kind}))
            .collect::<Vec<_>>());
        // A session waiting at a provider limit, and where a move would go (task 1645).
        if let Some(w) = d.provider_waits.get(t.id.0) {
            let mut j = w.json(crate::daemon::now_ms());
            j["move_to"] = crate::moves::offered(d, t.id.0).map_or(Value::Null, |a| json!(a));
            v["waiting_for_provider"] = j;
        }
        // What its agent waits for (#1524): the lines the home page's agent list is made from.
        if let Some(a) = crate::views::Ctx::new(d, w).agent_wait_with(t, &runs) {
            v["agent_wait"] = json!({
                "state": a.state, "summary": a.summary, "detail": a.detail,
                "queue": a.queue, "queue_place": a.queue_place,
                "queue_holders": a.queue_holders, "waited_s": a.waited_s,
                "quiet_s": a.quiet_s, "quiet_long": a.quiet_long,
            });
        }
        if t.state == State::Canceled && t.cancel_keeps_branch {
            v["revive"] = json!(format!(
                "`mason task revive {}` puts it back in the queue with its branch and links; `retry` does not revive a canceled task",
                t.id.0
            ));
        }
        v["blocks"] = json!(w
            .tasks
            .values()
            .filter(|o| o.blockers.contains(&t.id))
            .map(|o| o.id.0)
            .collect::<Vec<_>>());
        v["wait"] = d
            .broker
            .explain_task(t.id)
            .map_or(Value::Null, |w| json!(w));
        // A wait for a node says why, who holds the slots, the place in line and an estimate
        // (#1260); a run waiting in the node executor with no unit has its own line each.
        if let Some(line) = d
            .broker
            .wait_view()
            .tasks
            .get(&t.id.0)
            .and_then(|i| crate::nodewait::line_for(d, i, now))
        {
            v["wait"] = json!(line);
        }
        // An agent that gave its session back for a command of its own names it (1485).
        if let Some((_, line)) = d.own_command_wait(t.id) {
            v["wait"] = json!(line);
        }
        v["node_waits"] = json!(crate::nodewait::waiting_of(d, t.id.0, now));
        v["closing"] = d.store.closing(t.id.0).ok().flatten().map_or(
            Value::Null,
            |(verdict, note)| json!({"verdict": verdict, "note": note}),
        );
        v["debts"] = json!(d
            .store
            .debts(Some(t.id.0), false)
            .unwrap_or_default()
            .iter()
            .map(debt_json)
            .collect::<Vec<_>>());
        v["self_hold"] = d.store.hold(t.id.0).ok().flatten().map_or(
            Value::Null,
            |h| json!({"reasons": h.reasons, "approved_by": h.approved_by, "since": h.at}),
        );
        v["protected_approval"] =
            json!(d.store.protected_approval(t.id.0).ok().flatten().is_some());
        v["holds"] = json!(d
            .project(t.project)
            .and_then(|p| p.self_cfg.as_ref().map(|c| {
                if c.holds == crate::config::Holds::Owner {
                    "owner"
                } else {
                    "review"
                }
            })));
        v["circling"] = crate::circling::of_task(d, t.id).map_or(Value::Null, |c| {
            json!({
                "runs": c.runs, "since_ms": c.since_ms,
                "text": crate::circling::text(d, t.id, &c, crate::daemon::now_ms()),
                "tests": c.tests.iter().map(|e| e.replace('\t', " :: ")).collect::<Vec<_>>(),
            })
        });
        v["failure"] = t.failure.as_ref().map_or(Value::Null, |f| json!(f));
        v["failure_class"] = t.failure_class.map_or(Value::Null, |c| json!(c.name()));
        v["excused"] = json!(crate::basecheck::recorded(&d.task_dir(t.id)));
        v["rule_hits"] = json!(crate::rules::hits(&d.task_dir(t.id)));
        v["host_losses"] = json!(d
            .store
            .host_losses_for_task(t.id.0)
            .unwrap_or_default()
            .iter()
            .map(|l| json!({
                "host": l.host_id, "run": l.run, "step": l.step, "lost_at_ms": l.lost_at_ms,
                "detail": l.detail, "rerun": l.retried,
            }))
            .collect::<Vec<_>>());
        v["question"] = crate::attention::card_of(d, t).map_or(Value::Null, |(c, _)| json!(c.ask));
        v["card"] = crate::attention::card_of(d, t).map_or(Value::Null, |(c, h)| {
            crate::attention::card_json_for(d, t.id, &c, &h)
        });
        let context = crate::context::of_task(d, t.id.0);
        v["steps"] = json!(w
            .step_runs
            .values()
            .filter(|r| r.task == t.id)
            .map(|r| json!({
                "run": r.id.0, "step": state_name(r.step), "name": r.name, "attempt": r.attempt,
                "started_at": r.started_at.0,
                "outcome": r.outcome.map(|o| format!("{o:?}").to_lowercase()),
                "context": context.get(&r.id.0).map(crate::context::RunFill::json),
                "launches": crate::launchview::history(d, r.id.0).iter().map(crate::launchview::json_of).collect::<Vec<_>>(),
                "skills": crate::skills::invoked(&d.task_dir(t.id), r.id.0),
            }))
            .collect::<Vec<_>>());
        // Who ran each step: account, adapter, model as reported, tokens, cost, time (task 1646).
        v["step_providers"] = serde_json::to_value(crate::usage::step_tokens(
            d,
            t.id.0,
            crate::daemon::now_ms() / 1000,
        ))
        .unwrap_or(Value::Null);
        // What each run said it tried and gave up (task 1128), newest first.
        v["tried"] = json!(crate::tried::rounds(&d.task_dir(t.id))
            .iter()
            .map(crate::tried::Round::to_json)
            .collect::<Vec<_>>());
    }
    v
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
                "seq": d2.store.last_seq().unwrap_or(0),
                // Events the start-up reduced to rebuild the world: the tail after a world
                // snapshot, or the whole log when there was none to use.
                "replayed_events": d2.store.replayed_events(),
                "git_spawns": mason_landing::git::spawns_per_minute()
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
                    "confirmed_units": crate::remote::hold_confirmation(crate::daemon::now_ms()).0,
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

async fn list_tasks(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let want = q.get("state").and_then(|s| parse_state(s));
            if q.contains_key("state") && want.is_none() {
                return Err(fail(StatusCode::BAD_REQUEST, "unknown state"));
            }
            let mut tasks: Vec<&Task> = w.tasks.values().filter(|t| want.is_none_or(|s| t.state == s)).collect();
            tasks.sort_by_key(|t| t.id);
            Ok(json!({"tasks": tasks.iter().map(|t| task_json(&d2, &w, t, false)).collect::<Vec<_>>()}))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The `after` field of a filing: a list of task ids.
pub(crate) fn parse_after(v: &Value) -> Result<Vec<TaskId>, String> {
    let Some(list) = v.as_array() else {
        return if v.is_null() {
            Ok(vec![])
        } else {
            Err("after must be a list of task ids".into())
        };
    };
    let mut out: Vec<TaskId> = vec![];
    for x in list {
        let n = x
            .as_u64()
            .ok_or_else(|| format!("after: {x} is not a task id"))?;
        if !out.contains(&TaskId(n)) {
            out.push(TaskId(n));
        }
    }
    Ok(out)
}

/// Every id exists, and none is a task that can never land (so would hold the
/// new one forever). A landed one is already satisfied.
pub fn check_after(d: &Arc<Daemon>, ids: &[TaskId]) -> Result<(), String> {
    let w = d.world().map_err(|e| e.to_string())?;
    for id in ids {
        match w.tasks.get(id) {
            None => return Err(format!("after: no task #{}", id.0)),
            Some(t) if matches!(t.state, State::Canceled | State::Failed) => {
                return Err(format!(
                    "after: task #{} is {} and will never land, so a task after it would be held forever",
                    id.0,
                    state_name(t.state)
                ))
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// Tasks of the project that the body's Coordinate paragraph says to start after, that have not
/// landed and are not in the request's `after`.
fn unlisted_after_hint(d: &Arc<Daemon>, pid: ProjectId, b: &Value) -> Vec<TaskId> {
    let ids = crate::afterhint::body_hint(b["body"].as_str().unwrap_or_default());
    if ids.is_empty() {
        return vec![];
    }
    let listed = parse_after(&b["after"]).unwrap_or_default();
    d.world()
        .map(|w| crate::afterhint::unlanded(&w, pid, &ids, &listed))
        .unwrap_or_default()
}

fn hint_text(ids: &[TaskId]) -> String {
    let list = ids
        .iter()
        .map(|t| format!("#{}", t.0))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "the body says to start after {list}, which has not landed, but the task was filed without --after {}; \
         `mason task block` adds it, or file with --strict-after to refuse",
        ids.iter().map(|t| t.0.to_string()).collect::<Vec<_>>().join(",")
    )
}

async fn add_task(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(caller): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    // A step's agent files as an agent: the `[self]` caps count its filings, and its `explored`
    // is not honoured (#2378). Only the owner, here or on a device, files as the owner.
    let trust = match caller {
        mason_core::access::Principal::Agent { .. } => TrustSource::OwnerAgent,
        _ => TrustSource::Owner,
    };
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let project = b["project"].as_str().unwrap_or_default();
            let Some(pid) = d2.project_id_by_name(project) else {
                return Err(fail(
                    StatusCode::NOT_FOUND,
                    format!(
                        "no project {project:?}; configured: {}",
                        d2.projects()
                            .values()
                            .map(|p| p.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            };
            // An owner-action task is the owner's alone: an agent or outside text is refused.
            if !b["owner_action"].is_null() {
                owner_only(&d2, &who, "file an owner-action task")?;
                let items = crate::owneraction::parse_checklist(&b["owner_action"])
                    .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
                let after = parse_after(&b["after"])
                    .and_then(|ids| check_after(&d2, &ids).map(|()| ids))
                    .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
                let title = b["title"].as_str().unwrap_or_default();
                // The summary opens the body: `summary`, or `body` as `mason task add` sends it.
                let summary = b["summary"]
                    .as_str()
                    .or_else(|| b["body"].as_str())
                    .unwrap_or_default();
                let task = crate::owneraction::file(&d2, pid, title, summary, items, after)
                    .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
                return Ok(json!({"task": task.0}));
            }
            // "Start after #N" in the Coordinate paragraph without `--after N` (#2672).
            let hint = unlisted_after_hint(&d2, pid, &b);
            if b["strict_after"].as_bool().unwrap_or(false) && !hint.is_empty() {
                return Err(fail(StatusCode::BAD_REQUEST, hint_text(&hint)));
            }
            let (task, seq) = file_request(&d2, pid, &b, trust)?;
            let mut r = json!({"task": task, "seq": seq});
            if !hint.is_empty() {
                r["warning"] = json!(hint_text(&hint));
                r["after_hint"] = json!(hint.iter().map(|t| t.0).collect::<Vec<_>>());
            }
            Ok(r)
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// `POST /tasks/submit` (task 2202): a finished hand-made branch becomes a task that starts at
/// the test step. Body: `project`, `branch`, optional `title`, `body`, `review` (false is the
/// owner's alone).
async fn submit_task(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let project = b["project"].as_str().unwrap_or_default();
            let Some(pid) = d2.project_id_by_name(project) else {
                return Err(fail(
                    StatusCode::NOT_FOUND,
                    format!("no project {project:?}"),
                ));
            };
            let req =
                crate::submit::parse_request(&b).map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
            if !req.review {
                owner_only(&d2, &who, "submit a branch without review")?;
            }
            crate::submit::submit(&d2, pid, &req, &who).map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// File one task from an add request (`title`, `body`, `priority`, `proposed`, `after`, ...)
/// with `trust`: every rule of a filing applies. Returns the new task and the event's number.
pub(crate) fn file_request(
    d: &Arc<Daemon>,
    pid: ProjectId,
    b: &Value,
    trust: TrustSource,
) -> Result<(Option<u64>, u64), (StatusCode, Json<Value>)> {
    file_request_guarded(d, pid, b, trust, |d, pid| {
        crate::selfguard::check_filing_as(d, pid, trust)
    })
}

/// [`file_request`] with `guard` in place of selfguard's check for a filing that is not a
/// proposal: a caller whose filings selfguard counts differently (a release setup) passes its own.
pub(crate) fn file_request_guarded(
    d: &Arc<Daemon>,
    pid: ProjectId,
    b: &Value,
    trust: TrustSource,
    guard: impl FnOnce(&Daemon, ProjectId) -> Result<(), String>,
) -> Result<(Option<u64>, u64), (StatusCode, Json<Value>)> {
    // A proposal spends nothing, so only the cooldown refuses it (decision 0046).
    let proposed = b["proposed"].as_bool().unwrap_or(false);
    if proposed {
        crate::selfguard::check_filing_proposal(d, pid)
    } else {
        guard(d, pid)
    }
    .map_err(|e| fail(StatusCode::TOO_MANY_REQUESTS, e))?;
    let title = b["title"].as_str().unwrap_or_default().trim().to_string();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "title must be 1 to 200 characters",
        ));
    }
    let filing = mason_definition::filing::parse(b["body"].as_str().unwrap_or_default());
    mason_definition::filing::refuse_run_on_claim(&filing)
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    // Where its runs go (#699): the owner's choice, written with the filing.
    let run_on = match b["run_on"].as_str() {
        None => None,
        Some(v) => {
            mason_definition::layers::check_override(
                &d.current_def(pid),
                mason_definition::layers::RUN_ON,
                v,
            )
            .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
            Some(v.to_string())
        }
    };
    // Only the owner's own text may claim to be explored already.
    let explored = trust == TrustSource::Owner
        && (b["explored"].as_bool().unwrap_or(false) || filing.explored);
    let body = filing.body;
    if body.len() > 100_000 {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "body is limited to 100,000 bytes",
        ));
    }
    if crate::numbers::stage_of_task(&title, &body).is_none() {
        let room = d.project(pid).is_none_or(|p| d.adhoc_exit_room(p));
        if !room {
            return Err(fail(
                StatusCode::CONFLICT,
                format!(
                    "the range of stage and exit-script numbers for ad-hoc tasks (from {} to {}) is used up; \
                     widening the `s[0-9][0-9][0-9][0-9].sh` glob is a gate change that waits for the owner",
                    d.cfg.adhoc_exit_start,
                    crate::numbers::EXIT_CEILING
                ),
            ));
        }
    }
    let priority = match b["priority"].as_str().unwrap_or("normal") {
        "urgent" => Priority::Urgent,
        "high" => Priority::High,
        "normal" => Priority::Normal,
        "low" => Priority::Low,
        o => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                format!("unknown priority {o:?}"),
            ))
        }
    };
    let after = parse_after(&b["after"])
        .and_then(|ids| check_after(d, &ids).map(|()| ids))
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    let appended = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title,
            body,
            priority,
            trust,
            explored,
            proposed,
            blockers: after,
            not_before: None,
        })
        .map_err(store_err)?;
    let task = appended.effects.iter().find_map(|e| {
        if let Effect::TaskCreated { task } = e {
            Some(task.0)
        } else {
            None
        }
    });
    if let (Some(t), Some(v)) = (task, run_on) {
        d.store
            .set_task_override(t, mason_definition::layers::RUN_ON, &v, "owner", now_ms())
            .map_err(store_err)?;
    }
    Ok((task, appended.seq))
}

// ---- proposals and self-improvement (Part 13) ----

fn owner_only(d: &Daemon, who: &str, what: &str) -> Result<(), (StatusCode, Json<Value>)> {
    if crate::attention::is_owner(d, who) {
        Ok(())
    } else {
        let msg = if who.is_empty() {
            format!("no identity was sent, and only the owner can {what}; pass --as <owner> (or set MASON_AS)")
        } else {
            format!("{who:?} is not the owner's identity; only the owner can {what}")
        };
        Err(fail(StatusCode::FORBIDDEN, msg))
    }
}

fn code(c: u16) -> StatusCode {
    StatusCode::from_u16(c).unwrap_or(StatusCode::BAD_REQUEST)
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

/// File a proposal as the agent of task `task` would: every rule applies, and a refusal is the
/// error. (An agent's own `file_proposal` calls are filed the same way when its step ends.)
async fn proposal_file(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let from = b["task"].as_u64().map(TaskId);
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

async fn task_detail(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            match w.tasks.get(&TaskId(id)) {
                Some(t) => Ok(task_json(&d2, &w, t, true)),
                None => Err(fail(StatusCode::NOT_FOUND, format!("no task #{id}"))),
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The owner's notes on a task's retries (task 988).
async fn owner_notes(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    if !d
        .world()
        .map_err(store_err)?
        .tasks
        .contains_key(&TaskId(id))
    {
        return Err(fail(StatusCode::NOT_FOUND, format!("no task #{id}")));
    }
    Ok(Json(
        json!({"notes": crate::ownernotes::list(&d.task_dir(TaskId(id)))}),
    ))
}

/// The parts of a task's split brief, as the owner left them (`mason task split <id>`).
async fn split_parts_get(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let dir = d.task_dir(TaskId(id));
    crate::refine::split_parts(&dir)
        .map(|(parts, edited)| Json(json!({"parts": parts, "edited": edited})))
        .map_err(|e| fail(StatusCode::CONFLICT, e))
}

/// Keep the owner's edited parts of a split brief; parts marked `drop` go (`--edit`).
async fn split_parts_put(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "edit a split")?;
    let parts = b["parts"].as_array().cloned().unwrap_or_default();
    let d2 = d.clone();
    d.pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            if !matches!(t.state, State::Proposed | State::Deferred) {
                return Err(fail(
                    StatusCode::CONFLICT,
                    format!(
                        "task #{id} is {:?}; only a proposed or deferred task is split",
                        t.state
                    ),
                ));
            }
            crate::refine::save_split_edit(&d2.task_dir(TaskId(id)), &parts)
                .map(|kept| json!({"ok": true, "parts": kept}))
                .map_err(|e| fail(StatusCode::BAD_REQUEST, e))
        })
        .await
        .map_err(pool_err)?
        .map(Json)
}

/// The owner runs refine by hand on a proposed or deferred task, and again (#1749). It runs
/// in the background; manual runs are not counted against `refine_max`.
async fn refine_task(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "refine a task")?;
    let note = b["note"].as_str().map(|s| s.trim().to_string());
    let d2 = d.clone();
    d.pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            if !matches!(t.state, State::Proposed | State::Deferred) {
                return Err(fail(
                    StatusCode::CONFLICT,
                    format!(
                        "task #{id} is {:?}; only a proposed or deferred task is refined",
                        t.state
                    ),
                ));
            }
            if !crate::refine::spawn_manual(&d2, TaskId(id), note) {
                return Err(fail(
                    StatusCode::CONFLICT,
                    format!("task #{id} is being refined already"),
                ));
            }
            Ok(json!({"ok": true, "started": true}))
        })
        .await
        .map_err(pool_err)?
        .map(Json)
}

/// The owner adds a note to a task, imported or not (task 1746). `post` also comments on the
/// task's issue, best effort. The tracker never touches the note store.
async fn owner_note_add(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "add a note to a task")?;
    let text = b["text"].as_str().unwrap_or("").trim().to_string();
    if text.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "the note is empty"));
    }
    let post = b["post"].as_bool().unwrap_or(false);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            if t.state.is_terminal() {
                return Err(fail(
                    StatusCode::CONFLICT,
                    format!("task #{id} is over ({:?})", t.state),
                ));
            }
            crate::ownernotes::append_as(
                &d2.task_dir(TaskId(id)),
                crate::daemon::now_ms(),
                crate::ownernotes::NOTE_STEP,
                &text,
                "owner",
                &who,
            );
            let mut posted = Value::Null;
            if post {
                posted = json!(false);
                if let Some(p) = d2.project(t.project) {
                    let row = d2
                        .store
                        .tracker_items(&p.id)
                        .unwrap_or_default()
                        .into_iter()
                        .find(|r| r.task == id);
                    if let (Some(row), Ok(Some((adapter, _)))) = (row, crate::services::tracker(p))
                    {
                        let item = mason_adapter_api::service::Item {
                            id: String::new(),
                            number: row.number,
                            title: row.title.clone(),
                            body: row.body.clone(),
                            priority: row.priority.clone(),
                            labels: vec![],
                            author: String::new(),
                            open: row.open,
                            is_pr: false,
                            ..Default::default()
                        };
                        match adapter.mirror(&item, &text) {
                            Ok(()) => {
                                posted = json!(true);
                                // The reporter is asked: the task waits for the answer.
                                crate::replies::start_wait(
                                    &d2.task_dir(TaskId(id)),
                                    crate::daemon::now_ms(),
                                );
                            }
                            Err(e) => tracing::warn!(task = id, "posting the note failed: {e}"),
                        }
                    }
                }
            }
            Ok::<Value, (StatusCode, Json<Value>)>(json!({"ok": true, "posted": posted}))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The agent's file edits, per step run (task 1130); `?run=N` for one run.
async fn task_edits(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    if !d
        .world()
        .map_err(store_err)?
        .tasks
        .contains_key(&TaskId(id))
    {
        return Err(fail(StatusCode::NOT_FOUND, format!("no task #{id}")));
    }
    let run = q.get("run").and_then(|r| r.parse().ok());
    Ok(Json(crate::edits::report(&d.task_dir(TaskId(id)), run)))
}

/// Remove them; the owner only.
async fn owner_notes_clear(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    headers: axum::http::HeaderMap,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "clear a task's owner notes")?;
    if !d
        .world()
        .map_err(store_err)?
        .tasks
        .contains_key(&TaskId(id))
    {
        return Err(fail(StatusCode::NOT_FOUND, format!("no task #{id}")));
    }
    let n = crate::ownernotes::clear(&d.task_dir(TaskId(id)));
    Ok(Json(json!({"ok": true, "cleared": n})))
}

/// The owner ticks an owner-action item by hand (`{"item": NAME}`).
async fn owner_action_tick(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "tick an owner-action item")?;
    let item = b["item"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    d.pool
        .run(move || crate::owneraction::tick(&d2, TaskId(id), &item))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({"ok": true})))
}

/// The owner takes the tick of an owner-action item back (`{"item": NAME}`, #2328).
async fn owner_action_untick(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "untick an owner-action item")?;
    let item = b["item"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    d.pool
        .run(move || crate::owneraction::untick(&d2, TaskId(id), &item))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({"ok": true})))
}

/// `POST /tasks/{id}/help` `{"item"?: NAME, "print_prompt"?: bool}`: open the help chat of an
/// owner-action task (task 2250), or return the open one. With `print_prompt` nothing is opened:
/// the answer is the chat's first prompt. Owner only; a code task or a closed one is refused.
async fn owner_action_help(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "open an owner-action help chat")?;
    let item = b["item"].as_str().map(String::from);
    let dry = b["print_prompt"].as_bool() == Some(true);
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            if dry {
                crate::owneraction_help::prompt_for(&d2, TaskId(id), item.as_deref())
                    .map(|p| json!({"prompt": p}))
            } else {
                crate::owneraction_help::open_session(&d2, TaskId(id), item.as_deref(), &who)
            }
        })
        .await
        .map_err(pool_err)?;
    match r {
        Ok(v) => Ok(Json(v)),
        Err((code, msg)) => Err(fail(
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
            msg,
        )),
    }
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

/// The reason a request body gives, when the `x-mason-reason` header (which the intervention
/// already records) did not carry it.
fn body_reason(headers: &axum::http::HeaderMap, body: Option<&Json<Value>>) -> Option<String> {
    let in_header = headers
        .get("x-mason-reason")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty());
    if in_header {
        return None;
    }
    body.and_then(|b| b["reason"].as_str())
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty())
}

async fn cancel(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let extra = body_reason(&headers, body.as_ref());
    let who = who_of(&headers);
    let delete = body.is_some_and(|b| b["delete_branch"].as_bool().unwrap_or(false));
    let d2 = d.clone();
    d.pool
        .run(move || {
            d2.emit(EventKind::Canceled {
                task: TaskId(id),
                delete_branch: delete,
            })
            .map_err(store_err)?;
            if let Some(r) = extra {
                crate::attention::intervene(&d2, "cancel_reason", Some(TaskId(id)), &who, "", &r);
            }
            Ok(())
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true})))
}

/// `POST /tasks/{id}/move` (task 1645): end the wait at a provider limit and start the step
/// again on another account. Body: `{"to": "<account>"}`, or none for the proxy's pick.
async fn move_task(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let to = body.and_then(|b| b["to"].as_str().map(String::from));
    let d2 = d.clone();
    let account = d
        .pool
        .run(move || crate::moves::request(&d2, id, to.as_deref()))
        .await
        .map_err(pool_err)?
        .map_err(|e| (StatusCode::CONFLICT, Json(json!({"error": e}))))?;
    Ok(Json(json!({"ok": true, "to": account})))
}

/// The definition a task runs under.
fn task_def(d: &Daemon, t: &Task) -> Arc<Definition> {
    d.pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project))
}

/// Where a retry that names no step goes: the failed step when the failure was not
/// about the code (s168), otherwise the first developing step.
fn retry_default(def: &Definition, t: &Task) -> String {
    use crate::hostloss::retry_step;
    if let Some(step) = retry_step(t.failure.as_deref(), t.failure_class, &t.step) {
        return step;
    }
    def.first_in(State::Developing)
        .map_or("develop".into(), |s| s.name.clone())
}

/// The task's latest step run (0: it has had none).
pub fn latest_run(w: &World, id: TaskId) -> u64 {
    w.step_runs
        .iter()
        .rev()
        .find(|(_, r)| r.task == id)
        .map_or(0, |(r, _)| r.0)
}

/// Check and emit happen under this, so two retries sent together cannot both pass.
static RETRY_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How a retry asks: where to, which run the caller saw, and whether the daemon itself asks.
#[derive(Default, Clone)]
pub struct RetryAsk {
    pub to: Option<String>,
    pub seen: Option<u64>,
    pub restart: bool,
    /// The daemon retries a failure outside the code by itself (s247).
    pub auto: bool,
    /// A note for the next round's prompt, shown once (s250).
    pub message: Option<String>,
    /// The owner asked for this retry: a landing run that was red for this task is run again
    /// instead of reused (decision 0962). Off for every retry the daemon makes by itself.
    pub forget_red: bool,
    /// The owner is asking, by name. Everything else is an automated actor, which may not
    /// retry a task that is making progress (decision 1447). `restart` is the owner's
    /// confirmation.
    pub owner: bool,
}

/// Forget the cached red landing runs that include `task`, because the owner asked for it to
/// land again (a retry, Land now). Greens stay. Says how many went.
pub fn forget_red_runs(d: &Daemon, task: TaskId) {
    let Ok(w) = d.world() else { return };
    let Some(project) = w
        .tasks
        .get(&task)
        .and_then(|t| d.project(t.project))
        .map(|p| p.id.clone())
    else {
        return;
    };
    drop(w);
    match d.store.forget_red_batch_runs(&project, task.0) {
        Ok(n) => tracing::info!(
            task = task.0,
            project,
            forgotten = n,
            "the owner asked for task #{} to land again: forgot {n} cached red landing run(s)",
            task.0
        ),
        Err(e) => tracing::warn!(task = task.0, "could not forget cached red runs: {e}"),
    }
}

/// Re-enter a step of a task. The one place a `Retried` event is made: the HTTP endpoint and the
/// automatic retry both come here, so both have the same guard against a retry that was already
/// done (`seen`) and the same check-and-emit under one lock.
pub fn retry_task(
    d: &Arc<Daemon>,
    id: u64,
    ask: RetryAsk,
) -> Result<(State, String), (StatusCode, Json<Value>)> {
    let _gate = RETRY_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let w = d.world().map_err(store_err)?;
    let t = w
        .tasks
        .get(&TaskId(id))
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
    let latest = latest_run(&w, TaskId(id));
    if let Some(seen) = ask.seen {
        if seen != latest {
            let now = if t.state.is_step() {
                "running".to_string()
            } else {
                state_name(t.state).to_string()
            };
            return Err(fail(
                StatusCode::CONFLICT,
                format!("already retried (run {latest} is {now})"),
            ));
        }
    }
    // Decided from facts, the same for every caller (decision 1447).
    let actor = if ask.owner {
        mason_core::restart::Actor::Owner {
            confirmed: ask.restart,
        }
    } else {
        mason_core::restart::Actor::Automated
    };
    crate::restartguard::check(d, &w, t, actor).map_err(|why| fail(StatusCode::CONFLICT, why))?;
    if ask.seen.is_none() && t.state.is_step() && !ask.restart {
        return Err(fail(
            StatusCode::CONFLICT,
            format!(
                "task #{id} is not failed (run {latest} is running); send \"restart\": true (`--restart`) to restart the step"
            ),
        ));
    }
    let pinned = task_def(d, t);
    // A retry starts the task over from an earlier step, so it runs the
    // project's definition as it is now (decision 0206), if that has the step.
    let cur = d.current_def(t.project);
    // `to` is a step in the definition, or a category (the first step in it).
    let resolve = |def: &Definition| {
        let name = ask.to.clone().unwrap_or_else(|| retry_default(def, t));
        let found = match def.step(&name) {
            Some(s) => Some((s.category, s.name.clone())),
            None => parse_state(&name).and_then(|c| def.first_in(c).map(|s| (c, s.name.clone()))),
        };
        (name, found)
    };
    let (name, found) = match resolve(&cur) {
        (n, Some(f)) => {
            d.repin_to(TaskId(id), None, &cur);
            (n, Some(f))
        }
        _ => resolve(&pinned),
    };
    let def = pinned;
    let (to, step) = found.ok_or_else(|| {
        let names: Vec<&str> = def.steps.iter().map(|s| s.name.as_str()).collect();
        fail(
            StatusCode::BAD_REQUEST,
            format!(
                "unknown step {name:?}; this task's steps are {}",
                names.join(", ")
            ),
        )
    })?;
    // The note is in place before the step the retry starts reads its prompt.
    if let Some(m) = ask.message.as_deref().filter(|m| !m.trim().is_empty()) {
        let dir = d.task_dir(TaskId(id));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(crate::jobs::RETRY_NOTE), m);
        // The owner's note is also kept for the reviewer and later rounds (task 988); the
        // daemon's own retries and diagnoses are not decisions.
        if !ask.auto {
            crate::ownernotes::append(&dir, crate::daemon::now_ms(), &step, m);
            // The task's directory goes when it lands; the store keeps the note (task 2101).
            let who = d.cfg.owner_names.first().cloned().unwrap_or_default();
            crate::attention::intervene(d, "retry_note", Some(TaskId(id)), &who, &step, m.trim());
        }
    }
    // Before the task can join a batch again, so the batch cannot find the old red.
    if ask.forget_red && !ask.auto {
        forget_red_runs(d, TaskId(id));
    }
    d.emit(EventKind::Retried {
        task: TaskId(id),
        to,
        step: step.clone(),
        auto: ask.auto,
    })
    .map_err(store_err)?;
    Ok((to, step))
}

async fn retry(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(who): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    // An agent inside a step is not the owner, whatever name it sends: the daemon decided that
    // from the run token it presented.
    let agent = matches!(who, mason_core::access::Principal::Agent { .. });
    let owner = !agent && crate::attention::is_owner(&d, &who_of(&headers));
    let ask = RetryAsk {
        to: body
            .as_ref()
            .and_then(|b| b["to"].as_str())
            .map(String::from),
        seen: body.as_ref().and_then(|b| b["seen"].as_u64()),
        restart: body
            .as_ref()
            .and_then(|b| b["restart"].as_bool())
            .unwrap_or(false),
        auto: false,
        message: body
            .as_ref()
            .and_then(|b| b["message"].as_str())
            .map(String::from),
        forget_red: true,
        owner,
    };
    let d2 = d.clone();
    let (to, step) = d
        .pool
        .run(move || retry_task(&d2, id, ask))
        .await
        .map_err(pool_err)??;
    Ok(Json(
        json!({"ok": true, "to": state_name(to), "step": step}),
    ))
}

/// Approve: a proposed task (let it start) or an approval step (let it go on).
/// The diagnoses of a task (s250), newest last.
async fn diagnoses(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let rows = d.store.diagnoses(Some(id)).map_err(store_err)?;
    Ok(Json(json!(rows
        .iter()
        .map(|r| {
            let a: Value = serde_json::from_str(&r.args).unwrap_or(json!({}));
            json!({"id": r.id, "task": r.task, "at": r.at_ms, "verdict": r.verdict,
                   "status": r.status, "args": a, "ran_on": a["ran_on"],
                   "card": serde_json::from_str::<Value>(&r.card).unwrap_or(Value::Null),
                   "failed_at": r.failed_at,
                   "text": crate::diagnose::row_text(r)})
        })
        .collect::<Vec<_>>())))
}

/// Ask for a diagnosis of a failed task (s1048). Owner only; the task must be Failed, within the
/// diagnosis budget, and have none running.
async fn diagnose_now(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "ask for a diagnosis")?;
    let d2 = d.clone();
    d.pool
        .run(move || {
            let latest = {
                let w = d2.world().map_err(store_err)?;
                if !w.tasks.contains_key(&TaskId(id)) {
                    return Err(fail(StatusCode::NOT_FOUND, format!("no task #{id}")));
                }
                latest_run(&w, TaskId(id))
            };
            crate::diagnose::start(&d2, TaskId(id), StepRunId(latest), true)
                .map_err(|e| fail(StatusCode::CONFLICT, e))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true})))
}

/// Apply or dismiss a pending diagnosis the owner chose (s250).
async fn decide_diagnosis(
    Shared(d): Shared<Arc<Daemon>>,
    Path((id, did, what)): Path<(u64, u64, String)>,
) -> Res {
    let d2 = d.clone();
    let said = d
        .pool
        .run(move || {
            let row = d2
                .store
                .diagnoses(Some(id))
                .map_err(store_err)?
                .into_iter()
                .find(|r| r.id == did)
                .ok_or_else(|| {
                    fail(
                        StatusCode::NOT_FOUND,
                        format!("no diagnosis #{did} of task #{id}"),
                    )
                })?;
            match what.as_str() {
                "apply" => {
                    crate::diagnose::apply(&d2, &row).map_err(|e| fail(StatusCode::CONFLICT, e))
                }
                "dismiss" => crate::diagnose::dismiss(&d2, &row)
                    .map(|_| "dismissed".to_string())
                    .map_err(|e| fail(StatusCode::CONFLICT, e)),
                _ => Err(fail(StatusCode::BAD_REQUEST, "apply or dismiss")),
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "said": said})))
}

/// The owner approves (or stops approving) a task's protected file changes in advance (#1714).
async fn approve_protected(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let who = headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let on = body
        .as_ref()
        .and_then(|b| b["on"].as_bool())
        .unwrap_or(true);
    let d2 = d.clone();
    let effect = d
        .pool
        .run(move || {
            crate::selfguard::set_protected_approval(&d2, TaskId(id), on, &who)
                .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "on": on, "effect": effect})))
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

/// A project's nightly-hold lift as clients read it (#2425).
pub fn nightly_lift_json(d: &Daemon, pid: ProjectId, now: u64) -> Value {
    match d.store.nightly_lift(pid.0, now).ok().flatten() {
        Some(l) => json!({"on": true, "by": l.by, "reason": l.reason, "at": l.at,
                          "expires_at": l.expires_at}),
        None => json!({"on": false, "by": null, "reason": null, "at": null, "expires_at": null}),
    }
}

async fn nightly_lift_get(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    let pid = project_of(&d, &name)?;
    Ok(Json(nightly_lift_json(&d, pid, now_ms())))
}

/// `{"hours": 1..24, "reason": "..."}`; owner only.
async fn nightly_lift_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Res {
    let pid = project_of(&d, &name)?;
    let who = who_of(&headers);
    let hours = body.get("hours").and_then(Value::as_u64).ok_or_else(|| {
        fail(
            StatusCode::BAD_REQUEST,
            "say hours: N (1 to 24)".to_string(),
        )
    })?;
    let reason = body
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let d2 = d.clone();
    d.pool
        .run(move || {
            crate::selfguard::set_nightly_lift(&d2, pid, hours, &reason, &who, now_ms())
                .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(nightly_lift_json(&d, pid, now_ms())))
}

async fn nightly_lift_off(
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
            crate::selfguard::end_nightly_lift(&d2, pid, &who).map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    let mut v = nightly_lift_json(&d, pid, now_ms());
    v["was_on"] = json!(was);
    Ok(Json(v))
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

/// The owner waives the weakening refusal for the branch's current diff (#1600).
async fn waive_weakening(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let d2 = d.clone();
    let hash = d
        .pool
        .run(move || {
            crate::selfguard::waive_weakening(&d2, TaskId(id), &who)
                .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "diff_hash": hash})))
}

async fn approve(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    // The diff the owner was shown, if the client says (a monitor does): a hold for
    // another diff is refused, as a stale card is.
    let shown = body
        .as_ref()
        .and_then(|b| b["diff_hash"].as_str())
        .filter(|h| !h.is_empty())
        .map(String::from);
    let who = headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    // The priority the owner chose with the approval (empty: the task keeps its own).
    let chosen = body
        .as_ref()
        .and_then(|b| b["priority"].as_str())
        .filter(|p| !p.is_empty())
        .map(String::from);
    let chosen = chosen
        .map(|n| parse_priority(&n).map(|(p, l)| (p, l, n)))
        .transpose()?;
    // `--explore`: keep exploring even when the task has a refined brief (#1749).
    let explore = body
        .as_ref()
        .and_then(|b| b["explore"].as_bool())
        .unwrap_or(false);
    // `--split`: approve the split a refine brief proposes (#1750).
    let split = body
        .as_ref()
        .and_then(|b| b["split"].as_bool())
        .unwrap_or(false);
    let d2 = d.clone();
    let kids = d
        .pool
        .run(move || {
            if split {
                owner_only(&d2, &who, "approve a split")?;
                return crate::refine::approve_split(&d2, TaskId(id))
                    .map(|k| Some(k.into_iter().map(|t| t.0).collect::<Vec<_>>()))
                    .map_err(|e| fail(StatusCode::CONFLICT, e));
            }
            if let (Some(shown), Ok(Some(h))) = (&shown, d2.store.hold(id)) {
                if h.approved_by.is_none() && &h.diff_hash != shown {
                    return Err(fail(
                        StatusCode::CONFLICT,
                        format!("the change on task #{id} is not the diff you were shown (it is {}); look again before approving", h.diff_hash),
                    ));
                }
            }
            // A self-change held for the owner is approved by the owner's identity alone.
            match crate::selfguard::approve(&d2, TaskId(id), &who) {
                Ok(true) => return Ok(None),
                Ok(false) => {}
                Err((code, msg)) => {
                    return Err(fail(
                        StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
                        msg,
                    ))
                }
            }
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            if matches!(t.state, State::Proposed | State::Deferred) {
                if chosen.is_some() {
                    owner_only(&d2, &who, "choose a priority")?;
                }
                // A task whose current brief says `ready` skips exploring: the brief is written
                // as its plan first, so no step ever sees the task without it (#1749).
                let dir = d2.task_dir(TaskId(id));
                let how = if explore {
                    crate::refine::Approval::Plain
                } else {
                    crate::refine::approval(&dir)
                };
                match how {
                    crate::refine::Approval::Stale => {
                        crate::refine::spawn_manual(&d2, TaskId(id), None);
                        return Err(fail(
                            StatusCode::CONFLICT,
                            format!("the brief on task #{id} is out of date (the issue or its notes changed since); it is being refined again. Approve again when that is done, or approve with --explore"),
                        ));
                    }
                    crate::refine::Approval::Refined => {
                        crate::refine::write_plan(&dir)
                            .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
                        d2.emit(EventKind::ApprovedRefined { task: TaskId(id) })
                            .map_err(store_err)?;
                    }
                    crate::refine::Approval::Plain => {
                        d2.emit(EventKind::Approved { task: TaskId(id) })
                            .map_err(store_err)?;
                    }
                }
                // The same as `task priority` right after the approval.
                if let Some((prio, level, name)) = &chosen {
                    apply_priority(&d2, id, *prio, *level, name)?;
                }
                crate::proposals::note_decision(&d2, id, true, "");
                Ok(None)
            } else {
                crate::jobs::conclude_approval(
                    &d2,
                    TaskId(id),
                    mason_definition::graph::Outcome::Green,
                    "",
                )
                .map(|_| None)
                .map_err(|e| fail(StatusCode::CONFLICT, e))
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "split_into": kids})))
}

/// `defer` (Proposed to Deferred) and `undefer` (back): the owner puts a proposal aside, or
/// takes it up again. Nothing brings it back by itself.
async fn defer_task(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    flip_deferred(d, id, true).await
}

async fn undefer_task(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    flip_deferred(d, id, false).await
}

async fn flip_deferred(d: Arc<Daemon>, id: u64, defer: bool) -> Res {
    let d2 = d.clone();
    d.pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            let (from, ev) = if defer {
                (State::Proposed, EventKind::Deferred { task: TaskId(id) })
            } else {
                (State::Deferred, EventKind::Undeferred { task: TaskId(id) })
            };
            if t.state != from {
                return Err(fail(
                    StatusCode::CONFLICT,
                    format!(
                        "task #{id} is {}, not {}",
                        mason_store::state_name(t.state),
                        mason_store::state_name(from)
                    ),
                ));
            }
            d2.emit(ev).map_err(store_err)?;
            Ok(())
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true})))
}

async fn reject(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let who = headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let reason = body
        .as_ref()
        .and_then(|b| b["reason"].as_str())
        .unwrap_or("no reason given")
        .to_string();
    let extra = body_reason(&headers, body.as_ref());
    let d2 = d.clone();
    d.pool
        .run(move || {
            if let Some(r) = &extra {
                crate::attention::intervene(&d2, "reject_reason", Some(TaskId(id)), &who, "", r);
            }
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            if matches!(t.state, State::Proposed | State::Deferred) {
                d2.emit(EventKind::Rejected { task: TaskId(id) })
                    .map_err(store_err)?;
                crate::proposals::note_decision(&d2, id, false, &reason);
                Ok(())
            } else if d2
                .store
                .hold(id)
                .ok()
                .flatten()
                .is_some_and(|h| h.approved_by.is_none())
            {
                // Rejecting a held self-change cancels the task: the hold loop then
                // sees the run gone and stops waiting.
                if !crate::attention::is_owner(&d2, &who) {
                    return Err(fail(
                        StatusCode::FORBIDDEN,
                        format!("{who:?} is not the owner's identity; only the owner can reject a change to MASON's own rules"),
                    ));
                }
                crate::attention::intervene(&d2, "self_reject", Some(TaskId(id)), &who, &reason, &reason);
                d2.emit(EventKind::Canceled {
                    task: TaskId(id),
                    delete_branch: false,
                })
                .map_err(store_err)?;
                Ok(())
            } else {
                crate::jobs::conclude_approval(
                    &d2,
                    TaskId(id),
                    mason_definition::graph::Outcome::Red,
                    &reason,
                )
                .map_err(|e| fail(StatusCode::CONFLICT, e))
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true})))
}

/// "Explore anyway": exploring after all, before the task starts or after it skipped it.
async fn explore_anyway(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let step = d
        .pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            let def = d2
                .pinned_def(&t.def)
                .filter(|_| !t.def.is_empty())
                .unwrap_or_else(|| d2.current_def(t.project));
            let first = def.first_in(State::Exploring).ok_or_else(|| {
                fail(
                    StatusCode::CONFLICT,
                    "this definition has no exploring step",
                )
            })?;
            d2.emit(EventKind::ExploreAnyway {
                task: TaskId(id),
                step: first.name.clone(),
            })
            .map_err(store_err)?;
            Ok::<_, (StatusCode, Json<Value>)>(first.name.clone())
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "step": step})))
}

/// An override for one task only.
async fn task_override(
    Shared(d): Shared<Arc<Daemon>>,
    crate::principal::Caller(who): crate::principal::Caller,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    local_only_key(&who, b["key"].as_str().unwrap_or_default())?;
    let by = noted_by(&headers, b["owner"].as_str());
    let d2 = d.clone();
    d.pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            let def = d2
                .pinned_def(&t.def)
                .filter(|_| !t.def.is_empty())
                .unwrap_or_else(|| d2.current_def(t.project));
            let (key, value) = (
                b["key"].as_str().unwrap_or_default(),
                b["value"].as_str().unwrap_or_default(),
            );
            if key == mason_definition::layers::RUN_ON {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    "run_on is the owner's choice: use `mason task run-on <id> <mode>|default`",
                ));
            }
            mason_definition::layers::check_override(&def, key, value)
                .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
            d2.store
                .set_task_override(
                    id,
                    key,
                    value,
                    if by.is_empty() { "owner" } else { &by },
                    now_ms(),
                )
                .map_err(store_err)?;
            Ok::<_, (StatusCode, Json<Value>)>(())
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true})))
}

/// `mason task run-on <id> local|remote|favor-local|favor-remote|default` (owner only): where the task's compiles and
/// tests run from the next suite or check on (#699). `default` removes the choice, so the task
/// follows its project's mode, else the global one. A run already in progress is not moved.
async fn task_run_on(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let to = b["to"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    let line = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "choose where a task runs")?;
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            let key = mason_definition::layers::RUN_ON;
            if to == "default" {
                d2.store.clear_task_override(id, key).map_err(store_err)?;
            } else {
                mason_definition::layers::check_override(&d2.current_def(t.project), key, &to)
                    .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
                d2.store
                    .set_task_override(id, key, &to, &who, now_ms())
                    .map_err(store_err)?;
            }
            Ok::<_, (StatusCode, Json<Value>)>(crate::place::effective_line(&d2, id))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "run_on": line})))
}

/// `mason task priority <id> urgent|high|normal|low` (owner only): the task's
/// priority, and with it the place of its waiting resource requests, which keep
/// their arrival time. For a task imported from a tracker the tracker's own
/// `priority:*` label is set too (on its next look), so the next sync does not
/// take the priority back.
async fn task_priority(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let name = b["priority"].as_str().unwrap_or_default().to_string();
    let (prio, level) = parse_priority(&name)?;
    let d2 = d.clone();
    let reranked = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "change a task's priority")?;
            apply_priority(&d2, id, prio, level, &name)
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "reranked": reranked})))
}

/// `GET /tasks/{id}/budget`: what the task's sessions used and its limits (task 2171).
async fn task_budget_get(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::task_budget::view(&d2, TaskId(id)))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// `POST /tasks/{id}/budget` (owner only): double the task's limits; a task held for its budget
/// goes on.
async fn task_budget_raise(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "raise a task's budget")?;
            crate::task_budget::raise(&d2, TaskId(id)).map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// `mason task update-priority <id> urgent|normal` (owner only): whether a landing of the
/// task makes the daemon's own update go at once (#1082).
async fn task_update_priority(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let urgent = match b["priority"].as_str().unwrap_or_default() {
        "urgent" => true,
        "normal" => false,
        other => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                format!("update priority is urgent or normal, not {other:?}"),
            ))
        }
    };
    let d2 = d.clone();
    d.pool
        .run(move || {
            owner_only(&d2, &who, "change a task's update priority")?;
            if !d2
                .world()
                .map_err(store_err)?
                .tasks
                .contains_key(&TaskId(id))
            {
                return Err(fail(StatusCode::NOT_FOUND, format!("no task #{id}")));
            }
            crate::update_plan::mark_task(&d2.cfg.data_dir, id, urgent)
                .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true, "urgent": urgent})))
}

/// `mason task edit` (owner only, task 989): the title and body of a task that has started or
/// failed. The next step reads the new text; one already running keeps its prompt.
async fn task_edit(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "edit a task's text")?;
            crate::taskedit::edit(
                &d2,
                &who,
                id,
                b["title"].as_str(),
                b["body"].as_str(),
                b["reason"].as_str().unwrap_or_default(),
            )
            .map_err(|(c, m)| fail(code(c), m))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

fn parse_priority(name: &str) -> Result<(Priority, u8), (StatusCode, Json<Value>)> {
    Ok(match name {
        "urgent" => (Priority::Urgent, 0u8),
        "high" => (Priority::High, 1),
        "normal" => (Priority::Normal, 2),
        "low" => (Priority::Low, 3),
        other => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                format!("priority must be urgent, high, normal or low, not {other:?}"),
            ))
        }
    })
}

/// Set a task's priority: the event, the tracker row and label, and the rank of its waiting
/// requests. Returns how many requests were re-ranked. The caller has checked who may.
fn apply_priority(
    d2: &Arc<Daemon>,
    id: u64,
    prio: Priority,
    level: u8,
    name: &str,
) -> Result<usize, (StatusCode, Json<Value>)> {
    let w = d2.world().map_err(store_err)?;
    let t = w
        .tasks
        .get(&TaskId(id))
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
    if !t.state.priority_changeable() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("task #{id} is over; its priority cannot change"),
        ));
    }
    d2.emit(EventKind::TrackerEdited {
        task: TaskId(id),
        title: t.title.clone(),
        body: t.body.clone(),
        priority: prio,
    })
    .map_err(store_err)?;
    if let Some(p) = d2.project(t.project) {
        let row = d2
            .store
            .tracker_items(&p.id)
            .unwrap_or_default()
            .into_iter()
            .find(|r| r.task == id);
        if let Some(mut row) = row {
            row.priority = name.to_string();
            d2.store.put_tracker_item(&row).map_err(store_err)?;
            d2.tracker.set_owner_priority(t.project, row.number, name);
        }
    }
    Ok(d2.broker.set_task_priority(TaskId(id), level))
}

fn project_of(d: &Daemon, name: &str) -> Result<ProjectId, (StatusCode, Json<Value>)> {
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

/// The name to record with a change, for display: the one the caller wrote if it wrote one (an
/// override's `owner`, a skip's `owner`), else the derived identity. Only owner-only routes record
/// by this, and it decides nothing.
fn noted_by(h: &axum::http::HeaderMap, said: Option<&str>) -> String {
    match said.filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => who_of(h),
    }
}

/// Who is acting, as the daemon derived it (`principal::rewrite_identity`). The caller's own
/// words (a body field `as`, `owner`) are never authority: they are used only when the request
/// carries no derived identity at all, which happens only for a call made in-process, past no
/// guard.
fn acting(h: &axum::http::HeaderMap, said: Option<&str>) -> String {
    let w = who_of(h);
    if w.is_empty() {
        said.unwrap_or_default().to_string()
    } else {
        w
    }
}

/// The override keys that run a program: only the owner on this Mac sets them.
fn local_only_key(
    who: &mason_core::access::Principal,
    key: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    if matches!(key, "command" | "build") {
        crate::principal::require_local(who, &format!("set the override {key:?}"))
            .map_err(|crate::principal::Refusal(c, m)| fail(c, m))?;
    }
    Ok(())
}

fn who_of(h: &axum::http::HeaderMap) -> String {
    h.get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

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

/// Re-read the project's registration file for tasks admitted from now on.
async fn registration_reload(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    project_of(&d, &name)?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            let r = d2.reload_registration(&name);
            // A hold the reload lifted lets claims go at once.
            d2.admit();
            r
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(match r {
        Ok(changed) if changed.is_empty() => json!({"result": "unchanged"}),
        Ok(changed) => json!({"result": "applied", "changed": changed}),
        Err(errors) => json!({"result": "refused", "errors": errors}),
    }))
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

/// The client a request or a WebSocket hello names, as an intervention records it:
/// `monitor` for the monitors' hello names, else the name itself (`cli`, `mcp`, `agent:7`)
/// reduced to a short plain word, and `unknown` for none. It is a note of what made a
/// change, not an identity: nothing is allowed or refused by it.
pub(crate) fn client_marker(name: &str) -> String {
    if name.starts_with("mason-monitor") {
        return "monitor".into();
    }
    let word: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        .take(40)
        .collect();
    // (A trailing colon would run into the one that starts what changed.)
    let word = word.trim_end_matches(':');
    if word.is_empty() {
        "unknown".into()
    } else {
        word.into()
    }
}

/// What a handler changed, put in its response's extensions for the intervention's detail.
#[derive(Clone)]
struct Changed(String);

/// One pause row, as an intervention's detail names it.
fn pause_text(p: &mason_store::PauseRow) -> String {
    format!(
        "#{} {} for {}, expires {}",
        p.id,
        p.mode,
        if p.project.is_empty() {
            "everything"
        } else {
            &p.project
        },
        mason_core::local_time::date_hm(
            p.expires_at,
            crate::localtime::offset_min_at(p.expires_at)
        )
    )
}

/// What a resume did: the pauses in force that it lifted, then the ids of any rows that had
/// already expired and were only cleared away. Starts with `lifted #` only if it lifted one.
fn lifted_text(rows: &[mason_store::PauseRow], now: u64) -> String {
    let (live, expired): (Vec<_>, Vec<_>) = rows.iter().partition(|p| p.expires_at > now);
    let mut text = if live.is_empty() {
        "lifted nothing".to_string()
    } else {
        let each: Vec<String> = live.into_iter().map(pause_text).collect();
        format!("lifted {}", each.join("; "))
    };
    if !expired.is_empty() {
        let ids: Vec<String> = expired.iter().map(|p| format!("#{}", p.id)).collect();
        text.push_str(&format!("; cleared expired {}", ids.join(", ")));
    }
    text
}

/// How long after a lift `mason pause list` and the monitors still say who did it.
const LAST_LIFT_SHOWN_MS: u64 = 10 * 60_000;

/// The newest resume that lifted a pause, if it was within the last ten minutes.
pub(crate) struct LastLift {
    pub at: u64,
    pub who: String,
    pub via: String,
    pub what: String,
}

pub(crate) fn last_lift(d: &Daemon, now: u64) -> Option<LastLift> {
    d.store
        .interventions(now.saturating_sub(LAST_LIFT_SHOWN_MS))
        .ok()?
        .into_iter()
        .rev()
        .filter(|r| r.kind == "resume")
        .find_map(|r| {
            let (via, what) = r.detail.strip_prefix("/resume via ")?.split_once(": ")?;
            what.starts_with("lifted #").then(|| LastLift {
                at: r.at,
                via: via.to_string(),
                what: what.to_string(),
                who: r.who.clone(),
            })
        })
}

/// Every successful override leaves a record, whichever client made it: the
/// "interventions per landed task" metric counts these (Part 10). Its detail is the path and
/// the client (`/resume via monitor`), then for a pause or a resume what changed.
async fn record_interventions(
    Shared(d): Shared<Arc<Daemon>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let post = req.method() == axum::http::Method::POST;
    let path = req.uri().path().to_string();
    let (who, reason, client, said) = {
        let get = |h: &axum::http::HeaderMap, name: &str| {
            h.get(name).and_then(|v| v.to_str().ok()).map(String::from)
        };
        let h = req.headers();
        (
            get(h, "x-mason-as")
                .unwrap_or_else(|| d.cfg.owner_names.first().cloned().unwrap_or_default()),
            get(h, "x-mason-reason").unwrap_or_default(),
            client_marker(&get(h, "x-mason-client").unwrap_or_default()),
            // What the caller wrote about itself: a note on the record, never authority.
            get(h, "x-mason-display").filter(|s| !s.is_empty()),
        )
    };
    let resp = next.run(req).await;
    if post && resp.status().is_success() {
        if let Some((kind, task)) = override_kind(&path) {
            let mut detail = format!("{path} via {client}");
            if let Some(Changed(what)) = resp.extensions().get::<Changed>() {
                detail = format!("{detail}: {what}");
            }
            if let Some(s) = said.as_deref().filter(|s| *s != who) {
                let s: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
                detail = format!("{detail} (the caller wrote {s:?})");
            }
            let d2 = d.clone();
            let record = move || {
                crate::attention::intervene(&d2, kind, task.map(TaskId), &who, &detail, &reason)
            };
            if matches!(kind, "pause" | "resume") {
                // Written before the answer, so a list asked for next already shows it;
                // then the views are rebuilt with it.
                let _ = d.pool.run(record).await;
                d.poke();
            } else {
                let _ = d.pool.spawn(record);
            }
        }
    }
    resp
}

/// Which override a POST is, and its task. (Answers record themselves.)
fn override_kind(path: &str) -> Option<(&'static str, Option<u64>)> {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    match parts.as_slice() {
        ["tasks", id, what] => {
            let kind = match *what {
                "cancel" => "cancel",
                "move" => "move",
                "retry" => "retry",
                "approve" => "approve",
                "reject" => "reject",
                "defer" => "defer",
                "undefer" => "undefer",
                "explore-anyway" => "explore_anyway",
                "overrides" => "task_override",
                "priority" => "task_priority",
                "skip" => "skip_test",
                "land-now" => "land_now",
                "force" => "force",
                _ => return None,
            };
            Some((kind, id.parse().ok()))
        }
        ["batches", _, "land-now"] => Some(("land_now_batch", None)),
        ["batches", _, "abandon"] => Some(("batch_abandon", None)),
        ["debts", _, "waive"] => Some(("debt_waive", None)),
        ["notices", _, _, "act"] => Some(("notice-act", None)),
        ["pause"] => Some(("pause", None)),
        ["update", "now"] => Some(("update_now", None)),
        ["resources", "gate"] => Some(("gate", None)),
        ["resume"] => Some(("resume", None)),
        ["projects", _, "overrides"] => Some(("override", None)),
        _ => None,
    }
}

fn debt_json(x: &mason_store::DebtRow) -> Value {
    json!({
        "id": x.id, "task": x.task, "project": x.project, "scope": x.scope,
        "reason": x.reason, "owner": x.owner, "deferred": x.deferred,
        "status": x.status, "at": x.at, "how": x.how, "landed": x.landed,
    })
}

/// Force-skip a suite or a step, now or ahead of time. Records a debt.
async fn skip_task(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let all = b["all"].as_bool().unwrap_or(false);
    let scope = match (b["suite"].as_str(), b["step"].as_str(), all) {
        (Some(s), None, false) => format!("suite:{s}"),
        (None, Some(s), false) => format!("step:{s}"),
        (None, None, true) => crate::suites::ALL_TESTS.to_string(),
        _ => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                "name one `suite` or one `step` to skip, or `all` for every test",
            ))
        }
    };
    let (reason, owner) = (
        b["reason"].as_str().unwrap_or_default().to_string(),
        noted_by(&headers, b["owner"].as_str()),
    );
    let deferred = b["deferred"].as_bool().unwrap_or(false);
    let d2 = d.clone();
    let debt = d
        .pool
        .run(move || {
            // A task that has not started is judged by the project's current pipeline, which is
            // the built-in one until the definition has loaded: load it first.
            let unstarted = d2.world().ok().and_then(|w| {
                w.tasks
                    .get(&TaskId(id))
                    .map(|t| (t.project, t.def.is_empty()))
            });
            if let Some((pid, true)) = unstarted {
                // A refused reload keeps the current pipeline, as before.
                let _ = d2.reload_definition(pid);
            }
            crate::suites::skip(&d2, TaskId(id), &scope, &reason, &owner, deferred)
        })
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({"debt": debt})))
}

/// Batches, freezes, queue idle time and what is waiting, per project.
async fn landing_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let projects: Vec<Value> = d2
                .projects()
                .iter()
                .map(|(pid, p)| {
                    json!({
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
                        "running_batches": d2.landing().running_batches(*pid),
                        "queue_idle_ms": d2.landing().idle_ms(*pid),
                        "collecting_for": d2.landing().collecting(*pid),
                        "update_hold": d2.landing().holds_batch_work(*pid),
                    })
                })
                .collect();
            // What each live batch's suites are doing, as the monitor's header says it, and what
            // looks wrong with it, as its badge says (a count past the whole suite, #2258).
            type Shown = (Vec<String>, String, Vec<Value>, Value);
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
                            (b.id, (lines.collect(), warning, links, ci))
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
                    let (lines, warning, links, ci) = suites.remove(&b.id).unwrap_or_default();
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
                    let red_tests = crate::batch_red_tests::read(&d2.store, b.id);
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
                    let step = cur.map(|c| json!({
                        "id": c.id, "name": c.name, "index": c.index, "total": c.total,
                        "round": c.round, "entered_ms": c.entered_ms,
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
                        "step": step, "step_line": step_line, "steps": steps, "ended": ended,
                        "id": b.id, "project": b.project, "phase": b.phase, "tasks": b.tasks,
                        "landed": b.landed, "parked": b.parked, "note": b.note, "head": b.head,
                        "at": b.at, "finished_at": b.finished_at,
                        "suites": lines,
                        "red_tests": red_tests,
                        "suite_runs": crate::batch_suite::read(&d2.store, b.id),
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
            let drain = crate::update::drain_page_line(&d2).map(|l| l.0);
            json!({"projects": projects, "batches": batches, "freezes": freezes, "drain": drain,
                   "runs": crate::place::landing_runs()})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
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
                "phase": s.phase, "target": s.target, "error": s.error, "log": s.log,
                // Where the build ran and how long it took (#1953).
                "build_where": s.build_where, "build_secs": s.build_secs,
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
    if b["now"].as_bool().unwrap_or(false)
        && d.update_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .phase
            == "waiting for landing"
    {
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
    if matches!(
        d.update_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .phase
            .as_str(),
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
            json!({"projects": projects, "holds": holds, "standing_approvals": standing})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// A webhook from GitHub (directly, or through a relay such as `gh webhook
/// forward`). Only a delivery whose signature verifies, under the secret the
/// project names, is acted on, and acting is only to look again now.
async fn github_hook(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Res {
    let sig = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let repo = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v["repository"]["full_name"].as_str().map(String::from))
        .unwrap_or_default();
    let d2 = d.clone();
    let hit = d
        .pool
        .run(move || {
            for (pid, p) in &d2.projects() {
                let Some(t) = &p.services.tracker else {
                    continue;
                };
                if t.repo != repo {
                    continue;
                }
                let Some(secret) = t
                    .webhook_secret
                    .as_deref()
                    .and_then(|r| crate::services::token(r).ok())
                    .and_then(|r| r.read().ok())
                else {
                    continue;
                };
                if mason_adapter_api::webhook::verify(&secret, &body, &sig) {
                    d2.tracker.refresh(*pid);
                    return true;
                }
            }
            false
        })
        .await
        .map_err(pool_err)?;
    if hit {
        Ok(Json(json!({"refreshing": true})))
    } else {
        // Unknown repository, no secret, or a signature that does not verify: all the same answer.
        Err(fail(
            StatusCode::UNAUTHORIZED,
            "the delivery was not verified",
        ))
    }
}

/// Ask the tracker now (what opening a task in a monitor does), and say what it changed.
async fn refresh_tracker(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let _caller = mason_adapter_api::github_budget::as_caller("tracker");
            let w = d2.world().map_err(store_err)?;
            let t = w.tasks.get(&TaskId(id)).ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            let pid = t.project;
            let p = d2.project(pid).ok_or_else(|| fail(StatusCode::NOT_FOUND, "no such project"))?;
            let Some((adapter, cfg)) = crate::services::tracker(p).map_err(|e| fail(StatusCode::BAD_REQUEST, e))? else {
                let cfg = d2.cfg.config_dir.join("projects").join(format!("{}.toml", p.id));
                return Ok(json!({
                    "tracker": false,
                    "config": cfg.display().to_string(),
                    "note": format!("{} has no tracker: nothing is imported from its issues until a [tracker] section is added to {} (see docs/self-hosting.md)", p.id, cfg.display()),
                }));
            };
            d2.tracker.refresh(pid);
            match crate::tracker::poll_once(&d2, pid, adapter.as_ref(), &cfg) {
                // A look that found nothing new (the background poll it woke may just have
                // fetched the listing) says how things stand, not zeros.
                Ok(s) => {
                    let s = if s == crate::tracker::Summary::default() {
                        d2.tracker.standing(pid).unwrap_or(s)
                    } else {
                        s
                    };
                    Ok(json!({"tracker": true, "imported": s.imported, "updated": s.updated, "closed": s.closed, "ignored": s.ignored, "unchanged": s.unchanged, "waiting_slot": s.refused, "adopted": s.adopted}))
                }
                Err(e) => Ok(json!({"tracker": true, "error": e})),
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The intake candidates of every project (or `?project=`): open issues not taken that the
/// owner may want to look at, with why.
async fn intake(Shared(d): Shared<Arc<Daemon>>, Query(q): Query<HashMap<String, String>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let mut out = vec![];
            let mut counts = serde_json::Map::new();
            for (pid, p) in &d2.projects() {
                if q.get("project").is_some_and(|n| *n != p.id) {
                    continue;
                }
                if let Some(r) = d2.tracker.record(*pid) {
                    counts.insert(
                        p.id.clone(),
                        json!({"candidates": r.summary.candidates, "filtered": r.summary.filtered, "dismissed": r.summary.dismissed}),
                    );
                }
                for c in d2.tracker.candidates(*pid) {
                    out.push(json!({
                        "project": p.id, "number": c.number, "title": c.title,
                        "author": c.author, "labels": c.labels, "created_ms": c.created_ms,
                        "updated_ms": c.updated_ms, "url": c.url, "reason": c.reason,
                        "outsider": c.outsider,
                    }));
                }
            }
            json!({"candidates": out, "counts": counts})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// The owner's action on one intake candidate: `take`, `dismiss` or `undismiss`.
/// Body: `{as?: "proposed"|"queued", priority?, reason?, comment?}`. Owner only.
async fn intake_act(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((project, number, act)): Path<(String, u64, String)>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_header(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "act on intake candidates")?;
            let (pid, p) = d2
                .projects()
                .into_iter()
                .find(|(_, p)| p.id == project)
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no project {project:?}")))?;
            let (adapter, cfg) = crate::services::tracker(p)
                .map_err(|e| fail(StatusCode::CONFLICT, e))?
                .ok_or_else(|| {
                    fail(
                        StatusCode::CONFLICT,
                        format!("{project} has no tracker, so it has no intake"),
                    )
                })?;
            let sync = |r: Result<crate::tracker::Summary, String>| match r {
                Ok(s) => json!({"imported": s.imported, "candidates": s.candidates, "dismissed": s.dismissed}),
                Err(e) => json!({"error": e}),
            };
            let conflict = |e: String| fail(StatusCode::CONFLICT, e);
            match act.as_str() {
                "take" => {
                    let as_ = match b["as"].as_str() {
                        None => None,
                        Some("proposed") => Some(crate::config::ImportAs::Proposed),
                        Some("queued") => Some(crate::config::ImportAs::Queued),
                        Some(o) => {
                            return Err(fail(
                                StatusCode::BAD_REQUEST,
                                format!("as must be proposed or queued, not {o:?}"),
                            ))
                        }
                    };
                    let t = crate::intake::take(
                        &d2,
                        pid,
                        adapter.as_ref(),
                        &cfg,
                        number,
                        as_,
                        b["priority"].as_str(),
                        &who,
                    )
                    .map_err(conflict)?;
                    crate::attention::intervene(&d2, "intake_take", None, &who, &format!("{project} #{number}"), "");
                    Ok(json!({"ok": true, "labelled": t.labelled, "label_error": t.label_error, "sync": sync(t.sync)}))
                }
                "dismiss" => {
                    let r = crate::intake::dismiss(
                        &d2,
                        pid,
                        adapter.as_ref(),
                        &cfg,
                        number,
                        b["reason"].as_str().unwrap_or_default(),
                        b["comment"].as_bool().unwrap_or(false),
                        &who,
                    )
                    .map_err(conflict)?;
                    crate::attention::intervene(&d2, "intake_dismiss", None, &who, &format!("{project} #{number}"), b["reason"].as_str().unwrap_or_default());
                    Ok(json!({"ok": true, "sync": sync(r)}))
                }
                "undismiss" => {
                    let r = crate::intake::undismiss(&d2, pid, adapter.as_ref(), &cfg, number, &who)
                        .map_err(conflict)?;
                    Ok(json!({"ok": true, "sync": sync(r)}))
                }
                other => Err(fail(
                    StatusCode::NOT_FOUND,
                    format!("intake {other}? use take, dismiss or undismiss"),
                )),
            }
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// Open issues the tracker has not imported (or whose task was canceled), with why.
async fn pending_issues(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let mut out = vec![];
            for (pid, p) in &d2.projects() {
                if q.get("project").is_some_and(|n| *n != p.id) {
                    continue;
                }
                for w in d2.tracker.pending(*pid) {
                    out.push(json!({"project": p.id, "number": w.number, "title": w.title, "reason": w.reason}));
                }
            }
            json!({"pending": out})
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Tie a live task to an open issue whose task was canceled. Owner only.
async fn relink_task(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let d2 = d.clone();
    d.pool
        .run(move || {
            if !crate::attention::is_owner(&d2, &who) {
                return Err(fail(
                    StatusCode::FORBIDDEN,
                    format!("{who:?} is not the owner's identity; only the owner can link a task to an issue"),
                ));
            }
            let issue = b["issue"].as_u64().filter(|n| *n > 0).ok_or_else(|| {
                fail(StatusCode::BAD_REQUEST, "issue must be an issue number")
            })?;
            let w = d2.world().map_err(store_err)?;
            let t = w
                .tasks
                .get(&TaskId(id))
                .ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("no task #{id}")))?;
            crate::tracker::relink(&d2, t.project, issue, TaskId(id))
                .map_err(|e| fail(StatusCode::CONFLICT, e))?;
            crate::attention::intervene(&d2, "relink", Some(TaskId(id)), &who, "", &format!("issue #{issue}"));
            Ok(())
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"ok": true})))
}

fn who_header(headers: &axum::http::HeaderMap) -> String {
    headers
        .get("x-mason-as")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

fn blocker_ids(v: &Value, what: &str) -> Result<Vec<TaskId>, (StatusCode, Json<Value>)> {
    match v {
        Value::Null => Ok(vec![]),
        Value::Array(a) => a
            .iter()
            .map(|x| {
                x.as_u64().map(TaskId).ok_or_else(|| {
                    fail(
                        StatusCode::BAD_REQUEST,
                        format!("{what}: {x} is not a task id"),
                    )
                })
            })
            .collect(),
        _ => Err(fail(
            StatusCode::BAD_REQUEST,
            format!("{what} must be a list of task ids"),
        )),
    }
}

fn refusal(r: crate::attention::Refusal) -> (StatusCode, Json<Value>) {
    fail(
        StatusCode::from_u16(r.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        r.1,
    )
}

/// Release a task from some or all of its blockers. Owner only.
async fn unblock_task(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let who = who_header(&headers);
    let b = body.map_or(Value::Null, |j| j.0);
    let from = blocker_ids(&b["from"], "from")?;
    let which = if b["all"].as_bool().unwrap_or(false) || from.is_empty() {
        crate::blockers::Which::All
    } else {
        crate::blockers::Which::From(from)
    };
    let d2 = d.clone();
    let msg = d
        .pool
        .run(move || crate::blockers::release(&d2, &who, TaskId(id), which))
        .await
        .map_err(pool_err)?
        .map_err(refusal)?;
    Ok(Json(json!({"ok": true, "message": msg})))
}

/// Add blockers to a task that has not started. Owner only.
async fn block_task(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_header(&headers);
    let after = blocker_ids(&b["after"], "after")?;
    let d2 = d.clone();
    let msg = d
        .pool
        .run(move || crate::blockers::block(&d2, &who, TaskId(id), &after))
        .await
        .map_err(pool_err)?
        .map_err(refusal)?;
    Ok(Json(json!({"ok": true, "message": msg})))
}

/// Put a canceled task whose branch was kept back in the queue. Owner only.
async fn revive_task(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_header(&headers);
    let d2 = d.clone();
    let msg = d
        .pool
        .run(move || crate::blockers::revive(&d2, &who, TaskId(id)))
        .await
        .map_err(pool_err)?
        .map_err(refusal)?;
    Ok(Json(json!({"ok": true, "message": msg})))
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
    let rows = d
        .pool
        .run(move || {
            let rows = d2.store.debts(None, open)?;
            Ok::<_, mason_store::StoreError>(
                rows.iter()
                    .filter(|x| project.is_empty() || x.project == project)
                    .map(|x| {
                        let mut v = debt_json(x);
                        v["no_effect"] = json!(crate::suites::skip_has_no_effect(&d2, x));
                        v
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    Ok(Json(json!({"debts": rows})))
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

/// Pay a debt by running the skipped suite on the base branch now.
async fn debt_run(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::suites::pay(&d2, id))
        .await
        .map_err(pool_err)?;
    match r {
        Ok(m) => Ok(Json(json!({"paid": true, "detail": m}))),
        Err(e) => Ok(Json(json!({"paid": false, "detail": e}))),
    }
}

async fn quarantine_list(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let (rows, ledger, flaky) = d
        .pool
        .run(move || {
            let now = now_ms();
            (
                d2.store.quarantined(now).unwrap_or_default(),
                d2.store.ledger().unwrap_or_default(),
                d2.store
                    .flaky_since(now.saturating_sub(7 * 86_400_000))
                    .unwrap_or_default(),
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

/// Answer a task's open question (or a failed task's diagnosis card). The answer
/// carries the hash of the card the answerer was looking at, and counts only from
/// the owner's identity. `context` is optional: the owner's added words.
async fn answer_task(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let (answer, hash, who) = (
        b["answer"].as_str().unwrap_or_default().to_string(),
        b["hash"].as_str().unwrap_or_default().to_string(),
        acting(&headers, b["as"].as_str()),
    );
    let context = match &b["context"] {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        _ => return Err(fail(StatusCode::BAD_REQUEST, "context is a string")),
    };
    let steps_run = match &b["steps_run"] {
        Value::Null => None,
        v @ Value::Object(_) => Some(v.clone()),
        _ => return Err(fail(StatusCode::BAD_REQUEST, "steps_run is an object")),
    };
    let after = match &b["after"] {
        Value::Null => None,
        v => Some(
            v.as_u64()
                .ok_or_else(|| fail(StatusCode::BAD_REQUEST, "after is a task number"))?,
        ),
    };
    let cancel_wait = b["cancel_wait"].as_bool().unwrap_or(false);
    if after.is_some() && cancel_wait {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "give after or cancel_wait, not both",
        ));
    }
    if after.is_some() && steps_run.is_some() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "steps_run is for an answer given now, not a deferred one",
        ));
    }
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            let context = context.as_deref();
            if cancel_wait {
                return crate::deferred::cancel_wait(&d2, TaskId(id), &who);
            }
            if let Some(blocker) = after {
                return crate::deferred::answer_later(
                    &d2,
                    TaskId(id),
                    &answer,
                    &hash,
                    &who,
                    context,
                    blocker,
                );
            }
            crate::attention::answer_with_steps(
                &d2,
                TaskId(id),
                &answer,
                &hash,
                &who,
                context,
                steps_run.as_ref(),
            )
        })
        .await
        .map_err(pool_err)?;
    match r {
        Ok(text) => Ok(Json(json!({"ok": true, "answer": text}))),
        Err((code, msg)) => Err(fail(
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
            msg,
        )),
    }
}

pub struct LandOverride {
    pub debt: Option<u64>,
    pub in_batch: bool,
    binding: Option<(String, u64)>,
}

/// The marking Land now and force make: the landing flag and, outside a running batch, the debt.
/// Returns the debt and whether the task is in a running batch. The owner's HTTP call and a
/// diagnosis card's `land_now` both come here.
pub fn mark_land_override(
    d: &Arc<Daemon>,
    id: u64,
    kind: &str,
    who: &str,
    reason: &str,
) -> Result<LandOverride, (StatusCode, String)> {
    let store = |e: StoreError| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let w = d.world().map_err(store)?;
    let t = w
        .tasks
        .get(&TaskId(id))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("no task #{id}")))?;
    let project = d.project(t.project).map_or(String::new(), |p| p.id.clone());
    let in_batch = d.landing.in_batch(TaskId(id));
    // Land now on a task in a running batch stops that batch's remaining verification;
    // `now` on a queued task only gives it a batch of its own.
    let flag = match (kind, in_batch) {
        ("force", _) => "force",
        ("land-now", true) => crate::suites::LAND_NOW_RUNNING,
        // A queued task is given a batch of its own that skips the suites as a running batch
        // does: lint, the build floor and the freeze still apply (#2819).
        ("land-now", false) if t.state == State::Landing => crate::suites::LAND_NOW_RUNNING,
        _ => "now",
    };
    // Land now runs the suites again: a red an earlier batch left is not reused.
    if kind == "land-now" && !matches!(t.state, State::Landed | State::Canceled) {
        forget_red_runs(d, TaskId(id));
    }
    // Force is bound to the head the owner saw and ends after `force_ttl` (#2391): a task with
    // no submitted head has nothing to bind to.
    let mut reason = reason.to_string();
    let binding = if flag == "force" {
        if matches!(t.state, State::Landed | State::Canceled) {
            return Err((
                StatusCode::CONFLICT,
                format!("task #{id} is already finished"),
            ));
        }
        let Some(head) = crate::landing::submitted_head(d, t.id) else {
            return Err((
                StatusCode::CONFLICT,
                format!("task #{id} has no submitted head to force: nothing was marked"),
            ));
        };
        let at = now_ms();
        let end = (u128::from(at) + d.cfg.force_ttl.as_millis()).min(i64::MAX as u128) as u64;
        d.store
            .set_force_flag(id, who, &head, at, end)
            .map_err(store)?;
        reason = format!("{reason} [force bound to {head}, until {end} ms]");
        Some((head, end))
    } else {
        None
    };
    let reason = reason.as_str();
    // A mark is for a task that has yet to land.
    if binding.is_none() && !matches!(t.state, State::Landed | State::Canceled) {
        d.store
            .set_landing_flag(id, flag, who, now_ms(), None, None)
            .map_err(store)?;
    }
    // What a running batch skips is recorded, suite by suite, when it lands; no
    // blanket debt then, or the tier would run twice after the merge.
    let debt = if flag == crate::suites::LAND_NOW_RUNNING {
        None
    } else {
        Some(
            d.store
                .add_debt(
                    id,
                    &project,
                    &format!("landing:{}", kind.replace('-', "_")),
                    reason,
                    who,
                    false,
                    now_ms(),
                )
                .map_err(store)?,
        )
    };
    d.landing.wake();
    d.poke();
    Ok(LandOverride {
        debt,
        in_batch,
        binding,
    })
}

/// What Land now will do for a task, said plainly: the freeze, a red batch, the batch it waits
/// for or runs beside, and what still runs (#2819).
pub fn land_now_outcome(d: &Daemon, id: u64, in_batch: bool) -> String {
    let project = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(id)).map(|t| t.project))
        .and_then(|p| d.project(p).map(|p| p.id.clone()))
        .unwrap_or_default();
    let tail = "lint and the build floor still run (on GitHub, waiting for a runner, when no node is free); the stopped suites run after the merge, as debts";
    if let Some(f) = d
        .store
        .freezes()
        .ok()
        .and_then(|v| v.into_iter().find(|f| f.project == project))
    {
        if f.fix_task != Some(id) {
            let fix = f.fix_task.map_or(String::new(), |t| format!(" (fix #{t})"));
            return format!("held: develop is frozen{fix}; only the fix lands");
        }
    }
    let rows = d.store.batches(None, 100_000).unwrap_or_default();
    let open: Vec<_> = rows
        .into_iter()
        .filter(|b| b.project == project && b.finished_at.is_none())
        .collect();
    let mine = |b: &mason_store::BatchRow| {
        b.tasks
            .split(',')
            .any(|x| x.trim().parse::<u64>().ok() == Some(id))
    };
    if let Some(b) = open.iter().find(|b| mine(b)) {
        if matches!(b.phase.as_str(), "red" | "parked") {
            return format!(
                "the batch #{} is red; Land now cannot land it until the split finds the culprit: the green part lands as the split proves it, otherwise wait for the split",
                b.id
            );
        }
    }
    if in_batch {
        return format!(
            "marked; the running landing batch stops its remaining testing and lands; {tail}"
        );
    }
    match open.iter().find(|b| !mine(b)) {
        Some(b) => format!(
            "marked; its own batch skips the suites and does not wait for batch #{} (it runs beside it, from the current base tip); {tail}",
            b.id
        ),
        None => format!("marked; its own batch starts at once and skips the suites; {tail}"),
    }
}

/// Land now (its own batch, without waiting for the window) and force (no
/// verification, past a freeze). Each is recorded as an override and leaves a
/// debt; the landing engine reads the mark when the task is in the queue.
async fn land_override(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((id, kind)): Path<(u64, String)>,
    body: Option<Json<Value>>,
) -> Result<axum::response::Response, (StatusCode, Json<Value>)> {
    let kind = match kind.as_str() {
        "land-now" | "force" => kind,
        _ => return Err(fail(StatusCode::NOT_FOUND, "not found")),
    };
    let reason = body
        .as_ref()
        .and_then(|b| b["reason"].as_str())
        .unwrap_or_default()
        .to_string();
    let who = acting(&headers, body.as_ref().and_then(|b| b["as"].as_str()));
    let d2 = d.clone();
    let kind2 = kind.clone();
    let reason2 = reason.clone();
    let who2 = who.clone();
    let debt = d
        .pool
        .run(move || {
            mark_land_override(&d2, id, &kind2, &who2, &reason2)
                .map_err(|(code, msg)| fail(code, msg))
        })
        .await
        .map_err(pool_err)??;
    let LandOverride {
        debt,
        in_batch,
        binding,
    } = debt;
    let (applied, note) = match (in_batch, kind.as_str()) {
        (_, "land-now") => (true, land_now_outcome(&d, id, in_batch)),
        (true, _) => (
            true,
            "marked; the running landing batch puts it back in the queue to land alone, without verification, at the marked head; the other members are verified as usual, and the debt stays open".to_string(),
        ),
        _ => (
            true,
            "marked; the landing engine acts on it when the task is in the landing step, and the debt stays open".to_string(),
        ),
    };
    // Use the actual write, even if landing has already consumed the mark.
    let mut response = Json(json!({
        "debt": debt, "applied": applied, "note": note,
        "head": binding.as_ref().map(|(head, _)| head),
        "expires_at": binding.as_ref().map(|(_, end)| end),
    }))
    .into_response();
    if let Some((head, end)) = binding {
        response
            .extensions_mut()
            .insert(Changed(format!("force bound to {head}, until {end} ms")));
    }
    Ok(response)
}

/// Land now for a whole batch: flags every member of the running batch.
async fn land_now_batch(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let who = acting(&headers, body.as_ref().and_then(|b| b["as"].as_str()));
    let d2 = d.clone();
    let members = d
        .pool
        .run(move || {
            let row = d2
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
            let w = d2.world().map_err(store_err)?;
            let mut flagged = vec![];
            for t in tasks {
                let Some(task) = w.tasks.get(&TaskId(t)) else {
                    continue;
                };
                if task.state != State::Landing {
                    continue;
                }
                // Queued members too: their batch of one skips the suites (#2819).
                let flag = crate::suites::LAND_NOW_RUNNING;
                forget_red_runs(&d2, TaskId(t));
                d2.store
                    .set_landing_flag(t, flag, &who, now_ms(), None, None)
                    .map_err(store_err)?;
                flagged.push(t);
            }
            d2.landing.wake();
            d2.poke();
            Ok::<_, (StatusCode, Json<Value>)>(flagged)
        })
        .await
        .map_err(pool_err)??;
    if members.is_empty() {
        return Err(fail(
            StatusCode::CONFLICT,
            format!("batch #{id} has no task waiting to land"),
        ));
    }
    Ok(Json(json!({"applied": true, "tasks": members})))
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
            if let Ok(Some(r)) = d2.store.batch_resume(id) {
                let _ = d2.store.put_batch_resume(
                    id,
                    &row.project,
                    &format!("{}abandoned by the owner", crate::reopen::SKIPPED),
                    &r.base,
                    r.slot,
                    now_ms(),
                );
            }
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
                "note": format!(
                    "batch #{id} abandoned ({reason}): its runs are stopped and its tasks go back in the landing queue; the next batch forms on the current base"
                ),
            }))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// `POST /tasks/{id}/session`: what `mason task open` needs, and it changes things: the worktree
/// is added again if it was removed (s1145) and an `open_session` intervention is recorded under
/// the caller's derived identity.
async fn open_session(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            if let Err(e) = crate::worktrees::restore(&d2, TaskId(id)) {
                tracing::warn!(task = id, "the worktree could not be added again: {e}");
            }
            let v = crate::attention::session_for(&d2, TaskId(id));
            if v.is_ok() {
                crate::attention::intervene(&d2, "open_session", Some(TaskId(id)), &who, "", "");
            }
            v
        })
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::NOT_FOUND, e))?;
    Ok(Json(v))
}

/// `GET /tasks/{id}/session`, kept for older monitors: a pure read. It restores nothing and
/// records nothing; with the worktree gone it answers 409.
async fn session_read(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::attention::session_for(&d2, TaskId(id)))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::NOT_FOUND, e))?;
    let gone = v["worktree"]
        .as_str()
        .is_some_and(|w| !std::path::Path::new(w).join(".git").exists());
    if gone {
        return Err(fail(
            StatusCode::CONFLICT,
            "the worktree is gone; open it with POST".to_string(),
        ));
    }
    Ok(Json(v))
}

/// Open the owner's chat session about a task, or return the open one, with the drafted first
/// message while the owner has not written yet (s364). With the step running it asks first: 409
/// and `step_running`, then again with `{"confirm": true}`.
async fn owner_session_open(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<Value>>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "open a session")?;
    let confirm = body
        .as_ref()
        .is_some_and(|b| b.0["confirm"].as_bool() == Some(true));
    let chosen = body.map_or_else(Default::default, |b| {
        crate::usersession::Settings::from_json(&b.0)
    });
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            crate::usersession::open_for_task_with(&d2, TaskId(id), &who, confirm, &chosen)
        })
        .await
        .map_err(pool_err)?;
    match r {
        Ok(o) => {
            let mut v = crate::usersession::session_json_in(&d, &o.session);
            v["draft"] = json!(o.draft);
            v["created"] = json!(o.created);
            Ok(Json(json!({"session": v})))
        }
        Err(crate::usersession::OpenError::StepRunning) => Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "the task's step is running; opening a session beside it needs a confirm",
                "step_running": true,
            })),
        )),
        Err(crate::usersession::OpenError::Other(e)) => Err(fail(StatusCode::NOT_FOUND, e)),
    }
}

/// Open an owner session about one option's owner steps (task 1622), or return the one open.
/// The agent in it advises only; its `revise_steps` stores a new version of the steps.
async fn steps_session_open(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path((task, option)): Path<(u64, usize)>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "open a steps session")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::ownersteps::open_session(&d2, TaskId(task), option, &who))
        .await
        .map_err(pool_err)?;
    match r {
        Ok(v) => Ok(Json(v)),
        Err((code, msg)) => Err(fail(
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
            msg,
        )),
    }
}

/// The open sessions; `?state=all` adds the ended ones and `?task=N` keeps one task's.
async fn owner_sessions_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let all = match q.get("state").map(String::as_str) {
        None | Some("open") => false,
        Some("all") => true,
        Some(other) => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                format!("state is open or all, not {other:?}"),
            ))
        }
    };
    let task: Option<u64> = q.get("task").and_then(|t| t.parse().ok());
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || crate::usersession::list(&d2, all, task))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({
        "sessions": rows.iter().map(|s| crate::usersession::session_json_in(&d, s)).collect::<Vec<_>>(),
    })))
}

/// The accounts a chat can use, with each one's provider, models and effort levels.
async fn owner_session_choices(Shared(d): Shared<Arc<Daemon>>) -> Res {
    Ok(Json(crate::usersession::choices(&d)))
}

/// The pipeline-review chat's default prompt and choice (task 2081).
async fn review_session_draft(Shared(d): Shared<Arc<Daemon>>) -> Res {
    Ok(Json(crate::reviewchat::draft(&d)))
}

/// Open the pipeline-review chat with the owner's choice and prompt, or return the one open
/// (owner only). Nothing is created or sent before this call.
async fn review_session_open(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "open a review chat")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::reviewchat::open(&d2, &who, &b))
        .await
        .map_err(pool_err)?;
    match r {
        Ok((s, created)) => {
            let mut v = crate::usersession::session_json_in(&d, &s);
            v["created"] = json!(created);
            Ok(Json(json!({"session": v})))
        }
        Err((c, msg)) => Err(fail(code(c), msg)),
    }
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

/// `GET /projects/{name}/plan`: the plan a planning session filed, with each task's milestone and
/// state.
async fn project_plan(Shared(d): Shared<Arc<Daemon>>, Path(name): Path<String>) -> Res {
    crate::newproject_plan::project_plan(&d, &name)
        .map(Json)
        .map_err(|(c, e)| fail(code(c), e))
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

/// Change a session's account, model, effort or access between turns (owner only).
async fn owner_session_settings(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "change a session's settings")?;
    let chosen = crate::usersession::Settings::from_json(&b);
    let d2 = d.clone();
    let s = d
        .pool
        .run(move || crate::usersession::settings(&d2, id, &chosen, &who))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(
        json!({"session": crate::usersession::session_json_in(&d, &s)}),
    ))
}

/// Open an ended session again (owner only).
async fn owner_session_reopen(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "reopen a session")?;
    let d2 = d.clone();
    let s = d
        .pool
        .run(move || crate::usersession::reopen(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(
        json!({"session": crate::usersession::session_json_in(&d, &s)}),
    ))
}

/// A session and its messages after `?after=<message id>` (default: all).
async fn owner_session_show(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let after: u64 = q.get("after").and_then(|a| a.parse().ok()).unwrap_or(0);
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || {
            let s = d2.store.owner_session(id)?;
            let m = d2.store.owner_messages(id, after)?;
            Ok::<_, mason_store::StoreError>((s, m))
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    let (Some(s), m) = r else {
        return Err(fail(StatusCode::NOT_FOUND, "no such session"));
    };
    let mut v = crate::usersession::session_json_in(&d, &s);
    v["messages"] = json!(m
        .iter()
        .map(crate::usersession::message_json)
        .collect::<Vec<_>>());
    // The text the agent is writing now (not stored), and what its adapter can do.
    v["partial"] = json!(d
        .owner_partial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
        .unwrap_or_default());
    let d3 = d.clone();
    let p = d
        .pool
        .run(move || crate::usersession::provider_json(&d3, &s))
        .await
        .map_err(pool_err)?;
    v["provider"] = p.as_ref().map_or(Value::Null, |p| p["provider"].clone());
    v["caps"] = p.map_or(Value::Null, |p| p["caps"].clone());
    Ok(Json(json!({"session": v})))
}

async fn owner_session_post(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "write in a session")?;
    let text = b["text"].as_str().unwrap_or_default().to_string();
    // A reply to a question card names the card's row (task 2263).
    let answers = b["answers"].as_u64();
    let d2 = d.clone();
    d.pool
        .run(move || crate::usersession::post_answering(&d2, id, &text, &who, answers))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({"accepted": true})))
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

/// Stop the turn in flight; the session stays open and the next message resumes it.
async fn owner_session_stop(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    owner_only(&d, &who_of(&headers), "stop a turn")?;
    let d2 = d.clone();
    let stopped = d
        .pool
        .run(move || crate::usersession::stop(&d2, id))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({"stopped": stopped})))
}

async fn owner_session_end(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<u64>,
) -> Res {
    let who = who_of(&headers);
    owner_only(&d, &who, "end a session")?;
    let d2 = d.clone();
    d.pool
        .run(move || crate::usersession::end(&d2, id, &who))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({"ended": true})))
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

async fn pause_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Result<axum::response::Response, (StatusCode, Json<Value>)> {
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let mode = b["mode"].as_str().unwrap_or("all").to_string();
    let owner = acting(&headers, b["owner"].as_str());
    let secs = b["for_s"].as_u64().unwrap_or(0);
    let d2 = d.clone();
    let made = d
        .pool
        .run(move || {
            crate::attention::pause(&d2, &project, &mode, &owner, secs)?;
            // The row just made: the newest one with these words.
            let rows = d2.store.pauses(now_ms()).unwrap_or_default();
            Ok::<_, String>(
                rows.into_iter()
                    .rev()
                    .find(|p| p.project == project && p.mode == mode && p.owner == owner),
            )
        })
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
    let mut resp = Json(json!({"ok": true})).into_response();
    if let Some(p) = made {
        resp.extensions_mut()
            .insert(Changed(format!("paused {}", pause_text(&p))));
    }
    Ok(resp)
}

async fn pause_clear(
    Shared(d): Shared<Arc<Daemon>>,
    Json(b): Json<Value>,
) -> Result<axum::response::Response, (StatusCode, Json<Value>)> {
    let project = b["project"].as_str().unwrap_or_default().to_string();
    let mode = b["mode"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || {
            // As `attention::resume`, but keeping the rows, in one write.
            let rows = d2.store.take_pauses(&project, &mode)?;
            // Claims that were held back can go now.
            d2.admit();
            d2.poke();
            Ok::<_, mason_store::StoreError>(rows)
        })
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e.to_string()))?;
    let mut resp = Json(json!({"lifted": rows.len()})).into_response();
    resp.extensions_mut()
        .insert(Changed(lifted_text(&rows, now_ms())));
    Ok(resp)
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

/// Add an account: `{"name": ..., "adapter": ..., "billing": ..., ...}`.
async fn providers_add(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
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
    Json(opts): Json<Value>,
) -> Res {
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
        .pool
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
            let s = crate::provider_stats::view(&d2, now_ms() / 1000, days).ok_or_else(|| {
                fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "the store cannot be read",
                )
            })?;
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

async fn pauses_list(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let (rows, lift) = d
        .pool
        .run(move || {
            let now = now_ms();
            Ok::<_, mason_store::StoreError>((d2.store.pauses(now)?, last_lift(&d2, now)))
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    Ok(Json(json!({
        "pauses": rows.iter().map(|p| json!({
            "project": p.project, "mode": p.mode, "owner": p.owner,
            "since": p.created_at, "expires_at": p.expires_at,
        })).collect::<Vec<_>>(),
        "last_lift": lift.map(|l| json!({
            "at": l.at, "who": l.who, "via": l.via, "what": l.what,
        })),
    })))
}

/// One alert as `/alerts` serves it; `command` is empty unless the alert has one to copy.
pub fn alert_json(a: &mason_store::AlertRow) -> Value {
    json!({
        "key": a.key, "kind": a.kind, "text": a.text, "since": a.since, "cleared_at": a.cleared_at,
        "acked_at": a.acked_at, "reminded_at": a.reminded_at, "command": a.command,
    })
}

async fn alerts_list(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let all = q.get("all").is_some_and(|v| v != "0");
    let d2 = d.clone();
    let rows = d
        .pool
        .run(move || {
            crate::attention::sync_alerts(&d2);
            crate::notify::live_alerts(&d2, !all)
        })
        .await
        .map_err(pool_err)?
        .map_err(store_err)?;
    let unwritable = crate::notify::store_unwritable(&d);
    let mut out = json!({"alerts": rows.iter().map(alert_json).collect::<Vec<_>>()});
    if unwritable {
        out["store_writable"] = json!(false);
        out["note"] = json!(crate::notify::UNWRITABLE_NOTE);
    }
    Ok(Json(out))
}

/// Acknowledge an alert (owner only): its noise stops, it stays visible while its condition holds.
async fn ack_alert_key(d: Arc<Daemon>, key: String, who: Option<String>) -> Res {
    let who = who
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| d.cfg.owner_names.first().cloned().unwrap_or_default());
    owner_only(&d, &who, "acknowledge an alert")?;
    let (d2, k2) = (d.clone(), key.clone());
    let done = d
        .pool
        .run(move || crate::notify::ack(&d2, &k2))
        .await
        .map_err(pool_err)?
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !done {
        return Err(fail(
            StatusCode::NOT_FOUND,
            format!("no live alert {key:?} (it may have cleared)"),
        ));
    }
    let d3 = d.clone();
    let _ = d
        .pool
        .spawn(move || crate::attention::intervene(&d3, "acknowledged", None, &who, &key, ""));
    d.poke();
    Ok(Json(json!({"acknowledged": true})))
}

async fn alert_ack(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Path(key): Path<String>,
    body: Option<Json<Value>>,
) -> Res {
    let who = Some(acting(
        &headers,
        body.as_ref().and_then(|b| b["as"].as_str()),
    ));
    ack_alert_key(d, key, who).await
}

async fn alert_ack_body(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let key = b["key"].as_str().unwrap_or_default().to_string();
    let who = Some(acting(&headers, b["as"].as_str()));
    ack_alert_key(d, key, who).await
}

/// A monitor asks whether it is the one that speaks, and is given what is waiting if so.
async fn announce_claim(Shared(d): Shared<Arc<Daemon>>, Json(b): Json<Value>) -> Res {
    let client = b["client"].as_str().unwrap_or_default().to_string();
    if client.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "a claim names its client"));
    }
    let muted = b["muted"].as_bool().unwrap_or(false);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::notify::claim(&d2, &client, muted))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

async fn notify_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::notify::status(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// The notification settings the Settings page edits (routes, quiet hours, reminders, speech, stall).
async fn notify_settings_get(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::settings::get_notify(&d2))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

/// Change `notify.toml` in place. Owner only; the next notify tick uses it.
async fn notify_settings_set(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(&d, &who_of(&headers), "change notification settings")?;
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::settings::set_notify(&d2, &b))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|(c, m)| fail(code(c), m))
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

async fn notify_test(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    owner_only(
        &d,
        &acting(&headers, b["as"].as_str()),
        "send a test notification",
    )?;
    let channel = b["channel"].as_str().unwrap_or_default().to_string();
    let d2 = d.clone();
    let r = d
        .pool
        .run(move || crate::notify::test(&d2, &channel))
        .await
        .map_err(pool_err)?;
    r.map(Json).map_err(|e| fail(StatusCode::BAD_REQUEST, e))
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
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let now = now_ms();
            crate::introspect::digest(
                &d2,
                project.as_deref(),
                now.saturating_sub(days * 86_400_000),
                now,
            )
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

async fn report(Shared(d): Shared<Arc<Daemon>>, Query(q): Query<HashMap<String, String>>) -> Res {
    let days: u64 = q
        .get("days")
        .and_then(|s| s.parse().ok())
        .unwrap_or(7)
        .max(1);
    let project = q.get("project").cloned();
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::report::report(&d2, project.as_deref(), days))
        .await
        .map_err(pool_err)?;
    Ok(Json(v))
}

async fn schedules_list(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || crate::introspect::health(&d2)["schedules"].clone())
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({"schedules": v})))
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

/// Run a recurring job now: `introspect`, `review` or `<project>/<schedule>`.
async fn schedule_run(
    Shared(d): Shared<Arc<Daemon>>,
    headers: axum::http::HeaderMap,
    Json(b): Json<Value>,
) -> Res {
    let who = who_of(&headers);
    let name = b["name"].as_str().unwrap_or_default().to_string();
    let force = b["force"].as_bool().unwrap_or(false);
    let d2 = d.clone();
    let said = d
        .pool
        .run(move || {
            owner_only(&d2, &who, "run a recurring job")?;
            crate::introspect::run_now_forced(&d2, &name, force)
                .map_err(|e| fail(StatusCode::CONFLICT, e))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(json!({"said": said})))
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

/// Where the machine's CPU goes, by task (proto3 JSON, as the monitors get it).
async fn cpu_usage(Shared(d): Shared<Arc<Daemon>>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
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
    // Another pipeline's work: ranked as pipeline work, never a person's, and
    // `task` is ignored (it names a MASON task).
    if let Some(name) = b["pipeline"].as_str() {
        let o = crate::outside::parse_request(name, b["priority"].as_str(), b["progress"].as_u64())
            .map_err(|e| fail(StatusCode::BAD_REQUEST, e))?;
        let d2 = d.clone();
        let id = d
            .pool
            .run(move || {
                let id = d2.broker.lease_open_outside(&label, &uses, &o);
                d2.broker.lease_set_pid(id, pid);
                d2.broker.lease_set_origin(id, &shown);
                remember_uses(&d2, id, uses);
                id
            })
            .await
            .map_err(pool_err)?;
        return Ok(Json(json!({"id": id})));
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
            let opened =
                d2.broker
                    .lease_open_from(&label, &uses, standing, expected, origin.as_deref());
            let id = opened.id;
            remember_uses(&d2, id, uses);
            d2.broker.lease_set_pid(id, pid);
            d2.broker.lease_set_origin(id, &shown);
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
    Ok(Json(json!({
        "id": opened.id, "rank": opened.rank, "origin": b["origin"],
        "converted": opened.converted,
        "cont_after_s": th.cont_after_ms / 1000, "kill_after_s": th.kill_after_ms / 1000,
    })))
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
            let had = match d2.broker.lease_close_external(id) {
                Ok(had) => had,
                Err(_) => return None,
            };
            forget_uses(&d2, id);
            // An agent that gave its session back for the command takes one before the
            // command returns to it (decision 1485).
            let resume = task.filter(|t| d2.resume_after_run(*t)).map(|t| t.0);
            Some((had, resume, stopped))
        })
        .await
        .map_err(pool_err)?;
    let Some((had, resume, stopped)) = closed else {
        return Err(fail(
            StatusCode::CONFLICT,
            "that lease is not a `mason run` lease; nothing was released",
        ));
    };
    Ok(Json(
        json!({"released": had, "resume_task": resume, "stopped": stopped}),
    ))
}

/// Does the agent of this task hold its session again? A `mason run` waits for it (1485).
async fn agent_resume(Shared(d): Shared<Arc<Daemon>>, Path(task): Path<u64>) -> Res {
    let ready = d.agent_may_continue(TaskId(task));
    Ok(Json(json!({"ready": ready})))
}

/// Render an agent's stream-json journal as readable lines.
fn render_agent(text: &str) -> String {
    let mut out = String::new();
    for l in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else {
            out.push_str(l);
            out.push('\n');
            continue;
        };
        match v["type"].as_str() {
            Some("assistant") => {
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("text") => out.push_str(&format!(
                            "agent: {}\n",
                            b["text"].as_str().unwrap_or_default()
                        )),
                        Some("tool_use") => out.push_str(&format!(
                            "tool: {} {}\n",
                            b["name"].as_str().unwrap_or("?"),
                            b["input"]
                        )),
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if b["type"] == "tool_result" {
                        let t = b["content"][0]["text"].as_str().unwrap_or_default();
                        let flat: String = t.lines().collect::<Vec<_>>().join(" | ");
                        let shown: String = flat.chars().take(500).collect();
                        out.push_str(&format!("result: {shown}\n"));
                    }
                }
            }
            Some("result") => out.push_str(&format!(
                "-- finished: {}\n",
                v["result"].as_str().unwrap_or("")
            )),
            _ => {}
        }
    }
    out
}

/// A host's id with its journal's size and modified time: if none of these
/// changed, `render_logs` would give the same text.
pub type LogStamp = (String, u64, Option<std::time::SystemTime>);

pub fn log_signature(d: &Daemon, task: u64) -> Vec<LogStamp> {
    // Same hosts as `render_logs` (live and moved), found by directory name: no other
    // task's host is opened.
    let mut v: Vec<LogStamp> = crate::hostarchive::task_hosts(&d.cfg, task)
        .into_iter()
        .filter(|h| crate::sweep::parse_host_id(&h.info.id).is_some_and(|(t, _)| t == task))
        .map(|h| {
            let m = std::fs::metadata(h.info.dir.join("journal")).ok();
            (
                h.info.id.clone(),
                m.as_ref().map_or(0, |m| m.len()),
                m.and_then(|m| m.modified().ok()),
            )
        })
        .collect();
    v.sort();
    v
}

pub fn render_logs(d: &Daemon, task: u64) -> String {
    // Live hosts and the ones the sweep moved to `t/<task>/hosts/`.
    let mut hosts: Vec<_> = crate::hostarchive::task_hosts(&d.cfg, task)
        .into_iter()
        .filter_map(|h| {
            crate::sweep::parse_host_id(&h.info.id)
                .filter(|(t, _)| *t == task)
                .map(|(_, r)| (r, h))
        })
        .collect();
    hosts.sort_by(|a, b| (a.0, &a.1.info.id).cmp(&(b.0, &b.1.info.id)));
    let mut out = String::new();
    let mut ruled = None;
    for (run, h) in hosts {
        // Rules that could not be applied (s1152): once, ahead of the run's first host.
        if ruled != Some(run) {
            ruled = Some(run);
            let file = crate::rules::log_file(&d.cfg.task_dir(task), run);
            if let Ok(lines) = std::fs::read_to_string(file) {
                out.push_str(&format!("=== step run {run} (rules) ===\n{lines}"));
            }
        }
        // `t<task>r<run>-test`, `-cmd`, a red test run again (`-test-again<k>`),
        // and the build a test step with `build` runs first (`-build`).
        let what = h.info.id.split_once('-').map_or("", |(_, w)| w);
        let kind =
            if what == "build" || what.starts_with("build-") || what.starts_with("checkbuild") {
                "build"
            } else if what == "test"
                || what == "cmd"
                || what.starts_with("test-again")
                || what.starts_with("cmd-again")
                || what.starts_with("check")
            {
                "test"
            } else {
                "agent"
            };
        let again = what
            .split_once("-again")
            .map_or(String::new(), |(_, k)| format!(", run again ({k})"));
        out.push_str(&format!(
            "=== step run {run} ({kind}{again}) [{}] ===\n",
            h.info.id
        ));
        // Served redacted, whether the host is live or archived (task 2415).
        let raw = mason_core::redact::secrets(&String::from_utf8_lossy(
            &std::fs::read(h.info.dir.join("journal")).unwrap_or_default(),
        ))
        .0;
        out.push_str(&if kind != "agent" {
            raw
        } else {
            render_agent(&raw)
        });
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if out.len() > 400_000 {
            out.push_str("(truncated)\n");
            break;
        }
    }
    out
}

async fn logs(
    Shared(d): Shared<Arc<Daemon>>,
    Path(id): Path<u64>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    let offset: usize = q.get("offset").and_then(|s| s.parse().ok()).unwrap_or(0);
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            if !w.tasks.contains_key(&TaskId(id)) {
                return Err(fail(StatusCode::NOT_FOUND, format!("no task #{id}")));
            }
            let text = render_logs(&d2, id);
            let start = offset.min(text.len());
            let start = (start..=text.len())
                .find(|i| text.is_char_boundary(*i))
                .unwrap_or(text.len());
            Ok(json!({"text": &text[start..], "next": text.len()}))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// The live progress records of a task's open step runs, as JSON: the same figures
/// as the `StepProgress` a monitor is pushed.
fn progress_runs(d: &Daemon, id: TaskId) -> Vec<Value> {
    let fig = |f: &mason_core::progress::Figure| json!({"value": f.value, "source": format!("{:?}", f.source).to_lowercase()});
    d.progress_of_task(id)
        .iter()
        .map(|p| {
            json!({
                "run": p.run, "step": p.step, "unit": p.unit,
                "done": fig(&p.done), "total": fig(&p.total),
                "total_low": p.total_low, "history_samples": p.history_samples,
                "percent": p.percent(),
                "stale_after_ms": p.shown_times().1,
                "message": p.message,
                "output": {"lines": p.output.lines, "bytes": p.output.bytes,
                           "last_output_ms": p.output.last_output_ms},
                "started_ms": p.started_ms, "updated_at_ms": p.shown_times().0,
                "subs": p.subs.iter().map(|s| json!({
                    "name": s.name, "unit": s.unit,
                    "done": fig(&s.done), "total": fig(&s.total),
                    "jobs": s.jobs.as_ref().map(|j| json!({
                        "queued": j.queued, "running": j.running,
                        "succeeded": j.succeeded, "failed": j.failed,
                        "running_names": j.running_names}))})).collect::<Vec<_>>(),
                "todo": p.todo.iter().map(|t| json!({"text": t.text, "status": t.status})).collect::<Vec<_>>(),
                // The agent's checks, each worded as the task page shows it.
                "checks": (0..p.checks.len()).map(|i| json!({
                    "n": p.checks[i].n, "phase": p.checks[i].phase.name(),
                    "text": p.check_line(i, crate::daemon::now_ms())})).collect::<Vec<_>>(),
                // The tokens the step's sessions have used so far; null until one reported.
                "tokens": p.token_total().map(|t| json!({
                    "input": t.input, "output": t.output,
                    "cache_read": t.cache_read, "cache_write": t.cache_write,
                    "cost_usd": t.cost_nano_usd.map(|n| n as f64 / 1e9)})),
            })
        })
        .collect()
}

/// The live progress records of a task's open step runs.
async fn task_progress(Shared(d): Shared<Arc<Daemon>>, Path(id): Path<u64>) -> Res {
    let d2 = d.clone();
    let v = d
        .pool
        .run(move || {
            let w = d2.world().map_err(store_err)?;
            if !w.tasks.contains_key(&TaskId(id)) {
                return Err(fail(StatusCode::NOT_FOUND, format!("no task #{id}")));
            }
            let runs = progress_runs(&d2, TaskId(id));
            Ok(json!({"task": id, "now_ms": crate::daemon::now_ms(), "runs": runs}))
        })
        .await
        .map_err(pool_err)??;
    Ok(Json(v))
}

/// Deliberately blocks the event loop, to prove the watchdog notices.
async fn debug_stall(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    if !d.cfg.debug {
        return Err(fail(StatusCode::NOT_FOUND, "not found"));
    }
    let ms: u64 = q.get("ms").and_then(|s| s.parse().ok()).unwrap_or(800);
    std::thread::sleep(std::time::Duration::from_millis(ms));
    Ok(Json(json!({"blocked_ms": ms})))
}

/// Makes the alert and delivery writes fail, or work again (`?refuse=1` / `?refuse=0`), to show
/// the alerts surviving a store that cannot be written.
async fn debug_store_writes(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    if !d.cfg.debug {
        return Err(fail(StatusCode::NOT_FOUND, "not found"));
    }
    let on = q.get("refuse").is_none_or(|v| v != "0");
    crate::notify::refuse_writes(&d, on);
    Ok(Json(json!({"refuse": on})))
}

/// Holds a project's repository lock for `ms` milliseconds, to show that alerts go on while git
/// work is stuck. With `fetch=1` it holds the project's fetch lock too, as a hung fetch would
/// (since s81 the fetch has a lock of its own, so the repository lock alone stalls no fetch).
/// Returns at once; a thread holds the locks.
async fn debug_hold_repo_lock(
    Shared(d): Shared<Arc<Daemon>>,
    Query(q): Query<HashMap<String, String>>,
) -> Res {
    if !d.cfg.debug {
        return Err(fail(StatusCode::NOT_FOUND, "not found"));
    }
    let ms: u64 = q.get("ms").and_then(|s| s.parse().ok()).unwrap_or(10_000);
    let pid = q
        .get("project")
        .and_then(|n| d.project_id_by_name(n))
        .or_else(|| d.projects().keys().next().copied())
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "no project"))?;
    let lock = d.repo_lock(pid);
    let fetch = (q.get("fetch").map(String::as_str) == Some("1")).then(|| d.fetch_lock(pid));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let _f = fetch
            .as_ref()
            .map(|f| f.lock().unwrap_or_else(|e| e.into_inner()));
        let _ = tx.send(());
        std::thread::sleep(std::time::Duration::from_millis(ms));
    });
    let _ = rx.recv_timeout(std::time::Duration::from_millis(100));
    Ok(Json(json!({"holding_ms": ms})))
}

/// Runs on the blocking pool and waits on the repository lock (debug daemons
/// only): the shape of `reload_definition` and `jobs::cleanup`.
async fn debug_wait_repo(Shared(d): Shared<Arc<Daemon>>) -> Res {
    if !d.cfg.debug {
        return Err(fail(StatusCode::NOT_FOUND, "not found"));
    }
    let pid = d
        .projects()
        .keys()
        .next()
        .copied()
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "no project"))?;
    let d2 = d.clone();
    d.pool
        .run(move || {
            let lock = d2.repo_lock(pid);
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({"waited": true})))
}

/// Every operation of the API, without the socket. The socket runs its
/// commands through this same router, so there is one implementation of each.
pub fn api_router(d: Arc<Daemon>) -> Router {
    Router::new()
        .route("/status", get(status))
        .route("/agents", get(agents))
        .route("/node/status", get(crate::node_serve::local_status))
        .route("/node/pair-code", post(crate::node_serve::issue_code))
        .route("/node/accept", post(crate::node_serve::accept))
        .route("/node/coordinators", get(crate::node_serve::coordinators))
        .route(
            "/node/coordinators/remove",
            post(crate::node_serve::coordinator_remove),
        )
        .route("/node/stop-jobs", post(crate::node_serve::stop_jobs))
        .route("/node/jobs", get(crate::node_serve::jobs))
        .route("/node/doctor", post(crate::node_serve::doctor))
        .route("/nodes", get(crate::nodes::list))
        .route("/nodes/add", post(crate::nodes::add))
        .route("/nodes/update", post(crate::nodes::update))
        .route("/nodes/remove", post(crate::nodes::remove))
        .route("/nodes/use", post(crate::nodes::use_nodes))
        .route("/nodes/settings", post(crate::nodes::settings))
        .route("/nodes/sync", post(crate::nodes::sync))
        .route("/nodes/show", post(crate::nodes::show))
        .route("/lan", get(crate::lan::status))
        .route("/lan/doctor", get(crate::lan_doctor::doctor))
        .route("/pair/codes", post(crate::lan::issue_code))
        .route(
            "/pair/requests/{id}/allow",
            post(crate::pair_request::allow),
        )
        .route("/pair/requests/{id}/deny", post(crate::pair_request::deny))
        .route("/pair/requests/mute", post(crate::pair_request::mute))
        .route("/devices", get(crate::lan::devices))
        .route("/devices/{id}/revoke", post(crate::lan::revoke))
        .route(
            "/devices/self/push",
            post(crate::lan::set_push).delete(crate::lan::clear_push),
        )
        .route("/releases", get(releases_list))
        .route("/releases/last", get(releases_last))
        .route("/releases/last-attempt", get(releases_last_attempt))
        .route("/releases/start", post(releases_start))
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
        .route("/tasks", get(list_tasks).post(add_task))
        .route("/tasks/submit", post(submit_task))
        .route("/tasks/{id}", get(task_detail))
        .route("/tasks/{id}/cancel", post(cancel))
        .route("/tasks/{id}/move", post(move_task))
        .route("/tasks/{id}/tick", post(owner_action_tick))
        .route("/tasks/{id}/untick", post(owner_action_untick))
        .route("/tasks/{id}/help", post(owner_action_help))
        .route("/tasks/{id}/edits", get(task_edits))
        .route("/tasks/{id}/owner-notes", get(owner_notes))
        .route("/tasks/{id}/notes", post(owner_note_add))
        .route("/tasks/{id}/refine", post(refine_task))
        .route(
            "/tasks/{id}/split",
            get(split_parts_get).post(split_parts_put),
        )
        .route("/tasks/{id}/owner-notes/clear", post(owner_notes_clear))
        .route("/tasks/{id}/retry", post(retry))
        .route("/tasks/{id}/diagnose", post(diagnose_now))
        .route("/tasks/{id}/diagnoses", get(diagnoses))
        .route("/tasks/{id}/diagnoses/{did}/{what}", post(decide_diagnosis))
        .route("/tasks/{id}/approve", post(approve))
        .route("/tasks/{id}/waive-weakening", post(waive_weakening))
        .route("/tasks/{id}/approve-protected", post(approve_protected))
        .route("/tasks/{id}/reject", post(reject))
        .route("/tasks/{id}/defer", post(defer_task))
        .route("/tasks/{id}/undefer", post(undefer_task))
        .route("/tasks/{id}/explore-anyway", post(explore_anyway))
        .route("/tasks/{id}/overrides", post(task_override))
        .route("/tasks/{id}/priority", post(task_priority))
        .route(
            "/tasks/{id}/budget",
            get(task_budget_get).post(task_budget_raise),
        )
        .route("/tasks/{id}/update-priority", post(task_update_priority))
        .route("/tasks/{id}/edit", post(task_edit))
        .route("/tasks/{id}/run_on", post(task_run_on))
        .route("/projects/{name}/definition", get(project_definition))
        .route(
            "/projects/{name}/nightly-lift",
            get(nightly_lift_get)
                .post(nightly_lift_set)
                .delete(nightly_lift_off),
        )
        .route(
            "/projects/{name}/testing-pause",
            get(testing_pause_get)
                .post(testing_pause_set)
                .delete(testing_pause_off),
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
        .route(
            "/projects/{name}/overrides",
            get(overrides_list).post(overrides_add),
        )
        .route("/projects/{name}/overrides/remove", post(overrides_remove))
        .route("/tasks/{id}/logs", get(logs))
        .route("/tasks/{id}/progress", get(task_progress))
        .route("/resources", get(resources))
        .route("/cpu", get(cpu_usage))
        .route("/cpu/history", get(cpu_history))
        .route("/disk/history", get(disk_history))
        .route("/disk/worktrees", get(disk_worktrees))
        .route("/disk/clean", post(disk_clean))
        .route("/views/home", get(home_view))
        .route("/views/task_graph", get(task_graph_view))
        .route("/views/landed", get(landed_view))
        .route("/views/timeline", get(timeline_view))
        .route("/targets", get(targets))
        .route("/health", get(health))
        .route("/digest", get(digest))
        .route("/report", get(report))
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
        .route("/tasks/{id}/skip", post(skip_task))
        .route("/tasks/{id}/answer", post(answer_task))
        .route("/tasks/{id}/session", get(session_read).post(open_session))
        .route("/tasks/{id}/owner-session", post(owner_session_open))
        .route(
            "/cards/{task}/{option}/steps-session",
            post(steps_session_open),
        )
        .route("/sessions", get(owner_sessions_list))
        .route("/sessions/choices", get(owner_session_choices))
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
        .route("/newproject/{id}/plan/retry", post(newproject_plan_retry))
        .route("/projects/{name}/plan", get(project_plan))
        .route("/newproject/{id}/steps", get(newproject_steps))
        .route("/newproject/{id}/tasks", get(newproject_tasks))
        .route(
            "/newproject/{id}/tasks/approve",
            post(newproject_tasks_approve),
        )
        .route("/newproject/{id}/tasks/{n}", post(newproject_task_edit))
        .route("/newproject/{id}/steps/{n}", post(newproject_step_mark))
        .route("/sessions/review", post(review_session_open))
        .route("/sessions/review/draft", get(review_session_draft))
        .route("/sessions/{id}", get(owner_session_show))
        .route("/sessions/{id}/messages", post(owner_session_post))
        .route("/sessions/{id}/stop", post(owner_session_stop))
        .route("/sessions/{id}/end", post(owner_session_end))
        .route("/sessions/{id}/settings", post(owner_session_settings))
        .route("/sessions/{id}/reopen", post(owner_session_reopen))
        .route("/health/pipeline", get(health_report))
        .route("/health/check", post(health_check))
        .route("/health/history", get(health_history))
        .route("/batches/{id}/land-now", post(land_now_batch))
        .route("/batches/{id}/abandon", post(abandon_batch))
        .route("/tasks/{id}/{kind}", post(land_override))
        .route("/account/hold", post(account_hold))
        .route("/account/release", post(account_release))
        .route("/llm/policy", get(llm_policy_get).post(llm_policy_set))
        .route("/llm/routing", get(llm_routing_get).post(llm_routing_set))
        .route("/providers", get(providers_list).post(providers_add))
        .route("/providers/adapters", get(providers_adapters))
        .route("/providers/order", post(providers_order))
        .route("/providers/reload", post(providers_reload))
        .route("/providers/{name}", axum::routing::delete(providers_remove))
        .route(
            "/providers/{name}/test",
            get(providers_test_get).post(providers_test_start),
        )
        .route("/providers/{name}/pause", post(provider_pause))
        .route("/providers/{name}/resume", post(provider_resume))
        .route("/projects/{name}/ssh-keys", get(ssh_keys_list))
        .route("/projects/{name}/ssh-key", post(ssh_key_choose))
        .route("/pause", post(pause_set))
        .route("/resume", post(pause_clear))
        .route("/pauses", get(pauses_list))
        .route("/usage", get(usage_status))
        .route("/provider/stats", get(provider_stats))
        .route("/alerts", get(alerts_list))
        .route("/alerts/ack", post(alert_ack_body))
        .route("/alerts/{key}/ack", post(alert_ack))
        .route("/announce/claim", post(announce_claim))
        .route("/notify", get(notify_status))
        .route("/notify/test", post(notify_test))
        .route(
            "/notify/settings",
            get(notify_settings_get).post(notify_settings_set),
        )
        .route("/remote", get(remote_get).post(remote_set))
        .route("/remote/runs", get(remote_runs_get))
        .route(
            "/projects/{name}/settings",
            get(project_settings_get).post(project_settings_set),
        )
        .route("/metrics", get(metrics))
        .route("/demo", get(demo_status))
        .route("/demo/next", post(demo_next))
        .route("/landing", get(landing_status))
        .route("/self", get(self_status))
        .route("/hooks/github", post(github_hook))
        .route("/update", get(update_status).post(update_start))
        .route("/update/ack", post(update_ack))
        .route("/update/takeovers", get(update_takeovers))
        .route("/update/takeovers/{id}", get(update_takeover_show))
        .route("/update/now", post(update_now))
        .route("/update/monitor", post(monitor_update_start))
        .route("/update/monitor/cancel", post(monitor_update_cancel))
        .route("/tasks/{id}/refresh", post(refresh_tracker))
        .route("/tasks/{id}/relink", post(relink_task))
        .route("/tasks/{id}/unblock", post(unblock_task))
        .route("/tasks/{id}/block", post(block_task))
        .route("/tasks/{id}/revive", post(revive_task))
        .route("/pending-issues", get(pending_issues))
        .route("/intake", get(intake))
        .route("/intake/{project}/{number}/{act}", post(intake_act))
        .route("/proposals", get(proposals_list).post(proposal_file))
        .route("/proposals/poll", post(proposals_poll))
        .route("/proposals/held", get(proposals_held))
        .route("/proposals/held/{id}/drop", post(proposals_held_drop))
        .route("/proposals/{task}", get(proposal_show))
        .route("/proposals/{task}/{act}", post(proposal_act))
        .route("/projects/{name}/improve", post(improve_start))
        .route("/debts", get(debts_list))
        .route("/debts/{id}/waive", post(debt_waive))
        .route("/batches", get(batch_history))
        .route("/batches/{id}", get(batch_detail))
        .route("/debts/{id}/run", post(debt_run))
        .route("/quarantine", get(quarantine_list).post(quarantine_add))
        .route("/quarantine/remove", post(quarantine_remove))
        .route("/resources/limit", post(resource_limit))
        .route("/resources/gate", post(resource_gate))
        .route("/leases", post(lease_open))
        .route("/leases/{id}", get(lease_poll))
        .route("/stall/waiting", get(stall_waiting))
        .route("/stall/event", post(stall_event))
        .route("/leases/{id}/release", post(lease_release))
        .route("/agent-resume/{task}", get(agent_resume))
        .route("/debug/stall", post(debug_stall))
        .route("/debug/store-writes", post(debug_store_writes))
        .route("/debug/hold-repo-lock", post(debug_hold_repo_lock))
        .route("/debug/wait-repo", post(debug_wait_repo))
        .layer(axum::middleware::from_fn_with_state(
            d.clone(),
            record_interventions,
        ))
        .with_state(d)
}

/// The whole thing: the API and the client socket.
pub fn router(d: Arc<Daemon>) -> Router {
    api_router(d.clone()).merge(
        Router::new()
            .route("/ws", get(crate::ws::handler))
            .with_state(d),
    )
}

async fn demo_status(Shared(d): Shared<Arc<Daemon>>) -> Res {
    if !d.demo {
        return Err(fail(StatusCode::NOT_FOUND, "not a demo daemon"));
    }
    Ok(Json(json!({
        "position": d.demo_position(),
        "total": crate::demo::checkpoints(),
    })))
}

/// Play the next step of the demo script (demo daemons only).
async fn demo_next(Shared(d): Shared<Arc<Daemon>>) -> Res {
    if !d.demo {
        return Err(fail(StatusCode::NOT_FOUND, "not a demo daemon"));
    }
    let d2 = d.clone();
    let (at, seq) = d
        .pool
        .run(move || {
            let at = d2.demo_next();
            (at, d2.store.last_seq().unwrap_or(0))
        })
        .await
        .map_err(pool_err)?;
    Ok(Json(json!({
        "position": d.demo_position(),
        "total": crate::demo::checkpoints(),
        "advanced": at.is_some(),
        // The store's seq after the step's events: what a client waits to have absorbed.
        "seq": seq,
    })))
}

/// The single-daemon lock, held for the life of the process. The file is
/// opened close-on-exec, so an `exec` (the managed loader, `take_over`) hands
/// it back; the new image takes it again and `ensure_single` retries briefly.
static SINGLE_LOCK: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);

/// Refuse to run if another daemon is already running on this data directory:
/// a kernel `flock` on `daemon.lock`, which a dead daemon can never leave held.
/// Call this *before* opening the store or resuming any work. A repeat call by
/// the holder does nothing.
pub fn ensure_single(cfg: &crate::config::DaemonConfig) -> std::io::Result<()> {
    use std::io::{Read, Seek, Write};
    let mut held = SINGLE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_some() {
        return Ok(());
    }
    std::fs::create_dir_all(&cfg.data_dir)?;
    let path = cfg.data_dir.join("daemon.lock");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        match f.try_lock() {
            Ok(()) => {
                let _ = f.set_len(0);
                let _ = f.rewind();
                let _ = write!(f, "{}", std::process::id());
                *held = Some(f);
                return Ok(());
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                if std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
                let mut text = String::new();
                let _ = f.read_to_string(&mut text);
                let pid = text.trim().parse::<u32>().ok().or_else(|| {
                    std::fs::read_to_string(cfg.info_path())
                        .ok()
                        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                        .and_then(|v| v["pid"].as_u64())
                        .map(|p| p as u32)
                });
                let who = pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("a daemon is already running here{who}"),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Who holds a loopback port, as `pid N (command)`, if `lsof` can say.
fn port_holder(port: u16) -> Option<String> {
    let out = std::process::Command::new("lsof")
        .args(["-nP", "-t", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])
        .output()
        .ok()?;
    let pid = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    let comm = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|c| !c.is_empty());
    Some(match comm {
        Some(c) => format!("pid {pid} ({c})"),
        None => format!("pid {pid}"),
    })
}

/// The message when the port is held by something else: who, and how to change it.
pub fn port_taken_message(port: u16, config_dir: &std::path::Path) -> String {
    let owner = port_holder(port).unwrap_or_else(|| "another process".into());
    format!(
        "port {port} on 127.0.0.1 is taken by {owner}; masond does not pick another port. \
         Stop that process, or choose a different port with --port N or with `[daemon] port = N` in {}",
        config_dir.join("daemon.toml").display()
    )
}

/// Bind loopback, announce ourselves in `daemon.json`, run the watchdog, serve.
pub async fn serve(d: Arc<Daemon>) -> std::io::Result<()> {
    serve_until(d, std::future::pending()).await
}

/// `serve`, stopping gracefully when `shutdown` completes: no new connections, and
/// it returns once the open ones are done (the caller bounds the wait).
pub async fn serve_until(
    d: Arc<Daemon>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    ensure_single(&d.cfg)?;
    let info = d.cfg.info_path();
    let secret = crate::loopback::load_or_create(&d.cfg.data_dir)?;
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", d.cfg.port)).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(std::io::Error::new(
                e.kind(),
                port_taken_message(d.cfg.port, &d.cfg.config_dir),
            ))
        }
        Err(e) => return Err(e),
    };
    let port = listener.local_addr()?.port();
    let lan_port = if d.cfg.lan.enabled {
        Some(crate::lan::start(d.clone()).await?)
    } else {
        None
    };
    let node_port = if d.cfg.node.serve {
        Some(crate::node_serve::start(d.clone()).await?)
    } else {
        None
    };
    crate::nodes::start(&d);
    let tmp = info.with_extension("tmp");
    let mut announce = json!({"pid": std::process::id(), "port": port, "started_ms": now_ms()});
    if let (Some(p), Some(i)) = (node_port, d.node.info()) {
        announce["node_port"] = json!(p);
        announce["node_fingerprint"] = json!(i.fingerprint);
    }
    if let (Some(p), Some(i)) = (lan_port, d.lan.info()) {
        announce["lan_port"] = json!(p);
        announce["lan_fingerprint"] = json!(i.fingerprint);
    }
    std::fs::write(&tmp, announce.to_string())?;
    std::fs::rename(&tmp, &info)?;
    tokio::spawn(crate::watchdog::run(d.clone()));
    tracing::info!(port, "masond listening on loopback");
    let again = d.clone();
    let lifecycle = d.shutdown.clone();
    let guard = Arc::new(crate::loopback::Guard {
        secret: (!d.demo).then_some(secret),
        port,
        path: crate::loopback::secret_path(&d.cfg.data_dir),
        daemon: d.clone(),
    });
    let app = router(d).layer(axum::middleware::from_fn_with_state(
        guard,
        crate::loopback::guard,
    ));
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = shutdown => {}
                _ = lifecycle.notified() => {}
            }
            again.shut_down();
        })
        .await
}
