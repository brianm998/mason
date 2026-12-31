// SPDX-License-Identifier: GPL-3.0-or-later

//! The base-branch CI watch (s154, decision 0149): reads the CI host's own runs on the base
//! branch, files a task for a new red and, for a red gate, freezes the project's landing until
//! that job is green on the base again. Off unless the definition has `[watch.ci] enabled = true`.
//! The rules are in `mason_core::ci_watch`; this is the reading, the filing and the keeping.

use crate::config::CiKind;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::github_budget;
use mason_adapter_api::http::{Curl, Http, Request, Response, Transport};
use mason_adapter_api::service::{
    classify_at, BuildSystemAdapter, CommitRun, ErrorKind, JobFailure,
};
use mason_adapters::github::{ActionsJob, ActionsRun, GitHub};
use mason_core::ci_watch::{
    self as rules, Ctx, File, Filed, JobRec, JobState, RecentTask, RunRec, RunRef, Why,
};
use mason_core::*;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// How long a landed or closed task still counts as having covered a red (s551).
pub const LOOKBACK_MS: u64 = 7 * 24 * 3_600_000;

/// Lines of a failed job's log put in the task.
const LOG_LINES: usize = 60;

/// The most answers [`Memory`] keeps, and the most bytes of their bodies.
const KEPT_ANSWERS: usize = 256;
const KEPT_BYTES: usize = 32 << 20;

/// What the watch keeps between passes: GitHub's last answers by ETag, so a repeated `GET` is
/// conditional (a 304 is not charged to the quota), and until when a refusal for the quota said
/// to send nothing.
pub struct Memory {
    kept: Mutex<Kept>,
    max_answers: usize,
    max_bytes: usize,
    /// Epoch seconds.
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
}

#[derive(Default)]
struct Kept {
    /// By a hash of the credentials (never the token itself) and the URL: when last used, and
    /// the answer.
    answers: HashMap<(u64, String), (u64, Arc<Response>)>,
    bytes: usize,
    used: u64,
    refused_until: u64,
}

impl Default for Memory {
    fn default() -> Memory {
        let clock = || now_ms() / 1000;
        Memory::new(KEPT_ANSWERS, KEPT_BYTES, Box::new(clock))
    }
}

impl Memory {
    pub fn new(
        max_answers: usize,
        max_bytes: usize,
        clock: Box<dyn Fn() -> u64 + Send + Sync>,
    ) -> Memory {
        Memory {
            kept: Default::default(),
            max_answers,
            max_bytes,
            clock,
        }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Seconds still to wait after a refusal for the quota.
    pub fn wait_s(&self) -> Option<u64> {
        let left = self.kept().refused_until.saturating_sub((self.clock)());
        (left > 0).then_some(left)
    }

    /// The epoch second that wait ends.
    fn refused_until(&self) -> Option<u64> {
        let now = (self.clock)();
        Some(self.kept().refused_until).filter(|t| *t > now)
    }

    fn get(&self, key: &(u64, String)) -> Option<Arc<Response>> {
        let mut k = self.kept();
        k.used += 1;
        let used = k.used;
        let (at, answer) = k.answers.get_mut(key)?;
        *at = used;
        Some(answer.clone())
    }

    /// Keep `answer` (or forget the key's), dropping the least recently used past the bounds.
    fn put(&self, key: (u64, String), answer: Option<&Response>) {
        let mut k = self.kept();
        if let Some((_, old)) = k.answers.remove(&key) {
            k.bytes -= old.body.len();
        }
        let Some(answer) = answer.filter(|a| a.body.len() <= self.max_bytes) else {
            return;
        };
        k.used += 1;
        let used = k.used;
        k.bytes += answer.body.len();
        k.answers.insert(key, (used, Arc::new(answer.clone())));
        while k.answers.len() > self.max_answers || k.bytes > self.max_bytes {
            let Some(oldest) = k
                .answers
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some((_, old)) = k.answers.remove(&oldest) {
                k.bytes -= old.body.len();
            }
        }
    }
}

/// The watch's `Http`: a repeated `GET` of the API's JSON asks `If-None-Match` and a 304 gives
/// the remembered answer; after a refusal for the quota nothing is sent until its wait is over.
/// Downloads, redirects and requests without credentials pass through unremembered.
pub struct Conditional {
    pub inner: Arc<dyn Http>,
    pub memory: Arc<Memory>,
}

impl Conditional {
    fn refusal(&self) -> Option<Response> {
        let until = self.memory.refused_until()?;
        let wait = self.memory.wait_s()?;
        Some(Response {
            status: 403,
            headers: github_budget::refusal_headers(wait, until),
            body: format!(
                "{{\"message\":\"API rate limit exceeded (not sent: the CI watch waits {wait} s)\"}}"
            ),
        })
    }

    fn note_refusal(&self, r: &Response) {
        let now = (self.memory.clock)();
        let Some(e) = classify_at(now, r.status, &r.headers, &r.body) else {
            return;
        };
        if let ErrorKind::RateLimited { retry_after_s } = e.kind {
            let until = now + retry_after_s.unwrap_or(60).clamp(1, 3600);
            let mut k = self.memory.kept();
            k.refused_until = k.refused_until.max(until);
        }
    }
}

impl Http for Conditional {
    fn send(&self, r: &Request) -> Result<Response, Transport> {
        if let Some(refused) = self.refusal() {
            return Ok(refused);
        }
        let named = |name: &str| {
            r.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        // A job's log is not kept (it answers with a redirect), nor a caller's own condition.
        let key = named("authorization")
            .filter(|_| r.method == "GET" && named("if-none-match").is_none())
            .filter(|_| !r.url.ends_with("/logs"))
            .map(|auth| {
                let mut h = DefaultHasher::new();
                (auth, named("accept")).hash(&mut h);
                (h.finish(), r.url.clone())
            });
        let kept = key.as_ref().and_then(|k| self.memory.get(k));
        let resp = match kept.as_deref().and_then(|a| a.header("etag")) {
            Some(etag) => self.inner.send(&r.clone().with("If-None-Match", etag))?,
            None => self.inner.send(r)?,
        };
        self.note_refusal(&resp);
        let Some(key) = key else {
            return Ok(resp);
        };
        match resp.status {
            304 => Ok(kept.map_or(resp, |a| Response::clone(&a))),
            200 => {
                let json = resp
                    .header("content-type")
                    .is_none_or(|t| t.contains("json"));
                let keep = json && resp.header("etag").is_some();
                self.memory.put(key, keep.then_some(&resp));
                Ok(resp)
            }
            404 => {
                self.memory.put(key, None);
                Ok(resp)
            }
            _ => Ok(resp),
        }
    }

    fn download(&self, r: &Request, dest: &std::path::Path) -> Result<Response, Transport> {
        if let Some(refused) = self.refusal() {
            return Ok(refused);
        }
        let resp = self.inner.download(r, dest)?;
        self.note_refusal(&resp);
        Ok(resp)
    }

    fn download_capped(
        &self,
        r: &Request,
        dest: &std::path::Path,
        max: u64,
    ) -> Result<Option<Response>, Transport> {
        if let Some(refused) = self.refusal() {
            return Ok(Some(refused));
        }
        let resp = self.inner.download_capped(r, dest, max)?;
        if let Some(resp) = &resp {
            self.note_refusal(resp);
        }
        Ok(resp)
    }
}

/// Where the runs come from. The GitHub adapter is one; tests give another.
pub trait Source {
    fn runs(&self, branch: &str) -> Result<Vec<ActionsRun>, String>;
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String>;
    /// The base branch's runs that have not finished, asked only while a gate freeze is held.
    /// `runs` may or may not list them.
    fn unfinished_runs(&self, branch: &str) -> Result<Vec<ActionsRun>, String> {
        let mut runs = self.runs(branch)?;
        runs.retain(|r| r.conclusion.is_none());
        Ok(runs)
    }
    fn log_tail(&self, job: u64) -> Option<String>;
    /// The annotation messages of a job (where GitHub says it hit its time limit).
    fn annotations(&self, _job: u64) -> Option<String> {
        None
    }
    /// A longer end of the job's log, for finding which tests failed.
    fn log_long(&self, job: u64) -> Option<String> {
        self.log_tail(job)
    }
    /// Every run of a commit, finished or not, for the project card's CI reading (task 3061).
    /// A source that cannot say has none.
    fn commit_runs(&self, _sha: &str) -> Result<Vec<CommitRun>, String> {
        Ok(vec![])
    }
    /// The red jobs of a finished run, each judged, for telling a runner-less red from a real one.
    fn red_jobs(&self, _run: &str, _workflow: &str) -> Vec<JobFailure> {
        vec![]
    }
    /// Run the failed jobs of a finished run again (task 3292); a source that cannot says so.
    fn rerun_failed(&self, _run: u64) -> Result<(), String> {
        Err("this source cannot rerun jobs".into())
    }
    /// The runner labels a job asked for (`macos-latest`); none when the source cannot say.
    fn job_labels(&self, _run: u64, _job: u64) -> Vec<String> {
        vec![]
    }
}

impl Source for GitHub {
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        GitHub::rerun_failed(self, run).map_err(|e| e.to_string())
    }
    fn job_labels(&self, run: u64, job: u64) -> Vec<String> {
        self.remote_run_jobs(run)
            .unwrap_or_default()
            .into_iter()
            .find(|j| j.id == job)
            .map(|j| j.labels)
            .unwrap_or_default()
    }
    fn runs(&self, branch: &str) -> Result<Vec<ActionsRun>, String> {
        self.base_runs(branch).map_err(|e| e.to_string())
    }
    fn unfinished_runs(&self, branch: &str) -> Result<Vec<ActionsRun>, String> {
        self.base_unfinished_runs(branch).map_err(|e| e.to_string())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        self.run_jobs(run).map_err(|e| e.to_string())
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        self.job_log_tail(job, LOG_LINES)
    }
    fn log_long(&self, job: u64) -> Option<String> {
        self.job_log_tail(job, 4000)
    }
    fn commit_runs(&self, sha: &str) -> Result<Vec<CommitRun>, String> {
        BuildSystemAdapter::commit_runs(self, sha).map_err(|e| e.to_string())
    }
    fn red_jobs(&self, run: &str, workflow: &str) -> Vec<JobFailure> {
        BuildSystemAdapter::red_jobs(self, run, workflow).unwrap_or_default()
    }
    fn annotations(&self, job: u64) -> Option<String> {
        self.job_annotations(job)
    }
}

/// Reads each job's long log once per pass; the short tail is its last lines. The signatures
/// and the filed body come from the same fetch.
struct OnceLog<'a> {
    inner: &'a dyn Source,
    logs: std::cell::RefCell<std::collections::HashMap<u64, Option<String>>>,
}

impl Source for OnceLog<'_> {
    fn runs(&self, branch: &str) -> Result<Vec<ActionsRun>, String> {
        self.inner.runs(branch)
    }
    fn unfinished_runs(&self, branch: &str) -> Result<Vec<ActionsRun>, String> {
        self.inner.unfinished_runs(branch)
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        self.inner.jobs(run)
    }
    fn annotations(&self, job: u64) -> Option<String> {
        self.inner.annotations(job)
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        self.inner.rerun_failed(run)
    }
    fn job_labels(&self, run: u64, job: u64) -> Vec<String> {
        self.inner.job_labels(run, job)
    }
    fn commit_runs(&self, sha: &str) -> Result<Vec<CommitRun>, String> {
        self.inner.commit_runs(sha)
    }
    fn red_jobs(&self, run: &str, workflow: &str) -> Vec<JobFailure> {
        self.inner.red_jobs(run, workflow)
    }
    fn log_long(&self, job: u64) -> Option<String> {
        self.logs
            .borrow_mut()
            .entry(job)
            .or_insert_with(|| self.inner.log_long(job))
            .clone()
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        let long = self.log_long(job)?;
        let lines: Vec<&str> = long.lines().collect();
        Some(lines[lines.len().saturating_sub(LOG_LINES)..].join("\n"))
    }
}

/// What GitHub writes on a job it cut off at its `timeout-minutes`.
pub const TIMEOUT_NOTE: &str = "exceeded the maximum execution time";

/// The conclusion the rules should see for a job (decision 0660). GitHub reports a job that
/// hit its time limit as `cancelled`, the same as a job of a run a newer push superseded. On
/// the base branch (`cancel-in-progress` is off) a `cancelled` job inside a run that finished
/// `failure` or `success` is not superseded; it is a timeout when its annotations say so.
/// The annotation text is data from GitHub, not a measured duration.
pub fn job_conclusion(
    run_conclusion: Option<&str>,
    job_conclusion: Option<&str>,
    annotations: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if job_conclusion == Some("cancelled")
        && matches!(run_conclusion, Some("failure" | "success"))
        && annotations().is_some_and(|a| a.contains(TIMEOUT_NOTE))
    {
        return Some("timed_out".into());
    }
    job_conclusion.map(String::from)
}

/// The `== scripts/exit/sNN.sh` lines of a log, with whatever timestamp starts each line.
fn script_lines(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|l| l.contains("== scripts/exit/"))
        .collect()
}

/// How a red landing batch stands against the base branch's own CI (s174): each failed job
/// is looked up in the base's latest finished run of the same workflow, and the failing
/// tests of the two logs are compared. A base that cannot be read excuses nothing.
pub fn assess(
    src: &dyn Source,
    base: &str,
    jobs: &[mason_adapter_api::service::JobFailure],
) -> mason_core::red_base::Verdict {
    use mason_core::red_base as rb;
    let Ok(runs) = src.runs(base) else {
        return rb::Verdict::Blame;
    };
    let mut out = vec![];
    for j in jobs {
        // `runs` is newest first: the latest finished run of the workflow.
        let latest = runs
            .iter()
            .find(|r| r.workflow == j.workflow && r.conclusion.is_some());
        let state = match latest {
            None => rb::Base::Unknown,
            Some(r) => match src.jobs(r.id) {
                Err(_) => rb::Base::Unknown,
                Ok(bj) => match bj.iter().find(|b| b.name == j.job) {
                    None => rb::Base::Unknown,
                    Some(b) => match b.conclusion.as_deref() {
                        Some("success" | "neutral" | "skipped") => rb::Base::Green,
                        Some("failure") => rb::Base::Red(src.log_long(b.id)),
                        _ => rb::Base::Unknown,
                    },
                },
            },
        };
        out.push(rb::Job {
            workflow: j.workflow.clone(),
            job: j.job.clone(),
            log: j.log.clone(),
            base: state,
        });
    }
    rb::judge(&out)
}

