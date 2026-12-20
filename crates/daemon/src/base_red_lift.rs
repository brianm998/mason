// SPDX-License-Identifier: GPL-3.0-or-later

//! Lifting a landing base-red freeze that CI has since proven green (task 3005).
//!
//! A post-land freeze is cleared only by a verified batch or a green post-land tier. When its
//! fix task is not real, parked or not landing, nothing clears it, so a green base stayed frozen
//! for nine hours. The freeze reason carries a trailer `[base-red <sha> ci=<glob>|<glob>]`: the
//! commit it froze on and the CI job globs of the suites that were red. When the base has moved
//! past that commit and the newest finished CI run on the new base commit has every glob
//! matching at least one job, all of them green, the freeze is lifted. The fix task is never
//! read or changed. A freeze with no trailer, or with neither globs nor suites, is left to the
//! old routes.
//!
//! A red suite no CI job covers (`lint`) is named in the trailer too (`suites=lint|..`, task
//! 3178). Once the base has moved past the commit, those suites run once on the new tip and the
//! freeze lifts when they are green (and CI is, for the globs, if any).

use crate::daemon::Daemon;
use mason_core::ProjectId;
use std::sync::Arc;

const OPEN: &str = "[base-red ";

/// `reason` with the trailer naming the commit the freeze began on and the CI job globs of the
/// failed suites.
pub fn with_trailer(reason: &str, commit: &str, globs: &[String]) -> String {
    with_trailer_suites(reason, commit, globs, &[])
}

/// [`with_trailer`], and the names of the red suites that no CI job covers (`lint`): they are
/// run once on a newer base to lift the freeze (task 3178).
pub fn with_trailer_suites(
    reason: &str,
    commit: &str,
    globs: &[String],
    suites: &[String],
) -> String {
    let mut t = format!("{reason} {OPEN}{commit} ci={}", globs.join("|"));
    if !suites.is_empty() {
        t.push_str(&format!(" suites={}", suites.join("|")));
    }
    t.push(']');
    t
}

/// The commit, the job globs and the CI-less suite names a reason's trailer records.
pub fn parse_trailer_suites(reason: &str) -> Option<(String, Vec<String>, Vec<String>)> {
    let i = reason.rfind(OPEN)?;
    let inner = reason[i + OPEN.len()..].strip_suffix(']')?;
    let (sha, rest) = inner.split_once(" ci=")?;
    let (ci, suites) = rest.split_once(" suites=").unwrap_or((rest, ""));
    let list = |s: &str| -> Vec<String> {
        s.split('|')
            .filter(|g| !g.is_empty())
            .map(String::from)
            .collect()
    };
    (!sha.is_empty()).then(|| (sha.to_string(), list(ci), list(suites)))
}

/// The commit and the job globs a reason's trailer records.
pub fn parse_trailer(reason: &str) -> Option<(String, Vec<String>)> {
    parse_trailer_suites(reason).map(|(s, g, _)| (s, g))
}

/// Runs suites once on a base commit.
pub trait SuiteProbe {
    /// `Ok(note)`: every suite was green on `base`. `Err(why)`: red, or nothing proven.
    fn run(&self, suites: &[String], base: &str) -> Result<String, String>;
}

/// A probe that never proves anything: CI-only lifting.
struct NoProbe;

impl SuiteProbe for NoProbe {
    fn run(&self, _: &[String], _: &str) -> Result<String, String> {
        Err("no probe".into())
    }
}

/// A CI source with no runs: for a freeze whose red suites have no CI job.
pub struct NoCi;

impl crate::ci_watch::Source for NoCi {
    fn runs(&self, _: &str) -> Result<Vec<mason_adapters::github::ActionsRun>, String> {
        Err("no CI".into())
    }
    fn jobs(&self, _: u64) -> Result<Vec<mason_adapters::github::ActionsJob>, String> {
        Err("no CI".into())
    }
    fn log_tail(&self, _: u64) -> Option<String> {
        None
    }
}

/// Lift the project's post-land freeze when `base` (the base branch's commit now) is past the
/// commit it froze on and CI is green on `base` in the jobs that cover the failing suites.
/// Returns the note naming the commit and the run that proved it.
pub fn lift_base_red(
    d: &Arc<Daemon>,
    pid: ProjectId,
    src: &dyn crate::ci_watch::Source,
    base: &str,
) -> Option<String> {
    lift_base_red_with(d, pid, src, base, &NoProbe)
}

