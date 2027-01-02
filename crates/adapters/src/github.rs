// SPDX-License-Identifier: GPL-3.0-or-later

//! GitHub: Issues as the tracker, pull requests and checks as the git host,
//! Actions as the build system. All three speak REST (and one GraphQL
//! mutation for the merge queue) through an [`Http`], so tests replay recorded
//! responses and nothing here knows about the network.

use mason_adapter_api::http::{Http, Request, Response};
use mason_adapter_api::service::*;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

/// Credentials are references, never values in config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenRef {
    /// The name of an environment variable.
    Env(String),
    /// A protected file holding the token.
    File(std::path::PathBuf),
}

impl TokenRef {
    pub fn parse(s: &str) -> Result<TokenRef, String> {
        match s.split_once(':') {
            Some(("env", n)) if !n.is_empty() => Ok(TokenRef::Env(n.into())),
            Some(("file", p)) if !p.is_empty() => Ok(TokenRef::File(p.into())),
            _ => Err(format!(
                "a token is a reference: `env:NAME` or `file:/path`, not {s:?}"
            )),
        }
    }

    pub fn read(&self) -> Result<String, ApiError> {
        let v = match self {
            TokenRef::Env(n) => {
                std::env::var(n).map_err(|_| format!("the environment variable {n} is not set"))
            }
            TokenRef::File(p) => {
                std::fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()))
            }
        };
        match v {
            Ok(t) if !t.trim().is_empty() => Ok(t.trim().to_string()),
            Ok(_) => Err(ApiError::new(ErrorKind::Auth, "the token is empty")),
            Err(e) => Err(ApiError::new(ErrorKind::Auth, e)),
        }
    }
}

/// Which list of names `action_names` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionNames<'a> {
    Secrets,
    Variables,
    EnvSecrets(&'a str),
    EnvVariables(&'a str),
}

#[derive(Clone)]
pub struct GitHub {
    http: Arc<dyn Http>,
    api: String,
    /// `owner/name`.
    repo: String,
    token: TokenRef,
    /// The workflow file a dispatch targets (`ci.yml`), if CI is dispatched.
    pub workflow: Option<String>,
    /// `[host] required_checks`: check or status names a pull request needs green before its
    /// checks count as green (`pr_status`). Empty: whatever reported.
    pub required_checks: Vec<String>,
    /// `[ci] required`, for the doctor: the jobs a landing's CI must show passed.
    pub required: Vec<String>,
    /// Judge each failed job as infrastructure or real (`[ci] infra_judge`). `None` is
    /// off: no log is fetched and nothing is reported per job. `Some` holds the
    /// project's extra log patterns, added to the built-in ones.
    pub infra: Option<Vec<String>>,
    /// The repository's workflows, by id and by file path, read once and again on a miss.
    names: Arc<std::sync::Mutex<WorkflowNames>>,
    /// Each token's own account, kept once it has been read ([`Kept::logins`]).
    logins: Logins,
    /// The pages of the last releases listing, for a page that answers 304.
    release_pages: ReleasePages,
    /// The open pages of the last listing (ETag and items), for a page that answers 304.
    pages: Arc<std::sync::Mutex<KeptPages>>,
    /// Set to the cap when the last listing stopped at it.
    cap_hit: Arc<std::sync::atomic::AtomicUsize>,
    /// The runs and jobs the last unfinished `status_detail` read, for the `progress` that the
    /// landing asks for right after it (the same commit): not read twice.
    last_read: Arc<std::sync::Mutex<Option<ReadRuns>>>,
    /// `(commit, branch)` whose runs were disowned: left out of the commit's state.
    disowned: Arc<std::sync::Mutex<std::collections::HashSet<(String, String)>>>,
    /// Runs `trigger` adopted: `(branch, run id)` of a run of the pushed commit that was already
    /// on the ref. They count in the verdict even when the floor, read before the push, is at
    /// or above them (a daemon that restarted reuses its ref name; #2610).
    adopted: Arc<std::sync::Mutex<std::collections::HashSet<(String, u64)>>>,
    /// Reads the failing tests a job's whole log names, for `JobFailure::names`.
    pub names_of: Option<fn(&str) -> Vec<String>>,
    /// The runs MASON cancelled ([`Kept`]).
    cancelled: Cancelled,
}

/// Ids of the runs MASON cancelled.
type Cancelled = Arc<std::sync::Mutex<std::collections::HashSet<u64>>>;

/// Accounts by a hash of the API address and the token (never the token itself).
type Logins = Arc<std::sync::Mutex<std::collections::HashMap<u64, String>>>;

/// Releases by page: the page's ETag and its releases.
type ReleasePages =
    Arc<std::sync::Mutex<std::collections::BTreeMap<usize, (Option<String>, Vec<Value>)>>>;

/// What outlives one [`GitHub`] of a repository. The daemon builds a `GitHub` for each look, so
/// what one learned is given to the next through this ([`GitHub::with_kept`]).
#[derive(Clone, Default)]
pub struct Kept {
    logins: Logins,
    release_pages: ReleasePages,
    cancelled: Cancelled,
}

/// An issue or pull request as the account-wide listing shows it: enough to see that it changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueMark {
    /// `owner/name`.
    pub repo: String,
    pub number: u64,
    /// `updated_at`, as GitHub writes it (sorts by time).
    pub updated: String,
}

/// How many [`IssueMark`]s [`GitHub::account_issues`] reads at most.
pub const ACCOUNT_ISSUES: usize = 100;

/// What `status_detail` read of a commit's runs while they were unfinished.
struct ReadRuns {
    sha: String,
    /// The ref and floor the runs were narrowed to; none for all the commit's runs.
    on: Option<(String, u64)>,
    at: std::time::Instant,
    runs: Vec<Value>,
    jobs: std::collections::HashMap<u64, Value>,
}

/// How long what `status_detail` read stands in for a `progress` of the same commit.
const READ_STANDS: std::time::Duration = std::time::Duration::from_secs(30);

/// Workflow names by id and by file path (`.github/workflows/ci.yml`).
#[derive(Default)]
struct WorkflowNames {
    by_id: std::collections::HashMap<u64, String>,
    by_path: std::collections::HashMap<String, String>,
}

impl GitHub {
    /// Some run on the commit is still going. Read its jobs: one that has already failed (and
    /// is not judged infrastructure) makes the verdict red now, and the runs MASON started are
    /// cancelled so the runner is free. Otherwise it is still pending.
    fn pending_or_red_early(
        &self,
        runs: &[Value],
        read: &mut std::collections::HashMap<u64, Value>,
    ) -> Result<CiState, ApiError> {
        let mut run_names = vec![];
        let mut failed = vec![];
        let mut judged = vec![];
        for r in runs.iter().filter(|r| r["status"] != "completed") {
            let Some(id) = r["id"].as_u64() else { continue };
            // The latest attempt's jobs, read once: the progress detail reuses them.
            let jobs = self.json(Request::get(&self.url(&format!(
                "/actions/runs/{id}/jobs?filter=latest&per_page=100"
            ))))?;
            read.insert(id, jobs.clone());
            let mut hit = false;
            for j in jobs["jobs"].as_array().into_iter().flatten() {
                if j["conclusion"].as_str() != Some("failure") {
                    continue;
                }
                let steps_run = j["steps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|st| matches!(st["conclusion"].as_str(), Some("success" | "failure")));
                let name = j["name"].as_str().unwrap_or("?");
                let jf = self.judge_job(
                    r["name"].as_str().unwrap_or("?"),
                    name,
                    "failure",
                    steps_run,
                    j["id"].as_u64(),
                    j["html_url"].as_str(),
                );
                if jf.infra.is_some() {
                    continue; // infrastructure: wait, the run may be retried
                }
                failed.push(name.to_string());
                judged.push(jf);
                hit = true;
            }
            if hit {
                run_names.push(r["name"].as_str().unwrap_or("?").to_string());
            }
        }
        if failed.is_empty() {
            return Ok(CiState::Pending);
        }
        let mut cancelled = 0;
        for r in runs.iter().filter(|r| r["status"] != "completed") {
            if let (true, Some(id)) = (may_cancel(r), r["id"].as_u64()) {
                // Best effort: the verdict does not depend on it.
                if self.cancel_run(id).is_ok() {
                    cancelled += 1;
                }
            }
        }
        Ok(CiState::Red {
            summary: early_red_summary(&run_names, &failed[0], cancelled),
            failed,
            jobs: judged,
        })
    }

    /// Cancel a run (`POST /actions/runs/{id}/cancel`).
    pub fn cancel_run(&self, run: u64) -> Result<(), ApiError> {
        self.send(Request::post(
            &self.url(&format!("/actions/runs/{run}/cancel")),
            "{}",
        ))
        .map(|_| ())?;
        self.cancelled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(run);
        Ok(())
    }

    pub fn new(http: Arc<dyn Http>, api: &str, repo: &str, token: TokenRef) -> GitHub {
        GitHub {
            http,
            api: api.trim_end_matches('/').to_string(),
            repo: repo.to_string(),
            token,
            workflow: None,
            required_checks: vec![],
            required: vec![],
            infra: None,
            names: Default::default(),
            logins: Default::default(),
            release_pages: Default::default(),
            pages: Default::default(),
            cap_hit: Default::default(),
            last_read: Default::default(),
            disowned: Default::default(),
            adopted: Default::default(),
            names_of: None,
            cancelled: Default::default(),
        }
    }

    /// The same, remembering in `kept` what the next `GitHub` of this repository can use.
    pub fn with_kept(mut self, kept: &Kept) -> GitHub {
        self.logins = kept.logins.clone();
        self.release_pages = kept.release_pages.clone();
        self.cancelled = kept.cancelled.clone();
        self
    }

    /// The issues and pull requests changed last in every repository the token's account sees,
    /// newest first, at most [`ACCOUNT_ISSUES`]; `None` when nothing changed since `etag`.
    #[allow(clippy::type_complexity)]
    pub fn account_issues(
        &self,
        etag: Option<&str>,
    ) -> Result<Option<(Vec<IssueMark>, Option<String>)>, ApiError> {
        let mut r = Request::get(&format!(
            "{}/issues?filter=all&state=all&sort=updated&direction=desc&per_page={ACCOUNT_ISSUES}",
            self.api
        ));
        if let Some(e) = etag {
            r = r.with("If-None-Match", e);
        }
        let resp = self.send(r)?;
        if resp.status == 304 {
            return Ok(None);
        }
        let bad = |m: String| ApiError::new(ErrorKind::Unavailable, m);
        let v: Value = serde_json::from_str(&resp.body)
            .map_err(|e| bad(format!("the answer is not JSON: {e}")))?;
        let marks = v
            .as_array()
            .ok_or_else(|| bad("a list of issues was expected".into()))?
            .iter()
            .map(|i| {
                Some(IssueMark {
                    repo: i["repository"]["full_name"].as_str()?.to_string(),
                    number: i["number"].as_u64()?,
                    updated: i["updated_at"].as_str()?.to_string(),
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| bad("an issue without its repository, number or time".into()))?;
        Ok(Some((marks, resp.header("etag").map(String::from))))
    }

    /// A host for the account the token belongs to, with no repository yet: what creating one
    /// needs (`create_repo`, `whoami`). Everything else on it refuses, as a repository is missing.
    pub fn for_account(http: Arc<dyn Http>, api: &str, token: TokenRef) -> GitHub {
        GitHub::new(http, api, "", token)
    }

    /// A run counts when it is newer than the floor, or `trigger` adopted it (same commit, same
    /// ref). The run is already filtered to `branch` and the commit by the caller.
    fn counts(&self, branch: &str, r: &Value, floor: u64) -> bool {
        let id = r["id"].as_u64().unwrap_or(0);
        id > floor
            || self
                .adopted
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&(branch.to_string(), id))
    }

    /// `runs` of `sha` without those on a disowned branch.
    fn owned(&self, sha: &str, mut runs: Vec<Value>) -> Vec<Value> {
        let gone = self.disowned.lock().unwrap_or_else(|e| e.into_inner());
        if !gone.is_empty() {
            runs.retain(|r| {
                r["head_branch"]
                    .as_str()
                    .is_none_or(|b| !gone.contains(&(sha.to_string(), b.to_string())))
            });
        }
        runs
    }

    /// The workflow's own name for a run (`CI`), not the run's `name`, which is its display
    /// title when the workflow sets `run-name:`. Found by the run's `workflow_id`, else its
    /// `path`, in the repository's workflow list (read again only on a miss). A run with
    /// neither, or a list that cannot be read, falls back to the run's `name`.
    fn workflow_name(&self, r: &Value) -> String {
        let id = r["workflow_id"].as_u64();
        let path = r["path"].as_str().filter(|p| !p.is_empty());
        // `path` on a run can carry `@ref` for a reusable workflow: keep the file part.
        let path = path.map(|p| p.split('@').next().unwrap_or(p));
        let find = |n: &WorkflowNames| {
            id.and_then(|i| n.by_id.get(&i))
                .or_else(|| path.and_then(|p| n.by_path.get(p)))
                .cloned()
        };
        if id.is_some() || path.is_some() {
            if let Ok(mut n) = self.names.lock() {
                if let Some(name) = find(&n) {
                    return name;
                }
                if let Ok(v) = self.json(Request::get(&self.url("/actions/workflows?per_page=100")))
                {
                    *n = WorkflowNames::default();
                    for w in v["workflows"].as_array().into_iter().flatten() {
                        let Some(name) = w["name"].as_str() else {
                            continue;
                        };
                        if let Some(i) = w["id"].as_u64() {
                            n.by_id.insert(i, name.to_string());
                        }
                        if let Some(p) = w["path"].as_str() {
                            n.by_path.insert(p.to_string(), name.to_string());
                        }
                    }
                    if let Some(name) = find(&n) {
                        return name;
                    }
                }
            }
        }
        r["name"].as_str().unwrap_or_default().to_string()
    }

    fn url(&self, path: &str) -> String {
        format!("{}/repos/{}{}", self.api, self.repo, path)
    }

    /// Every page of a list (`path` already carries `per_page=100`): the `key` array of each
    /// page, while a `Link` header names a next one. At most `MAX_LIST_PAGES` pages.
    fn paged(&self, path: &str, key: &str) -> Result<Vec<Value>, ApiError> {
        let mut out = vec![];
        for page in 1..=MAX_LIST_PAGES {
            let at = if page == 1 {
                path.to_string()
            } else {
                format!("{path}&page={page}")
            };
            let resp = self.send(Request::get(&self.url(&at)))?;
            let v: Value = serde_json::from_str(&resp.body).map_err(|e| {
                ApiError::new(
                    ErrorKind::Unavailable,
                    format!("the answer is not JSON: {e}"),
                )
            })?;
            out.extend(v[key].as_array().cloned().unwrap_or_default());
            if !has_next(resp.header("link")) {
                break;
            }
        }
        Ok(out)
    }

    /// The commit's statuses (`/commits/{sha}/status`), every page. A host that has none to
    /// give (404) gives an empty list.
    fn commit_status(&self, sha: &str) -> Result<CommitStatus, ApiError> {
        let path = format!("/commits/{sha}/status?per_page=100");
        let mut out = CommitStatus::default();
        for page in 1..=MAX_LIST_PAGES {
            let at = if page == 1 {
                path.clone()
            } else {
                format!("{path}&page={page}")
            };
            let resp = match self.send(Request::get(&self.url(&at))) {
                Ok(r) => r,
                Err(e) if e.kind == ErrorKind::NotFound => break,
                Err(e) => return Err(e),
            };
            let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
            if page == 1 {
                out.state = v["state"].as_str().unwrap_or_default().to_string();
            }
            for s in v["statuses"].as_array().into_iter().flatten() {
                out.contexts.push((
                    s["context"].as_str().unwrap_or("?").to_string(),
                    s["state"].as_str().unwrap_or_default().to_string(),
                ));
            }
            if !has_next(resp.header("link")) {
                break;
            }
        }
        Ok(out)
    }

    /// The request with the token, whatever the answer's status.
    fn send_raw(&self, mut r: Request) -> Result<Response, ApiError> {
        let token = self.token.read()?;
        r = r
            .with("Authorization", &format!("Bearer {token}"))
            .with("Accept", "application/vnd.github+json")
            .with("X-GitHub-Api-Version", "2022-11-28")
            .with("User-Agent", "mason");
        self.http
            .send(&r)
            .map_err(|e| ApiError::new(ErrorKind::Unavailable, e.to_string()))
    }

    fn send(&self, r: Request) -> Result<Response, ApiError> {
        let resp = self.send_raw(r)?;
        match classify(resp.status, &resp.headers, &resp.body) {
            None => Ok(resp),
            Some(e) => Err(e),
        }
    }

    fn json(&self, r: Request) -> Result<Value, ApiError> {
        let resp = self.send(r)?;
        serde_json::from_str(&resp.body).map_err(|e| {
            ApiError::new(
                ErrorKind::Unavailable,
                format!("the answer is not JSON: {e}"),
            )
        })
    }

    fn body(v: Value) -> String {
        v.to_string()
    }

    /// A job's whole log. GitHub answers with a redirect to a signed URL, which is fetched
    /// without the token (it is not GitHub's to receive there). Any failure is `None`:
    /// a log that cannot be read does not make a job infrastructure.
    fn job_log(&self, job_id: u64) -> Option<String> {
        let r = self
            .send_raw(Request::get(
                &self.url(&format!("/actions/jobs/{job_id}/logs")),
            ))
            .ok()?;
        let body = match r.status {
            200..=299 => r.body,
            301 | 302 | 303 | 307 | 308 => {
                let to = r.header("location")?.to_string();
                let r2 = self.http.send(&Request::get(&to)).ok()?;
                if !(200..300).contains(&r2.status) {
                    return None;
                }
                r2.body
            }
            _ => return None,
        };
        Some(body)
    }

    /// One failed job, judged. Only a `failure` has its log fetched.
    fn judge_job(
        &self,
        workflow: &str,
        job: &str,
        conclusion: &str,
        steps_run: bool,
        job_id: Option<u64>,
        url: Option<&str>,
    ) -> JobFailure {
        let extra = self.infra.clone().unwrap_or_default();
        // The log is read for a failure whether or not infrastructure is being judged: the
        // task is given its end, and the landing compares it with the base branch's.
        let whole = if conclusion == "failure" {
            job_id.and_then(|id| self.job_log(id))
        } else {
            None
        };
        // The names come from the whole log; only its end is judged and kept.
        let names = match (&whole, self.names_of) {
            (Some(l), Some(read)) => read(l),
            _ => vec![],
        };
        let log = whole.map(end_of_log);
        let by_mason = conclusion == "cancelled"
            && url.and_then(run_of).is_some_and(|run| {
                self.cancelled
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&run)
            });
        JobFailure {
            workflow: workflow.into(),
            job: job.into(),
            // A job that was cancelled, timed out or failed to start says nothing about the
            // change, whether or not the project asked for its logs to be judged; only the log
            // patterns need `infra_judge`.
            infra: if self.infra.is_some() {
                crate::ci_infra::judge(conclusion, steps_run, log.as_deref(), &extra, by_mason)
            } else {
                crate::ci_infra::judge(conclusion, steps_run, None, &[], by_mason)
            },
            log: log.map(|l| tail_lines(&l, KEEP_LOG_LINES)),
            url: url.filter(|u| !u.is_empty()).map(String::from),
            names,
            by_mason,
        }
    }
}

/// Is this run one of the configured workflow `w` (a file name such as `ci.yml`, or an id)?
fn is_workflow(run: &Value, w: &str) -> bool {
    if run["workflow_id"]
        .as_u64()
        .is_some_and(|id| id.to_string() == w)
    {
        return true;
    }
    // `path` on a run can carry `@ref` for a reusable workflow: keep the file part.
    run["path"].as_str().is_some_and(|p| {
        let file = p.split('@').next().unwrap_or(p);
        file == w || file.rsplit('/').next() == Some(w)
    })
}

/// May MASON cancel this run? Only one on a `mason/ci/**` or `mason/run/**` ref that is not a
/// pull request's: a run on the base branch or a PR is never cancelled.
fn may_cancel(run: &Value) -> bool {
    run["head_branch"]
        .as_str()
        .is_some_and(|b| b.starts_with("mason/ci/") || b.starts_with("mason/run/"))
        && run["event"].as_str() != Some("pull_request")
}

/// The branch of `git_ref` when MASON pushed it for a run of its own (`mason/ci/**`,
/// `mason/run/**`): a run there is judged by that ref's runs alone, not by the commit's.
fn own_branch(git_ref: &str) -> Option<&str> {
    let b = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
    (b.starts_with("mason/ci/") || b.starts_with("mason/run/")).then_some(b)
}

/// The summary of a run called red while it was still going.
fn early_red_summary(runs: &[String], first_job: &str, cancelled: usize) -> String {
    let mut s = format!("{} failed", runs.join(", "));
    if cancelled > 0 {
        s.push_str(&format!(
            "; {cancelled} run(s) cancelled by MASON after {first_job} failed"
        ));
    }
    s
}

/// The end of a log (256 KiB at most): where a job says why it failed.
fn end_of_log(mut body: String) -> String {
    const KEEP: usize = 256 * 1024;
    if body.len() > KEEP {
        let mut at = body.len() - KEEP;
        while !body.is_char_boundary(at) {
            at += 1;
        }
        body.drain(..at);
    }
    body
}

/// The run id in a run's or job's page address (`.../actions/runs/9`, `.../runs/9/job/123`).
fn run_of(url: &str) -> Option<u64> {
    let (_, id) = url.rsplit_once("/runs/")?;
    id.split(['?', '/', '#']).next()?.parse().ok()
}

/// Lines of a failed job's log kept in a `JobFailure`.
const KEEP_LOG_LINES: usize = 400;

/// The last `n` lines of `text`.
fn tail_lines(text: &str, n: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(n)..].join("\n")
}

/// The run and job ids in a job's page address (`.../actions/runs/9/job/123`).
pub fn run_and_job_of(url: &str) -> Option<(u64, u64)> {
    let (before, _) = url.rsplit_once("/job/")?;
    let (_, run) = before.rsplit_once("/runs/")?;
    Some((run.parse().ok()?, job_id_of(url)?))
}

/// The job id in a check run's `details_url` (`.../runs/9/job/123`).
fn job_id_of(url: &str) -> Option<u64> {
    let (_, id) = url.rsplit_once("/job/")?;
    id.split(['?', '/', '#']).next()?.parse().ok()
}

// ---- git host ----------------------------------------------------------------------------

impl GitHostAdapter for GitHub {
    fn name(&self) -> &'static str {
        "github"
    }

