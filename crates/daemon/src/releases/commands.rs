// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner's commands on the release runner (task 1698, decision 1823): start (and its dry
//! run), cancel, retry, watch, clear-failed, and the read of the last refused or failed attempt.
//! `spawn_resume` follows, at daemon start, the builds a restart cut off (task 3733).
//! The HTTP routes in `http.rs` and the protocol arm in `ws.rs` both end here; each route has
//! checked that the caller is the owner before it calls in.
//!
//! A refusal is a [`Refusal`]: a status and a reason the monitor shows under the button. The
//! reasons are the gates' own words (`mason_releases::release_run`) or the sentences below.
//!
//! Nothing here decides what a gate refuses, which retry is allowed or what cleanup does: that is
//! `runner.rs` and the pure functions it calls. This file finds the project, its train and its
//! provider, builds a [`Runner`], and turns its answers into replies.

use super::ci_read::{self, CiReading, Which};
use super::githost::{GitHost, Judge};
use super::local_job::{BrokerRoom, LocalBuilds, Slot};
use super::runner::{retry_trigger, Asked, Drive, Job, Ledger, LockGuard, Locks, RunError, Runner};
use super::version::{config_in, Repo};
use crate::config::{ProjectCfg, ReleaseCfg};
use crate::Daemon;
use mason_adapter_api::release_provider::{DeleteBy, ReleaseProvider, ReleaseRef};
use mason_adapter_api::service::{CommitRun, ErrorKind};
use mason_core::*;
use mason_engine::World;
use mason_releases::release_run::{gate, releasable, version_gate, Ci, GateFacts};
use mason_releases::tags::fill_tag;
use mason_releases::Train;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Why a command did not do what was asked. `status` is the HTTP code it travels as.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub reason: String,
    /// More fields for the reply (the build a refused start spent a number on).
    pub extra: Value,
}

impl Refusal {
    pub fn new(status: u16, reason: impl Into<String>) -> Refusal {
        Refusal {
            status,
            reason: reason.into(),
            extra: Value::Null,
        }
    }
    pub(super) fn conflict(reason: impl Into<String>) -> Refusal {
        Refusal::new(409, reason)
    }
    /// The JSON body of the refusal's reply.
    pub fn body(&self) -> Value {
        let mut v = json!({"error": self.reason, "refused": true});
        if let (Some(o), Some(x)) = (v.as_object_mut(), self.extra.as_object()) {
            for (k, val) in x {
                o.insert(k.clone(), val.clone());
            }
        }
        v
    }
}

pub type Out = Result<Value, Refusal>;

/// Providers and judgements a test puts in place of the project's own.
#[derive(Clone)]
pub struct Kit {
    pub provider: Arc<dyn ReleaseProvider>,
    pub judge: Arc<dyn Judge>,
    pub poll: Duration,
}

/// The sha asked about, when, and what `landed_since` answered.
pub(crate) type LandedLook = (String, u64, Option<u64>);

/// What the daemon keeps for these commands: the locks every runner shares, the last attempt
/// of each train, and (for tests) the kit.
#[derive(Default)]
pub struct Service {
    pub locks: Arc<Locks>,
    /// One release job is built on this Mac at a time (task 4335).
    pub local_slot: Arc<Slot>,
    /// What the nightly scheduler last read of each base's CI (task 4296).
    pub(crate) night_ci: crate::release_night::commit::Looks,
    /// Its last look at the runners task work waits for (task 4297).
    pub(crate) night_busy: crate::release_night::busy::Seen,
    /// The builds the watchdog flags as lost or slow (task 3759).
    pub lost: super::lost::Watch,
    /// By (project, train). In memory only: a restart forgets it, the records do not.
    last: Mutex<BTreeMap<(u64, String), Value>>,
    kit: Mutex<Option<Kit>>,
    /// The agent that writes release notes, in place of a real session (tests).
    notes_agent: Mutex<Option<Arc<dyn super::notes::NotesAgent>>>,
    /// Plans whose build this process is starting (task 1700). A plan that is `Starting` in
    /// the log and not here was cut off by a restart.
    pub(super) starting: Mutex<std::collections::BTreeSet<u64>>,
    /// What `landed_since` answered for an automatic build's look, by (project, train): the
    /// sha asked about, when, and the answer. Keeps an idle queue from running git every tick.
    pub(crate) landed_cache: Mutex<BTreeMap<(u64, String), LandedLook>>,
    /// What the `after_run` schedules last read (decision 3988).
    pub after_run: crate::release_schedule::AfterState,
}

pub(super) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Service {
    pub fn set_kit(&self, kit: Option<Kit>) {
        *lock(&self.kit) = kit;
    }

    pub fn set_notes_agent(&self, a: Option<Arc<dyn super::notes::NotesAgent>>) {
        *lock(&self.notes_agent) = a;
    }

    pub(super) fn notes_agent(&self) -> Option<Arc<dyn super::notes::NotesAgent>> {
        lock(&self.notes_agent).clone()
    }

    pub(super) fn kit(&self) -> Option<Kit> {
        lock(&self.kit).clone()
    }

    fn forget(&self, key: &(u64, String)) {
        lock(&self.last).remove(key);
    }

    /// Keep a refused or failed attempt until the next attempt on the train replaces it.
    fn note(&self, key: &(u64, String), kind: &str, reason: &str, build: Option<u64>) {
        lock(&self.last).insert(
            key.clone(),
            json!({
                "kind": kind,
                "reason": reason,
                "build": build,
                "at": crate::daemon::now_ms(),
            }),
        );
    }

    /// Note a refusal and make it the reply.
    fn refused(
        &self,
        key: &(u64, String),
        kind: &str,
        reason: String,
        build: Option<u64>,
    ) -> Refusal {
        self.note(key, kind, &reason, build);
        Refusal::conflict(reason)
    }
}

/// The workflow files of the project's release trains (`.mason/release.toml` at the base):
/// their runs are never the branch's CI. Empty when there is no readable configuration.
pub fn release_workflows(p: &crate::config::ProjectCfg) -> Vec<String> {
    let Ok(cfg) = config_in(&Repo::from(p)) else {
        return vec![];
    };
    cfg.trains
        .iter()
        .filter_map(|t| match &t.provider {
            mason_releases::Provider::Github(g) => Some(g),
            _ => None,
        })
        .flat_map(|g| g.workflows.iter().map(|w| w.file.clone()))
        .collect()
}

/// Which runs of a commit count for a release: the workflows `[ci]` names, never a train's own
/// release workflow.
fn which_runs(p: &ProjectCfg) -> Which {
    let mut which = Which::default();
    if let Some(c) = &p.services.ci {
        if let crate::config::CiKind::GithubActions {
            workflow: Some(w), ..
        } = &c.kind
        {
            which.only.push(w.clone());
        }
        for r in &c.required {
            if let Some((w, _)) = r.split_once('/') {
                if !which.only.iter().any(|x| x == w) {
                    which.only.push(w.to_string());
                }
            }
        }
    }
    which.never = release_workflows(p);
    which
}

