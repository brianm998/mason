// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason push` (#4316): a push to the base that landing did not make is linted, built and
//! tested first.
//!
//! The commits of a worktree that the base lacks are put onto the fetched tip in a checkout of
//! the daemon's own, and that commit is checked by landing's own functions
//! ([`crate::landing::PushChecker`]): the lint tier, the build floor and the selected tests with
//! the regression set, holding slots as a person does. Green, that very commit is pushed as a
//! fast-forward. A base that moved meanwhile is folded in, and lint and the build run again only
//! if the move can change the result, by landing's rule. `--override` skips the tests, never
//! lint or the build; it is recorded as an intervention and the new tip is tested at once by the
//! outside-push watch. [`crate::outside_push`] stays as the net below all of this.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use crate::landing::PushChecker;
use mason_core::ProjectId;
use mason_landing::git;
use mason_landing::promote::{promote, PromoteError};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// How many times a base that keeps moving is folded in before the push gives up.
const MAX_FOLDS: u32 = 5;

/// How many finished pushes are kept for the CLI to read.
const KEPT: usize = 20;

/// The `pre-push` hook, with `@BASE@` for the base branch.
pub const HOOK: &str = include_str!("../hooks/pre-push");

/// The intervention kind of an overridden push.
pub const OVERRIDE_KIND: &str = "push-override";

/// What to push.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// The worktree the commits are in.
    pub cwd: PathBuf,
    /// The commit to push: its `HEAD`.
    pub head: String,
    /// `--override REASON`: push without waiting for the tests.
    pub override_reason: Option<String>,
    /// Who asked, for the record.
    pub who: String,
}

/// How a push ended.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub pushed: bool,
    /// The commit that was pushed, or that was checked and found red.
    pub commit: String,
    /// The red checks and tests.
    pub failed: Vec<String>,
    /// What the checks said.
    pub output: String,
    pub message: String,
}

impl Report {
    /// The report as the API sends it.
    pub fn json(&self) -> Value {
        json!({
            "pushed": self.pushed,
            "commit": self.commit,
            "failed": self.failed,
            "output": self.output,
            "message": self.message,
        })
    }
}

fn short(sha: &str) -> &str {
    sha.get(..10).unwrap_or(sha)
}

fn stopped(message: impl Into<String>) -> Report {
    Report {
        message: message.into(),
        ..Default::default()
    }
}

/// The project of `name`, else the one whose repository `cwd` is a worktree of.
pub fn project_for(d: &Daemon, name: Option<&str>, cwd: &Path) -> Result<ProjectId, String> {
    if let Some(n) = name {
        return d
            .project_id_by_name(n)
            .ok_or_else(|| format!("no project {n:?}"));
    }
    let real = |p: PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
    let here = git::common_dir(cwd)
        .map(real)
        .ok_or_else(|| format!("{} is not a git worktree", cwd.display()))?;
    d.projects()
        .into_iter()
        .find(|(_, p)| git::common_dir(&p.path).map(real).as_ref() == Some(&here))
        .map(|(pid, _)| pid)
        .ok_or_else(|| "this is not a worktree of a registered project: give --project".to_string())
}

/// Check `req` and push it. `say` is told what is being done.
pub fn push(d: &Arc<Daemon>, pid: ProjectId, req: &Request, say: &dyn Fn(&str)) -> Report {
    let _caller = mason_adapter_api::github_budget::as_caller("landing");
    run(d, pid, req, say).unwrap_or_else(stopped)
}

/// The changed files of `from..to`.
fn files(repo: &Path, from: &str, to: &str) -> Result<Vec<String>, String> {
    let out = git::run(repo, &["diff", "--name-only", &format!("{from}..{to}")])
        .map_err(|e| e.to_string())?;
    Ok(out.lines().map(str::to_string).collect())
}