    fn capabilities(&self) -> HostCaps {
        HostCaps {
            pull_requests: true,
            labels: true,
            checks: true,
            merge_queue: true,
            create_repo: true,
        }
    }

    fn whoami(&self) -> Result<Account, ApiError> {
        let resp = self.send(Request::get(&format!("{}/user", self.api)))?;
        let v: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::new(ErrorKind::Unavailable, format!("not JSON: {e}")))?;
        let login = v["login"]
            .as_str()
            .filter(|l| !l.is_empty())
            .ok_or_else(|| ApiError::new(ErrorKind::Unavailable, "GitHub named no account"))?
            .to_string();
        let scopes = resp.header("x-oauth-scopes").map(|h| {
            h.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        });
        Ok(Account { login, scopes })
    }

    fn create_repo(&self, req: &NewRepo) -> Result<CreatedRepo, ApiError> {
        let me = self.whoami()?.login;
        let owner = req
            .owner
            .as_deref()
            .filter(|o| !o.is_empty())
            .unwrap_or(&me);
        let path = if owner.eq_ignore_ascii_case(&me) {
            format!("{}/user/repos", self.api)
        } else {
            format!("{}/orgs/{owner}/repos", self.api)
        };
        let resp = self.send_raw(Request::post(
            &path,
            &Self::body(json!({
                "name": req.name,
                "private": req.private,
                "description": req.description,
                "auto_init": false,
            })),
        ))?;
        if resp.status == 422 && resp.body.to_ascii_lowercase().contains("already exists") {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                format!(
                    "{owner}/{} already exists on GitHub; choose another name or add it with Add Project",
                    req.name
                ),
            ));
        }
        if let Some(e) = classify(resp.status, &resp.headers, &resp.body) {
            return Err(e);
        }
        let v: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::new(ErrorKind::Unavailable, format!("not JSON: {e}")))?;
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Ok(CreatedRepo {
            clone_url: s("clone_url"),
            ssh_url: s("ssh_url"),
            web_url: s("html_url"),
            default_branch: v["default_branch"].as_str().unwrap_or("main").to_string(),
        })
    }

    fn open_pr(&self, base: &str, head: &str, title: &str, body: &str) -> Result<PrRef, ApiError> {
        let v = self.json(Request::post(
            &self.url("/pulls"),
            &Self::body(json!({"title": title, "head": head, "base": base, "body": body})),
        ))?;
        Ok(PrRef {
            number: v["number"]
                .as_u64()
                .ok_or_else(|| ApiError::new(ErrorKind::Invalid, "no PR number in the answer"))?,
            url: v["html_url"].as_str().unwrap_or_default().to_string(),
        })
    }

    fn pr_status(&self, number: u64) -> Result<PrStatus, ApiError> {
        let pr = self.json(Request::get(&self.url(&format!("/pulls/{number}"))))?;
        let head = pr["head"]["sha"].as_str().unwrap_or_default().to_string();
        let state = if pr["merged"].as_bool() == Some(true) || !pr["merged_at"].is_null() {
            PrState::Merged
        } else if pr["state"] == "closed" {
            PrState::Closed
        } else {
            PrState::Open
        };
        // Every page of check runs (100 each), and the commit's statuses: an outside CI reports
        // as a status, and a red one is red.
        let runs = json!({"check_runs": self.paged(
            &format!("/commits/{head}/check-runs?per_page=100"),
            "check_runs",
        )?});
        let status = self.commit_status(&head)?;
        let (checks, failed) = fold_pr_checks(&runs["check_runs"], &status, &self.required_checks);
        let mut jobs = vec![];
        {
            for r in runs["check_runs"].as_array().into_iter().flatten() {
                if r["status"] != "completed"
                    || matches!(
                        r["conclusion"].as_str(),
                        Some("success" | "neutral" | "skipped")
                    )
                {
                    continue;
                }
                jobs.push(self.judge_job(
                    "checks",
                    r["name"].as_str().unwrap_or("?"),
                    r["conclusion"].as_str().unwrap_or(""),
                    // A check run lists no steps: a cancelled one is judged as cancelled.
                    true,
                    r["details_url"].as_str().and_then(job_id_of),
                    r["details_url"].as_str(),
                ));
            }
        }
        let counts = count_checks(&runs["check_runs"]);
        let reviews = self.json(Request::get(&self.url(&format!("/pulls/{number}/reviews"))))?;
        let review = fold_reviews(
            &reviews,
            pr["mergeable_state"].as_str().unwrap_or(""),
            checks,
        );
        Ok(PrStatus {
            state,
            checks,
            failed,
            review,
            head,
            counts,
            jobs,
        })
    }

    fn merge_pr(&self, number: u64, sha: &str) -> Result<(), ApiError> {
        self.send(
            Request::post(
                &self.url(&format!("/pulls/{number}/merge")),
                &Self::body(json!({"merge_method": "merge", "sha": sha})),
            )
            .method("PUT"),
        )
        .map(|_| ())
    }

    fn enqueue(&self, number: u64) -> Result<(), ApiError> {
        let pr = self.json(Request::get(&self.url(&format!("/pulls/{number}"))))?;
        let node = pr["node_id"]
            .as_str()
            .ok_or_else(|| ApiError::new(ErrorKind::Invalid, "the PR has no node id"))?;
        let q = json!({
            "query": "mutation($id: ID!) { enqueuePullRequest(input: {pullRequestId: $id}) { mergeQueueEntry { id } } }",
            "variables": {"id": node},
        });
        let v = self.json(Request::post(
            &format!("{}/graphql", self.api),
            &q.to_string(),
        ))?;
        // GraphQL answers 200 with errors in the body.
        if let Some(e) = v["errors"].as_array().and_then(|e| e.first()) {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                e["message"].as_str().unwrap_or("refused"),
            ));
        }
        Ok(())
    }

    fn post_commit_status(
        &self,
        sha: &str,
        context: &str,
        state: &str,
        description: &str,
    ) -> Result<(), ApiError> {
        // GitHub cuts a description at 140 characters.
        let description: String = description.chars().take(140).collect();
        self.send(Request::post(
            &self.url(&format!("/statuses/{sha}")),
            &Self::body(json!({"state": state, "context": context, "description": description})),
        ))
        .map(|_| ())
        .map_err(|mut e| {
            if e.kind == ErrorKind::Auth {
                e.detail = format!(
                    "{}: the token cannot write commit statuses (a classic token needs the \
                     `repo:status` scope, a fine-grained one `Commit statuses: write`)",
                    e.detail
                );
            }
            e
        })
    }

    fn close_pr(&self, number: u64) -> Result<(), ApiError> {
        self.send(
            Request::post(
                &self.url(&format!("/pulls/{number}")),
                &Self::body(json!({"state": "closed"})),
            )
            .method("PATCH"),
        )
        .map(|_| ())
    }
}

/// Check runs finished out of check runs listed, and the name of one still running.
fn count_checks(runs: &Value) -> Option<CheckCounts> {
    let list = runs.as_array()?;
    if list.is_empty() {
        return None;
    }
    let running = list
        .iter()
        .find(|r| r["status"] == "in_progress")
        .or_else(|| list.iter().find(|r| r["status"] != "completed"))
        .and_then(|r| r["name"].as_str().map(String::from));
    let mut jobs = CiJobCounts::default();
    for r in list {
        jobs.add(
            r["name"].as_str().unwrap_or("?"),
            r["status"].as_str().unwrap_or(""),
            r["conclusion"].as_str(),
        );
    }
    Some(CheckCounts {
        done: list.iter().filter(|r| r["status"] == "completed").count() as u64,
        total: list.len() as u64,
        running,
        jobs: Some(jobs),
    })
}