impl DaemonJudge {
    /// Beside a green CI: a commit with no red and nothing running that the rolling full test
    /// found fully tested (#3750).
    fn or_rolling_tested(&self, project: &str, sha: &str, reading: CiReading) -> CiReading {
        if reading.ci == Ci::Unknown
            && !reading.pending
            && self.d.store.rolling_tested(project, sha).unwrap_or(false)
        {
            return CiReading::plain(Ci::Green);
        }
        reading
    }
}

/// MASON's own judgements for a project's runner.
pub struct DaemonJudge {
    pub d: Arc<Daemon>,
    pub pid: ProjectId,
}

impl Judge for DaemonJudge {
    fn log_dir(&self) -> Option<std::path::PathBuf> {
        let logs = self.d.cfg.data_dir.join("releases").join("logs");
        Some(logs.join(self.pid.0.to_string()))
    }

    fn registration_file(&self) -> Option<String> {
        let p = self.d.project(self.pid)?;
        let file = p.config_dir.join("projects").join(format!("{}.toml", p.id));
        Some(file.display().to_string())
    }

    fn base_red(&self) -> Result<bool, String> {
        let w = self.d.world().map_err(|e| e.to_string())?;
        let reds = self.d.store.base_reds().map_err(|e| e.to_string())?;
        Ok(live_base_red(&reds, &w, self.pid))
    }

    fn ci(&self, sha: &str) -> Result<Ci, String> {
        self.ci_reading(sha).map(|r| r.ci)
    }

    /// The runs of the sha, read through the project's `[ci]` adapter: the workflows it names
    /// (`workflow`, and the ones `required` names) or else every `push` run, never a train's
    /// own release workflow.
    fn ci_reading(&self, sha: &str) -> Result<CiReading, String> {
        let Some(p) = self.d.project(self.pid) else {
            return Err("no such project".into());
        };
        let which = which_runs(p);
        let adapter = match crate::services::ci(p) {
            Ok(a) => a,
            Err(e) => {
                return Ok(CiReading::plain(Ci::Unknown)
                    .with_why(format!("the `[ci]` adapter cannot start: {e}")))
            }
        };
        let reading = ci_read::read_rerunning_persisted(
            adapter.as_ref().map(|(a, _)| a.as_ref()),
            &which,
            sha,
            &self.d.cfg.data_dir.join("release-ci-reruns"),
        );
        Ok(self.or_rolling_tested(&p.id, sha, reading))
    }

    /// One listing for the whole branch. Only the release gate may rerun a job.
    fn branch_ci(&self, branch: &str, shas: &[String]) -> Result<Vec<CiReading>, String> {
        let p = self.d.project(self.pid).ok_or("no such project")?;
        let listed = match crate::services::ci(p)? {
            Some((a, _)) => a.runs_of_branch(branch).map_err(|e| e.to_string())?,
            None => None,
        };
        let Some(runs) = listed else {
            // With no branch listing, check only the tip as before.
            return shas
                .first()
                .map(|sha| self.ci_reading(sha))
                .into_iter()
                .collect();
        };
        let which = which_runs(p);
        let judge = |sha: &String| {
            let mine: Vec<CommitRun> = runs
                .iter()
                .filter(|(s, _)| s == sha)
                .map(|(_, r)| r.clone())
                .collect();
            let reading = ci_read::judge_runs(&mine, &which);
            self.or_rolling_tested(&p.id, sha, reading)
        };
        Ok(shas.iter().map(judge).collect())
    }

    fn secret_missing(&self, train: &Train) -> Result<Option<String>, String> {
        Ok(crate::owneraction::release_gate(&self.d, self.pid, train))
    }

    fn ask_for_secrets(&self, train: &Train) {
        crate::owneraction::ask_for_secrets(&self.d, self.pid, std::slice::from_ref(train));
    }
}

/// Whether a task of the project that is still going waits on a red base. A row left by a
/// task that ended (canceled, landed) or that no longer exists says nothing about the base now.
fn live_base_red(reds: &[mason_store::BaseRedWait], w: &World, pid: ProjectId) -> bool {
    reds.iter().any(|b| {
        w.tasks
            .get(&TaskId(b.task))
            .is_some_and(|t| t.project == pid && !t.state.is_terminal())
    })
}

