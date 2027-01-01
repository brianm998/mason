// SPDX-License-Identifier: GPL-3.0-or-later

//! The task health badge (#2206): what the daemon knows about a task, gathered for
//! `mason_core::task_badge::badge`. The decision is the pure function's; this module only reads
//! the progress record, the wait, the circling record, the budget and the holds.

use crate::daemon::Daemon;
use crate::rowreads::RowReads;
use mason_core::task_badge::{self as b, HeldIn, Inputs, Quiet, WaitIn};
use mason_core::*;
use mason_engine::World;

/// The wait classes that are a deliberate hold on the queue, not a place in line.
pub fn is_gate(class: &str) -> bool {
    matches!(
        class,
        "cpu"
            | "thermal"
            | "disk-stall"
            | "syspolicyd"
            | "memory"
            | "disk-floor"
            | "base-red"
            | "suite-problem"
    )
}

fn gate_words(class: &str) -> &'static str {
    match class {
        "thermal" => "heat shed",
        "cpu" => "CPU busy",
        "disk-stall" => "build disk slow",
        "syspolicyd" => "macOS checking new programs",
        "memory" => "low free memory",
        "disk-floor" => "low free disk",
        "suite-problem" => "a suite has a machine problem",
        _ => "the base is red",
    }
}

/// The badge of `t` at `now`, as the protocol carries it. `slow` and `typical` are the row's,
/// and `reads` answers what a build of many rows reads once.
#[allow(clippy::too_many_arguments)]
pub(crate) fn of(
    reads: &dyn RowReads,
    d: &Daemon,
    w: &World,
    t: &Task,
    now: u64,
    state_since: u64,
    slow: bool,
    typical: &str,
) -> Option<mason_protocol::TaskBadge> {
    let owner_wait = matches!(t.activity, Activity::Waiting(WaitReason::Owner));
    let owner_wait = owner_wait || crate::views::owner_action_open(d, w, t).is_some();
    if !t.state.is_step() && !owner_wait {
        return None;
    }
    let i = inputs(reads, d, w, t, now, state_since, slow, typical);
    b::badge(&i, now).map(|x| mason_protocol::TaskBadge {
        kind: x.kind,
        level: x.level,
        text: x.text,
        detail: x.detail,
        since_ms: x.since_ms,
        also: x.also,
    })
}