/// Which of the named CI jobs are red in the base branch's latest finished run that has them
/// (s213): the landing's red ladder does not search for a culprit of a red the base already
/// has. A base that cannot be read, or has no such job, excuses nothing (the job is left out).
pub fn base_red_jobs(src: &dyn Source, base: &str, names: &[String]) -> Vec<String> {
    let Ok(runs) = src.runs(base) else {
        return vec![];
    };
    let finished: Vec<&ActionsRun> = runs.iter().filter(|r| r.conclusion.is_some()).collect();
    names
        .iter()
        .filter(|n| {
            // Newest first: the first finished run that has the job says how it stands.
            let state = finished.iter().take(10).find_map(|r| {
                src.jobs(r.id).ok().and_then(|jobs| {
                    jobs.iter()
                        .find(|b| &b.name == *n)
                        .map(|b| b.conclusion.as_deref() == Some("failure"))
                })
            });
            state == Some(true)
        })
        .cloned()
        .collect()
}

/// What is kept between passes, and what the status shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Saved {
    pub state: rules::State,
    /// Why the last pass could not look, until one can.
    pub error: Option<String>,
    pub checked_at: u64,
    /// The newest run of the base branch seen in the last pass, finished or not.
    pub latest: Option<LatestRun>,
    /// The project card's CI reading of the newest push commit (task 3061).
    pub card: Option<crate::ci_card::Reading>,
    /// Reruns asked for runs whose jobs never got a runner (task 3814).
    pub reruns: Vec<crate::ci_rerun::Record>,
    /// Excluded workflows that keep failing (task 3819).
    pub excluded_failing: Vec<String>,
    /// What the push runs are red from, kept across polls (task 3816).
    pub red: Option<mason_core::project_health::RedCause>,
    /// Which failures of the newest red full run have passed since (task 3818).
    pub settled: Option<crate::full_settled::Progress>,
}

/// The newest CI run on the base branch: shown on a freeze as what may lift it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LatestRun {
    pub sha: String,
    pub url: String,
    pub created_ms: u64,
    /// `None`: still running.
    pub conclusion: Option<String>,
}

fn opt(v: Option<u64>) -> Value {
    v.map_or(Value::Null, |n| json!(n))
}

pub fn encode(s: &Saved) -> String {
    let wfs: serde_json::Map<String, Value> = s
        .state
        .workflows
        .iter()
        .map(|(w, ws)| {
            let jobs: serde_json::Map<String, Value> = ws
                .jobs
                .iter()
                .map(|(j, js)| {
                    (
                        j.clone(),
                        json!({
                            "red": js.red, "known": js.known, "red_since": js.red_since,
                            "pending": js.pending,
                            "run": js.last_red.run, "job": js.last_red.job,
                            "sha": js.last_red.sha, "url": js.last_red.url,
                            "ticket": opt(js.ticket), "ticket_sigs": js.ticket_sigs, "checked": opt(js.checked),
                            "freeze": js.freeze,
                            "covered": js.covered, "landed_ms": opt(js.landed_ms),
                            "green_sha": js.green_sha, "first_red_sha": js.first_red_sha,
                            "at_ms": js.last_red.at_ms,
                            "timeouts": js.timeouts, "timeout_filed": js.timeout_filed,
                            "signatures": js.signatures,
                            "t_run": js.last_timeout.run, "t_job": js.last_timeout.job,
                            "t_sha": js.last_timeout.sha, "t_url": js.last_timeout.url,
                            "t_at_ms": js.last_timeout.at_ms,
                            "absent": js.absent, "full": js.full,
                        }),
                    )
                })
                .collect();
            let untested: Vec<Value> = ws
                .untested
                .iter()
                .map(|u| {
                    json!({"full": u.full, "runs": u.runs, "since_ms": u.since_ms,
                           "url": u.url, "jobs": u.jobs, "filed": u.filed})
                })
                .collect();
            (
                w.clone(),
                json!({"last_run": ws.last_run, "jobs": jobs, "untested": untested}),
            )
        })
        .collect();
    let filed: Vec<Value> = s
        .state
        .filed
        .iter()
        .map(|f| {
            json!({"key": f.key, "task": opt(f.task), "at": f.at, "urgent": f.urgent,
                   "proposed": f.proposed, "auto": f.auto, "url": f.url})
        })
        .collect();
    let latest = s.latest.as_ref().map(|l| {
        json!({"sha": l.sha, "url": l.url, "created_ms": l.created_ms, "conclusion": l.conclusion})
    });
    let card = s.card.as_ref().map(|c| {
        json!({"state": c.state, "line": c.line, "url": c.url, "sha": c.sha,
               "since_ms": c.since_ms, "read_ms": c.read_ms, "push_state": c.push_state,
               "full": c.full.as_ref().map(|f| json!({"state": f.state, "sha": f.sha,
                   "url": f.url, "since_ms": f.since_ms, "behind": f.behind,
                   "running": f.running, "workflow": f.workflow, "line": f.line}))})
    });
    json!({"workflows": wfs, "filed": filed, "error": s.error, "checked_at": s.checked_at,
           "latest": latest, "card": card, "reruns": crate::ci_rerun::encode(&s.reruns),
           "excluded_failing": s.excluded_failing,
           "red": s.red.as_ref().map(crate::basecause::encode),
           "settled": s.settled.as_ref().map(crate::full_settled::Progress::encode)})
    .to_string()
}

