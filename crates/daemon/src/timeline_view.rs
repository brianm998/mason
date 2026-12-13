// SPDX-License-Identifier: GPL-3.0-or-later

//! The TIMELINE view: each selected task's state history over a window, one span per state
//! the task was in. Read from the world's `Task::state_log` only; clients pack the rows.

use crate::views::Ctx;
use mason_core::{Priority, State, Task};
use mason_protocol::{TimelineSpan, TimelineTask, TimelineView};

/// The most tasks the view lists.
pub const CAP: usize = 300;
/// The window when the subscription names none.
pub const DEFAULT_SPAN_MS: u64 = 24 * 3_600_000;
/// The longest window.
pub const MAX_SPAN_MS: u64 = 7 * 24 * 3_600_000;

fn priority_name(p: Priority) -> &'static str {
    match p {
        Priority::Urgent => "urgent",
        Priority::High => "high",
        Priority::Normal => "normal",
        Priority::Low => "low",
    }
}

/// The lower-case snake name the clients use for a state.
pub fn state_name(s: State) -> &'static str {
    match s {
        State::Proposed => "proposed",
        State::Queued => "queued",
        State::Exploring => "exploring",
        State::Developing => "developing",
        State::Testing => "testing",
        State::Review => "review",
        State::Landing => "landing",
        State::NeedsAttention => "needs_attention",
        State::Failed => "failed",
        State::Canceled => "canceled",
        State::Landed => "landed",
        State::Deferred => "deferred",
    }
}

/// The spans of a task, oldest first: consecutive marks, the present state's `end_ms` 0.
pub fn spans_of(t: &Task) -> Vec<TimelineSpan> {
    t.state_log
        .iter()
        .enumerate()
        .map(|(i, m)| TimelineSpan {
            state: state_name(m.state).into(),
            start_ms: m.at.0,
            end_ms: t.state_log.get(i + 1).map_or(0, |n| n.at.0),
        })
        .collect()
}

/// The window for a requested span: 0 is 24 hours, and never more than 7 days.
pub fn window(now: u64, span_ms: u64) -> u64 {
    let span = if span_ms == 0 {
        DEFAULT_SPAN_MS
    } else {
        span_ms.min(MAX_SPAN_MS)
    };
    now.saturating_sub(span)
}

/// The listed tasks of `tasks` for the window `[from, now]`, capped at [`CAP`]; also how many
/// the cap left out.
pub fn build<'a>(
    tasks: impl Iterator<Item = &'a Task>,
    from: u64,
    now: u64,
) -> (Vec<TimelineTask>, u32) {
    // (last mark, first start in the window, task)
    let mut found: Vec<(u64, u64, TimelineTask)> = vec![];
    for t in tasks {
        let spans = spans_of(t);
        let overlapping: Vec<&TimelineSpan> = spans
            .iter()
            .filter(|s| s.start_ms <= now && (s.end_ms == 0 || s.end_ms > from))
            .collect();
        let Some(first) = overlapping.first() else {
            continue;
        };
        let idle =
            |s: &TimelineSpan| matches!(s.state.as_str(), "landed" | "canceled" | "deferred");
        if overlapping.iter().all(|s| idle(s) && s.start_ms < from) {
            continue;
        }
        let first_start = first.start_ms.max(from);
        let last = t.state_log.last().map_or(0, |m| m.at.0);
        found.push((
            last,
            first_start,
            TimelineTask {
                id: t.id.0,
                key: format!("#{}", t.id.0),
                title: t.title.clone(),
                project: String::new(),
                priority: priority_name(t.priority).into(),
                spans,
            },
        ));
    }
    found.sort_by_key(|(last, _, t)| (std::cmp::Reverse(*last), t.id));
    let hidden = found.len().saturating_sub(CAP) as u32;
    found.truncate(CAP);
    found.sort_by_key(|(_, first, t)| (*first, t.id));
    (found.into_iter().map(|(_, _, t)| t).collect(), hidden)
}

/// The timeline of `project` (empty: all), within the subscription's `Ctx::projects`.
pub fn timeline(ctx: &Ctx, project: &str) -> TimelineView {
    let now = ctx.now;
    let from = window(now, ctx.timeline_span_ms);
    let in_scope = |p: &str| {
        (project.is_empty() || p == project)
            && (ctx.projects.is_empty() || ctx.projects.iter().any(|x| x == p))
    };
    let names: std::collections::BTreeMap<_, _> = ctx
        .d
        .projects()
        .iter()
        .filter(|(_, p)| in_scope(&p.id))
        .map(|(pid, p)| (*pid, p.id.clone()))
        .collect();
    let (mut tasks, hidden) = build(
        ctx.w
            .tasks
            .values()
            .filter(|t| names.contains_key(&t.project)),
        from,
        now,
    );
    for t in &mut tasks {
        if let Some(task) = ctx.w.tasks.get(&mason_core::TaskId(t.id)) {
            t.project = names.get(&task.project).cloned().unwrap_or_default();
        }
    }
    TimelineView {
        project: project.to_string(),
        from_ms: from,
        now_ms: now,
        tasks,
        hidden,
    }
}