/// Called from the sweep: delete the base-red rows of tasks that ended or are unknown. The wait
/// loop leaves its row when the task goes (a restarted daemon resumes from it), so nothing else
/// would ever remove it.
pub fn prune_dead_base_reds(d: &Arc<Daemon>) {
    let Ok(w) = d.world() else { return };
    let alive = move |t: u64| {
        w.tasks
            .get(&TaskId(t))
            .is_some_and(|t| !t.state.is_terminal())
    };
    match d.store.prune_base_reds(alive) {
        Ok(gone) if !gone.is_empty() => {
            tracing::info!(?gone, "dropped base-red rows of tasks that ended")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("cannot prune base-red rows: {e}"),
    }
}

/// Everything a command needs about one train of one project.
struct Ctx {
    pid: ProjectId,
    train: Train,
    runner: Runner,
}

fn ctx(d: &Arc<Daemon>, pid: ProjectId, train: Option<&str>) -> Result<Ctx, Refusal> {
    let p = d
        .project(pid)
        .ok_or_else(|| Refusal::new(404, "no such project"))?;
    let repo = Repo::from(p);
    let cfg = config_in(&repo).map_err(Refusal::conflict)?;
    let t = match train {
        Some(n) => cfg
            .train(n)
            .ok_or_else(|| Refusal::new(404, format!("no train {n:?}")))?,
        None if cfg.trains.len() == 1 => &cfg.trains[0],
        None => {
            return Err(Refusal::new(
                400,
                format!(
                    "the project has {} trains; name one ({})",
                    cfg.trains.len(),
                    cfg.trains
                        .iter()
                        .map(|t| t.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ))
        }
    };
    let kit = lock(&d.release_cmds.kit).clone();
    let local = kit.is_none().then(|| local_builds(d, p, &t.name)).flatten();
    let pause = kit.as_ref().map_or(Duration::from_secs(60), |k| k.poll);
    let (provider, judge, poll): (Arc<dyn ReleaseProvider>, Arc<dyn Judge>, Duration) = match kit {
        Some(k) => (k.provider, k.judge, k.poll),
        None => (
            crate::services::release(p, &d.cfg.data_dir)
                .map_err(Refusal::conflict)?
                .ok_or_else(|| Refusal::conflict("the project has no `[release]` provider"))?,
            Arc::new(DaemonJudge { d: d.clone(), pid }),
            Duration::from_secs(5),
        ),
    };
    let host = GitHost {
        project: pid,
        repo,
        judge,
        annotated: t.annotated,
        now_ms: crate::daemon::now_ms,
        pause,
    };
    Ok(Ctx {
        pid,
        train: t.clone(),
        runner: Runner {
            ledger: Arc::new(d.clone()),
            host: Arc::new(host),
            provider,
            locks: d.release_cmds.locks.clone(),
            poll,
            wait: Duration::from_secs(6 * 3600),
            hook: Arc::new(|_| {}),
            local,
        },
    })
}

/// The recipes of the project's registration file, ready to run (task 4335).
fn local_builds(d: &Arc<Daemon>, p: &ProjectCfg, train: &str) -> Option<Arc<LocalBuilds>> {
    let Some(ReleaseCfg::GithubActions { local, .. }) = &p.services.release else {
        return None;
    };
    let cfg = local.clone()?;
    // `remote` is a remote's name in the project's repository; the clone needs its address.
    let url = p.remote.as_deref().and_then(|r| {
        let got = mason_landing::git::run(&p.path, &["remote", "get-url", r]);
        got.ok().map(|u| u.trim().to_string())
    });
    Some(Arc::new(LocalBuilds {
        cfg,
        releases: d.cfg.data_dir.join("releases"),
        project: p.id.clone(),
        source: url.clone().unwrap_or_else(|| p.path.display().to_string()),
        remote: url,
        branches: vec![p.base.clone(), format!("release/{train}")],
        security: "/usr/bin/security".into(),
        xcodebuild: "/usr/bin/xcodebuild".into(),
        room: Arc::new(BrokerRoom(d.broker.clone())),
        slot: d.release_cmds.local_slot.clone(),
    }))
}

/// The same CI judge used at the release gate, including an injected test judge.
pub(crate) fn judge_of(d: &Arc<Daemon>, pid: ProjectId) -> Arc<dyn Judge> {
    match lock(&d.release_cmds.kit).as_ref() {
        Some(k) => k.judge.clone(),
        None => Arc::new(DaemonJudge { d: d.clone(), pid }),
    }
}

pub(super) fn project_of(d: &Daemon, name: &str) -> Result<ProjectId, Refusal> {
    d.project_id_by_name(name)
        .ok_or_else(|| Refusal::new(404, format!("no project {name:?}")))
}

pub(super) fn world(d: &Daemon) -> Result<Arc<World>, Refusal> {
    d.world().map_err(|e| Refusal::new(500, e.to_string()))
}

/// A build by its record id (`7`) or its tag.
fn find(w: &World, id: &str) -> Result<BuildRecord, Refusal> {
    let hit = match id.trim().parse::<u64>() {
        Ok(n) => w.releases.get(&ReleaseId(n)),
        Err(_) => w.releases.values().find(|r| r.tag == id.trim()),
    };
    hit.cloned()
        .ok_or_else(|| Refusal::new(404, format!("no build {id}")))
}

fn in_progress(w: &World, pid: ProjectId, train: &str) -> Option<u64> {
    w.releases
        .values()
        .find(|r| r.project == pid && r.train == train && !r.finished())
        .map(|r| r.build)
}

fn run_err(e: RunError) -> Refusal {
    match e {
        RunError::Busy(_) => Refusal::conflict("build in progress"),
        RunError::NoSuchBuild(b) => Refusal::new(404, format!("no build {b}")),
        RunError::Refused(m) => Refusal::conflict(m),
        RunError::Infrastructure(m) => Refusal::new(500, m),
    }
}

/// What `start` asks for.
#[derive(Debug, Default, Clone)]
pub struct StartReq {
    pub project: String,
    pub train: Option<String>,
    pub version: Option<String>,
    pub allow_empty: bool,
    pub dry_run: bool,
    /// The owner's reason for building on a sha whose CI is not green.
    pub ci_override: Option<String>,
    /// Who started it, as the record keeps it; `owner` when unset. Only MASON's own automatic
    /// builds set it (`release_schedule`): `from_json` never does, so no HTTP caller can.
    pub trigger: Option<String>,
    /// The commit to build instead of the base's tip. Only the `after_run` schedule and the
    /// nightly scheduler set it (decisions 3988 and 4202); `from_json` never does.
    pub pinned: Option<String>,
}

impl StartReq {
    pub fn from_json(v: &Value) -> StartReq {
        let text = |k: &str| {
            v[k].as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        StartReq {
            project: text("project").unwrap_or_default(),
            train: text("train"),
            version: text("version"),
            allow_empty: v["allow_empty"].as_bool().unwrap_or(false),
            dry_run: v["dry_run"].as_bool().unwrap_or(false),
            ci_override: text("ci_override"),
            trigger: None,
            pinned: None,
        }
    }
}

/// Start a build of a train, or (with `dry_run`) report what a start would do.
pub fn start(d: &Arc<Daemon>, req: &StartReq) -> Out {
    let pid = project_of(d, &req.project)?;
    let c = ctx(d, pid, req.train.as_deref())?;
    let svc = &d.release_cmds;
    let key = (pid.0, c.train.name.clone());
    svc.forget(&key);
    let job = Job {
        project: pid,
        train: c.train.clone(),
        trigger: req.trigger.clone().unwrap_or_else(|| "owner".into()),
        version: req.version.clone(),
        ci_override: req.ci_override.clone(),
        pinned: req.pinned.clone(),
    };
    let w = world(d)?;
    let plan = c.runner.host.plan(&c.train, &w).map_err(|e| {
        svc.refused(
            &key,
            "start",
            format!("cannot read the release facts: {e}"),
            None,
        )
    })?;
    if req.dry_run {
        return Ok(dry_run(&c, &job, &plan, &w));
    }
    let refuse = |why: String| svc.refused(&key, "start", why, None);
    if let Some(b) = in_progress(&w, pid, &c.train.name) {
        return Err(refuse(format!("build in progress: build {b}")));
    }
    version_gate(&plan, req.version.as_deref()).map_err(|g| refuse(g.reason))?;
    // An automatic start does not spend a build number on a CI that is still running: it
    // waits and the next tick asks again (task 2594). A manual start gets the gate's refusal.
    let automatic = matches!(req.trigger.as_deref(), Some(t) if t != "plan" && t != "owner");
    let overridden = req
        .ci_override
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    // A pinned commit whose own CI is not green never spends a number: the schedule asks
    // again, and a newer green run moves it on (decision 3988).
    if let Some(sha) = &req.pinned {
        let short = &sha[..sha.len().min(10)];
        let r = c
            .runner
            .host
            .ci_reading(sha)
            .map_err(|e| refuse(format!("cannot read CI on {short}: {e}")))?;
        if r.pending {
            return Err(refuse(format!("waiting: CI on {short} is {}", r.why)));
        }
        if r.ci != Ci::Green {
            let what = if r.ci == Ci::Red { "red" } else { "unknown" };
            return Err(refuse(format!(
                "not started: CI on {short} is {what}{}",
                ci_read::suffix(&r)
            )));
        }
    } else if automatic && !overridden {
        if let Ok(sha) = c.runner.host.local_sha() {
            if let Ok(r) = c.runner.host.ci_reading(&sha) {
                if r.pending {
                    return Err(refuse(format!(
                        "waiting: CI on {} is {}",
                        &sha[..sha.len().min(10)],
                        r.why
                    )));
                }
            }
        }
    }
    // The schedule has already asked what a pinned commit holds; the tip has no say in it.
    if !req.allow_empty && req.pinned.is_none() {
        let newest = w
            .releases
            .values()
            .filter(|r| {
                r.project == pid
                    && r.train == c.train.name
                    && r.outcome != Some(ReleaseOutcome::FailedBeforeUpload)
            })
            .max_by_key(|r| r.build);
        if let Some(n) = newest {
            if let Ok(Some(0)) = c.runner.host.landed_since(&n.base_sha) {
                return Err(refuse(format!(
                    "nothing has landed since build {}; start with --allow-empty",
                    n.build
                )));
            }
        }
    }
    begin(d, &c, job, "start")
}

/// Would the gate refuse a build of the train now for the CI of the commit or the state of the
/// base? Asked by the nightly scheduler before it starts one, so no build number is spent
/// (task 4291). Records nothing. `pinned`: the commit of an `after_run` build.
pub(crate) fn would_refuse(
    d: &Arc<Daemon>,
    project: &str,
    train: &str,
    pinned: Option<&str>,
) -> Result<(), String> {
    let why = |r: Refusal| r.reason;
    let pid = project_of(d, project).map_err(why)?;
    let c = ctx(d, pid, Some(train)).map_err(why)?;
    let host = &c.runner.host;
    let unsynced = host.sync_local_base();
    let sha = match pinned {
        Some(s) => s.to_string(),
        None => host.local_sha()?,
    };
    let short = &sha[..sha.len().min(10)];
    let reading = host
        .ci_reading(&sha)
        .map_err(|e| format!("cannot read CI on {short}: {e}"))?;
    if reading.pending {
        return Err(format!("waiting: CI on {short} is {}", reading.why));
    }
    let facts = GateFacts {
        base_red: host.base_red()?,
        remote_sha: host.remote_sha()?,
        ci: reading.ci.clone(),
        pinned_on_base: match pinned {
            Some(s) => Some(host.on_remote_base(s)?),
            None => None,
        },
        local_sha: sha.clone(),
        running: None,
        ci_override: None,
    };
    gate(&facts).map(|_| ()).map_err(|g| {
        use mason_releases::release_run::Gate;
        match (g.gate, &unsynced) {
            (Gate::CiNotGreen, _) => format!("{}{}", g.reason, ci_read::suffix(&reading)),
            (Gate::BaseNotRemote, Some(u)) => format!("{u} ({})", g.reason),
            _ => g.reason,
        }
    })
}

/// The name of the train a project's automatic build is for: the one named, or the only one.
pub(crate) fn train_name(
    d: &Arc<Daemon>,
    pid: ProjectId,
    train: Option<&str>,
) -> Result<String, Refusal> {
    Ok(ctx(d, pid, train)?.train.name)
}

/// How many commits landed since `sha` on the train's base, as the runner's host counts them
/// (its own release commits excluded). `None` when git cannot say. Cached for `ttl_ms`.
pub(crate) fn landed_since_cached(
    d: &Arc<Daemon>,
    pid: ProjectId,
    train: &str,
    sha: &str,
    now: u64,
    ttl_ms: u64,
) -> Option<u64> {
    let key = (pid.0, train.to_string());
    if let Some((s, at, v)) = lock(&d.release_cmds.landed_cache).get(&key) {
        if s == sha && now.saturating_sub(*at) < ttl_ms {
            return *v;
        }
    }
    let c = ctx(d, pid, Some(train)).ok()?;
    let v = c.runner.host.landed_since(sha).ok().flatten();
    lock(&d.release_cmds.landed_cache).insert(key, (sha.to_string(), now, v));
    v
}

/// Record a build, run what comes before the build step here (so a gate's refusal is the
/// reply), and run the rest on a thread.
fn begin(d: &Arc<Daemon>, c: &Ctx, job: Job, kind: &'static str) -> Out {
    let svc = &d.release_cmds;
    let key = (c.pid.0, c.train.name.clone());
    let b = match c.runner.begin(&job) {
        Ok(b) => b,
        Err(RunError::Busy(_)) => {
            return Err(svc.refused(&key, kind, "build in progress".into(), None))
        }
        Err(e) => return Err(svc.refused(&key, kind, e.to_string(), None)),
    };
    let (build, version, tag) = (b.build, b.version.clone(), b.tag.clone());
    match b.drive {
        // A gate refused: the build ended failed-before-upload and spent its number.
        Drive::Ended(f) => {
            let why = if f.errors.is_empty() {
                format!("the build ended {}", f.outcome.name())
            } else {
                f.errors.join("; ")
            };
            let mut r = svc.refused(&key, kind, why, Some(build));
            r.extra = json!({
                "build": build, "version": version, "tag": tag, "outcome": f.outcome.name(),
            });
            Err(r)
        }
        Drive::Paused => {
            let runner = c.runner.clone();
            let d2 = d.clone();
            let guard = b.guard;
            let (project, train) = (c.pid, c.train.name.clone());
            let spawned = std::thread::Builder::new()
                .name("release-build".into())
                .spawn(move || {
                    let res = {
                        let _guard = guard;
                        runner.run_begun(&job, build)
                    };
                    note_end(&d2, &(project.0, train), kind, build, res);
                });
            if let Err(e) = spawned {
                return Err(svc.refused(
                    &key,
                    kind,
                    format!("cannot run the build: {e}"),
                    Some(build),
                ));
            }
            Ok(json!({
                "ok": true, "project": project_name(d, c.pid), "train": c.train.name,
                "build": build, "version": version, "tag": tag, "step": "build",
                "note": "the build runs on; watch it with `mason release watch`",
            }))
        }
    }
}

fn project_name(d: &Daemon, pid: ProjectId) -> String {
    d.project(pid).map(|p| p.id.clone()).unwrap_or_default()
}

/// A build thread's end: a build that did not become ready is the train's last attempt.
fn note_end(
    d: &Arc<Daemon>,
    key: &(u64, String),
    kind: &str,
    build: u64,
    res: Result<super::runner::Finished, RunError>,
) {
    match res {
        // The build is already recorded ready; the notes come after, and whatever they
        // produce changes nothing about it (task 1697).
        Ok(f) if f.outcome == ReleaseOutcome::Ready => {
            super::notes::after_ready(d, ProjectId(key.0), &key.1, build);
        }
        Ok(f) => {
            let why = if f.errors.is_empty() {
                format!("the build ended {}", f.outcome.name())
            } else {
                f.errors.join("; ")
            };
            d.release_cmds.note(key, kind, &why, Some(build));
        }
        Err(e) => d.release_cmds.note(key, kind, &e.to_string(), Some(build)),
    }
}

/// `start --dry-run`: the gates and the provider's plan, and a build with no uploads where the
/// train has a safe one. Records nothing, spends no build number, creates no tag, draft or bump.
fn dry_run(c: &Ctx, job: &Job, plan: &mason_releases::Plan, w: &World) -> Value {
    let host = &c.runner.host;
    let mut gates: Vec<Value> = vec![];
    let mut add = |name: &str, res: Result<(), String>| {
        gates.push(match res {
            Ok(()) => json!({"gate": name, "ok": true, "reason": ""}),
            Err(e) => json!({"gate": name, "ok": false, "reason": e}),
        });
    };
    let verdict = version_gate(plan, job.version.as_deref());
    add(
        "version",
        verdict.as_ref().map(|_| ()).map_err(|g| g.reason.clone()),
    );
    let secret = host.secret_missing(&c.train);
    add(
        "releasable",
        secret.and_then(|s| {
            releasable(
                &mason_releases::release_run::destination_kinds(&c.train),
                s.as_deref(),
            )
            .map_err(|g| g.reason)
        }),
    );
    let local = host.local_sha();
    let mut reading = CiReading::plain(Ci::Unknown);
    let facts = (|| -> Result<GateFacts, String> {
        let local_sha = local.clone()?;
        reading = host.ci_reading(&local_sha)?;
        Ok(GateFacts {
            base_red: host.base_red()?,
            remote_sha: host.remote_sha()?,
            ci: reading.ci.clone(),
            local_sha,
            running: in_progress(w, job.project, &c.train.name),
            ci_override: job.ci_override.clone(),
            pinned_on_base: None,
        })
    })();
    // Pending CI is not an error: the build waits for it (task 3060).
    let mut waiting = false;
    let gate_res = facts.and_then(|f| {
        gate(&f).map(|_| ()).map_err(|g| {
            if g.gate == mason_releases::release_run::Gate::CiNotGreen {
                waiting = reading.pending;
                format!("{}{}", g.reason, ci_read::suffix(&reading))
            } else {
                g.reason
            }
        })
    });
    if waiting {
        gates.push(json!({
            "gate": "gate",
            "ok": true,
            "reason": format!(
                "CI is {}: the build will wait up to {} min",
                reading.why,
                c.train.ci_wait.max_minutes
            ),
        }));
    } else {
        add("gate", gate_res);
    }
    let build = plan
        .next_build
        .max(w.next_build_number(job.project, &c.train.name));
    let (version, tag) = match &verdict {
        Ok(v) => (v.version.clone(), v.tag.clone()),
        Err(_) => {
            let v = job
                .version
                .clone()
                .or_else(|| plan.default_version.clone())
                .unwrap_or_default();
            let t = fill_tag(&plan.tag_pattern, &plan.train, &v, Some(build));
            (v, t)
        }
    };
    let sha = local.unwrap_or_default();
    let rel = ReleaseRef {
        version: version.clone(),
        build,
        sha,
        tag: tag.clone(),
    };
    let (mut would_run, mut missing) = (vec![], vec![]);
    match c.runner.provider.plan(&rel) {
        Ok(p) => {
            would_run = p.would_run;
            missing = p.missing;
        }
        Err(e) => missing.push(format!("the provider's plan failed: {e}")),
    }
    let gates_ok = gates.iter().all(|g| g["ok"] == json!(true));
    let mut run = Value::Null;
    let note;
    if !gates_ok || !missing.is_empty() {
        note = "plan only: a gate refuses or something is missing, so no build was run".into();
    } else {
        match c.runner.provider.start_dry_run(&rel) {
            Ok(Some(r)) => {
                run = json!(r.0);
                note = "a build with every store upload skipped was started".into();
            }
            Ok(None) => note = "plan only: this train has no safe dry run".into(),
            Err(e) => note = format!("plan only: the dry-run build could not be started: {e}"),
        }
    }
    json!({
        "ok": gates_ok && missing.is_empty(),
        "dry_run": true,
        "train": c.train.name,
        "version": version,
        "build": build,
        "tag": tag,
        "gates": gates,
        "ci_runs": reading.runs,
        "ci_why": reading.why,
        "would_run": would_run,
        "missing": missing,
        "run": run,
        "note": note,
    })
}

/// Stop a build.
pub fn cancel(d: &Arc<Daemon>, id: &str) -> Out {
    let w = world(d)?;
    let r = find(&w, id)?;
    let c = ctx(d, r.project, Some(&r.train))?;
    let job = job_of(&c, &r, "cancel");
    let ended = c.runner.cancel(&job, r.build).map_err(run_err)?;
    Ok(json!({
        "ok": true, "id": r.id.0, "build": r.build, "tag": r.tag,
        "state": if ended { "cancelled" } else { "cancelling" },
    }))
}

/// The job for an existing build: it keeps the owner's CI reason the build was started with.
fn job_of(c: &Ctx, r: &BuildRecord, trigger: &str) -> Job {
    Job {
        project: r.project,
        train: c.train.clone(),
        trigger: trigger.into(),
        version: None,
        ci_override: Some(r.ci_override.clone()).filter(|x| !x.is_empty()),
        pinned: None,
    }
}

/// Run a failed build again: its failed jobs into the kept tag and draft, or a new build of the
/// same version with the next build number.
pub fn retry(d: &Arc<Daemon>, id: &str, ci_override: Option<&str>) -> Out {
    let w = world(d)?;
    let r = find(&w, id)?;
    let c = ctx(d, r.project, Some(&r.train))?;
    let key = (r.project.0, r.train.clone());
    d.release_cmds.forget(&key);
    let mut job = job_of(&c, &r, "retry");
    if let Some(why) = ci_override.map(str::trim).filter(|x| !x.is_empty()) {
        job.ci_override = Some(why.to_string());
    }
    let guard = c.runner.lock(&job).map_err(|_| {
        d.release_cmds
            .refused(&key, "retry", "build in progress".into(), Some(r.build))
    })?;
    // The provider is asked before the reply, so the reply says what it did.
    let asked = c.runner.ask_retry(&job, r.build).map_err(|e| {
        let why = e.to_string();
        d.release_cmds.note(&key, "retry", &why, Some(r.build));
        run_err(e)
    })?;
    match asked {
        Asked::Follow {
            accepted,
            not_rerun,
        } => {
            let runner = c.runner.clone();
            let d2 = d.clone();
            let build = r.build;
            let spawned = std::thread::Builder::new()
                .name("release-retry".into())
                .spawn(move || {
                    let res = {
                        let _guard = guard;
                        runner.run_begun(&job, build)
                    };
                    note_end(
                        &d2,
                        &(job.project.0, job.train.name.clone()),
                        "retry",
                        build,
                        res,
                    );
                });
            if let Err(e) = spawned {
                return Err(Refusal::new(500, format!("cannot run the retry: {e}")));
            }
            let (mode, mut note) = if accepted {
                (
                    "rerun",
                    "the failed jobs run again into the kept tag and draft".to_string(),
                )
            } else {
                (
                    "recheck",
                    "no job had failed, so none runs again; the run and the draft are \
                     looked at again"
                        .to_string(),
                )
            };
            for line in not_rerun {
                note = format!("{note}; {line}");
            }
            Ok(json!({
                "ok": true, "mode": mode, "id": r.id.0, "build": r.build,
                "version": r.version, "tag": r.tag, "note": note,
            }))
        }
        Asked::NewBuild { version, why } => {
            drop(guard);
            let job = Job {
                version: Some(version),
                trigger: retry_trigger(why.as_deref()),
                pinned: None,
                ..job
            };
            let mut out = begin(d, &c, job, "retry").map_err(|mut refusal| {
                // A gate refused the new build: the reply still says why there was one.
                if let Some(why) = &why {
                    refusal.reason = format!("{why}; the new build failed: {}", refusal.reason);
                }
                refusal
            })?;
            out["mode"] = json!("new-build");
            let mut note = format!("a new build, build {}", out["build"]);
            if let Some(why) = why {
                note = format!("{note}: {why}");
            }
            out["note"] = json!(note);
            Ok(out)
        }
    }
}

/// `POST /releases/{id}/notes-edit`: the owner's own words for a draft's notes (task 1697).
pub fn notes_edit(d: &Arc<Daemon>, id: &str, text: &str) -> Out {
    let w = world(d)?;
    let r = find(&w, id)?;
    super::notes::edit(d, r.id, text).map(|done| done.json())
}

/// `POST /releases/{id}/notes-regenerate`: the notes written again from what landed since the
/// last public release. An edited body is refused unless `force`. The same code path as the
/// trigger a publish pulls.
pub fn notes_regenerate(d: &Arc<Daemon>, id: &str, force: bool) -> Out {
    let w = world(d)?;
    let r = find(&w, id)?;
    super::notes::generate(d, r.id, force).map(|done| done.json())
}

/// Follow a build: an unfinished one is driven on from its record; a finished one is shown.
pub fn watch(d: &Arc<Daemon>, id: &str) -> Out {
    let w = world(d)?;
    let r = find(&w, id)?;
    if r.finished() {
        return Ok(json!({"ok": true, "driving": false, "record": super::record_json(&w, &r)}));
    }
    let driving = match take(d, &r, "watch")? {
        None => false,
        Some(f) => {
            let d2 = d.clone();
            std::thread::Builder::new()
                .name("release-watch".into())
                .spawn(move || f.run(&d2, "watch"))
                .is_ok()
        }
    };
    Ok(json!({"ok": true, "driving": driving, "record": super::record_json(&w, &r)}))
}

/// An unfinished build taken over to be followed. Its lock is held until [`Follow::run`] ends.
struct Follow {
    runner: Runner,
    job: Job,
    guard: LockGuard,
    build: u64,
}

impl Follow {
    /// Drive the build from its record to an end and note how it ended.
    fn run(self, d: &Arc<Daemon>, kind: &str) {
        let res = {
            let _guard = self.guard;
            self.runner.run_begun(&self.job, self.build)
        };
        let key = (self.job.project.0, self.job.train.name.clone());
        note_end(d, &key, kind, self.build, res);
    }
}

/// Take over the unfinished build `r`, for `watch` and for the daemon's start. `None`: its lock
/// is held (a thread follows it, or another build on the same bump branch), or it has ended.
fn take(d: &Arc<Daemon>, r: &BuildRecord, trigger: &str) -> Result<Option<Follow>, Refusal> {
    let c = ctx(d, r.project, Some(&r.train))?;
    let job = job_of(&c, r, trigger);
    let Ok(guard) = c.runner.lock(&job) else {
        return Ok(None);
    };
    // Whoever held the lock a moment ago may have ended it.
    if world(d)?.releases.get(&r.id).is_none_or(|r| r.finished()) {
        return Ok(None);
    }
    Ok(Some(Follow {
        runner: c.runner,
        job,
        guard,
        build: r.build,
    }))
}

/// The provider of the build's train.
pub(crate) fn provider_of(d: &Arc<Daemon>, r: &BuildRecord) -> Option<Arc<dyn ReleaseProvider>> {
    let c = ctx(d, r.project, Some(&r.train)).ok()?;
    Some(c.runner.provider)
}

/// The daemon's side of the watchdog (task 3759): the train's own provider, and the take-over
/// a restart uses.
struct Watched<'a>(&'a Arc<Daemon>);

impl super::lost::Probe for Watched<'_> {
    fn provider(&self, r: &BuildRecord) -> Option<Arc<dyn ReleaseProvider>> {
        provider_of(self.0, r)
    }

    fn follow(&self, r: &BuildRecord) -> super::lost::Followed {
        use super::lost::Followed;
        let f = match take(self.0, r, "watchdog") {
            Ok(Some(f)) => f,
            Ok(None) => return Followed::Held,
            Err(e) => return Followed::Cannot(e.reason),
        };
        let d = self.0.clone();
        match std::thread::Builder::new()
            .name("release-follow".into())
            .spawn(move || f.run(&d, "watchdog"))
        {
            Ok(_) => Followed::Started,
            Err(e) => Followed::Cannot(e.to_string()),
        }
    }
}

/// One look of the watchdog over the open builds.
pub fn watch_lost(d: &Arc<Daemon>) {
    if let Ok(w) = d.world() {
        d.release_cmds
            .lost
            .pass(&w, crate::daemon::now_ms(), &Watched(d));
    }
}

/// Between two looks at the builds a restart left that are not followed yet.
const RESUME_EVERY: Duration = Duration::from_secs(5);

fn open_builds(d: &Daemon) -> Option<BTreeSet<ReleaseId>> {
    let w = d.world().ok()?;
    let open = w.releases.iter().filter(|(_, r)| !r.finished());
    Some(open.map(|(id, _)| *id).collect())
}

/// On daemon start: follow every build an earlier daemon left without an outcome, each on its
/// own thread, so a long one holds up no other train. No build is started here; each goes on
/// from its record. One that cannot be taken yet (its train or provider cannot be read, or its
/// lock is held) is tried again until it has ended. The loop stops when none is left.
pub fn spawn_resume(d: &Arc<Daemon>) {
    // Read before returning, so that only what the earlier daemon left is in the list.
    let mut open = open_builds(d);
    let mut said: BTreeMap<ReleaseId, String> = BTreeMap::new();
    crate::bg::spawn_loop(d, "release-resume", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if open.is_none() {
            open = open_builds(&d);
        }
        if let (Some(open), Ok(w)) = (open.as_mut(), d.world()) {
            open.retain(|id| w.releases.get(id).is_some_and(|r| !r.finished()));
            for r in open.iter().filter_map(|id| w.releases.get(id)) {
                let f = match take(&d, r, "resume") {
                    Ok(Some(f)) => f,
                    Ok(None) => continue,
                    Err(e) => {
                        // Said once per reason, not on every look.
                        if said.get(&r.id) != Some(&e.reason) {
                            tracing::warn!(
                                train = %r.train,
                                build = r.build,
                                "cannot follow the release build yet: {}",
                                e.reason
                            );
                            said.insert(r.id, e.reason);
                        }
                        continue;
                    }
                };
                tracing::info!(train = %r.train, build = r.build, "following the release build");
                let d2 = d.clone();
                let spawned = std::thread::Builder::new()
                    .name("release-follow".into())
                    .spawn(move || f.run(&d2, "resume"));
                if let Err(e) = spawned {
                    tracing::warn!("cannot follow the release build: {e}");
                }
            }
            if open.is_empty() {
                return false;
            }
        }
        drop(d);
        crate::bg::sleep(RESUME_EVERY);
        true
    });
}

/// Discard a failed build. The train's current failure, when it failed before upload or is
/// unconfirmed, is only marked: nothing on GitHub is deleted. Otherwise the draft the newest
/// `failed-after-upload` build kept is deleted (never its tag); its jobs can no longer be run
/// again, so a retry starts a new build.
pub fn clear_failed(d: &Arc<Daemon>, project: &str, train: Option<&str>) -> Out {
    let pid = project_of(d, project)?;
    let c = ctx(d, pid, train)?;
    let key = (pid.0, c.train.name.clone());
    let w = world(d)?;
    let job = Job {
        project: pid,
        train: c.train.clone(),
        trigger: "clear-failed".into(),
        version: None,
        ci_override: None,
        pinned: None,
    };
    let _guard = c
        .runner
        .lock(&job)
        .map_err(|_| Refusal::conflict("build in progress"))?;
    let marked_only = super::alerts::open_failure(&w, pid, &c.train.name).filter(|r| {
        matches!(
            r.outcome,
            Some(ReleaseOutcome::FailedBeforeUpload | ReleaseOutcome::Unconfirmed)
        )
    });
    let (target, observed, note) = if let Some(target) = marked_only {
        (
            target,
            "the owner cleared the failed build; nothing on GitHub was deleted",
            "the build is discarded; nothing on GitHub was deleted",
        )
    } else {
        let target = w
            .releases
            .values()
            .filter(|r| {
                r.project == pid
                    && r.train == c.train.name
                    && r.outcome == Some(ReleaseOutcome::FailedAfterUpload)
                    && r.visibility != ReleaseVisibility::Discarded
            })
            .max_by_key(|r| r.build)
            .ok_or_else(|| Refusal::conflict("no failed or unconfirmed build to clear"))?;
        match c.runner.provider.delete_draft(&target.tag, DeleteBy::Owner) {
            Ok(()) => {}
            // Gone already: the record catches up.
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Refusal::conflict(format!(
                    "the draft of {} was not deleted: {e}",
                    target.tag
                )))
            }
        }
        (
            target,
            "the owner cleared the failed build; its draft is deleted, its tag stays",
            "the draft is deleted and the tag stays; a retry starts a new build",
        )
    };
    c.runner
        .ledger
        .emit(EventKind::ReleaseVisibilityChanged {
            project: pid,
            train: c.train.name.clone(),
            build: target.build,
            visibility: ReleaseVisibility::Discarded,
            observed: observed.into(),
        })
        .map_err(|e| Refusal::new(500, e))?;
    d.release_cmds.forget(&key);
    Ok(json!({"ok": true, "build": target.build, "tag": target.tag, "note": note}))
}