pub fn decode(text: &str) -> Saved {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let u = |x: &Value| x.as_u64().unwrap_or(0);
    let mut s = Saved {
        error: v["error"].as_str().map(String::from),
        checked_at: u(&v["checked_at"]),
        latest: v["latest"].as_object().map(|_| LatestRun {
            sha: v["latest"]["sha"].as_str().unwrap_or_default().to_string(),
            url: v["latest"]["url"].as_str().unwrap_or_default().to_string(),
            created_ms: u(&v["latest"]["created_ms"]),
            conclusion: v["latest"]["conclusion"].as_str().map(String::from),
        }),
        card: v["card"].as_object().map(|_| crate::ci_card::Reading {
            state: v["card"]["state"].as_str().unwrap_or_default().to_string(),
            line: v["card"]["line"].as_str().unwrap_or_default().to_string(),
            url: v["card"]["url"].as_str().unwrap_or_default().to_string(),
            sha: v["card"]["sha"].as_str().unwrap_or_default().to_string(),
            since_ms: u(&v["card"]["since_ms"]),
            read_ms: u(&v["card"]["read_ms"]),
            full: v["card"]["full"]
                .as_object()
                .map(|_| crate::ci_card::FullRun {
                    state: v["card"]["full"]["state"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    sha: v["card"]["full"]["sha"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    url: v["card"]["full"]["url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    since_ms: u(&v["card"]["full"]["since_ms"]),
                    behind: u(&v["card"]["full"]["behind"]) as u32,
                    running: v["card"]["full"]["running"].as_bool().unwrap_or(false),
                    workflow: v["card"]["full"]["workflow"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    line: v["card"]["full"]["line"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                }),
            push_state: v["card"]["push_state"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        }),
        reruns: crate::ci_rerun::decode(&v["reruns"]),
        excluded_failing: v["excluded_failing"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        red: crate::basecause::decode(&v["red"]),
        settled: crate::full_settled::Progress::decode(&v["settled"]),
        ..Saved::default()
    };
    for (w, wv) in v["workflows"].as_object().into_iter().flatten() {
        let mut ws = rules::WorkflowState {
            last_run: u(&wv["last_run"]),
            ..Default::default()
        };
        for uv in wv["untested"].as_array().into_iter().flatten() {
            ws.untested.push(rules::Untested {
                full: uv["full"].as_bool().unwrap_or(false),
                runs: u(&uv["runs"]) as u32,
                since_ms: u(&uv["since_ms"]),
                url: uv["url"].as_str().unwrap_or_default().to_string(),
                jobs: uv["jobs"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect(),
                filed: uv["filed"].as_bool().unwrap_or(false),
            });
        }
        for (j, jv) in wv["jobs"].as_object().into_iter().flatten() {
            ws.jobs.insert(
                j.clone(),
                JobState {
                    red: jv["red"].as_bool().unwrap_or(false),
                    known: jv["known"].as_bool().unwrap_or(false),
                    red_since: u(&jv["red_since"]),
                    green_sha: jv["green_sha"].as_str().unwrap_or_default().to_string(),
                    first_red_sha: jv["first_red_sha"].as_str().unwrap_or_default().to_string(),
                    pending: jv["pending"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(u)
                        .collect(),
                    last_red: RunRef {
                        run: u(&jv["run"]),
                        job: u(&jv["job"]),
                        sha: jv["sha"].as_str().unwrap_or_default().to_string(),
                        url: jv["url"].as_str().unwrap_or_default().to_string(),
                        at_ms: u(&jv["at_ms"]),
                    },
                    signatures: jv["signatures"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect(),
                    ticket: jv["ticket"].as_u64(),
                    ticket_sigs: jv["ticket_sigs"].as_array().map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    }),
                    checked: jv["checked"].as_u64(),
                    freeze: jv["freeze"].as_bool().unwrap_or(false),
                    covered: u(&jv["covered"]),
                    landed_ms: jv["landed_ms"].as_u64(),
                    timeouts: jv["timeouts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(u)
                        .collect(),
                    timeout_filed: jv["timeout_filed"].as_bool().unwrap_or(false),
                    absent: jv["absent"].as_u64().unwrap_or(0) as u32,
                    full: jv["full"].as_bool().unwrap_or(false),
                    last_timeout: RunRef {
                        run: u(&jv["t_run"]),
                        job: u(&jv["t_job"]),
                        sha: jv["t_sha"].as_str().unwrap_or_default().to_string(),
                        url: jv["t_url"].as_str().unwrap_or_default().to_string(),
                        at_ms: u(&jv["t_at_ms"]),
                    },
                },
            );
        }
        s.state.workflows.insert(w.clone(), ws);
    }
    for f in v["filed"].as_array().into_iter().flatten() {
        s.state.filed.push(Filed {
            key: f["key"].as_str().unwrap_or_default().to_string(),
            task: f["task"].as_u64(),
            at: u(&f["at"]),
            urgent: f["urgent"].as_bool().unwrap_or(false),
            proposed: f["proposed"].as_bool().unwrap_or(false),
            auto: f["auto"].as_bool().unwrap_or(false),
            url: f["url"].as_str().unwrap_or_default().to_string(),
        });
    }
    s
}

pub(crate) fn load(d: &Daemon, project: &str) -> Saved {
    d.store
        .ci_watch_state(project)
        .ok()
        .flatten()
        .map(|t| decode(&t))
        .unwrap_or_default()
}

fn save(d: &Daemon, project: &str, s: &Saved) {
    if let Err(e) = d.store.put_ci_watch_state(project, &encode(s), now_ms()) {
        tracing::warn!(project, "cannot keep the base-branch CI watch state: {e}");
    }
}

/// Whether five minutes have passed since the project's last look at CI runs for suite proof,
/// which this then is. Each project has its own clock: with one for all, the first project of a
/// pass took every turn.
fn ci_proof_due(last: &mut BTreeMap<ProjectId, u64>, pid: ProjectId, now: u64) -> bool {
    look_due(last, pid, 300, now)
}

/// Whether `every_s` have passed since the project's last look, which this then is.
fn look_due(last: &mut BTreeMap<ProjectId, u64>, pid: ProjectId, every_s: u64, now: u64) -> bool {
    let due = last
        .get(&pid)
        .is_none_or(|at| now.saturating_sub(*at) >= every_s.saturating_mul(1000));
    if due {
        last.insert(pid, now);
    }
    due
}

/// The commit the local base branch names: from the ref files, and from git only when they
/// cannot say (an idle pass starts no process).
fn base_sha(repo: &std::path::Path, base: &str) -> Result<String, mason_landing::git::GitError> {
    match crate::file_hold::read_ref(repo, base) {
        Some(sha) => Ok(sha),
        None => mason_landing::git::run(repo, &["rev-parse", base]),
    }
}

/// Seconds between two turns of the loop at most. A turn asks the CI host only about the projects
/// whose `[ci] poll_s` has passed.
const TICK_S: u64 = 20;

/// Start the watch. One loop looks at every project; a project whose definition has no
/// `[watch.ci]` costs nothing (no call to the CI host).
pub fn spawn(d: &Arc<Daemon>) {
    let memory = Arc::new(Memory::default());
    let mut proof_at = BTreeMap::new();
    let mut looked_at = BTreeMap::new();
    crate::bg::spawn_loop(d, "ci-watch", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if let Some(w) = github_budget::wait_s().or_else(|| memory.wait_s()) {
            // The GitHub quota is used up until its reset: nothing is asked, and nothing is
            // logged for it (the alert says it once).
            drop(d);
            crate::bg::sleep(Duration::from_secs(w.min(60)));
            return true;
        }
        let mut tick = TICK_S;
        for (pid, p) in &d.projects() {
            // A post-land hold on tests that only warn now is not waited for.
            crate::landing::lift_warned_hold(&d, *pid);
            // A freeze on suites no CI job covers (lint) lifts when they are green on a newer
            // base (task 3178).
            if let Ok(base) = base_sha(&p.path, &p.base) {
                crate::base_red_lift::spawn_suite_lift(&d, *pid, base.trim());
            }
            // Suites the CI jobs cover are recorded green from its runs, at most every five
            // minutes (#774); it needs no `[watch.ci]`.
            if d.current_def(*pid)
                .testing
                .suites
                .iter()
                .any(|s| !s.ci_jobs.is_empty())
                && memory.wait_s().is_none()
                && ci_proof_due(&mut proof_at, *pid, now_ms())
            {
                if let Ok((gh, _)) = watched(p, "ci_jobs", &memory) {
                    crate::suites::record_ci_greens(&d, *pid, &gh);
                    // A landing base-red freeze whose cause CI shows fixed lifts here.
                    if let Ok(base) = base_sha(&p.path, &p.base) {
                        crate::base_red_lift::spawn_lift(&d, *pid, base.trim());
                    }
                }
            }
            let Some(rules) = d.current_def(*pid).watch_ci.clone() else {
                // Switched off: a freeze it held does not outlive it, nor an alert for a
                // run that never got a runner.
                let mut s = load(&d, &p.id);
                if s.reruns.iter().any(|w| w.given_up) {
                    s.reruns.clear();
                    save(&d, &p.id, &s);
                }
                if d.store.clear_ci_freeze(&p.id).unwrap_or(false) {
                    d.landing.wake();
                    d.poke();
                }
                continue;
            };
            // Refused earlier in this turn: no further project is asked.
            if memory.wait_s().is_some() {
                continue;
            }
            let gh = match watched(p, "[watch.ci]", &memory) {
                Ok((gh, poll_s)) => {
                    let poll_s = poll_s.max(1);
                    tick = tick.min(poll_s);
                    // Each project is asked as often as its own `[ci] poll_s` says, and less
                    // when the quota runs short: the CI history is the first to slow down.
                    let every = github_budget::paced(poll_s, github_budget::Priority::Background);
                    if !look_due(&mut looked_at, *pid, every, now_ms()) {
                        continue;
                    }
                    gh
                }
                Err(e) => {
                    let mut s = load(&d, &p.id);
                    if s.error.as_deref() != Some(e.as_str()) {
                        s.error = Some(e);
                        save(&d, &p.id, &s);
                    }
                    continue;
                }
            };
            if let Err(e) = pass(&d, *pid, &rules, &gh, now_ms()) {
                let e = match github_budget::exhausted_until().or_else(|| memory.refused_until()) {
                    Some(t) => crate::bg::quota_text(t),
                    None => {
                        tracing::warn!(project = %p.id, "base-branch CI watch: {e}");
                        e
                    }
                };
                let mut s = load(&d, &p.id);
                s.error = Some(e);
                s.checked_at = now_ms();
                save(&d, &p.id, &s);
            }
        }
        drop(d);
        crate::bg::sleep(Duration::from_secs(tick));
        true
    });
}

/// The GitHub Actions host of a project, or why there is none: the watch reads runs, so
/// it needs the project's `[ci]` to be `github-actions`.
pub(crate) fn source(p: &crate::config::ProjectCfg, what: &str) -> Result<(GitHub, u64), String> {
    source_over(p, what, Arc::new(Curl::default()))
}

/// [`source`] for the watch's own loop, whose requests are repeated: see [`Conditional`].
pub(crate) fn watched(
    p: &crate::config::ProjectCfg,
    what: &str,
    memory: &Arc<Memory>,
) -> Result<(GitHub, u64), String> {
    let http = Conditional {
        inner: Arc::new(Curl::default()),
        memory: memory.clone(),
    };
    source_over(p, what, Arc::new(http))
}

fn source_over(
    p: &crate::config::ProjectCfg,
    what: &str,
    http: Arc<dyn Http>,
) -> Result<(GitHub, u64), String> {
    match p.services.ci.as_ref() {
        Some(c) => match &c.kind {
            CiKind::GithubActions {
                api, repo, token, ..
            } => Ok((
                GitHub::new(http, api, repo, crate::services::token(token)?),
                c.poll_s,
            )),
            _ => Err(format!(
                "{what} needs a github-actions [ci] section; this project's [ci] is another kind"
            )),
        },
        None => Err(format!(
            "{what} needs a github-actions [ci] section; this project has none"
        )),
    }
}

/// State saved before s928 keyed jobs by the run's display title (a commit message) instead of
/// the workflow's name. Such an entry is dropped, to be rebuilt from the next runs under the
/// workflow's name: one whose name has a line break, or whose last run is in `runs` under a
/// different workflow name. Returns the names dropped.
pub fn migrate_keys(saved: &mut Saved, runs: &[ActionsRun]) -> Vec<String> {
    let stale: Vec<String> = saved
        .state
        .workflows
        .iter()
        .filter(|(w, ws)| {
            w.contains('\n')
                || runs
                    .iter()
                    .any(|r| r.id == ws.last_run && r.workflow != **w)
        })
        .map(|(w, _)| w.clone())
        .collect();
    for w in &stale {
        saved.state.workflows.remove(w);
    }
    stale
}

/// What the card of a base-CI freeze shows: the failing run and the newest run since.
/// Returns `(failing run url, failing sha, newest run)`.
pub fn freeze_evidence(d: &Daemon, project: &str) -> (String, String, Option<LatestRun>) {
    let s = load(d, project);
    let red = s
        .state
        .workflows
        .values()
        .flat_map(|w| w.jobs.values())
        .filter(|j| j.red && j.freeze && !rules::names_tests(j))
        .map(|j| j.last_red.clone())
        .max_by_key(|r| r.at_ms)
        .unwrap_or_default();
    (red.url, red.sha, s.latest)
}

/// The host as the card reads it: without the workflows `[watch.ci] exclude` names, so they
/// colour nothing and are never rerun (task 3819). The release gate reads the host itself.
/// A commit's runs are asked for once a reading: finding the newest commit with CI of its own
/// reads the same set the card is then folded from.
struct WithoutExcluded<'a> {
    inner: &'a dyn Source,
    rules: &'a rules::Rules,
    asked: std::cell::RefCell<BTreeMap<String, Vec<CommitRun>>>,
}

impl Source for WithoutExcluded<'_> {
    fn runs(&self, branch: &str) -> Result<Vec<ActionsRun>, String> {
        self.inner.runs(branch)
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        self.inner.jobs(run)
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        self.inner.log_tail(job)
    }
    fn annotations(&self, job: u64) -> Option<String> {
        self.inner.annotations(job)
    }
    fn commit_runs(&self, sha: &str) -> Result<Vec<CommitRun>, String> {
        if let Some(set) = self.asked.borrow().get(sha) {
            return Ok(set.clone());
        }
        let mut set = self.inner.commit_runs(sha)?;
        set.retain(|c| !self.rules.excluded(&c.workflow));
        self.asked.borrow_mut().insert(sha.into(), set.clone());
        Ok(set)
    }
    fn red_jobs(&self, run: &str, workflow: &str) -> Vec<JobFailure> {
        self.inner.red_jobs(run, workflow)
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        self.inner.rerun_failed(run)
    }
    fn job_labels(&self, run: u64, job: u64) -> Vec<String> {
        self.inner.job_labels(run, job)
    }
}

/// The sha and time of the newest push commit that has CI of its own: with exclusions, a commit
/// whose only runs are excluded ones is passed over. `Some(None)`: there is no such commit.
/// `None`: the host could not say.
fn newest_push(
    src: &dyn Source,
    r: &rules::Rules,
    which: &crate::releases::ci_read::Which,
    runs: &[ActionsRun],
) -> Option<Option<(String, u64)>> {
    let mut push: Vec<&ActionsRun> = runs.iter().filter(|a| a.event == "push").collect();
    push.sort_by_key(|a| std::cmp::Reverse(a.created_ms));
    let mut seen = BTreeSet::new();
    for a in push {
        if !seen.insert(&a.sha) {
            continue;
        }
        // Asked of the commit, not the list: its CI may still be running while an excluded
        // run of it has finished.
        if r.exclude.is_empty() || has_counted(&src.commit_runs(&a.sha).ok()?, which) {
            return Some(Some((a.sha.clone(), a.created_ms)));
        }
    }
    Some(None)
}

fn has_counted(set: &[CommitRun], which: &crate::releases::ci_read::Which) -> bool {
    set.iter()
        .any(|c| crate::releases::ci_read::counts(c, which))
}

/// The CI card's reading of the newest push commit, from one request for that commit's runs
/// (and the jobs of its red and cancelled runs). `None` when the host could not say: the old
/// reading stays and goes stale on its own. `release` are the release trains' workflow files,
/// whose runs are not the branch's CI. A run of that commit, or the full run, whose jobs never
/// got a runner is rerun here, with what was asked kept in `reruns` (task 3814).
fn read_card(
    src: &dyn Source,
    r: &rules::Rules,
    release: &[String],
    runs: &[ActionsRun],
    reruns: &mut Vec<crate::ci_rerun::Record>,
    (judge, warned): (&mut dyn FnMut(&mut crate::ci_card::FullRun), Warned),
    now: u64,
) -> Option<crate::ci_card::Reading> {
    let src = WithoutExcluded {
        inner: src,
        rules: r,
        asked: Default::default(),
    };
    let src: &dyn Source = &src;
    // An excluded full run is left out too; push runs stay, to count how far behind it is.
    let runs: Vec<ActionsRun> = runs
        .iter()
        .filter(|a| a.event != "workflow_dispatch" || !r.excluded(&a.workflow))
        .cloned()
        .collect();
    let runs = runs.as_slice();
    let which = crate::releases::ci_read::Which {
        only: r.workflows.clone(),
        never: release.to_vec(),
    };
    let listed = newest_push(src, r, &which, runs)?;
    // A commit whose only finished run is being rerun has left the list: it stays the newest.
    let waiting = reruns
        .iter()
        .filter(|w| !w.full && listed.as_ref().is_none_or(|(_, at)| w.created_ms > *at))
        .max_by_key(|w| w.created_ms)
        .filter(|w| {
            let id = w.run.to_string();
            src.commit_runs(&w.sha)
                .is_ok_and(|set| set.iter().any(|c| c.id == id))
        })
        .map(|w| (w.sha.clone(), w.created_ms));
    let Some((newest, newest_ms)) = waiting.or(listed) else {
        let card = crate::ci_card::Reading {
            state: "unknown".into(),
            line: "No CI runs on the base branch".into(),
            read_ms: now,
            ..Default::default()
        };
        return Some(with_full_run(
            src, release, runs, reruns, judge, card, false, now,
        ));
    };
    let set = src.commit_runs(&newest).ok()?;
    let (mut sha, mut since, mut set) = (newest.clone(), newest_ms, set);
    let mut superseded = None;
    let mut excused = excused_runs(src, &set, &which)?;
    if all_excused(&set, &excused, &which) {
        // Only cancelled by a newer push: nothing failed. Read the newest commit whose runs
        // finished any other way; when there is none, the newest stays as read.
        let mut seen = vec![newest.clone()];
        let mut older: Vec<&ActionsRun> = runs.iter().filter(|a| a.event == "push").collect();
        older.sort_by_key(|a| std::cmp::Reverse(a.created_ms));
        for a in older {
            if seen.contains(&a.sha) {
                continue;
            }
            seen.push(a.sha.clone());
            let Ok(prev) = src.commit_runs(&a.sha) else {
                continue;
            };
            if !r.exclude.is_empty() && !has_counted(&prev, &which) {
                continue;
            }
            let prev_excused = excused_runs(src, &prev, &which)?;
            if all_excused(&prev, &prev_excused, &which) {
                continue;
            }
            superseded = Some(newest.clone());
            excused = prev_excused;
            (sha, since, set) = (a.sha.clone(), a.created_ms, prev);
            break;
        }
    }
    // A cancelled run that did not fail says nothing about the commit: judge the rest. When
    // nothing would be left the runs stay as read.
    let mut left_out = vec![];
    let cancelled = if all_excused(&set, &excused, &which) {
        vec![]
    } else {
        set.retain(|r| !excused.contains(r));
        workflow_names(excused.iter())
    };
    if !cancelled.is_empty() {
        left_out.push(format!(
            "cancelled with no failed or timed-out job: {}",
            cancelled.join(", ")
        ));
    }
    let any_file = crate::releases::ci_read::Which {
        only: which.only.clone(),
        never: vec![],
    };
    let releases = workflow_names(set.iter().filter(|r| {
        crate::releases::ci_read::counts(r, &any_file)
            && !crate::releases::ci_read::counts(r, &which)
    }));
    if !releases.is_empty() {
        left_out.push(format!("release workflows: {}", releases.join(", ")));
    }
    let mut infra = BTreeMap::new();
    for run in crate::releases::ci_read::red_runs(&set, &which) {
        if !run.id.is_empty() {
            infra.insert(run.id.clone(), src.red_jobs(&run.id, &run.workflow));
        }
    }
    let mut card = crate::ci_card::fold(&sha, &set, &which, &infra, since, now);
    // Only the newest commit's runs are ever rerun.
    let gave_up = superseded.is_none() && {
        let seen = (set.as_slice(), excused.as_slice(), &infra);
        runnerless_push(src, seen, &which, (&sha, since), reruns, &mut card, now)
    };
    if card.state == "red" {
        let red = crate::releases::ci_read::red_runs(&set, &which);
        if let Some(names) = warned(&red) {
            card.state = "warn".into();
            card.line = format!(
                "CI on {}: {}",
                sha.get(..7).unwrap_or(&sha),
                crate::warnred::note(&names)
            );
        }
    }
    if let Some(s) = superseded {
        card.line = format!("{} ({} superseded)", card.line, s.get(..7).unwrap_or(&s));
    }
    if !left_out.is_empty() {
        card.line = format!("{} (left out, {})", card.line, left_out.join("; "));
    }
    Some(with_full_run(
        src, release, runs, reruns, judge, card, gave_up, now,
    ))
}

/// Rerun the commit's runs whose jobs never got a runner, and put the wait on the card unless
/// something else of the commit is red. Returns whether the card now says it gave up.
fn runnerless_push(
    src: &dyn Source,
    (set, excused, infra): (
        &[CommitRun],
        &[CommitRun],
        &BTreeMap<String, Vec<JobFailure>>,
    ),
    which: &crate::releases::ci_read::Which,
    (sha, created_ms): (&str, u64),
    reruns: &mut Vec<crate::ci_rerun::Record>,
    card: &mut crate::ci_card::Reading,
    now: u64,
) -> bool {
    use crate::ci_rerun::{classify, forget, in_flight, settle, Class, Run, Wait};
    use mason_adapters::ci_infra::all_never_got_a_runner;
    let red = crate::releases::ci_read::red_runs(set, which);
    let (mut waits, mut failed, mut unread) = (vec![], vec![], false);
    for c in set
        .iter()
        .filter(|c| crate::releases::ci_read::counts(c, which))
    {
        let Ok(id) = c.id.parse::<u64>() else {
            unread |= red.contains(&c);
            continue;
        };
        if c.status != "completed" {
            waits.extend(in_flight(reruns, id, c.attempt));
        } else if !red.contains(&c) {
            forget(reruns, id);
        } else {
            // The jobs already read say whether it is worth asking for annotations.
            let class = match infra.get(&c.id) {
                Some(j) if all_never_got_a_runner(j) => classify(src, id),
                Some(j) if !j.is_empty() => Class::Other,
                _ => Class::Unknown,
            };
            match class {
                Class::Runnerless { job, kind } => {
                    let run = Run {
                        id,
                        sha,
                        url: &c.url,
                        created_ms,
                        full: false,
                        attempt: c.attempt,
                    };
                    waits.push(settle(src, reruns, &run, job, kind, now));
                }
                Class::Other => {
                    forget(reruns, id);
                    failed.push(c);
                }
                Class::Unknown => unread = true,
            }
        }
    }
    if let Some(first) = failed.first() {
        // Nothing reruns a run like this one, so the card must not say it is.
        if card.state == "rerunning" {
            if failed.iter().all(|c| excused.contains(c)) {
                card.state = "unknown".into();
                card.line = format!(
                    "Not tested: CI on {} was cancelled",
                    sha.get(..7).unwrap_or(sha)
                );
            } else {
                card.state = "red".into();
                card.line = format!(
                    "CI red: {} failed",
                    workflow_names(failed.iter().copied()).join(", ")
                );
            }
            card.url = first.url.clone();
        }
        return false;
    }
    let Some(wait) = Wait::first(waits).filter(|_| !unread) else {
        return false;
    };
    card.state = wait.state().into();
    card.line = wait.line;
    card.url = wait.url;
    wait.given_up
}

/// Put the newest full run on the push reading, rerunning it when its jobs never got a runner.
/// `gave_up`: the push reading already says so. `judge` looks at what a red full run's failures
/// did since.
#[allow(clippy::too_many_arguments)]
fn with_full_run(
    src: &dyn Source,
    release: &[String],
    runs: &[ActionsRun],
    reruns: &mut Vec<crate::ci_rerun::Record>,
    judge: &mut dyn FnMut(&mut crate::ci_card::FullRun),
    card: crate::ci_card::Reading,
    gave_up: bool,
    now: u64,
) -> crate::ci_card::Reading {
    let mut full = read_card_full(src, runs);
    let wait = runnerless_full(src, release, runs, reruns, &mut full, now);
    if let Some(f) = full.as_mut().filter(|f| f.state == "red") {
        judge(f);
    }
    let mut card = crate::ci_card::with_full(card, full);
    if let Some(w) = wait {
        let shows = match card.state.as_str() {
            "red" | "rerunning" => false,
            _ => !w.given_up || !gave_up,
        };
        if shows {
            card.state = w.state().into();
            card.line = w.line;
            card.url = w.url;
        }
    }
    card
}

/// The full run's part of [`with_full_run`]: rewrites `full` when it waits for a runner.
fn runnerless_full(
    src: &dyn Source,
    release: &[String],
    runs: &[ActionsRun],
    reruns: &mut Vec<crate::ci_rerun::Record>,
    full: &mut Option<crate::ci_card::FullRun>,
    now: u64,
) -> Option<crate::ci_rerun::Wait> {
    use crate::ci_rerun::{classify, forget, in_flight, settle, Class, Run};
    let find = |sha: &str, id: u64| {
        let id = id.to_string();
        src.commit_runs(sha).ok()?.into_iter().find(|c| c.id == id)
    };
    // A full run being rerun has left the list of finished runs.
    let newer_than_listed = |at: u64| {
        !runs
            .iter()
            .any(|a| a.event == "workflow_dispatch" && a.created_ms >= at)
    };
    let waiting = reruns
        .iter()
        .filter(|w| w.full && newer_than_listed(w.created_ms))
        .max_by_key(|w| w.created_ms)
        .cloned();
    if let Some(w) = waiting {
        if let Some(c) = find(&w.sha, w.run).filter(|c| c.status != "completed") {
            let wait = in_flight(reruns, w.run, c.attempt)?;
            let pushed: BTreeSet<&str> = runs
                .iter()
                .filter(|p| p.event == "push" && p.created_ms > w.created_ms && p.sha != w.sha)
                .map(|p| p.sha.as_str())
                .collect();
            *full = Some(crate::ci_card::FullRun {
                state: wait.state().into(),
                behind: pushed.len() as u32,
                sha: w.sha,
                url: w.url,
                since_ms: w.created_ms,
                running: false,
                workflow: c.workflow,
                line: String::new(),
            });
            return Some(wait);
        }
    }
    let f = full.as_mut()?;
    let id = runs
        .iter()
        .find(|a| a.sha == f.sha && a.created_ms == f.since_ms && a.url == f.url)?
        .id;
    if f.state != "red" {
        forget(reruns, id);
        return None;
    }
    // A newer full run is on its way: leave this one.
    if f.running {
        return None;
    }
    let (job, kind) = match classify(src, id) {
        Class::Runnerless { job, kind } => (job, kind),
        Class::Other => {
            forget(reruns, id);
            return None;
        }
        Class::Unknown => return None,
    };
    let c = find(&f.sha, id)?;
    // A release workflow is the release gate's to rerun.
    let own = crate::releases::ci_read::Which {
        only: vec![c.workflow.clone()],
        never: release.to_vec(),
    };
    if !crate::releases::ci_read::counts(&c, &own) {
        return None;
    }
    if c.status != "completed" {
        let wait = in_flight(reruns, id, c.attempt)?;
        f.state = wait.state().into();
        return Some(wait);
    }
    let run = Run {
        id,
        sha: &f.sha,
        url: &f.url,
        created_ms: f.since_ms,
        full: true,
        attempt: c.attempt,
    };
    let wait = settle(src, reruns, &run, job, kind, now);
    f.state = wait.state().into();
    Some(wait)
}

/// Whether a cancelled job's annotations say nothing cancelled it on purpose: it was cut off
/// at its time limit, or no runner ever took it.
fn stopped_by_the_host(annotations: &str) -> bool {
    annotations.contains(TIMEOUT_NOTE) || mason_adapters::ci_infra::not_acquired(annotations)
}

/// The newest finished full run of the base branch, from the runs the pass already has (task 3324).
fn read_card_full(src: &dyn Source, runs: &[ActionsRun]) -> Option<crate::ci_card::FullRun> {
    let id_of: BTreeMap<(String, u64), u64> = runs
        .iter()
        .map(|a| ((a.sha.clone(), a.created_ms), a.id))
        .collect();
    let branch: Vec<crate::ci_card::BranchRun> = runs
        .iter()
        .map(|a| crate::ci_card::BranchRun {
            sha: a.sha.clone(),
            url: a.url.clone(),
            created_ms: a.created_ms,
            conclusion: a.conclusion.clone(),
            event: a.event.clone(),
            workflow: a.workflow.clone(),
        })
        .collect();
    crate::ci_card::read_full(&branch, &|r| {
        let Some(id) = id_of.get(&(r.sha.clone(), r.created_ms)) else {
            return false;
        };
        src.jobs(*id).unwrap_or_default().iter().any(|j| {
            j.conclusion.as_deref() == Some("cancelled")
                && src
                    .annotations(j.id)
                    .is_some_and(|a| stopped_by_the_host(&a))
        })
    })
}

/// The counted runs of a commit that were cancelled with no failed job and none cut off at its
/// time limit: a newer push or their own concurrency group stopped them and nothing failed. The
/// judge for releases (`judge_runs`) still counts them as red; only the card reads this. `None`
/// when a run's jobs could not be read.
fn excused_runs(
    src: &dyn Source,
    set: &[CommitRun],
    which: &crate::releases::ci_read::Which,
) -> Option<Vec<CommitRun>> {
    let mut out = vec![];
    for r in set.iter().filter(|r| {
        crate::releases::ci_read::counts(r, which)
            && r.status == "completed"
            && r.conclusion.as_deref() == Some("cancelled")
    }) {
        let jobs = match r.id.parse::<u64>() {
            Ok(id) => src.jobs(id).ok()?,
            Err(_) => vec![],
        };
        // A run that says "cancelled" with a job at its time limit is a timeout.
        let failed = jobs.iter().any(|j| match j.conclusion.as_deref() {
            Some("failure" | "timed_out") => true,
            Some("cancelled") => src
                .annotations(j.id)
                .is_some_and(|a| stopped_by_the_host(&a)),
            _ => false,
        });
        if !failed {
            out.push(r.clone());
        }
    }
    Some(out)
}

/// Whether there are counted runs and every one of them is excused: the commit was superseded.
fn all_excused(
    set: &[CommitRun],
    excused: &[CommitRun],
    which: &crate::releases::ci_read::Which,
) -> bool {
    let counted = set
        .iter()
        .filter(|r| crate::releases::ci_read::counts(r, which))
        .count();
    counted > 0 && counted == excused.len()
}

/// The workflow names of `runs`, each once.
fn workflow_names<'a>(runs: impl Iterator<Item = &'a CommitRun>) -> Vec<&'a str> {
    let mut out: Vec<&str> = vec![];
    for r in runs {
        if !out.contains(&r.workflow.as_str()) {
            out.push(&r.workflow);
        }
    }
    out
}

/// The tests of these red commit runs, when all of it is only a warning.
type Warned<'a> = &'a dyn Fn(&[&CommitRun]) -> Option<Vec<String>>;

/// The tests of a failed job, when its whole log names only `warn` group tests.
fn job_warned(
    d: &Daemon,
    pid: ProjectId,
    project: &str,
    src: &dyn Source,
    (id, name): (u64, &str),
) -> Option<Vec<String>> {
    if !crate::test_groups::any_warn(d, project) {
        return None;
    }
    let def = d.current_def(pid);
    crate::warnred::ci_job_warned_once(d, project, &def, (id, name), &|| src.log_long(id))
}

/// The tests of a red run when every job that did not pass is only a warning.
fn run_warned(
    d: &Daemon,
    pid: ProjectId,
    project: &str,
    src: &dyn Source,
    run: u64,
) -> Option<Vec<String>> {
    if !crate::test_groups::any_warn(d, project) {
        return None;
    }
    let mut names = BTreeSet::new();
    for j in src.jobs(run).ok()? {
        match j.conclusion.as_deref() {
            Some("success" | "skipped" | "neutral") => {}
            Some("failure") => {
                names.extend(job_warned(d, pid, project, src, (j.id, &j.name))?);
            }
            _ => return None,
        }
    }
    (!names.is_empty()).then(|| names.into_iter().collect())
}

/// A job that only warns is neither red nor a proven green: it ends a red and freezes nothing.
fn soften(d: &Daemon, pid: ProjectId, project: &str, src: &dyn Source, jobs: &mut [JobRec]) {
    for j in jobs {
        if j.conclusion.as_deref() == Some("failure")
            && job_warned(d, pid, project, src, (j.id, &j.name)).is_some()
        {
            j.conclusion = Some(rules::WARNED.into());
        }
    }
}

/// One look at the base branch's runs, one pass of the rules, and the filing and freezing that
/// follow. State is kept only when everything it decided was done, so a failed pass is repeated.
pub fn pass(
    d: &Arc<Daemon>,
    pid: ProjectId,
    r: &rules::Rules,
    src: &dyn Source,
    now: u64,
) -> Result<(), String> {
    let once = OnceLog {
        inner: src,
        logs: Default::default(),
    };
    let src: &dyn Source = &once;
    let p = d.project(pid).ok_or("no such project")?;
    let mut saved = load(d, &p.id);
    let runs = src.runs(&p.base)?;
    migrate_keys(&mut saved, &runs);
    saved.latest = runs.iter().max_by_key(|a| a.created_ms).map(|a| LatestRun {
        sha: a.sha.clone(),
        url: a.url.clone(),
        created_ms: a.created_ms,
        conclusion: a.conclusion.clone(),
    });
    let release = crate::releases::commands::release_workflows(p);
    let mut reruns = saved.reruns.clone();
    reruns.iter_mut().for_each(|w| w.given_up = false);
    let mut settled = saved.settled.clone();
    let mut judge = |f: &mut crate::ci_card::FullRun| {
        crate::full_settled::judge(d, pid, src, &runs, f, &mut settled, now);
        let run = runs.iter().find(|a| a.url == f.url);
        let warned = run
            .filter(|_| f.state == "red")
            .and_then(|a| run_warned(d, pid, &p.id, src, a.id));
        if let Some(names) = warned {
            f.state = "warn".into();
            f.line = format!(
                "full run on {}: {}",
                f.sha.get(..7).unwrap_or(&f.sha),
                crate::warnred::note(&names)
            );
        }
    };
    let warned = |red: &[&CommitRun]| {
        let mut names = BTreeSet::new();
        for c in red {
            names.extend(run_warned(d, pid, &p.id, src, c.id.parse().ok()?)?);
        }
        (!names.is_empty()).then(|| names.into_iter().collect::<Vec<_>>())
    };
    let judged: (&mut dyn FnMut(&mut crate::ci_card::FullRun), Warned) = (&mut judge, &warned);
    let read = read_card(src, r, &release, &runs, &mut reruns, judged, now);
    saved.settled = settled;
    if let Some(card) = read {
        saved.card = Some(card);
        if reruns != saved.reruns {
            saved.reruns = reruns;
            // Kept at once: a failure further on must not ask for the same rerun again.
            let mut kept = load(d, &p.id);
            kept.reruns = saved.reruns.clone();
            save(d, &p.id, &kept);
        }
    }
    let mut recs: Vec<RunRec> = runs.iter().map(run_rec).collect();
    saved.excluded_failing = rules::excluded_failing(r, &recs);
    for id in rules::needs_jobs(&saved.state, r, &recs) {
        let jobs = src.jobs(id)?;
        if let Some(rec) = recs.iter_mut().find(|x| x.id == id) {
            let rc = rec.conclusion.clone();
            rec.jobs = jobs
                .into_iter()
                .map(|j| JobRec {
                    id: j.id,
                    conclusion: job_conclusion(rc.as_deref(), j.conclusion.as_deref(), || {
                        src.annotations(j.id)
                    }),
                    // What failed, for the title and for finding the same failure again.
                    signatures: if j.conclusion.as_deref() == Some("failure") {
                        src.log_long(j.id)
                            .map(|l| rules::signatures(&l))
                            .unwrap_or_default()
                    } else {
                        vec![]
                    },
                    name: j.name,
                })
                .collect();
            soften(d, pid, &p.id, src, &mut rec.jobs);
        }
    }
    // A held freeze also looks at the run still going: its gate job may be green already.
    if r.freeze_on_gate && !rules::freezing(&saved.state).is_empty() {
        for a in src.unfinished_runs(&p.base)? {
            if !recs.iter().any(|x| x.id == a.id) {
                recs.push(run_rec(&a));
            }
        }
        for (id, frozen) in rules::unfinished_needs_jobs(&saved.state, r, &recs) {
            let jobs = src.jobs(id)?;
            if let Some(rec) = recs.iter_mut().find(|x| x.id == id) {
                // Only the frozen jobs: nothing else is judged from an unfinished run.
                rec.jobs = jobs
                    .into_iter()
                    .filter(|j| frozen.contains(&j.name))
                    .map(|j| JobRec {
                        id: j.id,
                        name: j.name,
                        conclusion: j.conclusion,
                        signatures: vec![],
                    })
                    .collect();
                soften(d, pid, &p.id, src, &mut rec.jobs);
            }
        }
    }
    let (named, open_auto, open_approved) = who_names(d, pid, &saved, &recs);
    let (recent, landed) = recent_tasks(d, pid, now);
    let named_sigs = who_names_signatures(d, pid, &saved, &recs);
    let (canceled, open) = canceled_and_open(d, pid);
    let files = rules::step(
        &mut saved.state,
        &recs,
        &Ctx {
            rules: r,
            now_ms: now,
            named: &named,
            open_auto,
            open_approved,
            recent: &recent,
            landed: &landed,
            named_sigs: &named_sigs,
            canceled: &canceled,
            open: &open,
        },
    );
    for (job, dead, adopted) in std::mem::take(&mut saved.state.released) {
        match adopted {
            Some(t) => {
                tracing::info!(project = %p.id, "{job}: fix task #{dead} was canceled; taking up open task #{t}")
            }
            None => {
                tracing::info!(project = %p.id, "{job}: fix task #{dead} was canceled; a new fix is due")
            }
        }
    }
    for a in std::mem::take(&mut saved.state.attached) {
        annotate_attached(d, &a);
    }
    for f in &files {
        let mut f = f.clone();
        if f.auto && names_trust_file(&f, src) {
            // A trust file stays with the owner, whatever the rule says.
            f.auto = false;
            f.proposed = true;
        }
        let f = &f;
        let task = file_task(d, pid, &p.base, f, src)?;
        rules::filed(&mut saved.state, f, task, now, &f.at.url);
    }
    for (workflow, u) in rules::untested_due(&saved.state, r) {
        file_untested(d, pid, &p.base, &mut saved.state, &workflow, &u, now)?;
    }
    // A red that one landed batch may have caused (decision 1401).
    crate::revert_blame::consider(d, pid, r, &saved.state);
    // The freeze: held while a gate job is red on the base, whatever else lands, unless the
    // batch that broke it was reverted and no run of the revert has been red.
    let frozen = if r.freeze_on_gate {
        crate::revert_blame::still_frozen(d, p, &saved.state, rules::freezing(&saved.state))
    } else {
        vec![]
    };
    if frozen.is_empty() {
        if d.store.clear_ci_freeze(&p.id).unwrap_or(false) {
            d.landing.wake();
            d.poke();
        }
    } else {
        let names: Vec<&str> = frozen.iter().map(|(k, _)| k.as_str()).collect();
        let reason = format!(
            "{} red on {} (the base branch's own CI)",
            names.join(", "),
            p.base
        );
        let fix = frozen.iter().find_map(|(_, t)| *t);
        d.store
            .set_ci_freeze(&p.id, &reason, fix, now)
            .map_err(|e| e.to_string())?;
        d.poke();
    }
    saved.red = crate::basecause::after_poll(&saved, r);
    saved.error = None;
    saved.checked_at = now;
    save(d, &p.id, &saved);
    Ok(())
}

fn run_rec(a: &ActionsRun) -> RunRec {
    RunRec {
        id: a.id,
        workflow: a.workflow.clone(),
        sha: a.sha.clone(),
        url: a.url.clone(),
        created_ms: a.created_ms,
        conclusion: a.conclusion.clone(),
        // A dispatched run is the full one (s800): push runs lack its jobs.
        full: a.event == "workflow_dispatch",
        jobs: vec![],
    }
}

/// Tasks of the project that landed or closed within the lookback, and when those that landed
/// with a change did. A task whose body cites a run, or whose title names a job, has covered it.
pub(crate) fn recent_tasks(
    d: &Daemon,
    pid: ProjectId,
    now: u64,
) -> (Vec<RecentTask>, BTreeMap<u64, u64>) {
    let mut recent = vec![];
    let mut landed = BTreeMap::new();
    if let Ok(w) = d.world() {
        for t in w.tasks.values() {
            if t.project != pid
                || !t.state.is_terminal()
                || now.saturating_sub(t.state_entered_at.0) > LOOKBACK_MS
            {
                continue;
            }
            if t.state == State::Landed && t.landed == Some(LandedOutcome::Merged) {
                landed.insert(t.id.0, t.state_entered_at.0);
            }
            recent.push(RecentTask {
                id: t.id.0,
                title: t.title.clone(),
                body: t.body.clone(),
            });
        }
    }
    (recent, landed)
}

/// The project's canceled task ids, and its open tasks (a fix that was canceled never lands; an
/// open one that names a red job can take its place).
fn canceled_and_open(d: &Daemon, pid: ProjectId) -> (BTreeSet<u64>, Vec<RecentTask>) {
    let mut canceled = BTreeSet::new();
    let mut open = vec![];
    if let Ok(w) = d.world() {
        for t in w.tasks.values().filter(|t| t.project == pid) {
            if t.state == State::Canceled {
                canceled.insert(t.id.0);
            } else if !t.state.is_terminal() {
                open.push(RecentTask {
                    id: t.id.0,
                    title: t.title.clone(),
                    body: t.body.clone(),
                });
            }
        }
    }
    (canceled, open)
}

/// The open tasks and issues that name each job, and how many auto-filed tasks are open.
fn who_names(
    d: &Daemon,
    pid: ProjectId,
    saved: &Saved,
    recs: &[RunRec],
) -> (BTreeMap<String, Option<u64>>, u32, u32) {
    let mut keys: Vec<String> = vec![];
    for (w, ws) in &saved.state.workflows {
        for j in ws.jobs.keys() {
            keys.push(rules::key(w, j));
            keys.push(rules::group_key(w, j));
        }
    }
    for r in recs {
        for j in &r.jobs {
            keys.push(rules::key(&r.workflow, &j.name));
            keys.push(rules::group_key(&r.workflow, &j.name));
        }
    }
    keys.sort();
    keys.dedup();
    let named = named_keys(d, pid, &keys);
    let mut open_auto = 0;
    let mut open_approved = 0;
    if let Ok(w) = d.world() {
        let mine: std::collections::BTreeSet<u64> =
            saved.state.filed.iter().filter_map(|f| f.task).collect();
        open_auto = w
            .tasks
            .values()
            .filter(|t| t.project == pid && !t.state.is_terminal())
            .filter(|t| mine.contains(&t.id.0))
            .count() as u32;
        let approved: std::collections::BTreeSet<u64> = saved
            .state
            .filed
            .iter()
            .filter(|f| f.auto)
            .filter_map(|f| f.task)
            .collect();
        open_approved = w
            .tasks
            .values()
            .filter(|t| t.project == pid && !t.state.is_terminal())
            .filter(|t| approved.contains(&t.id.0))
            .count() as u32;
    }
    (named, open_auto, open_approved)
}

/// Whether a red's ticket names a trust file (`protect::PROTECTED`): a failing script or test
/// that is one, or a path in the log excerpt the ticket quotes.
fn names_trust_file(f: &File, src: &dyn Source) -> bool {
    let (_, text) = failure_text(src, f.at.job);
    let sig_paths: Vec<&str> = f
        .signatures
        .iter()
        .map(|s| match s.strip_prefix(rules::ERROR_SIG) {
            // `error: <path>: <message>`: the path is what can be a trust file.
            Some(rest) => rest.split(": ").next().unwrap_or(rest),
            None => s.as_str(),
        })
        .collect();
    let paths = sig_paths.iter().copied().chain(
        text.split(|c: char| c.is_whitespace() || "`'\"():,;".contains(c))
            .filter(|w| w.contains('/')),
    );
    paths
        .map(|p| p.trim_start_matches("./"))
        .any(|p| crate::protect::protected_because(p, &[]).is_some())
}

/// The open tasks and issues that name a failing script or test of a red job. An open task
/// counts when its title names it, or when the watch filed it (its body is then the log of a
/// red); an open issue by its title or body. A task about something else that happens to
/// quote a script name in its body is not taken for a ticket.
fn who_names_signatures(
    d: &Daemon,
    pid: ProjectId,
    saved: &Saved,
    recs: &[RunRec],
) -> BTreeMap<String, Option<u64>> {
    let mut sigs: Vec<String> = vec![];
    for ws in saved.state.workflows.values() {
        for js in ws.jobs.values().filter(|j| j.red) {
            sigs.extend(js.signatures.iter().cloned());
        }
    }
    for r in recs {
        for j in &r.jobs {
            sigs.extend(j.signatures.iter().cloned());
        }
    }
    sigs.sort();
    sigs.dedup();
    let mut named = BTreeMap::new();
    if sigs.is_empty() {
        return named;
    }
    let mine: std::collections::BTreeSet<u64> =
        saved.state.filed.iter().filter_map(|f| f.task).collect();
    if let Ok(w) = d.world() {
        for t in w
            .tasks
            .values()
            .filter(|t| t.project == pid && !t.state.is_terminal())
        {
            for s in &sigs {
                if rules::mentions(&t.title, s)
                    || ((mine.contains(&t.id.0) || t.body.contains(crate::full_causes::MARKER))
                        && rules::mentions(&t.body, s))
                {
                    named.entry(s.clone()).or_insert(Some(t.id.0));
                }
            }
        }
    }
    if let Some(p) = d.project(pid) {
        for it in d.store.tracker_items(&p.id).unwrap_or_default() {
            if !it.open {
                continue;
            }
            for s in &sigs {
                if rules::mentions(&it.title, s) || rules::mentions(&it.body, s) {
                    named.entry(s.clone()).or_insert(None);
                }
            }
        }
    }
    named
}

/// Which of `keys` an open task (by its title) or an open tracker issue (by title or body)
/// already names; `Some(task)` for a task, `None` for an issue. Shared with the scheduled CI
/// runs, so a red one of them filed is not filed again by the other.
pub(crate) fn named_keys(
    d: &Daemon,
    pid: ProjectId,
    keys: &[String],
) -> BTreeMap<String, Option<u64>> {
    let mut named = BTreeMap::new();
    if let Ok(w) = d.world() {
        let open: Vec<&Task> = w
            .tasks
            .values()
            .filter(|t| t.project == pid && !t.state.is_terminal())
            .collect();
        for k in keys {
            if let Some(t) = open.iter().find(|t| t.title.contains(k.as_str())) {
                named.insert(k.clone(), Some(t.id.0));
            }
        }
    }
    if let Some(p) = d.project(pid) {
        for it in d.store.tracker_items(&p.id).unwrap_or_default() {
            if !it.open {
                continue;
            }
            for k in keys {
                if (it.title.contains(k.as_str()) || it.body.contains(k.as_str()))
                    && !named.contains_key(k)
                {
                    named.insert(k.clone(), None);
                }
            }
        }
    }
    named
}

/// The open ticket the CI watch filed for the run at `run_url`, if any.
pub fn task_of_run(d: &Daemon, pid: ProjectId, run_url: &str) -> Option<u64> {
    let w = d.world().ok()?;
    let marker = format!("Run: {run_url}\n");
    w.tasks
        .values()
        .filter(|t| t.project == pid && !t.state.is_terminal())
        .filter(|t| {
            t.body.contains("Found by the base-branch CI watch.") && t.body.contains(&marker)
        })
        .map(|t| t.id.0)
        .min()
}

/// The line an unmarked (non-gate) CI ticket carries so a later red job of the same workflow at
/// the same commit finds it. A gate job's ticket carries the red-fix marker instead.
pub(crate) const CI_RED: &str = "ci-red:";

/// The line that says the CI watch filed a ticket.
pub(crate) const FOUND_BY: &str = "Found by the base-branch CI watch.";

/// The open ticket for this CI red signature (`workflow@sha`): for a gate job (`gate`) the
/// marked red-fix ticket, for any other job the unmarked one. The two stay apart, so a non-gate
/// red keeps its own priority and the cap on open automatic tickets.
pub fn task_of_signature(d: &Daemon, pid: ProjectId, sig: &str, gate: bool) -> Option<u64> {
    let w = d.world().ok()?;
    w.tasks
        .values()
        .filter(|t| t.project == pid && !t.state.is_terminal())
        .filter(|t| {
            if gate {
                crate::redfix::signature_of(&t.body) == Some(sig)
            } else {
                t.body
                    .lines()
                    .any(|l| l.trim().strip_prefix(CI_RED).map(str::trim) == Some(sig))
            }
        })
        .map(|t| t.id.0)
        .min()
}

/// List a red job on the open ticket of its run (`a.ticket` is ignored): one red CI run is one
/// task. Returns that ticket, or `None` when the run has none yet and the job files its own.
pub fn attach_to_run(d: &Arc<Daemon>, pid: ProjectId, a: &rules::Attached) -> Option<u64> {
    let ticket = task_of_run(d, pid, &a.at.url)?;
    annotate_attached(
        d,
        &rules::Attached {
            ticket,
            ..a.clone()
        },
    );
    Some(ticket)
}

fn file_task(
    d: &Arc<Daemon>,
    pid: ProjectId,
    base: &str,
    f: &File,
    src: &dyn Source,
) -> Result<Option<u64>, String> {
    if f.why == Why::Timeout {
        return file_timeout(d, pid, base, f, src);
    }
    // Shards of one matrix job go by their group key, so one ticket names them all.
    let key = f.group();
    let why = match f.why {
        Why::Gate => "the gate job went red".to_string(),
        Why::Agreed => "it was red on more than one run in a row".to_string(),
        Why::LongRed => "it has stayed red past the long-red threshold".to_string(),
        Why::Timeout => String::new(),
    };
    // One red run is one task (task 3117): a job of a run that already has an open ticket is
    // listed on it, whatever its error.
    let attached = rules::Attached {
        ticket: 0,
        workflow: f.workflow.clone(),
        job: f.job.clone(),
        at: f.at.clone(),
        urgent: f.urgent,
        signatures: f.signatures.clone(),
    };
    // What the incident of this break is told (task 4320).
    let at = f.at.sha.clone();
    let named: Vec<String> = f
        .signatures
        .iter()
        .filter(|s| !s.starts_with(rules::ERROR_SIG))
        .map(|s| rules::short(s).to_string())
        .collect();
    // Every compiler error, one per line: a suite may see them in another order (task 4755).
    let compile = f
        .signatures
        .iter()
        .filter_map(|s| s.strip_prefix(rules::ERROR_SIG))
        .collect::<Vec<_>>()
        .join("\n");
    let red_of = |error: &str, output: &str| {
        let mut red = crate::incident::Red::new(pid, &f.workflow, &at);
        red.names = named.clone();
        red.urgent = f.urgent;
        (red, error.to_string(), output.to_string())
    };
    let join = |t: u64, error: &str, output: &str| {
        let (mut red, error, output) = red_of(error, output);
        red.error = &error;
        red.output = &output;
        crate::incident::attach(d, t, &red);
    };
    if let Some(t) = attach_to_run(d, pid, &attached) {
        join(t, &compile, "");
        return Ok(Some(t));
    }
    // One ticket per workflow and commit: another run of it, or another job, is listed there.
    let sig = crate::redfix::signature(&f.workflow, &f.at.sha);
    if let Some(t) = task_of_signature(d, pid, &sig, f.urgent) {
        annotate_attached(
            d,
            &rules::Attached {
                ticket: t,
                ..attached.clone()
            },
        );
        join(t, &compile, "");
        return Ok(Some(t));
    }
    let (heading, tail) = failure_text(src, f.at.job);
    // A raw log tail's first line is too often the runner's own: only an error excerpt tells.
    let first = if f.signatures.is_empty() && heading.starts_with("Error lines") {
        crate::base_fix_once::first_error(std::slice::from_ref(&tail))
    } else {
        compile.clone()
    };
    // The same failure as an open ticket of this run: attach, file nothing (task 1577).
    if f.signatures.is_empty() {
        if let Some(t) = same_run_twin(d, pid, f, &tail).or_else(|| same_job_twin(d, pid, f)) {
            annotate_attached(
                d,
                &rules::Attached {
                    ticket: t,
                    workflow: f.workflow.clone(),
                    job: f.job.clone(),
                    at: f.at.clone(),
                    urgent: f.urgent,
                    signatures: vec![],
                },
            );
            join(t, &first, &tail);
            return Ok(Some(t));
        }
    }
    let shorts: Vec<&str> = f.signatures.iter().map(|s| rules::short(s)).collect();
    // The title names scripts and tests; a compiler error is too long for it.
    let title_shorts: Vec<String> = f
        .signatures
        .iter()
        .map(|s| match s.strip_prefix(rules::ERROR_SIG) {
            Some(rest) => {
                let path = rest.split(": ").next().unwrap_or(rest);
                format!(
                    "compile error in {}",
                    path.rsplit('/').next().unwrap_or(path)
                )
            }
            None => rules::short(s).to_string(),
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let failing = if shorts.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nFailing: {}",
            f.signatures
                .iter()
                .map(|s| format!("`{s}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let shards = if f.also.is_empty() {
        String::new()
    } else {
        format!("\nAlso red in the same run: {}", f.also.join(", "))
    };
    let others = if f.others.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = f
            .others
            .iter()
            .map(|o| format!("{} ({})", rules::key(&o.workflow, &o.job), o.at.url))
            .collect();
        format!(
            "\nAlso red (the same failure in another workflow): {}",
            list.join(", ")
        )
    };
    let see = if f.see.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nThis job has other failures that {} already name{}; this ticket is for the rest.",
            f.see.join(" and "),
            if f.see.len() == 1 { "s" } else { "" }
        )
    };
    let same_line = same_error_line_text(d, pid, f, &tail);
    let repeats = if f.repeats.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = f
            .repeats
            .iter()
            .map(|r| {
                format!(
                    "#{} (landed {}): {}",
                    r.task,
                    ago_text(now_ms().saturating_sub(r.landed_ms)),
                    r.title
                )
            })
            .collect();
        let ids: Vec<String> = f
            .repeats
            .iter()
            .map(|r| {
                format!(
                    "#{} (landed {})",
                    r.task,
                    ago_text(now_ms().saturating_sub(r.landed_ms))
                )
            })
            .collect();
        let named: Vec<&str> = f
            .repeats
            .iter()
            .flat_map(|r| r.signatures.iter().map(|s| rules::short(s)))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if named.is_empty() {
            format!(
                "\n\nRepeat failure: {} fixed this job and it still fails on `{base}`; find why \
                 their fix did not hold.\n{}",
                ids.join(" and "),
                list.join("\n")
            )
        } else {
            format!(
                "\n\nRepeat failure: {} changed {} and it still fails on `{base}`; find why \
             their fix did not hold.\n{}",
                ids.join(" and "),
                named.join(", "),
                list.join("\n")
            )
        }
    };
    let body = format!(
        "`{key}` is red on `{base}`: {why}.{failing}{shards}{others}{see}{repeats}{same_line}\n\nRun: {}\nCommit: {}\n\n\
         {heading}:\n```\n{tail}\n```\n\nFound by the base-branch CI watch.\n\n{}\n",
        f.at.url,
        f.at.sha,
        // A gate job's red fixes the base: it is a red fix. Any other job's is not.
        if f.urgent {
            crate::redfix::mark_line(&sig)
        } else {
            format!("{CI_RED} {sig}")
        }
    );
    let what = if title_shorts.is_empty() {
        String::new()
    } else if title_shorts.len() > 6 {
        format!(
            ": {}, and {} more",
            title_shorts[..6].join(", "),
            title_shorts.len() - 6
        )
    } else {
        format!(": {}", title_shorts.join(", "))
    };
    let (mut incident, error, output) = red_of(&first, &tail);
    incident.error = &error;
    incident.output = &output;
    incident.evidence = format!("Also red: {key} ({})", f.at.url);
    let title = format!("{key} red on {base}{what}");
    let task = crate::incident::report(
        d,
        &incident,
        || None,
        || {
            Some(crate::incident::Filing {
                priority: if f.urgent {
                    Priority::Urgent
                } else {
                    Priority::Normal
                },
                proposed: f.proposed,
                ..crate::incident::Filing::urgent(title, body)
            })
        },
    );
    let mut red = vec![(key, f.at.run, f.at.job)];
    if !f.also.is_empty() {
        for j in src.jobs(f.at.run).unwrap_or_default() {
            if f.also.contains(&j.name) {
                red.push((format!("{}/{}", f.workflow, j.name), f.at.run, j.id));
            }
        }
    }
    for o in &f.others {
        red.push((rules::key(&o.workflow, &o.job), o.at.run, o.at.job));
    }
    save_logs(d, pid, task, &red);
    if let Some(t) = task {
        note_shared_lines(d, pid, t, &tail);
    }
    Ok(task)
}

/// Say on the task a job was attached to that the job stands for it too, and raise the task to
/// urgent for a gate job (the freeze is already held by the job's own state).
fn annotate_attached(d: &Arc<Daemon>, a: &rules::Attached) {
    let Ok(w) = d.world() else { return };
    let Some(t) = w.tasks.get(&TaskId(a.ticket)) else {
        return;
    };
    if t.state.is_terminal() {
        return;
    }
    let line = format!("{} ({})", rules::key(&a.workflow, &a.job), a.at.url);
    let already = t.body.contains(&rules::key(&a.workflow, &a.job)) && t.body.contains(&a.at.url);
    let raise = a.urgent && t.priority != Priority::Urgent;
    // A gate job joining an unmarked ticket makes it a red fix.
    let mark = a.urgent && crate::redfix::signature_of(&t.body).is_none();
    if already && !raise && !mark {
        return;
    }
    let body = if already {
        t.body.clone()
    } else {
        let gate = if a.urgent {
            " (a gate job: this ticket is the fix the freeze waits for)"
        } else {
            ""
        };
        let errs = if a.signatures.is_empty() {
            String::new()
        } else {
            let shorts: Vec<&str> = a.signatures.iter().map(|s| rules::short(s)).collect();
            format!(" with {}", shorts.join(", "))
        };
        format!("{}\n\nAlso red: {line}{errs}{gate}", t.body.trim_end())
    };
    let body = if mark {
        format!(
            "{}\n\n{}\n",
            body.trim_end(),
            crate::redfix::mark_line(&crate::redfix::signature(&a.workflow, &a.at.sha))
        )
    } else {
        body
    };
    let _ = d.emit(EventKind::TrackerEdited {
        task: t.id,
        title: t.title.clone(),
        body,
        priority: if a.urgent {
            Priority::Urgent
        } else {
            t.priority
        },
    });
}

/// The lines of an excerpt that name an error and are long enough to be specific.
fn error_lines(excerpt: &str) -> Vec<String> {
    excerpt
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| l.len() >= 30 && l.contains("error") && !l.starts_with("##[error]"))
        .collect()
}

/// Open tasks the watch filed (proposed ones too) whose excerpt quotes one of `lines`.
fn sharing_tasks(d: &Daemon, pid: ProjectId, lines: &[String], not: Option<u64>) -> Vec<u64> {
    let Ok(w) = d.world() else { return vec![] };
    w.tasks
        .values()
        .filter(|t| t.project == pid && !t.state.is_terminal() && Some(t.id.0) != not)
        .filter(|t| t.body.contains("Found by the base-branch CI watch."))
        .filter(|t| lines.iter().any(|l| t.body.contains(l.as_str())))
        .map(|t| t.id.0)
        .collect()
}

/// Strip what differs per job in a thread dump or log: bracketed pids, `#N` thread numbers,
/// hex addresses, timestamps, other digits.
pub(crate) fn normalise_excerpt(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| {
            let mut out = String::new();
            let mut depth = 0;
            for c in l.trim().chars() {
                match c {
                    '[' => depth += 1,
                    ']' if depth > 0 => depth -= 1,
                    c if depth == 0 && !c.is_ascii_digit() => out.push(c),
                    _ => {}
                }
            }
            out.split_whitespace()
                .filter(|w| !w.starts_with("0x") && !w.starts_with('#'))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|l| !l.is_empty())
        .collect()
}

/// The ticket of `tasks` (id, body) filed from the same run for the same failure: it quotes one
/// of the excerpt's error lines, or, with none, the same normalised last lines.
pub(crate) fn twin_in_run(tasks: &[(u64, String)], run_url: &str, excerpt: &str) -> Option<u64> {
    let lines = error_lines(excerpt);
    let norm = normalise_excerpt(excerpt);
    let last: Vec<&String> = norm.iter().rev().take(3).collect();
    tasks
        .iter()
        .filter(|(_, b)| {
            b.contains("Found by the base-branch CI watch.")
                && b.contains(&format!("Run: {run_url}\n"))
        })
        .find(|(_, b)| {
            if !lines.is_empty() {
                return lines.iter().any(|l| b.contains(l.as_str()));
            }
            if last.is_empty() {
                return false;
            }
            let body_norm = normalise_excerpt(b);
            last.iter().all(|l| body_norm.contains(l))
        })
        .map(|(id, _)| *id)
}

/// The open signature-less CI-watch ticket at `sha` filed for the same reusable job (`caller /
/// reusable`, whatever workflow called it). Only a job name with ` / ` qualifies, and the ticket
/// must have no `Failing:` signature, so unrelated failures of a plain job name are not merged.
pub(crate) fn twin_by_job(tasks: &[(u64, String)], job: &str, sha: &str) -> Option<u64> {
    if !job.contains(" / ") {
        return None;
    }
    let suffix = format!("/{job}`");
    tasks
        .iter()
        .find(|(_, b)| {
            b.contains("Found by the base-branch CI watch.")
                && b.contains(&format!("\nCommit: {sha}\n"))
                && !b.contains("\nFailing: ")
                && b.lines()
                    .next()
                    .and_then(|l| l.split(" is red on ").next())
                    .is_some_and(|k| k.ends_with(&suffix))
        })
        .map(|(id, _)| *id)
}

fn same_job_twin(d: &Daemon, pid: ProjectId, f: &File) -> Option<u64> {
    let w = d.world().ok()?;
    let tasks: Vec<(u64, String)> = w
        .tasks
        .values()
        .filter(|t| t.project == pid && !t.state.is_terminal())
        .map(|t| (t.id.0, t.body.clone()))
        .collect();
    twin_by_job(&tasks, &f.job, &f.at.sha)
}

fn same_run_twin(d: &Daemon, pid: ProjectId, f: &File, excerpt: &str) -> Option<u64> {
    let w = d.world().ok()?;
    let tasks: Vec<(u64, String)> = w
        .tasks
        .values()
        .filter(|t| t.project == pid && !t.state.is_terminal())
        .map(|t| (t.id.0, t.body.clone()))
        .collect();
    twin_in_run(&tasks, &f.at.url, excerpt)
}

/// For a red whose error gave no signature: the other open tasks that quote the same error
/// line, for the new body.
fn same_error_line_text(d: &Daemon, pid: ProjectId, f: &File, excerpt: &str) -> String {
    if !f.signatures.is_empty() {
        return String::new();
    }
    let others = sharing_tasks(d, pid, &error_lines(excerpt), None);
    if others.is_empty() {
        return String::new();
    }
    let list: Vec<String> = others.iter().map(|t| format!("#{t}")).collect();
    format!(
        "\n\nSame error line as {}: probably one cause; fix it in one of them and close the others.",
        list.join(", ")
    )
}

/// Tell each earlier open ticket that quotes the same error line (no signature) that the new
/// task does too, so a proposal listed for approval shows its twins.
fn note_shared_lines(d: &Arc<Daemon>, pid: ProjectId, task: u64, excerpt: &str) {
    let lines = error_lines(excerpt);
    if lines.is_empty() {
        return;
    }
    let Ok(w) = d.world() else { return };
    let Some(me) = w.tasks.get(&TaskId(task)) else {
        return;
    };
    if me.body.contains("Found by the base-branch CI watch.") && me.body.contains("\nFailing: ") {
        return;
    }
    for t in sharing_tasks(d, pid, &lines, Some(task)) {
        let Some(other) = w.tasks.get(&TaskId(t)) else {
            continue;
        };
        let note = format!("#{task}");
        if other.body.contains(&format!("Same error line as {note}"))
            || other.body.contains(&format!(", {note}"))
        {
            continue;
        }
        let body = format!(
            "{}\n\nSame error line as {note}: probably one cause; fix it in one of them and close the others.",
            other.body.trim_end()
        );
        let _ = d.emit(EventKind::TrackerEdited {
            task: other.id,
            title: other.title.clone(),
            body,
            priority: other.priority,
        });
    }
}

/// Save the whole logs of a red's jobs into the new task's folder (task 1466): the prompt of
/// its steps names them. Best effort: a log that cannot be read stops no filing.
pub(crate) fn save_logs(
    d: &Daemon,
    pid: ProjectId,
    task: Option<u64>,
    jobs: &[(String, u64, u64)],
) {
    let (Some(task), Some(p)) = (task, d.project(pid)) else {
        return;
    };
    let jobs: Vec<crate::cifiles::RedJob> = jobs
        .iter()
        .map(|(label, run, job)| crate::cifiles::RedJob {
            label: label.clone(),
            run: *run,
            job: *job,
        })
        .collect();
    let dir = d.task_dir(TaskId(task));
    let note = crate::cifiles::save_red(p, &dir, &jobs);
    if !note.is_empty() {
        tracing::debug!(task, "{note}");
    }
}

/// What a red job's task quotes: the error lines of the whole log, or, if only the end of the
/// log can be read, that tail.
fn failure_text(src: &dyn Source, job: u64) -> (&'static str, String) {
    if let Some(log) = src.log_long(job) {
        let e = rules::error_excerpt(&log, LOG_LINES);
        if !e.trim().is_empty() {
            return ("Error lines from the failed step", e);
        }
    }
    (
        "Failed log tail",
        src.log_tail(job)
            .unwrap_or_else(|| "(the log could not be read)".into()),
    )
}

fn ago_text(ms: u64) -> String {
    let m = ms / 60_000;
    match m {
        0..=59 => format!("{m}m ago"),
        60..=2879 => format!("{}h ago", m / 60),
        _ => format!("{}d ago", m / 1440),
    }
}

/// The task for a job that keeps hitting its time limit: the run, the limit GitHub gave, and
/// the end of its log, with the exit-script lines (and their timestamps) so the slow ones are
/// named.
fn file_timeout(
    d: &Arc<Daemon>,
    pid: ProjectId,
    base: &str,
    f: &File,
    src: &dyn Source,
) -> Result<Option<u64>, String> {
    let key = f.key();
    let note = src.annotations(f.at.job).unwrap_or_default();
    let limit = note
        .lines()
        .find(|l| l.contains(TIMEOUT_NOTE))
        .unwrap_or("(GitHub's annotation could not be read)");
    let tail = src
        .log_tail(f.at.job)
        .unwrap_or_else(|| "(the log could not be read)".into());
    let scripts = src
        .log_long(f.at.job)
        .map(|l| script_lines(&l).join("\n"))
        .filter(|s| !s.is_empty())
        .map(|s| {
            format!(
                "\n\nExit scripts started (with their timestamps), last ones last:\n```\n{s}\n```"
            )
        })
        .unwrap_or_default();
    let body = format!(
        "`{key}` was cut off at its time limit on `{base}` in more than one run in a row.\n\n\
         Limit: {limit}\nRun: {}\nCommit: {}\n\nLast lines before the cut:\n```\n{tail}\n```{scripts}\n\n\
         Found by the base-branch CI watch.",
        f.at.url, f.at.sha
    );
    let task = emit_task(
        d,
        pid,
        format!("{key} exceeds its time limit on {base}"),
        body,
        Priority::Normal,
        f.proposed,
    )?;
    save_logs(d, pid, task, &[(key, f.at.run, f.at.job)]);
    Ok(task)
}

/// The proposed task for a workflow that keeps failing with no failed job (#4813), unless one
/// is open for it already.
fn file_untested(
    d: &Arc<Daemon>,
    pid: ProjectId,
    base: &str,
    state: &mut rules::State,
    workflow: &str,
    u: &rules::Untested,
    now: u64,
) -> Result<(), String> {
    let head = format!("{workflow} ends in failure without testing");
    let open = d.world().is_ok_and(|w| {
        w.tasks.values().any(|t| {
            t.project == pid && !t.state.is_terminal() && t.title.starts_with(&format!("{head}:"))
        })
    });
    if !open {
        let names: Vec<&str> = u.jobs.keys().map(String::as_str).collect();
        let named = match names.len() {
            0 => "no job says why".to_string(),
            n if n > 6 => format!("{}, and {} more", names[..6].join(", "), n - 6),
            _ => names.join(", "),
        };
        let list: String = u
            .jobs
            .iter()
            .map(|(j, c)| format!("- `{j}`: {c}\n"))
            .collect();
        let body = format!(
            "`{workflow}` ended in `failure` on `{base}` in {} runs in a row (since {}) with no \
             job failed or timed out, so nothing was judged and no job is red.\n\n\
             Jobs that did not succeed:\n{list}\nRun: {}\n\n{FOUND_BY}\n",
            u.runs,
            crate::autoquarantine::date_of(u.since_ms),
            u.url,
        );
        let task = emit_task(
            d,
            pid,
            format!("{head}: {named}"),
            body,
            Priority::Normal,
            true,
        )?;
        state.filed.push(Filed {
            key: workflow.to_string(),
            task,
            at: now,
            urgent: false,
            proposed: true,
            auto: false,
            url: u.url.clone(),
        });
    }
    rules::untested_filed(state, workflow, u.full);
    Ok(())
}

/// What the project card says of the workflows reported as not tested, leaving out the ones the
/// definition no longer watches.
pub(crate) fn untested_note(d: &Daemon, project: &str) -> Option<String> {
    let watch = d
        .project_id_by_name(project)
        .and_then(|pid| d.current_def(pid).watch_ci.clone());
    let said: Vec<String> = rules::untested_since(&load(d, project).state)
        .into_iter()
        .filter(|(w, _)| {
            watch
                .as_ref()
                .is_none_or(|r| r.watches(w) && !r.excluded(w))
        })
        .map(|(w, at)| {
            format!(
                "{w} not tested since {}",
                crate::autoquarantine::date_of(at)
            )
        })
        .collect();
    (!said.is_empty()).then(|| said.join(" \u{b7} "))
}

/// File one owner-trust task for a red job. Shared with the scheduled CI runs.
pub(crate) fn emit_task(
    d: &Arc<Daemon>,
    pid: ProjectId,
    title: String,
    body: String,
    priority: Priority,
    proposed: bool,
) -> Result<Option<u64>, String> {
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title,
            body,
            priority,
            trust: TrustSource::Owner,
            explored: false,
            proposed,
            blockers: vec![],
            not_before: None,
        })
        .map_err(|e| e.to_string())?;
    Ok(a.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(task.0),
        _ => None,
    }))
}

