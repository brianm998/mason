// SPDX-License-Identifier: GPL-3.0-or-later

//! Which landed batch turned the base red, and whether to revert it (decision 1401).
//!
//! A gate job of the base-branch CI watch that went from green to red has a window: the landed
//! batches whose head is in the first red commit and not in the last green one. Exactly one batch
//! in the window of the red jobs is a candidate; none or several leave things as they are. The
//! candidate is proven by running the suites that cover the red jobs at its merge and at the base
//! it was pushed onto (`landing::check_revert`): only a red merge over a green parent is reverted.
//! With `dry_run` (the default) the proven revert is only logged.
//!
//! [`decide`] and [`window`] do no I/O. [`consider`] and [`still_frozen`] read the store and git
//! for them; the runs, the revert and the push are in `landing`.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_core::ci_watch::{self as rules, Rules, State as Watch};
use mason_core::{LandedOutcome, ProjectId, State, TaskId};
use mason_landing::git;
use mason_store::{BatchRow, RevertRow};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The cap on reverts counts those of this long ago and later.
pub const CAP_WINDOW_MS: u64 = 24 * 3_600_000;

/// How many of a project's newest batches are searched.
const BATCHES: u32 = 200;

/// The one batch a red may be blamed on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub batch: u64,
    /// The batch's merge: what it moved the base to.
    pub head: String,
    /// The base it was pushed onto.
    pub parent: String,
    /// The tasks it landed, in landing order.
    pub tasks: Vec<u64>,
    /// The red gate jobs it is blamed for (`workflow/job`).
    pub jobs: Vec<String>,
    /// What failed in them, when their logs said.
    pub signatures: Vec<String>,
    /// The commit of the first red run.
    pub red_sha: String,
}

/// What is known about a red base and the batches behind it.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub base_red: bool,
    /// How many landed batches are in the window.
    pub window: usize,
    /// Why the batch may not be reverted whatever its runs say.
    pub held: Option<String>,
    pub reverts_today: u32,
    pub cap: u32,
    /// `None`: not run yet.
    pub merge_red: Option<bool>,
    pub parent_green: Option<bool>,
    pub dry_run: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Leave everything as it is.
    Nothing(&'static str),
    /// The batch is the suspect and may not be reverted.
    Hold(String),
    /// Run the suites at the merge and at its parent.
    Verify,
    /// Proven: log the revert that would be made.
    DryRun,
    /// Proven: revert it.
    Revert,
}

/// What to do with a suspect batch.
pub fn decide(f: &Facts) -> Action {
    if !f.base_red {
        return Action::Nothing("the base is not red");
    }
    match f.window {
        0 => return Action::Nothing("no landed batch is in the window"),
        1 => {}
        _ => return Action::Nothing("more than one landed batch is in the window"),
    }
    if let Some(why) = &f.held {
        return Action::Hold(why.clone());
    }
    if f.reverts_today >= f.cap {
        return Action::Hold(format!(
            "the cap of {} revert(s) in 24 hours is reached",
            f.cap
        ));
    }
    match (f.merge_red, f.parent_green) {
        (Some(false), _) => Action::Nothing("the batch's merge is green"),
        (_, Some(false)) => Action::Nothing("the batch's parent is red too"),
        (Some(true), Some(true)) if f.dry_run => Action::DryRun,
        (Some(true), Some(true)) => Action::Revert,
        _ => Action::Verify,
    }
}

/// The landed batches that are in `red` and not in `green`. Nothing without both commits.
pub fn window<'a>(
    batches: &'a [BatchRow],
    green: &str,
    red: &str,
    is_ancestor: &dyn Fn(&str, &str) -> bool,
) -> Vec<&'a BatchRow> {
    if green.is_empty() || red.is_empty() {
        return vec![];
    }
    batches
        .iter()
        .filter(|b| b.phase == "landed" && !b.head.is_empty() && !b.landed.is_empty())
        .filter(|b| is_ancestor(&b.head, red) && !is_ancestor(&b.head, green))
        .collect()
}

fn ids(list: &str) -> Vec<u64> {
    list.split(',').filter_map(|x| x.parse().ok()).collect()
}