#[allow(clippy::too_many_arguments)]
fn inputs(
    reads: &dyn RowReads,
    d: &Daemon,
    w: &World,
    t: &Task,
    now: u64,
    state_since: u64,
    slow: bool,
    typical: &str,
) -> Inputs {
    let mut i = Inputs::default();
    let project = d.project(t.project);
    let pid = project.map_or("", |p| p.id.as_str());

    // An answered question that waits for other tasks is a hold, not a question.
    let answered = (t.state == State::NeedsAttention)
        .then(|| reads.answered(t.id.0))
        .flatten();
    if (matches!(t.activity, Activity::Waiting(WaitReason::Owner)) && answered.is_none())
        || crate::views::owner_action_open(d, w, t).is_some()
    {
        let why = if crate::views::owner_action_open(d, w, t).is_some() {
            "steps only you can do are waiting"
        } else if crate::task_budget::pending(d, t.id, crate::task_budget::KEY) {
            "its token limit is reached; raise it or cancel"
        } else {
            "a question is waiting for your answer"
        };
        i.needs_you = Some((why.to_string(), state_since));
    }

    // A deliberate hold: the owner's pause, a project pause, a gate on the queue, or a resource
    // whose limit is 0 (this Mac only coordinates).
    let wait = w.waits.get(&t.id);
    let class = wait.map(|x| x.class_name()).unwrap_or_default();
    let step_wait = matches!(t.activity, Activity::Waiting(WaitReason::On(_)));
    if let Some(a) = &answered {
        i.held = Some(HeldIn {
            reason: a.text(),
            since_ms: a.at_ms,
        });
    } else if matches!(t.activity, Activity::Paused) || t.paused {
        i.held = Some(HeldIn {
            reason: "paused by you".into(),
            since_ms: state_since,
        });
    } else if let Some(h) = crate::landing_hold::of(d, t.id) {
        // Set before landing too, so the owner sees it from the start (task 4179).
        i.held = Some(HeldIn {
            reason: h.text(),
            since_ms: h.since_ms,
        });
    } else if step_wait && is_gate(&class) {
        i.held = Some(HeldIn {
            reason: gate_words(&class).into(),
            since_ms: wait.map_or(0, |x| x.since.0),
        });
    } else if step_wait && reads.limit(&class) == Some(0) {
        i.held = Some(HeldIn {
            reason: format!("no {class} slots on this Mac (limit 0)"),
            since_ms: wait.map_or(0, |x| x.since.0),
        });
    } else if t.state.is_step() {
        let what = if t.state == State::Landing {
            crate::attention::What::Landing
        } else {
            crate::attention::What::Step
        };
        if let Some(p) = reads.paused(pid, what) {
            i.held = Some(HeldIn {
                reason: format!("project paused ({})", p.mode),
                since_ms: state_since,
            });
        }
    }

    if t.state.is_step() && matches!(t.activity, Activity::Running) {
        let live = d
            .progress_of_task(t.id)
            .into_iter()
            .rev()
            .find(|p| p.step == t.step);
        if let Some(p) = &live {
            // A task waiting in the landing queue has nothing to say until a batch takes it.
            if p.alive_ms() > 0 && d.landing.queue_place(t.id).is_none() {
                let stale = mason_core::progress::is_stale(now, p.alive_ms(), p.stale_after_ms);
                let samples = if stale && p.stale_after_ms != mason_core::progress::DEFAULT_STALE_MS
                {
                    d.store
                        .history_gaps(pid, &t.step)
                        .map_or(0, |g| g.len() as u32)
                } else {
                    0
                };
                let stall = project.map_or(0, |c| {
                    let def = d
                        .pinned_def(&t.def)
                        .filter(|_| !t.def.is_empty())
                        .unwrap_or_else(|| d.current_def(t.project));
                    let agent = def.step(&t.step).map(|s| s.kind)
                        == Some(mason_definition::StepType::Agent);
                    let x = if agent {
                        c.agent_idle_stop
                    } else {
                        c.kill_after
                    };
                    x.as_millis() as u64
                });
                i.quiet = Some(Quiet {
                    updated_at_ms: p.alive_ms(),
                    stale_after_ms: p.stale_after_ms,
                    samples,
                    doing: if t.state == State::Developing {
                        p.doing_text(now)
                    } else {
                        p.message.clone()
                    },
                    stall_after_ms: stall,
                });
            }
        }
        if slow {
            i.slow = Some(typical.to_string());
        }
        // Circling: the develop step's full checks, or its tokens.
        if t.state == State::Developing {
            if let Some(c) = crate::circling::of_task(d, t.id) {
                i.circling = Some((
                    format!(
                        "the last {} full checks failed on the same {} test(s)",
                        c.runs,
                        c.tests.len()
                    ),
                    c.since_ms,
                ));
            }
        }
        if i.circling.is_none() && t.state == State::Testing {
            let dir = d.task_dir(t.id);
            let last = crate::repeatred::last_red(&dir);
            if !last.is_empty() && crate::repeatred::ran_for(d, t.id, &last).is_some() {
                i.circling = Some((
                    format!(
                        "the test step failed on the same {} test(s) as the time before",
                        last.len()
                    ),
                    state_since,
                ));
            }
        }
        if i.circling.is_none() {
            if let Some(why) = tokens_past_half(d, t) {
                i.circling = Some((why, state_since));
            }
        }
    }

    // A wait in line for a resource (not a gate), against what such waits usually take.
    if step_wait && !is_gate(&class) {
        if let Some(x) = wait {
            i.wait = Some(WaitIn {
                resource: class.clone(),
                since_ms: x.since.0,
                history: d.store.wait_history(pid, &class).unwrap_or_default(),
            });
        }
    }
    i
}

/// The task's tokens past half of the hold limit of task #2171.
fn tokens_past_half(d: &Daemon, t: &Task) -> Option<String> {
    let cfg = &d.cfg.task_budget;
    if cfg.max_fresh_tokens == 0 && cfg.max_total_tokens == 0 {
        return None;
    }
    let (used, lim, _) = crate::task_budget::status(d, t.id);
    let half = |n: u64| n * b::TOKENS_PERCENT / 100;
    let halved = crate::config::TaskBudgetCfg {
        max_sessions: 0,
        max_fresh_tokens: half(lim.max_fresh_tokens),
        max_total_tokens: half(lim.max_total_tokens),
    };
    crate::task_budget::reached(&used, &halved)
        .map(|(what, n, limit)| format!("{n} {what}, past half of its limit of {}", limit * 2))
}
