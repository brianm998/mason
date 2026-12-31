// SPDX-License-Identifier: GPL-3.0-or-later

//! Release accounting (#1686): for each train, what has landed since its last public release
//! and since its last build, what is in flight, and what waits on a person. The rules are
//! `mason_releases::accounting`; this module gathers the git history, the tasks and the
//! decision cards, and keeps the answer in a snapshot.
//!
//! The snapshot is recomputed on a pool thread after a land, a task-state or a visibility
//! event (`on_event`, called from `Daemon::emit`). A view reads the snapshot and nothing
//! else, so no git work runs while a view is built or on the emit path. Bursts of events
//! coalesce into one more run.
//!
//! A merge maps to its task through its subject (`Merge branch 'mason/<project>/tNNNN'`).
//! A commit that is not such a merge is listed under "no task". The `train:` key of a task
//! body's front matter is not persisted anywhere yet, so it is not read: a task is placed by
//! its plan's file list, then its branch diff, and counts for every train when neither says.
//! Owner-action tasks (#1694) have no source in this repository yet: `owner_action_tasks`
//! returns none.

use super::version::config_of;
use super::Missing;
use crate::config::ProjectCfg;
use crate::Daemon;
use mason_core::*;
use mason_engine::World;
use mason_landing::git;
use mason_releases::accounting::{self as acct, Account, Commit, Group, Placement, Pred, Waiter};
use mason_releases::{plan, Facts, Record};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// One train's numbers with the tags they count from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snap {
    pub public_tag: Option<String>,
    pub build_tag: Option<String>,
    pub account: Account,
    /// The version plan from the local tags and the base commit's files (no remote, no hook),
    /// for the Releases view's next build. `None` when it could not be read.
    pub plan: Option<mason_releases::Plan>,
}

/// One project's trains, or why they could not be worked out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectSnap {
    pub trains: BTreeMap<String, Snap>,
    pub error: Option<String>,
    /// Download numbers for the Releases card and the Release page (release-downloads D4);
    /// `None` when the project has no GitHub repo.
    pub downloads: Option<super::downloads::Numbers>,
    /// The project's release tags, oldest first (the LANDED view's groups).
    pub releases: Vec<ReleaseTag>,
    /// For each task whose merge is in a release tag's history, the oldest such tag.
    pub task_release: BTreeMap<u64, String>,
}

/// One release tag of a project, as the LANDED view names it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseTag {
    pub tag: String,
    /// The build's version, or the tag when it has none.
    pub release: String,
    pub released_ms: u64,
}

#[derive(Default)]
pub struct Accounts {
    snap: Mutex<BTreeMap<String, ProjectSnap>>,
    dirty: AtomicBool,
    running: AtomicBool,
    /// Held while a run reads the world and stores its snapshots, so an older run cannot
    /// overwrite a newer one.
    refresh_lock: Mutex<()>,
}

impl Accounts {
    /// Keep `snap` as `project`'s numbers until the next refresh.
    pub fn put(&self, project: &str, snap: ProjectSnap) {
        self.snap
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(project.to_string(), snap);
    }

