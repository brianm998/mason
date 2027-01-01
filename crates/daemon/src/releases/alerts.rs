// SPDX-License-Identifier: GPL-3.0-or-later

//! Alerts for release failures (task 1705, decision 1825; task 3753). Each train has at most
//! one, for its newest failed or unconfirmed build, keyed `release:<build id>`, kind `release`,
//! through the same attention table the landing alerts use, so it reaches the monitor by
//! `attention::alerts_now` without a line in that protected file; the routing of kind `release`
//! (`mason_core::notify`) takes it to sound, speech and the phone. `sync` raises what is true
//! now and clears what is not. A build MASON has lost track of, or one running far too long
//! (task 3759, [`super::lost`]), has its own alert, `release-lost:<build id>`.

use super::lost::Watch;
use crate::landing::Landing;
use mason_core::*;
use mason_engine::World;
use mason_releases::failure::{classify, FailureClass};
use mason_releases::release_run::Ended;

pub const KIND: &str = "release";

/// The run record the runner adds when it runs a build's failed jobs again.
pub const RETRY_MARK: &str = "owner-retry";

/// How the reason of a build whose provider run failed begins.
pub const RUN_FAILED: &str = "the build run ended Failed";

/// The alert key of a build.
pub fn key(r: &BuildRecord) -> String {
    format!("release:{}", r.id.0)
}

/// The key of the lost or slow warning of a build.
pub fn lost_key(r: &BuildRecord) -> String {
    format!("release-lost:{}", r.id.0)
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

/// The build failed or could not be confirmed (a cancelled or ready one has not).
fn failed(r: &BuildRecord) -> bool {
    matches!(
        r.outcome,
        Some(
            ReleaseOutcome::FailedBeforeUpload
                | ReleaseOutcome::FailedAfterUpload
                | ReleaseOutcome::Unconfirmed
        )
    )
}

/// A build that had ended badly and is being run again into the same tag (or is between a
/// failed step and its recorded outcome).
pub(crate) fn retrying(r: &BuildRecord) -> bool {
    !r.finished()
        && (r.runs.iter().any(|x| x.step == RETRY_MARK)
            || r.steps.iter().any(|s| s.state == ReleaseStepState::Failed))
}

/// The build that speaks for its train: the newest that ended ready, failed or unconfirmed, or
/// is being retried. A new build that is running, and a cancelled one, say nothing yet.
fn head<'a>(w: &'a World, project: ProjectId, train: &str) -> Option<&'a BuildRecord> {
    w.releases
        .values()
        .filter(|r| r.project == project && r.train == train)
        .filter(|r| {
            failed(r)
                || r.outcome == Some(ReleaseOutcome::Ready)
                || retrying(r)
                || r.runs.iter().any(|x| x.step == RETRY_MARK)
        })
        .max_by_key(|r| r.build)
}

/// The failure a train has open now, which the owner has not discarded.
pub fn open_failure<'a>(w: &'a World, project: ProjectId, train: &str) -> Option<&'a BuildRecord> {
    head(w, project, train).filter(|r| failed(r) && r.visibility != ReleaseVisibility::Discarded)
}

/// The failure the project card shows: the alert's build, also while its failed jobs are run
/// again into the same tag (the record then has no outcome).
pub fn current_failure<'a>(
    w: &'a World,
    project: ProjectId,
    train: &str,
) -> Option<&'a BuildRecord> {
    head(w, project, train)
        .filter(|r| (failed(r) || retrying(r)) && r.visibility != ReleaseVisibility::Discarded)
}

/// The card's words for `r`: the alert's line and when it failed (`now` decides whether the
/// date is shown). A build being run again has lost its reason from the record, so the line of
/// the alert kept for it speaks while there is one.
pub fn card_line(w: &World, landing: &Landing, r: &BuildRecord, now: u64) -> String {
    let kept = (!r.finished())
        .then(|| {
            let key = format!("landing:{}:{}", r.project.0, key(r));
            let found = landing.attention().into_iter().find(|a| a.0 == key)?;
            found.2.lines().next().map(str::to_string)
        })
        .flatten();
    let at = r
        .steps
        .iter()
        .find(|s| s.state == ReleaseStepState::Failed)
        .and_then(|s| s.ended_at)
        .or_else(|| {
            r.steps
                .iter()
                .filter_map(|s| s.ended_at)
                .max_by_key(|t| t.0)
        })
        .unwrap_or(r.created_at);
    format!(
        "{} ({})",
        kept.unwrap_or_else(|| line(w, r)),
        crate::ci_schedule::when_text(at.0, now)
    )
}

