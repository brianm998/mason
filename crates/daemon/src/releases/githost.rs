// SPDX-License-Identifier: GPL-3.0-or-later

//! The runner's [`Host`] over a git checkout (task 1695): the base's shas, the version and
//! build files, the bump commit, the tag and its removal. MASON's own judgements (is the base
//! red, is CI green, is a secret there) come in through [`Judge`].
//!
//! The bump commit is built with git plumbing on the base commit the gate saw and lands only
//! as a fast-forward of the base: a push the remote refuses, or a local base that moved, is a
//! refusal and never an overwrite, so a landing batch that got there first wins and the build
//! fails before upload. That is a compare-and-swap beside the landing queue, not a task in it:
//! routing the bump through `landing.rs` (protected) waits for the owner (decision 1791).

use super::ci_read::CiReading;
use super::runner::Host;
use super::version::{gather, Repo};
use mason_core::ProjectId;
use mason_engine::World;
use mason_landing::git;
use mason_releases::release_run::Ci;
use mason_releases::write::apply;
use mason_releases::{plan, BranchModel, BuildSource, FileRule, Plan, Train};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

/// MASON's own judgements the runner needs.
pub trait Judge: Send + Sync {
    fn base_red(&self) -> Result<bool, String>;
    fn ci(&self, sha: &str) -> Result<Ci, String>;
    /// The CI of the sha with the reason and the runs judged. The default is `ci` without a
    /// reason.
    fn ci_reading(&self, sha: &str) -> Result<CiReading, String> {
        self.ci(sha).map(CiReading::plain)
    }
    /// Read the base's CI in one listing, in the order of the given commits.
    fn branch_ci(&self, _branch: &str, _shas: &[String]) -> Result<Vec<CiReading>, String> {
        Err("cannot list branch CI".into())
    }
    /// Ask the owner for the train's missing secrets (#4332). The default does nothing.
    fn ask_for_secrets(&self, _train: &Train) {}
    /// The secrets the train lists that refuse a build, as text (#4332).
    fn secret_missing(&self, train: &Train) -> Result<Option<String>, String>;
    /// The project's registration file.
    fn registration_file(&self) -> Option<String> {
        None
    }
    /// The folder the project's release logs are kept in.
    fn log_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
}

pub struct GitHost {
    pub project: ProjectId,
    pub repo: Repo,
    pub judge: Arc<dyn Judge>,
    /// Tags are annotated (`annotated` in the train).
    pub annotated: bool,
    /// The clock the date version reads, in ms.
    pub now_ms: fn() -> u64,
    /// Sleep between looks at pending CI (production 60 s; a Kit's poll in tests).
    pub pause: std::time::Duration,
}

pub(crate) fn g(dir: &Path, args: &[&str]) -> Result<String, String> {
    git::run(dir, args).map_err(|e| e.to_string())
}

/// Where a bump commit that is not on the base waits for its tag.
const HELD: &str = "refs/mason/release/";

fn held_ref(tag: &str) -> String {
    format!("{HELD}{tag}")
}

/// Fetch the remote's base into a ref of MASON's own and return its sha; the local base when
/// there is no remote.
pub(crate) fn fetch_base(repo: &Repo) -> Result<String, String> {
    let Some(r) = &repo.remote else {
        let name = format!("refs/heads/{}", repo.base);
        return g(&repo.path, &["rev-parse", "--verify", &name]).map(|s| s.trim().to_string());
    };
    g(
        &repo.path,
        &[
            "fetch",
            "--quiet",
            r,
            &format!("+refs/heads/{}:refs/mason/release-base", repo.base),
        ],
    )?;
    g(
        &repo.path,
        &["rev-parse", "--verify", "refs/mason/release-base"],
    )
    .map(|s| s.trim().to_string())
}

