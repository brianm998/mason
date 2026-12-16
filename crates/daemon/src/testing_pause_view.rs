// SPDX-License-Identifier: GPL-3.0-or-later

//! The testing pause in the views (#2814): the state on each landing card, whether to offer the
//! Testing pause button and why, and the `TESTING_PAUSE_OPTIONS` view the dialog draws (per set
//! kind: how many tasks and which important ones, the median batch time, and what a fast-track
//! batch took lately). The action itself is in [`crate::testing_pause`].

use crate::testing_pause as pause;
use crate::views::Ctx;
use mason_core::{Priority, ProjectId, State, TaskId};
use mason_landing::config::TestingPauseHint;
use mason_protocol::{
    ImportantTask, ProjectLanding, TestingPauseOption, TestingPauseOptionsView, TestingPauseState,
};

const HOUR_MS: u64 = 3_600_000;
const MIN_MS: u64 = 60_000;

/// How many of the latest landed batches give the median batch time.
const RECENT_BATCHES: usize = 3;
/// How many recent batches are looked at for fast-track ones.
const FAST_LOOKBACK: u32 = 60;

/// The median of `v` (the lower middle of an even count); `None` when empty.
pub fn median(v: &[u64]) -> Option<u64> {
    let mut s = v.to_vec();
    s.sort_unstable();
    s.get(s.len().checked_sub(1)? / 2).copied()
}

/// What the offer rule looks at, for one project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueLook {
    /// Tasks waiting to land.
    pub waiting: usize,
    /// How long the oldest has waited, in ms (0 when none waits).
    pub oldest_ms: u64,
    /// The median of the last [`RECENT_BATCHES`] landed batches' times; `None` with fewer.
    pub median_batch_ms: Option<u64>,
}

/// The first threshold of `hint` the queue is over, in words; `None` when it is under all.
pub fn offer_reason(hint: &TestingPauseHint, q: &QueueLook) -> Option<String> {
    if q.waiting > hint.tasks as usize {
        return Some(format!(
            "{} tasks wait to land (over {})",
            q.waiting, hint.tasks
        ));
    }
    if q.waiting > 0 && q.oldest_ms > u64::from(hint.oldest_h) * HOUR_MS {
        return Some(format!(
            "the oldest has waited {} h (over {} h)",
            q.oldest_ms / HOUR_MS,
            hint.oldest_h
        ));
    }
    match q.median_batch_ms {
        Some(m) if m > u64::from(hint.batch_min) * MIN_MS => Some(format!(
            "the last {RECENT_BATCHES} batches took {} min in the median (over {} min)",
            m / MIN_MS,
            hint.batch_min
        )),
        _ => None,
    }
}

/// The time each of a project's latest landed batches took, newest first.
fn landed_batch_times(ctx: &Ctx, project: &str, limit: u32) -> Vec<(mason_store::BatchRow, u64)> {
    ctx.d
        .store
        .batches(Some(project), limit)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.phase == "landed")
        .filter_map(|b| {
            let ms = b.finished_at?.saturating_sub(b.at);
            Some((b, ms))
        })
        .collect()
}

fn queue_look(ctx: &Ctx, pid: ProjectId, project: &str) -> QueueLook {
    let (mut waiting, mut oldest) = (0, 0);
    for t in ctx.w.tasks.values() {
        if t.project == pid && t.state == State::Landing {
            waiting += 1;
            oldest = oldest.max(ctx.now.saturating_sub(t.state_entered_at.0));
        }
    }
    let recent: Vec<u64> = landed_batch_times(ctx, project, 30)
        .into_iter()
        .take(RECENT_BATCHES)
        .map(|(_, ms)| ms)
        .collect();
    QueueLook {
        waiting,
        oldest_ms: oldest,
        median_batch_ms: if recent.len() == RECENT_BATCHES {
            median(&recent)
        } else {
            None
        },
    }
}

/// Fill the testing-pause fields of a project's landing card.
pub fn fill_card(ctx: &Ctx, pid: ProjectId, c: &mut ProjectLanding) {
    let now = ctx.now;
    let latest = ctx.d.store.latest_testing_pause(pid.0).ok().flatten();
    let active = latest.as_ref().is_some_and(|p| p.live_at(now));
    if let Some(p) = &latest {
        let (landed, left) = if active {
            pause::count(ctx.d, p)
        } else {
            (
                p.tasks
                    .iter()
                    .filter(|t| {
                        ctx.w
                            .tasks
                            .get(&TaskId(**t))
                            .is_some_and(|x| x.state == State::Landed)
                    })
                    .count(),
                0,
            )
        };
        c.testing_pause = Some(TestingPauseState {
            active,
            scope: p.scope.clone(),
            set_kind: p.set_kind.clone(),
            set_size: p.tasks.len() as u32,
            landed: landed as u32,
            left: left as u32,
            started_at: p.started_at,
            expires_at: p.expires_at,
            batch_size: c.max_size,
            started_by: p.started_by.clone(),
            reason: p.reason.clone(),
            end_reason: p.end_reason.clone(),
        });
    }
    if active || !ctx.viewer_owner {
        return;
    }
    let hint = crate::landing::load_config(ctx.d, pid)
        .map(|c| c.testing_pause_hint)
        .unwrap_or_default();
    if let Some(why) = offer_reason(&hint, &queue_look(ctx, pid, &c.project)) {
        c.offer_testing_pause = true;
        c.offer_reason = why;
    }
}

