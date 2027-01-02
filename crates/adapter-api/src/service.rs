// SPDX-License-Identifier: GPL-3.0-or-later

//! What the service adapters share: classified errors, conditional polling
//! and the three traits (Part 11): issue tracker, git host, build system.
//! Capabilities are declared, so the wizard, monitor and validator offer only
//! what a service can do.

use std::path::Path;

// ---- errors ------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// 404: what we ask about is not there. Will not change.
    NotFound,
    /// 422 and other refusals of the request itself. Will not change.
    Invalid,
    /// 401, or 403 that is not a rate limit: the credential cannot do this.
    Auth,
    /// Slow down: retry after this many seconds if the service said.
    RateLimited { retry_after_s: Option<u64> },
    /// 5xx or no answer: an outage. Retry with backoff.
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub kind: ErrorKind,
    pub detail: String,
}

impl ApiError {
    pub fn new(kind: ErrorKind, detail: impl Into<String>) -> ApiError {
        ApiError {
            kind,
            detail: detail.into(),
        }
    }

    /// Will retrying change anything? A permanent error raises attention at once and
    /// the poll then retries only every `max_backoff_s`, rather than each interval or never.
    pub fn permanent(&self) -> bool {
        matches!(
            self.kind,
            ErrorKind::NotFound | ErrorKind::Invalid | ErrorKind::Auth
        )
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.detail)
    }
}

impl std::error::Error for ApiError {}

/// Classify an HTTP answer. `None` for success (2xx) and 304.
pub fn classify(status: u16, headers: &[(String, String)], body: &str) -> Option<ApiError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    classify_at(now, status, headers, body)
}

/// [`classify`] at a given time (epoch seconds), which a refusal's `x-ratelimit-reset` is
/// counted from.
pub fn classify_at(
    now_s: u64,
    status: u16,
    headers: &[(String, String)],
    body: &str,
) -> Option<ApiError> {
    if (200..300).contains(&status) || status == 304 {
        return None;
    }
    let h = |n: &str| {
        headers
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.as_str())
    };
    let msg = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["message"].as_str().map(String::from))
        .unwrap_or_else(|| body.chars().take(200).collect());
    let detail = format!("HTTP {status}: {msg}");
    let exhausted = h("x-ratelimit-remaining") == Some("0");
    // `Retry-After`, or for GitHub's primary limit (which sends none) the time to its reset.
    let retry = h("retry-after")
        .and_then(|v| v.trim().parse().ok())
        .or_else(|| {
            (status == 429 || exhausted)
                .then(|| crate::github_budget::retry_after(headers, now_s))
                .flatten()
        });
    let limited = status == 429 || (status == 403 && (retry.is_some() || exhausted));
    Some(if limited {
        ApiError::new(
            ErrorKind::RateLimited {
                retry_after_s: retry,
            },
            detail,
        )
    } else {
        match status {
            404 => ApiError::new(ErrorKind::NotFound, detail),
            401 | 403 => ApiError::new(ErrorKind::Auth, detail),
            500..=599 => ApiError::new(ErrorKind::Unavailable, detail),
            _ => ApiError::new(ErrorKind::Invalid, detail),
        }
    })
}

// ---- conditional polling -----------------------------------------------------------

/// The longest wait after an outage ([`ErrorKind::Unavailable`]), so that recovery is noticed
/// within minutes. A poll with a long interval keeps its first retry, twice the interval.
const OUTAGE_BACKOFF_S: u64 = 300;