/// Check out `head` on top of `tip` in `wt`: `head` itself when it holds `tip`, else a merge
/// of it into `tip`. Returns the commit.
fn fold(wt: &Path, base: &str, tip: &str, head: &str) -> Result<String, String> {
    let at = |rev: &str| {
        git::run(wt, &["checkout", "--force", "--detach", rev]).map_err(|e| e.to_string())
    };
    if git::is_ancestor(wt, tip, head) {
        at(head)?;
        return Ok(head.to_string());
    }
    at(tip)?;
    let msg = format!("Merge commit '{}' into {base} (mason push)", short(head));
    if let Err(e) = git::run(wt, &["merge", "--no-ff", "-m", &msg, head]) {
        let clashing = git::run(wt, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap_or_default()
            .lines()
            .collect::<Vec<_>>()
            .join(", ");
        let _ = git::run(wt, &["merge", "--abort"]);
        return Err(if clashing.is_empty() {
            format!("the commits could not be merged onto {base}: {e}; nothing was pushed")
        } else {
            format!(
                "conflict with {base} in {clashing}: merge {base} into your branch, resolve it \
                 and run `mason push` again; nothing was pushed"
            )
        });
    }
    git::rev_parse(wt, "HEAD").map_err(|e| e.to_string())
}

fn red(commit: &str, r: &crate::suites::OverRun) -> Report {
    let mut failed: Vec<String> = r.failed.iter().cloned().collect();
    failed.extend(r.failing.values().flatten().cloned());
    Report {
        pushed: false,
        commit: commit.to_string(),
        message: format!("red: {}; nothing was pushed", failed.join(", ")),
        failed,
        output: r.notes.join("\n"),
    }
}

fn run(
    d: &Arc<Daemon>,
    pid: ProjectId,
    req: &Request,
    say: &dyn Fn(&str),
) -> Result<Report, String> {
    let p: ProjectCfg = d.project(pid).ok_or("no such project")?.clone();
    let reason = match req.override_reason.as_deref().map(str::trim) {
        Some("") => return Err("--override needs a reason".into()),
        r => r,
    };
    let mut checker = PushChecker::new(d, pid)?;
    let remote = if checker.config().mode.local_only() {
        None
    } else {
        p.remote.clone()
    };
    let remote = remote.as_deref();
    let base_ref = remote.map_or_else(|| p.base.clone(), |r| format!("{r}/{}", p.base));
    let lock = d.repo_lock(pid);
    let (head, tip) = {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = remote {
            say(&format!("fetching {r}"));
            git::run(&p.path, &["fetch", "--prune", r])
                .map_err(|e| format!("the fetch failed, so nothing was checked: {e}"))?;
        }
        let rev = format!("{}^{{commit}}", req.head);
        if git::rev_parse(&p.path, &rev).is_err() {
            // A worktree of another clone: bring its commits over.
            let from = req.cwd.to_string_lossy();
            git::run(&p.path, &["fetch", "--no-tags", &from, &req.head])
                .map_err(|e| format!("cannot read {} from {from}: {e}", req.head))?;
        }
        let head = git::rev_parse(&p.path, &rev).map_err(|e| e.to_string())?;
        let tip = git::rev_parse(&p.path, &base_ref).map_err(|e| e.to_string())?;
        (head, tip)
    };
    if git::is_ancestor(&p.path, &head, &tip) {
        return Ok(stopped(format!(
            "nothing to push: {} already has {}",
            p.base,
            short(&head)
        )));
    }
    let log_dir = d
        .cfg
        .task_dir(0)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join("batches")
        .join(format!("push-{}", short(&head)));
    let label = format!("push-{}-{}", short(&head), now_ms());
    let path = checker.checkout_path();
    // Held until the push ends, so another push takes a checkout of its own.
    let claim = d.pushes.claim(path);
    let wt = claim.path.clone();
    let _in_use = d.after_landing.enter(&label);
    let remove = || {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    };
    {
        remove();
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::run(
            &p.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
        )
        .map_err(|e| e.to_string())?;
    }
    let out = (|| {
        checker.set_up(&wt)?;
        let mut base = tip.clone();
        let mut commit = fold(&wt, &p.base, &base, &head)?;
        let r = checker.check(&wt, &base, &log_dir, &label, reason.is_none(), say)?;
        if !r.green {
            return Ok(red(&commit, &r));
        }
        let mut said = r.notes;
        for round in 1..=MAX_FOLDS {
            say(&format!("pushing {} to {}", short(&commit), p.base));
            let pushed = {
                let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                promote(
                    &p.path,
                    &wt,
                    remote,
                    &p.base,
                    &base_ref,
                    &commit,
                    &d.cfg.network_backoff,
                )
            };
            match pushed {
                Ok(()) => {
                    if let Some(why) = reason {
                        note_override(d, pid, &p, req, &base, &commit, why);
                    }
                    return Ok(Report {
                        pushed: true,
                        message: format!("pushed {} to {}", short(&commit), p.base),
                        commit,
                        failed: vec![],
                        output: said.join("\n"),
                    });
                }
                Err(PromoteError::Moved) => {}
                Err(e) => return Err(format!("the push failed: {e:?}")),
            }
            let next = git::rev_parse(&p.path, &base_ref).map_err(|e| e.to_string())?;
            if git::is_ancestor(&p.path, &head, &next) {
                return Ok(stopped(format!(
                    "nothing to push: {} already has it",
                    p.base
                )));
            }
            let moved = files(&p.path, &base, &next)?;
            let ours = files(&p.path, &base, &commit)?;
            let again = checker.move_can_change(&wt, &base, &next, &ours, &moved);
            say(&format!(
                "{} moved to {}: folding it in",
                p.base,
                short(&next)
            ));
            commit = fold(&wt, &p.base, &next, &head)?;
            base = next;
            if again {
                say("the move can change the result: rechecking lint and the build");
                let r = checker.check(
                    &wt,
                    &base,
                    &log_dir,
                    &format!("{label}-fold{round}"),
                    false,
                    say,
                )?;
                if !r.green {
                    return Ok(red(&commit, &r));
                }
                said = r.notes;
            }
        }
        Err(format!(
            "{} moved {MAX_FOLDS} times in a row; nothing was pushed, try again",
            p.base
        ))
    })();
    remove();
    out
}

/// Record an overridden push and have its tip tested at once.
fn note_override(
    d: &Arc<Daemon>,
    pid: ProjectId,
    p: &ProjectCfg,
    req: &Request,
    before: &str,
    commit: &str,
    reason: &str,
) {
    let detail = format!("pushed {} to {} without its tests", short(commit), p.base);
    if let Err(e) = d.store.record_intervention(
        OVERRIDE_KIND,
        None,
        &p.id,
        &req.who,
        &detail,
        reason,
        now_ms(),
    ) {
        tracing::warn!(project = %p.id, "the override of a push was not recorded: {e}");
    }
    let (d, before, commit) = (d.clone(), before.to_string(), commit.to_string());
    let spawned = std::thread::Builder::new()
        .name("push-tested".into())
        .spawn(move || {
            crate::bg::guarded(
                &d,
                "push-tested",
                || {},
                || crate::outside_push::test_now(&d, pid, &before, &commit),
            )
        });
    if let Err(e) = spawned {
        tracing::warn!("the pushed tip waits for the outside-push watch: {e}");
    }
}

/// Write the hook for `base` to `file` and return its text. A hook that is already there is
/// never replaced; the very same hook is left as it is.
pub fn install_hook(file: &Path, base: &str) -> Result<String, String> {
    use std::io::Write;
    if !git::valid_branch(base) || base.contains('\'') {
        return Err(format!("{base:?} is not a branch name the hook can hold"));
    }
    let text = HOOK.replace("@BASE@", base);
    let say = |e: std::io::Error| format!("{}: {e}", file.display());
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(say)?;
    }
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o755);
    }
    match open.open(file) {
        Ok(mut f) => f.write_all(text.as_bytes()).map_err(say)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if std::fs::read_to_string(file).map_err(say)? != text {
                return Err(format!(
                    "there is a hook at {} already; it was not replaced. Call the lines below \
                     from it, or move it away and run this again.\n\n{text}",
                    file.display()
                ));
            }
        }
        Err(e) => return Err(say(e)),
    }
    Ok(text)
}

