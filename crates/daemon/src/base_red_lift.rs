// SPDX-License-Identifier: GPL-3.0-or-later

//! Lifting a landing base-red freeze that CI has since proven green (task 3005).
//!
//! A post-land freeze is cleared only by a verified batch or a green post-land tier. When its
//! fix task is not real, parked or not landing, nothing clears it, so a green base stayed frozen
//! for nine hours. The freeze reason carries a trailer `[base-red <sha> ci=<glob>|<glob>]`: the
//! commit it froze on and the CI job globs of the suites that were red. When the base has moved
//! past that commit and the newest finished CI run on the new base commit has every glob
//! matching at least one job, all of them green, the freeze is lifted. The fix task is never
//! read or changed. A freeze with no trailer, or with no globs, is left to the old routes.

use crate::daemon::Daemon;
use mason_core::ProjectId;
use std::sync::Arc;

const OPEN: &str = "[base-red ";

/// `reason` with the trailer naming the commit the freeze began on and the CI job globs of the
/// failed suites.
pub fn with_trailer(reason: &str, commit: &str, globs: &[String]) -> String {
    format!("{reason} {OPEN}{commit} ci={}]", globs.join("|"))
}

/// The commit and the job globs a reason's trailer records.
pub fn parse_trailer(reason: &str) -> Option<(String, Vec<String>)> {
    let i = reason.rfind(OPEN)?;
    let inner = reason[i + OPEN.len()..].strip_suffix(']')?;
    let (sha, ci) = inner.split_once(" ci=")?;
    let globs: Vec<String> = ci
        .split('|')
        .filter(|g| !g.is_empty())
        .map(String::from)
        .collect();
    (!sha.is_empty()).then(|| (sha.to_string(), globs))
}

/// Lift the project's post-land freeze when `base` (the base branch's commit now) is past the
/// commit it froze on and CI is green on `base` in the jobs that cover the failing suites.
/// Returns the note naming the commit and the run that proved it.
pub fn lift_base_red(
    d: &Arc<Daemon>,
    pid: ProjectId,
    src: &dyn crate::ci_watch::Source,
    base: &str,
) -> Option<String> {
    let p = d.project(pid)?.clone();
    let row = d
        .store
        .freezes()
        .ok()?
        .into_iter()
        .find(|f| f.project == p.id && f.source == "post-land")?;
    let (froze_on, globs) = parse_trailer(&row.reason)?;
    if globs.is_empty() || base.is_empty() || base == froze_on {
        return None;
    }
    let runs = src.runs(&p.base).ok()?;
    let run = runs
        .iter()
        .find(|r| r.sha == base && r.conclusion.is_some())?;
    let jobs = src.jobs(run.id).ok()?;
    let green = globs.iter().all(|pat| {
        let hit: Vec<_> = jobs
            .iter()
            .filter(|j| {
                let name = j.name.split_once('/').map_or(j.name.as_str(), |x| x.1);
                crate::protect::glob(pat, name) || crate::protect::glob(pat, &j.name)
            })
            .collect();
        !hit.is_empty()
            && hit
                .iter()
                .all(|j| j.conclusion.as_deref() == Some("success"))
    });
    if !green || !d.store.clear_freeze(&p.id).unwrap_or(false) {
        return None;
    }
    let note = format!(
        "base-red freeze lifted: CI is green on {base} (frozen on {froze_on}), run {}",
        run.url
    );
    tracing::info!(project = %p.id, "{note}");
    d.landing.clear(pid, "redbase");
    d.landing.wake();
    d.poke();
    Some(note)
}