/// The watch as the status shows it: what is watched, what waits for agreement, what was filed.
/// The held-back part of the view. Open tickets are being fixed: a line each. Landed ones
/// wait for a finished run: one quiet line, no banner. (A newer red run after the landing is
/// not held back at all.)
pub fn held_view(state: &rules::State, r: &rules::Rules) -> Value {
    let lines = rules::held_lines(state, r);
    let held: Vec<Value> = lines
        .iter()
        .filter(|l| !l.landed)
        .map(|l| json!({"job": l.key, "run": l.run, "task": l.ticket, "text": l.open_text()}))
        .collect();
    let unconfirmed: Vec<Value> = lines
        .iter()
        .filter(|l| l.landed)
        .map(|l| json!({"job": l.key, "run": l.run, "task": l.ticket, "text": l.name()}))
        .collect();
    json!({"held_back": held, "unconfirmed": unconfirmed,
           "unconfirmed_text": rules::unconfirmed_text(&lines)})
}

pub fn view(d: &Daemon, pid: ProjectId) -> Value {
    let Some(p) = d.project(pid) else {
        return Value::Null;
    };
    let Some(r) = d.current_def(pid).watch_ci.clone() else {
        return json!({"enabled": false});
    };
    let s = load(d, &p.id);
    let mut watched: Vec<String> = s
        .state
        .workflows
        .keys()
        .filter(|w| !r.excluded(w))
        .cloned()
        .collect();
    for w in &r.workflows {
        if !watched.contains(w) && !r.excluded(w) {
            watched.push(w.clone());
        }
    }
    watched.sort();
    let pending: Vec<Value> = rules::pending(&s.state, &r)
        .into_iter()
        .map(|(k, n)| json!({"job": k, "red_runs": n, "agreement": r.agreement}))
        .collect();
    let filed: Vec<Value> = s
        .state
        .filed
        .iter()
        .rev()
        .map(|f| {
            json!({"job": f.key, "task": f.task, "at": f.at, "urgent": f.urgent,
                   "proposed": f.proposed, "auto": f.auto, "url": f.url})
        })
        .collect();
    let freeze = d
        .store
        .freezes()
        .unwrap_or_default()
        .into_iter()
        .find(|f| f.project == p.id && f.source == "ci")
        .map(|f| json!({"reason": f.reason, "fix_task": f.fix_task, "since": f.since}));
    let held = held_view(&s.state, &r);
    // Gate jobs red on the base with their failing tests named: landing goes on and excuses them.
    let continues: Vec<Value> = rules::landing_continues(&s.state)
        .into_iter()
        .map(|(k, t)| json!({"job": k, "task": t}))
        .collect();
    let timeouts: Vec<Value> = rules::timeouts(&s.state, &r)
        .into_iter()
        .map(|(k, n, filed)| json!({"job": k, "timed_out_runs": n, "agreement": r.agreement, "filed": filed}))
        .collect();
    json!({
        "enabled": true,
        "held_back": held["held_back"],
        "unconfirmed": held["unconfirmed"],
        "unconfirmed_text": held["unconfirmed_text"],
        "workflows": watched,
        "excluded": r.exclude,
        "excluded_failing": s
            .excluded_failing
            .iter()
            .filter(|w| r.excluded(w))
            .map(|w| format!(
                "excluded workflow {w} failed on its last {} finished runs",
                rules::EXCLUDED_RED_RUNS
            ))
            .collect::<Vec<_>>(),
        "gate": r.gate,
        "freeze_on_gate": r.freeze_on_gate,
        "pending": pending,
        "timeouts": timeouts,
        "filed": filed,
        "freeze": freeze,
        "landing_continues": continues,
        "error": s.error,
        "checked_at": s.checked_at,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_projects_look_at_ci_does_not_take_anothers_turn() {
        use super::{ci_proof_due, ProjectId};
        let mut last = std::collections::BTreeMap::new();
        let (a, b) = (ProjectId(1), ProjectId(2));
        assert!(ci_proof_due(&mut last, a, 1_000_000));
        assert!(ci_proof_due(&mut last, b, 1_000_000));
        assert!(!ci_proof_due(&mut last, a, 1_299_999));
        assert!(ci_proof_due(&mut last, a, 1_300_000));
    }

    #[test]
    fn a_project_is_asked_as_often_as_its_own_poll_s_not_every_turn_of_the_loop() {
        let mut last = BTreeMap::new();
        let mut looks = |pid: u64, poll_s: u64| {
            (0..10)
                .filter(|turn| look_due(&mut last, ProjectId(pid), poll_s, turn * TICK_S * 1000))
                .count()
        };
        // 200 s of turns: at 0, 60, 120 and 180 s for one, on every turn for the other.
        assert_eq!((looks(1, 60), looks(2, 20)), (4, 10));
    }

    use super::*;

    struct Fake(&'static str);
    impl Source for Fake {
        fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
            Ok(vec![])
        }
        fn jobs(&self, _: u64) -> Result<Vec<ActionsJob>, String> {
            Ok(vec![])
        }
        fn log_tail(&self, _: u64) -> Option<String> {
            Some("tail noise".into())
        }
        fn log_long(&self, _: u64) -> Option<String> {
            Some(self.0.into())
        }
    }

    fn ticket(run: &str, excerpt: &str) -> String {
        format!(
            "`CI/x` is red.\n\nRun: {run}\nCommit: c\n\nFailed log tail:\n```\n{excerpt}\n```\n\nFound by the base-branch CI watch."
        )
    }

    #[test]
    fn a_second_job_with_the_same_error_line_attaches_within_one_run() {
        let line = "error: linking with `lld-link` failed: exit code: 1181";
        let tasks = vec![(1, ticket("https://x/runs/5", line))];
        assert_eq!(twin_in_run(&tasks, "https://x/runs/5", line), Some(1));
        assert_eq!(twin_in_run(&tasks, "https://x/runs/6", line), None);
    }

    fn job_ticket(key: &str, sha: &str, failing: bool) -> String {
        let f = if failing { "\n\nFailing: `a`" } else { "" };
        format!(
            "`{key}` is red on `develop`: x.{f}\n\nRun: https://x/runs/9\nCommit: {sha}\n\nFound by the base-branch CI watch."
        )
    }

    #[test]
    fn the_same_reusable_job_in_another_workflow_attaches() {
        let job = "OpenCV (windows) / OpenCV (Windows, MSVC 14.40)";
        let tasks = vec![(1, job_ticket(&format!("CLI Build/{job}"), "abc", false))];
        assert_eq!(twin_by_job(&tasks, job, "abc"), Some(1));
        assert_eq!(twin_by_job(&tasks, "OpenCV (windows) / Other", "abc"), None);
        assert_eq!(twin_by_job(&tasks, job, "def"), None);
        assert_eq!(twin_by_job(&tasks, "plain", "abc"), None);
        let signed = vec![(1, job_ticket(&format!("CLI Build/{job}"), "abc", true))];
        assert_eq!(twin_by_job(&signed, job, "abc"), None);
    }

    #[test]
    fn gradle_dumps_differing_only_in_pids_match() {
        let a = "\"jar transforms Thread 3\" #48 [5471] prio=5 os_prio=0 tid=0x00007f1\n  at java.lang.Thread.sleep\nBuild timed out";
        let b = "\"jar transforms Thread 7\" #52 [6120] prio=5 os_prio=0 tid=0x00007f9\n  at java.lang.Thread.sleep\nBuild timed out";
        let tasks = vec![(1, ticket("https://x/runs/5", a))];
        assert_eq!(twin_in_run(&tasks, "https://x/runs/5", b), Some(1));
        assert_eq!(
            twin_in_run(&tasks, "https://x/runs/5", "  at other\nsomething else"),
            None
        );
    }

    #[test]
    fn the_filed_text_has_the_error_line_not_the_tail() {
        let log = include_str!("../../core/tests/fixtures/ci_logs/lint_spdx.log");
        let (h, t) = failure_text(&Fake(log), 1);
        assert_eq!(h, "Error lines from the failed step");
        assert!(
            t.contains("missing SPDX-License-Identifier: GPL-3.0-or-later in scripts/exit/s653.sh")
        );
        assert!(!t.contains("tail noise"));
    }

    const NOTE: &str = "The job has exceeded the maximum execution time of 1h0m0s";

    #[test]
    fn a_cancelled_job_in_a_finished_run_with_the_timeout_note_is_timed_out() {
        for run in ["failure", "success"] {
            let c = job_conclusion(Some(run), Some("cancelled"), || Some(NOTE.into()));
            assert_eq!(c.as_deref(), Some("timed_out"), "{run}");
        }
    }

    #[test]
    fn other_cancellations_stay_cancelled() {
        // No timeout note on the job.
        let c = job_conclusion(Some("failure"), Some("cancelled"), || {
            Some("canceled".into())
        });
        assert_eq!(c.as_deref(), Some("cancelled"));
        // A run a newer push superseded.
        let c = job_conclusion(Some("cancelled"), Some("cancelled"), || Some(NOTE.into()));
        assert_eq!(c.as_deref(), Some("cancelled"));
        // Annotations that cannot be read.
        let c = job_conclusion(Some("failure"), Some("cancelled"), || None);
        assert_eq!(c.as_deref(), Some("cancelled"));
        // Only a cancelled job is looked at.
        let c = job_conclusion(Some("failure"), Some("failure"), || panic!("not read"));
        assert_eq!(c.as_deref(), Some("failure"));
    }

    struct CardSrc {
        by_sha: Vec<(&'static str, Vec<CommitRun>)>,
        timeout: bool,
    }
    impl Source for CardSrc {
        fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
            Ok(vec![])
        }
        fn jobs(&self, _: u64) -> Result<Vec<ActionsJob>, String> {
            Ok(vec![ActionsJob {
                id: 7,
                name: "j".into(),
                conclusion: Some("cancelled".into()),
                status: "completed".into(),
            }])
        }
        fn log_tail(&self, _: u64) -> Option<String> {
            None
        }
        fn annotations(&self, _: u64) -> Option<String> {
            self.timeout.then(|| NOTE.to_string())
        }
        fn commit_runs(&self, sha: &str) -> Result<Vec<CommitRun>, String> {
            Ok(self
                .by_sha
                .iter()
                .find(|(s, _)| *s == sha)
                .map(|(_, r)| r.clone())
                .unwrap_or_default())
        }
    }

    fn crun(wf: &str, status: &str, conc: Option<&str>, id: &str) -> CommitRun {
        CommitRun {
            workflow: wf.into(),
            path: String::new(),
            event: "push".into(),
            status: status.into(),
            conclusion: conc.map(String::from),
            url: format!("https://github.com/o/r/actions/runs/{id}"),
            id: id.into(),
            attempt: 1,
        }
    }

    fn arun(id: u64, sha: &str, at: u64) -> ActionsRun {
        ActionsRun {
            id,
            workflow: "CI".into(),
            sha: sha.into(),
            url: String::new(),
            created_ms: at,
            conclusion: None,
            event: "push".into(),
        }
    }

    fn card(prev: &str, timeout: bool) -> crate::ci_card::Reading {
        let cancelled = vec![
            crun("CI", "completed", Some("cancelled"), "1"),
            crun("mason-cache", "completed", Some("cancelled"), "2"),
        ];
        let src = CardSrc {
            by_sha: vec![
                ("e600873217", cancelled),
                ("6fe2f5fe9f", vec![crun("CI", "completed", Some(prev), "3")]),
            ],
            timeout,
        };
        let runs = vec![arun(1, "e600873217", 200), arun(3, "6fe2f5fe9f", 100)];
        let r = rules::Rules {
            workflows: vec![],
            exclude: vec![],
            gate: None,
            agreement: 2,
            red_ticket_after_ms: 0,
            max_open_auto: 0,
            freeze_on_gate: false,
            auto_approve: false,
            auto_approve_max: 0,
            auto_revert: false,
            dry_run: true,
            max_reverts_per_day: 0,
        };
        read_card(
            &src,
            &r,
            &[],
            &runs,
            &mut vec![],
            (&mut |_| {}, &|_| None),
            500,
        )
        .unwrap()
    }

    #[test]
    fn a_superseded_commit_shows_the_last_finished_reading() {
        let c = card("success", false);
        assert_eq!(c.state, "green");
        assert_eq!(c.line, "CI green on 6fe2f5f (e600873 superseded)");
        assert_eq!(c.sha, "6fe2f5fe9f");
    }

    #[test]
    fn a_superseded_commit_after_a_red_shows_red() {
        let c = card("failure", false);
        assert_eq!(c.state, "red");
        assert!(c.line.contains("(e600873 superseded)"), "{}", c.line);
    }

    #[test]
    fn a_cancel_at_the_time_limit_is_still_red() {
        let c = card("success", true);
        assert_eq!(c.state, "red");
        assert_eq!(c.sha, "e600873217");
    }

    /// Answers `/a`, `/b`, ... with an ETag of their current text, and 304 when asked with it.
    #[derive(Default)]
    struct Host {
        text: Mutex<HashMap<String, String>>,
        /// The URL and `If-None-Match` of each request.
        asked: Mutex<Vec<(String, Option<String>)>>,
        refuse: Mutex<Option<u64>>,
    }

    impl Http for Host {
        fn send(&self, r: &Request) -> Result<Response, Transport> {
            let cond = r
                .headers
                .iter()
                .find(|(k, _)| k == "If-None-Match")
                .map(|(_, v)| v.clone());
            self.asked
                .lock()
                .unwrap()
                .push((r.url.clone(), cond.clone()));
            let answer = |status, headers: Vec<(&str, String)>, body: &str| {
                Ok(Response {
                    status,
                    headers: headers.into_iter().map(|(k, v)| (k.into(), v)).collect(),
                    body: body.into(),
                })
            };
            if let Some(s) = *self.refuse.lock().unwrap() {
                return answer(403, vec![("retry-after", s.to_string())], "{}");
            }
            let text = self
                .text
                .lock()
                .unwrap()
                .get(&r.url)
                .cloned()
                .unwrap_or_else(|| r.url.clone());
            let etag = format!("\"{text}\"");
            if cond.as_ref() == Some(&etag) {
                return answer(304, vec![], "");
            }
            answer(200, vec![("etag", etag)], &text)
        }
    }

    fn conditional(
        max_answers: usize,
        max_bytes: usize,
    ) -> (Conditional, Arc<Host>, Arc<Mutex<u64>>) {
        let host = Arc::new(Host::default());
        let now = Arc::new(Mutex::new(1000));
        let at = now.clone();
        let memory = Memory::new(
            max_answers,
            max_bytes,
            Box::new(move || *at.lock().unwrap()),
        );
        let c = Conditional {
            inner: host.clone(),
            memory: Arc::new(memory),
        };
        (c, host, now)
    }

    fn get(c: &Conditional, url: &str, token: &str) -> Response {
        c.send(&Request::get(url).with("Authorization", token))
            .unwrap()
    }

    fn conditions(host: &Host) -> Vec<bool> {
        let asked = std::mem::take(&mut *host.asked.lock().unwrap());
        asked.into_iter().map(|(_, c)| c.is_some()).collect()
    }

    #[test]
    fn a_repeated_get_is_conditional_and_a_changed_answer_replaces_the_remembered_one() {
        let (c, host, _) = conditional(8, 1000);
        host.text.lock().unwrap().insert("/a".into(), "one".into());
        assert_eq!(get(&c, "/a", "t").body, "one");
        let again = get(&c, "/a", "t");
        assert_eq!((again.status, again.body.as_str()), (200, "one"));
        assert_eq!(conditions(&host), [false, true]);
        host.text.lock().unwrap().insert("/a".into(), "two".into());
        assert_eq!(get(&c, "/a", "t").body, "two");
        assert_eq!(get(&c, "/a", "t").body, "two");
        let asked = host.asked.lock().unwrap().last().cloned().unwrap();
        assert_eq!(asked.1.as_deref(), Some("\"two\""));
        conditions(&host);
        // Another credential's answers are its own; a job's log is never kept.
        get(&c, "/a", "other");
        get(&c, "/jobs/1/logs", "t");
        get(&c, "/jobs/1/logs", "t");
        assert_eq!(conditions(&host), [false, false, false]);
    }

    #[test]
    fn the_remembered_answers_stay_within_their_bounds() {
        // Two answers at most: the least recently used goes.
        let (c, host, _) = conditional(2, 1000);
        for url in ["/a", "/b", "/a", "/c", "/a", "/b"] {
            get(&c, url, "t");
        }
        assert_eq!(conditions(&host), [false, false, true, false, true, false]);
        assert_eq!(c.memory.kept().answers.len(), 2);
        // Six bytes at most (each answer here is its URL); a larger one is not kept at all.
        let (c, host, _) = conditional(8, 6);
        for url in ["/aa", "/bb", "/cc", "/aa", "/longer", "/longer"] {
            get(&c, url, "t");
        }
        assert_eq!(conditions(&host), [false; 6]);
        assert_eq!(c.memory.kept().bytes, 6);
    }

    #[test]
    fn after_a_refusal_nothing_is_sent_until_the_wait_is_over() {
        let (c, host, now) = conditional(8, 1000);
        get(&c, "/a", "t");
        *host.refuse.lock().unwrap() = Some(200);
        assert_eq!(get(&c, "/b", "t").status, 403);
        assert_eq!(c.memory.wait_s(), Some(200));
        *host.refuse.lock().unwrap() = None;
        conditions(&host);
        *now.lock().unwrap() += 199;
        let held = get(&c, "/a", "other");
        assert_eq!(held.status, 403);
        assert_eq!(held.header("retry-after"), Some("1"));
        assert!(conditions(&host).is_empty());
        *now.lock().unwrap() += 1;
        assert_eq!(c.memory.wait_s(), None);
        assert_eq!(get(&c, "/a", "t").status, 200);
        assert_eq!(conditions(&host), [true]);
    }
}
