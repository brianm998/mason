// SPDX-License-Identifier: GPL-3.0-or-later

//! The releases the nightly scheduler does not start itself (task 4293): the owner's, which go
//! first, and the drained trigger's, which stays out of the night's way. An owner's start is
//! never queued or refused here; the night's rules start nothing while one runs.

use crate::config::{ProjectCfg, ReleaseWindowMode as Mode};
use crate::daemon::Daemon;
use crate::schedule::Spec;
use mason_core::release_auto::{armed, held, Facts, Settings};
use mason_core::release_night::{Window, DEFAULT_BUILD_MS};
use mason_core::*;
use std::collections::BTreeSet;

/// What the line of a drained train says while the night holds it back.
const WAITS: &str = "waits for tonight's releases";

/// Did the owner ask for the build with this trigger: a start, a release plan's, or a retry's
/// new build. Every other build, a release-fix rebuild too, is an automatic one.
pub(super) fn owners(trigger: &str) -> bool {
    matches!(trigger, "owner" | "plan" | "retry") || trigger.starts_with("retry:")
}

/// The trains of `specs` that an enabled `at` or `after_run` schedule speaks for. A drained
/// schedule of such a train adds no candidate, so it cannot go round `every_days` or the pin.
pub(super) fn timed(
    specs: &[Spec],
    train: &dyn Fn(Option<&str>) -> Option<String>,
) -> BTreeSet<String> {
    specs
        .iter()
        .filter_map(|s| s.release.as_ref())
        .filter(|r| r.settings.enabled && is_timed(&r.settings))
        .filter_map(|r| train(r.train.as_deref()))
        .collect()
}

pub(super) fn is_timed(s: &Settings) -> bool {
    s.nightly_at.is_some() || s.after_run.is_some()
}

/// How long a build of the train usually takes; an hour when that is unknown.
fn usual_ms(d: &Daemon, project: &ProjectCfg, train: Option<&str>) -> u64 {
    let found = || {
        let pid = d.project_id_by_name(&project.id)?;
        let w = d.world().ok()?;
        let newest = w
            .releases
            .values()
            .filter(|r| r.project == pid && train.is_none_or(|t| r.train == t))
            .filter(|r| r.outcome == Some(ReleaseOutcome::Ready))
            .max_by_key(|r| r.build)?;
        crate::releases::lost::usual_ms(&w, newest)
    };
    found().unwrap_or(DEFAULT_BUILD_MS)
}

/// Why the drained trigger must not start a build now, with the scheduler `on`: it is inside
/// the night's window, where the train is the scheduler's, or the build would still be running
/// when the window opens. `None` too when the drain has nothing to start, so that the line
/// keeps saying why.
pub(crate) fn drain_hold(
    d: &Daemon,
    project: &ProjectCfg,
    train: Option<&str>,
    s: &Settings,
    f: &Facts,
) -> Option<String> {
    let cfg = &d.cfg.release_window;
    let nothing_new = f.newest.is_some() && f.landed == Some(0);
    if cfg.mode != Mode::On
        || !s.when_drained
        || !armed(s, f)
        || f.drained_since.is_none()
        || f.building
        || held(f)
        || nothing_new
    {
        return None;
    }
    let window = Window {
        start_min: cfg.start_min,
        end_min: cfg.end_min,
    };
    let night = window.night(f.now, f.tz_min);
    let clear = !night.contains(f.now)
        && f.now.saturating_add(usual_ms(d, project, train)) <= night.start_ms;
    (!clear).then(|| super::outlook(d, project, train).unwrap_or_else(|| WAITS.into()))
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