/// Why a task is important to a pause: its priority, and whether it fixes a red at the base.
fn importance(prio: Priority, fixes_red: bool) -> Option<String> {
    let mut why = vec![];
    match prio {
        Priority::Urgent => why.push("urgent"),
        Priority::High => why.push("high"),
        _ => {}
    }
    if fixes_red {
        why.push("fixes a red at the base");
    }
    (!why.is_empty()).then(|| why.join(", "))
}

/// The tasks that fix a red at the base: a freeze's fix task or an unexpired base-red entry's.
fn red_fixes(ctx: &Ctx, project: &str) -> std::collections::BTreeSet<u64> {
    let mut out = std::collections::BTreeSet::new();
    for f in ctx.d.store.freezes().unwrap_or_default() {
        if f.project == project {
            out.extend(f.fix_task.filter(|t| *t > 0));
        }
    }
    for r in ctx.d.store.ledger().unwrap_or_default() {
        if r.source == "base" && r.expires_at > ctx.now && r.project == project {
            out.extend(r.fix_task.filter(|t| *t > 0));
        }
    }
    out
}

/// The `TESTING_PAUSE_OPTIONS` view of `project`.
pub fn options(ctx: &Ctx, project: String) -> TestingPauseOptionsView {
    let mut v = TestingPauseOptionsView {
        project: project.clone(),
        max_hours: pause::MAX_HOURS as u32,
        ..Default::default()
    };
    let Some(pid) = ctx.d.project_id_by_name(&project) else {
        return v;
    };
    v.active = ctx
        .d
        .store
        .open_testing_pause(pid.0)
        .ok()
        .flatten()
        .is_some_and(|p| p.live_at(ctx.now));
    let fixes = red_fixes(ctx, &project);
    let in_states = |states: &[State]| -> Vec<&mason_core::Task> {
        let mut t: Vec<_> = ctx
            .w
            .tasks
            .values()
            .filter(|t| t.project == pid && states.contains(&t.state))
            .collect();
        t.sort_by_key(|t| t.id.0);
        t
    };
    let option = |kind: &str, tasks: Vec<&mason_core::Task>| TestingPauseOption {
        set_kind: kind.to_string(),
        task_count: tasks.len() as u32,
        important: tasks
            .iter()
            .filter_map(|t| {
                Some(ImportantTask {
                    task: t.id.0,
                    key: format!("#{}", t.id.0),
                    title: t.title.clone(),
                    why: importance(t.priority, fixes.contains(&t.id.0))?,
                })
            })
            .collect(),
    };
    let waiting = in_states(&[State::Landing]);
    let wider = in_states(&[State::Landing, State::Testing, State::Review]);
    // `list` is picked by hand from the wider set.
    v.options = vec![
        option("waiting", waiting.clone()),
        option("waiting_and_testing", wider.clone()),
        option("until_empty", waiting),
        option("list", wider),
    ];

    let times = landed_batch_times(ctx, &project, FAST_LOOKBACK);
    let recent: Vec<u64> = times
        .iter()
        .take(RECENT_BATCHES)
        .map(|(_, ms)| *ms)
        .collect();
    v.batches_measured = recent.len() as u32;
    v.median_batch_ms = median(&recent).unwrap_or(0);

    // A fast-track batch is one whose every task had a `tests:all` debt: it ran lint and the
    // build floor only. No batch of that kind lately: the estimate is unknown (0).
    let immune: std::collections::HashSet<u64> = ctx
        .d
        .store
        .debts(None, false)
        .unwrap_or_default()
        .into_iter()
        .filter(|x| x.project == project && x.scope == crate::suites::ALL_TESTS)
        .map(|x| x.task)
        .collect();
    let fast: Vec<u64> = times
        .iter()
        .filter(|(b, _)| {
            let ids: Vec<u64> = b
                .tasks
                .split(',')
                .filter_map(|s| s.trim().parse().ok())
                .collect();
            !ids.is_empty() && ids.iter().all(|t| immune.contains(t))
        })
        .take(RECENT_BATCHES)
        .map(|(_, ms)| *ms)
        .collect();
    v.fast_track_measured = fast.len() as u32;
    v.fast_track_batch_ms = median(&fast).unwrap_or(0);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint() -> TestingPauseHint {
        TestingPauseHint::default()
    }

    #[test]
    fn the_median_is_the_middle_value() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[5, 1, 9]), Some(5));
        assert_eq!(median(&[4, 1]), Some(1));
    }

    #[test]
    fn each_threshold_names_itself_and_an_empty_queue_trips_none() {
        assert_eq!(offer_reason(&hint(), &QueueLook::default()), None);
        let q = QueueLook {
            waiting: 31,
            ..Default::default()
        };
        assert!(offer_reason(&hint(), &q).unwrap().contains("31 tasks"));
        let q = QueueLook {
            waiting: 2,
            oldest_ms: 5 * HOUR_MS,
            median_batch_ms: None,
        };
        assert!(offer_reason(&hint(), &q).unwrap().contains("oldest"));
        let q = QueueLook {
            waiting: 2,
            oldest_ms: HOUR_MS,
            median_batch_ms: Some(61 * MIN_MS),
        };
        assert!(offer_reason(&hint(), &q).unwrap().contains("61 min"));
        // At the threshold is not over it.
        let q = QueueLook {
            waiting: 30,
            oldest_ms: 4 * HOUR_MS,
            median_batch_ms: Some(60 * MIN_MS),
        };
        assert_eq!(offer_reason(&hint(), &q), None);
    }

    #[test]
    fn importance_joins_priority_and_the_red_fix() {
        assert_eq!(importance(Priority::Normal, false), None);
        assert_eq!(importance(Priority::High, false).unwrap(), "high");
        assert_eq!(
            importance(Priority::Urgent, true).unwrap(),
            "urgent, fixes a red at the base"
        );
    }
}
