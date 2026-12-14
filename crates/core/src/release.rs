// SPDX-License-Identifier: GPL-3.0-or-later

//! The record of one build of a release train (docs/releases.md). Pure data: the engine
//! folds release events into these, the store keeps them in the `releases` table.

use crate::{ProjectId, ReleaseId, Timestamp};

/// Whether a build is private or public (docs/releases.md, "Visibility").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseVisibility {
    Draft,
    Public,
    Superseded,
    Discarded,
    Failed,
}

impl ReleaseVisibility {
    pub const ALL: [ReleaseVisibility; 5] = [
        ReleaseVisibility::Draft,
        ReleaseVisibility::Public,
        ReleaseVisibility::Superseded,
        ReleaseVisibility::Discarded,
        ReleaseVisibility::Failed,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ReleaseVisibility::Draft => "draft",
            ReleaseVisibility::Public => "public",
            ReleaseVisibility::Superseded => "superseded",
            ReleaseVisibility::Discarded => "discarded",
            ReleaseVisibility::Failed => "failed",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == s)
    }
}

/// How a build run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseOutcome {
    Ready,
    FailedBeforeUpload,
    FailedAfterUpload,
    Unconfirmed,
    Cancelled,
}

impl ReleaseOutcome {
    pub const ALL: [ReleaseOutcome; 5] = [
        ReleaseOutcome::Ready,
        ReleaseOutcome::FailedBeforeUpload,
        ReleaseOutcome::FailedAfterUpload,
        ReleaseOutcome::Unconfirmed,
        ReleaseOutcome::Cancelled,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ReleaseOutcome::Ready => "ready",
            ReleaseOutcome::FailedBeforeUpload => "failed-before-upload",
            ReleaseOutcome::FailedAfterUpload => "failed-after-upload",
            ReleaseOutcome::Unconfirmed => "unconfirmed",
            ReleaseOutcome::Cancelled => "cancelled",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == s)
    }
}

/// Where one step of a build stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseStepState {
    Started,
    Done,
    Failed,
    Skipped,
}

impl ReleaseStepState {
    pub const ALL: [ReleaseStepState; 4] = [
        ReleaseStepState::Started,
        ReleaseStepState::Done,
        ReleaseStepState::Failed,
        ReleaseStepState::Skipped,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ReleaseStepState::Started => "started",
            ReleaseStepState::Done => "done",
            ReleaseStepState::Failed => "failed",
            ReleaseStepState::Skipped => "skipped",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == s)
    }
}

/// One step of a build, with its timings (for "typical" durations).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseStep {
    pub name: String,
    pub state: ReleaseStepState,
    pub started_at: Timestamp,
    /// When it was done, failed or skipped.
    pub ended_at: Option<Timestamp>,
    /// Why it failed; empty otherwise.
    pub reason: String,
}

/// A provider run (a CI workflow run, say) that belongs to a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseProviderRun {
    pub step: String,
    pub provider: String,
    pub run_id: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseArtifact {
    pub name: String,
    pub location: String,
    /// Bytes; `0` when not recorded (an artifact logged before sizes were).
    pub size: u64,
    /// Lower-case hex; empty when not recorded.
    pub sha256: String,
}

/// One line of a build's release notes, with the ids of the tasks and commits it traces to
/// (task 1697). The ids are kept in the record and not printed in the body by default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteLine {
    /// `new`, `fixed`, `changed` or `internal`.
    pub section: String,
    pub text: String,
    /// Task ids (`#1234`) and short commit shas.
    pub ids: Vec<String>,
}

/// One build of a train.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildRecord {
    pub id: ReleaseId,
    pub project: ProjectId,
    pub train: String,
    /// Strictly greater than every earlier build number of the project's train.
    pub build: u64,
    pub version: String,
    pub tag: String,
    pub base_sha: String,
    pub trigger: String,
    pub previous_build: Option<u64>,
    pub last_public: Option<u64>,
    pub landed: u32,
    pub incoming: u32,
    pub log_path: String,
    /// The owner's reason for starting despite a CI that was not green; empty when none.
    pub ci_override: String,
    pub created_at: Timestamp,
    pub steps: Vec<ReleaseStep>,
    pub runs: Vec<ReleaseProviderRun>,
    pub artifacts: Vec<ReleaseArtifact>,
    pub notes: String,
    /// The owner (or anyone) edited the notes after they were drafted.
    pub notes_edited: bool,
    /// The lines the notes were made of, each with its task or commit ids.
    pub notes_lines: Vec<NoteLine>,
    /// The monitor-only "new since the previous build" list; never in the body.
    pub since_build: Vec<String>,
    /// `agent`, `fallback`, or empty when no notes were generated.
    pub notes_source: String,
    /// The tag the notes were counted from (the last public build then); empty when none.
    pub notes_baseline: String,
    /// A build that turned public after the owner edited these notes: they may repeat what
    /// that build shipped.
    pub stale_for: Option<u64>,
    pub outcome: Option<ReleaseOutcome>,
    pub errors: Vec<String>,
    /// Why the build was cancelled; empty when it was not.
    pub cancel_reason: String,
    pub visibility: ReleaseVisibility,
    /// What was seen when visibility last changed.
    pub observed: String,
}

impl BuildRecord {
    /// A build ends with an outcome or a cancel; after that no step, run or artifact is added.
    pub fn finished(&self) -> bool {
        self.outcome.is_some()
    }
}
