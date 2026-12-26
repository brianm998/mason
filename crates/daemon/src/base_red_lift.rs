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
//!
//! CI may skip a glob's jobs on every run of the base branch (MASON's `test` jobs on develop
//! pushes), so no job ever matches it: the suites that cover that glob then run once on the new
//! tip instead. And when the fix task is canceled, or closed as already done, nothing more is
//! coming from it: all the frozen suites run once on the base as it is, without waiting for CI
//! or for the base to move (task 3552).

use crate::daemon::Daemon;
use mason_adapters::github::ActionsJob;
use mason_core::{EventKind, LandedOutcome, ProjectId, State, TaskId};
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

/// The reason with the trailer, the fix task, and whether it is a post-land hold rather than a
/// freeze: the post-land freeze's, or else the post-land hold's (#3388).
fn frozen_or_held(d: &Daemon, pid: ProjectId) -> Option<(String, Option<u64>, bool)> {
    let p = d.project(pid)?;
    let froze = d.store.freezes().ok().and_then(|fs| {
        fs.into_iter()
            .find(|f| f.project == p.id && f.source == "post-land")
    });
    match froze {
        Some(f) => Some((f.reason, f.fix_task, false)),
        None => d
            .landing
            .post_land_hold(pid)
            .map(|h| (h.reason, h.fix, true)),
    }
}

/// The suites of the definition that a CI job of `globs` proves.
fn suites_of(d: &Daemon, pid: ProjectId, globs: &[&String]) -> Vec<String> {
    d.current_def(pid)
        .testing
        .suites
        .iter()
        .filter(|s| s.ci_jobs.iter().any(|g| globs.contains(&g)))
        .map(|s| s.name.clone())
        .collect()
}

/// Does `job` belong to the glob? GitHub lists a skipped matrix job by its bare id (`test` for
/// `test (ubuntu-latest, 1)`), with the matrix never expanded, so a skipped job also matches by
/// the glob's name before its parenthesis.
fn job_matches(pat: &str, job: &ActionsJob) -> bool {
    let name = job.name.split_once('/').map_or(job.name.as_str(), |x| x.1);
    let name = name.trim();
    if crate::protect::glob(pat, name) || crate::protect::glob(pat, &job.name) {
        return true;
    }
    let stem = pat.split(" (").next().unwrap_or(pat);
    skipped(job)
        && (name == stem
            || name
                .strip_prefix(stem)
                .is_some_and(|rest| rest.starts_with(" (")))
}

fn skipped(job: &ActionsJob) -> bool {
    job.conclusion.as_deref() == Some("skipped")
}

/// What CI's finished runs on the base say of the globs.
struct CiSays<'g> {
    proof: Vec<String>,
    /// The globs whose jobs were skipped on every run that has them.
    skipped: Vec<&'g String>,
}

/// `None`: not proven (a red job, no job at all for a glob, or no finished run).
fn ci_says<'g>(
    src: &dyn crate::ci_watch::Source,
    branch: &str,
    base: &str,
    globs: &'g [String],
) -> Option<CiSays<'g>> {
    let runs = src.runs(branch).ok()?;
    let mut jobs = Vec::new();
    for run in runs
        .iter()
        .filter(|r| r.sha == base && r.conclusion.is_some())
    {
        jobs.push((run, src.jobs(run.id).ok()?));
    }
    let mut says = CiSays {
        proof: vec![],
        skipped: vec![],
    };
    for pat in globs {
        let mut was_skipped = false;
        let mut green = None;
        // The newest run that really ran the glob's jobs decides.
        for (run, jobs) in &jobs {
            let hit: Vec<_> = jobs.iter().filter(|j| job_matches(pat, j)).collect();
            if hit.iter().all(|j| skipped(j)) {
                was_skipped |= !hit.is_empty();
                continue;
            }
            if !hit
                .iter()
                .all(|j| j.conclusion.as_deref() == Some("success"))
            {
                return None;
            }
            green = Some(format!("run {}", run.url));
            break;
        }
        match green {
            Some(p) if !says.proof.contains(&p) => says.proof.push(p),
            Some(_) => {}
            None if was_skipped => says.skipped.push(pat),
            None => return None,
        }
    }
    Some(says)
}

