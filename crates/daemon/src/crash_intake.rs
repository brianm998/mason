// SPDX-License-Identifier: GPL-3.0-or-later

//! Crash intake (s1418, decision 1408): the new and regressed issues of a project's crash
//! service become proposed tasks, one per new issue and one per later regression. Off unless
//! the project file has `[services.crash]`. The rules and the text are in
//! `mason_core::crash`; this is the reading, the filing and the keeping.
//!
//! What the service says is written by anyone who can send it an event, so every task is
//! filed with outside trust and waits for the owner, whatever `[proposals]` says.

use crate::config::{CrashCfg, ProjectCfg};
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::http::Curl;
use mason_adapters::sentry::Sentry;
use mason_core::crash::{self as rules, Detail, Frame, Issue, Release, Status, Suspect, Verdict};
use mason_core::proposal::{normalise, Severity, Source as ProposalSource};
use mason_core::*;
use mason_landing::git;
use mason_store::{CrashIntakeRow, ProposalRow};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const DAY_MS: u64 = 24 * 3_600_000;

/// Commits listed in a task.
const SUSPECTS_MAX: usize = 30;

/// Where the issues come from. The Sentry adapter is one; tests give another.
pub trait Source {
    /// The service's name, part of what an issue is known by.
    fn name(&self) -> &'static str;
    /// The issues that are new or have regressed.
    fn issues(&self) -> Result<Vec<Issue>, String>;
    fn detail(&self, issue: &Issue) -> Result<Detail, String>;
    fn releases(&self) -> Result<Vec<Release>, String>;
}

impl Source for Sentry {
    fn name(&self) -> &'static str {
        "sentry"
    }

    fn issues(&self) -> Result<Vec<Issue>, String> {
        Ok(Sentry::issues(self)?
            .into_iter()
            .map(|i| Issue {
                status: match i.regression {
                    Some(marker) => Status::Regressed { marker },
                    None => Status::New,
                },
                id: i.id,
                title: i.title,
                culprit: i.culprit,
                count: i.count,
                url: i.url,
                last_release: i.last_release,
            })
            .collect())
    }

    fn detail(&self, issue: &Issue) -> Result<Detail, String> {
        let e = self.latest_event(&issue.id)?;
        Ok(Detail {
            exception: e.exception,
            release: e.release,
            frames: e
                .frames
                .into_iter()
                .map(|f| Frame {
                    file: f.file,
                    function: f.function,
                    line: f.line,
                    in_app: f.in_app,
                })
                .collect(),
        })
    }

    fn releases(&self) -> Result<Vec<Release>, String> {
        Ok(Sentry::releases(self)?
            .into_iter()
            .map(|r| Release {
                version: r.version,
                created: r.created,
                commit: r.commit,
                git_ref: r.git_ref,
            })
            .collect())
    }
}

fn sentry(c: &CrashCfg) -> Result<Sentry, String> {
    Ok(Sentry::new(
        Arc::new(Curl::default()),
        &c.api,
        &c.org,
        &c.project,
        crate::services::token(&c.token)?,
    ))
}

/// The commit of a release in the project's checkout, if it has it. Nothing is fetched.
fn commit_of(p: &ProjectCfg, r: &Release) -> Option<String> {
    // The train's own tag names (`release/1.0.0`, `v1.0.0-17`) come from its patterns.
    let extra: Vec<String> = crate::releases::version::config_of(p)
        .map(|c| {
            c.trains
                .iter()
                .flat_map(|t| mason_releases::tags::names_for(t, &r.version))
                .collect()
        })
        .unwrap_or_default();
    rules::revision_candidates_with(r, &extra)
        .into_iter()
        .find_map(|c| {
            git::run(
                &p.path,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &format!("{c}^{{commit}}"),
                ],
            )
            .ok()
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
        })
}

