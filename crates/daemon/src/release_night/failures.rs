// SPDX-License-Identifier: GPL-3.0-or-later

//! The night does not repeat a known failure (task 4298, decision 4198). Two rules, both
//! derived from the build records and the fix tasks, so a restart keeps them:
//!
//! * the newest failure has an open release-fix task: the train is skipped;
//! * with no fix task, the last two builds that reached the build step failed at the same jobs
//!   or destinations: the train goes last, and one alert per train says so until a build ends
//!   ready or the owner clears the failed build.
//!
//! An owner's `first` request overrides both.

use crate::daemon::Daemon;
use crate::releases::alerts;
use crate::releases::fix::fix_task_of;
use crate::releases::runner::{DEST_STEP, JOB_STEP};
use mason_adapter_api::release_provider::NEVER_GOT_A_RUNNER;
use mason_core::release_night::Request;
use mason_core::*;
use mason_engine::World;
use std::collections::{BTreeMap, BTreeSet};

/// What past failures say about one train tonight.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Judged {
    /// Why it is skipped: its fix task is still open.
    pub skip: Option<String>,
    /// It failed the same way twice: it goes after the others.
    pub go_last: bool,
}

/// The train's failed builds, newest first, back to the last one that ended ready or that the
/// owner cleared. Running and cancelled builds say nothing.
fn failures(mut all: Vec<&BuildRecord>) -> Vec<&BuildRecord> {
    all.retain(|r| r.finished());
    all.sort_by_key(|r| std::cmp::Reverse(r.build));
    all.into_iter()
        .take_while(|r| {
            r.outcome != Some(ReleaseOutcome::Ready) && r.visibility != ReleaseVisibility::Discarded
        })
        .filter(|r| r.outcome != Some(ReleaseOutcome::Cancelled))
        .collect()
}

/// Did it fail at the build step or later, and not only for want of a runner? A refusal at the
/// gate never reaches the build step.
fn counted(r: &BuildRecord) -> bool {
    if !r.steps.iter().any(|s| s.name == "build") {
        return false;
    }
    let mut jobs = r
        .steps
        .iter()
        .filter(|s| s.state == ReleaseStepState::Failed && s.name.starts_with(JOB_STEP))
        .peekable();
    if jobs.peek().is_some() {
        return jobs.any(|s| s.reason != NEVER_GOT_A_RUNNER);
    }
    // Older records may only have the provider's summary.
    let reason = alerts::failure_text(r).1;
    let runnerless = reason.contains(NEVER_GOT_A_RUNNER) && !reason.contains(": failed");
    !runnerless
}

/// The `job:` and `destinations:` steps it failed at, without the jobs no runner took.
fn failed_at(r: &BuildRecord) -> BTreeSet<&str> {
    r.steps
        .iter()
        .filter(|s| s.state == ReleaseStepState::Failed && s.reason != NEVER_GOT_A_RUNNER)
        .map(|s| s.name.as_str())
        .filter(|n| n.starts_with(JOB_STEP) || n.starts_with(DEST_STEP))
        .collect()
}

/// The words for where it failed: the jobs, else the destinations, else the failed step.
fn place(r: &BuildRecord) -> String {
    let at = failed_at(r);
    for prefix in [JOB_STEP, DEST_STEP] {
        let names: Vec<&str> = at.iter().filter_map(|n| n.strip_prefix(prefix)).collect();
        if !names.is_empty() {
            return names.join(", ");
        }
    }
    let step = alerts::failure_text(r).0;
    step.unwrap_or("an unknown step").to_string()
}

fn same(a: &BuildRecord, b: &BuildRecord) -> bool {
    let at = failed_at(a);
    !at.is_empty() && at == failed_at(b)
}

fn open_task(w: &World, r: &BuildRecord) -> Option<TaskId> {
    fix_task_of(w, r.id.0)
        .filter(|t| !matches!(t.state, State::Landed | State::Canceled))
        .map(|t| t.id)
}

/// Judge one train for tonight.
pub fn judge(w: &World, project: ProjectId, train: &str, request: Request) -> Judged {
    let mut out = Judged::default();
    if matches!(request, Request::First(_)) {
        return out;
    }
    let list = failures(
        w.releases
            .values()
            .filter(|r| r.project == project && r.train == train)
            .collect(),
    );
    // A gate refusal or a lost runner speaks only when it has a fix task of its own.
    let Some(newest) = list
        .iter()
        .find(|r| counted(r) || fix_task_of(w, r.id.0).is_some())
    else {
        return out;
    };
    if let Some(task) = open_task(w, newest) {
        out.skip = Some(format!(
            "build {} failed at {}; #{} is fixing it",
            newest.build,
            place(newest),
            task.0
        ));
    } else if fix_task_of(w, newest.id.0).is_none_or(|t| t.state != State::Landed) {
        let mut last = list.iter().filter(|r| counted(r));
        out.go_last = matches!((last.next(), last.next()), (Some(a), Some(b)) if same(a, b));
    }
    out
}

/// The alert of one train: the newest run of equal failures since it was last ready or cleared.
struct Repeat<'a> {
    first: &'a BuildRecord,
    last: &'a BuildRecord,
    times: usize,
}

fn repeat<'a>(builds: &[&'a BuildRecord]) -> Option<Repeat<'a>> {
    let mut list = failures(builds.to_vec());
    list.retain(|r| counted(r));
    let from = list.windows(2).position(|p| same(p[0], p[1]))?;
    let last = list[from];
    let times = list[from..].iter().take_while(|r| same(last, r)).count();
    Some(Repeat {
        first: list[from + times - 1],
        last,
        times,
    })
}

fn key(r: &BuildRecord) -> String {
    format!("release-repeat:{}", r.id.0)
}

/// Raise the alert of each train that failed the same way twice and clear the others. A new one
/// is not raised while a fix task is open. A build being run again leaves the alert as it is.
pub(super) fn sync(d: &Daemon, w: &World) {
    let landing = d.landing();
    let mut trains: BTreeMap<(ProjectId, &str), Vec<&BuildRecord>> = BTreeMap::new();
    for r in w.releases.values() {
        trains.entry((r.project, &r.train)).or_default().push(r);
    }
    for ((project, _), builds) in trains {
        if builds.iter().any(|r| alerts::retrying(r)) {
            continue;
        }
        let found = repeat(&builds);
        for r in builds {
            let Some(x) = found.as_ref().filter(|x| x.first.id == r.id) else {
                landing.clear(project, &key(r));
                continue;
            };
            if !landing.alert_raised(project, &key(r))
                && fix_task_of(w, x.last.id.0).is_some_and(|t| t.state != State::Canceled)
            {
                continue;
            }
            let text = format!(
                "{} failed at {}, {} builds in a row\nThis warning clears when a build ends ready \
                 or you clear the failed build.",
                alerts::title(w, x.last),
                place(x.last),
                x.times
            );
            landing.raise(project, &key(r), alerts::KIND, &text);
        }
    }
}