/// [`lift_base_red`], and a freeze whose trailer names CI-less suites lifts when `probe` finds
/// them green on `base` (and CI is green for the globs, if there are any).
pub fn lift_base_red_with(
    d: &Arc<Daemon>,
    pid: ProjectId,
    src: &dyn crate::ci_watch::Source,
    base: &str,
    probe: &dyn SuiteProbe,
) -> Option<String> {
    let p = d.project(pid)?.clone();
    // The reason with the trailer: the post-land freeze's, or else the post-land hold's (#3388).
    let froze = d
        .store
        .freezes()
        .ok()
        .and_then(|fs| {
            fs.into_iter()
                .find(|f| f.project == p.id && f.source == "post-land")
        })
        .map(|f| f.reason);
    let held = froze.is_none();
    let reason = match froze {
        Some(r) => r,
        None => d.landing.post_land_hold(pid)?.reason,
    };
    let (froze_on, globs, suites) = parse_trailer_suites(&reason)?;
    if (globs.is_empty() && suites.is_empty()) || base.is_empty() || base == froze_on {
        return None;
    }
    let mut proof = Vec::new();
    let mut green = true;
    if !globs.is_empty() {
        let runs = src.runs(&p.base).ok()?;
        let run = runs
            .iter()
            .find(|r| r.sha == base && r.conclusion.is_some())?;
        let jobs = src.jobs(run.id).ok()?;
        green = globs.iter().all(|pat| {
            let hit: Vec<_> = jobs
                .iter()
                .filter(|j| {
                    let name = j.name.split_once('/').map_or(j.name.as_str(), |x| x.1);
                    crate::protect::glob(pat, name) || crate::protect::glob(pat, &j.name)
                })
                .collect();
            !hit.is_empty()
                && hit
                    .iter()
                    .all(|j| j.conclusion.as_deref() == Some("success"))
        });
        proof.push(format!("run {}", run.url));
    }
    if green && !suites.is_empty() {
        match probe.run(&suites, base) {
            Ok(note) => proof.push(note),
            Err(_) => green = false,
        }
    }
    if !green {
        return None;
    }
    if held {
        if !d.landing.lift_post_land_hold_stored(d, pid) {
            return None;
        }
    } else if !d.store.clear_freeze(&p.id).unwrap_or(false) {
        return None;
    }
    let note = format!(
        "base-red freeze lifted: green on {base} (frozen on {froze_on}), {}",
        proof.join(", ")
    );
    tracing::info!(project = %p.id, "{note}");
    d.landing.clear(pid, "redbase");
    d.landing.wake();
    d.poke();
    Some(note)
}

/// Runs the suites in a throwaway worktree of `base`, over the same path a post-land tier takes.
struct WorktreeProbe {
    d: Arc<Daemon>,
    pid: ProjectId,
}

impl SuiteProbe for WorktreeProbe {
    fn run(&self, suites: &[String], base: &str) -> Result<String, String> {
        let d = &self.d;
        let p = d.project(self.pid).ok_or("project gone")?.clone();
        let def = d.current_def(self.pid);
        let wt = d
            .cfg
            .landing_dir()
            .join(format!("{}-redbase-lift", p.id));
        let lock = d.repo_lock(self.pid);
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            mason_landing::git::remove_worktree(&p.path, &wt);
            mason_landing::git::run(
                &p.path,
                &["worktree", "add", "--detach", &wt.to_string_lossy(), base],
            )
            .map_err(|e| e.to_string())?;
        }
        let log_dir = d
            .cfg
            .task_dir(0)
            .parent()
            .map_or_else(|| std::path::PathBuf::from("."), std::path::Path::to_path_buf)
            .join("batches");
        let r = match crate::jobs::setup_checkout(&def, &wt) {
            Ok(()) => Some(crate::suites::run_over(
                d,
                &p,
                &def,
                suites,
                &wt,
                base,
                &log_dir,
                "redbase-lift",
                None,
                false,
                &crate::suites::Members::default(),
                false,
                &crate::suites::BatchCover::default(),
                None,
            )),
            Err(e) => {
                tracing::warn!("base-red lift: checkout not set up: {e}");
                None
            }
        };
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            mason_landing::git::remove_worktree(&p.path, &wt);
        }
        match r {
            Some(r) if r.network.is_none() && r.green => {
                Ok(format!("{} green in the lift run on it", suites.join(", ")))
            }
            Some(r) => Err(r.notes.join("\n")),
            None => Err("checkout not set up".into()),
        }
    }
}

/// Projects whose CI-less red suites were run for a base commit already (or are running): one
/// run per base commit.
static PROBED: std::sync::Mutex<Vec<(ProjectId, String)>> = std::sync::Mutex::new(Vec::new());

/// A freeze whose trailer names CI-less suites: when the base moved past its commit, run them
/// once on the new tip, off the caller's thread, and lift the freeze when all are green.
pub fn spawn_suite_lift(d: &Arc<Daemon>, pid: ProjectId, base: &str) {
    let Some(p) = d.project(pid).cloned() else {
        return;
    };
    let Some(row) = d
        .store
        .freezes()
        .ok()
        .and_then(|v| v.into_iter().find(|f| f.project == p.id && f.source == "post-land"))
    else {
        return;
    };
    let Some((froze_on, _, suites)) = parse_trailer_suites(&row.reason) else {
        return;
    };
    if suites.is_empty() || base.is_empty() || base == froze_on {
        return;
    }
    {
        let mut seen = PROBED.lock().unwrap_or_else(|e| e.into_inner());
        if seen.iter().any(|(q, b)| *q == pid && b == base) {
            return;
        }
        seen.retain(|(q, _)| *q != pid);
        seen.push((pid, base.to_string()));
    }
    let d = d.clone();
    let base = base.to_string();
    std::thread::spawn(move || {
        let probe = WorktreeProbe { d: d.clone(), pid };
        match crate::ci_watch::source(&p, "ci_jobs") {
            Ok((gh, _)) => lift_base_red_with(&d, pid, &gh, &base, &probe),
            Err(_) => lift_base_red_with(&d, pid, &NoCi, &base, &probe),
        };
    });
}
