// SPDX-License-Identifier: GPL-3.0-or-later

//! A git host and a CI system for tests, backed by a bare repository and a
//! directory of small files. Nothing here talks to a network: a PR is a JSON
//! file, "checks" are a command run over the PR head's tree, and the person
//! who approves or breaks things does it by writing a file. The same adapters
//! run inside the real daemon, so the exit script exercises the real landing
//! code against them.

use mason_adapter_api::service::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

// Split probes can open PRs concurrently, even through different FakeHost instances.
static PR_ALLOCATION: Mutex<()> = Mutex::new(());

pub struct FakeHost {
    /// State directory: `prs/N.json`, `checks/SHA.json`.
    pub dir: PathBuf,
    /// The bare repository standing in for the host's.
    pub remote: PathBuf,
    /// Run over each PR head's tree; exit 0 is green. Lines `FAILED: name` name what broke.
    pub checks_cmd: Option<String>,
    pub require_approval: bool,
    pub merge_queue: bool,
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let o = Command::new("git")
        .args([
            "-c",
            "user.name=fake-host",
            "-c",
            "user.email=host@localhost",
        ])
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| e.to_string())?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

fn invalid(m: impl Into<String>) -> ApiError {
    ApiError::new(ErrorKind::Invalid, m)
}

impl FakeHost {
    fn pr_path(&self, n: u64) -> PathBuf {
        self.dir.join("prs").join(format!("{n}.json"))
    }

    fn read(&self, n: u64) -> Result<Value, ApiError> {
        let t = std::fs::read_to_string(self.pr_path(n))
            .map_err(|_| ApiError::new(ErrorKind::NotFound, format!("no PR #{n}")))?;
        serde_json::from_str(&t).map_err(|e| invalid(e.to_string()))
    }

    fn write(&self, n: u64, v: &Value) {
        let _ = std::fs::create_dir_all(self.dir.join("prs"));
        let _ = std::fs::write(self.pr_path(n), v.to_string());
    }

    /// The person approves, as a reviewer would on the host: a file of its own, so
    /// that approving never races with the host rewriting the PR's state.
    pub fn approve(dir: &Path, n: u64) {
        if dir.join("prs").join(format!("{n}.json")).exists() {
            let _ = std::fs::write(dir.join("prs").join(format!("{n}.approved")), "");
        }
    }

    /// The failed checks as jobs with a page each, only when the test asked for them (a file
    /// named `with-jobs` in the state directory): jobs make the landing judge each one, which
    /// most tests do not want.
    fn jobs_of(&self, n: u64, failed: &[String]) -> Vec<JobFailure> {
        if !self.dir.join("with-jobs").exists() {
            return vec![];
        }
        failed
            .iter()
            .map(|f| JobFailure {
                workflow: "checks".into(),
                job: f.clone(),
                infra: None,
                log: None,
                url: Some(format!("https://fake-host.example/pr/{n}/checks/{f}")),
                ..Default::default()
            })
            .collect()
    }