/// All check runs of a commit: any red is red; anything unfinished is pending.
fn fold_checks(runs: &Value) -> (Checks, Vec<String>) {
    let mut failed = vec![];
    let mut pending = false;
    let list = runs.as_array().cloned().unwrap_or_default();
    for r in &list {
        if r["status"] != "completed" {
            pending = true;
            continue;
        }
        match r["conclusion"].as_str() {
            Some("success" | "neutral" | "skipped") => {}
            _ => failed.push(r["name"].as_str().unwrap_or("?").to_string()),
        }
    }
    let checks = if !failed.is_empty() {
        Checks::Red
    } else if pending || list.is_empty() {
        // No check has reported yet is not green.
        Checks::Pending
    } else {
        Checks::Green
    };
    (checks, failed)
}

/// The most pages one list is read over (100 items each).
const MAX_LIST_PAGES: usize = 20;

/// A commit's statuses as `/commits/{sha}/status` gives them.
#[derive(Default, Debug)]
struct CommitStatus {
    /// The combined state: `success`, `failure`, `error` or `pending`.
    state: String,
    /// `(context, state)` of each.
    contexts: Vec<(String, String)>,
}

impl CommitStatus {
    fn failed(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .contexts
            .iter()
            .filter(|(_, s)| matches!(s.as_str(), "failure" | "error"))
            .map(|(c, _)| c.clone())
            .collect();
        // A combined failure whose contexts were not listed is still a failure.
        if out.is_empty() && matches!(self.state.as_str(), "failure" | "error") {
            out.push("commit status".into());
        }
        out
    }

    fn succeeded(&self, context: &str) -> bool {
        self.contexts
            .iter()
            .any(|(c, s)| c == context && s == "success")
    }
}

/// The checks of a pull request's head: `fold_checks` over the check runs, then the commit's
/// statuses (a failed one is red), then what counts as green: something passed (all skipped is
/// not verified, so pending) and every required check or status context succeeded.
fn fold_pr_checks(
    runs: &Value,
    status: &CommitStatus,
    required: &[String],
) -> (Checks, Vec<String>) {
    let (checks, mut failed) = fold_checks(runs);
    failed.extend(status.failed());
    if !failed.is_empty() {
        return (Checks::Red, failed);
    }
    if checks != Checks::Green {
        return (checks, failed);
    }
    let list = runs.as_array().map_or(&[][..], Vec::as_slice);
    let passed = |r: &&Value| matches!(r["conclusion"].as_str(), Some("success" | "neutral"));
    if !list.iter().any(|r| passed(&r)) && !status.contexts.iter().any(|(_, s)| s == "success") {
        return (Checks::Pending, failed);
    }
    let met = |name: &String| {
        list.iter()
            .any(|r| r["name"].as_str() == Some(name) && r["conclusion"] == "success")
            || status.succeeded(name)
    };
    if required.iter().all(met) {
        (Checks::Green, failed)
    } else {
        (Checks::Pending, failed)
    }
}

/// Each reviewer's last verdict counts. A branch the host calls `blocked` while
/// every check is green is waiting for a review it requires.
fn fold_reviews(reviews: &Value, mergeable_state: &str, checks: Checks) -> Review {
    let mut last: std::collections::BTreeMap<String, String> = Default::default();
    for r in reviews.as_array().into_iter().flatten() {
        let state = r["state"].as_str().unwrap_or("");
        if matches!(state, "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED") {
            last.insert(
                r["user"]["login"].as_str().unwrap_or("?").to_string(),
                state.to_string(),
            );
        }
    }
    if last.values().any(|s| s == "CHANGES_REQUESTED") {
        Review::ChangesRequested
    } else if mergeable_state == "blocked"
        && checks == Checks::Green
        && !last.values().any(|s| s == "APPROVED")
    {
        Review::Required
    } else {
        Review::Satisfied
    }
}

/// The last listing's open pages by number: ETag and items.
type KeptPages = std::collections::BTreeMap<usize, (Option<String>, Vec<Item>)>;

/// The open pages read in one listing at most (100 issues each).
pub const MAX_PAGES: usize = 30;

/// What the poller keeps between listings: one ETag per open page, and when the listing began.
struct ListEtag {
    p: Vec<String>,
    s: String,
}

impl ListEtag {
    /// A plain ETag (not ours) stands for one page and no time.
    fn parse(e: Option<&str>) -> (Vec<Option<String>>, Option<String>) {
        let Some(e) = e else {
            return (vec![], None);
        };
        match serde_json::from_str::<Value>(e) {
            Ok(v) if v.is_object() => (
                v["p"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|x| x.as_str().filter(|s| !s.is_empty()).map(String::from))
                    .collect(),
                v["s"].as_str().map(String::from),
            ),
            _ => (vec![Some(e.to_string())], None),
        }
    }

    fn encode(&self) -> String {
        json!({"p": self.p, "s": self.s}).to_string()
    }
}

/// Whether a `Link` header names a next page.
fn has_next(link: Option<&str>) -> bool {
    link.is_some_and(|l| l.split(',').any(|part| part.contains("rel=\"next\"")))
}

/// Seconds since the epoch as `2026-11-11T12:30:00Z`.
fn iso_of(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

// ---- tracker -----------------------------------------------------------------------------

impl TrackerAdapter for GitHub {
    fn name(&self) -> &'static str {
        "github-issues"
    }

    fn capabilities(&self) -> TrackerCaps {
        TrackerCaps {
            conditional_polling: true,
            comments: true,
            labels: true,
            webhooks: true,
            dependencies: true,
        }
    }

    fn own_login(&self) -> Option<String> {
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (&self.api, self.token.read().ok()?).hash(&mut h);
            h.finish()
        };
        let kept = || self.logins.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = kept().get(&key) {
            return Some(l.clone());
        }
        let v = self
            .json(Request::get(&format!("{}/user", self.api)))
            .ok()?;
        let l = v["login"].as_str()?.to_string();
        kept().insert(key, l.clone());
        Some(l)
    }

    fn blocked_by(&self, number: u64) -> Result<Vec<Blocker>, ApiError> {
        let v = self.json(Request::get(&self.url(&format!(
            "/issues/{number}/dependencies/blocked_by?per_page=100"
        ))))?;
        let own = format!("/repos/{}", self.repo);
        Ok(v.as_array()
            .ok_or_else(|| {
                ApiError::new(
                    ErrorKind::Unavailable,
                    "a list of blocking issues was expected",
                )
            })?
            .iter()
            // A blocker in another repository is outside this tracker.
            .filter(|b| {
                b["repository_url"]
                    .as_str()
                    .is_none_or(|u| u.to_ascii_lowercase().ends_with(&own.to_ascii_lowercase()))
            })
            .filter_map(|b| {
                Some(Blocker {
                    number: b["number"].as_u64()?,
                    open: b["state"] == "open",
                })
            })
            .collect())
    }

    fn list(&self, etag: Option<&str>) -> Result<Listing, ApiError> {
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let (known, since) = ListEtag::parse(etag);
        self.cap_hit.store(0, std::sync::atomic::Ordering::Relaxed);
        let mut pages: Vec<(Option<String>, Vec<Item>)> = vec![];
        let mut changed = false;
        let mut hollow = false;
        let mut page = 1usize;
        loop {
            let want = known.get(page - 1).cloned().flatten();
            let url = self.url(&format!(
                "/issues?state=open&per_page=100&sort=created&direction=desc&page={page}"
            ));
            let cached = self
                .pages
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&page)
                .cloned();
            // A page whose items are not at hand is read whole, unless nothing else changed:
            // then a 304 on every page still ends the listing as unchanged.
            let ask = want.as_ref().filter(|w| {
                cached
                    .as_ref()
                    .is_some_and(|c| c.0.as_deref() == Some(w.as_str()))
                    || (!changed && pages.len() + 1 == page)
            });
            let mut r = Request::get(&url);
            if let Some(e) = ask {
                r = r.with("If-None-Match", e);
            }
            let resp = self.send(r)?;
            let more;
            if resp.status == 304 {
                more = page < known.len();
                match cached {
                    Some(c) => pages.push((want.clone(), c.1)),
                    // Nothing at hand for this page: it is read again, whole.
                    None => {
                        hollow = true;
                        pages.push((want.clone(), vec![]));
                    }
                }
            } else {
                changed = true;
                let v: Value = serde_json::from_str(&resp.body).map_err(|e| {
                    ApiError::new(
                        ErrorKind::Unavailable,
                        format!("the answer is not JSON: {e}"),
                    )
                })?;
                let items: Vec<Item> = v
                    .as_array()
                    .ok_or_else(|| {
                        ApiError::new(ErrorKind::Unavailable, "a list of issues was expected")
                    })?
                    .iter()
                    .map(item_of)
                    .collect();
                let tag = resp.header("etag").map(String::from);
                self.pages
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(page, (tag.clone(), items.clone()));
                more = has_next(resp.header("link"));
                pages.push((tag, items));
            }
            if !more {
                break;
            }
            if page >= MAX_PAGES {
                self.cap_hit
                    .store(MAX_PAGES, std::sync::atomic::Ordering::Relaxed);
                break;
            }
            page += 1;
        }
        self.pages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|n, _| *n <= pages.len());
        if !changed {
            return Ok(Listing::NotModified);
        }
        if hollow {
            // A page answered 304 whose items were not kept (a restart): read everything.
            let again = json!({"p": [], "s": since}).to_string();
            return self.list(Some(&again));
        }
        let mut items: Vec<Item> = pages.iter().flat_map(|p| p.1.iter().cloned()).collect();
        // Closures since the last listing; the first listing reads one page of them.
        let mut cpage = 1usize;
        loop {
            let mut url = format!(
                "/issues?state=closed&per_page=100&sort=updated&direction=desc&page={cpage}"
            );
            if let Some(s) = &since {
                url.push_str(&format!("&since={s}"));
            }
            let resp = self.send(Request::get(&self.url(&url)))?;
            let v: Value = serde_json::from_str(&resp.body).map_err(|e| {
                ApiError::new(
                    ErrorKind::Unavailable,
                    format!("the answer is not JSON: {e}"),
                )
            })?;
            items.extend(v.as_array().into_iter().flatten().map(item_of));
            if since.is_none() || !has_next(resp.header("link")) || cpage >= MAX_PAGES {
                break;
            }
            cpage += 1;
        }
        let mut seen = std::collections::BTreeSet::new();
        items.retain(|i| seen.insert(i.number));
        // A little before the start, so an issue closed during the read is not missed.
        let etag = ListEtag {
            p: pages
                .iter()
                .map(|p| p.0.clone().unwrap_or_default())
                .collect(),
            s: iso_of(started.saturating_sub(60)),
        };
        Ok(Listing::Items {
            items,
            etag: Some(etag.encode()),
        })
    }

    fn page_cap_hit(&self) -> Option<usize> {
        match self.cap_hit.load(std::sync::atomic::Ordering::Relaxed) {
            0 => None,
            n => Some(n),
        }
    }

    fn mirror(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.send(Request::post(
            &self.url(&format!("/issues/{}/comments", item.number)),
            &Self::body(json!({"body": note})),
        ))
        .map(|_| ())
    }

    fn close(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.mirror(item, note)?;
        self.send(
            Request::post(
                &self.url(&format!("/issues/{}", item.number)),
                &Self::body(json!({"state": "closed", "state_reason": "completed"})),
            )
            .method("PATCH"),
        )
        .map(|_| ())
    }

    fn set_priority(&self, number: u64, priority: &str) -> Result<(), ApiError> {
        for other in ["urgent", "high", "low"]
            .into_iter()
            .filter(|p| *p != priority)
        {
            match self.send(
                Request::get(&self.url(&format!("/issues/{number}/labels/priority:{other}")))
                    .method("DELETE"),
            ) {
                Ok(_) => {}
                // The issue did not carry that label.
                Err(e) if e.kind == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        if priority != "normal" {
            self.send(Request::post(
                &self.url(&format!("/issues/{number}/labels")),
                &Self::body(json!({"labels": [format!("priority:{priority}")]})),
            ))?;
        }
        Ok(())
    }

    fn comments(&self, number: u64, since_ms: u64) -> Result<Vec<Comment>, ApiError> {
        let since = iso_of(since_ms / 1000);
        let v = self.json(Request::get(&self.url(&format!(
            "/issues/{number}/comments?per_page=100&since={since}"
        ))))?;
        Ok(v.as_array()
            .ok_or_else(|| {
                ApiError::new(ErrorKind::Unavailable, "a list of comments was expected")
            })?
            .iter()
            .map(|c| Comment {
                id: c["id"].as_u64().map(|n| n.to_string()).unwrap_or_default(),
                author: c["user"]["login"].as_str().unwrap_or_default().to_string(),
                body: c["body"].as_str().unwrap_or_default().to_string(),
                at_ms: iso_ms(c["created_at"].as_str().unwrap_or_default()),
            })
            .filter(|c| !c.id.is_empty())
            .collect())
    }

    fn add_label(&self, number: u64, label: &str) -> Result<(), ApiError> {
        self.send(Request::post(
            &self.url(&format!("/issues/{number}/labels")),
            &Self::body(json!({"labels": [label]})),
        ))
        .map(|_| ())
    }
}

fn item_of(v: &Value) -> Item {
    let labels: Vec<String> = v["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l["name"].as_str().map(String::from))
        .collect();
    let priority = ["urgent", "high", "low"]
        .into_iter()
        .find(|p| labels.iter().any(|l| l == &format!("priority:{p}")))
        .unwrap_or("normal")
        .to_string();
    Item {
        id: v["node_id"].as_str().unwrap_or_default().to_string(),
        number: v["number"].as_u64().unwrap_or(0),
        title: v["title"].as_str().unwrap_or_default().to_string(),
        body: v["body"].as_str().unwrap_or_default().to_string(),
        priority,
        labels,
        author: v["user"]["login"].as_str().unwrap_or_default().to_string(),
        open: v["state"] == "open",
        is_pr: v.get("pull_request").is_some(),
        created_ms: iso_ms(v["created_at"].as_str().unwrap_or_default()),
        updated_ms: iso_ms(v["updated_at"].as_str().unwrap_or_default()),
        url: v["html_url"].as_str().unwrap_or_default().to_string(),
    }
}

// ---- the base branch's own runs ----------------------------------------------------------

/// One workflow run on a branch, as the base-branch CI watch needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionsRun {
    pub id: u64,
    /// The workflow's name.
    pub workflow: String,
    pub sha: String,
    pub url: String,
    pub created_ms: u64,
    /// `None`: not finished.
    pub conclusion: Option<String>,
    /// `push`, `workflow_dispatch`, ...
    pub event: String,
}

/// A run a lookup found (task 2510).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoundRun {
    pub id: u64,
    /// The workflow's name.
    pub workflow: String,
    /// The workflow's file path (`.github/workflows/ci.yml`).
    pub path: String,
    pub sha: String,
    pub branch: String,
    pub url: String,
    pub status: String,
    pub conclusion: Option<String>,
    /// 1 for the first attempt; a rerun makes it 2. 0: not known.
    pub attempt: u32,
}

/// One run of a named workflow, finished or not, as a scheduled CI run needs it (s175).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowRun {
    pub id: u64,
    /// The workflow's name.
    pub workflow: String,
    pub sha: String,
    pub url: String,
    pub created_ms: u64,
    /// `queued`, `in_progress`, `completed`, ...
    pub status: String,
    pub conclusion: Option<String>,
    /// `workflow_dispatch`, `push`, ...
    pub event: String,
    /// The run-name the dispatch gave it.
    pub title: String,
    /// 1 for the first attempt; a rerun makes it 2.
    pub attempt: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionsJob {
    pub id: u64,
    pub name: String,
    pub conclusion: Option<String>,
    /// queued, in_progress or completed (and the other spellings of "not yet").
    pub status: String,
}