    /// Hold off refreshes while the guard lives (a test's way to look at the state before the
    /// first refresh).
    pub fn pause(&self) -> std::sync::MutexGuard<'_, ()> {
        self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forget every snapshot: the state is "not read yet" again until the next refresh.
    pub fn forget_all(&self) {
        self.snap.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn get(&self, project: &str) -> Option<ProjectSnap> {
        self.snap
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(project)
            .cloned()
    }
}

/// Does this event change what the numbers say?
pub fn wants(k: &EventKind) -> bool {
    !matches!(
        k,
        EventKind::Tick
            | EventKind::WaitStarted { .. }
            | EventKind::WaitEnded { .. }
            | EventKind::Paused { .. }
            | EventKind::Resumed { .. }
            | EventKind::Repinned { .. }
            | EventKind::TrackerEdited { .. }
            | EventKind::ReleaseCiOverrideRecorded { .. }
            | EventKind::ReleaseStepStarted { .. }
            | EventKind::ReleaseStepDone { .. }
            | EventKind::ReleaseStepFailed { .. }
            | EventKind::ReleaseStepSkipped { .. }
            | EventKind::ReleaseProviderRunAttached { .. }
            | EventKind::ReleaseArtifactRecorded { .. }
            | EventKind::ReleaseNotesDrafted { .. }
            | EventKind::ReleaseNotesEdited { .. }
            | EventKind::ReleaseNotesRecorded { .. }
            | EventKind::ReleaseNotesStale { .. }
    )
}

/// Called from `Daemon::emit` after the event is stored. Queues a recompute on the view
/// pool and returns at once.
pub fn on_event(d: &Arc<Daemon>, k: &EventKind) {
    if !wants(k) {
        return;
    }
    schedule(d);
}

/// Ask for a recompute. If one is running it goes round again when it ends.
pub fn schedule(d: &Arc<Daemon>) {
    let a = d.release_accounts();
    a.dirty.store(true, Ordering::SeqCst);
    if a.running.swap(true, Ordering::SeqCst) {
        return;
    }
    let d2 = d.clone();
    let queued = d.view_pool.spawn(move || {
        let a = d2.release_accounts();
        while a.dirty.swap(false, Ordering::SeqCst) {
            // Not something a person waits for: it leaves the views' connections alone.
            mason_store::in_background(|| refresh(&d2));
        }
        a.running.store(false, Ordering::SeqCst);
        // An event that came between the last check and the store.
        if a.dirty.load(Ordering::SeqCst) {
            schedule(&d2);
        }
    });
    if queued.is_err() {
        a.running.store(false, Ordering::SeqCst);
    }
}

/// Recompute every project's snapshot now (what the worker runs).
pub fn refresh(d: &Daemon) {
    let _run = d
        .release_accounts()
        .refresh_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // No project has a release.toml: nothing to count, and no reason to touch the store. Every
    // project's state is now known all the same: it has no release.toml.
    if !d.projects().values().any(|p| config_of(p).is_ok())
        && crate::release_downloads::release_repos(d).is_empty()
    {
        let mut m = d
            .release_accounts()
            .snap
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for p in d.projects().values() {
            m.entry(p.id.clone()).or_default();
        }
        return;
    }
    let Ok(w) = d.world() else { return };
    for (pid, p) in d.projects() {
        let mut snap = match project_snap(d, &w, pid, p) {
            Ok(s) => s,
            Err(e) => ProjectSnap {
                trains: BTreeMap::new(),
                error: Some(e),
                ..Default::default()
            },
        };
        snap.downloads = super::downloads::numbers(d, &p.id);
        d.release_accounts()
            .snap
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(p.id.clone(), snap);
    }
}

/// Tasks whose next move is the owner's own work (#1694). No source exists yet.
pub fn owner_action_tasks(_d: &Daemon, _pid: ProjectId) -> BTreeSet<u64> {
    BTreeSet::new()
}

fn project_snap(
    d: &Daemon,
    w: &World,
    pid: ProjectId,
    p: &ProjectCfg,
) -> Result<ProjectSnap, String> {
    let cfg = match config_of(p) {
        Ok(c) => c,
        // No release.toml: the project has no trains and nothing to count.
        Err(_) => return Ok(ProjectSnap::default()),
    };
    let tags = local_tags(p)?;
    let (releases, task_release) = release_membership(w, pid, p, &tags);
    let (preds, waiters) = open_tasks(d, w, pid, p);
    let mut out = ProjectSnap {
        releases,
        task_release,
        ..Default::default()
    };
    for t in &cfg.trains {
        let records: Vec<&BuildRecord> = w
            .releases
            .values()
            .filter(|r| r.project == pid && r.train == t.name)
            .collect();
        let facts = facts_of(&records, &tags);
        let public_tag = plan(t, &facts).last_public.map(|e| e.tag);
        let build_tag = records
            .iter()
            .filter(|r| {
                !matches!(
                    r.visibility,
                    ReleaseVisibility::Discarded | ReleaseVisibility::Failed
                )
            })
            .max_by_key(|r| r.id)
            .map(|r| r.tag.clone());
        let view_plan = super::version::plan_local(&facts, p, t, crate::daemon::now_ms());
        let public_rec = records
            .iter()
            .filter(|r| {
                matches!(
                    r.visibility,
                    ReleaseVisibility::Public | ReleaseVisibility::Superseded
                )
            })
            .max_by_key(|r| r.id);
        let build_rec = records
            .iter()
            .filter(|r| {
                !matches!(
                    r.visibility,
                    ReleaseVisibility::Discarded | ReleaseVisibility::Failed
                )
            })
            .max_by_key(|r| r.id);
        // A draft's tag does not exist until it is published: count from the commit the
        // build was made from instead of from the start of history.
        let public_start = match public_tag.as_deref() {
            Some(t) if git::rev_parse(&p.path, t).is_ok() => Some(t.to_string()),
            _ => public_rec.map(|r| r.base_sha.clone()),
        };
        let build_start = build_rec.map(|r| {
            if git::rev_parse(&p.path, &r.tag).is_ok() {
                r.tag.clone()
            } else {
                r.base_sha.clone()
            }
        });
        let since_public = commits_since_strict(p, public_start.as_deref())?;
        let since_build = commits_since_strict(p, build_start.as_deref())?;
        let account = acct::account(t, &since_public, &since_build, &preds, &waiters);
        out.trains.insert(
            t.name.clone(),
            Snap {
                public_tag,
                build_tag,
                account,
                plan: view_plan,
            },
        );
    }
    Ok(out)
}

/// The project's release tags, oldest first, and for each task whose merge a tag's history
/// holds, the oldest tag that does. Each tag is read only back to the one before it.
fn release_membership(
    w: &World,
    pid: ProjectId,
    p: &ProjectCfg,
    tags: &[String],
) -> (Vec<ReleaseTag>, BTreeMap<u64, String>) {
    let mut records: Vec<&BuildRecord> = w
        .releases
        .values()
        .filter(|r| {
            r.project == pid
                && !matches!(
                    r.visibility,
                    ReleaseVisibility::Discarded | ReleaseVisibility::Failed
                )
                && tags.contains(&r.tag)
        })
        .collect();
    records.sort_by_key(|r| r.id);
    let commits = tag_commits(p);
    let mut releases: Vec<ReleaseTag> = vec![];
    let mut member: BTreeMap<u64, String> = BTreeMap::new();
    for r in records {
        if releases.iter().any(|x| x.tag == r.tag) {
            continue;
        }
        let range = match releases.last() {
            Some(prev) => format!("{}..{}", prev.tag, r.tag),
            None => r.tag.clone(),
        };
        let resolved = commits.as_ref().and_then(|m| {
            let end = m.get(&r.tag)?;
            Some(match releases.last() {
                Some(prev) => format!("{}..{end}", m.get(&prev.tag)?),
                None => end.clone(),
            })
        });
        if let Some(ids) = range_task_ids(p, &range, resolved) {
            for t in ids.iter() {
                member.entry(*t).or_insert_with(|| r.tag.clone());
            }
        }
        releases.push(ReleaseTag {
            tag: r.tag.clone(),
            release: if r.version.is_empty() {
                r.tag.clone()
            } else {
                r.version.clone()
            },
            released_ms: r.created_at.0,
        });
    }
    (releases, member)
}

/// The version facts of one train from the local tags and its records (what the snapshot and
/// the release notes both count the last public build from).
pub(super) fn facts_of(records: &[&BuildRecord], tags: &[String]) -> Facts {
    Facts {
        remote_tags: tags.to_vec(),
        local_tags: tags.to_vec(),
        records: records
            .iter()
            .map(|r| Record {
                tag: r.tag.clone(),
                version: r.version.clone(),
                build: r.build,
                public: matches!(
                    r.visibility,
                    ReleaseVisibility::Public | ReleaseVisibility::Superseded
                ),
            })
            .collect(),
        ..Default::default()
    }
}

/// The local tags of the project's repository.
pub(super) fn local_tags(p: &ProjectCfg) -> Result<Vec<String>, String> {
    let local = git::run(&p.path, &["tag", "--list"]).map_err(|e| e.to_string())?;
    Ok(local
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

/// Like `commits_range` up to the base ref, but a start that was given and does not resolve is
/// an error, never "all of history".
fn commits_since_strict(p: &ProjectCfg, start: Option<&str>) -> Result<Vec<Commit>, String> {
    if let Some(s) = start {
        if git::rev_parse(&p.path, s).is_err() {
            return Err(format!("the start `{s}` is not in the repository"));
        }
    }
    commits_range(p, start, &p.base_ref())
}

/// What `commits_range` and `release_membership` remember between passes, so a pass whose git
/// inputs (the resolved start and end commits) did not change runs no `git log`.
type RangeKey = (std::path::PathBuf, Option<String>);

#[derive(Default)]
struct GitCache {
    /// (repository, start commit) -> (end commit, the commits `start..end` then).
    ranges: BTreeMap<RangeKey, (String, Arc<Vec<Commit>>)>,
    /// (repository, resolved range) -> the first task id of each first-parent subject.
    members: BTreeMap<(std::path::PathBuf, String), Arc<Vec<u64>>>,
    /// (repository, base commit, branch commit) -> the files `base...branch` changes.
    diffs: BTreeMap<(std::path::PathBuf, String, String), Arc<Vec<String>>>,
}

/// More than this many entries and the cache starts over (old tags leave stale entries).
const GIT_CACHE_MAX: usize = 128;

static GIT_CACHE: Mutex<Option<GitCache>> = Mutex::new(None);

fn with_cache<R>(f: impl FnOnce(&mut GitCache) -> R) -> R {
    let mut g = GIT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let c = g.get_or_insert_with(Default::default);
    if c.ranges.len() > GIT_CACHE_MAX
        || c.members.len() > GIT_CACHE_MAX
        || c.diffs.len() > GIT_CACHE_MAX
    {
        *c = GitCache::default();
    }
    f(c)
}

/// How many `git log` runs the two readers made per repository (a test reads it).
#[cfg(test)]
static LOG_RUNS: Mutex<BTreeMap<std::path::PathBuf, usize>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
fn count_log_run(p: &ProjectCfg) {
    *LOG_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(p.path.clone())
        .or_default() += 1;
}

#[cfg(not(test))]
fn count_log_run(_p: &ProjectCfg) {}

/// The first-parent commits of `<tag>..<end>`, newest first, each with its files and task.
/// A start the repository does not have starts the range at the root. The result is kept by
/// the resolved start and end commits; when only the end moved forward along its first-parent
/// line, only the new commits are read.
pub(crate) fn commits_range(
    p: &ProjectCfg,
    tag: Option<&str>,
    end: &str,
) -> Result<Vec<Commit>, String> {
    let start = tag.and_then(|t| git::rev_parse(&p.path, t).ok());
    let Ok(end_sha) = git::rev_parse(&p.path, end) else {
        // Not a commit: let the log say why.
        return log_range(p, start.as_deref(), end);
    };
    let key = (p.path.clone(), start.clone());
    let cached = with_cache(|c| c.ranges.get(&key).cloned());
    if let Some((old_end, old)) = &cached {
        if *old_end == end_sha {
            return Ok((**old).clone());
        }
    }
    let merged = cached
        .as_ref()
        .and_then(|(old_end, old)| extend_range(p, start.as_deref(), old_end, &end_sha, old));
    let list = match merged {
        Some(v) => v,
        None => log_range(p, start.as_deref(), &end_sha)?,
    };
    let arc = Arc::new(list);
    with_cache(|c| c.ranges.insert(key, (end_sha, arc.clone())));
    Ok((*arc).clone())
}

/// `start..end` (or all of `end`) from git.
fn log_range(p: &ProjectCfg, start: Option<&str>, end: &str) -> Result<Vec<Commit>, String> {
    count_log_run(p);
    let range = match start {
        Some(s) => format!("{s}..{end}"),
        None => end.to_string(),
    };
    let out = git::run(
        &p.path,
        &[
            "-c",
            "core.quotepath=off",
            "log",
            "--first-parent",
            "-m",
            "--name-only",
            "--format=%x01%H%x09%s",
            &range,
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(parse_log(&out))
}

/// The list for `start..new_end` from the one for `start..old_end`, when `old_end` is on
/// `new_end`'s first-parent line and `start` is behind `old_end`; `None` when that does not
/// hold (the caller reads the whole range).
fn extend_range(
    p: &ProjectCfg,
    start: Option<&str>,
    old_end: &str,
    new_end: &str,
    old: &[Commit],
) -> Option<Vec<Commit>> {
    if let Some(s) = start {
        if !git::ok(&p.path, &["merge-base", "--is-ancestor", s, old_end]) {
            return None;
        }
    }
    let mut fresh = log_range(p, Some(old_end), new_end).ok()?;
    // The oldest new commit must sit directly on the old end.
    let oldest = fresh.last()?;
    let parent = git::rev_parse(&p.path, &format!("{}^", oldest.sha)).ok()?;
    if parent != old_end {
        return None;
    }
    fresh.extend(old.iter().cloned());
    Some(fresh)
}

/// The commit each local tag points at (one git run), or `None` when it cannot be read.
fn tag_commits(p: &ProjectCfg) -> Option<BTreeMap<String, String>> {
    let out = git::run(
        &p.path,
        &[
            "for-each-ref",
            "--format=%(refname) %(*objectname) %(objectname)",
            "refs/tags",
        ],
    )
    .ok()?;
    let mut m = BTreeMap::new();
    for l in out.lines() {
        let mut it = l.split(' ');
        let name = it.next()?.strip_prefix("refs/tags/")?;
        let peeled = it.next()?;
        let direct = it.next()?;
        let sha = if peeled.is_empty() { direct } else { peeled };
        m.insert(name.to_string(), sha.to_string());
    }
    Some(m)
}

/// The first task id of each first-parent subject in `range`, kept by the resolved range.
fn range_task_ids(p: &ProjectCfg, range: &str, resolved: Option<String>) -> Option<Arc<Vec<u64>>> {
    let key = resolved.map(|r| (p.path.clone(), r));
    if let Some(k) = &key {
        if let Some(v) = with_cache(|c| c.members.get(k).cloned()) {
            return Some(v);
        }
    }
    count_log_run(p);
    let out = git::run(&p.path, &["log", "--first-parent", "--format=%s", range]).ok()?;
    let ids: Arc<Vec<u64>> = Arc::new(
        out.lines()
            .filter_map(|s| crate::update_plan::task_ids_in(s).first().copied())
            .collect(),
    );
    if let Some(k) = key {
        with_cache(|c| c.members.insert(k, ids.clone()));
    }
    Some(ids)
}

/// Parse `git log --name-only` with the header `\x01<sha>\t<subject>`.
pub fn parse_log(out: &str) -> Vec<Commit> {
    let mut v: Vec<Commit> = vec![];
    for chunk in out.split('\u{1}').filter(|c| !c.trim().is_empty()) {
        let mut lines = chunk.lines();
        let head = lines.next().unwrap_or("");
        let (sha, subject) = head.split_once('\t').unwrap_or((head, ""));
        let files: Vec<String> = lines
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        let task = crate::update_plan::task_ids_in(subject).first().copied();
        match v.last_mut() {
            // A merge listed once per parent: one commit.
            Some(c) if c.sha == sha => {
                for f in files {
                    if !c.files.contains(&f) {
                        c.files.push(f);
                    }
                }
            }
            _ => v.push(Commit {
                sha: sha.to_string(),
                subject: subject.to_string(),
                files,
                task,
            }),
        }
    }
    v
}

/// The unlanded tasks that block `t`, nearest first, through blockers of blockers.
fn chain_of(w: &World, t: &Task) -> Vec<u64> {
    let mut seen: BTreeSet<TaskId> = BTreeSet::new();
    let mut order = vec![];
    let mut todo: Vec<TaskId> = t.blockers.iter().copied().collect();
    while !todo.is_empty() {
        let mut next = vec![];
        for b in todo {
            let Some(x) = w.tasks.get(&b) else { continue };
            if x.state.is_terminal() || !seen.insert(b) {
                continue;
            }
            order.push(b.0);
            next.extend(x.blockers.iter().copied());
        }
        todo = next;
    }
    order
}

fn placement(d: &Daemon, p: &ProjectCfg, t: &Task) -> Placement {
    let files = std::fs::read_to_string(d.task_dir(t.id).join("plan.json"))
        .map(|s| crate::file_hold::plan_files(&s))
        .unwrap_or_default();
    if !files.is_empty() {
        return Placement {
            files,
            branch_files: vec![],
        };
    }
    // Only a task that has started developing has a branch to read; the others cost no git run.
    let has_branch = matches!(
        t.state,
        State::Developing | State::Testing | State::Review | State::Landing | State::NeedsAttention
    );
    if !has_branch {
        return Placement::default();
    }
    let branch_files = branch_files(p, &p.base_ref(), &p.branch(t.id.0));
    Placement {
        files: vec![],
        branch_files,
    }
}

/// The files `base...branch` changes, kept by the two resolved commits (one `rev-parse`);
/// empty when the diff cannot be read.
pub(super) fn branch_files(p: &ProjectCfg, base: &str, branch: &str) -> Vec<String> {
    let shas = git::run(&p.path, &["rev-parse", base, branch])
        .ok()
        .map(|o| o.lines().map(String::from).collect::<Vec<_>>())
        .filter(|v| v.len() == 2);
    let key = shas.map(|v| (p.path.clone(), v[0].clone(), v[1].clone()));
    if let Some(k) = &key {
        if let Some(v) = with_cache(|c| c.diffs.get(k).cloned()) {
            return (*v).clone();
        }
    }
    count_log_run(p);
    let range = format!("{base}...{branch}");
    let Ok(out) = git::run(&p.path, &["diff", "--name-only", &range]) else {
        return vec![];
    };
    let files: Arc<Vec<String>> = Arc::new(out.lines().map(String::from).collect());
    if let Some(k) = key {
        with_cache(|c| c.diffs.insert(k, files.clone()));
    }
    (*files).clone()
}

/// The group a task waits in, if it waits on a person. First match wins.
fn group_of(
    w: &World,
    t: &Task,
    owner_action: &BTreeSet<u64>,
    answered: &crate::deferred::Waits,
) -> Option<Group> {
    // The owner has answered: it is held behind other tasks, not waiting on a person.
    if t.state == State::NeedsAttention && answered.contains_key(&t.id.0) {
        return Some(Group::Held);
    }
    let open_card = w
        .decisions
        .values()
        .any(|x| x.task == t.id && x.answer.is_none());
    // A task that asked a question is in NeedsAttention too; the card is the more exact reason.
    if open_card {
        Some(Group::Decision)
    } else if t.state == State::NeedsAttention {
        Some(Group::NeedsAttention)
    } else if t.state == State::Proposed {
        Some(Group::Proposed)
    } else if owner_action.contains(&t.id.0) {
        Some(Group::OwnerAction)
    } else if matches!(&t.activity, Activity::Held(b) if !b.is_empty())
        || (t.state == State::Queued && !chain_of(w, t).is_empty())
    {
        Some(Group::Held)
    } else {
        None
    }
}

/// The open tasks of the project: those moving (in flight) and those waiting on a person.
fn open_tasks(d: &Daemon, w: &World, pid: ProjectId, p: &ProjectCfg) -> (Vec<Pred>, Vec<Waiter>) {
    let owner = owner_action_tasks(d, pid);
    let answered = crate::deferred::waits(d, w);
    let (mut preds, mut waiters) = (vec![], vec![]);
    for t in w.tasks.values().filter(|t| t.project == pid) {
        if t.state.is_terminal() || matches!(t.state, State::Failed | State::Deferred) {
            continue;
        }
        let placement = placement(d, p, t);
        match group_of(w, t, &owner, &answered) {
            Some(group) => waiters.push(Waiter {
                task: t.id.0,
                group,
                chain: answered
                    .get(&t.id.0)
                    .filter(|_| t.state == State::NeedsAttention)
                    .map_or_else(|| chain_of(w, t), |a| a.tasks.clone()),
                placement,
            }),
            None => preds.push(Pred {
                task: t.id.0,
                placement,
            }),
        }
    }
    (preds, waiters)
}

fn landed_json(tag: &Option<String>, l: &mason_releases::accounting::Landed) -> Value {
    json!({
        "since": tag,
        "count": l.tasks.len() + l.untasked.len(),
        "tasks": l.tasks,
        "untasked": l.untasked,
    })
}

fn train_json(name: &str, s: &Snap) -> Value {
    let a = &s.account;
    json!({
        "train": name,
        "since_public": landed_json(&s.public_tag, &a.since_public),
        "since_build": landed_json(&s.build_tag, &a.since_build),
        "in_flight": a.in_flight,
        "waiting": a.waiting.iter().map(|x| json!({
            "task": x.task, "group": x.group.name(), "chain": x.chain,
        })).collect::<Vec<_>>(),
    })
}

/// The numbers of one project, read from the snapshot. `train` narrows them to one.
pub fn accounting_json(
    d: &Daemon,
    project: &str,
    train: Option<&str>,
) -> Result<Value, super::version::Error> {
    use super::version::Error;
    if d.project_id_by_name(project).is_none() {
        return Err(Missing::Project(project.to_string()).into());
    }
    let snap = d
        .release_accounts()
        .get(project)
        .ok_or_else(|| Error::Cannot("the numbers have not been worked out yet".into()))?;
    if let Some(e) = snap.error {
        return Err(Error::Cannot(e));
    }
    if let Some(t) = train {
        if !snap.trains.contains_key(t) {
            return Err(Missing::Train(t.to_string()).into());
        }
    }
    let trains: Vec<Value> = snap
        .trains
        .iter()
        .filter(|(n, _)| train.is_none_or(|t| t == n.as_str()))
        .map(|(n, s)| train_json(n, s))
        .collect();
    Ok(json!({"project": project, "trains": trains}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn sh(dir: &Path, args: &[&str]) -> String {
        git::run(dir, args).unwrap_or_else(|e| panic!("{args:?}: {e}"))
    }

    fn proj(dir: &Path) -> ProjectCfg {
        let text = format!(
            "path = \"{}\"\nbase = \"main\"\ntest = \"true\"\n",
            dir.display()
        );
        crate::config::parse_project("acct", &text).unwrap()
    }

    fn land(dir: &Path, n: u32) {
        std::fs::write(dir.join(format!("f{n}.txt")), n.to_string()).unwrap();
        sh(dir, &["add", "."]);
        sh(
            dir,
            &[
                "commit",
                "-q",
                "-m",
                &format!("Merge branch 'mason/acct/t{n}'"),
            ],
        );
    }

    fn repo() -> (tempfile::TempDir, ProjectCfg) {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().canonicalize().unwrap();
        sh(&dir, &["init", "-q", "-b", "main"]);
        for n in 1..=3 {
            land(&dir, n);
        }
        (t, proj(&dir))
    }

    fn runs(p: &ProjectCfg) -> usize {
        LOG_RUNS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&p.path)
            .copied()
            .unwrap_or(0)
    }

    #[test]
    fn an_unchanged_tip_and_tags_run_git_log_once() {
        let (_t, p) = repo();
        sh(&p.path, &["tag", "v1", "HEAD~1"]);
        let first = commits_range(&p, Some("v1"), "main").unwrap();
        assert_eq!(first.len(), 1);
        let after_first = runs(&p);
        for _ in 0..5 {
            assert_eq!(commits_range(&p, Some("v1"), "main").unwrap(), first);
            commits_range(&p, None, "main").unwrap();
        }
        // One more for the untagged range, once.
        assert_eq!(runs(&p), after_first + 1);
    }

    #[test]
    fn a_moved_tip_reads_only_the_new_commits_and_matches_a_full_read() {
        let (_t, p) = repo();
        sh(&p.path, &["tag", "v1", "HEAD~2"]);
        commits_range(&p, Some("v1"), "main").unwrap();
        commits_range(&p, None, "main").unwrap();
        land(&p.path, 4);
        land(&p.path, 5);
        let before = runs(&p);
        let got = commits_range(&p, Some("v1"), "main").unwrap();
        // One log, of the two new commits.
        assert_eq!(runs(&p), before + 1);
        let end = sh(&p.path, &["rev-parse", "main"]);
        let start = sh(&p.path, &["rev-parse", "v1"]);
        assert_eq!(got, log_range(&p, Some(&start), &end).unwrap());
        assert_eq!(got.len(), 4);
        let all = commits_range(&p, None, "main").unwrap();
        assert_eq!(all, log_range(&p, None, &end).unwrap());
        assert_eq!(all.len(), 5);
    }

    #[test]
    fn a_rewound_or_diverged_end_is_read_in_full() {
        let (_t, p) = repo();
        commits_range(&p, None, "main").unwrap();
        sh(&p.path, &["reset", "-q", "--hard", "HEAD~1"]);
        land(&p.path, 9);
        let got = commits_range(&p, None, "main").unwrap();
        let end = sh(&p.path, &["rev-parse", "main"]);
        assert_eq!(got, log_range(&p, None, &end).unwrap());
        assert_eq!(
            got.iter().map(|c| c.task).collect::<Vec<_>>(),
            [Some(9), Some(2), Some(1)]
        );
    }

    #[test]
    fn a_new_or_moved_tag_invalidates() {
        let (_t, p) = repo();
        sh(&p.path, &["tag", "v1", "HEAD~2"]);
        assert_eq!(commits_range(&p, Some("v1"), "main").unwrap().len(), 2);
        sh(&p.path, &["tag", "-f", "v1", "HEAD~1"]);
        assert_eq!(commits_range(&p, Some("v1"), "main").unwrap().len(), 1);
        sh(&p.path, &["tag", "v2", "HEAD"]);
        assert_eq!(commits_range(&p, Some("v2"), "main").unwrap().len(), 0);
        // A tag the repository does not have starts at the root.
        assert_eq!(commits_range(&p, Some("nope"), "main").unwrap().len(), 3);
    }

    #[test]
    fn release_membership_reads_each_tag_range_once_until_a_tag_moves() {
        let (_t, p) = repo();
        sh(&p.path, &["tag", "-a", "-m", "one", "v1", "HEAD~1"]);
        let tags = local_tags(&p).unwrap();
        let w = World::default();
        let (_, m0) = release_membership(&w, ProjectId(1), &p, &tags);
        assert!(m0.is_empty());
        // The range reader itself: the same resolved range is not read twice.
        let m = tag_commits(&p).unwrap();
        assert_eq!(m["v1"], sh(&p.path, &["rev-parse", "v1^{commit}"]));
        let r = m["v1"].clone();
        let a = range_task_ids(&p, "v1", Some(r.clone())).unwrap();
        let before = runs(&p);
        let b = range_task_ids(&p, "v1", Some(r)).unwrap();
        assert_eq!(runs(&p), before);
        assert_eq!(*a, vec![2, 1]);
        assert_eq!(a, b);
    }

    #[test]
    fn a_repeat_pass_does_not_rerun_the_branch_diff_until_a_tip_moves() {
        let (_t, p) = repo();
        sh(&p.path, &["checkout", "-q", "-b", "work"]);
        land(&p.path, 7);
        sh(&p.path, &["checkout", "-q", "main"]);
        let first = branch_files(&p, "main", "work");
        assert_eq!(first, vec!["f7.txt".to_string()]);
        let before = runs(&p);
        for _ in 0..4 {
            assert_eq!(branch_files(&p, "main", "work"), first);
        }
        assert_eq!(runs(&p), before);
        // The branch moves: read again.
        sh(&p.path, &["checkout", "-q", "work"]);
        land(&p.path, 8);
        sh(&p.path, &["checkout", "-q", "main"]);
        assert_eq!(branch_files(&p, "main", "work"), ["f7.txt", "f8.txt"]);
        assert_eq!(runs(&p), before + 1);
        // A branch that does not exist: no files, no panic.
        assert!(branch_files(&p, "main", "nope").is_empty());
    }
}