/// What one poll found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Observed {
    Changed {
        etag: Option<String>,
    },
    /// 304: nothing changed, and it did not count against the rate limit.
    Unchanged,
    Failed(ApiError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollEvent {
    /// New content: read it.
    Changed,
    Quiet,
    /// A transient problem: next try at this time (seconds on the caller's clock).
    Backoff {
        until: u64,
        why: String,
    },
    /// A permanent problem: the poll stops and the owner is told at once.
    Stopped {
        why: String,
    },
}

/// One thing being watched, with its ETag, its schedule and its backoff.
/// Pure: the caller supplies the clock and does the request.
#[derive(Clone, Debug)]
pub struct Poller {
    pub etag: Option<String>,
    pub interval_s: u64,
    pub max_backoff_s: u64,
    failures: u32,
    next_at: u64,
    stopped: Option<String>,
}

impl Poller {
    pub fn new(interval_s: u64) -> Poller {
        Poller {
            etag: None,
            interval_s,
            max_backoff_s: 3600,
            failures: 0,
            next_at: 0,
            stopped: None,
        }
    }

    pub fn stopped(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// Is it time to ask? A stopped poll asks again once per `max_backoff_s`: a transient
    /// 401 after a reboot must not end the poll for good.
    pub fn due(&self, now: u64) -> bool {
        now >= self.next_at
    }

    /// The owner opened the task: ask now, even if stopped (one try; a
    /// permanent error stops it again at once).
    pub fn refresh(&mut self) {
        self.stopped = None;
        self.next_at = 0;
    }

    pub fn observe(&mut self, now: u64, o: Observed) -> PollEvent {
        match o {
            Observed::Changed { etag } => {
                self.failures = 0;
                self.stopped = None;
                self.etag = etag;
                self.next_at = now + self.interval_s;
                PollEvent::Changed
            }
            Observed::Unchanged => {
                self.failures = 0;
                self.stopped = None;
                self.next_at = now + self.interval_s;
                PollEvent::Quiet
            }
            Observed::Failed(e) if e.permanent() => {
                self.stopped = Some(e.to_string());
                self.next_at = now + self.max_backoff_s;
                PollEvent::Stopped { why: e.to_string() }
            }
            Observed::Failed(e) => {
                self.failures += 1;
                let cap = match e.kind {
                    ErrorKind::Unavailable => self
                        .max_backoff_s
                        .min(OUTAGE_BACKOFF_S.max(self.interval_s.saturating_mul(2))),
                    _ => self.max_backoff_s,
                };
                let exp = self
                    .interval_s
                    .max(1)
                    .saturating_mul(1u64 << self.failures.min(20))
                    .min(cap);
                let wait = match e.kind {
                    // The service said how long; never come back sooner.
                    ErrorKind::RateLimited {
                        retry_after_s: Some(s),
                    } => s.max(1),
                    _ => exp,
                };
                self.next_at = now + wait;
                PollEvent::Backoff {
                    until: self.next_at,
                    why: e.to_string(),
                }
            }
        }
    }
}

// ---- git host ----------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostCaps {
    pub pull_requests: bool,
    pub labels: bool,
    pub checks: bool,
    pub merge_queue: bool,
    /// Can create a repository (`GitHostAdapter::create_repo`), for the New Project wizard.
    pub create_repo: bool,
}

/// A repository to create on a host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewRepo {
    /// The user or organisation to create it under; `None` is the token's own account.
    pub owner: Option<String>,
    pub name: String,
    pub private: bool,
    pub description: String,
}

/// A repository the host created (empty: the first push is the caller's).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreatedRepo {
    pub clone_url: String,
    pub ssh_url: String,
    pub web_url: String,
    pub default_branch: String,
}

/// The account a host token belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    pub login: String,
    /// The token's scopes where the host reports them (classic GitHub tokens); `None` when it
    /// does not (fine-grained tokens).
    pub scopes: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrRef {
    pub number: u64,
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrState {
    Open,
    Merged,
    /// Closed without merging (or dropped from a merge queue).
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checks {
    Pending,
    Green,
    Red,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review {
    /// No approval is required, or it was given.
    Satisfied,
    Required,
    ChangesRequested,
}

/// How far a host's checks are: `done` of `total` finished, and the name of one that is
/// running. Given only by a host that says (`HostCaps::checks`) and has them listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckCounts {
    pub done: u64,
    pub total: u64,
    pub running: Option<String>,
    /// The checks told apart by state, when the host can say.
    pub jobs: Option<CiJobCounts>,
}

/// CI jobs told apart by state. "Succeeded" is success, neutral and skipped (what counts
/// as green); "failed" is any other finished conclusion; "queued" is queued, waiting,
/// pending and requested; "running" is in progress.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiJobCounts {
    pub total: u64,
    pub queued: u64,
    pub running: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub running_names: Vec<String>,
}

impl CiJobCounts {
    /// Count one job by its `status` and `conclusion` as GitHub spells them.
    pub fn add(&mut self, name: &str, status: &str, conclusion: Option<&str>) {
        self.total += 1;
        match status {
            "completed" => match conclusion {
                Some("success" | "neutral" | "skipped") => self.succeeded += 1,
                _ => self.failed += 1,
            },
            "in_progress" => {
                self.running += 1;
                self.running_names.push(name.to_string());
            }
            _ => self.queued += 1,
        }
    }

    /// Add another set of counts into this one.
    pub fn merge(&mut self, o: &CiJobCounts) {
        self.total += o.total;
        self.queued += o.queued;
        self.running += o.running;
        self.succeeded += o.succeeded;
        self.failed += o.failed;
        self.running_names.extend(o.running_names.iter().cloned());
    }
}

/// The jobs of one workflow run that CI has not finished.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiRunJobs {
    pub workflow: String,
    pub jobs: CiJobCounts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrStatus {
    pub state: PrState,
    pub checks: Checks,
    /// Names of the checks that failed.
    pub failed: Vec<String>,
    pub review: Review,
    /// The head commit the status is about.
    pub head: String,
    /// Checks finished out of checks listed, when the host lists them.
    pub counts: Option<CheckCounts>,
    /// The failed checks one by one, with whether each looks like infrastructure. Empty
    /// when the host does not say (nothing is judged then).
    pub jobs: Vec<JobFailure>,
}

/// A failed CI job and, when the adapter judged it, why it looks like infrastructure
/// (`None`: a real failure of the change).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobFailure {
    pub workflow: String,
    pub job: String,
    pub infra: Option<String>,
    /// The end of the job's log (a few hundred lines), when the adapter could read it.
    pub log: Option<String>,
    /// Where to read the job on the host (the check's `details_url`), when it has a page.
    pub url: Option<String>,
    /// The failing tests the adapter read from the whole log, which `log` is only the end of.
    /// Empty when it names none or nothing reads them.
    pub names: Vec<String>,
    /// MASON cancelled the job's run: it says nothing about the change, and is no fault of the
    /// runner's.
    pub by_mason: bool,
}