/// The releases of a repository and the ETag of the first page.
pub type ReleasesRead = (Vec<Value>, Option<String>);

/// `2026-11-11T12:30:00Z` as milliseconds since the epoch; `0` if it is not that shape.
pub fn iso_ms(s: &str) -> u64 {
    let b = s.as_bytes();
    let num = |a: usize, z: usize| -> Option<i64> { s.get(a..z)?.parse().ok() };
    if b.len() < 19 {
        return 0;
    }
    let (Some(y), Some(m), Some(d), Some(h), Some(mi), Some(se)) = (
        num(0, 4),
        num(5, 7),
        num(8, 10),
        num(11, 13),
        num(14, 16),
        num(17, 19),
    ) else {
        return 0;
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(((days * 24 + h) * 60 + mi) * 60 + se).map_or(0, |t| t * 1000)
}

impl GitHub {
    /// The finished workflow runs on `branch`, newest first.
    pub fn base_runs(&self, branch: &str) -> Result<Vec<ActionsRun>, ApiError> {
        self.branch_runs(branch, "&status=completed")
    }

    /// The branch's runs that have not finished (queued, waiting or in progress), of its
    /// newest 100.
    pub fn base_unfinished_runs(&self, branch: &str) -> Result<Vec<ActionsRun>, ApiError> {
        let mut runs = self.branch_runs(branch, "")?;
        runs.retain(|r| r.conclusion.is_none());
        Ok(runs)
    }

    fn branch_run_list(&self, branch: &str, filter: &str) -> Result<Vec<Value>, ApiError> {
        let b = branch
            .replace('%', "%25")
            .replace('/', "%2F")
            .replace(' ', "%20")
            .replace('&', "%26")
            .replace('#', "%23")
            .replace('+', "%2B");
        let mut v = self.json(Request::get(&self.url(&format!(
            "/actions/runs?branch={b}{filter}&exclude_pull_requests=true&per_page=100"
        ))))?;
        v["workflow_runs"]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| ApiError::new(ErrorKind::Unavailable, "a list of runs was expected"))
    }

    fn branch_runs(&self, branch: &str, filter: &str) -> Result<Vec<ActionsRun>, ApiError> {
        Ok(self
            .branch_run_list(branch, filter)?
            .iter()
            .filter_map(|r| {
                Some(ActionsRun {
                    id: r["id"].as_u64()?,
                    workflow: self.workflow_name(r),
                    sha: r["head_sha"].as_str().unwrap_or_default().to_string(),
                    url: r["html_url"].as_str().unwrap_or_default().to_string(),
                    created_ms: iso_ms(r["created_at"].as_str().unwrap_or_default()),
                    conclusion: r["conclusion"].as_str().map(String::from),
                    event: r["event"].as_str().unwrap_or_default().to_string(),
                })
            })
            .collect())
    }

    /// Start a workflow (`gherkin.yml`) on `git_ref` with the given inputs. GitHub answers 204
    /// with no run id: find the run with [`GitHub::workflow_file_runs`].
    pub fn dispatch_workflow(
        &self,
        file: &str,
        git_ref: &str,
        inputs: &[(String, String)],
    ) -> Result<(), ApiError> {
        let inputs: serde_json::Map<String, Value> =
            inputs.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let mut body = json!({"ref": git_ref});
        if !inputs.is_empty() {
            body["inputs"] = Value::Object(inputs);
        }
        self.send(Request::post(
            &self.url(&format!("/actions/workflows/{file}/dispatches")),
            &Self::body(body),
        ))
        .map(|_| ())
    }

    /// The runs of one workflow file on `branch`, finished or not, newest first.
    pub fn workflow_file_runs(
        &self,
        file: &str,
        branch: &str,
    ) -> Result<Vec<WorkflowRun>, ApiError> {
        let b = branch
            .replace('%', "%25")
            .replace('/', "%2F")
            .replace(' ', "%20");
        let v = self.json(Request::get(&self.url(&format!(
            "/actions/workflows/{file}/runs?branch={b}&exclude_pull_requests=true&per_page=100"
        ))))?;
        let mut runs: Vec<WorkflowRun> = v["workflow_runs"]
            .as_array()
            .ok_or_else(|| ApiError::new(ErrorKind::Unavailable, "a list of runs was expected"))?
            .iter()
            .filter_map(|r| {
                Some(WorkflowRun {
                    id: r["id"].as_u64()?,
                    workflow: self.workflow_name(r),
                    sha: r["head_sha"].as_str().unwrap_or_default().to_string(),
                    url: r["html_url"].as_str().unwrap_or_default().to_string(),
                    created_ms: iso_ms(r["created_at"].as_str().unwrap_or_default()),
                    status: r["status"].as_str().unwrap_or_default().to_string(),
                    conclusion: r["conclusion"].as_str().map(String::from),
                    event: r["event"].as_str().unwrap_or_default().to_string(),
                    title: r["display_title"].as_str().unwrap_or_default().to_string(),
                    attempt: r["run_attempt"].as_u64().unwrap_or(1) as u32,
                })
            })
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.id));
        Ok(runs)
    }

    /// Rerun the failed jobs of a finished run (a new attempt of the same run).
    pub fn rerun_failed(&self, run: u64) -> Result<(), ApiError> {
        self.send(Request::post(
            &self.url(&format!("/actions/runs/{run}/rerun-failed-jobs")),
            "{}",
        ))
        .map(|_| ())
    }

    /// Rerun one job of a finished run, and the jobs that depend on it (a new attempt of the run).
    pub fn rerun_job(&self, job: u64) -> Result<(), ApiError> {
        self.send(Request::post(
            &self.url(&format!("/actions/jobs/{job}/rerun")),
            "{}",
        ))
        .map(|_| ())
    }

    /// The jobs of one run (the latest attempt).
    pub fn run_jobs(&self, run: u64) -> Result<Vec<ActionsJob>, ApiError> {
        let v = self.json(Request::get(&self.url(&format!(
            "/actions/runs/{run}/jobs?filter=latest&per_page=100"
        ))))?;
        Ok(v["jobs"]
            .as_array()
            .ok_or_else(|| ApiError::new(ErrorKind::Unavailable, "a list of jobs was expected"))?
            .iter()
            .filter_map(|j| {
                Some(ActionsJob {
                    id: j["id"].as_u64()?,
                    name: j["name"].as_str().unwrap_or_default().to_string(),
                    conclusion: j["conclusion"].as_str().map(String::from),
                    status: j["status"].as_str().unwrap_or_default().to_string(),
                })
            })
            .collect())
    }

    /// The messages of a job's check-run annotations, one per line. A job that hit its time
    /// limit carries "The job has exceeded the maximum execution time of 1h0m0s". Best
    /// effort: `None` if they cannot be read.
    pub fn job_annotations(&self, job: u64) -> Option<String> {
        let all = self.job_annotation_levels(job)?;
        let text: Vec<&str> = all.iter().map(|(_, m)| m.as_str()).collect();
        Some(text.join("\n"))
    }

    /// [`Self::job_annotations`] one by one, each as `(level, message)`; the level is
    /// `notice`, `warning` or `failure`.
    pub fn job_annotation_levels(&self, job: u64) -> Option<Vec<(String, String)>> {
        let v = self
            .json(Request::get(
                &self.url(&format!("/check-runs/{job}/annotations?per_page=50")),
            ))
            .ok()?;
        Some(
            v.as_array()?
                .iter()
                .filter_map(|a| {
                    let level = a["annotation_level"].as_str().unwrap_or_default();
                    Some((level.to_string(), a["message"].as_str()?.to_string()))
                })
                .collect(),
        )
    }

    /// A finished job's whole log, at most `max` bytes, as text (for counting its tests: no
    /// verdict comes of it). `None`: it cannot be read or is larger than `max`.
    pub fn job_log_text(&self, job: u64, max: u64) -> Option<String> {
        let dest =
            std::env::temp_dir().join(format!("mason-joblog-{}-{job}.tmp", std::process::id()));
        let ok = self.job_log_capped(job, &dest, max).ok()?;
        let text = ok.then(|| std::fs::read(&dest).ok()).flatten();
        let _ = std::fs::remove_file(&dest);
        text.map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// The last `lines` lines of a job's log. GitHub answers with a redirect to a signed
    /// address, which is read without the token. Best effort: `None` if it cannot be read.
    pub fn job_log_tail(&self, job: u64, lines: usize) -> Option<String> {
        let body = end_of_log(self.job_log(job)?);
        let tail = tail_lines(&body, lines);
        (!tail.trim().is_empty()).then_some(tail)
    }
}

// ---- Actions -------------------------------------------------------------------------------

impl GitHub {
    fn commit_run(&self, r: &Value) -> CommitRun {
        CommitRun {
            workflow: self.workflow_name(r),
            path: r["path"].as_str().unwrap_or_default().to_string(),
            event: r["event"].as_str().unwrap_or_default().to_string(),
            status: r["status"].as_str().unwrap_or_default().to_string(),
            conclusion: r["conclusion"].as_str().map(String::from),
            url: r["html_url"].as_str().unwrap_or_default().to_string(),
            id: r["id"].as_u64().map(|n| n.to_string()).unwrap_or_default(),
            attempt: r["run_attempt"].as_u64().unwrap_or(0) as u32,
        }
    }
}

