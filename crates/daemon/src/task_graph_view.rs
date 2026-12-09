// SPDX-License-Identifier: GPL-3.0-or-later

//! The task graph view (#2091): the daemon gathers the facts of every task and hands them to
//! `mason_core::task_graph::layout`, which does the placing and the colouring.

use crate::views::{is_waiting, sort_queued, Ctx};
use mason_core::task_graph::{self, GraphTask};
use mason_core::{State, TaskId};
use mason_protocol::{GraphBand, GraphEdge, GraphNode, GraphZone, TaskGraphView};
use std::collections::HashMap;

/// The graph of the tasks of `project` (empty: all), within the subscription's `Ctx::projects`.
pub fn task_graph(ctx: &Ctx, project: &str) -> TaskGraphView {
    let selected: Vec<String> = if project.is_empty() {
        ctx.projects.clone()
    } else if ctx.projects.is_empty() || ctx.projects.iter().any(|p| p == project) {
        vec![project.to_string()]
    } else {
        // Both filters apply, and they share no project.
        return TaskGraphView {
            project: project.to_string(),
            ..Default::default()
        };
    };
    let in_scope = |t: &mason_core::Task| {
        let name = ctx
            .w
            .projects
            .get(&t.project)
            .map_or("?", |p| p.name.as_str());
        selected.is_empty() || selected.iter().any(|p| p == name)
    };

    // Queue order: 0 is the task the daemon admits next.
    let mut queued: Vec<&mason_core::Task> = ctx
        .w
        .tasks
        .values()
        .filter(|t| t.state == State::Queued && !ctx.needs_you(t) && in_scope(t))
        .collect();
    sort_queued(&mut queued, |t| ctx.d.queued_rank(t));
    let queue_pos: HashMap<TaskId, u64> = queued
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id, i as u64))
        .collect();
    // Landing position: 0 the running batch, 1 the next to land.
    let landing_pos: HashMap<u64, u64> = ctx
        .landing_items("")
        .into_iter()
        .map(|l| {
            (
                l.task,
                if l.status == "in_batch" {
                    0
                } else {
                    u64::from(l.position)
                },
            )
        })
        .collect();
    let stuck = ctx
        .d
        .health_stuck
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let tasks: Vec<GraphTask> = ctx
        .w
        .tasks
        .values()
        .map(|t| {
            let scoped = in_scope(t);
            let attention = scoped && ctx.needs_you(t);
            let live = matches!(
                t.state,
                State::Queued
                    | State::Exploring
                    | State::Developing
                    | State::Testing
                    | State::Review
                    | State::Landing
                    | State::NeedsAttention
            );
            let waiting = is_waiting(t);
            let text = if !scoped {
                String::new()
            } else if t.state == State::Failed {
                one_line(t.failure.as_deref().unwrap_or("failed"))
            } else if attention {
                if t.state == State::NeedsAttention {
                    one_line(t.failure.as_deref().unwrap_or("needs your attention"))
                } else {
                    "waits for your approval".to_string()
                }
            } else if live && (waiting || t.state == State::Queued) {
                one_line(&ctx.why_waiting(t))
            } else if live {
                if t.step.is_empty() {
                    mason_store::state_name(t.state).to_string()
                } else {
                    t.step.clone()
                }
            } else if t.state == State::Landed {
                "landed".into()
            } else {
                String::new()
            };
            GraphTask {
                id: t.id,
                project: ctx
                    .w
                    .projects
                    .get(&t.project)
                    .map_or_else(|| "?".into(), |p| p.name.clone()),
                title: t.title.clone(),
                state: t.state,
                attention,
                waiting,
                entered_ms: t.state_entered_at.0,
                order: match t.state {
                    State::Queued => queue_pos.get(&t.id).copied().unwrap_or(u64::MAX / 2),
                    State::Landing => landing_pos.get(&t.id.0).copied().unwrap_or(1_000_000),
                    _ => 0,
                },
                blockers: t.blockers.iter().copied().collect(),
                priority: t.priority,
                stuck: stuck.get(&t.id.0).cloned(),
                text,
                step: t.step.clone(),
            }
        })
        .collect();

    let g = task_graph::layout(&tasks, &selected, ctx.now, task_graph::WINDOW_MS);
    TaskGraphView {
        project: project.to_string(),
        nodes: g
            .nodes
            .iter()
            .map(|n| GraphNode {
                id: n.id.0,
                key: format!("#{}", n.id.0),
                title: n.title.clone(),
                project: n.project.clone(),
                state: mason_store::state_name(n.state).to_string(),
                slot: n.slot,
                lane: n.lane,
                priority: n.priority.graph_name().to_string(),
                status: n.status.name().to_string(),
                status_text: n.text.clone(),
                step: n.step.clone(),
            })
            .collect(),
        edges: g
            .edges
            .iter()
            .map(|e| GraphEdge {
                from: e.from.0,
                to: e.to.0,
                arc: e.arc,
            })
            .collect(),
        zones: g
            .zones
            .iter()
            .map(|z| GraphZone {
                title: z.title.to_string(),
                first_slot: z.first_slot,
                last_slot: z.last_slot,
                count: z.count,
            })
            .collect(),
        bands: g
            .bands
            .iter()
            .map(|b| GraphBand {
                priority: b.priority.graph_name().to_string(),
                first_lane: b.first_lane,
                last_lane: b.last_lane,
                count: b.count,
            })
            .collect(),
        hidden_history: g.hidden_history,
        landed_count: g.landed_count,
    }
}

/// The first line, for a tooltip.
fn one_line(s: &str) -> String {
    s.lines().next().unwrap_or_default().trim().to_string()
}