/// Reverts made (or being pushed) in the last 24 hours.
pub fn reverts_today(rows: &[RevertRow], now: u64) -> u32 {
    rows.iter()
        .filter(|r| matches!(r.action.as_str(), "reverted" | "reverting"))
        .filter(|r| now.saturating_sub(r.at) < CAP_WINDOW_MS)
        .count() as u32
}

/// Why a batch may not be reverted: a task that is no longer simply landed, a change the owner
/// was asked about, or another batch landed on top of it.
pub(crate) fn held(
    d: &Daemon,
    p: &ProjectCfg,
    batch: u64,
    head: &str,
    tasks: &[u64],
) -> Option<String> {
    let w = d.world().ok()?;
    for id in tasks {
        let Some(t) = w.tasks.get(&TaskId(*id)) else {
            return Some(format!("task #{id} is unknown"));
        };
        if t.state != State::Landed || t.landed != Some(LandedOutcome::Merged) {
            return Some(format!("task #{id} is {:?}, not landed", t.state));
        }
        match d.store.hold(*id) {
            // A hold the review approved was never the owner's.
            Ok(Some(h))
                if !h
                    .approved_by
                    .as_deref()
                    .is_some_and(crate::submit::is_reviewed_by) =>
            {
                return Some(format!("task #{id}'s change was held for the owner"));
            }
            Ok(_) => {}
            Err(e) => return Some(format!("task #{id}'s holds cannot be read: {e}")),
        }
    }
    let later = d
        .store
        .batches(Some(&p.id), BATCHES)
        .unwrap_or_default()
        .into_iter()
        .find(|b| {
            b.id != batch
                // A batch still running may have landed part of itself (#1396).
                && (b.phase == "landed" || b.finished_at.is_none())
                && !b.landed.is_empty()
                && !b.head.is_empty()
                && b.head != head
                && git::is_ancestor(&p.path, head, &b.head)
        });
    later.map(|b| format!("batch #{} landed on top of it", b.id))
}

/// The red gate jobs the watch holds, with the one batch all their windows agree on. Also the
/// number of batches in those windows together.
fn suspect(
    r: &Rules,
    state: &Watch,
    batches: &[BatchRow],
    is_ancestor: &dyn Fn(&str, &str) -> bool,
) -> (usize, Option<Candidate>) {
    let mut found: BTreeMap<u64, Candidate> = BTreeMap::new();
    for (w, ws) in &state.workflows {
        if r.excluded(w) {
            continue;
        }
        for (name, js) in &ws.jobs {
            if !js.red || js.known || !r.is_gate(w, name) {
                continue;
            }
            for b in window(batches, &js.green_sha, &js.first_red_sha, is_ancestor) {
                let c = found.entry(b.id).or_insert_with(|| Candidate {
                    batch: b.id,
                    head: b.head.clone(),
                    parent: b.base_tip.clone(),
                    tasks: ids(&b.landed),
                    jobs: vec![],
                    signatures: vec![],
                    red_sha: js.first_red_sha.clone(),
                });
                c.jobs.push(rules::key(w, name));
                c.signatures.extend(js.signatures.iter().cloned());
                c.signatures.sort();
                c.signatures.dedup();
            }
        }
    }
    let n = found.len();
    (n, found.into_values().next().filter(|_| n == 1))
}