pub trait GitHostAdapter: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> HostCaps;
    fn open_pr(&self, base: &str, head: &str, title: &str, body: &str) -> Result<PrRef, ApiError>;
    fn pr_status(&self, number: u64) -> Result<PrStatus, ApiError>;
    /// Merge once checks and review allow. Refused (`Invalid`) otherwise, and when the PR's head
    /// is no longer `sha`: only the verified commit may land.
    fn merge_pr(&self, number: u64, sha: &str) -> Result<(), ApiError>;
    /// Hand the PR to the host's own merge queue.
    fn enqueue(&self, number: u64) -> Result<(), ApiError>;
    fn close_pr(&self, number: u64) -> Result<(), ApiError>;
    /// Create a repository (only where `capabilities().create_repo`).
    fn create_repo(&self, _req: &NewRepo) -> Result<CreatedRepo, ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            "this host cannot create repositories",
        ))
    }
    /// Post a commit status (`state` is `success`, `failure`, `error` or `pending`) under
    /// `context` on the commit `sha`. A host that has no statuses refuses (`Invalid`).
    fn post_commit_status(
        &self,
        _sha: &str,
        _context: &str,
        _state: &str,
        _description: &str,
    ) -> Result<(), ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            "this host has no commit statuses",
        ))
    }
    /// Whose token this is.
    fn whoami(&self) -> Result<Account, ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            "this host cannot say whose token it is",
        ))
    }
}

// ---- tracker -----------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackerCaps {
    pub conditional_polling: bool,
    pub comments: bool,
    pub labels: bool,
    pub webhooks: bool,
    /// Can say what an issue is blocked by (`TrackerAdapter::blocked_by`).
    pub dependencies: bool,
}

/// An issue another issue is blocked by, as the tracker's own relationship says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocker {
    pub number: u64,
    pub open: bool,
}

/// One comment on an issue, as the tracker has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Comment {
    /// The tracker's own id for it; a comment is never taken in twice.
    pub id: String,
    pub author: String,
    pub body: String,
    /// When it was written, in ms; 0 when the tracker does not say.
    pub at_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub number: u64,
    pub title: String,
    pub body: String,
    /// `urgent`, `high`, `normal` or `low`, from the tracker's labels.
    pub priority: String,
    pub labels: Vec<String>,
    pub author: String,
    pub open: bool,
    /// A pull request, not an issue (trackers list both together).
    pub is_pr: bool,
    /// When the issue was filed, milliseconds since the epoch; 0 when the tracker does not say.
    pub created_ms: u64,
    /// When it last changed, milliseconds since the epoch; 0 when not said.
    pub updated_ms: u64,
    /// The issue's page, when the tracker has one; empty otherwise.
    pub url: String,
}

/// One poll of a list: new content with its ETag, or "unchanged".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listing {
    Items {
        items: Vec<Item>,
        etag: Option<String>,
    },
    NotModified,
}

