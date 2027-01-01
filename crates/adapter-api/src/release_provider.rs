// SPDX-License-Identifier: GPL-3.0-or-later

//! The interface every way of building a release implements (task 1687, decision 1648).
//!
//! GitHub Actions is the first provider, not the only one. The trait has **no publish
//! operation**: making a build public is the owner's step, outside MASON. Destinations are
//! evidence checks, so "the upload step ran" and "the store has it" are separate facts.
//! `outcome` reports what was observed ([`RunEvidence`]); [`classify`] turns it into one of
//! the five outcomes of `docs/releases.md`, the same way for every provider.

use crate::service::ApiError;

/// The build a provider is asked to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseRef {
    pub version: String,
    pub build: u64,
    pub sha: String,
    pub tag: String,
}

/// A provider's address of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRef(pub String);

/// A dry run: what would run, and what is missing for it to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub would_run: Vec<String>,
    pub missing: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunState {
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepState {
    pub name: String,
    pub state: RunState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobState {
    pub name: String,
    pub state: RunState,
}

/// Where a run is now. For display; it never decides an outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSnapshot {
    pub state: RunState,
    pub steps: Vec<StepState>,
    pub jobs: Vec<JobState>,
    pub log_tail: Option<String>,
    /// Things the owner should see that decide nothing: a best-effort job that failed, a
    /// hash that could not be made. For display only.
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    pub url: String,
    /// Bytes, `0` when the provider does not say.
    pub size: u64,
    /// Lower-case hex, when the provider could hash it.
    pub sha256: Option<String>,
}

/// What the forge reports about the build's release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Draft,
    Published,
    Missing,
}

/// The draft release of a build, as `create_draft` found or made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub tag: String,
    /// The forge's id of the release, when it has one.
    pub id: Option<u64>,
    /// `false`: the draft was already there (a re-run found it).
    pub created: bool,
}

/// Who asks for a draft to be deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteBy {
    /// The owner's command.
    Owner,
    /// The runner, for its own `failed-before-upload` build.
    RunnerFailedBeforeUpload,
    /// The runner, for its own build whose tag it never pushed (the push was refused), so
    /// no run exists. Refused when the tag has a run.
    RunnerNeverStarted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ready,
    FailedBeforeUpload,
    FailedAfterUpload,
    Unconfirmed,
    Cancelled,
}

/// How the run itself ended, as observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunEnd {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    /// The provider cannot see the run (gone, unreachable).
    Unseen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DestinationState {
    NotAttempted,
    /// The destination lists the build.
    Confirmed,
    /// Attempted, and the check could not tell.
    Unconfirmed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub name: String,
    pub state: DestinationState,
}

/// What was observed of a finished (or unfinished) run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunEvidence {
    pub run: RunEnd,
    /// Some upload step began.
    pub upload_started: bool,
    pub destinations: Vec<Destination>,
    pub draft_complete: bool,
}

/// A job of a build that ran to an end: the runner labels it asked for, and when it ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RanJob {
    pub labels: Vec<String>,
    pub started_ms: u64,
    pub ended_ms: u64,
}

/// The outcome of the evidence, or `None` while the run is still going.
pub fn classify(e: &RunEvidence) -> Option<Outcome> {
    let attempted = e.upload_started
        || e.destinations
            .iter()
            .any(|d| d.state != DestinationState::NotAttempted);
    let failed = if attempted {
        Outcome::FailedAfterUpload
    } else {
        Outcome::FailedBeforeUpload
    };
    Some(match e.run {
        RunEnd::Running => return None,
        RunEnd::Cancelled => Outcome::Cancelled,
        RunEnd::Unseen => Outcome::Unconfirmed,
        RunEnd::Failed => failed,
        RunEnd::Succeeded => {
            let any = |s| e.destinations.iter().any(|d| d.state == s);
            if any(DestinationState::Failed) {
                Outcome::FailedAfterUpload
            } else if any(DestinationState::Unconfirmed) {
                Outcome::Unconfirmed
            } else if !e.draft_complete {
                failed
            } else {
                Outcome::Ready
            }
        }
    })
}

/// The reason of a job no runner ever took: the only kind the runner reruns by itself.
pub const NEVER_GOT_A_RUNNER: &str = "never got a runner";