/// The last refused or failed attempt of one train (`attempt`, or null), or of every train of
/// the project that has one (`attempts`).
pub fn last_attempt(d: &Arc<Daemon>, project: &str, train: Option<&str>) -> Out {
    let pid = project_of(d, project)?;
    let last = lock(&d.release_cmds.last);
    Ok(match train {
        Some(t) => json!({"train": t, "attempt": last.get(&(pid.0, t.to_string())).cloned()}),
        None => json!({
            "attempts": last
                .iter()
                .filter(|((p, _), _)| *p == pid.0)
                .map(|((_, t), v)| json!({"train": t, "attempt": v}))
                .collect::<Vec<_>>(),
        }),
    })
}

/// The protocol's `ReleaseCommand` as the HTTP call it stands for: method, path and body.
pub fn ws_call(
    action: &str,
    f: &WsFields,
) -> Result<(&'static str, String, Option<Value>), String> {
    let need_id = || {
        if f.id.trim().is_empty() {
            Err(format!("`{action}` needs the build's id or tag"))
        } else {
            Ok(f.id.trim().to_string())
        }
    };
    let need_plan = || {
        if f.plan.trim().is_empty() {
            Err(format!("`{action}` needs the plan's number"))
        } else {
            Ok(f.plan.trim().to_string())
        }
    };
    Ok(match action {
        "start" => (
            "POST",
            "/releases/start".into(),
            Some(json!({
                "project": f.project, "train": f.train, "version": f.version,
                "allow_empty": f.allow_empty, "dry_run": f.dry_run,
                "ci_override": f.ci_override,
            })),
        ),
        "night-first" | "night-skip" | "night-clear" => {
            let mut projects = f.projects.clone();
            if projects.is_empty() && !f.project.is_empty() {
                projects.push(f.project.clone());
            }
            (
                "POST",
                "/releases/night/request".into(),
                Some(json!({"request": &action[6..], "projects": projects})),
            )
        }
        "setup-start" | "setup-open" => (
            "POST",
            format!("/releases/setup/{}", &action[6..]),
            Some(json!({"project": f.project})),
        ),
        "cancel" | "retry" | "watch" => (
            "POST",
            format!("/releases/{}/{action}", enc(&need_id()?)),
            None,
        ),
        "clear-failed" => (
            "POST",
            "/releases/clear-failed".into(),
            Some(json!({"project": f.project, "train": f.train})),
        ),
        "last-attempt" => (
            "GET",
            format!(
                "/releases/last-attempt?project={}&train={}",
                enc(&f.project),
                enc(&f.train)
            ),
            None,
        ),
        // The notes text travels in `answer` and the force flag as `plan_action = "force"`, so
        // the protocol message has no field of its own for them.
        "notes-edit" => (
            "POST",
            format!("/releases/{}/notes-edit", enc(&need_id()?)),
            Some(json!({"text": f.text})),
        ),
        "notes-regenerate" => (
            "POST",
            format!("/releases/{}/notes-regenerate", enc(&need_id()?)),
            Some(json!({"force": f.force})),
        ),
        "plan-create" => (
            "POST",
            "/releases/plans".into(),
            Some(json!({
                "project": f.project, "train": f.train, "tasks": f.tasks,
                "version": f.version, "action": f.plan_action, "ci_override": f.ci_override,
            })),
        ),
        "plan-add" | "plan-drop" => (
            "POST",
            format!("/releases/plans/{}/{}", enc(&need_plan()?), &action[5..]),
            Some(json!({"tasks": f.tasks})),
        ),
        "plan-cancel" => (
            "POST",
            format!("/releases/plans/{}/cancel", enc(&need_plan()?)),
            None,
        ),
        "plan-answer" => (
            "POST",
            format!("/releases/plans/{}/answer", enc(&need_plan()?)),
            Some(json!({"answer": f.answer})),
        ),
        "plan-show" => (
            "GET",
            format!("/releases/plans/{}", enc(&need_plan()?)),
            None,
        ),
        "plan-list" => (
            "GET",
            format!(
                "/releases/plans?project={}&train={}",
                enc(&f.project),
                enc(&f.train)
            ),
            None,
        ),
        other => return Err(format!("no release command {other:?}")),
    })
}

