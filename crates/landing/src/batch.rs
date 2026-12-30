// SPDX-License-Identifier: GPL-3.0-or-later

//! A batch on an integration branch (Part 9). The task branches are merged,
//! one by one, into a disposable branch in a persistent worktree; the suites
//! run once over the union; the result is promoted by fast-forward.
//!
//! Every step can be repeated: assembling resets the integration branch to
//! the base and merges again, a merge of something already merged does
//! nothing, and a task already in the base is reported as landed. So a crash
//! at any point resumes by running the same steps over.

use crate::audit::{self, Dropped, Removal};
use crate::git::{self, CatchUp, GitError};
use crate::promote::{promote, PromoteError};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug)]
pub struct BatchTask {
    pub id: u64,
    pub branch: String,
    /// The commit the task submitted (its branch head when it joined the queue). The batch
    /// merges this, never the live ref, so commits made after testing cannot land.
    pub head: String,
    /// Base lines the task removes on purpose (its submission's `removes`).
    pub removes: Vec<Removal>,
}

/// The ref that keeps the merge of the base into task `task`'s pinned `head`, with its
/// conflicts resolved while the task waited (#3052).
pub fn ahead_ref(task: u64, head: &str) -> String {
    format!("{AHEAD_PREFIX}{task}/{head}")
}

/// Where [`ahead_ref`] refs live.
pub const AHEAD_PREFIX: &str = "refs/mason/ahead/";

/// Tasks whose pinned head differs from the head the verification run tested (or that the
/// run did not test at all): they must not land.
pub fn moved_after_testing(
    tasks: &[BatchTask],
    tested: &std::collections::HashMap<u64, String>,
) -> Vec<u64> {
    tasks
        .iter()
        .filter(|t| tested.get(&t.id) != Some(&t.head))
        .map(|t| t.id)
        .collect()
}

impl std::fmt::Debug for Batch<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Batch")
            .field("repo", &self.repo)
            .field("int_wt", &self.int_wt)
            .field("int_branch", &self.int_branch)
            .field("base", &self.base)
            .field("remote", &self.remote)
            .field("resolver", &self.resolver)
            .field("agent", &self.agent)
            .field("check", &self.check.is_some())
            .finish_non_exhaustive()
    }
}

/// See [`Batch::check`].
pub type CheckHook<'a> = dyn Fn(u64, &[String], &str) -> Result<(), String> + Sync + 'a;

#[derive(Clone)]
pub struct Batch<'a> {
    /// Any checkout of the repository.
    pub repo: &'a Path,
    /// The persistent integration worktree.
    pub int_wt: &'a Path,
    /// `mason/int/<project>/b<id>`: disposable.
    pub int_branch: &'a str,
    pub base: &'a str,
    pub remote: Option<&'a str>,
    /// A command that resolves a merge conflict in the worktree.
    pub resolver: Option<&'a str>,
    /// Globs of JSON files merged key-wise before the resolver (#1550).
    pub json_union: &'a [String],
    /// Files the known resolvers merge (#1674).
    pub known: &'a crate::resolve::Resolvers,
    /// The built-in resolver session, tried when no `resolver` command is set (task 2099).
    pub agent: Option<&'a dyn crate::agent::ConflictAgent>,
    /// Looks at each resolved merge before it joins the batch: the task, the conflicted files
    /// and the resolution's diff against the head before the merge. `Err(text)` sets the merge
    /// aside and holds the task for the owner (task 2393).
    pub check: Option<&'a CheckHook<'a>>,
    pub max_fold: u32,
    /// Waits between tries of a develop push the remote rejects transiently (#1247).
    pub push_backoff: &'a [std::time::Duration],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ejected {
    pub id: u64,
    pub files: String,
    /// The base's commits since the task branched that touched those files, one per line
    /// (`<short hash> <subject>`), so the agent sees what it conflicts with.
    pub base_changes: String,
}

/// The base's commits between the merge base with `branch` and `base_tip` that touched
/// `files` (newline-separated), at most ten, as `<short hash> <subject>` lines. Empty when
/// git cannot say.
fn base_changes_in(wt: &Path, branch: &str, base_tip: &str, files: &str) -> String {
    let Ok(mb) = git::run(wt, &["merge-base", branch, base_tip]) else {
        return String::new();
    };
    let range = format!("{}..{base_tip}", mb.trim());
    let mut args = vec!["log", "--oneline", "-n", "10", range.as_str(), "--"];
    args.extend(files.lines().map(str::trim).filter(|f| !f.is_empty()));
    git::run(wt, &args).unwrap_or_default().trim().to_string()
}

/// A task that merges onto the base alone but conflicts with batch-mates merged before it:
/// it waits for the next batch instead of going back to development.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deferred {
    pub id: u64,
    /// The batch-mates it conflicts with.
    pub with: Vec<u64>,
    pub files: String,
}

/// A task whose resolution the check hook refused: it waits for the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolutionHold {
    pub id: u64,
    pub text: String,
}

/// A task whose resolver edited files outside the conflict: its merge was undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outside {
    pub id: u64,
    pub what: String,
}

/// A task whose conflict resolution dropped lines the base had landed: its merge was undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unkept {
    pub id: u64,
    pub lines: Vec<Dropped>,
}

/// How far assembling a batch has got (task 2818): what the forming phase shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AsmProgress {
    /// Tasks in the batch.
    pub total: usize,
    /// Tasks settled so far: merged, already in the base, deferred or sent back.
    pub done: usize,
    /// Conflicts found so far (known from the start for those against the base alone).
    pub conflicts: usize,
    /// Conflicts whose resolver session has ended.
    pub conflicts_done: usize,
    /// Resolver sessions running now: the task and the files it works on.
    pub running: Vec<(u64, String)>,
}