/// A job that did not succeed or skip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FailedJob {
    pub name: String,
    /// Why it is not the build's own failure (`None`: it is).
    pub infra: Option<String>,
    /// The train maps it to the `draft` step and no destination upload ran beside it, so it
    /// may have failed only because another job's assets are not there (task 3806).
    pub fills_draft: bool,
    /// The first of its steps that failed, when the provider lists steps (task 3853).
    pub step: Option<String>,
    /// What the system said went wrong with a job that failed of its own: the first of its
    /// failure annotations that says something (task 4334). Text from the workflow, unfiltered:
    /// show it only redacted, and never act on it.
    pub error: Option<String>,
}

/// Whether the failed jobs of one run may be run again by themselves: at least one never got a
/// runner, and each other one only fills the draft (decision 3455).
pub fn only_for_want_of_a_runner(failed: &[FailedJob]) -> bool {
    let runnerless = |j: &FailedJob| j.infra.as_deref() == Some(NEVER_GOT_A_RUNNER);
    failed.iter().any(runnerless) && failed.iter().all(|j| runnerless(j) || j.fills_draft)
}

/// Whether dropped jobs beside a failure of the build's own may be run again by themselves: at
/// least one never got a runner, and no job was `cancelled` for any other reason (task 4333).
pub fn runnerless_beside_a_failure(failed: &[FailedJob]) -> bool {
    failed
        .iter()
        .any(|j| j.infra.as_deref() == Some(NEVER_GOT_A_RUNNER))
        && failed
            .iter()
            .all(|j| j.infra.as_deref() != Some("cancelled"))
}

/// One of a build's runs, at its latest attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttemptedRun {
    /// The provider's id of the run, the same for every attempt of it.
    pub id: String,
    /// 1 for the first attempt; each rerun adds one.
    pub attempt: u32,
    /// Empty for a run that is still going or that succeeded.
    pub failed: Vec<FailedJob>,
}

/// Why an ended build failed, job by job.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunFailures {
    pub runs: Vec<AttemptedRun>,
}

/// What the provider did when asked to run a build's failed jobs again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rerun {
    /// The run to follow afterwards.
    pub run: RunRef,
    /// It accepted at least one rerun. False: nothing had a failed job to run again.
    pub accepted: bool,
    /// What it refused after accepting another: the workflow and why.
    pub refused: Vec<(String, ApiError)>,
}

/// What the workflows of a commit say about the job and step names a provider maps onto release
/// steps (task 3857).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NameCheck {
    /// Names that refuse the build: none of those mapped to `draft`, or to one destination, is
    /// in the workflows.
    pub refused: Vec<String>,
    /// Other mapped names no workflow has: told, never a refusal.
    pub missing: Vec<String>,
    /// The job names of the required workflows.
    pub jobs: Vec<String>,
    /// Why a workflow could not be read or understood; what depends on it was not checked.
    pub unread: Vec<String>,
}

/// An ended run in which no job or step mapped to `draft` was seen at all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftUnseen {
    /// The names mapped to `draft`.
    pub mapped: Vec<String>,
    /// The jobs that ran.
    pub jobs: Vec<String>,
}

/// The jobs of a run that did not fail: by name, a skipped one with its run's attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobEnds {
    pub passed: Vec<String>,
    pub skipped: Vec<(String, u32)>,
}

/// The most any attempt of a job ever ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ran {
    /// No attempt ran a step.
    Nothing,
    /// Steps ran, none of them an upload.
    Steps,
    /// A step of an upload started.
    Upload,
}

