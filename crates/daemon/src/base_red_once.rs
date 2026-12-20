// SPDX-License-Identifier: GPL-3.0-or-later

//! A red that a landing base check confirms at develop's tip is red on develop at once (s2994,
//! decision 2746): one urgent fix task (found again by title, not filed twice), a known-red
//! entry per named test so later batches excuse it, a partial baseline at the tip so the
//! red-develop watch probes it and lifts the freeze when it passes, a sighting per batch member
//! for that watch, and a freeze of its own source that a green batch of other work does not lift.

use crate::daemon::{now_ms, Daemon};
use mason_core::{Effect, EventKind, Priority, ProjectId, TrustSource};
use mason_store::Store;
use std::collections::BTreeMap;
use std::sync::Arc;

/// What a landing base check confirmed.
pub struct Confirmed<'a> {
    /// The failing tests the base check named, by suite.
    pub failing: &'a BTreeMap<String, Vec<String>>,
    /// The tasks of the batch that met the red.
    pub members: &'a [u64],
    /// The base commit the red was confirmed at.
    pub tip: &'a str,
    pub reason: &'a str,
    pub body: &'a str,
    /// An open task that already covers every failing test.
    pub covering: Option<u64>,
}

fn short(tip: &str) -> &str {
    tip.get(..10).unwrap_or(tip)
}

/// Record the red. Returns false (and does nothing) when the check named no test: such a red
/// keeps the old freeze path.
pub fn record_confirmed(d: &Arc<Daemon>, pid: ProjectId, c: &Confirmed) -> bool {
    let names: Vec<(&String, &String)> = c
        .failing
        .iter()
        .flat_map(|(s, ts)| ts.iter().map(move |t| (s, t)))
        .collect();
    if names.is_empty() {
        return false;
    }
    let Some(project) = d.project(pid).map(|p| p.id.clone()) else {
        return false;
    };
    let store = &d.store;
    let now = now_ms();
    let first = names[0];
    let sig = crate::redfix::signature(first.0, c.tip);
    let fix = c.covering.or_else(|| {
        let _g = crate::basecheck::FILING
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let error = format!("test {} fails", first.1);
        if let Ok(w) = d.world() {
            // One task per red: the open one for this suite at this tip takes the tests too.
            if let Some(t) = crate::redfix::open_task(w.tasks.values(), pid, &sig) {
                let id = t.id.0;
                drop(w);
                let lines: Vec<String> = c
                    .failing
                    .get(first.0)
                    .into_iter()
                    .flatten()
                    .map(|t| format!("- `{t}`"))
                    .collect();
                crate::redfix::join(d, id, &lines);
                return Some(id);
            }
            let open = w.tasks.iter().find(|(_, t)| {
                t.project == pid
                    && !t.state.is_terminal()
                    && mason_testing::basered::is_title_for(&t.title, first.0, &error)
            });
            if let Some((id, _)) = open {
                return Some(id.0);
            }
        }
        d.emit(EventKind::TaskFiled {
            project: pid,
            title: mason_testing::basered::title(first.0, short(c.tip), &error),
            body: format!(
                "{}\n\nTests of `{}` that fail at this tip (later ones are added here):\n{}\n\n{}\n",
                c.body.trim_end(),
                first.0,
                c.failing
                    .get(first.0)
                    .into_iter()
                    .flatten()
                    .map(|t| format!("- `{t}`"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                crate::redfix::mark_line(&sig)
            ),
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .ok()
        .and_then(|a| {
            a.effects.iter().find_map(|e| match e {
                Effect::TaskCreated { task } => Some(task.0),
                _ => None,
            })
        })
    });
    let fix_text = fix.map(|t| format!("task #{t}")).unwrap_or_default();
    for (suite, tests) in c.failing {
        for t in tests {
            crate::knownred::add(store, suite, t, &fix_text);
        }
        let _ = store.put_partial_baseline(c.tip, suite, tests, tests, now);
        for m in c.members {
            let _ = store.put_red_sightings(*m, suite, tests, now);
        }
    }
    let held = store
        .freezes()
        .ok()
        .is_some_and(|v| v.iter().any(|f| f.project == project));
    if !held {
        let _ = store.set_base_red_freeze(&project, c.reason, fix, now);
    }
    true
}

/// Lift the base-red freeze when the tests it was set for pass at a moved tip. `latest` is each
/// development suite's latest baseline, `(base, red tests)`: the watch's probe wrote one at `tip`
/// for the suites it re-ran, and every suite's red list is empty once the tests pass.
pub fn lift_ready(latest: &[(String, Vec<String>)], tip: &str) -> bool {
    latest.iter().any(|(b, _)| b == tip) && latest.iter().all(|(_, red)| red.is_empty())
}

/// [`lift_ready`] then the lift. True when the freeze was lifted.
pub fn lifted(store: &Store, project: &str, tip: &str, suites: &[String]) -> bool {
    let held = store
        .freezes()
        .ok()
        .is_some_and(|v| v.iter().any(|f| f.project == project && f.source == "base-red"));
    if !held {
        return false;
    }
    let latest: Vec<(String, Vec<String>)> = suites
        .iter()
        .filter_map(|s| store.latest_baseline(s).ok().flatten())
        .collect();
    lift_ready(&latest, tip) && store.clear_base_red_freeze(project).unwrap_or(false)
}
