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
}

impl Accounts {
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

/// Called from `Daemon::emit` after the event is stored. Queues a recompute on the blocking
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
            refresh(&d2);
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
    // No project has a release.toml: nothing to count, and no reason to touch the store.
    if !d.projects().values().any(|p| config_of(p).is_ok())
        && crate::release_downloads::release_repos(d).is_empty()
    {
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
        let since_public = commits_since(p, public_tag.as_deref())?;
        let since_build = commits_since(p, build_tag.as_deref())?;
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
        if let Ok(out) = git::run(&p.path, &["log", "--first-parent", "--format=%s", &range]) {
            for subject in out.lines() {
                if let Some(t) = crate::update_plan::task_ids_in(subject).first() {
                    member.entry(*t).or_insert_with(|| r.tag.clone());
                }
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

fn commits_since(p: &ProjectCfg, tag: Option<&str>) -> Result<Vec<Commit>, String> {
    commits_range(p, tag, &p.base_ref())
}

/// The first-parent commits of `<tag>..<end>`, newest first, each with its files and task.
/// A start the repository does not have starts the range at the root.
pub(super) fn commits_range(
    p: &ProjectCfg,
    tag: Option<&str>,
    end: &str,
) -> Result<Vec<Commit>, String> {
    let base = end.to_string();
    let range = match tag {
        Some(t)
            if git::ok(
                &p.path,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{t}^{{commit}}"),
                ],
            ) =>
        {
            format!("{t}..{base}")
        }
        _ => base,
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
    let range = format!("{}...{}", p.base_ref(), p.branch(t.id.0));
    let branch_files = git::run(&p.path, &["diff", "--name-only", &range])
        .map(|o| o.lines().map(String::from).collect())
        .unwrap_or_default();
    Placement {
        files: vec![],
        branch_files,
    }
}

/// The group a task waits in, if it waits on a person. First match wins.
fn group_of(w: &World, t: &Task, owner_action: &BTreeSet<u64>) -> Option<Group> {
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
    let (mut preds, mut waiters) = (vec![], vec![]);
    for t in w.tasks.values().filter(|t| t.project == pid) {
        if t.state.is_terminal() || matches!(t.state, State::Failed | State::Deferred) {
            continue;
        }
        let placement = placement(d, p, t);
        match group_of(w, t, &owner) {
            Some(group) => waiters.push(Waiter {
                task: t.id.0,
                group,
                chain: chain_of(w, t),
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