/// A way of building a release. Every method takes `&self`; errors are [`ApiError`].
pub trait ReleaseProvider: Send + Sync {
    fn name(&self) -> &'static str;
    /// Look for the mapped job and step names in the workflow files `(file name, text)` of the
    /// commit to be built. `None`: the provider maps no names.
    fn check_step_names(&self, _workflows: &[(String, String)]) -> Option<NameCheck> {
        None
    }
    /// `Some`: no job or step mapped to `draft` was seen in the run. `None`: one was, or the
    /// provider maps no names.
    fn draft_unseen(&self, _run: &RunRef) -> Result<Option<DraftUnseen>, ApiError> {
        Ok(None)
    }
    /// A dry run: what would run and what is missing.
    fn plan(&self, r: &ReleaseRef) -> Result<Plan, ApiError>;
    fn start(&self, r: &ReleaseRef) -> Result<RunRef, ApiError>;
    /// The run of `tag` at `sha`: both must match.
    fn locate(&self, tag: &str, sha: &str) -> Result<Option<RunRef>, ApiError>;
    /// The web page of the run, when the provider has one and has seen it.
    fn run_url(&self, _run: &RunRef) -> Result<Option<String>, ApiError> {
        Ok(None)
    }
    /// Steps, jobs and a log tail.
    fn poll(&self, run: &RunRef) -> Result<RunSnapshot, ApiError>;
    fn artifacts(&self, run: &RunRef) -> Result<Vec<Artifact>, ApiError>;
    /// What was observed, with evidence per destination. See [`classify`].
    fn outcome(&self, run: &RunRef) -> Result<RunEvidence, ApiError>;
    /// A build of `r` with every store upload skipped, for `mason release start --dry-run`.
    /// `None`: the provider has no safe way to run without releasing, and the normal build is
    /// never run in its place. It makes no tag, no draft and no bump.
    fn start_dry_run(&self, _r: &ReleaseRef) -> Result<Option<RunRef>, ApiError> {
        Ok(None)
    }
    /// Why the run failed, job by job. `None`: the provider cannot say, and nothing is rerun
    /// by itself.
    fn failures(&self, _run: &RunRef) -> Result<Option<RunFailures>, ApiError> {
        Ok(None)
    }
    /// The jobs of every run of an ended build, from what the provider read while it followed
    /// it: it asks nothing of the forge for this. `None`: it has none to give.
    fn ran_jobs(&self, _run: &RunRef) -> Result<Option<Vec<RanJob>>, ApiError> {
        Ok(None)
    }
    /// The end of the log of the failed job `job` of the run, a bounded text (task 3853).
    /// `None`: the provider keeps no log for it. An error: there is one and it cannot be read.
    fn failed_job_log(&self, _run: &RunRef, _job: &str) -> Result<Option<String>, ApiError> {
        Ok(None)
    }
    /// Run the failed jobs again; the run to follow afterwards.
    fn rerun_failed(&self, run: &RunRef) -> Result<RunRef, ApiError>;
    /// [`ReleaseProvider::rerun_failed`] saying what was done (the owner's retry). An error
    /// means nothing was accepted. A provider that asks for one rerun per run lists here the
    /// ones refused after another was accepted.
    fn rerun_reporting(&self, run: &RunRef) -> Result<Rerun, ApiError> {
        Ok(Rerun {
            run: self.rerun_failed(run)?,
            accepted: true,
            refused: vec![],
        })
    }
    /// Run these jobs, which no runner took, again and no other failed one (task 4333). A forge
    /// takes a rerun only once the run has ended, so at most one job of each provider run is
    /// asked for: the first of `jobs`, in their order, that the run lost. The rest are asked for
    /// when that attempt ends. `(provider run id, job)` of each accepted; an error means none
    /// was. A provider that cannot says so.
    fn rerun_jobs(
        &self,
        _run: &RunRef,
        _jobs: &[String],
    ) -> Result<Vec<(String, String)>, ApiError> {
        Err(ApiError::new(
            crate::service::ErrorKind::Invalid,
            "this provider cannot run single jobs again",
        ))
    }
    /// The release step `[release.steps]` maps the job `job` to, when the provider maps names.
    fn mapped_step(&self, _job: &str) -> Option<String> {
        None
    }
    /// The run's evidence as if the jobs `passed`, built outside the provider, had succeeded.
    /// Its run is `Succeeded` when nothing else is left undone. `None`: the provider cannot say.
    fn settled_with(
        &self,
        _run: &RunRef,
        _passed: &[String],
    ) -> Result<Option<RunEvidence>, ApiError> {
        Ok(None)
    }
    /// Which jobs of the run passed and which were skipped. `None`: the provider cannot say.
    fn job_ends(&self, _run: &RunRef) -> Result<Option<JobEnds>, ApiError> {
        Ok(None)
    }
    /// What any attempt of the job `job` ever ran. `None`: the provider cannot say.
    fn ran_before(&self, _run: &RunRef, _job: &str) -> Result<Option<Ran>, ApiError> {
        Ok(None)
    }
    /// Download the archives of the run's artifacts into the existing directory `dir`, each
    /// with the artifact's name.
    fn artifact_archives(
        &self,
        _run: &RunRef,
        _dir: &std::path::Path,
    ) -> Result<Vec<(String, std::path::PathBuf)>, ApiError> {
        Ok(vec![])
    }
    /// Put `file` into the draft of `tag` as the asset `name`, replacing one of that name. A
    /// release that is not a draft is refused.
    fn upload_asset(
        &self,
        tag: &str,
        _name: &str,
        _file: &std::path::Path,
    ) -> Result<(), ApiError> {
        Err(ApiError::new(
            crate::service::ErrorKind::Invalid,
            format!("this provider cannot upload an asset to {tag}"),
        ))
    }
    /// Stop the run. False when it was already over.
    fn cancel(&self, run: &RunRef) -> Result<bool, ApiError>;
    /// Find the run of `tag` again after a restart.
    fn resume(&self, tag: &str) -> Result<Option<RunRef>, ApiError>;
    /// Make the build's draft, before its tag is pushed so the workflows the tag fires have
    /// somewhere to upload (decision 1665: MASON creates the draft, workflows only upload).
    /// Titled `{version} (build {build})`, never marked latest, and idempotent: a re-run
    /// finds the draft of the tag and returns it with `created: false`.
    fn create_draft(&self, r: &ReleaseRef) -> Result<Draft, ApiError>;
    /// The assets attached to the build's release, with name, size, sha256 and url, so the
    /// runner can check them against the train's expected patterns. A provider that cannot
    /// list them says so: the draft step then fails rather than passing unchecked.
    fn draft_assets(&self, tag: &str) -> Result<Vec<Artifact>, ApiError> {
        Err(ApiError::new(
            crate::service::ErrorKind::Invalid,
            format!("this provider cannot list the assets of {tag}"),
        ))
    }
    /// Put `body` into the build's draft as its release notes (task 1697). Never a published
    /// release. A provider that cannot says so, and the notes then stay in the record only.
    fn set_notes(&self, tag: &str, _body: &str) -> Result<(), ApiError> {
        Err(ApiError::new(
            crate::service::ErrorKind::Invalid,
            format!("this provider cannot set the notes of {tag}"),
        ))
    }
    /// Draft, published or missing, as the forge reports it.
    fn visibility(&self, tag: &str) -> Result<Visibility, ApiError>;
    /// [`visibility`](Self::visibility) of each tag, in order. A forge that lists its releases
    /// answers all of them from one listing.
    fn visibilities(&self, tags: &[String]) -> Vec<Result<Visibility, ApiError>> {
        tags.iter().map(|t| self.visibility(t)).collect()
    }
    /// Only on the owner's command, or by the runner for its own `failed-before-upload`
    /// build. A published release is never deleted.
    fn delete_draft(&self, tag: &str, by: DeleteBy) -> Result<(), ApiError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use DestinationState as D;