    fn head_sha(&self, branch: &str) -> Result<String, ApiError> {
        git(
            &self.remote,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}^{{commit}}"),
            ],
        )
        .map_err(|_| invalid(format!("the head branch {branch} is not on the host")))
    }

    /// Checks for a commit, run once and remembered.
    fn checks_of(&self, sha: &str) -> (Checks, Vec<String>) {
        let Some(cmd) = &self.checks_cmd else {
            return (Checks::Green, vec![]);
        };
        let cache = self.dir.join("checks").join(format!("{sha}.json"));
        if let Ok(t) = std::fs::read_to_string(&cache) {
            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                let failed: Vec<String> = v["failed"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect();
                return (
                    if v["ok"] == true {
                        Checks::Green
                    } else {
                        Checks::Red
                    },
                    failed,
                );
            }
        }
        // A directory of its own per call, so overlapping calls for one sha cannot remove
        // each other's tree.
        static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let uniq = format!(
            "{sha}-{}-{}",
            std::process::id(),
            CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let work = self.dir.join("work").join(&uniq);
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::create_dir_all(&work);
        use mason_platform::shell::shell_command;
        // Materialise the tree with git alone (no tar, no shell): a temporary index kept
        // outside the work tree.
        let index = self.dir.join("work").join(format!("{uniq}.index"));
        let git_in = |args: &[&str]| -> bool {
            Command::new("git")
                .arg("--git-dir")
                .arg(&self.remote)
                .arg("--work-tree")
                .arg(&work)
                .args(args)
                .env("GIT_INDEX_FILE", &index)
                .env("GIT_TERMINAL_PROMPT", "0")
                .current_dir(&work)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        let archived = git_in(&["read-tree", sha]) && git_in(&["checkout-index", "-a", "-f"]);
        let _ = std::fs::remove_file(&index);
        let out = if archived {
            shell_command(cmd)
                .ok()
                .and_then(|mut c| c.current_dir(&work).output().ok())
        } else {
            None
        };
        // A run that could not happen is not a red result: do not remember it, and report it
        // as pending so the caller asks again.
        let Some(o) = out else {
            let _ = std::fs::remove_dir_all(&work);
            return (Checks::Pending, vec![]);
        };
        let ok = o.status.success();
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        let failed: Vec<String> = text
            .lines()
            .filter_map(|l| l.strip_prefix("FAILED: ").map(|s| s.trim().to_string()))
            .collect();
        let _ = std::fs::create_dir_all(self.dir.join("checks"));
        let _ = std::fs::write(&cache, json!({"ok": ok, "failed": failed}).to_string());
        let _ = std::fs::remove_dir_all(&work);
        (if ok { Checks::Green } else { Checks::Red }, failed)
    }

    /// How far the checks are, for a monitor. The host here runs its checks as one command,
    /// so the one who plays the host writes this: `prs/N.counts`
    /// `{"done": 4, "total": 7, "running": "lint"}`. No file, no counts.
    fn counts_of(&self, n: u64) -> Option<CheckCounts> {
        let t = std::fs::read_to_string(self.dir.join("prs").join(format!("{n}.counts"))).ok()?;
        let v: Value = serde_json::from_str(&t).ok()?;
        Some(CheckCounts {
            done: v["done"].as_u64()?,
            total: v["total"].as_u64()?,
            running: v["running"].as_str().map(String::from),
            jobs: None,
        })
    }

    fn do_merge(&self, n: u64, v: &mut Value) -> Result<(), ApiError> {
        let (base, head) = (
            v["base"].as_str().unwrap_or("").to_string(),
            v["head"].as_str().unwrap_or("").to_string(),
        );
        let scratch = self.dir.join("merge");
        let _ = std::fs::remove_dir_all(&scratch);
        git(
            &self.dir,
            &[
                "clone",
                "-q",
                &self.remote.display().to_string(),
                &scratch.display().to_string(),
            ],
        )
        .map_err(invalid)?;
        let r = (|| -> Result<(), String> {
            git(
                &scratch,
                &["checkout", "-q", "-B", &base, &format!("origin/{base}")],
            )?;
            git(
                &scratch,
                &[
                    "merge",
                    "--no-ff",
                    "--no-edit",
                    "-m",
                    &format!("Merge PR #{n}"),
                    &format!("origin/{head}"),
                ],
            )?;
            git(
                &scratch,
                &["push", "-q", "origin", &format!("HEAD:refs/heads/{base}")],
            )?;
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&scratch);
        r.map_err(|e| invalid(format!("not mergeable: {e}")))?;
        v["state"] = json!("merged");
        Ok(())
    }

    fn review_of(&self, n: u64, v: &Value) -> Review {
        let _ = v;
        if self.require_approval && !self.dir.join("prs").join(format!("{n}.approved")).exists() {
            Review::Required
        } else {
            Review::Satisfied
        }
    }
}

impl GitHostAdapter for FakeHost {
    fn name(&self) -> &'static str {
        "fake-host"
    }

    fn capabilities(&self) -> HostCaps {
        HostCaps {
            pull_requests: true,
            labels: false,
            checks: true,
            merge_queue: self.merge_queue,
            create_repo: true,
        }
    }

    fn whoami(&self) -> Result<Account, ApiError> {
        Ok(Account {
            login: "fake-owner".into(),
            scopes: None,
        })
    }

    fn create_repo(&self, req: &NewRepo) -> Result<CreatedRepo, ApiError> {
        if req.name.is_empty() || req.name.contains(['/', '\\']) || req.name.starts_with('.') {
            return Err(invalid(format!("{:?} is not a repository name", req.name)));
        }
        let owner = req.owner.clone().unwrap_or_else(|| "fake-owner".into());
        if owner.is_empty() || owner.contains(['/', '\\']) || owner.starts_with('.') {
            return Err(invalid(format!("{owner:?} is not an owner")));
        }
        let path = self
            .dir
            .join("repos")
            .join(&owner)
            .join(format!("{}.git", req.name));
        if path.exists() {
            return Err(invalid(format!(
                "{owner}/{} already exists on the fake host; choose another name or add it with Add Project",
                req.name
            )));
        }
        std::fs::create_dir_all(&path).map_err(|e| invalid(e.to_string()))?;
        git(&path, &["init", "--bare", "-b", "main", "."]).map_err(invalid)?;
        let url = path.display().to_string();
        Ok(CreatedRepo {
            clone_url: url.clone(),
            ssh_url: url,
            web_url: format!("https://fake-host.example/{owner}/{}", req.name),
            default_branch: "main".into(),
        })
    }

    fn open_pr(&self, base: &str, head: &str, title: &str, body: &str) -> Result<PrRef, ApiError> {
        self.head_sha(head)?;
        self.head_sha(base)?;
        let prs = self.dir.join("prs");
        let io_error =
            |err| ApiError::new(ErrorKind::Unavailable, format!("{}: {err}", prs.display()));
        let record = json!({"base": base, "head": head, "title": title, "body": body, "state": "open", "approved": false, "queued": false});
        let n = {
            let _allocation = PR_ALLOCATION.lock().unwrap_or_else(|e| e.into_inner());
            std::fs::create_dir_all(&prs).map_err(io_error)?;
            let mut highest = 0_u64;
            for entry in std::fs::read_dir(&prs).map_err(io_error)? {
                let name = entry.map_err(io_error)?.file_name();
                let number = name
                    .to_str()
                    .and_then(|name| name.strip_suffix(".json"))
                    .and_then(|stem| stem.parse::<u64>().ok());
                if let Some(number) = number {
                    highest = highest.max(number);
                }
            }
            let n = highest
                .checked_add(1)
                .ok_or_else(|| invalid("fake host PR numbers exhausted"))?;
            std::fs::write(self.pr_path(n), record.to_string()).map_err(io_error)?;
            n
        };
        Ok(PrRef {
            number: n,
            url: format!("https://fake-host.example/pr/{n}"),
        })
    }

    fn pr_status(&self, n: u64) -> Result<PrStatus, ApiError> {
        let mut v = self.read(n)?;
        let head = self.head_sha(v["head"].as_str().unwrap_or(""))?;
        let (checks, failed) = self.checks_of(&head);
        let review = self.review_of(n, &v);
        // The "queue": merges whatever is queued once it is green and reviewed, drops it if red.
        if v["state"] == "open" && v["queued"] == true {
            if checks == Checks::Green && review == Review::Satisfied {
                self.do_merge(n, &mut v)?;
            } else if checks == Checks::Red {
                v["state"] = json!("closed");
            }
            self.write(n, &v);
        }
        let failed_for_jobs = failed.clone();
        Ok(PrStatus {
            state: match v["state"].as_str() {
                Some("merged") => PrState::Merged,
                Some("closed") => PrState::Closed,
                _ => PrState::Open,
            },
            checks,
            failed,
            review,
            head,
            counts: self.counts_of(n),
            jobs: self.jobs_of(n, &failed_for_jobs),
        })
    }

    fn merge_pr(&self, n: u64, sha: &str) -> Result<(), ApiError> {
        let mut v = self.read(n)?;
        if v["state"] != "open" {
            return Err(invalid("the PR is not open"));
        }
        let head = self.head_sha(v["head"].as_str().unwrap_or(""))?;
        if head != sha {
            return Err(invalid("the PR's head is not the commit to merge"));
        }
        if self.checks_of(&head).0 != Checks::Green {
            return Err(invalid("checks have not passed"));
        }
        if self.review_of(n, &v) != Review::Satisfied {
            return Err(invalid("a review is required"));
        }
        self.do_merge(n, &mut v)?;
        self.write(n, &v);
        Ok(())
    }

    fn enqueue(&self, n: u64) -> Result<(), ApiError> {
        if !self.merge_queue {
            return Err(invalid("this repository has no merge queue"));
        }
        let mut v = self.read(n)?;
        v["queued"] = json!(true);
        self.write(n, &v);
        Ok(())
    }

    fn close_pr(&self, n: u64) -> Result<(), ApiError> {
        let mut v = self.read(n)?;
        if v["state"] == "open" {
            v["state"] = json!("closed");
        }
        self.write(n, &v);
        Ok(())
    }
}

/// A build system that is two commands: one starts a run at a commit, one
/// says how it is going. Part 11's generic adapter; with scripts it is also the
/// fake CI of the exit test.
///
/// `trigger` gets `MASON_REF` and `MASON_SHA` and prints the run's id (or
/// nothing: the sha is the id). `status` gets `MASON_RUN` and prints `pending`,
/// `green`, or `red` (a second line may list failed jobs, comma separated).
pub struct CommandCi {
    pub trigger: String,
    pub status: String,
    /// Cancels the runs of `MASON_RUN` (may be empty) on `MASON_REF`, and may print how
    /// many it cancelled (no number: one). Without it nothing is cancelled.
    pub cancel: Option<String>,
    /// Reruns the failed jobs of `MASON_RUN`; without it none can be rerun. The status of a
    /// red run may then say which attempt it is (`attempt: N`, 1 without the line).
    pub rerun: Option<String>,
    pub cwd: PathBuf,
}

/// Run `cmd` with `sh -c` in `cwd` with extra environment; its trimmed stdout, or
/// `Unavailable` when it fails. Shared by the command CI and the generic adapter.
pub fn run_command(cwd: &Path, cmd: &str, env: &[(&str, &str)]) -> Result<String, ApiError> {
    let mut c = mason_platform::shell::shell_command(cmd)
        .map_err(|e| ApiError::new(ErrorKind::Unavailable, e))?;
    c.current_dir(cwd);
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c
        .output()
        .map_err(|e| ApiError::new(ErrorKind::Unavailable, e.to_string()))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(ApiError::new(
            ErrorKind::Unavailable,
            format!(
                "`{cmd}` failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ),
        ))
    }
}

/// The status protocol: first line `pending`, `green` or `red` (anything else is
/// pending); after `red`, a second line may list failed jobs, comma separated.
pub fn parse_status(out: &str) -> CiState {
    let mut lines = out.lines();
    match lines.next().map(str::trim) {
        Some("green") => CiState::Green,
        Some("red") => {
            let names = |l: &str| -> Vec<String> {
                l.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            };
            let failed = names(lines.next().unwrap_or(""));
            // An optional `infra: a, b` line names the jobs that are infrastructure, and an
            // optional `norunner: a, b` line those that never got a runner; the rest are real.
            // Neither line: nothing is judged.
            let rest: Vec<&str> = lines.map(str::trim).collect();
            let listed = |key: &str| rest.iter().find_map(|l| l.strip_prefix(key)).map(names);
            let infra = listed("infra:");
            let starved = listed("norunner:");
            // An optional `bymason: a, b` line names the jobs of a run MASON cancelled, and
            // `names: job=test, job=test` the tests a job's whole log names.
            let cancelled = listed("bymason:").unwrap_or_default();
            let named: Vec<(String, String)> = listed("names:")
                .unwrap_or_default()
                .iter()
                .filter_map(|n| n.split_once('='))
                .map(|(j, t)| (j.to_string(), t.to_string()))
                .collect();
            let jobs = if infra.is_none() && starved.is_none() {
                vec![]
            } else {
                let (infra, starved) = (infra.unwrap_or_default(), starved.unwrap_or_default());
                failed
                    .iter()
                    .map(|f| JobFailure {
                        workflow: "ci".into(),
                        job: f.clone(),
                        infra: if starved.contains(f) {
                            Some(crate::ci_infra::NEVER_GOT_A_RUNNER.to_string())
                        } else {
                            infra.contains(f).then(|| "runner lost".to_string())
                        },
                        log: None,
                        url: None,
                        names: named
                            .iter()
                            .filter(|(j, _)| j == f)
                            .map(|(_, t)| t.clone())
                            .collect(),
                        by_mason: cancelled.contains(f),
                    })
                    .collect()
            };
            CiState::Red {
                jobs,
                summary: if failed.is_empty() {
                    "CI is red".into()
                } else {
                    format!("{} failed", failed.join(", "))
                },
                failed,
            }
        }
        _ => CiState::Pending,
    }
}

impl CommandCi {
    fn run(&self, cmd: &str, env: &[(&str, &str)]) -> Result<String, ApiError> {
        run_command(&self.cwd, cmd, env)
    }
}

impl BuildSystemAdapter for CommandCi {
    fn name(&self) -> &'static str {
        "command"
    }

    fn capabilities(&self) -> BuildCaps {
        BuildCaps {
            arbitrary_ref: true,
            per_job_results: false,
        }
    }

    fn trigger(&self, git_ref: &str, sha: &str) -> Result<String, ApiError> {
        let out = self.run(&self.trigger, &[("MASON_REF", git_ref), ("MASON_SHA", sha)])?;
        Ok(out
            .lines()
            .next()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or(sha)
            .trim()
            .to_string())
    }

    fn status(&self, run: &str) -> Result<CiState, ApiError> {
        let out = self.run(&self.status, &[("MASON_RUN", run)])?;
        Ok(parse_status(&out))
    }

    /// A red answer may say how its jobs ended: `passed: a, b` and `unproven: c` (cancelled,
    /// never run) lines. With neither, the jobs cannot be told.
    fn unproven_jobs(
        &self,
        run: &str,
        _git_ref: &str,
        _floor: u64,
        rule: &CiRule,
    ) -> Result<Vec<String>, ApiError> {
        let out = self.run(&self.status, &[("MASON_RUN", run)])?;
        let listed = |key: &str| {
            out.lines()
                .find_map(|l| l.trim().strip_prefix(key))
                .map(|l| {
                    l.split(',')
                        .map(|n| n.trim().to_string())
                        .filter(|n| !n.is_empty())
                        .collect::<Vec<_>>()
                })
        };
        let (passed, unproven) = (listed("passed:"), listed("unproven:"));
        let CiState::Red { failed, .. } = parse_status(&out) else {
            return Err(ApiError::new(ErrorKind::Invalid, "the run is not red"));
        };
        if passed.is_none() && unproven.is_none() {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                "this CI's answer does not say how each job ended",
            ));
        }
        let passed = passed.unwrap_or_default();
        let mut names: BTreeSet<String> = failed.into_iter().collect();
        names.extend(unproven.unwrap_or_default());
        names.extend(
            rule.required
                .iter()
                .filter(|r| !passed.contains(r))
                .cloned(),
        );
        Ok(names.into_iter().collect())
    }

    fn red_attempts(
        &self,
        run: &str,
        _git_ref: &str,
        _floor: u64,
    ) -> Result<Vec<RedRun>, ApiError> {
        if self.rerun.is_none() {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                "this CI has no `rerun` command",
            ));
        }
        let out = self.run(&self.status, &[("MASON_RUN", run)])?;
        if !matches!(parse_status(&out), CiState::Red { .. }) {
            return Ok(vec![]);
        }
        let attempt = out
            .lines()
            .find_map(|l| l.trim().strip_prefix("attempt:")?.trim().parse().ok())
            .unwrap_or(1);
        Ok(vec![RedRun {
            id: run.to_string(),
            attempt,
        }])
    }

    fn rerun_failed_jobs(&self, run: &str) -> Result<(), ApiError> {
        let Some(cmd) = &self.rerun else {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                "this CI has no `rerun` command",
            ));
        };
        self.run(cmd, &[("MASON_RUN", run)]).map(|_| ())
    }

    /// A pending answer with a `held: <conclusion> <run id>: <why>` line is a verdict that
    /// waits although every run is over (#2611): the fake of a GitHub verdict held by its rule.
    fn verdict_held(
        &self,
        run: &str,
        _git_ref: &str,
        _floor: u64,
        _rule: &CiRule,
    ) -> Result<(CiVerdict, Option<CiHeld>), ApiError> {
        let out = self.run(&self.status, &[("MASON_RUN", run)])?;
        let state = parse_status(&out);
        let held = (state == CiState::Pending)
            .then(|| {
                out.lines().find_map(|l| {
                    let rest = l.trim().strip_prefix("held:")?.trim();
                    let (head, why) = rest.split_once(':')?;
                    let mut w = head.split_whitespace();
                    Some(CiHeld {
                        conclusion: w.next()?.to_string(),
                        run: w.next().unwrap_or_default().to_string(),
                        why: why.trim().to_string(),
                    })
                })
            })
            .flatten();
        Ok((CiVerdict::State(state), held))
    }

    /// A pending answer may list its jobs: `running: a, b`, `done: 2` and `queued: 2` lines after
    /// `pending`. Reporting only (the stuck-run alert reads it).
    fn status_detail(&self, run: &str) -> Result<(CiState, Vec<CiRunJobs>), ApiError> {
        let out = self.run(&self.status, &[("MASON_RUN", run)])?;
        let state = parse_status(&out);
        if state != CiState::Pending {
            return Ok((state, vec![]));
        }
        let mut jobs = CiJobCounts::default();
        for l in out.lines().skip(1) {
            if let Some(names) = l.trim().strip_prefix("running:") {
                for n in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    jobs.add(n, "in_progress", None);
                }
            } else if let Some(n) = l.trim().strip_prefix("done:") {
                for _ in 0..n.trim().parse::<u64>().unwrap_or(0) {
                    jobs.add("", "completed", Some("success"));
                }
            } else if let Some(n) = l.trim().strip_prefix("queued:") {
                for _ in 0..n.trim().parse::<u64>().unwrap_or(0) {
                    jobs.add("", "queued", None);
                }
            }
        }
        let detail = if jobs.total == 0 {
            vec![]
        } else {
            vec![CiRunJobs {
                workflow: "ci".into(),
                jobs,
            }]
        };
        Ok((state, detail))
    }

    fn cancel(&self, run: &str, git_ref: &str) -> Result<usize, ApiError> {
        let Some(cmd) = &self.cancel else {
            return Ok(0);
        };
        let out = self.run(cmd, &[("MASON_RUN", run), ("MASON_REF", git_ref)])?;
        Ok(out
            .lines()
            .next()
            .map_or(1, |l| l.trim().parse().unwrap_or(1)))
    }

    fn doctor(&self, _repo: &Path) -> Vec<Problem> {
        vec![]
    }
}