impl BuildSystemAdapter for GitHub {
    fn name(&self) -> &'static str {
        "github-actions"
    }

    fn capabilities(&self) -> BuildCaps {
        BuildCaps {
            arbitrary_ref: true,
            per_job_results: true,
        }
    }

    fn runs_of_branch(&self, branch: &str) -> Result<Option<Vec<(String, CommitRun)>>, ApiError> {
        let runs = self.branch_run_list(branch, "")?;
        Ok(Some(
            runs.iter()
                .map(|r| {
                    let sha = r["head_sha"].as_str().unwrap_or_default().to_string();
                    (sha, self.commit_run(r))
                })
                .collect(),
        ))
    }

    fn commit_runs(&self, sha: &str) -> Result<Vec<CommitRun>, ApiError> {
        let runs = self.paged(
            &format!("/actions/runs?head_sha={sha}&per_page=100"),
            "workflow_runs",
        )?;
        Ok(runs.iter().map(|r| self.commit_run(r)).collect())
    }

    fn red_jobs(&self, run: &str, workflow: &str) -> Result<Vec<JobFailure>, ApiError> {
        let v = self.json(Request::get(&self.url(&format!(
            "/actions/runs/{run}/jobs?filter=latest&per_page=100"
        ))))?;
        let jobs = v["jobs"]
            .as_array()
            .ok_or_else(|| ApiError::new(ErrorKind::Unavailable, "a list of jobs was expected"))?;
        Ok(jobs
            .iter()
            .filter_map(|j| {
                let c = j["conclusion"].as_str()?;
                if matches!(c, "success" | "neutral" | "skipped") {
                    return None;
                }
                let steps_run = j["steps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|st| matches!(st["conclusion"].as_str(), Some("success" | "failure")));
                Some(self.judge_job(
                    workflow,
                    j["name"].as_str().unwrap_or_default(),
                    c,
                    steps_run,
                    j["id"].as_u64(),
                    j["html_url"].as_str(),
                ))
            })
            .collect())
    }

    fn red_attempts(&self, run: &str, git_ref: &str, floor: u64) -> Result<Vec<RedRun>, ApiError> {
        let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
        let all = self.paged(
            &format!("/actions/runs?head_sha={run}&per_page=100"),
            "workflow_runs",
        )?;
        Ok(self
            .owned(run, all)
            .iter()
            .filter(|r| {
                r["head_branch"].as_str() == Some(branch)
                    && self.counts(branch, r, floor)
                    && r["status"] == "completed"
                    && !matches!(
                        r["conclusion"].as_str(),
                        Some("success" | "neutral" | "skipped")
                    )
            })
            .filter_map(|r| {
                Some(RedRun {
                    id: r["id"].as_u64()?.to_string(),
                    attempt: r["run_attempt"].as_u64().unwrap_or(1) as u32,
                })
            })
            .collect())
    }

    fn rerun_failed_jobs(&self, run: &str) -> Result<(), ApiError> {
        let n: u64 = run
            .parse()
            .map_err(|_| ApiError::new(ErrorKind::Invalid, format!("{run:?} is not a run id")))?;
        self.rerun_failed(n)
    }

    /// A push to `mason/ci/**` starts the workflow by itself; with a workflow
    /// configured it is also dispatched on the ref. Either way the run is
    /// found by its commit, so the id is the commit.
    ///
    /// A run of that workflow already on exactly this branch for exactly this commit (still
    /// going, or finished with a verdict) is adopted: nothing is dispatched and nothing is
    /// cancelled, so a daemon that restarts mid-landing goes on waiting for the run it had
    /// instead of starting a 30-minute CI over. Unfinished runs on the branch for another
    /// commit are stale and are cancelled first, as before.
    fn trigger(&self, git_ref: &str, sha: &str) -> Result<String, ApiError> {
        if let Some(w) = &self.workflow {
            let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
            if branch.starts_with("mason/ci/") && !sha.is_empty() {
                let v = self.json(Request::get(
                    &self.url(&format!("/actions/runs?branch={branch}&per_page=100")),
                ))?;
                let mut adopt = false;
                for r in v["workflow_runs"].as_array().into_iter().flatten() {
                    if r["head_branch"].as_str() != Some(branch) || !is_workflow(r, w) {
                        continue;
                    }
                    if r["head_sha"].as_str() == Some(sha) {
                        // A run cancelled earlier is no verdict to wait on.
                        let own = r["status"] != "completed"
                            || !matches!(
                                r["conclusion"].as_str(),
                                Some("cancelled" | "stale" | "startup_failure")
                            );
                        if own {
                            if let Some(id) = r["id"].as_u64() {
                                self.adopted
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .insert((branch.to_string(), id));
                            }
                        }
                        adopt |= own;
                    } else if r["status"] != "completed" && may_cancel(r) {
                        if let Some(id) = r["id"].as_u64() {
                            // Best effort: a stale run that stays costs minutes, not a verdict.
                            let _ = self.cancel_own_run(&ActionRun {
                                id,
                                branch: branch.to_string(),
                                ..Default::default()
                            });
                        }
                    }
                }
                if adopt {
                    return Ok(sha.to_string());
                }
            }
            self.send(Request::post(
                &self.url(&format!("/actions/workflows/{w}/dispatches")),
                &Self::body(json!({"ref": git_ref})),
            ))?;
        }
        Ok(sha.to_string())
    }

    fn status(&self, run: &str) -> Result<CiState, ApiError> {
        self.status_read(run, false, None).map(|(s, _)| s)
    }

    /// The runs are found by their commit (`run`), or by the branch when there is none, and
    /// only the unfinished ones on exactly that branch are cancelled: another `mason/ci/**`
    /// ref can test the same commit. On a `mason/ci/**` ref the rules of `may_cancel` hold;
    /// on a `mason/pr/**` ref, a branch MASON pushed for its own pull request, that
    /// pull request's checks are cancelled too. Any other ref is left alone.
    fn cancel(&self, run: &str, git_ref: &str) -> Result<usize, ApiError> {
        let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
        let pr = branch.starts_with("mason/pr/");
        if !(pr || branch.starts_with("mason/ci/")) {
            return Ok(0);
        }
        let by = if run.is_empty() {
            format!("branch={branch}")
        } else {
            format!("head_sha={run}")
        };
        let v = self.json(Request::get(
            &self.url(&format!("/actions/runs?{by}&per_page=100")),
        ))?;
        let mut cancelled = 0;
        let mut failed = None;
        for r in v["workflow_runs"].as_array().into_iter().flatten() {
            if r["head_branch"].as_str() != Some(branch)
                || r["status"] == "completed"
                || !(pr || may_cancel(r))
            {
                continue;
            }
            let Some(id) = r["id"].as_u64() else { continue };
            let done = if pr {
                self.cancel_run(id)
            } else {
                self.cancel_own_run(&ActionRun {
                    id,
                    branch: branch.to_string(),
                    ..Default::default()
                })
            };
            // One that cannot be cancelled does not keep the others running.
            match done {
                Ok(()) => cancelled += 1,
                Err(e) => failed = Some((id, e)),
            }
        }
        match failed {
            None => Ok(cancelled),
            Some((id, e)) => Err(ApiError::new(
                e.kind,
                format!(
                    "{cancelled} run(s) cancelled; run {id} could not be: {}",
                    e.detail
                ),
            )),
        }
    }

    fn disown(&self, run: &str, git_ref: &str) {
        let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
        self.disowned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((run.to_string(), branch.to_string()));
        // What was read before still lists them.
        *self.last_read.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn runs_floor(&self, git_ref: &str) -> Result<u64, ApiError> {
        let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
        let v = self.json(Request::get(
            &self.url(&format!("/actions/runs?branch={branch}&per_page=100")),
        ))?;
        Ok(v["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["head_branch"].as_str() == Some(branch))
            .filter_map(|r| r["id"].as_u64())
            .max()
            .unwrap_or(0))
    }

    /// Only the runs on exactly `git_ref` with an id above `floor`; the verdict is made of
    /// them as `status` makes it of all the commit's runs.
    fn status_own(&self, run: &str, git_ref: &str, floor: u64) -> Result<CiState, ApiError> {
        let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
        let v = self.json(Request::get(
            &self.url(&format!("/actions/runs?head_sha={run}&per_page=100")),
        ))?;
        let runs: Vec<Value> = v["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["head_branch"].as_str() == Some(branch) && self.counts(branch, r, floor))
            .cloned()
            .collect();
        if runs.is_empty() {
            return Ok(CiState::Pending); // not started yet
        }
        if runs.iter().any(|r| r["status"] != "completed") {
            let mut read = std::collections::HashMap::new();
            return self.pending_or_red_early(&runs, &mut read);
        }
        self.finished(&runs)
    }

    /// The verdict a landing waits on (see the trait): the runs of the commit on exactly
    /// `git_ref` with an id above `floor`, every page, and the commit's statuses.
    fn verdict(
        &self,
        run: &str,
        git_ref: &str,
        floor: u64,
        rule: &CiRule,
    ) -> Result<CiVerdict, ApiError> {
        self.verdict_held(run, git_ref, floor, rule).map(|v| v.0)
    }

    /// The verdict, and when it is Pending although every run of the commit on the ref is
    /// over, why (#2611). Reporting only: the verdict is the one `verdict` gives.
    fn verdict_held(
        &self,
        run: &str,
        git_ref: &str,
        floor: u64,
        rule: &CiRule,
    ) -> Result<(CiVerdict, Option<CiHeld>), ApiError> {
        let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
        let all = self.paged(
            &format!("/actions/runs?head_sha={run}&per_page=100"),
            "workflow_runs",
        )?;
        let on_ref: Vec<Value> = self
            .owned(run, all)
            .into_iter()
            .filter(|r| r["head_branch"].as_str() == Some(branch))
            .collect();
        let runs: Vec<Value> = on_ref
            .iter()
            .filter(|r| self.counts(branch, r, floor))
            .cloned()
            .collect();
        let status = self.commit_status(run)?;
        let failed = status.failed();
        if !failed.is_empty() {
            return Ok((
                CiVerdict::State(CiState::Red {
                    summary: format!("commit status {} failed", failed.join(", ")),
                    failed,
                    jobs: vec![],
                }),
                None,
            ));
        }
        let pending = CiVerdict::State(CiState::Pending);
        if runs.is_empty() {
            // Runs that are all over but none above the floor: the wait is on a run that
            // may never come.
            let held = (!on_ref.is_empty() && on_ref.iter().all(|r| r["status"] == "completed"))
                .then(|| {
                    let newest = on_ref
                        .iter()
                        .max_by_key(|r| r["id"].as_u64().unwrap_or(0))
                        .unwrap_or(&on_ref[0]);
                    held_of(
                        newest,
                        format!(
                            "no run of the commit on the ref is above the floor (run id {floor}), so none counts"
                        ),
                    )
                });
            return Ok((pending, held)); // not started yet
        }
        if runs.iter().any(|r| r["status"] != "completed") {
            let mut read = std::collections::HashMap::new();
            return self
                .pending_or_red_early(&runs, &mut read)
                .map(|s| (CiVerdict::State(s), None));
        }
        let state = self.finished(&runs)?;
        if state != CiState::Green {
            return Ok((CiVerdict::State(state), None));
        }
        let (v, why) = self.rule_met(&runs, &status, rule)?;
        let held = match (&v, why) {
            (CiVerdict::State(CiState::Pending), Some(why)) => {
                let newest = runs
                    .iter()
                    .max_by_key(|r| r["id"].as_u64().unwrap_or(0))
                    .unwrap_or(&runs[0]);
                Some(held_of(newest, why))
            }
            _ => None,
        };
        Ok((v, held))
    }

    /// While a run is unfinished the jobs of every run of the commit are read (one request
    /// each, no logs) and told apart by state, one entry per workflow run. A failed read of
    /// the jobs only leaves the detail out; the verdict never depends on it.
    fn status_detail(&self, run: &str) -> Result<(CiState, Vec<CiRunJobs>), ApiError> {
        self.status_read(run, true, None)
    }

    fn status_detail_on(
        &self,
        run: &str,
        git_ref: &str,
        floor: u64,
    ) -> Result<(CiState, Vec<CiRunJobs>), ApiError> {
        self.status_read(run, true, own_branch(git_ref).map(|b| (b, floor)))
    }

    /// Every job of the runs `verdict` judges that did not pass. A `skipped` job passes only in
    /// a run where no job failed or was cancelled: the list of jobs does not say whether it was
    /// its own condition or a job it needs that skipped it. A run that did not finish may hold
    /// jobs that were never listed, so it is named itself.
    fn unproven_jobs(
        &self,
        run: &str,
        git_ref: &str,
        floor: u64,
        rule: &CiRule,
    ) -> Result<Vec<String>, ApiError> {
        let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
        let all = self.paged(
            &format!("/actions/runs?head_sha={run}&per_page=100"),
            "workflow_runs",
        )?;
        let runs: Vec<Value> = self
            .owned(run, all)
            .into_iter()
            .filter(|r| r["head_branch"].as_str() == Some(branch) && self.counts(branch, r, floor))
            .collect();
        if runs.is_empty() {
            return Err(ApiError::new(
                ErrorKind::Unavailable,
                "no run of the commit is listed",
            ));
        }
        let mut out = std::collections::BTreeSet::new();
        // `(workflow name, workflow file, job name, conclusion)`
        let mut jobs: Vec<(String, String, String, String)> = vec![];
        for r in &runs {
            let id = r["id"]
                .as_u64()
                .ok_or_else(|| ApiError::new(ErrorKind::Unavailable, "a run without an id"))?;
            let wf = self.workflow_name(r);
            let file = r["path"]
                .as_str()
                .map(|p| p.split('@').next().unwrap_or(p).to_string())
                .unwrap_or_default();
            let read = self.paged(
                &format!("/actions/runs/{id}/jobs?filter=latest&per_page=100"),
                "jobs",
            )?;
            let ran_to_end = r["status"] == "completed"
                && matches!(
                    r["conclusion"].as_str(),
                    Some("success" | "neutral" | "skipped" | "failure")
                );
            let all_well = ran_to_end
                && read.iter().all(|j| {
                    matches!(
                        j["conclusion"].as_str(),
                        Some("success" | "neutral" | "skipped")
                    )
                });
            if !ran_to_end || (read.is_empty() && r["conclusion"] == "failure") {
                out.insert(format!("{wf} (the run did not finish)"));
            }
            for j in &read {
                let name = j["name"].as_str().unwrap_or("?").to_string();
                let conclusion = j["conclusion"].as_str().unwrap_or_default().to_string();
                let passed = match conclusion.as_str() {
                    "success" | "neutral" => true,
                    "skipped" => all_well,
                    _ => false,
                };
                if !passed {
                    out.insert(name.clone());
                }
                jobs.push((wf.clone(), file.clone(), name, conclusion));
            }
        }
        if let Some(w) = rule.workflow.as_deref() {
            if !runs.iter().any(|r| is_workflow(r, w)) {
                out.insert(format!("{w} (no run)"));
            }
        }
        let status = self.commit_status(run)?;
        for want in &rule.required {
            let hit: Vec<_> = jobs
                .iter()
                .filter(|j| names_job(want, &j.0, &j.1, &j.2))
                .collect();
            if hit.iter().any(|j| j.3 == "success") || status.succeeded(want) {
                continue;
            }
            if hit.is_empty() {
                out.insert(want.clone());
            } else {
                out.extend(hit.iter().map(|j| j.2.clone()));
            }
        }
        out.extend(status.failed());
        Ok(out.into_iter().collect())
    }

    /// The named jobs of the runs of this commit on this branch (decision 1329). Red as soon
    /// as one has failed, green when all of them have passed or the runs are over, else
    /// pending. Names are compared whole, as the failed-job names of a landing CI are.
    fn job_verdict(
        &self,
        run: &str,
        git_ref: &str,
        jobs: &[String],
    ) -> Result<JobVerdict, ApiError> {
        let all = self.paged(
            &format!("/actions/runs?head_sha={run}&per_page=100"),
            "workflow_runs",
        )?;
        let runs: Vec<Value> = all
            .into_iter()
            .filter(|r| git_ref.is_empty() || r["head_branch"].as_str() == Some(git_ref))
            .collect();
        if runs.is_empty() {
            return Ok(JobVerdict::Pending);
        }
        let mut failed: Vec<String> = vec![];
        let mut passed: std::collections::BTreeSet<String> = Default::default();
        for r in &runs {
            let Some(id) = r["id"].as_u64() else { continue };
            let read = json!({"jobs": self.paged(
                &format!("/actions/runs/{id}/jobs?filter=latest&per_page=100"),
                "jobs",
            )?});
            for j in read["jobs"].as_array().into_iter().flatten() {
                let name = j["name"].as_str().unwrap_or("?");
                if !jobs.iter().any(|n| n == name) {
                    continue;
                }
                match j["conclusion"].as_str() {
                    None => {}
                    Some("success" | "neutral" | "skipped") => {
                        passed.insert(name.to_string());
                    }
                    Some(_) if !failed.iter().any(|f| f == name) => {
                        failed.push(name.to_string());
                    }
                    Some(_) => {}
                }
            }
        }
        if !failed.is_empty() {
            return Ok(JobVerdict::Red(failed));
        }
        let over = runs.iter().all(|r| r["status"] == "completed");
        Ok(if over || jobs.iter().all(|n| passed.contains(n)) {
            JobVerdict::Green
        } else {
            JobVerdict::Pending
        })
    }

    /// The named jobs of the runs of this commit on this branch, strictly (see the trait): green
    /// when every one of them passed, red as soon as one failed for a reason of the change, and
    /// "not verified" when the runs are over, or every job still to answer has already failed
    /// as infrastructure, and some job gave no pass (cancelled, timed out, failed to start,
    /// skipped, or never listed). Jobs that are not named do not count, and nothing is cancelled.
    fn focus_verdict(
        &self,
        run: &str,
        git_ref: &str,
        jobs: &[String],
    ) -> Result<FocusVerdict, ApiError> {
        let all = self.paged(
            &format!("/actions/runs?head_sha={run}&per_page=100"),
            "workflow_runs",
        )?;
        let runs: Vec<Value> = self
            .owned(run, all)
            .into_iter()
            .filter(|r| git_ref.is_empty() || r["head_branch"].as_str() == Some(git_ref))
            .collect();
        if runs.is_empty() {
            return Ok(FocusVerdict::Pending(vec![]));
        }
        let mut passed: std::collections::BTreeSet<String> = Default::default();
        let mut real: Vec<JobFailure> = vec![];
        let mut gave_none: Vec<JobFailure> = vec![];
        let mut detail = vec![];
        for r in &runs {
            let Some(id) = r["id"].as_u64() else { continue };
            let read = json!({"jobs": self.paged(
                &format!("/actions/runs/{id}/jobs?filter=latest&per_page=100"),
                "jobs",
            )?});
            let wf = r["name"].as_str().unwrap_or("?");
            let mut counts = CiJobCounts::default();
            for j in read["jobs"].as_array().into_iter().flatten() {
                let name = j["name"].as_str().unwrap_or("?");
                counts.add(
                    name,
                    j["status"].as_str().unwrap_or_default(),
                    j["conclusion"].as_str(),
                );
                if !jobs.iter().any(|n| n == name) {
                    continue;
                }
                match j["conclusion"].as_str() {
                    None => {}
                    Some("success" | "neutral") => {
                        passed.insert(name.to_string());
                    }
                    // Skipped (a job it needs failed, or its condition did not hold): no pass.
                    Some("skipped") => gave_none.push(JobFailure {
                        workflow: wf.into(),
                        job: name.into(),
                        infra: Some("skipped".into()),
                        log: None,
                        url: None,
                        ..Default::default()
                    }),
                    Some(c) => {
                        let steps_run = j["steps"].as_array().into_iter().flatten().any(|st| {
                            matches!(st["conclusion"].as_str(), Some("success" | "failure"))
                        });
                        let jf = self.judge_job(
                            wf,
                            name,
                            c,
                            steps_run,
                            j["id"].as_u64(),
                            j["html_url"].as_str(),
                        );
                        if jf.infra.is_some() || jf.by_mason {
                            gave_none.push(jf);
                        } else {
                            real.push(jf);
                        }
                    }
                }
            }
            detail.push(CiRunJobs {
                workflow: self.workflow_name(r),
                jobs: counts,
            });
        }
        if !real.is_empty() {
            return Ok(FocusVerdict::Red(real));
        }
        // A job that ended without a pass is final; one never listed may still be queued.
        let over = runs.iter().all(|r| r["status"] == "completed");
        let missing: Vec<&String> = jobs
            .iter()
            .filter(|n| !passed.contains(*n) && !gave_none.iter().any(|g| &g.job == *n))
            .collect();
        if missing.is_empty() && gave_none.is_empty() {
            return Ok(FocusVerdict::Green);
        }
        if over || missing.is_empty() {
            for m in missing {
                gave_none.push(JobFailure {
                    workflow: String::new(),
                    job: m.clone(),
                    infra: Some("never ran".into()),
                    log: None,
                    url: None,
                    ..Default::default()
                });
            }
            return Ok(FocusVerdict::NotVerified(gave_none));
        }
        Ok(FocusVerdict::Pending(detail))
    }

    /// The jobs by state for each run of the commit. Asked right after an unfinished
    /// `status_detail` of the same commit (the landing does, every poll), it uses what that
    /// read: the list of runs and the jobs of each unfinished one, so a poll costs one set of
    /// requests, not two.
    fn progress(&self, run: &str) -> Result<CiProgress, ApiError> {
        self.progress_read(run, None)
    }

    fn progress_on(&self, run: &str, git_ref: &str, floor: u64) -> Result<CiProgress, ApiError> {
        self.progress_read(run, own_branch(git_ref).map(|b| (b, floor)))
    }

    fn doctor(&self, repo: &Path) -> Vec<Problem> {
        let mut out = workflow_problems(repo);
        if self.workflow.is_none() && self.required.is_empty() {
            out.push(Problem(
                "the CI names no `workflow` and no `required` job: a landing is verified by any \
                 workflow that finishes on the commit, even an unrelated one; set \
                 `[ci] workflow` or `[ci] required`"
                    .into(),
            ));
        }
        out
    }
}

/// Does the required check `want` name the job `job` of the workflow `wf` (file `file`)?
fn names_job(want: &str, wf: &str, file: &str, job: &str) -> bool {
    want == job
        || want == format!("{wf}/{job}")
        || (!file.is_empty()
            && (want == format!("{file}/{job}")
                || want == format!("{}/{job}", file.rsplit('/').next().unwrap_or(file))))
}

/// What `verdict_held` says of the run that is over: its conclusion, id and page.
fn held_of(r: &Value, why: String) -> CiHeld {
    CiHeld {
        conclusion: r["conclusion"].as_str().unwrap_or("unknown").to_string(),
        run: r["id"].as_u64().map(|i| i.to_string()).unwrap_or_default(),
        why,
    }
}

impl GitHub {
    /// The commit's runs; with `on`, only those on that ref that count above that floor.
    fn listed(&self, run: &str, on: Option<(&str, u64)>) -> Result<Vec<Value>, ApiError> {
        // A narrowed read asks for the longest page: other refs' runs must not push its own off.
        let per_page = if on.is_some() { 100 } else { 20 };
        let v = self.json(Request::get(
            &self.url(&format!("/actions/runs?head_sha={run}&per_page={per_page}")),
        ))?;
        let runs = v["workflow_runs"].as_array().cloned().unwrap_or_default();
        let mut runs = self.owned(run, runs);
        if let Some((branch, floor)) = on {
            runs.retain(|r| {
                r["head_branch"].as_str() == Some(branch) && self.counts(branch, r, floor)
            });
        }
        Ok(runs)
    }

    /// `progress`, over the runs `listed` gives.
    fn progress_read(&self, run: &str, on: Option<(&str, u64)>) -> Result<CiProgress, ApiError> {
        let fresh = self
            .last_read
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .filter(|c| {
                let same = c.on.as_ref().map(|(b, f)| (b.as_str(), *f)) == on;
                c.sha == run && same && c.at.elapsed() < READ_STANDS
            });
        let (runs, mut known) = match fresh {
            Some(c) => (c.runs, c.jobs),
            None => (self.listed(run, on)?, Default::default()),
        };
        let mut out = CiProgress::default();
        for r in &runs {
            let Some(id) = r["id"].as_u64() else { continue };
            let jobs = match known.remove(&id) {
                Some(j) => j,
                None => self.json(Request::get(&self.url(&format!(
                    "/actions/runs/{id}/jobs?filter=latest&per_page=100"
                ))))?,
            };
            out.workflows.push(count_jobs(
                &self.workflow_name(r),
                r["html_url"].as_str().unwrap_or_default(),
                jobs["jobs"].as_array().map_or(&[][..], Vec::as_slice),
            ));
        }
        Ok(out)
    }

    /// `status_detail`; `finished_jobs` asks for the jobs of runs that are all over too (one
    /// more read per run), which only a display wants.
    fn status_read(
        &self,
        run: &str,
        finished_jobs: bool,
        on: Option<(&str, u64)>,
    ) -> Result<(CiState, Vec<CiRunJobs>), ApiError> {
        let runs = self.listed(run, on)?;
        if runs.is_empty() {
            return Ok((CiState::Pending, vec![])); // not started yet
        }
        if runs.iter().any(|r| r["status"] != "completed") {
            let mut read = std::collections::HashMap::new();
            let state = self.pending_or_red_early(&runs, &mut read)?;
            if state != CiState::Pending {
                return Ok((state, vec![]));
            }
            // A run that is already over is counted too (as finished), not left at 0; its jobs
            // are kept with the rest for `progress`. A failed read leaves it out.
            for r in runs
                .iter()
                .filter(|r| finished_jobs && r["status"] == "completed")
            {
                let Some(id) = r["id"].as_u64() else { continue };
                if let Ok(v) = self.json(Request::get(&self.url(&format!(
                    "/actions/runs/{id}/jobs?filter=latest&per_page=100"
                )))) {
                    read.insert(id, v);
                }
            }
            *self.last_read.lock().unwrap_or_else(|e| e.into_inner()) = Some(ReadRuns {
                sha: run.to_string(),
                on: on.map(|(b, f)| (b.to_string(), f)),
                at: std::time::Instant::now(),
                runs: runs.clone(),
                jobs: read.clone(),
            });
            let mut detail = vec![];
            for r in &runs {
                let Some(id) = r["id"].as_u64() else { continue };
                let mut jobs = CiJobCounts::default();
                for j in read
                    .get(&id)
                    .into_iter()
                    .flat_map(|v| v["jobs"].as_array().into_iter().flatten())
                {
                    jobs.add(
                        j["name"].as_str().unwrap_or("?"),
                        j["status"].as_str().unwrap_or_default(),
                        j["conclusion"].as_str(),
                    );
                }
                detail.push(CiRunJobs {
                    workflow: self.workflow_name(r),
                    jobs,
                });
            }
            return Ok((state, detail));
        }
        // Every run is over: the state, and each run's jobs as finished, so a display is
        // never left on a job that has ended (#2611). A failed read leaves the detail out.
        let state = self.finished(&runs)?;
        if !finished_jobs || matches!(state, CiState::Red { .. }) {
            return Ok((state, vec![]));
        }
        let mut detail = vec![];
        for r in &runs {
            let Some(id) = r["id"].as_u64() else { continue };
            let Ok(listed) = self.paged(
                &format!("/actions/runs/{id}/jobs?filter=latest&per_page=100"),
                "jobs",
            ) else {
                continue;
            };
            let mut jobs = CiJobCounts::default();
            for j in &listed {
                jobs.add(
                    j["name"].as_str().unwrap_or("?"),
                    j["status"].as_str().unwrap_or("completed"),
                    j["conclusion"].as_str(),
                );
            }
            detail.push(CiRunJobs {
                workflow: self.workflow_name(r),
                jobs,
            });
        }
        Ok((state, detail))
    }

    /// Every kept run is over and none failed: is what the rule asks for there?
    fn rule_met(
        &self,
        runs: &[Value],
        status: &CommitStatus,
        rule: &CiRule,
    ) -> Result<(CiVerdict, Option<String>), ApiError> {
        let pending = |why: String| Ok((CiVerdict::State(CiState::Pending), Some(why)));
        let ours: Vec<&Value> = runs
            .iter()
            .filter(|r| rule.workflow.as_deref().is_none_or(|w| is_workflow(r, w)))
            .collect();
        if ours.is_empty() {
            // The configured workflow is not listed (yet): another workflow's end proves nothing.
            return pending(format!(
                "the configured workflow {} is not among the runs that finished",
                rule.workflow.as_deref().unwrap_or("?")
            ));
        }
        if rule.workflow.is_none() && rule.required.is_empty() {
            // Nothing is named: every run that finished must not all have been skipped.
            let any = runs
                .iter()
                .any(|r| matches!(r["conclusion"].as_str(), Some("success" | "neutral")));
            return Ok((
                if any {
                    CiVerdict::State(CiState::Green)
                } else {
                    CiVerdict::NotVerified("every workflow run was skipped: nothing ran".into())
                },
                None,
            ));
        }
        // `(workflow name, workflow file, job name, conclusion, in the configured workflow)`
        let mut jobs: Vec<(String, String, String, String, bool)> = vec![];
        for r in runs {
            let Some(id) = r["id"].as_u64() else { continue };
            let wf = self.workflow_name(r);
            let file = r["path"]
                .as_str()
                .map(|p| p.split('@').next().unwrap_or(p).to_string())
                .unwrap_or_default();
            let mine = ours.iter().any(|o| o["id"] == r["id"]);
            let read = self.paged(
                &format!("/actions/runs/{id}/jobs?filter=latest&per_page=100"),
                "jobs",
            )?;
            for j in read {
                jobs.push((
                    wf.clone(),
                    file.clone(),
                    j["name"].as_str().unwrap_or("?").to_string(),
                    j["conclusion"].as_str().unwrap_or_default().to_string(),
                    mine,
                ));
            }
        }
        for want in &rule.required {
            let hit: Vec<&(String, String, String, String, bool)> = jobs
                .iter()
                .filter(|j| names_job(want, &j.0, &j.1, &j.2))
                .collect();
            if hit.iter().any(|j| j.3 == "success") || status.succeeded(want) {
                continue;
            }
            if !hit.is_empty() && hit.iter().all(|j| j.3 == "skipped") {
                return Ok((
                    CiVerdict::NotVerified(format!(
                        "the required check {want} was skipped: it did not run"
                    )),
                    None,
                ));
            }
            return pending(format!("the required job {want} was not found in the runs"));
        }
        if !jobs.iter().any(|j| j.4 && j.3 == "success") {
            let what = rule.workflow.as_deref().unwrap_or("CI");
            return Ok((
                CiVerdict::NotVerified(format!(
                    "{what} finished but none of its jobs passed (all skipped): nothing was verified"
                )),
                None,
            ));
        }
        Ok((CiVerdict::State(CiState::Green), None))
    }

    /// The verdict of runs that have all finished.
    fn finished(&self, runs: &[Value]) -> Result<CiState, ApiError> {
        let bad: Vec<&Value> = runs
            .iter()
            .filter(|r| {
                !matches!(
                    r["conclusion"].as_str(),
                    Some("success" | "neutral" | "skipped")
                )
            })
            .collect();
        if bad.is_empty() {
            return Ok(CiState::Green);
        }
        let mut failed = vec![];
        let mut judged = vec![];
        for r in &bad {
            if let Some(id) = r["id"].as_u64() {
                let before = failed.len();
                let jobs =
                    self.json(Request::get(&self.url(&format!("/actions/runs/{id}/jobs"))))?;
                for j in jobs["jobs"].as_array().into_iter().flatten() {
                    if !matches!(
                        j["conclusion"].as_str(),
                        Some("success" | "neutral" | "skipped")
                    ) {
                        failed.push(j["name"].as_str().unwrap_or("?").to_string());
                        {
                            let steps_run = j["steps"].as_array().into_iter().flatten().any(|st| {
                                matches!(st["conclusion"].as_str(), Some("success" | "failure"))
                            });
                            judged.push(self.judge_job(
                                r["name"].as_str().unwrap_or("?"),
                                j["name"].as_str().unwrap_or("?"),
                                j["conclusion"].as_str().unwrap_or(""),
                                steps_run,
                                j["id"].as_u64(),
                                j["html_url"].as_str(),
                            ));
                        }
                    }
                }
                // A run that ended without one job to blame (it failed to start, or was
                // cancelled before any job was listed) is named itself, with its conclusion:
                // an empty list of failed jobs would read as a red with nothing failing.
                if failed.len() == before {
                    let name = r["name"].as_str().unwrap_or("?").to_string();
                    failed.push(name.clone());
                    judged.push(self.judge_job(
                        &name,
                        &name,
                        r["conclusion"].as_str().unwrap_or("cancelled"),
                        false,
                        None,
                        r["html_url"].as_str(),
                    ));
                }
            }
        }
        Ok(CiState::Red {
            summary: format!(
                "{} failed",
                bad.iter()
                    .filter_map(|r| r["name"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            failed,
            jobs: judged,
        })
    }
}

/// Count a run's jobs: not started is queued, `in_progress` is running, a finished job is
/// passed when it succeeded (or was neutral or skipped) and failed otherwise.
pub fn count_jobs(workflow: &str, url: &str, jobs: &[Value]) -> CiWorkflowJobs {
    let mut c = CiWorkflowJobs {
        workflow: workflow.into(),
        url: url.into(),
        ..Default::default()
    };
    for j in jobs {
        match (j["status"].as_str(), j["conclusion"].as_str()) {
            (Some("completed"), Some("success" | "neutral" | "skipped")) => c.passed += 1,
            (Some("completed"), _) => c.failed += 1,
            (Some("in_progress"), _) => {
                c.running += 1;
                c.running_names
                    .push(j["name"].as_str().unwrap_or("?").to_string());
            }
            _ => c.queued += 1,
        }
    }
    c
}

const NO_WORKFLOW: &str = "there is no workflow in .github/workflows; direct-ci needs one that runs on `mason/ci/**` or by `workflow_dispatch`";
const NO_TRIGGER: &str = "no workflow runs on `mason/ci/**` or `workflow_dispatch`; add `on: { push: { branches: [\"mason/ci/**\"] } }` (or `workflow_dispatch`) to the workflow that builds and tests";

/// Does any of these workflow files run on `mason/ci/**` or by dispatch? A
/// text scan: no YAML parser is needed to find the trigger. Comments do not count.
fn scan_workflows(texts: &[String]) -> Vec<Problem> {
    if texts.is_empty() {
        return vec![Problem(NO_WORKFLOW.into())];
    }
    let ok = texts.iter().any(|t| {
        t.lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .any(|l| l.contains("mason/ci/**") || l.contains("workflow_dispatch"))
    });
    if ok {
        vec![]
    } else {
        vec![Problem(NO_TRIGGER.into())]
    }
}

/// From the working tree.
pub fn workflow_problems(repo: &Path) -> Vec<Problem> {
    let dir = repo.join(".github/workflows");
    let texts: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            matches!(
                e.path().extension().and_then(|x| x.to_str()),
                Some("yml" | "yaml")
            )
        })
        .map(|e| std::fs::read_to_string(e.path()).unwrap_or_default())
        .collect();
    scan_workflows(&texts)
}

/// From a commit, so the base branch is what is checked, not whatever is checked out.
pub fn workflow_problems_at(repo: &Path, git_ref: &str) -> Vec<Problem> {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
    };
    let names = git(&["ls-tree", "--name-only", git_ref, ".github/workflows/"]).unwrap_or_default();
    let texts: Vec<String> = names
        .lines()
        .filter(|n| n.ends_with(".yml") || n.ends_with(".yaml"))
        .filter_map(|n| git(&["show", &format!("{git_ref}:{n}")]))
        .collect();
    scan_workflows(&texts)
}

/// The workflow files of `git_ref` as `(file name, text)`, for the remote-run checks.
pub fn workflow_files_at(repo: &Path, git_ref: &str) -> Vec<(String, String)> {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
    };
    let names = git(&["ls-tree", "--name-only", git_ref, ".github/workflows/"]).unwrap_or_default();
    names
        .lines()
        .filter(|n| n.ends_with(".yml") || n.ends_with(".yaml"))
        .filter_map(|n| {
            let text = git(&["show", &format!("{git_ref}:{n}")])?;
            Some((n.rsplit('/').next().unwrap_or(n).to_string(), text))
        })
        .collect()
}

// ---- remote runs (a suite or check run by a workflow on a `mason/run/**` ref) ---------------

/// One workflow run, as a remote run reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionRun {
    pub id: u64,
    /// `queued`, `in_progress` or `completed`.
    pub status: String,
    /// `success`, `failure`, `cancelled`, `startup_failure`, ... once completed.
    pub conclusion: Option<String>,
    pub url: String,
    pub branch: String,
    /// `created_at`, as GitHub writes it (`2026-11-20T10:00:00Z`).
    pub created_at: String,
}

fn action_run(v: &Value) -> Option<ActionRun> {
    Some(ActionRun {
        id: v["id"].as_u64()?,
        status: v["status"].as_str().unwrap_or_default().to_string(),
        conclusion: v["conclusion"].as_str().map(String::from),
        url: v["html_url"].as_str().unwrap_or_default().to_string(),
        branch: v["head_branch"].as_str().unwrap_or_default().to_string(),
        created_at: v["created_at"].as_str().unwrap_or_default().to_string(),
    })
}

/// The jobs of a run and the ETag of the answer.
pub type JobsAnswer = (Vec<ActionJob>, Option<String>);

/// A job of a run: whether a runner has taken it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionJob {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub started_at: Option<String>,
    /// When the job ended (absent while it runs).
    pub completed_at: Option<String>,
    /// success, failure, cancelled... once the job is done.
    pub conclusion: Option<String>,
    /// The runner labels the job asked for (`macos-latest`, `ubuntu-24.04`).
    pub labels: Vec<String>,
    /// The job's steps, in order, as far as GitHub reports them.
    pub steps: Vec<ActionStep>,
    /// The job's page on GitHub (`html_url`), empty when the answer has none.
    pub html_url: String,
}