/// [`lift_base_red`], and a freeze whose trailer names CI-less suites, or globs whose jobs CI
/// skipped, lifts when `probe` finds those suites green on `base`.
pub fn lift_base_red_with(
    d: &Arc<Daemon>,
    pid: ProjectId,
    src: &dyn crate::ci_watch::Source,
    base: &str,
    probe: &dyn SuiteProbe,
) -> Option<String> {
    let p = d.project(pid)?.clone();
    let (reason, _, held) = frozen_or_held(d, pid)?;
    let (froze_on, globs, mut suites) = parse_trailer_suites(&reason)?;
    if (globs.is_empty() && suites.is_empty()) || base.is_empty() || base == froze_on {
        return None;
    }
    let mut proof = Vec::new();
    if !globs.is_empty() {
        let says = ci_says(src, &p.base, base, &globs)?;
        proof = says.proof;
        if !says.skipped.is_empty() {
            let more = suites_of(d, pid, &says.skipped);
            if more.is_empty() {
                return None;
            }
            for s in more {
                if !suites.contains(&s) {
                    suites.push(s);
                }
            }
        }
    }
    if !suites.is_empty() {
        proof.push(probe.run(&suites, base).ok()?);
    }
    lift(d, pid, &reason, held, base, &froze_on, &proof)
}

/// The hold's or freeze's fix task will not land anything: run every frozen suite once on
/// `base`, wherever CI and the base branch are, and lift when they are green.
fn lift_without_fix(
    d: &Arc<Daemon>,
    pid: ProjectId,
    base: &str,
    probe: &dyn SuiteProbe,
) -> Option<String> {
    let (reason, _, held) = frozen_or_held(d, pid)?;
    let (froze_on, globs, mut suites) = parse_trailer_suites(&reason)?;
    for s in suites_of(d, pid, &globs.iter().collect::<Vec<_>>()) {
        if !suites.contains(&s) {
            suites.push(s);
        }
    }
    if suites.is_empty() || base.is_empty() {
        return None;
    }
    let proof = [probe.run(&suites, base).ok()?];
    lift(d, pid, &reason, held, base, &froze_on, &proof)
}

/// Lift the freeze or hold that `reason` names. A newer red (another reason) stays.
fn lift(
    d: &Arc<Daemon>,
    pid: ProjectId,
    reason: &str,
    held: bool,
    base: &str,
    froze_on: &str,
    proof: &[String],
) -> Option<String> {
    let p = d.project(pid)?.clone();
    let now = frozen_or_held(d, pid)?;
    if now.0 != reason || now.2 != held {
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
    /// Run even where this base commit was run already (the fix task is gone).
    again: bool,
}

impl SuiteProbe for WorktreeProbe {
    fn run(&self, suites: &[String], base: &str) -> Result<String, String> {
        let d = &self.d;
        let p = d.project(self.pid).ok_or("project gone")?.clone();
        let def = d.current_def(self.pid);
        // One run per base commit.
        {
            let mut seen = PROBED.lock().unwrap_or_else(|e| e.into_inner());
            let done = seen.iter().any(|(q, b)| *q == self.pid && b == base);
            if done && !self.again {
                return Err("this base commit was run already".into());
            }
            seen.retain(|(q, _)| *q != self.pid);
            seen.push((self.pid, base.to_string()));
        }
        // A run that proved nothing either way is asked again later.
        let forget = || {
            PROBED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(q, b)| *q != self.pid || b != base);
        };
        let short = base.get(..10).unwrap_or(base);
        let wt = d
            .cfg
            .landing_dir()
            .join(format!("{}-redbase-lift-{short}", p.id));
        let lock = d.repo_lock(self.pid);
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            mason_landing::git::remove_worktree(&p.path, &wt);
            mason_landing::git::run(
                &p.path,
                &["worktree", "add", "--detach", &wt.to_string_lossy(), base],
            )
            .map_err(|e| {
                forget();
                e.to_string()
            })?;
        }
        let log_dir = d
            .cfg
            .task_dir(0)
            .parent()
            .map_or_else(|| std::path::PathBuf::from("."), std::path::Path::to_path_buf)
            .join("batches");
        let r = match crate::jobs::setup_own_checkout(&def, &wt) {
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
            // `passed` holds the suites proven green: one excused as known red (by the very red
            // that holds) proves nothing.
            Some(r)
                if r.network.is_none()
                    && r.green
                    && suites.iter().all(|s| r.passed.contains_key(s)) =>
            {
                Ok(format!("{} green in the lift run on it", suites.join(", ")))
            }
            Some(r) => {
                if r.network.is_some() {
                    forget();
                }
                Err(r.notes.join("\n"))
            }
            None => {
                forget();
                Err("checkout not set up".into())
            }
        }
    }
}