/// The commits in `release` that are not in `previous`, newest first.
fn suspects(
    p: &ProjectCfg,
    releases: &[Release],
    release: Option<&str>,
    previous: Option<&Release>,
) -> Result<Vec<Suspect>, String> {
    let release = release.ok_or("the service names no release for this issue")?;
    let this = releases
        .iter()
        .find(|r| r.version == release)
        .ok_or("the release is not in the service's list of releases")?;
    let previous = previous.ok_or("the service lists no release before this one")?;
    let at = |r: &Release| {
        commit_of(p, r).ok_or_else(|| {
            format!(
                "the checkout has no commit or tag for release {} (nothing is fetched)",
                r.version
            )
        })
    };
    let range = format!("{}..{}", at(previous)?, at(this)?);
    let log = git::run(
        &p.path,
        &[
            "-c",
            "core.quotePath=false",
            "log",
            &format!("--max-count={SUSPECTS_MAX}"),
            "--name-only",
            "--format=%x01%h%x09%s",
            "--end-of-options",
            &range,
        ],
    )
    .map_err(|e| format!("git log failed: {e}"))?;
    Ok(log
        .split('\u{1}')
        .filter_map(|entry| {
            let mut lines = entry.lines();
            let (hash, subject) = lines.next()?.split_once('\t')?;
            Some(Suspect {
                hash: hash.into(),
                subject: subject.into(),
                files: lines.filter(|l| !l.is_empty()).map(String::from).collect(),
            })
        })
        .collect())
}

/// What was read about an issue that gets a task.
struct Found<'a> {
    source: &'a str,
    issue: &'a Issue,
    verdict: Verdict,
    detail: &'a Detail,
    releases: &'a [Release],
}

/// File the task of one issue and remember it. The issue is remembered only once its task
/// exists, so a pass that fails is repeated.
fn file(
    d: &Arc<Daemon>,
    pid: ProjectId,
    p: &ProjectCfg,
    found: &Found,
    now: u64,
) -> Result<u64, String> {
    let Found {
        source,
        issue,
        verdict,
        detail,
        releases,
    } = *found;
    let release = detail.release.as_deref().or(issue.last_release.as_deref());
    let previous = release.and_then(|r| rules::previous_release(releases, r));
    let commits = suspects(p, releases, release, previous);
    let report = rules::Report {
        source,
        verdict,
        issue,
        detail,
        release,
        previous: previous.map(|r| r.version.as_str()),
        suspects: commits.as_deref().map_err(String::as_str),
    };
    let (title, body) = (rules::title(&report), rules::body(&report));
    let appended = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.clone(),
            body: body.clone(),
            priority: Priority::Normal,
            trust: TrustSource::Outside,
            explored: false,
            proposed: true,
            blockers: vec![],
            not_before: None,
        })
        .map_err(|e| e.to_string())?;
    let task = appended
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(task.0),
            _ => None,
        })
        .ok_or("the task was not created")?;
    d.store
        .put_crash_intake(&CrashIntakeRow {
            project: p.id.clone(),
            source: source.into(),
            issue_id: issue.id.clone(),
            task,
            marker: rules::marker(&issue.status).map(String::from),
            filed_at: now,
        })
        .map_err(|e| e.to_string())?;
    d.store
        .put_proposal(&ProposalRow {
            task,
            project: p.id.clone(),
            source: ProposalSource::Outside.name().into(),
            severity: Severity::Normal.name().into(),
            route: "project".into(),
            filed_by: None,
            key: normalise(&title),
            title,
            body,
            evidence: rules::one_line(&format!("{source} issue {} {}", issue.id, issue.url), 300),
            status: "open".into(),
            reject_reason: String::new(),
            publish_state: "local".into(),
            access: String::new(),
            branch: String::new(),
            pr: None,
            pr_state: String::new(),
            at: now,
            decided_by: "crash intake: always proposed".into(),
        })
        .map_err(|e| e.to_string())?;
    Ok(task)
}