/// A step of a job: what a runner is doing now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionStep {
    pub name: String,
    pub status: String,
    pub started_at: Option<String>,
    /// success, failure, skipped, cancelled... once the step is done.
    pub conclusion: Option<String>,
}

fn action_jobs(v: &Value) -> Vec<ActionJob> {
    v["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|j| ActionJob {
            id: j["id"].as_u64().unwrap_or(0),
            html_url: j["html_url"].as_str().unwrap_or_default().to_string(),
            name: j["name"].as_str().unwrap_or_default().to_string(),
            status: j["status"].as_str().unwrap_or_default().to_string(),
            started_at: j["started_at"].as_str().map(String::from),
            completed_at: j["completed_at"].as_str().map(String::from),
            conclusion: j["conclusion"].as_str().map(String::from),
            labels: j["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str().map(String::from))
                .collect(),
            steps: j["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| ActionStep {
                    name: s["name"].as_str().unwrap_or_default().to_string(),
                    status: s["status"].as_str().unwrap_or_default().to_string(),
                    started_at: s["started_at"].as_str().map(String::from),
                    conclusion: s["conclusion"].as_str().map(String::from),
                })
                .collect(),
        })
        .collect()
}

impl GitHub {
    /// The repository (`GET /repos/{repo}`): what the token may do and its security settings.
    pub fn repository(&self) -> Result<Value, ApiError> {
        self.json(Request::get(&self.url("")))
    }

