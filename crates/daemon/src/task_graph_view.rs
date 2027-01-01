// SPDX-License-Identifier: GPL-3.0-or-later

//! The task graph view (#2091): the daemon gathers the facts of every task and hands them to
//! `mason_core::task_graph::layout`, which does the placing and the colouring.

use crate::views::{is_waiting, sort_queued, Ctx};
use mason_core::task_graph::{self, GraphTask};
use mason_core::{State, TaskId};
use mason_protocol::{
    GraphBand, GraphEdge, GraphFold, GraphGroup, GraphNeed, GraphNode, GraphZone, TaskGraphView,
};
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
    let order = crate::blockers::QueueOrder::of(ctx.w);
    // Diagnosis waits (#2744): a failed task retried when another lands. Read once per view.
    let waits: HashMap<u64, (u64, String)> = ctx
        .d
        .store
        .diagnosis_waits()
        .unwrap_or_default()
        .into_iter()
        .map(|(task, blocker, then)| {
            let then: serde_json::Value = then
                .and_then(|x| serde_json::from_str(&x).ok())
                .unwrap_or(serde_json::Value::Null);
            (
                task,
                (
                    blocker,
                    format!(
                        "waits for #{blocker} to land{}",
                        crate::diagcause::then_words(&then)
                    ),
                ),
            )
        })
        .collect();
    sort_queued(&mut queued, |t| order.key(t));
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
            // The file hold (s398) is read once, for both the words and the edge (#2253).
            let mut held_for = vec![];
            let wait = if t.state == State::Failed {
                waits.get(&t.id.0)
            } else {
                None
            };
            let text = if !scoped {
                String::new()
            } else if t.state == State::Failed {
                let f = one_line(t.failure.as_deref().unwrap_or("failed"));
                match wait {
                    Some((_, w)) => format!("{f} ({w})"),
                    None => f,
                }
            } else if attention {
                if t.state == State::NeedsAttention {
                    one_line(t.failure.as_deref().unwrap_or("needs your attention"))
                } else if ctx.waits_on_owner_action(t) {
                    "waits for steps only you can do".to_string()
                } else {
                    "waits for your approval".to_string()
                }
            } else if let Some(a) = ctx.answered(t) {
                a.text()
            } else if live && (waiting || t.state == State::Queued) {
                let (why, hold) = ctx.why_waiting_held(t);
                held_for.extend(hold);
                one_line(&why)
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
                answered: t.state == State::NeedsAttention && ctx.answered(t).is_some(),
                waiting,
                entered_ms: t.state_entered_at.0,
                order: match t.state {
                    State::Queued => queue_pos.get(&t.id).copied().unwrap_or(u64::MAX / 2),
                    State::Landing => landing_pos.get(&t.id.0).copied().unwrap_or(1_000_000),
                    State::NeedsAttention => u64::MAX / 2,
                    _ => 0,
                },
                blockers: t.blockers.iter().copied().collect(),
                priority: t.priority,
                stuck: stuck.get(&t.id.0).cloned(),
                text,
                step: t.step.clone(),
                held_for,
                waits_for: match ctx.answered(t) {
                    Some(a) if t.state == State::NeedsAttention => {
                        a.tasks.iter().map(|b| TaskId(*b)).collect()
                    }
                    _ => wait.map(|(b, _)| TaskId(*b)).into_iter().collect(),
                },
            }
        })
        .collect();

    let extras: HashMap<TaskId, (Vec<GraphNeed>, String)> = tasks
        .iter()
        .filter_map(|gt| {
            let t = ctx.w.tasks.get(&gt.id)?;
            // A task held for another lists it too, so the panel does not say "Needs nothing"
            // under "Waits for #N".
            let needs = t
                .needed
                .iter()
                .chain(
                    gt.held_for
                        .iter()
                        .chain(gt.waits_for.iter())
                        .filter(|h| !t.needed.contains(*h)),
                )
                .map(|b| match ctx.w.tasks.get(b) {
                    None => GraphNeed {
                        id: b.0,
                        key: format!("#{}", b.0),
                        state: "unknown".into(),
                        ..Default::default()
                    },
                    Some(bt) if !in_scope(bt) && !selected.is_empty() => GraphNeed {
                        id: b.0,
                        key: format!("#{}", b.0),
                        state: mason_store::state_name(bt.state).to_string(),
                        ..Default::default()
                    },
                    Some(bt) => GraphNeed {
                        id: b.0,
                        key: format!("#{}", b.0),
                        title: bt.title.clone(),
                        project: ctx
                            .w
                            .projects
                            .get(&bt.project)
                            .map_or_else(|| "?".into(), |p| p.name.clone()),
                        state: mason_store::state_name(bt.state).to_string(),
                    },
                })
                .collect();
            Some((gt.id, (needs, summary(&t.body))))
        })
        .collect();

    let expanded: Vec<TaskId> = ctx.graph_expanded.iter().map(|i| TaskId(*i)).collect();
    let g = task_graph::layout_folded(
        &tasks,
        &selected,
        ctx.now,
        task_graph::WINDOW_MS,
        task_graph::LayoutChoice::parse(&ctx.graph_layout),
        Some(&expanded),
    );
    let gfold = |f: &task_graph::Fold| GraphFold {
        key: f.key.0,
        kind: f.kind.name().to_string(),
        members: f.members.iter().map(|m| m.0).collect(),
        open: f.open,
    };
    TaskGraphView {
        project: project.to_string(),
        nodes: g
            .nodes
            .iter()
            .map(|n| {
                let row = ctx.w.tasks.get(&n.id).map(|t| ctx.card_row(t));
                GraphNode {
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
                    needs: extras.get(&n.id).map(|e| e.0.clone()).unwrap_or_default(),
                    summary: extras.get(&n.id).map(|e| e.1.clone()).unwrap_or_default(),
                    row: row.clone(),
                    badge: row.and_then(|r| r.badge),
                    fold: n.fold.as_ref().map(gfold),
                }
            })
            .collect(),
        edges: g
            .edges
            .iter()
            .map(|e| GraphEdge {
                from: e.from.0,
                to: e.to.0,
                arc: e.arc,
                kind: e.kind.name().to_string(),
            })
            .collect(),
        zones: g
            .zones
            .iter()
            .map(|z| GraphZone {
                title: z.title.to_string(),
                state: z.state.to_string(),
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
        layout: g.layout.name().to_string(),
        folds: g.folds.iter().map(gfold).collect(),
        groups: g
            .groups
            .iter()
            .map(|x| GraphGroup {
                label: x.label.clone(),
                first_lane: x.first_lane,
                last_lane: x.last_lane,
                count: x.count,
                projects: x.projects.clone(),
                kind: x.kind.name().to_string(),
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

const SUMMARY_MAX: usize = 400;

/// The first paragraph of a task body for the hover panel: front matter and heading marks
/// stripped, whitespace collapsed, cut at 400 characters on a word boundary with an ellipsis.
fn summary(body: &str) -> String {
    let mut text = body.trim_start();
    if let Some(rest) = text.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let after = &rest[end + 4..];
            text = after.split_once('\n').map_or("", |x| x.1);
        }
    }
    let para = text
        .trim_start()
        .split("\n\n")
        .map(str::trim)
        .find(|p| !p.is_empty())
        .unwrap_or("");
    let lines: Vec<String> = para
        .lines()
        .map(|l| l.trim_start().trim_start_matches('#').to_string())
        .collect();
    let words: Vec<&str> = lines.iter().flat_map(|l| l.split_whitespace()).collect();
    let flat = words.join(" ");
    if flat.chars().count() <= SUMMARY_MAX {
        return flat;
    }
    let mut out = String::new();
    for w in words {
        let extra = w.chars().count() + usize::from(!out.is_empty());
        if out.chars().count() + extra > SUMMARY_MAX - 1 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::summary;

    #[test]
    fn strips_front_matter_and_heading_marks_and_keeps_first_paragraph() {
        let b = "---\ntitle: x\n---\n\n## Problem\nthe  card\nis   thin\n\nsecond paragraph";
        assert_eq!(summary(b), "Problem the card is thin");
    }

    #[test]
    fn empty_body_gives_empty_summary() {
        assert_eq!(summary(""), "");
        assert_eq!(summary("  \n\n "), "");
    }

    #[test]
    fn long_text_is_cut_on_a_word_boundary_with_an_ellipsis() {
        let b = "word ".repeat(200);
        let s = summary(&b);
        assert!(s.ends_with("word…"));
        assert!(s.chars().count() <= 400);
        assert!(!s.contains("  "));
    }
}
