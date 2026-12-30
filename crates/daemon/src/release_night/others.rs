// SPDX-License-Identifier: GPL-3.0-or-later

//! The releases the nightly scheduler does not start itself (task 4293): the owner's, which go
//! first, and the drained trigger's, which stays out of the night's way. An owner's start is
//! never queued or refused here; the night's rules start nothing while one runs.

use crate::config::{ProjectCfg, ReleaseWindowMode as Mode};
use crate::daemon::Daemon;
use mason_core::release_auto::{Facts, Settings, Trigger, Verdict};
use mason_core::release_night::{Window, DEFAULT_BUILD_MS};
use mason_core::*;
use std::sync::Arc;

/// What the line of a drained train says while the night holds it back.
const WAITS: &str = "waits for tonight's releases";

/// Did the owner ask for the build with this trigger: a start, a release plan's, or a retry's
/// new build. Every other build, a release-fix rebuild too, is an automatic one.
pub(super) fn owners(trigger: &str) -> bool {
    matches!(trigger, "owner" | "plan" | "retry") || trigger.starts_with("retry:")
}

/// Has the schedule a time or a named run of its own, beside any drain.
pub(super) fn is_timed(s: &Settings) -> bool {
    s.nightly_at.is_some() || s.after_run.is_some()
}

/// How long a build of the train usually takes; an hour when that is unknown.
fn usual_ms(d: &Arc<Daemon>, project: &ProjectCfg, train: Option<&str>) -> u64 {
    let found = || {
        let pid = d.project_id_by_name(&project.id)?;
        let train = crate::releases::commands::train_name(d, pid, train).ok()?;
        let w = d.world().ok()?;
        let newest = w
            .releases
            .values()
            .filter(|r| r.project == pid && r.train == train)
            .filter(|r| r.outcome == Some(ReleaseOutcome::Ready))
            .max_by_key(|r| r.build)?;
        crate::releases::lost::usual_ms(&w, newest)
    };
    found().unwrap_or(DEFAULT_BUILD_MS)
}

/// Only defer a drain that would otherwise start. Keep the ordinary outlook for
/// a busy queue, a settling train or a train with nothing new to build.
pub(crate) fn drain_hold(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    train: Option<&str>,
    f: &Facts,
    verdict: Verdict,
) -> Verdict {
    let cfg = &d.cfg.release_window;
    if cfg.mode != Mode::On || verdict != Verdict::Build(Trigger::Drained) {
        return verdict;
    }
    // A project skipped for tonight does not wait for the night: the schedule says it is skipped.
    if super::requests::skipped_now(d, &project.id, f.now, f.tz_min) {
        return verdict;
    }
    let window = Window {
        start_min: cfg.start_min,
        end_min: cfg.end_min,
    };
    let night = window.night(f.now, f.tz_min);
    let clear = !night.contains(f.now)
        && f.now.saturating_add(usual_ms(d, project, train)) <= night.start_ms;
    if clear {
        return verdict;
    }
    // Only inside the window is the night's own reason tonight's; before it, it is last night's.
    let said = night
        .contains(f.now)
        .then(|| super::outlook(d, project, train, f.now))
        .flatten();
    Verdict::Wait(said.unwrap_or_else(|| WAITS.into()))
}

#[cfg(test)]
mod tests {
    use super::owners;

    #[test]
    fn the_owners_triggers_are_told_from_the_automatic_ones() {
        for t in ["owner", "plan", "retry", "retry: the run is gone"] {
            assert!(owners(t), "{t}");
        }
        for t in ["nightly", "drained", "after-run", "release-fix:4"] {
            assert!(!owners(t), "{t}");
        }
    }
}