pub trait TrackerAdapter: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> TrackerCaps;
    /// Every open item, and the items closed since the last listing, conditionally on `etag`.
    fn list(&self, etag: Option<&str>) -> Result<Listing, ApiError>;
    /// The account the tracker's token belongs to, when the tracker can say. Its own issues
    /// are not intake candidates.
    fn own_login(&self) -> Option<String> {
        None
    }
    /// The page cap, when the last `list` stopped at it with open items unread. The caller
    /// raises an attention item that names it.
    fn page_cap_hit(&self) -> Option<usize> {
        None
    }
    /// Mirror a state change out (best effort: the caller ignores failure).
    fn mirror(&self, item: &Item, note: &str) -> Result<(), ApiError>;
    fn close(&self, item: &Item, note: &str) -> Result<(), ApiError>;
    /// The issues of this repository that `number` is blocked by (the tracker's
    /// own relationship; text in the body is read by the caller). A tracker
    /// without the relationship says so in its capabilities and returns none.
    fn blocked_by(&self, _number: u64) -> Result<Vec<Blocker>, ApiError> {
        Ok(vec![])
    }
    /// Make the tracker say `priority` (`urgent`, `high`, `normal`, `low`) for
    /// issue `number`, so that its next listing agrees with a change the owner
    /// made here. The default does nothing: a tracker without labels keeps
    /// its own priority.
    fn set_priority(&self, _number: u64, _priority: &str) -> Result<(), ApiError> {
        Ok(())
    }
    /// The comments on issue `number` written at or after `since_ms`, oldest first. The default
    /// says the tracker cannot (its capabilities say `comments: false`).
    fn comments(&self, _number: u64, _since_ms: u64) -> Result<Vec<Comment>, ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            format!("the {} tracker cannot list comments", self.name()),
        ))
    }
    /// Put `label` on issue `number` (the owner took it into MASON). The default says the
    /// tracker cannot, and the caller records the admission itself.
    fn add_label(&self, _number: u64, _label: &str) -> Result<(), ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            format!("the {} tracker cannot label an issue", self.name()),
        ))
    }
}

// ---- build system ------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildCaps {
    /// Can run on an arbitrary ref (the candidate refs of `direct-ci`).
    pub arbitrary_ref: bool,
    pub per_job_results: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CiState {
    Pending,
    Green,
    Red {
        /// The jobs (or suites) that failed, when the system says.
        failed: Vec<String>,
        summary: String,
        /// The failed jobs judged one by one; empty when the system does not say.
        jobs: Vec<JobFailure>,
    },
}

/// What a landing's CI must show before it counts as verified (`[ci] workflow`, `[ci] required`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiRule {
    /// The workflow (file name or id) that must have run to its end.
    pub workflow: Option<String>,
    /// `<workflow name or file>/<job name>` (or a bare job name, or a commit status context):
    /// each must be present and have succeeded.
    pub required: Vec<String>,
}

/// The CI's answer for a landing: a verdict, or "nothing was verified" (a workflow whose jobs all
/// skipped, a required check that never reported). The second is not red: no task is blamed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CiVerdict {
    State(CiState),
    NotVerified(String),
}

/// A CI verdict that is Pending although every run of the commit on the ref is over: the
/// last run's conclusion and id, and why the verdict still waits (#2611). Data for a report
/// only; it is never a verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiHeld {
    pub conclusion: String,
    pub run: String,
    pub why: String,
}

/// What a CI run says about some named jobs of it (decision 1329).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobVerdict {
    /// At least one of the jobs has not finished (or the run has not started).
    Pending,
    /// Every one of the jobs passed (or was skipped), or the run is over and none failed.
    Green,
    /// These of the jobs failed.
    Red(Vec<String>),
}

/// What a CI run says about the jobs a re-run of a red batch is judged by (`focus_verdict`).
/// Stricter than [`JobVerdict`]: a job that was skipped, never ran, or ended cancelled / timed
/// out / failed to start proves nothing, and is not a pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusVerdict {
    /// At least one of the jobs has not finished (or the run has not started); the unfinished
    /// jobs of each workflow, for the stuck watch.
    Pending(Vec<CiRunJobs>),
    /// Every one of the jobs passed.
    Green,
    /// These jobs failed for a reason of the change (their `infra` is `None`).
    Red(Vec<JobFailure>),
    /// No job failed for a reason of the change, but some gave no answer: cancelled, timed out,
    /// failed to start, never ran, or failed for a reason of the runner (their `infra` says
    /// which). Nobody is to be blamed for it.
    NotVerified(Vec<JobFailure>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem(pub String);

/// One workflow's jobs, counted by where they are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiWorkflowJobs {
    pub workflow: String,
    pub queued: u32,
    pub running: u32,
    pub passed: u32,
    pub failed: u32,
    /// Names of the running jobs.
    pub running_names: Vec<String>,
    /// The run's address (`html_url`), when the system has one.
    pub url: String,
}

/// Where a CI run is, per workflow. Read only for display: it never decides a verdict.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiProgress {
    pub workflows: Vec<CiWorkflowJobs>,
}

