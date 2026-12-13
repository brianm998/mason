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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Assembled {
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
        for t in tasks {
            if git::is_ancestor(wt, &t.head, &base_tip) {
                out.already.push(t.id);
                continue;
            }
            let before = git::rev_parse(wt, "HEAD")?;
            match git::run(
                wt,
                &[
                    "merge",
                    "--no-edit",
                    "--no-ff",
                    "-m",
                    &format!("Merge branch '{}'", t.branch),
                    &t.head,
                ],
            ) {
                Ok(_) => out.merged.push(t.id),
                Err(e) => {
                    let files = git::run(wt, &["diff", "--name-only", "--diff-filter=U"])
                        .unwrap_or_default();
                    if files.trim().is_empty() {
                        let _ = git::run(wt, &["merge", "--abort"]);
                        return Err(e);
                    }
                    let resolution = self.resolve(t, &base_tip, &before, &files);
                    if matches!(resolution, Resolution::Done) {
                        // Whatever the resolver did, the base's landed lines must still be there.
                        let mb = git::run(wt, &["merge-base", &t.head, &base_tip])?;
                        let lines =
                            audit::audit(wt, &mb, &base_tip, &t.head, None, "HEAD", &t.removes)?;
                        if !lines.is_empty() {
                            git::run(wt, &["reset", "--hard", "--quiet", &before])?;
                            git::run(wt, &["clean", "-fd", "--quiet"])?;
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
        point("batch_merged");
        Ok(out)
    }

    /// Run the resolver on a conflicted merge of `t` onto `before`. `Done` if it left the merge
    /// complete: no conflict markers, only the conflicted files edited, one merge commit.
    fn resolve(&self, t: &BatchTask, base_tip: &str, before: &str, files: &str) -> Resolution {
        let task = t.id;
        let all = crate::gate::file_list(files);
        let conclude = || match crate::gate::conclude(self.int_wt, before, &t.head, &all) {
            Ok(()) => Resolution::Done,
            Err(crate::gate::Refusal::Outside(what)) => Resolution::Outside(what),
            Err(crate::gate::Refusal::Unresolved) => Resolution::Failed,
        };
        let mut files = files.to_string();
        if !self.json_union.is_empty() {
            let left = crate::jsonunion::resolve_files(self.int_wt, self.json_union, &files);
            if left.is_empty() {
                return conclude();
            }
            files = left.join("\n");
        }
        if !self.known.is_empty() {
            let left = crate::resolve::resolve_known(
                self.int_wt,
                self.known,
                &files,
                crate::resolve::BaseSide::Ours,
            );
            if left.is_empty() {
                return conclude();
            }
            files = left.join("\n");
        }
        let Some(cmd) = self.resolver else {
            return match self.agent {
                Some(agent) => match crate::agent::run_gated_in(
                    agent,
                    task,
                    self.int_wt,
                    &files,
                    &all.join("\n"),
                    &t.head,
                    base_tip,
                    &t.removes,
                ) {
                    Ok(true) => Resolution::Done,
                    _ => Resolution::Failed,
                },
                None => Resolution::Failed,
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
            .env("GIT_TERMINAL_PROMPT", "0");
        let ran = crate::proc::output(&mut command, resolver_deadline());
        if matches!(ran, Err(crate::proc::ProcError::TimedOut { .. })) {
            // Killed at its deadline: it may have held a lock.
            self.clear_locks();
        }
        if !matches!(ran, Ok(o) if o.status.success()) {
            return Resolution::Failed;
        }
        conclude()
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
            point("batch_before_promote");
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
                    // DIAG
                    let _ = (self.repo, self.remote, self.base);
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
