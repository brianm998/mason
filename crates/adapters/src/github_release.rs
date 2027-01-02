// SPDX-License-Identifier: GPL-3.0-or-later

//! The `github-actions` release provider (task 1689, decision 1674).
//!
//! A release build is the runs of the train's workflows on the tag. [`GitHubRelease`] starts
//! them (a `workflow_dispatch` of each, or nothing when the tag push the workflows listen to
//! is the start), then finds each workflow's run by **file, `head_sha`, tag ref and start
//! time**, never by the tag name alone: a reused tag name would otherwise latch onto an old
//! red run. Only a run of the train's own trigger is followed (task 3735): a
//! `workflow_dispatch` run for a dispatched train, a `push` run for a tag-fired one. A
//! workflow that keeps both triggers also has a run of the other kind, which says nothing
//! about the build. Jobs and steps are mapped onto the release steps through the train's table;
//! `::release-step` lines in a finished job's log are read for display only and decide
//! nothing. Required workflows decide the evidence, best-effort ones only add warnings.
//!
//! Nothing here publishes: `delete_draft` refuses a published release, and no request sets
//! `draft` to false.

use crate::github::{iso_ms, ActionJob, GitHub, WorkflowRun};
use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::{ApiError, ErrorKind};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// The eight steps of a build run (`docs/releases.md`).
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

/// Most bytes of an artifact or asset downloaded to be hashed.
const HASH_CAP: u64 = 512 * 1024 * 1024;
/// Most bytes of an artifact downloaded to be put into a draft.
const DRAFT_CAP: u64 = 4 * 1024 * 1024 * 1024;
/// Most bytes of a job log read.
const LOG_CAP: u64 = 4 * 1024 * 1024;
/// The largest log of a failed job that is downloaded to keep its end, and how much is kept.
const FAILED_LOG_CAP: u64 = 64 * 1024 * 1024;
const FAILED_LOG_BYTES: u64 = 64 * 1024;
const FAILED_LOG_LINES: usize = 300;
/// A run may be created a little before the clock MASON noted at the start.
const SLACK_MS: u64 = 60_000;

/// One workflow of the train.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrainWorkflow {
    /// The file under `.github/workflows`, `ios.yml`.
    pub file: String,
    /// A required workflow decides the outcome; a best-effort one only warns.
    pub required: bool,
}

/// The names of the dispatch inputs the train's workflows take. `None`: not sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrainInputs {
    pub version: Option<String>,
    pub build: Option<String>,
    pub git_ref: Option<String>,
    pub dry_run: Option<String>,
}

/// How a build is started and how its jobs and steps read as release steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Train {
    pub workflows: Vec<TrainWorkflow>,
    /// `true`: dispatch each workflow. `false`: the tag push starts them.
    pub dispatch: bool,
    pub inputs: TrainInputs,
    /// A job or step name, and the release step it is: one of [`STEPS`], or
    /// `destinations:<name>` for one destination.
    pub steps: Vec<(String, String)>,
}

/// Whether `s` names a release step (`destinations:<name>` included).
pub fn valid_step(s: &str) -> bool {
    STEPS.contains(&s)
        || s.strip_prefix("destinations:")
            .is_some_and(|n| !n.trim().is_empty())
}

impl Train {
    /// What is wrong with the table, naming the key.
    pub fn check(&self) -> Result<(), String> {
        if !self.workflows.iter().any(|w| w.required) {
            return Err("`workflows` must list at least one required workflow".into());
        }
        for (k, v) in &self.steps {
            if !valid_step(v) {
                return Err(format!(
                    "`steps` maps {k:?} to {v:?}, which is not a release step ({} or `destinations:<name>`)",
                    STEPS.join(", ")
                ));
            }
        }
        if !self.steps.iter().any(|(_, v)| v == "draft") {
            return Err("`steps` has no entry mapped to `draft`".into());
        }
        Ok(())
    }

    fn step_of(&self, name: &str) -> Option<&str> {
        self.steps
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// The address `start` returns: enough to find the runs again.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Run {
    tag: String,
    sha: String,
    since_ms: u64,
}

impl Run {
    fn parse(r: &RunRef) -> Result<Run, ApiError> {
        let v: Value = serde_json::from_str(&r.0)
            .map_err(|_| ApiError::new(ErrorKind::Invalid, "the run address is not ours"))?;
        let s = |k: &str| v[k].as_str().map(String::from);
        match (s("tag"), s("sha")) {
            (Some(tag), Some(sha)) => Ok(Run {
                tag,
                sha,
                since_ms: v["since_ms"].as_u64().unwrap_or(0),
            }),
            _ => Err(ApiError::new(
                ErrorKind::Invalid,
                "the run address has no tag or sha",
            )),
        }
    }