/// The fields of a protocol release command, for [`ws_call`].
#[derive(Default)]
pub struct WsFields {
    pub project: String,
    pub train: String,
    pub version: String,
    pub id: String,
    pub allow_empty: bool,
    pub dry_run: bool,
    pub ci_override: String,
    pub tasks: Vec<u64>,
    /// The projects of the `night-*` actions, in the order asked.
    pub projects: Vec<String>,
    pub plan: String,
    pub answer: String,
    pub plan_action: String,
    /// The text of `notes-edit` (the protocol's `answer`).
    pub text: String,
    /// `notes-regenerate` may overwrite the owner's edit.
    pub force: bool,
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red_of(task: u64) -> mason_store::BaseRedWait {
        mason_store::BaseRedWait {
            task,
            suite: "exit-scripts".into(),
            kind: "nameless".into(),
            first_error: String::new(),
            base: "abc".into(),
            text: String::new(),
            at_ms: 1,
        }
    }

    fn world_of(tasks: &[(u64, u64, State)]) -> World {
        let mut w = World::new();
        for &(id, project, state) in tasks {
            w.tasks.insert(
                TaskId(id),
                Task {
                    id: TaskId(id),
                    project: ProjectId(project),
                    title: String::new(),
                    body: String::new(),
                    priority: Priority::Normal,
                    trust: TrustSource::Owner,
                    enqueued_at: Timestamp(0),
                    state_entered_at: Timestamp(0),
                    state,
                    activity: Activity::Idle,
                    landed: None,
                    explored: false,
                    blockers: Default::default(),
                    needed: Default::default(),
                    not_before: None,
                    paused: false,
                    failures: 0,
                    attempts: Default::default(),
                    decision: None,
                    cancel_keeps_branch: false,
                    failure: None,
                    failure_class: None,
                    failure_cause: None,
                    def: String::new(),
                    step: String::new(),
                    step_attempts: Default::default(),
                    route: None,
                    explore_returns: 0,
                    approved: false,
                    approved_text: None,
                    force_explore: false,
                    refine: None,
                    split_into: vec![],
                    started_at: None,
                    state_log: vec![],
                },
            );
        }
        w
    }