/// One look after a pass of the CI watch: when one batch is the suspect, check it on a thread of
/// its own. Does nothing unless `auto_revert` is on.
pub(crate) fn consider(d: &Arc<Daemon>, pid: ProjectId, r: &Rules, state: &Watch) {
    if !r.auto_revert {
        return;
    }
    let Some(p) = d.project(pid).cloned() else {
        return;
    };
    let red = state.workflows.iter().any(|(w, ws)| {
        !r.excluded(w)
            && ws
                .jobs
                .iter()
                .any(|(j, js)| js.red && !js.known && r.is_gate(w, j))
    });
    if !red {
        return;
    }
    if let Some(remote) = &p.remote {
        // The commits of the runs may be newer than what is here.
        let lock = d.repo_lock(pid);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = git::run(&p.path, &["fetch", "--prune", remote]) {
            tracing::warn!(project = %p.id, "cannot look for the batch behind a red base: {e}");
            return;
        }
    }
    let batches = d.store.batches(Some(&p.id), BATCHES).unwrap_or_default();
    let ancestor = |a: &str, b: &str| git::is_ancestor(&p.path, a, b);
    let (n, candidate) = suspect(r, state, &batches, &ancestor);
    let Some(c) = candidate else {
        return;
    };
    let rows = d.store.reverts(&p.id).unwrap_or_default();
    // Settled already: reverted, or logged by a dry run that is still on.
    if rows
        .iter()
        .any(|x| x.batch == c.batch && (x.action != "dry-run" || r.dry_run))
    {
        return;
    }
    if c.parent.is_empty() {
        return; // landed by pull request, or before the base was recorded
    }
    let facts = Facts {
        base_red: true,
        window: n,
        held: held(d, &p, c.batch, &c.head, &c.tasks),
        reverts_today: reverts_today(&rows, now_ms()),
        cap: r.max_reverts_per_day,
        merge_red: None,
        parent_green: None,
        dry_run: r.dry_run,
    };
    match decide(&facts) {
        Action::Verify => crate::landing::check_revert(d, pid, c, facts),
        Action::Hold(why) => {
            // Looked at again on every pass (the cap frees up); said once.
            if d.landing.note_revert_hold(pid, c.batch) {
                tracing::info!(
                    project = %p.id, batch = c.batch,
                    "batch is behind the red base and is not reverted: {why}"
                );
            }
        }
        Action::Nothing(_) | Action::DryRun | Action::Revert => {}
    }
}