    /// Can the token read Actions (`GET /actions/permissions`)? Nothing is written.
    pub fn actions_readable(&self) -> Result<(), ApiError> {
        self.send(Request::get(&self.url("/actions/permissions")))
            .map(|_| ())
    }

    /// Does GitHub know the workflow file and is it active (`GET /actions/workflows/{file}`)?
    /// A dispatch needs both; whether the token may write Actions is only known by dispatching.
    pub fn workflow_active(&self, file: &str) -> Result<(), ApiError> {
        let v = self.json(Request::get(
            &self.url(&format!("/actions/workflows/{file}")),
        ))?;
        match v["state"].as_str() {
            Some("active") => Ok(()),
            other => Err(ApiError::new(
                ErrorKind::Unavailable,
                format!("the workflow is {}", other.unwrap_or("not listed")),
            )),
        }
    }

    /// The commit a branch points at (`GET /branches/{branch}`).
    pub fn branch_sha(&self, branch: &str) -> Result<String, ApiError> {
        let b = branch
            .replace('%', "%25")
            .replace('/', "%2F")
            .replace(' ', "%20");
        let v = self.json(Request::get(&self.url(&format!("/branches/{b}"))))?;
        v["commit"]["sha"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorKind::Unavailable,
                    format!("branch {branch} has no commit"),
                )
            })
    }

    /// Delete the Actions caches saved by `git_ref`, so a deleted run branch leaves none behind:
    /// list them (`GET /actions/caches?ref=`) and delete each by id
    /// (`DELETE /actions/caches/{id}`). GitHub's bulk `DELETE /actions/caches` needs a cache
    /// `key` as well as the ref, and refused every call without one (HTTP 422). A cache that is
    /// already gone (404) counts as deleted. Returns how many were deleted.
    pub fn delete_caches_for_ref(&self, git_ref: &str) -> Result<u64, ApiError> {
        // A run ref saves a few caches; the cap keeps a misbehaving listing from looping.
        const PAGES: u32 = 10;
        let mut ids: Vec<u64> = vec![];
        for page in 1..=PAGES {
            let v = self.json(Request::get(&self.url(&format!(
                "/actions/caches?ref={git_ref}&per_page=100&page={page}"
            ))))?;
            let caches = v["actions_caches"].as_array().cloned().unwrap_or_default();
            ids.extend(caches.iter().filter_map(|c| c["id"].as_u64()));
            if caches.len() < 100 {
                break;
            }
        }
        let mut deleted = 0;
        for id in ids {
            match self
                .send(Request::get(&self.url(&format!("/actions/caches/{id}"))).method("DELETE"))
            {
                Ok(_) => deleted += 1,
                Err(e) if e.kind == ErrorKind::NotFound => deleted += 1,
                Err(e) => return Err(e),
            }
        }
        Ok(deleted)
    }

    /// The names of the repository's secrets (`repo`), variables (`var`) or an environment's
    /// secrets (`Some(env)`), from the list endpoints only. Names, never values: a variable's
    /// list carries its value, and only the `name` field is read. A 401 or 403 is
    /// `ErrorKind::Auth` (the token may not list them); a 404 is `ErrorKind::NotFound`.
    pub fn action_names(&self, scope: ActionNames<'_>) -> Result<Vec<String>, ApiError> {
        const PAGES: u32 = 20;
        let (path, key) = match scope {
            ActionNames::Secrets => ("/actions/secrets".to_string(), "secrets"),
            ActionNames::Variables => ("/actions/variables".to_string(), "variables"),
            ActionNames::EnvSecrets(e) => (format!("/environments/{e}/secrets"), "secrets"),
            ActionNames::EnvVariables(e) => (format!("/environments/{e}/variables"), "variables"),
        };
        let mut names = vec![];
        for page in 1..=PAGES {
            let v = self.json(Request::get(
                &self.url(&format!("{path}?per_page=100&page={page}")),
            ))?;
            let list = v[key].as_array().cloned().unwrap_or_default();
            names.extend(
                list.iter()
                    .filter_map(|x| x["name"].as_str().map(String::from)),
            );
            if list.len() < 100 {
                break;
            }
        }
        Ok(names)
    }

    /// The bytes the repository's Actions caches use (`GET /actions/cache/usage`).
    pub fn cache_usage_bytes(&self) -> Result<u64, ApiError> {
        let v = self.json(Request::get(&self.url("/actions/cache/usage")))?;
        Ok(v["active_caches_size_in_bytes"].as_u64().unwrap_or(0))
    }

    /// The commit time of `sha` in seconds since the epoch (`GET /commits/{sha}`).
    pub fn commit_time(&self, sha: &str) -> Option<u64> {
        let v = self
            .json(Request::get(&self.url(&format!("/commits/{sha}"))))
            .ok()?;
        let t = v["commit"]["committer"]["date"].as_str()?;
        Some(iso_ms(t) / 1000).filter(|s| *s > 0)
    }

    /// The runs of a commit (`GET /actions/runs?head_sha=`), newest first.
    pub fn runs_for_sha(&self, sha: &str) -> Result<Vec<ActionRun>, ApiError> {
        let v = self.json(Request::get(
            &self.url(&format!("/actions/runs?head_sha={sha}&per_page=20")),
        ))?;
        Ok(v["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(action_run)
            .collect())
    }

    /// One run, with the ETag of the last look: `None` when GitHub answered 304 (nothing
    /// changed, which does not count against the rate limit). Otherwise the run and the new ETag.
    pub fn run_changed(
        &self,
        id: u64,
        etag: Option<&str>,
    ) -> Result<Option<(ActionRun, Option<String>)>, ApiError> {
        let mut r = Request::get(&self.url(&format!("/actions/runs/{id}")));
        if let Some(e) = etag {
            r = r.with("If-None-Match", e);
        }
        let resp = self.send(r)?;
        if resp.status == 304 {
            return Ok(None);
        }
        let v: Value = serde_json::from_str(&resp.body).map_err(|e| {
            ApiError::new(
                ErrorKind::Unavailable,
                format!("the answer is not JSON: {e}"),
            )
        })?;
        let run = action_run(&v)
            .ok_or_else(|| ApiError::new(ErrorKind::Unavailable, "no run id in the answer"))?;
        Ok(Some((run, resp.header("etag").map(String::from))))
    }

    /// The runs in progress (`GET /actions/runs?status=in_progress`), as `(id, workflow name,
    /// workflow file, created_at)`, with the ETag of the last look: `None` when GitHub answered
    /// 304.
    #[allow(clippy::type_complexity)]
    pub fn in_progress_runs(
        &self,
        etag: Option<&str>,
    ) -> Result<Option<(Vec<(u64, String, String, String)>, Option<String>)>, ApiError> {
        self.runs_with_status("in_progress", etag)
    }

    /// The runs with a status (`in_progress`, `queued`), as `in_progress_runs` gives them.
    #[allow(clippy::type_complexity)]
    pub fn runs_with_status(
        &self,
        status: &str,
        etag: Option<&str>,
    ) -> Result<Option<(Vec<(u64, String, String, String)>, Option<String>)>, ApiError> {
        let mut r = Request::get(&self.url(&format!("/actions/runs?status={status}&per_page=100")));
        if let Some(e) = etag {
            r = r.with("If-None-Match", e);
        }
        let resp = self.send(r)?;
        if resp.status == 304 {
            return Ok(None);
        }
        let v: Value = serde_json::from_str(&resp.body).map_err(|e| {
            ApiError::new(
                ErrorKind::Unavailable,
                format!("the answer is not JSON: {e}"),
            )
        })?;
        let runs = v["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                Some((
                    r["id"].as_u64()?,
                    r["name"].as_str().unwrap_or_default().to_string(),
                    r["path"].as_str().unwrap_or_default().to_string(),
                    r["created_at"].as_str().unwrap_or_default().to_string(),
                ))
            })
            .collect();
        Ok(Some((runs, resp.header("etag").map(String::from))))
    }

    /// The runs with a status (`queued`, `in_progress`), with their branch and creation time
    /// (`GET /actions/runs?status=`; the newest 100). An error is an error: a caller that acts on
    /// the list must not act on a failed look.
    pub fn runs_by_status(&self, status: &str) -> Result<Vec<ActionRun>, ApiError> {
        let v = self.json(Request::get(
            &self.url(&format!("/actions/runs?status={status}&per_page=100")),
        ))?;
        Ok(v["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(action_run)
            .collect())
    }

    /// The latest attempt's jobs of a run.
    pub fn remote_run_jobs(&self, id: u64) -> Result<Vec<ActionJob>, ApiError> {
        let v = self.json(Request::get(&self.url(&format!(
            "/actions/runs/{id}/jobs?filter=latest&per_page=100"
        ))))?;
        Ok(action_jobs(&v))
    }

    /// The jobs of every attempt of a run, up to 1000: more is an error, not a part.
    pub fn run_jobs_every_attempt(&self, id: u64) -> Result<Vec<ActionJob>, ApiError> {
        let mut out = vec![];
        for page in 1..=10 {
            let v = self.json(Request::get(&self.url(&format!(
                "/actions/runs/{id}/jobs?filter=all&per_page=100&page={page}"
            ))))?;
            let some = action_jobs(&v);
            let last = some.len() < 100;
            out.extend(some);
            if last {
                return Ok(out);
            }
        }
        Err(ApiError::new(
            ErrorKind::Invalid,
            format!("run {id} has too many jobs to read"),
        ))
    }

    /// The jobs of a run, with the ETag of the last look: `None` on a 304, which does not count
    /// against the rate limit.
    pub fn remote_run_jobs_changed(
        &self,
        id: u64,
        etag: Option<&str>,
    ) -> Result<Option<JobsAnswer>, ApiError> {
        let mut r = Request::get(&self.url(&format!(
            "/actions/runs/{id}/jobs?filter=latest&per_page=100"
        )));
        if let Some(e) = etag {
            r = r.with("If-None-Match", e);
        }
        let resp = self.send(r)?;
        if resp.status == 304 {
            return Ok(None);
        }
        let v: Value = serde_json::from_str(&resp.body).map_err(|e| {
            ApiError::new(
                ErrorKind::Unavailable,
                format!("the answer is not JSON: {e}"),
            )
        })?;
        Ok(Some((
            action_jobs(&v),
            resp.header("etag").map(String::from),
        )))
    }

    /// Cancel a run MASON started on a `mason/run/**` or `mason/ci/**` ref; any other is
    /// refused (`Invalid`).
    pub fn cancel_own_run(&self, run: &ActionRun) -> Result<(), ApiError> {
        if !(run.branch.starts_with("mason/run/") || run.branch.starts_with("mason/ci/")) {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                format!(
                    "run {} is on {:?}: MASON cancels only its own",
                    run.id, run.branch
                ),
            ));
        }
        self.cancel_run(run.id)
    }

    /// Download the artifact `name` of a run to `dest` (a zip). `false`: the run has no such
    /// artifact. GitHub answers the download with a redirect to a signed address, which is
    /// fetched without the token.
    pub fn download_artifact(&self, run: u64, name: &str, dest: &Path) -> Result<bool, ApiError> {
        let v = self.json(Request::get(
            &self.url(&format!("/actions/runs/{run}/artifacts?name={name}")),
        ))?;
        let Some(url) = v["artifacts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["name"].as_str() == Some(name) && a["expired"].as_bool() != Some(true))
            .find_map(|a| a["archive_download_url"].as_str().map(String::from))
        else {
            return Ok(false);
        };
        // Downloaded under a temporary name: an error body (Azure's 503 `ServerBusy` XML) must
        // never be left under the artifact's name (#1541).
        let part = {
            let mut n = dest.as_os_str().to_owned();
            n.push(".part");
            std::path::PathBuf::from(n)
        };
        match self.download_to(&url, &part) {
            Ok(()) => std::fs::rename(&part, dest)
                .map(|_| true)
                .map_err(|e| ApiError::new(ErrorKind::Unavailable, e.to_string())),
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                let _ = std::fs::remove_file(dest);
                Err(e)
            }
        }
    }

    fn download_to(&self, url: &str, dest: &Path) -> Result<(), ApiError> {
        let first = self.download_raw(url, dest, true)?;
        let resp = match first.status {
            301 | 302 | 303 | 307 | 308 => {
                let to = first.header("location").map(String::from).ok_or_else(|| {
                    ApiError::new(ErrorKind::Unavailable, "a redirect with no location")
                })?;
                self.download_raw(&to, dest, false)?
            }
            _ => first,
        };
        if let Some(e) = classify(resp.status, &resp.headers, &resp.body) {
            return Err(e);
        }
        // A small body that is the blob store's busy answer is a transient error, not a zip.
        if let Ok(md) = std::fs::metadata(dest) {
            if md.len() < 4096 {
                let text = std::fs::read_to_string(dest).unwrap_or_default();
                if text.contains("ServerBusy") || text.contains("over the account limit") {
                    return Err(ApiError::new(
                        ErrorKind::Unavailable,
                        format!("the blob store is busy: {}", text.trim()),
                    ));
                }
            }
        }
        Ok(())
    }

    fn download_raw(&self, url: &str, dest: &Path, with_token: bool) -> Result<Response, ApiError> {
        let r = self.download_request(url, with_token)?;
        self.http
            .download(&r, dest)
            .map_err(|e| ApiError::new(ErrorKind::Unavailable, e.to_string()))
    }

    fn download_request(&self, url: &str, with_token: bool) -> Result<Request, ApiError> {
        self.download_request_as(url, with_token, "application/vnd.github+json")
    }

    fn download_request_as(
        &self,
        url: &str,
        with_token: bool,
        accept: &str,
    ) -> Result<Request, ApiError> {
        let mut r = Request::get(url);
        if with_token {
            let token = self.token.read()?;
            r = r
                .with("Authorization", &format!("Bearer {token}"))
                .with("Accept", accept)
                .with("X-GitHub-Api-Version", "2022-11-28")
                .with("User-Agent", "mason");
        }
        Ok(r)
    }

    // ---- CI files for agents (task 1466) ---------------------------------------------------

    /// The repository this adapter asks about, `owner/name`.
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// Does the repository have the run, as far as the token can see? `NotFound` if not.
    pub fn see_run(&self, run: u64) -> Result<(), ApiError> {
        self.json(Request::get(&self.url(&format!("/actions/runs/{run}"))))
            .map(|_| ())
    }

    /// Runs of this repository by what a ticket usually carries (task 2510): a commit (full or
    /// short SHA), a branch and a workflow (its file, or its name), newest first, at most
    /// `limit`. A filter that is `None` is not applied. A run the answer says belongs to another
    /// repository is dropped.
    pub fn find_runs(
        &self,
        commit: Option<&str>,
        branch: Option<&str>,
        workflow: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FoundRun>, ApiError> {
        let enc = |t: &str| -> String {
            t.bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-_./".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect()
        };
        let mut q = vec!["per_page=100".to_string()];
        if let Some(b) = branch {
            q.push(format!("branch={}", enc(b)));
        }
        // GitHub matches `head_sha` whole: a short one is matched here.
        if let Some(c) = commit.filter(|c| c.len() == 40) {
            q.push(format!("head_sha={}", enc(c)));
        }
        let file = workflow.filter(|w| w.ends_with(".yml") || w.ends_with(".yaml"));
        let path = match file {
            Some(f) => format!("/actions/workflows/{}/runs", enc(f)),
            None => "/actions/runs".to_string(),
        };
        let v = self.json(Request::get(&self.url(&format!("{path}?{}", q.join("&")))))?;
        let mut runs: Vec<FoundRun> = v["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let run = FoundRun {
                    id: r["id"].as_u64()?,
                    workflow: r["name"].as_str().unwrap_or_default().to_string(),
                    path: r["path"].as_str().unwrap_or_default().to_string(),
                    sha: r["head_sha"].as_str().unwrap_or_default().to_string(),
                    branch: r["head_branch"].as_str().unwrap_or_default().to_string(),
                    url: r["html_url"].as_str().unwrap_or_default().to_string(),
                    status: r["status"].as_str().unwrap_or_default().to_string(),
                    conclusion: r["conclusion"].as_str().map(String::from),
                    attempt: r["run_attempt"].as_u64().unwrap_or(0) as u32,
                };
                // Only this repository's runs.
                if let Some(full) = r["repository"]["full_name"].as_str() {
                    if !full.eq_ignore_ascii_case(&self.repo) {
                        return None;
                    }
                }
                if !run.url.is_empty()
                    && !run
                        .url
                        .to_ascii_lowercase()
                        .contains(&format!("/{}/actions/", self.repo.to_ascii_lowercase()))
                {
                    return None;
                }
                if let Some(c) = commit {
                    if !run
                        .sha
                        .to_ascii_lowercase()
                        .starts_with(&c.to_ascii_lowercase())
                    {
                        return None;
                    }
                }
                if let Some(b) = branch {
                    if run.branch != b {
                        return None;
                    }
                }
                if let Some(w) = workflow {
                    let base = run.path.rsplit('/').next().unwrap_or("");
                    let named = run.workflow.eq_ignore_ascii_case(w);
                    if !(named || (file.is_some() && (base == w || run.path == w))) {
                        return None;
                    }
                }
                Some(run)
            })
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.id));
        runs.truncate(limit);
        Ok(runs)
    }

    /// The artifacts of a run (the first 100).
    pub fn run_artifacts(&self, run: u64) -> Result<Vec<RunArtifact>, ApiError> {
        let v = self.json(Request::get(
            &self.url(&format!("/actions/runs/{run}/artifacts?per_page=100")),
        ))?;
        Ok(v["artifacts"]
            .as_array()
            .ok_or_else(|| {
                ApiError::new(ErrorKind::Unavailable, "a list of artifacts was expected")
            })?
            .iter()
            .filter_map(|a| {
                Some(RunArtifact {
                    id: a["id"].as_u64()?,
                    name: a["name"].as_str()?.to_string(),
                    size: a["size_in_bytes"].as_u64().unwrap_or(0),
                    expired: a["expired"].as_bool() == Some(true),
                    digest: a["digest"].as_str().map(String::from),
                })
            })
            .collect())
    }

    /// An artifact's zip to `dest`, at most `max` bytes. `false`: it is larger.
    pub fn artifact_capped(&self, id: u64, dest: &Path, max: u64) -> Result<bool, ApiError> {
        self.capped(&format!("/actions/artifacts/{id}/zip"), dest, max)
    }

    /// The repository's releases, drafts included (a draft is not found by its tag), newest
    /// first, up to 10 pages of 100. Every page is asked for with its last ETag, so the answer
    /// is always current and an unchanged page costs no quota.
    pub fn releases(&self) -> Result<Vec<Value>, ApiError> {
        let pages = || self.release_pages.lock().unwrap_or_else(|e| e.into_inner());
        let bad = |m: String| ApiError::new(ErrorKind::Unavailable, m);
        let mut out = vec![];
        for page in 1..=10 {
            let kept = pages().get(&page).cloned();
            let mut r = Request::get(&self.url(&format!("/releases?per_page=100&page={page}")));
            if let Some((Some(e), _)) = &kept {
                r = r.with("If-None-Match", e);
            }
            let resp = self.send(r)?;
            let a: Vec<Value> = match kept {
                Some((_, a)) if resp.status == 304 => a,
                _ => {
                    let v: Value = serde_json::from_str(&resp.body)
                        .map_err(|e| bad(format!("the answer is not JSON: {e}")))?;
                    let Value::Array(a) = v else {
                        return Err(bad("a list of releases was expected".into()));
                    };
                    let tag = resp.header("etag").map(String::from);
                    pages().insert(page, (tag, a.clone()));
                    a
                }
            };
            let n = a.len();
            out.extend(a);
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    /// Like [`releases`](Self::releases), but the first page is asked for with `If-None-Match`.
    /// `None`: GitHub answered 304, nothing changed. Otherwise the releases and the first
    /// page's ETag, to send next time.
    pub fn releases_if(&self, etag: Option<&str>) -> Result<Option<ReleasesRead>, ApiError> {
        let mut r = Request::get(&self.url("/releases?per_page=100&page=1"));
        if let Some(e) = etag {
            r = r.with("If-None-Match", e);
        }
        let resp = self.send(r)?;
        if resp.status == 304 {
            return Ok(None);
        }
        let new_etag = resp.header("etag").map(String::from);
        let bad = |m: String| ApiError::new(ErrorKind::Unavailable, m);
        let first: Value = serde_json::from_str(&resp.body)
            .map_err(|e| bad(format!("the answer is not JSON: {e}")))?;
        let a = first
            .as_array()
            .ok_or_else(|| bad("a list of releases was expected".into()))?;
        let mut out: Vec<Value> = a.clone();
        let mut n = a.len();
        for page in 2..=10 {
            if n < 100 {
                break;
            }
            let v = self.json(Request::get(
                &self.url(&format!("/releases?per_page=100&page={page}")),
            ))?;
            let a = v
                .as_array()
                .ok_or_else(|| bad("a list of releases was expected".into()))?;
            n = a.len();
            out.extend(a.iter().cloned());
        }
        Ok(Some((out, new_etag)))
    }

    /// Create a release (`POST /releases`); the new release.
    pub fn create_release(&self, body: Value) -> Result<Value, ApiError> {
        self.json(Request::post(&self.url("/releases"), &Self::body(body)))
    }

    /// Delete a release by id (`DELETE /releases/{id}`). The caller has checked it is a draft.
    pub fn delete_release(&self, id: u64) -> Result<(), ApiError> {
        self.send(Request::get(&self.url(&format!("/releases/{id}"))).method("DELETE"))
            .map(|_| ())
    }

    /// Change a release (`PATCH /releases/{id}`). The caller has checked it is a draft.
    pub fn update_release(&self, id: u64, body: Value) -> Result<(), ApiError> {
        self.send(
            Request::post(&self.url(&format!("/releases/{id}")), &Self::body(body)).method("PATCH"),
        )
        .map(|_| ())
    }

    /// Delete a release asset by id. The caller has checked its release is a draft.
    pub fn delete_release_asset(&self, id: u64) -> Result<(), ApiError> {
        self.send(Request::get(&self.url(&format!("/releases/assets/{id}"))).method("DELETE"))
            .map(|_| ())
    }

    /// Upload `file` as the asset `name` to a release's `upload_url`. The token goes only to
    /// GitHub's upload host, or to the API address itself.
    pub fn upload_release_asset(
        &self,
        upload_url: &str,
        name: &str,
        file: &Path,
    ) -> Result<(), ApiError> {
        let base = upload_url.split('{').next().unwrap_or_default();
        if !base.starts_with("https://uploads.github.com/")
            && !base.starts_with(&format!("{}/", self.api))
        {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                "the release names an upload address MASON does not send its token to",
            ));
        }
        let name: String = name
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let token = self.token.read()?;
        let r = Request::get(&format!("{base}?name={name}"))
            .method("POST")
            .with("Authorization", &format!("Bearer {token}"))
            .with("Accept", "application/vnd.github+json")
            .with("Content-Type", "application/octet-stream")
            .with("X-GitHub-Api-Version", "2022-11-28")
            .with("User-Agent", "mason");
        let resp = self
            .http
            .upload(&r, file)
            .map_err(|e| ApiError::new(ErrorKind::Unavailable, e.to_string()))?;
        match classify(resp.status, &resp.headers, &resp.body) {
            None => Ok(()),
            Some(e) => Err(e),
        }
    }

    /// A release asset's bytes to `dest`, at most `max`. `false`: it is larger.
    pub fn download_release_asset(&self, id: u64, dest: &Path, max: u64) -> Result<bool, ApiError> {
        self.capped_as(
            &format!("/releases/assets/{id}"),
            dest,
            max,
            "application/octet-stream",
        )
    }

    /// A job's whole log to `dest`, at most `max` bytes. `false`: it is larger.
    pub fn job_log_capped(&self, job: u64, dest: &Path, max: u64) -> Result<bool, ApiError> {
        self.capped(&format!("/actions/jobs/{job}/logs"), dest, max)
    }

    /// A download of one of this repository's paths. The redirect GitHub answers with is
    /// followed once, without the token. Errors name no address: a signed one is a key.
    fn capped(&self, path: &str, dest: &Path, max: u64) -> Result<bool, ApiError> {
        self.capped_as(path, dest, max, "application/vnd.github+json")
    }

    fn capped_as(&self, path: &str, dest: &Path, max: u64, accept: &str) -> Result<bool, ApiError> {
        let ask = |url: &str, with_token: bool| -> Result<Option<Response>, ApiError> {
            let r = self.download_request_as(url, with_token, accept)?;
            self.http
                .download_capped(&r, dest, max)
                .map_err(|_| ApiError::new(ErrorKind::Unavailable, "the download did not complete"))
        };
        let Some(mut resp) = ask(&self.url(path), true)? else {
            return Ok(false);
        };
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let to = resp
                .header("location")
                // Never a file or another scheme; plain HTTP only if the API itself is.
                .filter(|to| {
                    to.starts_with("https://")
                        || (self.api.starts_with("http://") && to.starts_with("http://"))
                })
                .map(String::from)
                .ok_or_else(|| {
                    ApiError::new(ErrorKind::Unavailable, "a redirect with no usable location")
                })?;
            resp = match ask(&to, false)? {
                Some(r) => r,
                None => return Ok(false),
            };
        }
        if resp.status == 410 {
            let _ = std::fs::remove_file(dest);
            return Err(ApiError::new(
                ErrorKind::NotFound,
                "it has expired (HTTP 410)",
            ));
        }
        match classify(resp.status, &resp.headers, "") {
            None if (200..300).contains(&resp.status) => Ok(true),
            e => {
                let _ = std::fs::remove_file(dest);
                Err(e.unwrap_or_else(|| {
                    ApiError::new(ErrorKind::Unavailable, format!("HTTP {}", resp.status))
                }))
            }
        }
    }

    /// Replace every occurrence of this adapter's token in `data`: what MASON hands an agent
    /// never carries it, whatever a log or an artifact holds.
    pub fn scrub(&self, data: &[u8]) -> Option<Vec<u8>> {
        let token = self.token.read().ok()?;
        let t = token.as_bytes();
        if t.is_empty() || !data.windows(t.len()).any(|w| w == t) {
            return None;
        }
        let mut out = Vec::with_capacity(data.len());
        let mut i = 0;
        while i < data.len() {
            if data[i..].starts_with(t) {
                out.extend_from_slice(b"[redacted]");
                i += t.len();
            } else {
                out.push(data[i]);
                i += 1;
            }
        }
        Some(out)
    }
}

/// One artifact of a run, as the list of them says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunArtifact {
    pub id: u64,
    pub name: String,
    /// Its size in bytes, as GitHub gives it (`0` if it does not).
    pub size: u64,
    pub expired: bool,
    /// `sha256:<hex>`, when GitHub gives one.
    pub digest: Option<String>,
}