/// One look at a project's crash service: file a proposed task for each issue that is new or
/// has regressed since it last got one. Returns the tasks filed. `[proposals] per_day` caps
/// them; what is over waits for a later pass. An issue that cannot be read does not hold up
/// the others, and the pass then reports it.
pub fn pass(
    d: &Arc<Daemon>,
    pid: ProjectId,
    src: &dyn Source,
    now: u64,
) -> Result<Vec<u64>, String> {
    let p = d.project(pid).ok_or("no such project")?;
    let source = src.name();
    let mut filed = vec![];
    let mut failed = vec![];
    let mut releases: Option<Vec<Release>> = None;
    for issue in src.issues()? {
        let last = d
            .store
            .crash_intake(&p.id, source, &issue.id)
            .map_err(|e| e.to_string())?;
        let verdict = rules::classify(last.as_ref().map(|r| r.marker.as_deref()), &issue.status);
        if verdict == Verdict::Unchanged {
            continue;
        }
        crate::selfguard::check_filing_proposal(d, pid)?;
        let in_day = d
            .store
            .proposals_since(&p.id, now.saturating_sub(DAY_MS))
            .map_err(|e| e.to_string())?;
        let cap = p.proposals().caps.per_day;
        if in_day >= cap {
            tracing::info!(
                project = %p.id,
                "crash intake: {cap} proposals in 24 hours, the limit; the rest wait"
            );
            break;
        }
        let detail = match src.detail(&issue) {
            Ok(x) => x,
            Err(e) => {
                failed.push(format!("issue {}: {e}", rules::one_line(&issue.id, 40)));
                continue;
            }
        };
        if releases.is_none() {
            releases = Some(src.releases()?);
        }
        let found = Found {
            source,
            issue: &issue,
            verdict,
            detail: &detail,
            releases: releases.as_deref().unwrap_or_default(),
        };
        let task = file(d, pid, p, &found, now)?;
        tracing::info!(project = %p.id, task, "crash intake: proposed a task");
        filed.push(task);
    }
    if failed.is_empty() {
        Ok(filed)
    } else {
        Err(failed.join("; "))
    }
}

/// [`pass`] over the service the project file names, built by `make`. `None`: the project has
/// no `[services.crash]`, and `make` is not called.
pub fn run_once<S: Source>(
    d: &Arc<Daemon>,
    pid: ProjectId,
    make: impl FnOnce(&CrashCfg) -> Result<S, String>,
    now: u64,
) -> Option<Result<Vec<u64>, String>> {
    let cfg = d.project(pid)?.services.crash.as_ref()?;
    Some(make(cfg).and_then(|s| pass(d, pid, &s, now)))
}

/// Start the job. One loop looks at every project when its `poll_s` is up; a project with no
/// `[services.crash]` costs nothing.
pub fn spawn(d: &Arc<Daemon>) {
    let mut due: HashMap<String, u64> = HashMap::new();
    // The last error logged for each project, so a standing one is said once.
    let mut said: HashMap<String, String> = HashMap::new();
    crate::bg::spawn_loop(d, "crash-intake", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        for (pid, p) in &d.projects() {
            let Some(poll_s) = p.services.crash.as_ref().map(|c| c.poll_s) else {
                continue;
            };
            let now = now_ms();
            if due.get(&p.id).is_some_and(|at| now < *at) {
                continue;
            }
            due.insert(
                p.id.clone(),
                now.saturating_add(poll_s.saturating_mul(1000)),
            );
            match run_once(&d, *pid, sentry, now) {
                Some(Err(e)) => {
                    if said.get(&p.id) != Some(&e) {
                        tracing::warn!(project = %p.id, "crash intake: {e}");
                        said.insert(p.id.clone(), e);
                    }
                }
                _ => {
                    said.remove(&p.id);
                }
            }
        }
        drop(d);
        std::thread::sleep(Duration::from_secs(1));
        true
    });
}