/// The freezes that remain: a job whose batch was reverted holds none until a run of a commit
/// that has the revert is red.
pub(crate) fn still_frozen(
    d: &Daemon,
    p: &ProjectCfg,
    state: &Watch,
    frozen: Vec<(String, Option<u64>)>,
) -> Vec<(String, Option<u64>)> {
    if frozen.is_empty() {
        return frozen;
    }
    let rows = d.store.reverts(&p.id).unwrap_or_default();
    frozen
        .into_iter()
        .filter(|(key, _)| {
            let job = state.workflows.iter().find_map(|(w, ws)| {
                ws.jobs
                    .iter()
                    .find(|(j, _)| rules::key(w, j) == *key)
                    .map(|(_, js)| js)
            });
            !job.is_some_and(|js| {
                rows.iter().any(|r| {
                    r.action == "reverted"
                        && r.red_sha == js.first_red_sha
                        && !git::is_ancestor(&p.path, &r.revert, &js.last_red.sha)
                })
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            base_red: true,
            window: 1,
            held: None,
            reverts_today: 0,
            cap: 1,
            merge_red: Some(true),
            parent_green: Some(true),
            dry_run: false,
        }
    }

    #[test]
    fn a_red_merge_over_a_green_parent_is_reverted_or_logged_in_a_dry_run() {
        assert_eq!(decide(&facts()), Action::Revert);
        let dry = Facts {
            dry_run: true,
            ..facts()
        };
        assert_eq!(decide(&dry), Action::DryRun);
        let unrun = Facts {
            merge_red: None,
            parent_green: None,
            ..facts()
        };
        assert_eq!(decide(&unrun), Action::Verify);
        let green_base = Facts {
            base_red: false,
            ..facts()
        };
        assert!(matches!(decide(&green_base), Action::Nothing(_)));
    }

    #[test]
    fn red_parent_is_left_alone() {
        for dry_run in [false, true] {
            let f = Facts {
                parent_green: Some(false),
                dry_run,
                ..facts()
            };
            assert_eq!(decide(&f), Action::Nothing("the batch's parent is red too"));
        }
        let green_merge = Facts {
            merge_red: Some(false),
            parent_green: None,
            ..facts()
        };
        assert!(matches!(decide(&green_merge), Action::Nothing(_)));
    }

    #[test]
    fn zero_and_many_batches_are_not_blamed() {
        for window in [0, 2, 7] {
            let f = Facts { window, ..facts() };
            assert!(matches!(decide(&f), Action::Nothing(_)), "{window}");
        }
    }

    #[test]
    fn cap_is_respected() {
        let f = Facts {
            reverts_today: 1,
            ..facts()
        };
        match decide(&f) {
            Action::Hold(why) => assert!(why.contains("cap of 1"), "{why}"),
            other => panic!("{other:?}"),
        }
        let none = Facts { cap: 0, ..facts() };
        assert!(matches!(decide(&none), Action::Hold(_)));
        let row = |batch, action: &str, at| RevertRow {
            batch,
            project: "p".into(),
            at,
            action: action.into(),
            red_sha: String::new(),
            revert: String::new(),
            detail: String::new(),
        };
        let rows = [
            row(1, "reverted", 10),
            row(2, "reverting", CAP_WINDOW_MS),
            row(3, "dry-run", CAP_WINDOW_MS),
            row(4, "held", CAP_WINDOW_MS),
        ];
        // The first is a day old by then; a dry run and a hold revert nothing.
        assert_eq!(reverts_today(&rows, CAP_WINDOW_MS + 10), 1);
        assert_eq!(reverts_today(&rows, CAP_WINDOW_MS + 9), 2);
    }

    #[test]
    fn owner_held_blocks() {
        let f = Facts {
            held: Some("task #4's change was held for the owner".into()),
            ..facts()
        };
        assert_eq!(
            decide(&f),
            Action::Hold("task #4's change was held for the owner".into())
        );
    }

    fn batch(id: u64, head: &str, phase: &str, landed: &str) -> BatchRow {
        BatchRow {
            id,
            project: "p".into(),
            at: 0,
            finished_at: Some(0),
            phase: phase.into(),
            tasks: landed.into(),
            landed: landed.into(),
            parked: String::new(),
            note: String::new(),
            head: head.into(),
            round: 1,
            base_tip: "0".into(),
        }
    }

    /// Commits are numbers on one line of history.
    fn by_number(a: &str, b: &str) -> bool {
        a.parse::<u32>().unwrap() <= b.parse::<u32>().unwrap()
    }

    #[test]
    fn the_window_is_the_landed_batches_after_the_green_up_to_the_red() {
        let all = [
            batch(1, "2", "landed", "1"),
            batch(2, "5", "landed", "2,3"),
            batch(3, "6", "failed", ""),
            batch(4, "9", "landed", "4"),
        ];
        let w = |g, r| -> Vec<u64> {
            window(&all, g, r, &by_number)
                .iter()
                .map(|b| b.id)
                .collect()
        };
        assert_eq!(w("2", "7"), vec![2]);
        assert_eq!(w("1", "9"), vec![1, 2, 4]);
        assert!(w("5", "8").is_empty());
        assert!(w("", "7").is_empty(), "no green was seen");
        assert!(w("2", "").is_empty());
    }

    #[test]
    fn only_new_gate_reds_that_agree_on_one_batch_name_a_suspect() {
        use mason_core::ci_watch::{JobState, WorkflowState};
        let r = Rules {
            workflows: vec![],
            exclude: vec![],
            gate: Some("CI".into()),
            agreement: 2,
            red_ticket_after_ms: 0,
            max_open_auto: 2,
            freeze_on_gate: true,
            auto_approve: false,
            auto_approve_max: 5,
            auto_revert: true,
            dry_run: true,
            max_reverts_per_day: 1,
        };
        let red = |green: &str, first: &str| JobState {
            red: true,
            green_sha: green.into(),
            first_red_sha: first.into(),
            ..Default::default()
        };
        let mut s = Watch::default();
        let mut ws = WorkflowState::default();
        ws.jobs.insert("a".into(), red("2", "5"));
        ws.jobs.insert("b".into(), red("3", "6"));
        s.workflows.insert("CI".into(), ws);
        s.workflows.insert(
            "Other".into(),
            WorkflowState {
                last_run: 0,
                jobs: BTreeMap::from([("c".to_string(), red("1", "9"))]),
                ..Default::default()
            },
        );
        let all = [batch(1, "4", "landed", "7,8")];
        let (n, c) = suspect(&r, &s, &all, &by_number);
        let c = c.expect("one batch");
        assert_eq!((n, c.batch, c.tasks), (1, 1, vec![7, 8]));
        assert_eq!(c.jobs, vec!["CI/a".to_string(), "CI/b".to_string()]);
        // A second batch in one job's window: nobody is named.
        let two = [batch(1, "4", "landed", "7"), batch(2, "6", "landed", "8")];
        assert_eq!(suspect(&r, &s, &two, &by_number), (2, None));
        // A red that was there when first seen has no window.
        for js in s.workflows.get_mut("CI").unwrap().jobs.values_mut() {
            js.known = true;
        }
        assert_eq!(suspect(&r, &s, &all, &by_number), (0, None));
    }
}