/// The base commit each project's red suites were last run for (or are being run for).
static PROBED: std::sync::Mutex<Vec<(ProjectId, String)>> = std::sync::Mutex::new(Vec::new());

/// The fix tasks whose end was answered with a run already: one run per task.
static FIX_GONE: std::sync::Mutex<Vec<(ProjectId, u64)>> = std::sync::Mutex::new(Vec::new());

/// Is the fix task over with nothing landed: canceled, or closed as already done?
fn fix_gone(d: &Daemon, fix: u64) -> bool {
    d.world().ok().is_some_and(|w| {
        w.tasks.get(&TaskId(fix)).is_some_and(|t| {
            t.state == State::Canceled || t.landed == Some(LandedOutcome::ClosedNoChange)
        })
    })
}

/// A task was canceled or closed with no change: when it is the fix task of a hold or freeze,
/// run the lift check at once.
pub(crate) fn on_event(d: &Arc<Daemon>, kind: &EventKind) {
    let (EventKind::Canceled { task, .. } | EventKind::ClosedNoChange { task, .. }) = kind else {
        return;
    };
    let task = task.0;
    let d = d.clone();
    // Off the emitter's thread, which may hold the landing lock.
    std::thread::spawn(move || {
        for pid in d.projects().keys() {
            if frozen_or_held(&d, *pid).is_some_and(|(_, fix, _)| fix == Some(task)) {
                spawn_fix_gone(&d, *pid);
            }
        }
    });
}

/// Run the check for a fix task that is gone, once, off the caller's thread. False when there
/// is no such task to answer.
fn spawn_fix_gone(d: &Arc<Daemon>, pid: ProjectId) -> bool {
    let Some((_, Some(fix), _)) = frozen_or_held(d, pid) else {
        return false;
    };
    if !fix_gone(d, fix) {
        return false;
    }
    {
        let mut seen = FIX_GONE.lock().unwrap_or_else(|e| e.into_inner());
        if seen.contains(&(pid, fix)) {
            return false;
        }
        seen.push((pid, fix));
    }
    let d = d.clone();
    std::thread::spawn(move || {
        let Some(p) = d.project(pid).cloned() else {
            return;
        };
        let Ok(base) = mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()]) else {
            return;
        };
        let probe = WorktreeProbe {
            d: d.clone(),
            pid,
            again: true,
        };
        lift_without_fix(&d, pid, base.trim(), &probe);
    });
    true
}

/// Off the caller's thread, [`lift_base_red_with`] with CI and a run of the suites it needs.
pub fn spawn_lift(d: &Arc<Daemon>, pid: ProjectId, base: &str) {
    let Some(p) = d.project(pid).cloned() else {
        return;
    };
    if frozen_or_held(d, pid).is_none() {
        return;
    }
    let d = d.clone();
    let base = base.to_string();
    std::thread::spawn(move || {
        let probe = WorktreeProbe {
            d: d.clone(),
            pid,
            again: false,
        };
        match crate::ci_watch::source(&p, "ci_jobs") {
            Ok((gh, _)) => lift_base_red_with(&d, pid, &gh, &base, &probe),
            Err(_) => lift_base_red_with(&d, pid, &NoCi, &base, &probe),
        };
    });
}

/// The quick look, often: a freeze or hold whose fix task is gone is checked at once, and one
/// whose red suites all have no CI job runs them when the base moved past its commit.
pub fn spawn_suite_lift(d: &Arc<Daemon>, pid: ProjectId, base: &str) {
    if spawn_fix_gone(d, pid) {
        return;
    }
    let Some((froze_on, globs, suites)) =
        frozen_or_held(d, pid).and_then(|(r, _, _)| parse_trailer_suites(&r))
    else {
        return;
    };
    if !globs.is_empty() || suites.is_empty() || base == froze_on {
        return;
    }
    let ran = PROBED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(q, b)| *q == pid && b == base);
    if !ran {
        spawn_lift(d, pid, base);
    }
}