/// Why the build failed, on one line.
pub fn reason_of(r: &BuildRecord) -> String {
    let reason = r
        .steps
        .iter()
        .find(|s| s.state == ReleaseStepState::Failed)
        .map(|s| s.reason.as_str())
        .or_else(|| r.errors.first().map(String::as_str))
        .unwrap_or("");
    let reason = match reason.strip_prefix(RUN_FAILED) {
        // "iOS App: never got a runner; Server: failed" reads as a phrase.
        // Only the colon after a job's name goes: a job's error keeps its own.
        Some(jobs) => jobs
            .trim_start_matches(": ")
            .split("; ")
            .map(|job| job.replacen(": ", " ", 1))
            .collect::<Vec<_>>()
            .join(", "),
        None => reason.to_string(),
    };
    reason.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The words of a failure, shared by the alert, the project card and the Releases card:
/// project, train (unless it is the project's name), version, build, outcome and reason.
pub fn line(w: &World, r: &BuildRecord) -> String {
    let outcome = match r.outcome {
        Some(ReleaseOutcome::FailedAfterUpload) => "failed after upload",
        Some(ReleaseOutcome::Unconfirmed) => "unconfirmed",
        Some(ReleaseOutcome::Cancelled) => "cancelled",
        _ => "failed",
    };
    let reason = reason_of(r);
    let mut out = format!("{} {outcome}", title(w, r));
    if !reason.is_empty() {
        out = format!("{out}: {reason}");
    }
    out
}

/// Which build: project, train (unless it is the project's name), version and build number.
pub fn title(w: &World, r: &BuildRecord) -> String {
    let name = w.projects.get(&r.project).map_or("", |p| p.name.as_str());
    let train = if r.train == name {
        String::new()
    } else {
        format!(" {}", r.train)
    };
    format!("{name}{train} {} build {}", r.version, r.build)
}

/// The project id in an alert key `landing:<project>:release[-<what>]:<build id>`.
pub fn project_of_key(key: &str) -> Option<u64> {
    release_key_of(key).map(|k| k.0)
}

/// The page of the build an alert is about.
pub fn target_of_key(key: &str) -> Option<String> {
    release_key_of(key).map(|k| format!("mason://release/{}", k.1))
}

fn release_key_of(key: &str) -> Option<(u64, u64)> {
    let mut parts = key.strip_prefix("landing:")?.split(':');
    let project = parts.next()?.parse().ok()?;
    matches!(
        parts.next()?,
        "release" | "release-fix" | "release-lost" | "release-repeat" | "release-local"
    )
    .then_some(())?;
    Some((project, parts.next()?.parse().ok()?))
}

/// The alert's text: the shared line, then what to do about it (the banner's detail).
pub fn text_of(w: &World, r: &BuildRecord, c: FailureClass) -> String {
    format!(
        "{}\n{}: {} Safe next: {}.",
        line(w, r),
        c.name(),
        c.sentence(),
        c.actions().join("; ")
    )
}

/// Raise the alert of each train's open failure and clear the others. A build being retried
/// keeps the alert it has, so the same failure is not announced again.
pub fn sync(w: &World, landing: &Landing) {
    for r in w.releases.values() {
        // While this Mac stands in for a runner GitHub did not give (task 4335).
        let here = format!("release-local:{}", r.id.0);
        let said = super::runner::waiting_for_runner(r)
            .filter(|s| !r.finished() && s.starts_with(super::local_run::NO_MAC));
        match said {
            Some(said) => {
                let text = format!("{}: {said}", title(w, r));
                landing.raise(r.project, &here, KIND, &text);
            }
            None => landing.clear(r.project, &here),
        }
        let speaks = head(w, r.project, &r.train).is_some_and(|h| h.id == r.id);
        if speaks && retrying(r) {
            continue;
        }
        let open = open_failure(w, r.project, &r.train).is_some_and(|h| h.id == r.id);
        match class_of(r).filter(|_| open) {
            Some(c) => landing.raise(r.project, &key(r), KIND, &text_of(w, r, c)),
            None => {
                landing.clear(r.project, &key(r));
                landing.clear(r.project, &stop_key(r));
            }
        }
    }
}

/// Raise the warning of each build the watchdog flags and clear the others.
pub fn sync_lost(w: &World, landing: &Landing, watch: &Watch) {
    let flagged = watch.warnings(w);
    for r in w.releases.values() {
        match flagged.iter().find(|x| x.id == r.id) {
            Some(x) => {
                let text = format!("{}\n{}", x.line, x.detail);
                landing.raise(r.project, &lost_key(r), KIND, &text);
            }
            None => landing.clear(r.project, &lost_key(r)),
        }
    }
}

/// How often the watchdog looks. It asks a provider far less often
/// ([`super::lost::ASK_EVERY_MS`]).
const WATCH_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// Keep the alerts true: look now, so that a restart raises what stood before the first pass
/// over the alert table (which would otherwise clear it and announce it again), then every few
/// seconds.
pub fn spawn(d: &std::sync::Arc<crate::Daemon>) {
    if let Ok(w) = d.world() {
        sync(&w, d.landing());
    }
    crate::bg::spawn_loop(d, "release-alerts", move |weak| {
        crate::bg::sleep(std::time::Duration::from_secs(5));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if let Ok(w) = d.world() {
            sync(&w, d.landing());
            sync_lost(&w, d.landing(), &d.release_cmds.lost);
        }
        true
    });
    // Its own loop: a slow provider must not hold up the alerts above.
    crate::bg::spawn_loop(d, "release-watchdog", move |weak| {
        crate::bg::sleep(WATCH_EVERY);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        super::commands::watch_lost(&d);
        true
    });
}