    fn ev(run: RunEnd, up: bool, ds: &[DestinationState], draft: bool) -> RunEvidence {
        RunEvidence {
            run,
            upload_started: up,
            destinations: ds
                .iter()
                .map(|s| Destination {
                    name: "d".into(),
                    state: *s,
                })
                .collect(),
            draft_complete: draft,
        }
    }

    #[test]
    fn the_table() {
        use Outcome::*;
        use RunEnd as R;
        let cases = [
            (ev(R::Running, true, &[D::Confirmed], true), None),
            (ev(R::Cancelled, false, &[], false), Some(Cancelled)),
            (ev(R::Cancelled, true, &[D::Failed], false), Some(Cancelled)),
            (ev(R::Unseen, true, &[], false), Some(Unconfirmed)),
            (
                ev(R::Failed, false, &[D::NotAttempted], false),
                Some(FailedBeforeUpload),
            ),
            (ev(R::Failed, true, &[], false), Some(FailedAfterUpload)),
            (
                ev(R::Failed, false, &[D::Unconfirmed], false),
                Some(FailedAfterUpload),
            ),
            (
                ev(R::Succeeded, true, &[D::Confirmed, D::Failed], true),
                Some(FailedAfterUpload),
            ),
            (
                ev(R::Succeeded, true, &[D::Confirmed, D::Unconfirmed], true),
                Some(Unconfirmed),
            ),
            (
                ev(R::Succeeded, true, &[D::Confirmed], false),
                Some(FailedAfterUpload),
            ),
            (
                ev(R::Succeeded, false, &[], false),
                Some(FailedBeforeUpload),
            ),
            (
                ev(R::Succeeded, true, &[D::Confirmed, D::Confirmed], true),
                Some(Ready),
            ),
        ];
        for (i, (e, want)) in cases.iter().enumerate() {
            assert_eq!(classify(e), *want, "case {i}");
        }
    }

    #[test]
    fn the_trait_is_object_safe() {
        fn _f(_: std::sync::Arc<dyn ReleaseProvider>) {}
    }
}