    #[test]
    fn a_base_red_row_of_a_canceled_task_does_not_make_the_base_red() {
        let w = world_of(&[(7, 1, State::Canceled)]);
        assert!(!live_base_red(&[red_of(7)], &w, ProjectId(1)));
    }

    #[test]
    fn a_base_red_row_of_a_landed_task_does_not_make_the_base_red() {
        let w = world_of(&[(7, 1, State::Landed)]);
        assert!(!live_base_red(&[red_of(7)], &w, ProjectId(1)));
    }

    #[test]
    fn a_base_red_row_of_a_live_task_of_the_project_makes_the_base_red() {
        let w = world_of(&[(7, 1, State::Testing)]);
        assert!(live_base_red(&[red_of(7)], &w, ProjectId(1)));
    }

    #[test]
    fn a_base_red_row_of_a_live_task_of_another_project_does_not() {
        let w = world_of(&[(7, 2, State::Testing)]);
        assert!(!live_base_red(&[red_of(7)], &w, ProjectId(1)));
    }

    #[test]
    fn a_base_red_row_of_an_unknown_task_does_not() {
        let w = world_of(&[(7, 1, State::Testing)]);
        assert!(!live_base_red(&[red_of(99)], &w, ProjectId(1)));
    }

    #[test]
    fn a_dead_row_beside_a_live_one_still_leaves_the_base_red() {
        let w = world_of(&[(7, 1, State::Canceled), (8, 1, State::Testing)]);
        assert!(live_base_red(&[red_of(7), red_of(8)], &w, ProjectId(1)));
    }

