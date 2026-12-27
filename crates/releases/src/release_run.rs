// SPDX-License-Identifier: GPL-3.0-or-later

//! The pure transitions of the release runner (task 1695, docs/releases.md): the eight steps,
//! the gates and what each refuses with, what is cleaned up after each outcome, which retry is
//! allowed, where a restarted runner picks up, and which trains share a lock. No I/O: the
//! daemon gathers the facts and does what these functions say.

use crate::config::{is_public_word, Train};
use crate::history::{Plan, Refusal, Verdict};

/// The steps of a build run, in order, the same on every train.
pub const STEPS: [&str; 8] = [
    "releasable",
    "gate",
    "version",
    "bump",
    "push",
    "build",
    "destinations",
    "draft",
];

/// The step after `step`, or `None` after the last.
pub fn next_step(step: &str) -> Option<&'static str> {
    let i = STEPS.iter().position(|s| *s == step)?;
    STEPS.get(i + 1).copied()
}

/// Every refusal a gate can make, each with its own name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    BaseRed,
    BaseNotRemote,
    BuildRunning,
    CiNotGreen,
    SecretMissing,
    VersionInvalid,
    PublicDestination,
}

impl Gate {
    pub const ALL: [Gate; 7] = [
        Gate::BaseRed,
        Gate::BaseNotRemote,
        Gate::BuildRunning,
        Gate::CiNotGreen,
        Gate::SecretMissing,
        Gate::VersionInvalid,
        Gate::PublicDestination,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Gate::BaseRed => "base-red",
            Gate::BaseNotRemote => "base-not-remote",
            Gate::BuildRunning => "build-running",
            Gate::CiNotGreen => "ci-not-green",
            Gate::SecretMissing => "secret-missing",
            Gate::VersionInvalid => "version-invalid",
            Gate::PublicDestination => "public-destination",
        }
    }
}

/// A gate said no.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateRefusal {
    pub gate: Gate,
    pub reason: String,
}

impl std::fmt::Display for GateRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.gate.name(), self.reason)
    }
}

fn refuse<T>(gate: Gate, reason: impl Into<String>) -> Result<T, GateRefusal> {
    Err(GateRefusal {
        gate,
        reason: reason.into(),
    })
}

/// What the CI of the sha says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ci {
    Green,
    Red,
    Unknown,
}

/// The kinds of a train's destinations.
pub fn destination_kinds(train: &Train) -> Vec<String> {
    train
        .destinations
        .iter()
        .map(|d| d.kind().to_string())
        .collect()
}

/// The destination kinds that would make a build public. `parse` refuses them, so this is
/// the second look, for a configuration that did not come through `parse`.
pub fn public_destinations(kinds: &[String]) -> Vec<String> {
    kinds
        .iter()
        .filter(|k| is_public_word(k))
        .cloned()
        .collect()
}

/// The `releasable` step: no public destination, and every secret present. `secret` is the
/// text of the first one missing (`secrets::gate`), if any.
pub fn releasable(kinds: &[String], secret: Option<&str>) -> Result<(), GateRefusal> {
    let public = public_destinations(kinds);
    if !public.is_empty() {
        return refuse(
            Gate::PublicDestination,
            format!(
                "the train names a public destination ({}); MASON never publishes",
                public.join(", ")
            ),
        );
    }
    match secret {
        Some(s) => refuse(Gate::SecretMissing, s),
        None => Ok(()),
    }
}

/// What the `gate` step reads.
#[derive(Clone, Debug)]
pub struct GateFacts {
    /// The base is red now (a base check failed and is not fixed).
    pub base_red: bool,
    /// The local base's sha and the remote's. `None` for the remote: it cannot be read.
    pub local_sha: String,
    pub remote_sha: Option<String>,
    /// A build of this train that has not ended.
    pub running: Option<u64>,
    pub ci: Ci,
    /// The owner's reason for building on a sha whose CI is not green.
    pub ci_override: Option<String>,
    /// A pinned build (decision 3988): `local_sha` is the pinned commit, and this says whether
    /// it is on the remote base. `None`: not pinned, the base's tip is judged.
    pub pinned_on_base: Option<bool>,
}