/// One finished run that did not pass, and the attempt it is at (1 for the first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedRun {
    pub id: String,
    pub attempt: u32,
}

/// One workflow run of a commit, as the release gate reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitRun {
    /// The workflow's name (`CI`).
    pub workflow: String,
    /// The workflow's file (`.github/workflows/ci.yml`), when the system has one.
    pub path: String,
    /// `push`, `workflow_dispatch`, ...
    pub event: String,
    /// `queued`, `in_progress` or `completed`.
    pub status: String,
    /// `success`, `failure`, `skipped`, ... once completed.
    pub conclusion: Option<String>,
    pub url: String,
    /// The run's id in the system, when it has one (what `red_jobs` and `rerun_failed_jobs` take).
    pub id: String,
    /// 1 for the first attempt; a rerun makes it 2. 0: not known.
    pub attempt: u32,
}

pub trait BuildSystemAdapter: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> BuildCaps;
    /// The jobs of a finished run that did not pass, each judged (`infra` says a lost or never
    /// started runner, a dead network, ...). A system that cannot say refuses.
    fn red_jobs(&self, _run: &str, _workflow: &str) -> Result<Vec<JobFailure>, ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            "this CI system cannot list the jobs of a run",
        ))
    }
    /// Rerun the failed jobs of a finished run (a new attempt of the same run).
    fn rerun_failed_jobs(&self, _run: &str) -> Result<(), ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            "this CI system cannot rerun the failed jobs of a run",
        ))
    }
    /// The finished runs that did not pass, among those a landing's verdict is made of (on
    /// `git_ref`, above `floor` or adopted). A system that cannot rerun failed jobs refuses.
    fn red_attempts(
        &self,
        _run: &str,
        _git_ref: &str,
        _floor: u64,
    ) -> Result<Vec<RedRun>, ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            "this CI system cannot rerun the failed jobs of a run",
        ))
    }
    /// The newest runs on `branch` with the commit each ran on, in one listing. `None`: the
    /// system cannot list a branch.
    fn runs_of_branch(&self, _branch: &str) -> Result<Option<Vec<(String, CommitRun)>>, ApiError> {
        Ok(None)
    }

    /// Every run of the commit `sha`, whatever started it (the release gate's input). A system
    /// that cannot list a commit's runs refuses.
    fn commit_runs(&self, _sha: &str) -> Result<Vec<CommitRun>, ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            "this CI system cannot list the runs of a commit",
        ))
    }
    /// Start CI on `git_ref` at `sha`. Returns the run's id.
    fn trigger(&self, git_ref: &str, sha: &str) -> Result<String, ApiError>;
    fn status(&self, run: &str) -> Result<CiState, ApiError>;
    /// The state, and the jobs of each workflow told apart by state (a finished run's too).
    /// Reporting only: the state is what `status` gives. A system that cannot say gives none.
    fn status_detail(&self, run: &str) -> Result<(CiState, Vec<CiRunJobs>), ApiError> {
        Ok((self.status(run)?, vec![]))
    }
    /// `status_detail` of the runs `verdict` judges: those started on `git_ref` after `floor`.
    /// On a ref MASON pushed for the run, another ref's run of the same commit is no part of the
    /// answer, and a system that cancels on an early red must not cancel across refs. The
    /// default is `status_detail`, for systems whose run id is one run's own.
    fn status_detail_on(
        &self,
        run: &str,
        _git_ref: &str,
        _floor: u64,
    ) -> Result<(CiState, Vec<CiRunJobs>), ApiError> {
        self.status_detail(run)
    }
    /// How the named `jobs` of a run are doing, for a re-run of the jobs a landing batch's CI
    /// found red (decision 1329). `git_ref` is the branch the run was started on. The default
    /// reads the whole run's verdict: a system that cannot tell jobs apart is red for the jobs
    /// when it lists one of them as failed, and green when it is red for others only.
    fn job_verdict(
        &self,
        run: &str,
        _git_ref: &str,
        jobs: &[String],
    ) -> Result<JobVerdict, ApiError> {
        Ok(match self.status(run)? {
            CiState::Pending => JobVerdict::Pending,
            CiState::Green => JobVerdict::Green,
            CiState::Red { failed, .. } => {
                let hit: Vec<String> = jobs
                    .iter()
                    .filter(|j| failed.contains(j))
                    .cloned()
                    .collect();
                if hit.is_empty() {
                    JobVerdict::Green
                } else {
                    JobVerdict::Red(hit)
                }
            }
        })
    }
    /// How the named `jobs` of a run are doing, for judging a half of a split red batch by the
    /// jobs that were red (no other job decides, and nothing is waited for once these have an
    /// answer). Unlike [`Self::job_verdict`] it never reads a job that did not pass as a pass,
    /// and it does not cancel anything: the caller cancels the run when it has its answer. The
    /// default reads the whole run: red for others only counts as green for the jobs, a red whose
    /// every failed job looks like infrastructure as not verified.
    fn focus_verdict(
        &self,
        run: &str,
        _git_ref: &str,
        jobs: &[String],
    ) -> Result<FocusVerdict, ApiError> {
        let (state, detail) = self.status_detail(run)?;
        Ok(match state {
            CiState::Pending => FocusVerdict::Pending(detail),
            CiState::Green => FocusVerdict::Green,
            CiState::Red {
                failed, jobs: js, ..
            } => {
                let hit: Vec<JobFailure> = if js.is_empty() {
                    failed
                        .iter()
                        .filter(|f| jobs.contains(f))
                        .map(|f| JobFailure {
                            workflow: String::new(),
                            job: f.clone(),
                            infra: None,
                            log: None,
                            url: None,
                            ..Default::default()
                        })
                        .collect()
                } else {
                    js.into_iter().filter(|j| jobs.contains(&j.job)).collect()
                };
                if hit.is_empty() {
                    FocusVerdict::Green
                } else if hit.iter().all(|j| j.infra.is_some()) {
                    FocusVerdict::NotVerified(hit)
                } else {
                    FocusVerdict::Red(hit.into_iter().filter(|j| j.infra.is_none()).collect())
                }
            }
        })
    }
    /// The newest run id on `git_ref` now, read before a run is started on it, so that
    /// `status_own` can leave an earlier attempt's runs out. Systems whose runs have no shared
    /// ref answer 0.
    fn runs_floor(&self, _git_ref: &str) -> Result<u64, ApiError> {
        Ok(0)
    }
    /// The state of the runs of `run` that were started on `git_ref` after `floor` (what
    /// `runs_floor` gave): another branch's or workflow's run of the same commit, or an earlier
    /// attempt on the same ref, is no part of it. For a debt's CI run, whose commit is a base
    /// tip that has runs of its own. The default is `status`.
    fn status_own(&self, run: &str, _git_ref: &str, _floor: u64) -> Result<CiState, ApiError> {
        self.status(run)
    }
    /// The verdict a landing waits on: like `status_own`, but green only when `rule` is met
    /// (the configured workflow has run to its end, every required check passed, something
    /// passed at all). Missing pieces are pending. The default is `status_own`, the rule
    /// ignored, for systems that have no workflows or checks to name.
    fn verdict(
        &self,
        run: &str,
        git_ref: &str,
        floor: u64,
        _rule: &CiRule,
    ) -> Result<CiVerdict, ApiError> {
        self.status_own(run, git_ref, floor).map(CiVerdict::State)
    }
    /// The verdict, and, when it is Pending although every run is over, why (#2611). The
    /// default says nothing more than `verdict`.
    fn verdict_held(
        &self,
        run: &str,
        git_ref: &str,
        floor: u64,
        rule: &CiRule,
    ) -> Result<(CiVerdict, Option<CiHeld>), ApiError> {
        self.verdict(run, git_ref, floor, rule).map(|v| (v, None))
    }
    /// The jobs of the runs behind a red verdict that are not proven green, by name (red ones
    /// included): every job that did not end `success`, or `skipped` by the workflow's own
    /// conditions, every job `rule` requires that did not succeed, and whatever stands for jobs
    /// that may never have been listed (a run that did not finish). Read right after the
    /// verdict. Empty only when everything passed. A system that cannot tell refuses, and the
    /// caller takes nothing as proven; that is the default.
    fn unproven_jobs(
        &self,
        _run: &str,
        _git_ref: &str,
        _floor: u64,
        _rule: &CiRule,
    ) -> Result<Vec<String>, ApiError> {
        Err(ApiError::new(
            ErrorKind::Invalid,
            "this CI system cannot say how each job ended",
        ))
    }
    /// Job counts per workflow, for display. Systems that cannot say answer empty.
    fn progress(&self, _run: &str) -> Result<CiProgress, ApiError> {
        Ok(CiProgress::default())
    }
    /// `progress` of the runs `status_detail_on` reads. The default is `progress`.
    fn progress_on(&self, run: &str, _git_ref: &str, _floor: u64) -> Result<CiProgress, ApiError> {
        self.progress(run)
    }
    /// Cancel the unfinished runs of `run` (the id `trigger` gave) on `git_ref`, which MASON
    /// stops waiting on without a verdict. An empty `run` means every run on `git_ref`.
    /// Returns how many were cancelled. A system that cannot cancel does nothing.
    fn cancel(&self, _run: &str, _git_ref: &str) -> Result<usize, ApiError> {
        Ok(0)
    }
    /// MASON gave up on the runs of `run` on `git_ref` and started the same commit again on
    /// another ref: from now on they are no part of that commit's state. A system whose run id
    /// is the commit must leave them out, or the cancelled run would be read as red; one that
    /// gives every trigger its own id has nothing to do.
    fn disown(&self, _run: &str, _git_ref: &str) {}
    /// Does the repository at `repo` let CI run on a candidate ref?
    /// (`mason doctor` and, later, `mason init` use this.)
    fn doctor(&self, repo: &Path) -> Vec<Problem>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_primary_limit_waits_for_the_reset_header() {
        let hs = h(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1300"),
        ]);
        let kind = |now| classify_at(now, 403, &hs, "{\"message\":\"API rate limit exceeded\"}");
        assert_eq!(
            kind(1000).unwrap().kind,
            ErrorKind::RateLimited {
                retry_after_s: Some(300)
            }
        );
        // The reset just passed: wait a second, not none.
        assert_eq!(
            kind(1400).unwrap().kind,
            ErrorKind::RateLimited {
                retry_after_s: Some(1)
            }
        );
        // Retry-After still wins.
        let mut both = hs.clone();
        both.push(("retry-after".into(), "9".into()));
        assert_eq!(
            classify_at(1000, 403, &both, "").unwrap().kind,
            ErrorKind::RateLimited {
                retry_after_s: Some(9)
            }
        );
        // A 403 with quota left is still the credential's problem.
        let left = h(&[
            ("x-ratelimit-remaining", "12"),
            ("x-ratelimit-reset", "1300"),
        ]);
        assert_eq!(
            classify_at(1000, 403, &left, "").unwrap().kind,
            ErrorKind::Auth
        );
    }

    #[test]
    fn statuses_are_classified() {
        assert!(classify(200, &[], "").is_none() && classify(304, &[], "").is_none());
        assert_eq!(
            classify(404, &[], "{\"message\":\"Not Found\"}")
                .unwrap()
                .kind,
            ErrorKind::NotFound
        );
        assert_eq!(classify(422, &[], "{}").unwrap().kind, ErrorKind::Invalid);
        assert_eq!(classify(401, &[], "").unwrap().kind, ErrorKind::Auth);
        assert_eq!(classify(403, &[], "").unwrap().kind, ErrorKind::Auth);
        assert_eq!(
            classify(403, &h(&[("x-ratelimit-remaining", "0")]), "")
                .unwrap()
                .kind,
            ErrorKind::RateLimited {
                retry_after_s: None
            }
        );
        assert_eq!(
            classify(429, &h(&[("retry-after", "30")]), "")
                .unwrap()
                .kind,
            ErrorKind::RateLimited {
                retry_after_s: Some(30)
            }
        );
        assert_eq!(classify(503, &[], "").unwrap().kind, ErrorKind::Unavailable);
        assert!(classify(404, &[], "").unwrap().permanent());
        assert!(classify(422, &[], "").unwrap().permanent());
        assert!(!classify(503, &[], "").unwrap().permanent());
        assert!(!classify(429, &[], "").unwrap().permanent());
    }

    #[test]
    fn a_permanent_error_raises_at_once_and_retries_every_max_backoff() {
        let mut p = Poller::new(60);
        assert!(p.due(0));
        let e = p.observe(
            0,
            Observed::Failed(ApiError::new(ErrorKind::NotFound, "gone")),
        );
        assert!(matches!(e, PollEvent::Stopped { .. }));
        assert!(!p.due(3599), "a stopped poll waits max_backoff");
        assert!(p.due(3600), "... and then asks again by itself");
        assert_eq!(p.failures(), 0, "no retry was scheduled");
        // Opening the task asks once more; a permanent error stops it again.
        p.refresh();
        assert!(p.due(0));
        assert!(matches!(
            p.observe(
                0,
                Observed::Failed(ApiError::new(ErrorKind::Invalid, "still"))
            ),
            PollEvent::Stopped { .. }
        ));
    }

    #[test]
    fn a_401_then_a_success_clears_the_stop_and_keeps_polling() {
        let mut p = Poller::new(60);
        p.observe(0, Observed::Failed(ApiError::new(ErrorKind::Auth, "401")));
        assert!(p.stopped().is_some());
        assert!(p.due(3600));
        assert!(matches!(
            p.observe(3600, Observed::Unchanged),
            PollEvent::Quiet
        ));
        assert!(p.stopped().is_none());
        assert!(!p.due(3659) && p.due(3660), "back on its own interval");
    }

    #[test]
    fn outages_back_off_and_a_good_answer_resets() {
        let mut p = Poller::new(10);
        let out = || Observed::Failed(ApiError::new(ErrorKind::Unavailable, "down"));
        let mut waits = vec![];
        let mut now = 0;
        for _ in 0..4 {
            let PollEvent::Backoff { until, .. } = p.observe(now, out()) else {
                panic!()
            };
            waits.push(until - now);
            now = until;
        }
        assert_eq!(waits, [20, 40, 80, 160], "doubling");
        assert!(matches!(
            p.observe(now, Observed::Unchanged),
            PollEvent::Quiet
        ));
        assert_eq!(p.failures(), 0);
        assert!(!p.due(now + 5) && p.due(now + 10));
    }

    #[test]
    fn backoff_is_capped_and_a_rate_limit_waits_as_told() {
        let mut p = Poller::new(60);
        p.max_backoff_s = 300;
        let mut last = 0;
        for _ in 0..10 {
            if let PollEvent::Backoff { until, .. } = p.observe(
                0,
                Observed::Failed(ApiError::new(ErrorKind::Unavailable, "x")),
            ) {
                last = until;
            }
        }
        assert_eq!(last, 300);
        let e = ApiError::new(
            ErrorKind::RateLimited {
                retry_after_s: Some(900),
            },
            "slow down",
        );
        let PollEvent::Backoff { until, .. } = p.observe(1000, Observed::Failed(e)) else {
            panic!()
        };
        assert_eq!(until, 1900, "never sooner than the service said");
    }

    #[test]
    fn an_outage_waits_minutes_at_most_and_a_rate_limit_as_long_as_it_takes() {
        // The wait after each of `n` failures in a row, each asked when the last wait ends.
        fn waits(interval_s: u64, kind: ErrorKind, n: usize) -> Vec<u64> {
            let mut p = Poller::new(interval_s);
            let mut now = 0;
            (0..n)
                .map(|_| {
                    let e = ApiError::new(kind.clone(), "x");
                    let PollEvent::Backoff { until, .. } = p.observe(now, Observed::Failed(e))
                    else {
                        panic!()
                    };
                    let wait = until - now;
                    now = until;
                    wait
                })
                .collect()
        }
        let down = waits(20, ErrorKind::Unavailable, 8);
        assert_eq!(down, [40, 80, 160, 300, 300, 300, 300, 300]);
        // A long interval is never asked more often than its first retry was.
        assert_eq!(waits(600, ErrorKind::Unavailable, 3), [1200, 1200, 1200]);
        let told = |s| ErrorKind::RateLimited { retry_after_s: s };
        assert_eq!(waits(20, told(Some(1800)), 1), [1800]);
        assert_eq!(waits(20, told(None), 9).last(), Some(&3600));
    }

    #[test]
    fn changed_stores_the_etag() {
        let mut p = Poller::new(30);
        assert_eq!(
            p.observe(
                5,
                Observed::Changed {
                    etag: Some("\"a\"".into())
                }
            ),
            PollEvent::Changed
        );
        assert_eq!(p.etag.as_deref(), Some("\"a\""));
        assert!(!p.due(34) && p.due(35));
    }
}

#[cfg(test)]
mod create_repo_tests {
    use super::*;

    struct Bare;
    impl GitHostAdapter for Bare {
        fn name(&self) -> &'static str {
            "bare"
        }
        fn capabilities(&self) -> HostCaps {
            HostCaps::default()
        }
        fn open_pr(&self, _: &str, _: &str, _: &str, _: &str) -> Result<PrRef, ApiError> {
            unreachable!()
        }
        fn pr_status(&self, _: u64) -> Result<PrStatus, ApiError> {
            unreachable!()
        }
        fn merge_pr(&self, _: u64, _: &str) -> Result<(), ApiError> {
            unreachable!()
        }
        fn enqueue(&self, _: u64) -> Result<(), ApiError> {
            unreachable!()
        }
        fn close_pr(&self, _: u64) -> Result<(), ApiError> {
            unreachable!()
        }
    }

    #[test]
    fn a_host_without_the_capability_refuses_create_repo_and_whoami() {
        let e = Bare.create_repo(&NewRepo::default()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid);
        assert!(e.detail.contains("cannot create repositories"));
        assert_eq!(Bare.whoami().unwrap_err().kind, ErrorKind::Invalid);
        assert!(!Bare.capabilities().create_repo);
    }
}