impl AsmProgress {
    /// The progress in words: "resolving conflicts: 12 of 15, now #2649 (src/lib.rs)".
    pub fn words(&self) -> String {
        if self.conflicts == 0 {
            return format!("merging: {} of {}", self.done, self.total);
        }
        let mut s = format!(
            "resolving conflicts: {} of {}",
            self.conflicts_done, self.conflicts
        );
        if let Some((t, f)) = self.running.first() {
            s.push_str(&format!(", now #{t} ({f})"));
            if self.running.len() > 1 {
                s.push_str(&format!(" and {} more", self.running.len() - 1));
            }
        }
        s.push_str(&format!("; merged {} of {}", self.done, self.total));
        s
    }
}

/// One resolver run, kept with the batch (task 2818).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolverRun {
    pub task: u64,
    pub files: Vec<String>,
    /// `resolved`, `audit-refused`, `timed-out`, ... (see [`crate::agent::Outcome::name`]),
    /// `rules` when the known resolvers settled it, `check-held` when the check hook refused.
    pub outcome: String,
    pub ms: u64,
    /// Resolved in parallel from the base alone and then applied in queue order.
    pub parallel: bool,
}

/// What a caller adds to assembling: a progress callback and how many resolver sessions of
/// independent conflicts may run at once (task 2818).
#[derive(Clone, Copy, Default)]
pub struct AssembleOpts<'a> {
    pub progress: Option<&'a (dyn Fn(&AsmProgress) + Sync)>,
    /// 0 or 1: one after another, in the queue's order.
    pub parallel: usize,
}

struct Tracker<'a> {
    state: std::sync::Mutex<AsmProgress>,
    cb: Option<&'a (dyn Fn(&AsmProgress) + Sync)>,
}

impl Tracker<'_> {
    fn update(&self, f: impl FnOnce(&mut AsmProgress)) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut s);
        if let Some(cb) = self.cb {
            cb(&s);
        }
    }
}

/// A conflict resolved off to the side from the base alone: the commit holding the resolved
/// merge, to be merged into the batch in queue order.
struct Pre {
    /// `None` when the session did not resolve it: the task is sent back, as in series.
    commit: Option<String>,
    files: String,
    run: ResolverRun,
}

/// Refs that keep the side resolutions alive while assembling; removed on drop.
struct RefGuard<'a> {
    repo: &'a Path,
    names: Vec<String>,
}

impl Drop for RefGuard<'_> {
    fn drop(&mut self) {
        for n in &self.names {
            let _ = git::run(self.repo, &["update-ref", "-d", n]);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Assembled {
    /// Every resolver run of the assembly, in the order they ended.
    pub runs: Vec<ResolverRun>,
    /// The base tip the batch was built on.
    pub base_tip: String,
    /// The integration head.
    pub head: String,
    /// Merged cleanly, or resolved by the resolver, in order.
    pub merged: Vec<u64>,
    /// Of `merged`, those the resolver had to resolve.
    pub resolved: Vec<u64>,
    /// Already in the base: nothing to merge, nothing to land.
    pub already: Vec<u64>,
    /// Could not be merged (the resolver failed or there is none): sent back.
    pub ejected: Vec<Ejected>,
    /// Conflicts with batch-mates only: waits for the next batch.
    pub deferred: Vec<Deferred>,
    /// Resolved, but the resolution dropped base lines: the merge was undone, so the
    /// task is in none of the lists above. Sent back to restore them.
    pub unkept: Vec<Unkept>,
    /// Things worth a line in the batch's note (a recreated integration worktree).
    pub notes: Vec<String>,
    /// Resolutions the check hook refused (task 2393): the task is held for the owner.
    pub held: Vec<ResolutionHold>,
    /// Resolutions that edited files outside the conflict (task 2393); the task is also in
    /// `deferred` or `ejected`, as for an unresolved conflict. For the batch note.
    pub outside: Vec<Outside>,
}

/// How many moves of the base that touch none of the batch's files are folded in before the
/// batch gives up anyway: `max_fold * UNRELATED_FOLDS_PER_MAX + UNRELATED_FOLDS_EXTRA`.
pub const UNRELATED_FOLDS_PER_MAX: u32 = 4;
pub const UNRELATED_FOLDS_EXTRA: u32 = 4;

#[derive(Debug)]
pub enum Finish {
    /// The caller refused the push: nothing was moved.
    Withheld,
    /// The base now points at `commit` (or the batch was already in it).
    Promoted { commit: String, folds: u32 },
    /// Folding in a moved base conflicts.
    Conflict(String),
    /// The base kept moving.
    BaseKeptMoving,
    /// At promote time the worktree no longer held the verified commit, or held uncommitted
    /// changes: something that ran after the verdict (a suite, a generator) changed it.
    /// Nothing was pushed.
    Tampered {
        expected: String,
        found: String,
        dirty: Vec<String>,
    },
    /// Nobody may move a checked-out local base.
    LocalBaseCheckedOut(PathBuf),
    /// The caller's [`PushHold`] gave up the wait. Nothing was pushed.
    Stopped,
}

/// The caller's reason to keep a verified batch off the base for a while.
pub struct PushHold<'a> {
    /// Is the push held now? Read under the lock, just before pushing.
    pub held: Box<dyn Fn() -> bool + 'a>,
    /// Wait, without the lock, until it is not. `false`: give up.
    pub wait: Box<dyn Fn() -> bool + 'a>,
}

impl PushHold<'_> {
    pub fn none() -> Self {
        PushHold {
            held: Box::new(|| false),
            wait: Box::new(|| true),
        }
    }
}