#[cfg(test)]
mod checks_of_tests {
    use super::*;

    #[test]
    fn a_run_that_could_not_happen_is_pending_and_not_remembered() {
        let t = tempfile::tempdir().unwrap();
        let remote = t.path().join("remote.git");
        let dir = t.path().join("host");
        std::fs::create_dir_all(&dir).unwrap();
        git(t.path(), &["init", "--bare", remote.to_str().unwrap()]).unwrap();
        let host = FakeHost {
            dir: dir.clone(),
            remote: remote.clone(),
            checks_cmd: Some("true".into()),
            require_approval: false,
            merge_queue: false,
        };
        // The commit is not in the host yet: the tree cannot be archived.
        let missing = "0123456789012345678901234567890123456789";
        assert_eq!(host.checks_of(missing).0, Checks::Pending);
        assert!(!dir.join("checks").join(format!("{missing}.json")).exists());
        // Once the commit exists, the same call is green and remembered.
        let sha = {
            let o = Command::new("git")
                .args(["--git-dir"])
                .arg(&remote)
                .args([
                    "commit-tree",
                    "-m",
                    "x",
                    "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
                ])
                .env("GIT_AUTHOR_NAME", "a")
                .env("GIT_AUTHOR_EMAIL", "a@b")
                .env("GIT_COMMITTER_NAME", "a")
                .env("GIT_COMMITTER_EMAIL", "a@b")
                .output()
                .unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        assert_eq!(host.checks_of(&sha).0, Checks::Green);
        assert!(dir.join("checks").join(format!("{sha}.json")).exists());
    }
}