    #[test]
    fn the_notes_commands_are_the_same_calls_as_the_routes() {
        let f = WsFields {
            id: "7".into(),
            text: "Words".into(),
            force: true,
            ..Default::default()
        };
        let (m, p, b) = ws_call("notes-edit", &f).unwrap();
        assert_eq!(
            (m, p.as_str(), b),
            (
                "POST",
                "/releases/7/notes-edit",
                Some(json!({"text": "Words"}))
            )
        );
        let (m, p, b) = ws_call("notes-regenerate", &f).unwrap();
        assert_eq!(
            (m, p.as_str(), b),
            (
                "POST",
                "/releases/7/notes-regenerate",
                Some(json!({"force": true}))
            )
        );
        assert!(ws_call("notes-edit", &WsFields::default()).is_err());
    }

    #[test]
    fn a_protocol_command_is_the_http_call() {
        let f = WsFields {
            project: "star".into(),
            id: "v1.0.0-2".into(),
            ..Default::default()
        };
        let (m, p, b) = ws_call("cancel", &f).unwrap();
        assert_eq!(
            (m, p.as_str(), b),
            ("POST", "/releases/v1.0.0-2/cancel", None)
        );
        let (m, p, b) = ws_call("start", &f).unwrap();
        assert_eq!((m, p.as_str()), ("POST", "/releases/start"));
        assert_eq!(b.unwrap()["project"], "star");
        assert!(ws_call("retry", &WsFields::default()).is_err());
        assert!(ws_call("publish", &f).is_err());
        let f = WsFields {
            plan: "3".into(),
            tasks: vec![4, 5],
            answer: "build".into(),
            ..Default::default()
        };
        let (m, p, b) = ws_call("plan-drop", &f).unwrap();
        assert_eq!(
            (m, p.as_str(), b),
            (
                "POST",
                "/releases/plans/3/drop",
                Some(json!({"tasks": [4, 5]}))
            )
        );
        let (_, p, b) = ws_call("plan-answer", &f).unwrap();
        assert_eq!(p, "/releases/plans/3/answer");
        assert_eq!(b.unwrap()["answer"], "build");
        assert!(ws_call("plan-show", &WsFields::default()).is_err());
    }

    #[test]
    fn a_refusal_body_carries_the_reason_and_what_it_cost() {
        let mut r = Refusal::conflict("CI not green on abc123");
        r.extra = json!({"build": 4});
        let b = r.body();
        assert_eq!(b["error"], "CI not green on abc123");
        assert_eq!(b["build"], 4);
    }

    #[test]
    fn the_start_request_reads_blank_as_absent() {
        let r = StartReq::from_json(&json!({"project": "p", "version": " ", "train": "t"}));
        assert_eq!((r.version, r.train.as_deref()), (None, Some("t")));
    }
}