#[derive(Default)]
struct Job {
    lines: Vec<String>,
    report: Option<Report>,
}

/// The pushes this daemon is making or has made since it started.
#[derive(Default)]
pub struct Jobs {
    next: AtomicU64,
    jobs: Mutex<BTreeMap<u64, Job>>,
    checkouts: Mutex<std::collections::HashSet<PathBuf>>,
    /// Held by each pass of the outside-push watch.
    pub(crate) watching: Mutex<()>,
}

/// A checkout path held by one push.
struct Claim<'a> {
    held: &'a Mutex<std::collections::HashSet<PathBuf>>,
    path: PathBuf,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.path);
    }
}

impl Jobs {
    fn claim(&self, base: PathBuf) -> Claim<'_> {
        let mut held = self.checkouts.lock().unwrap_or_else(|e| e.into_inner());
        let mut path = base.clone();
        let mut n = 1;
        while !held.insert(path.clone()) {
            n += 1;
            let mut name = base.clone().into_os_string();
            name.push(format!("-{n}"));
            path = name.into();
        }
        Claim {
            held: &self.checkouts,
            path,
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut BTreeMap<u64, Job>) -> T) -> T {
        f(&mut self.jobs.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The progress lines of push `id` and, once it ended, its report.
    pub fn status(&self, id: u64) -> Option<(Vec<String>, Option<Report>)> {
        self.with(|j| j.get(&id).map(|j| (j.lines.clone(), j.report.clone())))
    }
}

/// Start a push in the background; its id, for [`Jobs::status`].
pub fn start(d: &Arc<Daemon>, pid: ProjectId, req: Request) -> Result<u64, String> {
    let id = d.pushes.next.fetch_add(1, Ordering::SeqCst) + 1;
    d.pushes.with(|j| {
        j.insert(id, Job::default());
        while j.len() > KEPT {
            let Some(old) = j.iter().find(|(_, x)| x.report.is_some()).map(|(k, _)| *k) else {
                break;
            };
            j.remove(&old);
        }
    });
    let d2 = d.clone();
    std::thread::Builder::new()
        .name("push".into())
        .spawn(move || {
            let say = |line: &str| {
                d2.pushes.with(|j| {
                    if let Some(job) = j.get_mut(&id) {
                        job.lines.push(line.to_string());
                    }
                });
            };
            let end = |report: Report| {
                d2.pushes.with(|j| {
                    if let Some(job) = j.get_mut(&id) {
                        job.report = Some(report);
                    }
                });
            };
            // A panic still ends the job, or the CLI would wait for a report for good.
            crate::bg::guarded(
                &d2,
                "push",
                || end(stopped("the push failed inside the daemon; see its log")),
                || end(push(&d2, pid, &req, &say)),
            );
        })
        .map_err(|e| format!("the push could not be started: {e}"))?;
    Ok(id)
}