/// The `gate` step. `Ok` carries the lines to log (an override is logged with its reason).
pub fn gate(f: &GateFacts) -> Result<Vec<String>, GateRefusal> {
    // `base_red` and the remote's head describe the tip, which a pinned build does not build.
    if f.base_red && f.pinned_on_base.is_none() {
        return refuse(Gate::BaseRed, "the base branch is red; fix it first");
    }
    match &f.remote_sha {
        _ if f.pinned_on_base == Some(true) => {}
        _ if f.pinned_on_base == Some(false) => {
            return refuse(
                Gate::BaseNotRemote,
                format!("{} is not on the remote base", short(&f.local_sha)),
            )
        }
        Some(r) if *r == f.local_sha => {}
        Some(r) => {
            return refuse(
                Gate::BaseNotRemote,
                format!(
                    "the local base is {} and the remote's is {}",
                    short(&f.local_sha),
                    short(r)
                ),
            )
        }
        None => {
            return refuse(
                Gate::BaseNotRemote,
                "the remote base cannot be read, so it cannot be compared with the local one",
            )
        }
    }
    if let Some(b) = f.running {
        return refuse(
            Gate::BuildRunning,
            format!("build {b} of this train is running"),
        );
    }
    let mut log = vec![];
    if f.ci != Ci::Green {
        let what = if f.ci == Ci::Red { "red" } else { "unknown" };
        match f.ci_override.as_deref().map(str::trim) {
            Some(why) if !why.is_empty() => log.push(format!(
                "owner override: CI on {} is {what}; building anyway because: {why}",
                short(&f.local_sha)
            )),
            _ => {
                return refuse(
                    Gate::CiNotGreen,
                    format!("CI on {} is {what}", short(&f.local_sha)),
                )
            }
        }
    }
    Ok(log)
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

/// The `version` step: the typed version, or the plan's default, against the one validation.
pub fn version_gate(plan: &Plan, typed: Option<&str>) -> Result<Verdict, GateRefusal> {
    let Some(v) = typed.or(plan.default_version.as_deref()) else {
        return refuse(Gate::VersionInvalid, "the rule cannot decide a version");
    };
    plan.check(v).map_err(|r: Refusal| GateRefusal {
        gate: Gate::VersionInvalid,
        reason: format!("{}: {}", r.rule.name(), r.message),
    })
}

/// How a build run ended, as far as cleanup cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Ready,
    FailedBeforeUpload,
    FailedAfterUpload,
    Unconfirmed,
    /// Cancelled; `uploaded`: some upload was attempted.
    Cancelled {
        uploaded: bool,
    },
}

/// What cleanup does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cleanup {
    pub delete_tag: bool,
    pub delete_draft: bool,
    pub revert_bump: bool,
    /// Keep the draft, marked failed (the owner's clear-failed deletes it).
    pub mark_draft_failed: bool,
}

/// The cleanup for an ending, or `None` while the run is still going: nothing is decided
/// about "nothing was uploaded" until the run has ended.
pub fn cleanup(ended: Option<Ended>) -> Option<Cleanup> {
    let remove = Cleanup {
        delete_tag: true,
        delete_draft: true,
        revert_bump: true,
        mark_draft_failed: false,
    };
    Some(match ended? {
        Ended::Ready | Ended::Unconfirmed => Cleanup::default(),
        Ended::FailedBeforeUpload | Ended::Cancelled { uploaded: false } => remove,
        Ended::FailedAfterUpload => Cleanup {
            mark_draft_failed: true,
            ..Cleanup::default()
        },
        Ended::Cancelled { uploaded: true } => Cleanup::default(),
    })
}

/// What a retry does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Retry {
    /// Run the failed jobs again into the same tag and draft.
    RerunSameTag,
    /// A new build of the same version with the next build number.
    NewBuild {
        version: String,
        build: u64,
    },
    Refused(String),
}

/// The retry after a build that ended `ended`. A pushed tag is never moved: a build whose tag
/// stays is re-run into it or left alone; one whose tag is gone gets a new build number.
pub fn retry(ended: Ended, provider_can_rerun: bool, version: &str, next_build: u64) -> Retry {
    let new = || Retry::NewBuild {
        version: version.to_string(),
        build: next_build,
    };
    match ended {
        Ended::FailedAfterUpload if provider_can_rerun => Retry::RerunSameTag,
        Ended::FailedAfterUpload | Ended::FailedBeforeUpload => new(),
        Ended::Cancelled { uploaded: false } => new(),
        Ended::Cancelled { uploaded: true } => Retry::Refused(
            "the build was cancelled after an upload was attempted; its tag stays: start a new build".into(),
        ),
        Ended::Ready => Retry::Refused("the build is ready; there is nothing to retry".into()),
        Ended::Unconfirmed => {
            Retry::Refused("the build is unconfirmed: watch its tag instead of retrying".into())
        }
    }
}

/// How far a step got, as the record shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    Started,
    Done,
    Failed,
    Skipped,
}

/// Where a restarted runner continues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resume {
    /// Run this step (again, when it was started and never ended: steps are idempotent).
    At(&'static str),
    /// Every step is done or skipped.
    Complete,
    /// A step failed: the outcome is decided, not resumed.
    Failed(&'static str),
}

/// From the steps a record holds, in the order they were written.
pub fn resume_from(steps: &[(String, Done)]) -> Resume {
    for name in STEPS {
        match steps.iter().find(|(n, _)| n == name).map(|(_, d)| *d) {
            Some(Done::Done | Done::Skipped) => {}
            Some(Done::Failed) => return Resume::Failed(name),
            Some(Done::Started) | None => return Resume::At(name),
        }
    }
    Resume::Complete
}

/// The lock a build takes: builds whose bump commits go to the same branch of the same
/// project share it, so two trains cannot bump one branch at once. A train with no bump
/// (`tag-only`) locks on its own name.
pub fn lock_key(project: u64, bump_branch: Option<&str>, train: &str) -> String {
    match bump_branch {
        Some(b) => format!("{project}:branch:{b}"),
        None => format!("{project}:train:{train}"),
    }
}