/// The commits in `from..to`, leaving out MASON's own release commits.
pub(crate) fn work_between(dir: &Path, from: &str, to: &str) -> Result<u64, String> {
    let out = g(dir, &["log", "--format=%s", &format!("{from}..{to}")])?;
    let own = |l: &str| l.starts_with("Release ") || l.starts_with("Revert release bump ");
    Ok(out
        .lines()
        .filter(|l| !l.trim().is_empty() && !own(l))
        .count() as u64)
}

impl GitHost {
    fn dir(&self) -> &Path {
        &self.repo.path
    }

    fn base(&self) -> &str {
        &self.repo.base
    }

    /// Fetch the remote's base into a ref of MASON's own and return its sha; the local base
    /// when there is no remote.
    fn remote_head(&self) -> Result<String, String> {
        fetch_base(&self.repo)
    }

    /// The file's exact text at `rev`: `Ok(None)` when git has no such file, an error when it is
    /// not UTF-8 (it is never rewritten lossily). Nothing is trimmed: a bump keeps every byte
    /// but the version.
    fn show_at(&self, rev: &str, path: &str) -> Result<Option<String>, String> {
        match git::show_raw(self.dir(), rev, path) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| format!("{path} is not valid UTF-8; it is not rewritten")),
            Err(_) => Ok(None),
        }
    }

    /// A commit on `parent` with `changes` (path to text) written over its tree.
    fn commit_files(
        &self,
        parent: &str,
        changes: &BTreeMap<String, String>,
        msg: &str,
    ) -> Result<String, String> {
        let idx = std::env::temp_dir().join(format!(
            "mason-release-index-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let plumb = |args: &[&str], input: Option<&str>| -> Result<String, String> {
            let mut c = git::command_in(self.dir());
            c.current_dir(self.dir())
                .args(["-c", "user.name=MASON", "-c", "user.email=mason@localhost"])
                .args(args)
                .env("GIT_INDEX_FILE", &idx)
                .stdin(if input.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = c.spawn().map_err(|e| format!("git: {e}"))?;
            if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
                stdin
                    .write_all(text.as_bytes())
                    .map_err(|e| format!("git: {e}"))?;
            }
            let out = child.wait_with_output().map_err(|e| format!("git: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "git {}: {}",
                    args.join(" "),
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        };
        let res = (|| {
            plumb(&["read-tree", parent], None)?;
            for (path, text) in changes {
                let blob = plumb(&["hash-object", "-w", "--stdin"], Some(text))?;
                plumb(
                    &[
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        &format!("100644,{blob},{path}"),
                    ],
                    None,
                )?;
            }
            let tree = plumb(&["write-tree"], None)?;
            plumb(&["commit-tree", &tree, "-p", parent, "-m", msg], None)
        })();
        let _ = std::fs::remove_file(&idx);
        res
    }

    /// Land `commit` (a child of `old`) as the new base: the remote first, as a fast-forward
    /// only, then the local base.
    fn land(&self, commit: &str, old: &str) -> Result<(), String> {
        if let Some(r) = &self.repo.remote {
            g(
                self.dir(),
                &[
                    "push",
                    "--quiet",
                    r,
                    &format!("{commit}:refs/heads/{}", self.base()),
                ],
            )
            .map_err(|e| format!("the remote refused the commit (the base moved): {e}"))?;
        }
        let head = g(self.dir(), &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default();
        if head.trim() == format!("refs/heads/{}", self.base()) {
            g(self.dir(), &["merge", "--ff-only", "--quiet", commit])
        } else {
            g(
                self.dir(),
                &[
                    "update-ref",
                    &format!("refs/heads/{}", self.base()),
                    commit,
                    old,
                ],
            )
        }
        .map(|_| ())
        .map_err(|e| format!("the local base did not take the commit: {e}"))
    }

    fn rules(train: &Train) -> (Vec<FileRule>, Vec<FileRule>) {
        let build = match &train.build.source {
            BuildSource::Files(r) => r.clone(),
            _ => vec![],
        };
        (train.version.files.clone(), build)
    }

    /// The bump commit of `parent`: `None` when the files already hold the build's values.
    fn bump_commit(
        &self,
        train: &Train,
        version: &str,
        build: u64,
        tag: &str,
        parent: &str,
    ) -> Result<Option<String>, String> {
        let (vrules, brules) = Self::rules(train);
        let mut files: BTreeMap<String, String> = BTreeMap::new();
        for r in vrules.iter().chain(&brules) {
            let t = self
                .show_at(parent, &r.path)?
                .ok_or_else(|| format!("{} is not on the base", r.path))?;
            files.insert(r.path.clone(), t);
            // A Cargo.toml's lockfile is written with it.
            if r.path == "Cargo.toml" || r.path.ends_with("/Cargo.toml") {
                let lock = format!("{}.lock", r.path.trim_end_matches(".toml"));
                if let Some(t) = self.show_at(parent, &lock)? {
                    files.insert(lock, t);
                }
            }
        }
        let mut changed = apply(&files, &vrules, version)?;
        for (k, v) in &changed {
            files.insert(k.clone(), v.clone());
        }
        let more = apply(&files, &brules, &build.to_string())?;
        changed.extend(more);
        // What did not change is not committed.
        let mut unchanged = Vec::new();
        for (k, v) in &changed {
            if self.show_at(parent, k)?.as_deref() == Some(v.as_str()) {
                unchanged.push(k.clone());
            }
        }
        changed.retain(|k, _| !unchanged.contains(k));
        if changed.is_empty() {
            // Nothing to commit: the build is tagged on the parent itself.
            return Ok(None);
        }
        let msg = format!(
            "Release {tag}\n\nVersion {version}, build {build}. By MASON's release runner."
        );
        self.commit_files(parent, &changed, &msg).map(Some)
    }

    /// Put a bump commit that is not on the base where the remote has it (a draft can only
    /// name a commit the remote has). The ref is neither a branch nor a tag, so it starts no
    /// workflow, and it goes once the tag is out.
    fn hold(&self, tag: &str, commit: &str) -> Result<(), String> {
        let name = held_ref(tag);
        g(self.dir(), &["update-ref", &name, commit])?;
        if let Some(r) = &self.repo.remote {
            g(
                self.dir(),
                &["push", "--quiet", "--force", r, &format!("{commit}:{name}")],
            )
            .map_err(|e| format!("the remote did not take the bump commit: {e}"))?;
        }
        Ok(())
    }

    /// Drop the ref [`GitHost::hold`] made for `tag`, if there is one. Best effort.
    fn release_hold(&self, name: &str) {
        if g(self.dir(), &["rev-parse", "--verify", "--quiet", name]).is_err() {
            return;
        }
        if let Some(r) = &self.repo.remote {
            if let Err(e) = g(self.dir(), &["push", "--quiet", r, &format!(":{name}")]) {
                tracing::warn!("{name} is left on {r}: {e}");
                return;
            }
        }
        let _ = g(self.dir(), &["update-ref", "-d", name]);
    }

    /// The commit among `old..head` that is this build's bump.
    fn find_bump(&self, old: &str, head: &str, tag: &str) -> Option<String> {
        let out = g(
            self.dir(),
            &[
                "log",
                "--format=%H",
                &format!("--grep=^Release {}$", tag.replace('.', "\\.")),
                &format!("{old}..{head}"),
            ],
        )
        .ok()?;
        out.lines().next().map(|s| s.trim().to_string())
    }
}

impl Host for GitHost {
    fn workflow_files(&self, sha: &str) -> Vec<(String, String)> {
        mason_adapters::github::workflow_files_at(self.dir(), sha)
    }

    fn registration_file(&self) -> String {
        self.judge
            .registration_file()
            .unwrap_or_else(|| "the project's registration file".into())
    }

    fn log_path(&self, train: &str, build: u64) -> Option<String> {
        let file = format!("{}-{build}.log", train.replace(['/', '\\'], "_"));
        Some(self.judge.log_dir()?.join(file).display().to_string())
    }

    fn now_ms(&self) -> u64 {
        (self.now_ms)()
    }

    fn ci_pause(&self, cancelled: &dyn Fn() -> bool) {
        super::runner::sliced_pause(self.pause, cancelled)
    }

    fn tag_out(&self, tag: &str) -> Result<bool, String> {
        let name = format!("refs/tags/{tag}");
        let found = match &self.repo.remote {
            Some(r) => g(self.dir(), &["ls-remote", "--tags", r, &name])?,
            None => g(self.dir(), &["tag", "--list", tag])?,
        };
        Ok(!found.trim().is_empty())
    }

    fn base_red(&self) -> Result<bool, String> {
        self.judge.base_red()
    }

    fn sync_local_base(&self) -> Option<String> {
        let r = self.repo.remote.as_deref()?;
        mason_landing::promote::sync_local_base(self.dir(), r, self.base()).problem()
    }

    fn local_sha(&self) -> Result<String, String> {
        g(
            self.dir(),
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", self.base()),
            ],
        )
        .map(|s| s.trim().to_string())
    }

    fn remote_sha(&self) -> Result<Option<String>, String> {
        let Some(r) = &self.repo.remote else {
            return self.local_sha().map(Some);
        };
        let out = g(
            self.dir(),
            &["ls-remote", r, &format!("refs/heads/{}", self.base())],
        )?;
        Ok(out
            .split_whitespace()
            .next()
            .map(String::from)
            .filter(|s| !s.is_empty()))
    }

    fn ci(&self, sha: &str) -> Result<Ci, String> {
        self.judge.ci(sha)
    }

    fn ci_reading(&self, sha: &str) -> Result<CiReading, String> {
        self.judge.ci_reading(sha)
    }

    fn ask_for_secrets(&self, train: &Train) {
        self.judge.ask_for_secrets(train)
    }

    fn secret_missing(&self, train: &Train) -> Result<Option<String>, String> {
        self.judge.secret_missing(train)
    }

    fn file_missing(&self, sha: &str, path: &str) -> Result<bool, String> {
        Ok(git::run(self.dir(), &["cat-file", "-e", &format!("{sha}:{path}")]).is_err())
    }

    fn plan(&self, train: &Train, world: &World) -> Result<Plan, String> {
        let facts = gather(world, self.project, &self.repo, train, (self.now_ms)())?;
        Ok(plan(train, &facts))
    }

    fn bump_branch(&self, train: &Train) -> Option<String> {
        match train.branch_model {
            BranchModel::TagOnly => None,
            BranchModel::BumpCommit => Some(self.repo.base.clone()),
            BranchModel::ReleaseBranch => Some(format!("release/{}", train.name)),
        }
    }

    fn bump(
        &self,
        train: &Train,
        version: &str,
        build: u64,
        tag: &str,
        base_sha: &str,
    ) -> Result<Option<String>, String> {
        if train.branch_model == BranchModel::ReleaseBranch {
            return Err("release-branch trains are not bumped by the runner yet".into());
        }
        let head = self.remote_head()?;
        if head != base_sha {
            // A re-run after a crash finds its own bump already landed.
            return self
                .find_bump(base_sha, &head, tag)
                .map(Some)
                .ok_or_else(|| {
                    format!(
                        "the base moved from {} to {} since the gate: a landing got there first",
                        &base_sha[..base_sha.len().min(10)],
                        &head[..head.len().min(10)]
                    )
                });
        }
        let Some(commit) = self.bump_commit(train, version, build, tag, base_sha)? else {
            return Ok(None);
        };
        self.land(&commit, base_sha)?;
        Ok(Some(commit))
    }

    fn bump_pinned(
        &self,
        train: &Train,
        version: &str,
        build: u64,
        tag: &str,
        sha: &str,
    ) -> Result<Option<String>, String> {
        if train.branch_model == BranchModel::ReleaseBranch {
            return Err("release-branch trains are not bumped by the runner yet".into());
        }
        let head = self.remote_head()?;
        if head == sha {
            match self.bump(train, version, build, tag, sha) {
                // A landing got there between the look and the push: bump off the base.
                Err(_) if self.remote_head()? != sha => {}
                done => return done,
            }
        } else if let Some(done) = self.find_bump(sha, &head, tag) {
            // A re-run after a crash finds its own bump already landed.
            return Ok(Some(done));
        }
        let Some(commit) = self.bump_commit(train, version, build, tag, sha)? else {
            return Ok(None);
        };
        self.hold(tag, &commit)?;
        Ok(Some(commit))
    }

    fn on_remote_base(&self, sha: &str) -> Result<bool, String> {
        let head = self.remote_head()?;
        Ok(git::is_ancestor(self.dir(), sha, &head))
    }

    fn landed_since(&self, sha: &str) -> Result<Option<u64>, String> {
        // What landed is what the remote has: bring the local base up first (best effort).
        let _ = self.sync_local_base();
        let head = self.local_sha()?;
        if head == sha {
            return Ok(Some(0));
        }
        work_between(self.dir(), sha, &head).map(Some)
    }

    fn revert_bump(&self, commit: &str) -> Result<(), String> {
        let head = self.remote_head()?;
        // A pinned build's bump that only its tag reached: there is nothing on the base.
        if !git::is_ancestor(self.dir(), commit, &head) {
            let held = g(
                self.dir(),
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    "--points-at",
                    commit,
                    HELD,
                ],
            )?;
            held.lines().for_each(|r| self.release_hold(r.trim()));
            return Ok(());
        }
        let parent = format!("{commit}^");
        let list = g(
            self.dir(),
            &[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "-r",
                &parent,
                commit,
            ],
        )?;
        let mut undo: BTreeMap<String, String> = BTreeMap::new();
        for path in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let cur = self.show_at(&head, path)?;
            let bumped = self.show_at(commit, path)?;
            let old = self
                .show_at(&parent, path)?
                .ok_or_else(|| format!("{path} was not there before the bump"))?;
            if cur.as_deref() == Some(old.as_str()) {
                continue;
            }
            if cur != bumped {
                return Err(format!(
                    "{path} changed after the bump; it is not reverted over those changes"
                ));
            }
            undo.insert(path.to_string(), old);
        }
        if undo.is_empty() {
            return Ok(());
        }
        let msg = format!("Revert release bump {commit}\n\nThe build failed before upload.");
        let local = self.local_sha()?;
        let c = self.commit_files(&head, &undo, &msg)?;
        // The local base is the old one only when it matches the remote's.
        self.land(&c, if local == head { &head } else { &local })
    }

    fn push_tag(&self, tag: &str, sha: &str) -> Result<(), String> {
        let have = g(
            self.dir(),
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/tags/{tag}^{{commit}}"),
            ],
        );
        match have {
            Ok(h) if h.trim() == sha => {}
            Ok(h) => {
                return Err(format!(
                    "the tag {tag} exists at {}: a tag is never moved",
                    h.trim()
                ))
            }
            Err(_) if self.annotated => {
                g(self.dir(), &["tag", "-a", tag, sha, "-m", tag])?;
            }
            Err(_) => {
                g(self.dir(), &["tag", tag, sha])?;
            }
        }
        if let Some(r) = &self.repo.remote {
            g(
                self.dir(),
                &["push", "--quiet", r, &format!("refs/tags/{tag}")],
            )?;
        }
        self.release_hold(&held_ref(tag));
        Ok(())
    }

    fn delete_tag(&self, tag: &str) -> Result<(), String> {
        if let Some(r) = &self.repo.remote {
            let there = g(
                self.dir(),
                &["ls-remote", "--tags", r, &format!("refs/tags/{tag}")],
            )?;
            if !there.trim().is_empty() {
                g(
                    self.dir(),
                    &["push", "--quiet", r, &format!(":refs/tags/{tag}")],
                )?;
            }
        }
        let _ = g(self.dir(), &["tag", "-d", tag]);
        Ok(())
    }
}