    fn to_ref(&self) -> RunRef {
        RunRef(json!({"tag": self.tag, "sha": self.sha, "since_ms": self.since_ms}).to_string())
    }
}

/// A workflow of the train and the run found for it.
struct Seen {
    wf: TrainWorkflow,
    run: Option<WorkflowRun>,
    jobs: Vec<ActionJob>,
}

/// A job or step that is a release step, as it stands.
struct Item {
    step: String,
    state: RunState,
    started: bool,
}

pub struct GitHubRelease {
    pub gh: GitHub,
    pub train: Train,
    /// Where downloads to be hashed go; removed after use.
    pub scratch: PathBuf,
    /// The base branch name, the ref a dry run is dispatched on.
    pub base: String,
    /// Per finished job: its `::release-step` lines and the end of its log.
    logs: Mutex<HashMap<u64, (Vec<String>, String)>>,
    hash_warnings: Mutex<Vec<String>>,
    /// Per unsuccessful job, its annotations as `(level, message)`, once they could be read.
    annotations: Mutex<HashMap<u64, Annotations>>,
}

/// Whether a tag's releases are published, a draft or not there.
fn visibility_of(rels: &[Value]) -> Visibility {
    if rels.iter().any(|r| r["draft"].as_bool() != Some(true)) {
        Visibility::Published
    } else if !rels.is_empty() {
        Visibility::Draft
    } else {
        Visibility::Missing
    }
}

type Annotations = Vec<(String, String)>;

/// Whether an annotation only says that something failed, not what.
fn says_nothing(message: &str) -> bool {
    let m = message.trim();
    m.is_empty()
        || m.starts_with("Process completed with exit code ")
        || (m.starts_with("The process ") && m.contains(" failed with exit code "))
        || m == "The operation was canceled."
}

/// The jobs of builds whose runs were all seen ended, by run address. Kept for the process,
/// because the provider that follows a build is not the one asked afterwards.
static ENDED: Mutex<Vec<(String, Vec<RanJob>)>> = Mutex::new(Vec::new());
const ENDED_KEPT: usize = 32;

fn keep_ended(run: &Run, seen: &[Seen]) {
    let done = |s: &Seen| s.run.as_ref().is_some_and(|x| x.status == "completed");
    if !seen.iter().all(done) {
        return;
    }
    let jobs = seen
        .iter()
        .flat_map(|s| &s.jobs)
        .filter(|j| j.conclusion.as_deref() != Some("skipped"))
        .filter_map(|j| {
            let at = |t: &Option<String>| t.as_deref().map(iso_ms).filter(|ms| *ms > 0);
            Some(RanJob {
                labels: j.labels.clone(),
                started_ms: at(&j.started_at)?,
                ended_ms: at(&j.completed_at)?,
            })
        })
        .collect();
    let key = run.to_ref().0;
    let mut kept = ENDED.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|(k, _)| *k != key);
    kept.push((key, jobs));
    if kept.len() > ENDED_KEPT {
        kept.remove(0);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn invalid(m: impl Into<String>) -> ApiError {
    ApiError::new(ErrorKind::Invalid, m)
}

fn state_of(status: &str, conclusion: Option<&str>) -> RunState {
    match status {
        "completed" => match conclusion {
            Some("success") => RunState::Succeeded,
            Some("failure" | "timed_out" | "startup_failure" | "action_required") => {
                RunState::Failed
            }
            Some("cancelled") => RunState::Cancelled,
            // skipped, neutral, stale: it did not run.
            _ => RunState::Pending,
        },
        "in_progress" => RunState::Running,
        _ => RunState::Pending,
    }
}

fn started(status: &str, conclusion: Option<&str>) -> bool {
    status == "in_progress" || (status == "completed" && conclusion != Some("skipped"))
}

/// The worse of two displayed states.
fn worse(a: RunState, b: RunState) -> RunState {
    let rank = |s: RunState| match s {
        RunState::Failed => 4,
        RunState::Cancelled => 3,
        RunState::Running => 2,
        RunState::Pending => 1,
        RunState::Succeeded => 0,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// The last [`FAILED_LOG_LINES`] lines of a file, from at most its last [`FAILED_LOG_BYTES`].
fn file_tail(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let start = f.metadata()?.len().saturating_sub(FAILED_LOG_BYTES);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = vec![];
    f.take(FAILED_LOG_BYTES).read_to_end(&mut buf)?;
    Ok(tail(&String::from_utf8_lossy(&buf), FAILED_LOG_LINES))
}

/// `::release-step <name> [started|succeeded|failed]` lines of a log, as `name state`.
fn release_step_lines(log: &str) -> Vec<String> {
    log.lines()
        .filter_map(|l| {
            let at = l.find("::release-step")?;
            let mut w = l[at + "::release-step".len()..].split_whitespace();
            let name = w.next()?;
            let st = w.next().unwrap_or("succeeded");
            Some(format!("{name} {st}"))
        })
        .collect()
}

fn hex_sha256(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The name MASON gives a build's draft ("0.1.0 (build 7)") from its tag ("v0.1.0-7").
fn build_name(tag: &str) -> Option<String> {
    let (v, b) = tag.strip_prefix('v').unwrap_or(tag).rsplit_once('-')?;
    b.parse::<u64>().ok()?;
    Some(format!("{v} (build {b})"))
}

impl GitHubRelease {
    /// `base` is the project's base branch name: a dry run is dispatched on it.
    pub fn new(gh: GitHub, train: Train, scratch: PathBuf, base: String) -> GitHubRelease {
        GitHubRelease {
            gh,
            train,
            scratch,
            base,
            logs: Mutex::new(HashMap::new()),
            hash_warnings: Mutex::new(vec![]),
            annotations: Mutex::new(HashMap::new()),
        }
    }

    /// The event of the runs that are this train's builds.
    fn event(&self) -> &'static str {
        if self.train.dispatch {
            "workflow_dispatch"
        } else {
            "push"
        }
    }

    /// Every run of `file` for this build, newest first: on the tag, at the sha, created no
    /// earlier than the start (less the slack), started by the tag push or by a dispatch.
    fn runs_of(&self, file: &str, r: &Run) -> Result<Vec<WorkflowRun>, ApiError> {
        let mut runs = self.gh.workflow_file_runs(file, &r.tag)?;
        runs.retain(|x| {
            x.sha == r.sha
                && matches!(x.event.as_str(), "push" | "workflow_dispatch")
                && x.created_ms + SLACK_MS >= r.since_ms
        });
        Ok(runs)
    }

    /// The run of each workflow of the train for this build: the newest of [`Self::runs_of`]
    /// with the train's event. A run of the other event is not seen.
    fn seen(&self, r: &Run) -> Result<Vec<Seen>, ApiError> {
        let mut out = vec![];
        for wf in &self.train.workflows {
            let run = self
                .runs_of(&wf.file, r)?
                .into_iter()
                .find(|x| x.event == self.event());
            let jobs = match &run {
                Some(x) => self.gh.remote_run_jobs(x.id)?,
                None => vec![],
            };
            out.push(Seen {
                wf: wf.clone(),
                run,
                jobs,
            });
        }
        keep_ended(r, &out);
        Ok(out)
    }

    /// The jobs and steps of a run that are release steps.
    fn items(&self, jobs: &[ActionJob]) -> Vec<Item> {
        let mut v = vec![];
        for j in jobs {
            let c = j.conclusion.as_deref();
            if let Some(s) = self.train.step_of(&j.name) {
                v.push(Item {
                    step: s.into(),
                    state: state_of(&j.status, c),
                    started: started(&j.status, c),
                });
            }
            for st in &j.steps {
                let c = st.conclusion.as_deref();
                if let Some(s) = self.train.step_of(&st.name) {
                    v.push(Item {
                        step: s.into(),
                        state: state_of(&st.status, c),
                        started: started(&st.status, c),
                    });
                }
            }
        }
        v
    }

    fn end_of(run: &WorkflowRun) -> Option<RunEnd> {
        if run.status != "completed" {
            return None;
        }
        Some(match run.conclusion.as_deref() {
            Some("success") => RunEnd::Succeeded,
            Some("failure" | "timed_out" | "startup_failure") => RunEnd::Failed,
            Some("cancelled") => RunEnd::Cancelled,
            _ => RunEnd::Unseen,
        })
    }

    /// A job's annotations, read once; `None` (and asked again next time) if they cannot be.
    fn annotations_of(&self, job: u64) -> Option<Annotations> {
        if let Some(known) = self
            .annotations
            .lock()
            .ok()
            .and_then(|c| c.get(&job).cloned())
        {
            return Some(known);
        }
        let read = self.gh.job_annotation_levels(job)?;
        if let Ok(mut c) = self.annotations.lock() {
            c.insert(job, read.clone());
        }
        Some(read)
    }

    /// GitHub's own word that no runner took the job. A job an owner cancelled while it was
    /// still queued has no steps either, so the missing steps alone do not say it. An answer
    /// that cannot be read says no.
    fn not_acquired(&self, job: u64) -> bool {
        self.annotations_of(job)
            .is_some_and(|a| a.iter().any(|(_, m)| crate::ci_infra::not_acquired(m)))
    }

    /// The first failure annotation of a job that says what went wrong.
    fn error_of(&self, job: u64) -> Option<String> {
        self.annotations_of(job)?
            .into_iter()
            .find(|(level, m)| level == "failure" && !says_nothing(m))
            .map(|(_, m)| m)
    }

    /// [`crate::ci_infra::judge`]'s reason for a job that did not succeed or skip; `None` for a
    /// real failure.
    fn reason_of(&self, j: &ActionJob) -> Option<String> {
        let c = j.conclusion.as_deref().unwrap_or_default();
        let reason = crate::ci_infra::judge(c, !j.steps.is_empty(), None, &[], false)?;
        if reason == NEVER_GOT_A_RUNNER && !self.not_acquired(j.id) {
            return Some("cancelled".into());
        }
        Some(reason)
    }

    fn unsuccessful(j: &ActionJob) -> bool {
        !matches!(
            j.conclusion.as_deref(),
            Some("success" | "skipped" | "neutral") | None
        )
    }

    /// The jobs of a run that did not succeed or skip, as the runner judges them.
    fn failed_of(&self, s: &Seen) -> Vec<FailedJob> {
        let mut failed: Vec<FailedJob> = s
            .jobs
            .iter()
            .filter(|j| Self::unsuccessful(j))
            .map(|j| (j, self.reason_of(j)))
            .map(|(j, infra)| FailedJob {
                name: j.name.clone(),
                error: infra.is_none().then(|| self.error_of(j.id)).flatten(),
                infra,
                fills_draft: self.train.step_of(&j.name) == Some("draft"),
                step: j
                    .steps
                    .iter()
                    .find(|s| {
                        matches!(
                            s.conclusion.as_deref(),
                            Some("failure" | "timed_out" | "cancelled")
                        )
                    })
                    .map(|s| s.name.clone()),
            })
            .collect();
        // A rerun also runs the dependants of a failed job: after a destination upload ran in
        // this run, the draft job is not taken for a mere consequence.
        if failed.iter().any(|j| j.fills_draft) && self.destination_ran(&s.jobs) {
            failed.iter_mut().for_each(|j| j.fills_draft = false);
        }
        failed
    }

    /// A job a runner took started a destination upload.
    fn destination_ran(&self, jobs: &[ActionJob]) -> bool {
        jobs.iter()
            .filter(|j| self.reason_of(j).as_deref() != Some(NEVER_GOT_A_RUNNER))
            .any(|j| {
                self.items(std::slice::from_ref(j))
                    .iter()
                    .any(|i| i.step.starts_with("destinations") && i.started)
            })
    }

    /// How a workflow's run ended. One GitHub calls `cancelled` only because no runner took its
    /// jobs did not end by anyone's cancel: it failed.
    fn end_of_seen(&self, s: &Seen) -> Option<RunEnd> {
        let end = Self::end_of(s.run.as_ref()?)?;
        if end != RunEnd::Cancelled {
            return Some(end);
        }
        let failed = self.failed_of(s);
        // Beside a job that failed on its own, the run failed too (task 4333).
        let runnerless = only_for_want_of_a_runner(&failed)
            || (runnerless_beside_a_failure(&failed) && failed.iter().any(|j| j.infra.is_none()));
        Some(if runnerless { RunEnd::Failed } else { end })
    }

    fn evidence_of(&self, seen: &[Seen]) -> RunEvidence {
        let mut ends = vec![];
        let mut running = false;
        let mut upload_started = false;
        let mut dests: Vec<(String, Vec<RunState>, bool)> = vec![];
        let mut draft_complete = false;
        for s in seen {
            for it in self.items(&s.jobs) {
                if it.step.starts_with("destinations") && it.started {
                    upload_started = true;
                }
                if !s.wf.required {
                    continue;
                }
                if it.step == "draft" && it.state == RunState::Succeeded {
                    draft_complete = true;
                }
                if it.step.starts_with("destinations") {
                    let name = it
                        .step
                        .strip_prefix("destinations:")
                        .unwrap_or("destinations")
                        .to_string();
                    match dests.iter_mut().find(|d| d.0 == name) {
                        Some(d) => {
                            d.1.push(it.state);
                            d.2 |= it.started;
                        }
                        None => dests.push((name, vec![it.state], it.started)),
                    }
                }
            }
            if !s.wf.required {
                continue;
            }
            match self.end_of_seen(s) {
                Some(e) => ends.push(e),
                None => running = true,
            }
        }
        let run = if running {
            RunEnd::Running
        } else if ends.contains(&RunEnd::Failed) {
            RunEnd::Failed
        } else if ends.contains(&RunEnd::Cancelled) {
            RunEnd::Cancelled
        } else if ends.contains(&RunEnd::Unseen) {
            RunEnd::Unseen
        } else {
            RunEnd::Succeeded
        };
        let destinations = dests
            .into_iter()
            .map(|(name, states, any_started)| {
                let state = if states.contains(&RunState::Failed) {
                    DestinationState::Failed
                } else if !any_started {
                    DestinationState::NotAttempted
                } else if states.iter().all(|s| *s == RunState::Succeeded) {
                    DestinationState::Confirmed
                } else {
                    DestinationState::Unconfirmed
                };
                Destination { name, state }
            })
            .collect();
        RunEvidence {
            run,
            upload_started,
            destinations,
            draft_complete,
        }
    }

    /// `::release-step` lines and the log end of a finished job, read once.
    fn job_log(&self, id: u64) -> Option<(Vec<String>, String)> {
        if let Some(c) = self.logs.lock().ok()?.get(&id) {
            return Some(c.clone());
        }
        let _ = std::fs::create_dir_all(&self.scratch);
        let p = self.scratch.join(format!("job-{id}.log"));
        let ok = self.gh.job_log_capped(id, &p, LOG_CAP).ok()?;
        let text = ok.then(|| std::fs::read_to_string(&p).ok()).flatten();
        let _ = std::fs::remove_file(&p);
        let text = text?;
        let v = (release_step_lines(&text), tail(&text, 20));
        self.logs.lock().ok()?.insert(id, v.clone());
        Some(v)
    }

    /// The releases of `tag`. A draft that lost its tag (GitHub renames it `untagged-…`) is found
    /// by the train's name for that build and put back with a PATCH (task 2731).
    fn releases_of(&self, tag: &str) -> Result<Vec<Value>, ApiError> {
        Ok(self.pick(&self.gh.releases()?, tag))
    }

    /// [`releases_of`](Self::releases_of) `tag`, from a listing already read.
    fn pick(&self, all: &[Value], tag: &str) -> Vec<Value> {
        let name = build_name(tag);
        let mut out = vec![];
        for r in all {
            let mut r = r.clone();
            let t = r["tag_name"].as_str().unwrap_or_default();
            if t != tag {
                let lost = r["draft"].as_bool() == Some(true)
                    && t.starts_with("untagged-")
                    && name.is_some()
                    && r["name"].as_str() == name.as_deref();
                if !lost {
                    continue;
                }
                let Some(id) = r["id"].as_u64() else { continue };
                eprintln!("warning: release {id} (draft of {tag}) had tag_name {t}: repairing it");
                let mut fix = serde_json::json!({ "tag_name": tag });
                if let Some(c) = r["target_commitish"].as_str() {
                    fix["target_commitish"] = c.into();
                }
                if self.gh.update_release(id, fix).is_ok() {
                    r["tag_name"] = tag.into();
                }
            }
            out.push(r);
        }
        out
    }

    /// The assets of the release (draft or published) of `tag`, with name, size, sha256 and
    /// download url.
    fn release_assets(&self, tag: &str) -> Result<Vec<Artifact>, ApiError> {
        let mut out = vec![];
        for rel in self.releases_of(tag)? {
            for a in rel["assets"].as_array().into_iter().flatten() {
                let name = a["name"].as_str().unwrap_or_default().to_string();
                let sha256 = digest_hex(a["digest"].as_str()).or_else(|| {
                    let id = a["id"].as_u64()?;
                    self.hash_download(&name, |p| self.gh.download_release_asset(id, p, HASH_CAP))
                });
                out.push(Artifact {
                    url: a["browser_download_url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    size: a["size"].as_u64().unwrap_or(0),
                    name,
                    sha256,
                });
            }
        }
        Ok(out)
    }

    fn warn_hash(&self, m: String) {
        if let Ok(mut w) = self.hash_warnings.lock() {
            if !w.contains(&m) {
                w.push(m);
            }
        }
    }

    /// The sha256 of a download, and the file removed after.
    fn hash_download(
        &self,
        name: &str,
        get: impl FnOnce(&std::path::Path) -> Result<bool, ApiError>,
    ) -> Option<String> {
        let _ = std::fs::create_dir_all(&self.scratch);
        let p = self.scratch.join("hash.part");
        let r = get(&p);
        let out = match r {
            Ok(true) => hex_sha256(&p).ok(),
            Ok(false) => {
                self.warn_hash(format!("{name}: larger than the hash limit, no sha256"));
                None
            }
            Err(e) => {
                self.warn_hash(format!("{name}: no sha256 ({})", e.detail));
                None
            }
        };
        let _ = std::fs::remove_file(&p);
        out
    }
}

fn digest_hex(d: Option<&str>) -> Option<String> {
    d.and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64)
        .map(|h| h.to_ascii_lowercase())
}

impl ReleaseProvider for GitHubRelease {
    fn name(&self) -> &'static str {
        "github-actions"
    }

    fn plan(&self, r: &ReleaseRef) -> Result<Plan, ApiError> {
        let mut p = Plan::default();
        for w in &self.train.workflows {
            let how = if self.train.dispatch {
                format!("dispatch {} on {}", w.file, r.tag)
            } else {
                format!("the push of {} runs {}", r.tag, w.file)
            };
            p.would_run.push(if w.required {
                how
            } else {
                format!("{how} (best effort)")
            });
            if let Err(e) = self.gh.workflow_active(&w.file) {
                p.missing.push(format!("workflow {}: {}", w.file, e.detail));
            }
        }
        Ok(p)
    }

    fn start(&self, r: &ReleaseRef) -> Result<RunRef, ApiError> {
        let run = Run {
            tag: r.tag.clone(),
            sha: r.sha.clone(),
            since_ms: now_ms(),
        };
        if self.train.dispatch {
            let i = &self.train.inputs;
            let mut inputs = vec![];
            for (name, v) in [
                (&i.version, r.version.clone()),
                (&i.build, r.build.to_string()),
                (&i.git_ref, r.tag.clone()),
                (&i.dry_run, "false".to_string()),
            ] {
                if let Some(n) = name {
                    inputs.push((n.clone(), v));
                }
            }
            for w in &self.train.workflows {
                self.gh.dispatch_workflow(&w.file, &r.tag, &inputs)?;
            }
        }
        Ok(run.to_ref())
    }

    fn start_dry_run(&self, r: &ReleaseRef) -> Result<Option<RunRef>, ApiError> {
        let i = &self.train.inputs;
        // Only a dispatched workflow with a `dry_run` input can skip the uploads; a tag-fired
        // one cannot, and a dry run makes no tag.
        let (true, Some(dry)) = (self.train.dispatch, i.dry_run.as_ref()) else {
            return Ok(None);
        };
        let mut inputs = vec![(dry.clone(), "true".to_string())];
        for (name, v) in [
            (&i.version, r.version.clone()),
            (&i.build, r.build.to_string()),
            (&i.git_ref, r.sha.clone()),
        ] {
            if let Some(n) = name {
                inputs.push((n.clone(), v));
            }
        }
        // No tag exists, and GitHub takes only a branch or tag as the dispatch ref, so the run
        // is on the base branch; refuse if its tip is no longer the sha the gate checked.
        let tip = self.gh.branch_sha(&self.base)?;
        if tip != r.sha {
            return Err(invalid(format!(
                "the base branch {} moved from {} to {tip}; the dry run was not started",
                self.base, r.sha
            )));
        }
        for w in &self.train.workflows {
            self.gh.dispatch_workflow(&w.file, &self.base, &inputs)?;
        }
        Ok(Some(
            Run {
                tag: r.tag.clone(),
                sha: r.sha.clone(),
                since_ms: now_ms(),
            }
            .to_ref(),
        ))
    }

    fn locate(&self, tag: &str, sha: &str) -> Result<Option<RunRef>, ApiError> {
        let run = Run {
            tag: tag.into(),
            sha: sha.into(),
            since_ms: 0,
        };
        let any = self.seen(&run)?.iter().any(|s| s.run.is_some());
        Ok(any.then(|| run.to_ref()))
    }

    fn run_url(&self, run: &RunRef) -> Result<Option<String>, ApiError> {
        let r = Run::parse(run)?;
        for wf in &self.train.workflows {
            let found = self
                .runs_of(&wf.file, &r)?
                .into_iter()
                .find(|x| x.event == self.event());
            if let Some(x) = found.filter(|x| !x.url.is_empty()) {
                return Ok(Some(x.url));
            }
        }
        Ok(None)
    }

    fn ran_jobs(&self, run: &RunRef) -> Result<Option<Vec<RanJob>>, ApiError> {
        let key = Run::parse(run)?.to_ref().0;
        let kept = ENDED.lock().unwrap_or_else(|e| e.into_inner());
        Ok(kept.iter().find(|(k, _)| *k == key).map(|(_, j)| j.clone()))
    }

    fn poll(&self, run: &RunRef) -> Result<RunSnapshot, ApiError> {
        let r = Run::parse(run)?;
        let seen = self.seen(&r)?;
        let ev = self.evidence_of(&seen);
        let mut steps: Vec<(String, RunState)> = vec![];
        let mut jobs = vec![];
        let mut warnings = vec![];
        let mut log_tail = None;
        for s in &seen {
            for it in self.items(&s.jobs) {
                match steps.iter_mut().find(|x| x.0 == it.step) {
                    Some(x) => x.1 = worse(x.1, it.state),
                    None => steps.push((it.step, it.state)),
                }
            }
            for j in &s.jobs {
                jobs.push(JobState {
                    name: format!("{} / {}", s.wf.file, j.name),
                    state: state_of(&j.status, j.conclusion.as_deref()),
                });
            }
            if let Some(x) = &s.run {
                if !s.wf.required {
                    if let Some(RunEnd::Failed | RunEnd::Cancelled) = Self::end_of(x) {
                        warnings.push(format!(
                            "best-effort workflow {} ended {}",
                            s.wf.file,
                            x.conclusion.as_deref().unwrap_or("unknown")
                        ));
                    }
                }
            } else if s.wf.required {
                warnings.push(format!("no run of {} seen yet", s.wf.file));
            }
            // Reported steps and the end of a failed job's log, from finished jobs.
            for j in &s.jobs {
                if j.status != "completed" || j.id == 0 {
                    continue;
                }
                if let Some((lines, t)) = self.job_log(j.id) {
                    for l in lines {
                        let (n, st) = l.split_once(' ').unwrap_or((&l, "succeeded"));
                        let state = match st {
                            "failed" => RunState::Failed,
                            "started" => RunState::Running,
                            _ => RunState::Succeeded,
                        };
                        steps.push((format!("{n} (reported)"), state));
                    }
                    if j.conclusion.as_deref() == Some("failure") && log_tail.is_none() {
                        log_tail = Some(t);
                    }
                }
            }
        }
        steps.sort_by_key(|(n, _)| {
            let base = n.split(':').next().unwrap_or(n);
            STEPS.iter().position(|s| *s == base).unwrap_or(STEPS.len())
        });
        warnings.extend(
            self.hash_warnings
                .lock()
                .map(|w| w.clone())
                .unwrap_or_default(),
        );
        let state = match ev.run {
            RunEnd::Running if seen.iter().all(|s| s.run.is_none()) => RunState::Pending,
            RunEnd::Running => RunState::Running,
            RunEnd::Succeeded => RunState::Succeeded,
            RunEnd::Failed => RunState::Failed,
            RunEnd::Cancelled => RunState::Cancelled,
            RunEnd::Unseen => RunState::Pending,
        };
        Ok(RunSnapshot {
            state,
            steps: steps
                .into_iter()
                .map(|(name, state)| StepState { name, state })
                .collect(),
            jobs,
            log_tail,
            warnings,
        })
    }

    fn artifacts(&self, run: &RunRef) -> Result<Vec<Artifact>, ApiError> {
        let r = Run::parse(run)?;
        let mut out = vec![];
        for s in self.seen(&r)? {
            let Some(x) = s.run else { continue };
            for a in self
                .gh
                .run_artifacts(x.id)?
                .into_iter()
                .filter(|a| !a.expired)
            {
                let sha256 = digest_hex(a.digest.as_deref()).or_else(|| {
                    self.hash_download(&a.name, |p| self.gh.artifact_capped(a.id, p, HASH_CAP))
                });
                out.push(Artifact {
                    url: format!("{}/artifacts/{}", x.url, a.id),
                    name: a.name,
                    size: a.size,
                    sha256,
                });
            }
        }
        out.extend(self.release_assets(&r.tag)?);
        Ok(out)
    }

    fn check_step_names(&self, workflows: &[(String, String)]) -> Option<NameCheck> {
        Some(crate::workflow_names::check(&self.train, workflows))
    }

    fn draft_unseen(&self, run: &RunRef) -> Result<Option<DraftUnseen>, ApiError> {
        let seen = self.seen(&Run::parse(run)?)?;
        let is_draft = |i: &Item| i.step == "draft";
        if seen
            .iter()
            .filter(|s| s.wf.required)
            .any(|s| self.items(&s.jobs).iter().any(is_draft))
        {
            return Ok(None);
        }
        let mapped = self
            .train
            .steps
            .iter()
            .filter(|(_, v)| v == "draft")
            .map(|(k, _)| k.clone())
            .collect();
        let jobs = seen
            .iter()
            .flat_map(|s| {
                s.jobs
                    .iter()
                    .filter(|j| j.conclusion.as_deref() != Some("skipped"))
                    .map(|j| format!("{} / {}", s.wf.file, j.name))
            })
            .collect();
        Ok(Some(DraftUnseen { mapped, jobs }))
    }

    fn outcome(&self, run: &RunRef) -> Result<RunEvidence, ApiError> {
        let r = Run::parse(run)?;
        Ok(self.evidence_of(&self.seen(&r)?))
    }

    fn failures(&self, run: &RunRef) -> Result<Option<RunFailures>, ApiError> {
        let r = Run::parse(run)?;
        let mut runs = vec![];
        for s in self.seen(&r)? {
            let Some(x) = &s.run else { continue };
            let mut failed = vec![];
            if Self::end_of(x).is_some_and(|e| e != RunEnd::Succeeded) {
                failed = self.failed_of(&s);
                // A run that failed with no failed job is not one to rerun.
                if failed.is_empty() {
                    failed.push(FailedJob {
                        name: s.wf.file.clone(),
                        ..FailedJob::default()
                    });
                }
            }
            runs.push(AttemptedRun {
                id: x.id.to_string(),
                attempt: x.attempt,
                failed,
            });
        }
        Ok(Some(RunFailures { runs }))
    }

    fn failed_job_log(&self, run: &RunRef, job: &str) -> Result<Option<String>, ApiError> {
        let seen = self.seen(&Run::parse(run)?)?;
        let found = seen
            .iter()
            .flat_map(|s| &s.jobs)
            .find(|j| j.name == job && j.id != 0 && Self::unsuccessful(j));
        let Some(j) = found else {
            return Ok(None);
        };
        let cannot = |m: String| ApiError::new(ErrorKind::Unavailable, m);
        std::fs::create_dir_all(&self.scratch).map_err(|e| cannot(e.to_string()))?;
        let p = self.scratch.join(format!("failed-job-{}.log", j.id));
        let got = self.gh.job_log_capped(j.id, &p, FAILED_LOG_CAP);
        let out = match got {
            Ok(true) => file_tail(&p).map_err(|e| cannot(e.to_string())),
            Ok(false) => Err(cannot("the log is missing or too large to download".into())),
            Err(e) => Err(e),
        };
        let _ = std::fs::remove_file(&p);
        out.map(Some)
    }

    fn rerun_failed(&self, run: &RunRef) -> Result<RunRef, ApiError> {
        let done = self.rerun_reporting(run)?;
        match done.refused.into_iter().next() {
            Some((_, e)) => Err(e),
            None => Ok(done.run),
        }
    }

    fn rerun_reporting(&self, run: &RunRef) -> Result<Rerun, ApiError> {
        let r = Run::parse(run)?;
        let mut accepted = false;
        let mut refused = vec![];
        for s in self.seen(&r)? {
            if self.end_of_seen(&s) != Some(RunEnd::Failed) {
                continue;
            }
            let Some(x) = &s.run else { continue };
            match self.gh.rerun_failed(x.id) {
                Ok(()) => accepted = true,
                // One is running already: the others are still asked for, and this is told.
                Err(e) if accepted => refused.push((s.wf.file.clone(), e)),
                Err(e) => return Err(e),
            }
        }
        Ok(Rerun {
            run: run.clone(),
            accepted,
            refused,
        })
    }

    fn rerun_jobs(&self, run: &RunRef, jobs: &[String]) -> Result<Vec<(String, String)>, ApiError> {
        let r = Run::parse(run)?;
        let mut asked = vec![];
        let mut refused = None;
        for s in self.seen(&r)? {
            let Some(x) = &s.run else { continue };
            if Self::end_of(x).is_none_or(|e| e == RunEnd::Succeeded) {
                continue;
            }
            // Only a job no runner took: one that ran a step is never run again (3455).
            let found = jobs.iter().find_map(|name| {
                s.jobs.iter().find(|j| {
                    j.name == *name
                        && j.steps.is_empty()
                        && Self::unsuccessful(j)
                        && self.reason_of(j).as_deref() == Some(NEVER_GOT_A_RUNNER)
                })
            });
            let Some(j) = found else { continue };
            // GitHub also reruns the job's dependants, and the jobs API does not give them.
            let done = if self.destination_ran(&s.jobs) {
                Err(invalid(format!(
                    "a job that depends on {} could repeat a destination upload that already ran",
                    j.name
                )))
            } else {
                self.gh.rerun_job(j.id)
            };
            match done {
                Ok(()) => asked.push((x.id.to_string(), j.name.clone())),
                Err(e) => refused = refused.or(Some(e)),
            }
        }
        match refused {
            Some(e) if asked.is_empty() => Err(e),
            _ => Ok(asked),
        }
    }

    fn mapped_step(&self, job: &str) -> Option<String> {
        self.train.step_of(job).map(String::from)
    }

    fn settled_with(
        &self,
        run: &RunRef,
        passed: &[String],
    ) -> Result<Option<RunEvidence>, ApiError> {
        let mut seen = self.seen(&Run::parse(run)?)?;
        let mut running = false;
        let mut undone = false;
        for s in &mut seen {
            for j in &mut s.jobs {
                if passed.contains(&j.name) {
                    j.status = "completed".into();
                    j.conclusion = Some("success".into());
                    j.steps.clear();
                }
            }
            if !s.wf.required {
                continue;
            }
            running |= s.run.as_ref().is_none_or(|x| x.status != "completed");
            undone |= s.jobs.iter().any(|j| match j.conclusion.as_deref() {
                Some("success" | "neutral") => false,
                // The draft job is skipped when a job it needs was lost; a destination job
                // skipped for that has not uploaded.
                Some("skipped") => self
                    .train
                    .step_of(&j.name)
                    .is_some_and(|x| x.starts_with("destinations")),
                _ => true,
            });
        }
        let mut e = self.evidence_of(&seen);
        e.run = if running {
            RunEnd::Running
        } else if undone {
            RunEnd::Failed
        } else {
            RunEnd::Succeeded
        };
        Ok(Some(e))
    }

    fn job_ends(&self, run: &RunRef) -> Result<Option<JobEnds>, ApiError> {
        let mut out = JobEnds::default();
        for s in self.seen(&Run::parse(run)?)? {
            let Some(x) = &s.run else { continue };
            for j in s.jobs {
                match j.conclusion.as_deref() {
                    Some("success" | "neutral") => out.passed.push(j.name),
                    // An optional workflow's job is not one the release waits for.
                    Some("skipped") if s.wf.required => out.skipped.push((j.name, x.attempt)),
                    _ => {}
                }
            }
        }
        Ok(Some(out))
    }

    fn ran_before(&self, run: &RunRef, job: &str) -> Result<Option<Ran>, ApiError> {
        let r = Run::parse(run)?;
        let mut ran = Ran::Nothing;
        for wf in &self.train.workflows {
            for x in self.runs_of(&wf.file, &r)? {
                for j in self.gh.run_jobs_every_attempt(x.id)? {
                    // A job no runner took has no steps; its own state says nothing.
                    if j.name != job || j.steps.is_empty() {
                        continue;
                    }
                    let uploaded = self
                        .items(std::slice::from_ref(&j))
                        .iter()
                        .any(|i| i.step.starts_with("destinations") && i.started);
                    if uploaded {
                        return Ok(Some(Ran::Upload));
                    }
                    ran = Ran::Steps;
                }
            }
        }
        Ok(Some(ran))
    }

    fn artifact_archives(
        &self,
        run: &RunRef,
        dir: &std::path::Path,
    ) -> Result<Vec<(String, PathBuf)>, ApiError> {
        let r = Run::parse(run)?;
        let mut out = vec![];
        for s in self.seen(&r)? {
            let Some(x) = s.run else { continue };
            for a in self.gh.run_artifacts(x.id)? {
                if a.expired {
                    return Err(invalid(format!("the artifact {} has expired", a.name)));
                }
                let zip = dir.join(format!("{}.zip", a.id));
                if !self.gh.artifact_capped(a.id, &zip, DRAFT_CAP)? {
                    return Err(invalid(format!("the artifact {} is too large", a.name)));
                }
                out.push((a.name, zip));
            }
        }
        Ok(out)
    }

    fn upload_asset(&self, tag: &str, name: &str, file: &std::path::Path) -> Result<(), ApiError> {
        let rels = self.releases_of(tag)?;
        if rels.iter().any(|r| r["draft"].as_bool() != Some(true)) {
            return Err(invalid(format!(
                "the release of {tag} is not a draft: nothing is uploaded to it"
            )));
        }
        let Some(rel) = rels.first() else {
            return Err(ApiError::new(
                ErrorKind::NotFound,
                format!("{tag} has no draft"),
            ));
        };
        for a in rel["assets"].as_array().into_iter().flatten() {
            if a["name"].as_str() == Some(name) {
                if let Some(id) = a["id"].as_u64() {
                    self.gh.delete_release_asset(id)?;
                }
            }
        }
        let url = rel["upload_url"].as_str().unwrap_or_default();
        self.gh.upload_release_asset(url, name, file)
    }

    fn cancel(&self, run: &RunRef) -> Result<bool, ApiError> {
        let r = Run::parse(run)?;
        let mut any = false;
        let mut failed = None;
        // Every unfinished run of the build, the other event's too: a tag push run of a
        // dispatched train must not be left going. One that cannot be cancelled (it ended
        // meanwhile) does not keep the others running.
        for w in &self.train.workflows {
            for x in self.runs_of(&w.file, &r)? {
                if x.status == "completed" {
                    continue;
                }
                match self.gh.cancel_run(x.id) {
                    Ok(()) => any = true,
                    Err(e) => failed = failed.or(Some(e)),
                }
            }
        }
        failed.map_or(Ok(any), Err)
    }

    /// The newest run of the train's event of any train workflow on the tag. It has no start
    /// time to go by, so a reused tag can still be answered with an old run: the caller holds
    /// the sha.
    fn resume(&self, tag: &str) -> Result<Option<RunRef>, ApiError> {
        let mut newest: Option<WorkflowRun> = None;
        for w in &self.train.workflows {
            let runs = self.gh.workflow_file_runs(&w.file, tag)?;
            if let Some(x) = runs.into_iter().find(|x| x.event == self.event()) {
                if newest.as_ref().is_none_or(|n| x.id > n.id) {
                    newest = Some(x);
                }
            }
        }
        Ok(newest.map(|x| {
            Run {
                tag: tag.into(),
                sha: x.sha,
                since_ms: 0,
            }
            .to_ref()
        }))
    }

    fn create_draft(&self, r: &ReleaseRef) -> Result<Draft, ApiError> {
        // A re-run finds the release of the tag (drafts are not found by tag, so the list).
        let rels = self.releases_of(&r.tag)?;
        if let Some(found) = rels.first() {
            return Ok(Draft {
                tag: r.tag.clone(),
                id: found["id"].as_u64(),
                created: false,
            });
        }
        let made = self.gh.create_release(serde_json::json!({
            "tag_name": r.tag,
            "name": format!("{} (build {})", r.version, r.build),
            "target_commitish": r.sha,
            "draft": true,
            "prerelease": false,
            "make_latest": "false",
            "generate_release_notes": false,
        }))?;
        if made["draft"].as_bool() != Some(true) {
            return Err(invalid(format!(
                "GitHub made the release of {} but did not report it as a draft",
                r.tag
            )));
        }
        Ok(Draft {
            tag: r.tag.clone(),
            id: made["id"].as_u64(),
            created: true,
        })
    }

    fn draft_assets(&self, tag: &str) -> Result<Vec<Artifact>, ApiError> {
        self.release_assets(tag)
    }

    fn visibility(&self, tag: &str) -> Result<Visibility, ApiError> {
        Ok(visibility_of(&self.releases_of(tag)?))
    }

    fn visibilities(&self, tags: &[String]) -> Vec<Result<Visibility, ApiError>> {
        if tags.is_empty() {
            return vec![];
        }
        match self.gh.releases() {
            Ok(all) => tags
                .iter()
                .map(|t| Ok(visibility_of(&self.pick(&all, t))))
                .collect(),
            Err(e) => tags.iter().map(|_| Err(e.clone())).collect(),
        }
    }

    fn set_notes(&self, tag: &str, body: &str) -> Result<(), ApiError> {
        let rels = self.releases_of(tag)?;
        let draft = |r: &Value| r["draft"].as_bool() == Some(true);
        if rels.iter().any(|r| !draft(r)) {
            return Err(invalid(format!(
                "the release of {tag} is published: its notes are not changed"
            )));
        }
        let Some(first) = rels.first() else {
            return Err(ApiError::new(
                ErrorKind::NotFound,
                format!("{tag} has no draft"),
            ));
        };
        let Some(id) = first["id"].as_u64() else {
            return Err(invalid(format!("the draft of {tag} has no id")));
        };
        // A PATCH to a draft without `tag_name` can reset it to `untagged-…`: always send it.
        let mut edit = serde_json::json!({ "tag_name": tag, "body": body });
        if let Some(c) = first["target_commitish"].as_str() {
            edit["target_commitish"] = c.into();
        }
        self.gh.update_release(id, edit)
    }

    fn delete_draft(&self, tag: &str, by: DeleteBy) -> Result<(), ApiError> {
        let rels = self.releases_of(tag)?;
        let draft = |r: &Value| r["draft"].as_bool() == Some(true);
        if rels.iter().any(|r| !draft(r)) {
            return Err(invalid(format!(
                "the release of {tag} is published: it is never deleted"
            )));
        }
        if rels.is_empty() {
            return Err(ApiError::new(
                ErrorKind::NotFound,
                format!("{tag} has no draft"),
            ));
        }
        if by == DeleteBy::RunnerNeverStarted {
            for r in &rels {
                let sha = r["target_commitish"].as_str().unwrap_or_default();
                let run = Run {
                    tag: tag.into(),
                    sha: sha.into(),
                    since_ms: 0,
                };
                for w in &self.train.workflows {
                    if !self.runs_of(&w.file, &run)?.is_empty() {
                        return Err(invalid(format!(
                            "a run of {tag} exists: its draft is not deleted as never started"
                        )));
                    }
                }
            }
        }
        if by == DeleteBy::RunnerFailedBeforeUpload {
            for r in &rels {
                let sha = r["target_commitish"].as_str().unwrap_or_default();
                if !is_sha(sha) {
                    return Err(invalid(format!(
                        "the draft of {tag} does not name a commit: cannot tell its build failed before upload"
                    )));
                }
                let run = Run {
                    tag: tag.into(),
                    sha: sha.into(),
                    since_ms: 0,
                };
                if classify(&self.evidence_of(&self.seen(&run)?))
                    != Some(Outcome::FailedBeforeUpload)
                {
                    return Err(invalid(format!(
                        "the build of {tag} did not fail before upload: only the owner deletes its draft"
                    )));
                }
            }
        }
        for r in &rels {
            let id = r["id"]
                .as_u64()
                .ok_or_else(|| invalid("a release without an id"))?;
            self.gh.delete_release(id)?;
        }
        Ok(())
    }
}

/// `2026-12-05T10:00:00Z` in milliseconds, for fixtures and callers.
pub fn ms_of(iso: &str) -> u64 {
    iso_ms(iso)
}
