// SPDX-License-Identifier: GPL-3.0-or-later

//! Alerts for release failures (task 1705, decision 1825). A failed, unconfirmed or cancelled
//! build raises one alert, keyed `release:<build id>`, kind `release`, through the same
//! attention table the landing alerts use, so it reaches the monitor, sound, speech and push
//! by `attention::alerts_now` without a line in that protected file. `sync` raises what is
//! true now and clears what is not: it keeps no memory, so a restart or a repeat changes nothing.

use crate::landing::Landing;
use mason_core::*;
use mason_engine::World;
use mason_releases::failure::{classify, FailureClass};
use mason_releases::release_run::Ended;

pub const KIND: &str = "release";

/// The alert key of a build.
pub fn key(r: &BuildRecord) -> String {
    format!("release:{}", r.id.0)
}

/// The key of the "the fix loop stopped" alert of a build.
pub fn stop_key(r: &BuildRecord) -> String {
    format!("release-fix:{}", r.id.0)
}

fn ended_of(r: &BuildRecord) -> Option<Ended> {
    Some(match r.outcome? {
        ReleaseOutcome::Ready => Ended::Ready,
        ReleaseOutcome::FailedBeforeUpload => Ended::FailedBeforeUpload,
        ReleaseOutcome::FailedAfterUpload => Ended::FailedAfterUpload,
        ReleaseOutcome::Unconfirmed => Ended::Unconfirmed,
        ReleaseOutcome::Cancelled => Ended::Cancelled {
            uploaded: r.steps.iter().any(|s| s.name == "destinations"),
        },
    })
}

/// The step a build failed at and the words it failed with.
pub fn failure_text(r: &BuildRecord) -> (Option<&str>, String) {
    let step = r.steps.iter().find(|s| s.state == ReleaseStepState::Failed);
    let mut reason: Vec<&str> = step.map(|s| s.reason.as_str()).into_iter().collect();
    reason.extend(r.errors.iter().map(String::as_str));
    reason.push(&r.cancel_reason);
    reason.retain(|s| !s.is_empty());
    (step.map(|s| s.name.as_str()), reason.join("; "))
}

/// The class of a build that ended badly; `None` for one that is going or ready.
pub fn class_of(r: &BuildRecord) -> Option<FailureClass> {
    let (step, reason) = failure_text(r);
    classify(ended_of(r)?, step, &reason)
}

/// The build is still the train's latest word: no later build is going or ready, and the
/// owner has not discarded it.
fn current(w: &World, r: &BuildRecord) -> bool {
    r.visibility != ReleaseVisibility::Discarded
        && !w.releases.values().any(|x| {
            x.project == r.project
                && x.train == r.train
                && x.build > r.build
                && (!x.finished() || x.outcome == Some(ReleaseOutcome::Ready))
        })
}

/// The owner's text of the alert.
pub fn text_of(w: &World, r: &BuildRecord, c: FailureClass) -> String {
    let name = w.projects.get(&r.project).map_or("", |p| p.name.as_str());
    let outcome = r.outcome.map_or("", |o| o.name());
    format!(
        "Release {name} {} build {} ({outcome}, {}): {} Safe next: {}.",
        r.train,
        r.build,
        c.name(),
        c.sentence(),
        c.actions().join("; ")
    )
}

/// Raise the alert of every build that is a current failure and clear the others.
pub fn sync(w: &World, landing: &Landing) {
    for r in w.releases.values() {
        match class_of(r).filter(|_| current(w, r)) {
            Some(c) => landing.raise(r.project, &key(r), KIND, &text_of(w, r, c)),
            None => {
                landing.clear(r.project, &key(r));
                if class_of(r).is_none() || !current(w, r) {
                    landing.clear(r.project, &stop_key(r));
                }
            }
        }
    }
}

/// Keep the alerts true: look every few seconds.
pub fn spawn(d: &std::sync::Arc<crate::Daemon>) {
    crate::bg::spawn_loop(d, "release-alerts", move |weak| {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if let Ok(w) = d.world() {
            sync(&w, d.landing());
        }
        true
    });
}