/// The batch note for a recreated integration worktree.
pub const STALE_LOCK_NOTE: &str =
    "the integration worktree had a stale index.lock from a killed git; recreated";

/// How a resolution ended.
enum Resolution {
    /// Committed as one merge commit that touches only the conflicted files.
    Done,
    /// No resolver, it failed, or markers are left.
    Failed,
    /// It edited files outside the conflict (or committed more than the merge).
    Outside(String),
}

/// The files of a conflict in a few words: the first, and how many more.
fn files_label(files: &[String]) -> String {
    match files {
        [] => String::new(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} and {} more", rest.len()),
    }
}

/// The resolver may be an agent working through a conflict. `MASON_RESOLVER_TIMEOUT_SECS`
/// changes it.
pub fn resolver_deadline() -> std::time::Duration {
    std::env::var("MASON_RESOLVER_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| *s > 0.0)
        .map_or(
            std::time::Duration::from_secs(3600),
            std::time::Duration::from_secs_f64,
        )
}

impl Batch<'_> {
    pub fn base_ref(&self) -> String {
        match self.remote {
            Some(r) => format!("{r}/{}", self.base),
            None => self.base.to_string(),
        }
    }

    fn fetch(&self) -> Result<(), GitError> {
        if let Some(r) = self.remote {
            git::run(self.repo, &["fetch", "--prune", "--", r])?;
        }
        Ok(())
    }

    /// A lock file git left in the integration worktree's git directory when it was killed.
    /// The batch owns the slot and the caller holds the repository lock, so any is stale.
    fn stale_lock(&self) -> bool {
        if !self.int_wt.join(".git").exists() {
            return false;
        }
        ["index.lock", "HEAD.lock"].iter().any(|name| {
            git::run(self.int_wt, &["rev-parse", "--git-path", name])
                .ok()
                .map(|p| {
                    let p = PathBuf::from(p.trim());
                    if p.is_absolute() {
                        p
                    } else {
                        self.int_wt.join(p)
                    }
                })
                .is_some_and(|p| p.exists())
        })
    }

    /// Recreate the integration worktree if a killed git left a lock in it. True if it did.
    fn recreate_if_locked(&self, start: &str) -> Result<bool, GitError> {
        if !self.stale_lock() {
            return Ok(false);
        }
        eprintln!(
            "mason-landing: the integration worktree {} had a stale lock from a killed git; recreating it",
            self.int_wt.display()
        );
        let _ = std::fs::remove_dir_all(self.int_wt);
        let _ = git::run(self.repo, &["worktree", "prune"]);
        self.ensure_wt(start)?;
        Ok(true)
    }

    fn ensure_wt(&self, start: &str) -> Result<(), GitError> {
        if self.int_wt.join(".git").exists() {
            return Ok(());
        }
        let _ = git::run(self.repo, &["worktree", "prune"]);
        if let Some(p) = self.int_wt.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        // Detached first: the branch is (re)created below by `checkout -B`.
        git::run(
            self.repo,
            &[
                "worktree",
                "add",
                "--detach",
                &self.int_wt.display().to_string(),
                start,
            ],
        )
        .map(|_| ())
    }

    /// Reset the integration branch to the base and merge each task in order.
    pub fn assemble(
        &self,
        tasks: &[BatchTask],
        point: &dyn Fn(&str),
    ) -> Result<Assembled, GitError> {
        self.assemble_on(None, tasks, point)
    }

    /// [`Batch::assemble`] on top of `onto`, the merge commit of a batch still being verified,
    /// instead of the base (task 1385). `base_tip` is then `onto`. Such a tree holds commits
    /// the base does not: the caller must not promote it before the base holds `onto`.
    pub fn assemble_on(
        &self,
        onto: Option<&str>,
        tasks: &[BatchTask],
        point: &dyn Fn(&str),
    ) -> Result<Assembled, GitError> {
        self.assemble_with(onto, tasks, point, AssembleOpts::default())
    }

    /// [`Batch::assemble_on`] reporting progress and resolving independent conflicts in
    /// parallel (task 2818).
    pub fn assemble_with(
        &self,
        onto: Option<&str>,
        tasks: &[BatchTask],
        point: &dyn Fn(&str),
        opts: AssembleOpts<'_>,
    ) -> Result<Assembled, GitError> {
        self.fetch()?;
        let base_ref = self.base_ref();
        let base_tip = git::rev_parse(self.repo, onto.unwrap_or(&base_ref))?;
        self.ensure_wt(&base_tip)?;
        let recreated = self.recreate_if_locked(&base_tip)?;
        let wt = self.int_wt;
        // A crash may have left a merge half done.
        let _ = git::run(wt, &["merge", "--abort"]);
        git::run(
            wt,
            &["checkout", "--force", "-B", self.int_branch, &base_tip],
        )?;
        git::run(wt, &["reset", "--hard", "--quiet", &base_tip])?;
        // Untracked files go; ignored ones (build caches) stay so builds are incremental.
        git::run(wt, &["clean", "-fd", "--quiet"])?;

        let mut out = Assembled {
            base_tip: base_tip.clone(),
            ..Default::default()
        };
        if recreated {
            out.notes.push(STALE_LOCK_NOTE.to_string());
        }
        let tracker = Tracker {
            state: std::sync::Mutex::new(AsmProgress {
                total: tasks.len(),
                ..Default::default()
            }),
            cb: opts.progress,
        };
        let mut guard = RefGuard {
            repo: self.repo,
            names: vec![],
        };
        let mut pre: std::collections::HashMap<u64, Pre> = Default::default();
        // Tasks known to conflict with the base alone; the others are counted as found.
        let mut expected: std::collections::HashSet<u64> = Default::default();
        if self.agent.is_some() && self.resolver.is_none() {
            for t in tasks {
                if !git::is_ancestor(wt, &t.head, &base_tip)
                    && self.ahead_commit(t).is_none()
                    && git::run(wt, &["merge-tree", "--write-tree", &base_tip, &t.head]).is_err()
                {
                    expected.insert(t.id);
                }
            }
            tracker.update(|s| s.conflicts = expected.len());
            if opts.parallel > 1 && expected.len() > 1 {
                pre = self.prepass(
                    tasks,
                    &base_tip,
                    &expected,
                    opts.parallel,
                    &tracker,
                    &mut guard,
                );
            }
        }
        for t in tasks {
            tracker.update(|s| {
                s.done = out.merged.len()
                    + out.already.len()
                    + out.deferred.len()
                    + out.ejected.len()
                    + out.unkept.len()
                    + out.held.len()
            });
            if git::is_ancestor(wt, &t.head, &base_tip) {
                out.already.push(t.id);
                continue;
            }
            let before = git::rev_parse(wt, "HEAD")?;
            let merge_msg = format!("Merge branch '{}'", t.branch);
            let merge = |what: &str| {
                git::run(
                    wt,
                    &["merge", "--no-edit", "--no-ff", "-m", &merge_msg, what],
                )
            };
            // A conflict resolved while the task waited (#3052) is merged in place of the head;
            // when it no longer applies the task's own head is merged as before.
            let ahead = self.ahead_commit(t);
            let first = match &ahead {
                Some(a) => match merge(a) {
                    Ok(o) => {
                        out.notes
                            .push(format!("#{} merged with its conflict resolved ahead", t.id));
                        Ok(o)
                    }
                    Err(_) => {
                        let _ = git::run(wt, &["merge", "--abort"]);
                        let _ = git::run(wt, &["reset", "--hard", "--quiet", &before]);
                        let _ = git::run(wt, &["clean", "-fd", "--quiet"]);
                        merge(&t.head)
                    }
                },
                None => merge(&t.head),
            };
            match first {
                Ok(_) => out.merged.push(t.id),
                Err(e) => {
                    let files = git::run(wt, &["diff", "--name-only", "--diff-filter=U"])
                        .unwrap_or_default();
                    if files.trim().is_empty() {
                        let _ = git::run(wt, &["merge", "--abort"]);
                        return Err(e);
                    }
                    let mut files = files;
                    let mut applied = None;
                    let mut redone = false;
                    if let Some(pr) = pre.remove(&t.id) {
                        // Apply the side resolution on what the batch holds now; if it no
                        // longer applies, the conflict is resolved again in series.
                        let _ = git::run(wt, &["merge", "--abort"]);
                        let merged = match &pr.commit {
                            Some(c) => git::run(
                                wt,
                                &[
                                    "merge",
                                    "--no-edit",
                                    "--no-ff",
                                    "-m",
                                    &format!("Merge branch '{}'", t.branch),
                                    c,
                                ],
                            ),
                            None => Ok(String::new()),
                        };
                        if pr.commit.is_none() {
                            // The session did not resolve it: sent back or deferred as in series.
                            files = pr.files.clone();
                            applied = Some((pr.run, false));
                        } else if merged.is_ok() {
                            files = pr.files.clone();
                            applied = Some((pr.run, true));
                        } else {
                            let _ = git::run(wt, &["merge", "--abort"]);
                            let _ = git::run(wt, &["reset", "--hard", "--quiet", &before]);
                            let _ = git::run(wt, &["clean", "-fd", "--quiet"]);
                            redone = true;
                            out.runs.push(ResolverRun {
                                outcome: "not-applied".into(),
                                ..pr.run
                            });
                            let _ = git::run(
                                wt,
                                &[
                                    "merge",
                                    "--no-edit",
                                    "--no-ff",
                                    "-m",
                                    &format!("Merge branch '{}'", t.branch),
                                    &t.head,
                                ],
                            );
                        }
                    }
                    let resolution = match applied {
                        Some((run, ok)) => {
                            out.runs.push(run);
                            if ok {
                                Resolution::Done
                            } else {
                                Resolution::Failed
                            }
                        }
                        None => {
                            let started = std::time::Instant::now();
                            let list = crate::gate::file_list(&files);
                            let label = files_label(&list);
                            tracker.update(|s| {
                                if !expected.contains(&t.id) && !redone {
                                    s.conflicts += 1;
                                }
                                s.running.push((t.id, label.clone()));
                            });
                            let (r, outcome) = self.resolve(t, &base_tip, &before, &files);
                            out.runs.push(ResolverRun {
                                task: t.id,
                                files: list,
                                outcome,
                                ms: started.elapsed().as_millis() as u64,
                                parallel: false,
                            });
                            if !redone {
                                tracker.update(|s| {
                                    s.running.retain(|(i, _)| *i != t.id);
                                    s.conflicts_done += 1;
                                });
                            } else {
                                tracker.update(|s| s.running.retain(|(i, _)| *i != t.id));
                            }
                            r
                        }
                    };
                    if matches!(resolution, Resolution::Done) {
                        // Whatever the resolver did, the base's landed lines must still be there.
                        let mb = git::run(wt, &["merge-base", &t.head, &base_tip])?;
                        // A generated file was rewritten on the merged tree on purpose.
                        let lines: Vec<_> =
                            audit::audit(wt, &mb, &base_tip, &t.head, None, "HEAD", &t.removes)?
                                .into_iter()
                                .filter(|d| !self.known.is_generated_file(&d.file))
                                .collect();
                        if !lines.is_empty() {
                            git::run(wt, &["reset", "--hard", "--quiet", &before])?;
                            git::run(wt, &["clean", "-fd", "--quiet"])?;
                            if let Some(r) = out.runs.last_mut().filter(|r| r.task == t.id) {
                                r.outcome = "audit-refused".into();
                            }
                            out.unkept.push(Unkept { id: t.id, lines });
                            continue;
                        }
                        let verdict = match self.check {
                            Some(check) => {
                                let list = crate::gate::file_list(&files);
                                let mut args = vec![
                                    "diff".to_string(),
                                    format!("{before}..HEAD"),
                                    "--".into(),
                                ];
                                args.extend(list.iter().cloned());
                                let a: Vec<&str> = args.iter().map(String::as_str).collect();
                                let diff = git::run(wt, &a).unwrap_or_default();
                                check(t.id, &list, &diff)
                            }
                            None => Ok(()),
                        };
                        match verdict {
                            Ok(()) => {
                                out.merged.push(t.id);
                                out.resolved.push(t.id);
                            }
                            Err(text) => {
                                git::run(wt, &["reset", "--hard", "--quiet", &before])?;
                                git::run(wt, &["clean", "-fd", "--quiet"])?;
                                if let Some(r) = out.runs.last_mut().filter(|r| r.task == t.id) {
                                    r.outcome = "check-held".into();
                                }
                                out.held.push(ResolutionHold { id: t.id, text });
                            }
                        }
                    } else {
                        if let Resolution::Outside(what) = &resolution {
                            out.outside.push(Outside {
                                id: t.id,
                                what: what.clone(),
                            });
                        }
                        let _ = git::run(wt, &["merge", "--abort"]);
                        // To the head before the merge: a resolver may have committed itself.
                        let _ = git::run(wt, &["reset", "--hard", "--quiet", &before]);
                        let _ = git::run(wt, &["clean", "-fd", "--quiet"]);
                        // Does it conflict with the base alone, or only with batch-mates?
                        let alone_ok =
                            git::run(wt, &["merge-tree", "--write-tree", &base_tip, &t.head])
                                .is_ok();
                        if alone_ok && !out.merged.is_empty() {
                            let hit: Vec<&str> = files.lines().collect();
                            let mut with: Vec<u64> = vec![];
                            for m in tasks.iter().filter(|m| out.merged.contains(&m.id)) {
                                let theirs = git::run(
                                    wt,
                                    &["diff", "--name-only", &format!("{base_tip}...{}", m.head)],
                                )
                                .unwrap_or_default();
                                if theirs.lines().any(|f| hit.contains(&f)) {
                                    with.push(m.id);
                                }
                            }
                            if with.is_empty() {
                                with = out.merged.clone();
                            }
                            out.deferred.push(Deferred {
                                id: t.id,
                                with,
                                files: files.trim().replace('\n', ", "),
                            });
                        } else {
                            let base_changes = base_changes_in(wt, &t.head, &base_tip, &files);
                            out.ejected.push(Ejected {
                                id: t.id,
                                files: files.trim().replace('\n', ", "),
                                base_changes,
                            });
                        }
                    }
                }
            }
        }
        out.head = git::rev_parse(wt, "HEAD")?;
        tracker.update(|s| s.done = tasks.len());
        point("batch_merged");
        Ok(out)
    }

    /// Merge `what` (the head of `t`, or its resolution) onto `onto` in the integration worktree
    /// and settle a conflict as [`Batch::assemble`] would: the JSON union, the known resolvers
    /// and, when this batch has one, the resolver. The merge commit, or the files left
    /// conflicted or whose base lines the resolution dropped.
    pub(crate) fn merge_with_resolvers(
        &self,
        t: &BatchTask,
        what: &str,
        base_tip: &str,
        onto: &str,
    ) -> Result<Result<String, Vec<String>>, GitError> {
        self.ensure_wt(onto)?;
        let wt = self.int_wt;
        let _ = git::run(wt, &["merge", "--abort"]);
        git::run(wt, &["checkout", "--force", "-B", self.int_branch, onto])?;
        git::run(wt, &["reset", "--hard", "--quiet", onto])?;
        git::run(wt, &["clean", "-fd", "--quiet"])?;
        let merge_msg = format!("Merge branch '{}'", t.branch);
        if git::run(
            wt,
            &["merge", "--no-edit", "--no-ff", "-m", &merge_msg, what],
        )
        .is_ok()
        {
            return Ok(Ok(git::rev_parse(wt, "HEAD")?));
        }
        let files = git::run(wt, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
        let list = crate::gate::file_list(&files);
        let done = !list.is_empty()
            && matches!(self.resolve(t, base_tip, onto, &files).0, Resolution::Done);
        let kept = done && {
            let mb = git::run(wt, &["merge-base", &t.head, base_tip])?;
            audit::audit(wt, mb.trim(), base_tip, &t.head, None, "HEAD", &t.removes)?
                .iter()
                .all(|d| self.known.is_generated_file(&d.file))
        };
        if kept {
            return Ok(Ok(git::rev_parse(wt, "HEAD")?));
        }
        let _ = git::run(wt, &["merge", "--abort"]);
        let _ = git::run(wt, &["reset", "--hard", "--quiet", onto]);
        Ok(Err(list))
    }

    /// Run the resolver on a conflicted merge of `t` onto `before`. `Done` if it left the merge
    /// complete: no conflict markers, only the conflicted files edited, one merge commit.
    fn resolve(
        &self,
        t: &BatchTask,
        base_tip: &str,
        before: &str,
        files: &str,
    ) -> (Resolution, String) {
        self.resolve_in(self.int_wt, t, base_tip, before, files)
    }

    /// [`Batch::resolve`] in the worktree `wt`, which holds the conflicted merge.
    fn resolve_in(
        &self,
        wt: &Path,
        t: &BatchTask,
        base_tip: &str,
        before: &str,
        files: &str,
    ) -> (Resolution, String) {
        let task = t.id;
        let all = crate::gate::file_list(files);
        let conclude = || match crate::gate::conclude(wt, before, &t.head, &all) {
            Ok(()) => Resolution::Done,
            Err(crate::gate::Refusal::Outside(what)) => Resolution::Outside(what),
            Err(crate::gate::Refusal::Unresolved) => Resolution::Failed,
        };
        let mut files = files.to_string();
        if !self.json_union.is_empty() {
            let left = crate::jsonunion::resolve_files(wt, self.json_union, &files);
            if left.is_empty() {
                return (conclude(), "rules".into());
            }
            files = left.join("\n");
        }
        if !self.known.is_empty() {
            let left = crate::resolve::resolve_known(
                wt,
                self.known,
                &files,
                crate::resolve::BaseSide::Ours,
            );
            if left.is_empty() {
                return (conclude(), "rules".into());
            }
            files = left.join("\n");
        }
        let Some(cmd) = self.resolver else {
            return match self.agent {
                Some(agent) => match crate::agent::run_gated_outcome(
                    agent,
                    task,
                    wt,
                    &files,
                    &all.join("\n"),
                    &t.head,
                    base_tip,
                    &t.removes,
                ) {
                    Ok(o) => (
                        if o == crate::agent::Outcome::Resolved {
                            Resolution::Done
                        } else {
                            Resolution::Failed
                        },
                        o.name().to_string(),
                    ),
                    Err(_) => (Resolution::Failed, "failed".into()),
                },
                None => (Resolution::Failed, "no resolver".into()),
            };
        };
        let files = files.as_str();
        let mut command = Command::new("sh");
        command
            .args(["-c", cmd])
            .current_dir(self.int_wt)
            .env_clear();
        // The daemon's environment may hold tokens: the resolver gets an allowlist only.
        for (k, v) in std::env::vars_os() {
            let name = k.to_string_lossy();
            if matches!(name.as_ref(), "PATH" | "HOME" | "LANG" | "TMPDIR")
                || name.starts_with("LC_")
            {
                command.env(k, v);
            }
        }
        command
            .env("MASON_TASK", task.to_string())
            .env("MASON_CONFLICT_FILES", files.trim().replace('\n', " "))
            .env("GIT_TERMINAL_PROMPT", "0")
            .envs(mason_platform::process::coverage_profile(&|k| {
                std::env::var(k).ok()
            }));
        let ran = crate::proc::output(&mut command, resolver_deadline());
        if matches!(ran, Err(crate::proc::ProcError::TimedOut { .. })) {
            // Killed at its deadline: it may have held a lock.
            self.clear_locks();
        }
        if !matches!(ran, Ok(o) if o.status.success()) {
            return (Resolution::Failed, "command-failed".into());
        }
        let r = conclude();
        let name = if matches!(r, Resolution::Done) {
            "command"
        } else {
            "command-refused"
        };
        (r, name.into())
    }

    /// Resolve conflicts with the base alone that touch separate files in parallel, each in
    /// its own worktree off the base, up to `parallel` sessions at once (task 2818). The
    /// result of each is a commit holding the resolved merge, kept under a ref; assembling
    /// merges it in queue order and redoes in series what no longer applies.
    fn prepass(
        &self,
        tasks: &[BatchTask],
        base_tip: &str,
        expected: &std::collections::HashSet<u64>,
        parallel: usize,
        tracker: &Tracker<'_>,
        guard: &mut RefGuard<'_>,
    ) -> std::collections::HashMap<u64, Pre> {
        struct Pick<'t> {
            t: &'t BatchTask,
            dir: PathBuf,
            files: String,
        }
        let mut picks: Vec<Pick> = vec![];
        let mut taken: std::collections::HashSet<String> = Default::default();
        for t in tasks.iter().filter(|t| expected.contains(&t.id)) {
            let dir = PathBuf::from(format!("{}.res{}", self.int_wt.display(), t.id));
            let _ = git::run(
                self.repo,
                &["worktree", "remove", "--force", &dir.display().to_string()],
            );
            let _ = std::fs::remove_dir_all(&dir);
            let _ = git::run(self.repo, &["worktree", "prune"]);
            let added = git::run(
                self.repo,
                &[
                    "worktree",
                    "add",
                    "--detach",
                    &dir.display().to_string(),
                    base_tip,
                ],
            );
            if added.is_err() {
                continue;
            }
            let _ = git::run(
                &dir,
                &[
                    "merge",
                    "--no-edit",
                    "--no-ff",
                    "-m",
                    &format!("Merge branch '{}'", t.branch),
                    &t.head,
                ],
            );
            let files =
                git::run(&dir, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
            let list = crate::gate::file_list(&files);
            if list.is_empty() || list.iter().any(|f| taken.contains(f)) {
                self.drop_side(&dir);
                continue;
            }
            taken.extend(list);
            picks.push(Pick { t, dir, files });
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results: std::sync::Mutex<Vec<(u64, Pre)>> = Default::default();
        let workers = parallel.min(picks.len());
        std::thread::scope(|sc| {
            for _ in 0..workers {
                sc.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let Some(p) = picks.get(i) else { break };
                    let started = std::time::Instant::now();
                    let list = crate::gate::file_list(&p.files);
                    let label = files_label(&list);
                    tracker.update(|s| s.running.push((p.t.id, label.clone())));
                    let before = git::rev_parse(&p.dir, "HEAD").unwrap_or_default();
                    let (r, outcome) = self.resolve_in(&p.dir, p.t, base_tip, &before, &p.files);
                    tracker.update(|s| {
                        s.running.retain(|(t, _)| *t != p.t.id);
                        s.conflicts_done += 1;
                    });
                    let commit = matches!(r, Resolution::Done)
                        .then(|| git::rev_parse(&p.dir, "HEAD").ok())
                        .flatten();
                    let pre = Pre {
                        commit,
                        files: p.files.clone(),
                        run: ResolverRun {
                            task: p.t.id,
                            files: list.clone(),
                            outcome: outcome.clone(),
                            ms: started.elapsed().as_millis() as u64,
                            parallel: true,
                        },
                    };
                    results
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((p.t.id, pre));
                });
            }
        });
        let mut out = std::collections::HashMap::new();
        for (id, pre) in results.into_inner().unwrap_or_else(|e| e.into_inner()) {
            let mut pre = pre;
            if let Some(c) = &pre.commit {
                let name = format!("refs/mason/resolved/{}/{id}", self.int_branch);
                if git::run(self.repo, &["update-ref", &name, c]).is_ok() {
                    guard.names.push(name);
                } else {
                    pre.commit = None;
                }
            }
            out.insert(id, pre);
        }
        for p in &picks {
            self.drop_side(&p.dir);
        }
        out
    }

    pub(crate) fn drop_side(&self, dir: &Path) {
        let _ = git::run(
            self.repo,
            &["worktree", "remove", "--force", &dir.display().to_string()],
        );
        let _ = std::fs::remove_dir_all(dir);
        let _ = git::run(self.repo, &["worktree", "prune"]);
    }

    /// After a killed resolver: remove stale lock files so the next git call works.
    fn clear_locks(&self) {
        for name in ["index.lock", "HEAD.lock"] {
            if let Ok(p) = git::run(self.int_wt, &["rev-parse", "--git-path", name]) {
                let p = PathBuf::from(p.trim());
                let p = if p.is_absolute() {
                    p
                } else {
                    self.int_wt.join(p)
                };
                let _ = std::fs::remove_file(p);
            }
        }
    }

    /// The merge commit that resolved `t`'s conflict with the base while it waited (#3052): kept
    /// under [`ahead_ref`], and only if its first parent is the task's pinned head.
    pub(crate) fn ahead_commit(&self, t: &BatchTask) -> Option<String> {
        let c = git::rev_parse(self.repo, &ahead_ref(t.id, &t.head)).ok()?;
        let first = git::rev_parse(self.repo, &format!("{c}^1")).ok()?;
        (first == git::rev_parse(self.repo, &t.head).ok()?).then_some(c)
    }

    /// Paths changed between two commits.
    pub fn changed(&self, from: &str, to: &str) -> Vec<String> {
        git::run(
            self.int_wt,
            &["diff", "--name-only", &format!("{from}..{to}")],
        )
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
    }

    /// The union diff of the batch: everything it changes against its base.
    pub fn union_diff(&self, a: &Assembled) -> Vec<String> {
        self.changed(&a.base_tip, &a.head)
    }

    /// Promote the verified batch with no lock to take (a single caller owns the
    /// repository). See [`Batch::finish_with`].
    pub fn finish(
        &self,
        a: &Assembled,
        reverify: &mut dyn FnMut(&[String]) -> bool,
        point: &dyn Fn(&str),
    ) -> Result<Result<Finish, RedAfterFold>, GitError> {
        self.finish_with(a, &|| Box::new(()), reverify, point)
    }

    /// Promote the verified batch. The caller's lock is taken only around git: once
    /// for the fold (fetch, compare, catch up) and once
    /// for the promote (fetch, compare, push). If the base moved since assembly, it
    /// is folded in and `reverify(moved_paths)` runs between the two with the lock
    /// released; if it says the tree is red, return `Err(RedAfterFold)`. A tree is
    /// promoted only when the base, fetched under the lock, is still the one the
    /// tree was last verified on; if it moved during the re-verification the loop
    /// folds and re-verifies again, up to `max_fold`. `Ok(Ok(..))` means landed.
    ///
    /// Only a move that touches a file the batch changes counts toward `max_fold`: other
    /// batches landing elsewhere in the tree are progress, not contention. Every move
    /// still folds and is re-verified, and the loop is bounded: more than
    /// `UNRELATED_FOLDS_PER_MAX * max_fold + UNRELATED_FOLDS_EXTRA` moves of any kind give up.
    /// `point` marks the crash boundaries.
    pub fn finish_with<'l>(
        &self,
        a: &Assembled,
        lock: &dyn Fn() -> Guard<'l>,
        reverify: &mut dyn FnMut(&[String]) -> bool,
        point: &dyn Fn(&str),
    ) -> Result<Result<Finish, RedAfterFold>, GitError> {
        self.finish_gated(a, lock, reverify, point, &|| true)
    }

    /// [`Batch::finish_with`], asking `may_push` right before each push of the base: a no ends
    /// with [`Finish::Withheld`] and nothing moved.
    pub fn finish_gated<'l>(
        &self,
        a: &Assembled,
        lock: &dyn Fn() -> Guard<'l>,
        reverify: &mut dyn FnMut(&[String]) -> bool,
        point: &dyn Fn(&str),
        may_push: &dyn Fn() -> bool,
    ) -> Result<Result<Finish, RedAfterFold>, GitError> {
        self.finish_held(a, lock, &PushHold::none(), reverify, point, may_push)
    }

    /// [`Batch::finish_gated`], also not pushing while `hold` says so. The wait comes before the
    /// fold, so a base that moved meanwhile is folded in and verified as usual.
    pub fn finish_held<'l>(
        &self,
        a: &Assembled,
        lock: &dyn Fn() -> Guard<'l>,
        hold: &PushHold<'_>,
        reverify: &mut dyn FnMut(&[String]) -> bool,
        point: &dyn Fn(&str),
        may_push: &dyn Fn() -> bool,
    ) -> Result<Result<Finish, RedAfterFold>, GitError> {
        let base_ref = self.base_ref();
        let wt = self.int_wt;
        // The base tip the tree in the worktree has been verified on (or built on).
        let mut seen = a.base_tip.clone();
        // The commit that was verified: the assembled head, then each fold's merge commit.
        let mut verified = a.head.clone();
        let mut folds = 0;
        // Moves that touched the batch's own files: the ones that can make it give up early.
        let mut touching = 0;
        let own: std::collections::HashSet<String> =
            self.changed(&a.base_tip, &a.head).into_iter().collect();
        let any_cap = self
            .max_fold
            .saturating_mul(UNRELATED_FOLDS_PER_MAX)
            .saturating_add(UNRELATED_FOLDS_EXTRA);
        loop {
            if !(hold.wait)() {
                return Ok(Ok(Finish::Stopped));
            }
            // -- fold, under the lock
            let moved = {
                let _g = lock();
                self.fetch()?;
                let tip = git::rev_parse(self.repo, &base_ref)?;
                if tip != seen {
                    // The base moved while the batch was verified: fold it in.
                    if let CatchUp::Conflict(files) =
                        git::catch_up_with(wt, &base_ref, self.json_union, self.known)?
                    {
                        return Ok(Ok(Finish::Conflict(files)));
                    }
                    verified = git::rev_parse(wt, "HEAD")?;
                    let moved = self.changed(&seen, &tip);
                    folds += 1;
                    if moved.iter().any(|f| own.contains(f)) {
                        touching += 1;
                    }
                    if touching > self.max_fold || folds > any_cap {
                        return Ok(Ok(Finish::BaseKeptMoving));
                    }
                    seen = tip;
                    Some(moved)
                } else {
                    None
                }
            };
            // -- re-verify, lock released: the worktree belongs to this batch's slot
            if let Some(moved) = moved {
                if !reverify(&moved) {
                    return Ok(Err(RedAfterFold));
                }
            }
            // -- promote, under the lock
            let _g = lock();
            self.fetch()?;
            let tip = git::rev_parse(self.repo, &base_ref)?;
            let found = git::rev_parse(wt, "HEAD")?;
            let dirty: Vec<String> =
                git::run(wt, &["--no-optional-locks", "status", "--porcelain"])?
                    .lines()
                    .map(|l| l.trim_end().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
            if found != verified || !dirty.is_empty() {
                return Ok(Ok(Finish::Tampered {
                    expected: verified,
                    found,
                    dirty,
                }));
            }
            let commit = verified.clone();
            if git::is_ancestor(wt, &commit, &base_ref) {
                // Already promoted (a repeat after a crash).
                return Ok(Ok(Finish::Promoted { commit, folds }));
            }
            if tip != seen {
                // The base moved during the re-verification: this tree was not
                // verified on it. Fold again.
                continue;
            }
            // A hold that began during the re-verification: wait it out with the lock released.
            if (hold.held)() {
                continue;
            }
            point("batch_before_promote");
            if !may_push() {
                return Ok(Ok(Finish::Withheld));
            }
            match promote(
                self.repo,
                wt,
                self.remote,
                self.base,
                &base_ref,
                &commit,
                self.push_backoff,
            ) {
                Ok(()) => {
                    crate::promote::sync_after_promote(self.repo, self.remote, self.base);
                    point("batch_after_promote");
                    return Ok(Ok(Finish::Promoted { commit, folds }));
                }
                Err(PromoteError::Moved) => {
                    // Someone else landed first: look again, fold, retry. The fold at the top of
                    // the loop sees what moved and counts it if it touches the batch.
                    folds += 1;
                    if folds > any_cap {
                        return Ok(Ok(Finish::BaseKeptMoving));
                    }
                    let _ = self.fetch();
                    continue;
                }
                Err(PromoteError::Git(e)) => return Err(e),
                Err(PromoteError::LocalBaseCheckedOut(p)) => {
                    return Ok(Ok(Finish::LocalBaseCheckedOut(p)))
                }
            }
        }
    }
}

/// What a caller's lock hands back: dropping it releases the lock.
pub trait Held {}
impl<T> Held for T {}
pub type Guard<'a> = Box<dyn Held + 'a>;

/// Re-verification after folding in a moved base came out red.
#[derive(Debug, PartialEq, Eq)]
pub struct RedAfterFold;
