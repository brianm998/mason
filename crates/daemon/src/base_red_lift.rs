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
//!
//! A post-land hold that names what was red (#3977) lifts only when each name is proved green on
//! the new base, however the suites above came out: an exit-script run selects its scripts, so a
//! green suite may not have run the red one. The named scripts are run for it. Names proved are
//! dropped and the rest stay held. A name is proved by CI when every job of its suite's `ci_jobs`
//! ran green, and a script that the base no longer has is not waited for.
//!
//! One retest runs at a time for a project of a daemon (they share the test worlds, and a
//! checkout named for its base). What is asked meanwhile is served once, after it, on the base
//! branch's tip as it is then.
//!
//! Only a base that contains the red commit is retested: one from before it, such as a local base
//! branch left behind, is green with nothing fixed. In its place the base branch's fetched tip
//! is retested ([`retest_base`]). That tip answers too for a red commit that is no longer on the
//! branch (gone from the repository, or rewritten away), so that no hold is left without a way out.

use crate::daemon::{now_ms, Daemon};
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

    /// [`SuiteProbe::run`] for a hold that names what was red: `named` (`(suite, test)`) are
    /// run as well, and those seen to pass are given back. A probe that cannot run single
    /// tests gives none.
    fn run_held(&self, suites: &[String], named: &[(String, String)], base: &str) -> Held {
        let _ = named;
        Held {
            suites: if suites.is_empty() {
                Ok(String::new())
            } else {
                self.run(suites, base)
            },
            passed: vec![],
            not_run: None,
        }
    }
}

/// What [`SuiteProbe::run_held`] answered.
pub struct Held {
    /// As [`SuiteProbe::run`].
    pub suites: Result<String, String>,
    /// The `named` tests seen to pass.
    pub passed: Vec<(String, String)>,
    /// Why there was no run, or one that says nothing: `suites` is then an `Err` that is no red.
    pub not_run: Option<String>,
}

impl Held {
    fn not_run(why: String) -> Held {
        Held {
            suites: Err(why.clone()),
            passed: vec![],
            not_run: Some(why),
        }
    }
}

/// Is `(suite, test)` one script of an exit-script suite, which a run of the suite may leave out?
fn one_script(def: &mason_definition::Definition, (suite, test): &(String, String)) -> bool {
    def.testing
        .suite(suite)
        .is_some_and(crate::suites::is_exit_runner)
        && crate::suites::is_script_id(crate::suites::exit_id(test))
}

/// A probe that never proves anything: CI-only lifting.
struct NoProbe;

impl SuiteProbe for NoProbe {
    fn run(&self, _: &[String], _: &str) -> Result<String, String> {
        Err("no probe".into())
    }

    fn run_held(&self, _: &[String], _: &[(String, String)], _: &str) -> Held {
        Held::not_run("no probe".into())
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

/// Does commit `of` contain commit `c`? `Err` when git could not say.
fn contains(repo: &std::path::Path, of: &str, c: &str) -> Result<bool, String> {
    match mason_landing::git::run(repo, &["merge-base", "--is-ancestor", c, of]) {
        Ok(_) => Ok(true),
        Err(e) if e.code == Some(1) => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

/// The commit to retest for a hold or freeze that began on `red`, when `asked` is asked for:
/// `asked` if it contains `red`, else the base branch's tip as last fetched if that does.
/// A `red` that is not in the repository, or that the branch went on without (its history was
/// rewritten), is on no later base: the tip answers for it. `Err`: no commit to retest yet.
fn retest_base(p: &crate::config::ProjectCfg, red: &str, asked: &str) -> Result<String, String> {
    use mason_landing::git;
    let repo = &p.path;
    let known = match git::rev_parse(repo, red) {
        Ok(_) => true,
        // No exit code: git was cut off, which says nothing of the commit.
        Err(e) if e.code.is_none() => return Err(e.to_string()),
        Err(_) => false,
    };
    if known && contains(repo, asked, red)? {
        return Ok(asked.to_string());
    }
    let tip = git::rev_parse(repo, &p.base_ref()).map_err(|e| e.to_string())?;
    let tip = tip.trim();
    // A tip that `red` itself contains may only be waiting for a fetch.
    if known && !contains(repo, tip, red)? && contains(repo, red, tip)? {
        return Err(format!("it does not contain {red}, which was red"));
    }
    Ok(tip.to_string())
}

/// May `base` itself prove the end of a hold or freeze that began on `red`? A refusal is logged.
fn may_prove(d: &Daemon, pid: ProjectId, red: &str, base: &str) -> bool {
    let Some(p) = d.project(pid) else {
        return false;
    };
    let why = match retest_base(p, red, base) {
        Ok(b) if b == base => return true,
        Ok(tip) => instead(red, &tip),
        Err(why) => why,
    };
    log_refused(d, pid, base, &why);
    false
}

/// Why the base asked for is not retested, and where the base branch is.
fn instead(red: &str, tip: &str) -> String {
    format!("it does not contain {red}, which was red; the base branch is fetched at {tip}")
}

/// The last refusal logged for each project of a daemon: the watch asks every few seconds.
static REFUSED: std::sync::Mutex<Vec<(std::path::PathBuf, ProjectId, String)>> =
    std::sync::Mutex::new(Vec::new());

/// [`log_not_run`] for a base that is not retested, once until another is refused.
fn log_refused(d: &Daemon, pid: ProjectId, base: &str, why: &str) {
    let mut all = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    let now = (d.cfg.data_dir.clone(), pid, format!("{base}: {why}"));
    if all.contains(&now) {
        return;
    }
    all.retain(|e| e.0 != now.0 || e.1 != pid);
    all.push(now);
    drop(all);
    log_not_run(d, pid, base, why);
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
    if !may_prove(d, pid, &froze_on, base) {
        return None;
    }
    let mut proof = Vec::new();
    // The globs a green job was seen for.
    let mut ran_in_ci: Vec<String> = vec![];
    if !globs.is_empty() {
        let says = ci_says(src, &p.base, base, &globs)?;
        proof = says.proof;
        ran_in_ci = globs
            .iter()
            .filter(|g| !says.skipped.contains(g))
            .cloned()
            .collect();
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
    let found = Found {
        reason,
        held,
        froze_on,
        suites,
        proof,
        ran_in_ci,
    };
    judge(d, pid, base, probe, found)
}

/// What [`lift_base_red_with`] and [`lift_without_fix`] know before anything is run.
struct Found {
    reason: String,
    held: bool,
    froze_on: String,
    /// The suites to run on the base.
    suites: Vec<String>,
    proof: Vec<String>,
    /// The CI globs a green job was seen for.
    ran_in_ci: Vec<String>,
}

/// Run what is left to run, and lift when the suites are green and every red name the hold keeps
/// is proved. A hold with some names proved keeps the others.
fn judge(
    d: &Arc<Daemon>,
    pid: ProjectId,
    base: &str,
    probe: &dyn SuiteProbe,
    found: Found,
) -> Option<String> {
    let Found {
        reason,
        held,
        froze_on,
        mut suites,
        mut proof,
        ran_in_ci,
    } = found;
    let hold = if held {
        Some(d.landing.post_land_hold(pid)?)
    } else {
        None
    };
    let red = hold.as_ref().map_or_else(Vec::new, |h| h.red.clone());
    if red.is_empty() {
        if !suites.is_empty() {
            let got = probe.run_held(&suites, &[], base);
            if let Some(why) = &got.not_run {
                log_not_run(d, pid, base, why);
                return None;
            }
            match got.suites {
                Ok(note) => proof.push(note),
                Err(_) => {
                    tracing::info!(
                        "base-red lift on {base}: admissions stay held, not proved green: {}",
                        suites.join(", ")
                    );
                    return None;
                }
            }
        }
        return lift(d, pid, &reason, held, &red, base, &froze_on, &proof);
    }
    let p = d.project(pid)?.clone();
    let def = d.current_def(pid);
    // Proved already: by CI, by a green on this tree, or nothing is left that could run it (the
    // suite or the script is not on the base).
    let open: Vec<(String, String)> = crate::landing::unproved_red(d, &p, &def, base, &red)
        .into_iter()
        .filter(|n| {
            let Some(s) = def.testing.suite(&n.0) else {
                tracing::info!(project = %p.id, "base-red lift: suite {} is gone", n.0);
                return false;
            };
            if !s.ci_jobs.is_empty() && s.ci_jobs.iter().all(|g| ran_in_ci.contains(g)) {
                return false;
            }
            let id = crate::suites::exit_id(&n.1);
            if one_script(&def, n) && crate::suites::script_absent_at(&p.path, base, id) {
                tracing::info!(project = %p.id, "base-red lift: {id} is not on {base}");
                return false;
            }
            true
        })
        .collect();
    for n in &open {
        if !one_script(&def, n) && !suites.contains(&n.0) {
            suites.push(n.0.clone());
        }
    }
    let got = if suites.is_empty() && open.is_empty() {
        Held {
            suites: Ok(String::new()),
            passed: vec![],
            not_run: None,
        }
    } else {
        probe.run_held(&suites, &open, base)
    };
    let left: Vec<(String, String)> = open
        .into_iter()
        .filter(|n| {
            // A green run of the whole suite ran every test it has; a script has to be seen.
            let whole = got.suites.is_ok() && !one_script(&def, n) && suites.contains(&n.0);
            !whole && !got.passed.contains(n)
        })
        .collect();
    if let Some(why) = &got.not_run {
        log_not_run(d, pid, base, why);
    }
    if left.is_empty() {
        let note = got.suites.ok()?;
        if !note.is_empty() {
            proof.push(note);
        }
        let ran: Vec<&str> = got.passed.iter().map(|n| n.1.as_str()).collect();
        if !ran.is_empty() {
            proof.push(format!("{} passed", ran.join(", ")));
        }
        return lift(d, pid, &reason, held, &red, base, &froze_on, &proof);
    }
    let names: Vec<&str> = left
        .iter()
        .map(|(s, t)| if t.is_empty() { s } else { t }.as_str())
        .collect();
    if got.not_run.is_none() {
        tracing::info!(
            project = %p.id,
            "base-red lift on {base}: admissions stay held, not proved green: {}",
            names.join(", ")
        );
    }
    if let Some(hold) = hold.filter(|h| left.len() < h.red.len() && h.reason == reason) {
        crate::landing::narrow_hold(d, pid, &p.id, &hold, left);
    }
    None
}

/// A retest that was refused or could not run says nothing of the base.
fn log_not_run(d: &Daemon, pid: ProjectId, base: &str, why: &str) {
    let project = d.project(pid).map_or("", |p| p.id.as_str());
    tracing::info!(
        project,
        "base-red lift on {base}: not run, admissions stay held: {why}"
    );
}

/// The hold's or freeze's fix task will not land anything: run every frozen suite once on
/// `base`, whatever CI says and even where the base branch has not moved, and lift when they are
/// green. False: `base` was refused, so the fix task has not been answered.
fn lift_without_fix(d: &Arc<Daemon>, pid: ProjectId, base: &str, probe: &dyn SuiteProbe) -> bool {
    let Some((reason, _, held)) = frozen_or_held(d, pid) else {
        return true;
    };
    let Some((froze_on, globs, mut suites)) = parse_trailer_suites(&reason) else {
        return true;
    };
    for s in suites_of(d, pid, &globs.iter().collect::<Vec<_>>()) {
        if !suites.contains(&s) {
            suites.push(s);
        }
    }
    if suites.is_empty() || base.is_empty() {
        return true;
    }
    if !may_prove(d, pid, &froze_on, base) {
        return false;
    }
    let found = Found {
        reason,
        held,
        froze_on,
        suites,
        proof: vec![],
        ran_in_ci: vec![],
    };
    judge(d, pid, base, probe, found);
    true
}

/// Lift the freeze or hold that `reason` names. A newer red (another reason, or a hold whose
/// names are no longer `red`) stays.
#[allow(clippy::too_many_arguments)]
fn lift(
    d: &Arc<Daemon>,
    pid: ProjectId,
    reason: &str,
    held: bool,
    red: &[(String, String)],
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
        if d.landing.post_land_hold(pid).is_some_and(|h| h.red != red) {
            return None;
        }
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
    /// The reason of the hold or freeze when the run started.
    reason: String,
    /// Run even where this base commit was run already (the fix task is gone).
    again: bool,
}

impl SuiteProbe for WorktreeProbe {
    fn run(&self, suites: &[String], base: &str) -> Result<String, String> {
        self.run_held(suites, &[], base).suites
    }

    fn run_held(&self, suites: &[String], named: &[(String, String)], base: &str) -> Held {
        self.run_on(suites, named, base)
            .unwrap_or_else(Held::not_run)
    }
}

impl WorktreeProbe {
    fn run_on(
        &self,
        suites: &[String],
        named: &[(String, String)],
        base: &str,
    ) -> Result<Held, String> {
        let d = &self.d;
        let p = d.project(self.pid).ok_or("project gone")?.clone();
        let def = d.current_def(self.pid);
        // One run per base commit and hold: a renewed hold has a run of its own.
        let key = (base, self.reason.as_str());
        {
            let mut seen = probed();
            if !take_base(
                &mut seen,
                &d.cfg.data_dir,
                self.pid,
                key,
                self.again,
                now_ms(),
            ) {
                return Err("this base commit was run already for this hold".into());
            }
        }
        // A run that proved nothing either way is asked again: at the next ask, or after the
        // pause when the fix task is gone, whose one run must not be spent on it.
        let forget = || {
            if self.again {
                pause(d, self.pid, key);
            } else {
                probed().retain(|e| !e.is(d, self.pid) || !e.ran(key));
            }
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
        // A suite run for its red names is renamed, so that it really runs: a green the tree
        // has already stands for no name (as a batch's own run would, without them).
        // Under a name of this run's own, too: an earlier lift run's green of the tree would else
        // answer for it, and a name a renewed hold added would never be seen.
        let nonce = now_ms();
        let mut run_def = (*def).clone();
        let mut run: Vec<String> = vec![];
        // `(the name it runs under, the suite, the names that are asked of it)`.
        let mut asked: Vec<(String, String, Vec<String>)> = vec![];
        let mut gate: Vec<String> = vec![];
        for name in suites {
            let tests: Vec<String> = named
                .iter()
                .filter(|n| n.0 == *name && !one_script(&def, n))
                .map(|n| n.1.clone())
                .collect();
            match def.testing.suite(name) {
                Some(s) if !tests.is_empty() => {
                    let mut s = s.clone();
                    s.name = format!("{name}~lift{nonce}");
                    gate.push(s.name.clone());
                    run.push(s.name.clone());
                    asked.push((s.name.clone(), name.clone(), tests));
                    run_def.testing.suites.push(s);
                }
                _ => {
                    gate.push(name.clone());
                    run.push(name.clone());
                }
            }
        }
        let mut scripts: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
        for n in named.iter().filter(|n| one_script(&def, n)) {
            scripts.entry(&n.0).or_default().push(n.1.clone());
        }
        for (name, tests) in scripts {
            let Some(suite) = def.testing.suite(name) else {
                continue;
            };
            // Only the named scripts, under a name of its own: no green of the suite.
            let mut s = suite.clone();
            s.name = format!("{name}~ledger");
            s.command = crate::suites::rerun_command(suite, &tests, false);
            s.shards = 1;
            s.shard_command = None;
            s.min_tests = 1;
            s.narrowed = true;
            run.push(s.name.clone());
            asked.push((s.name.clone(), name.to_string(), tests));
            run_def.testing.suites.push(s);
        }
        // The named scripts' copy keeps its suffix, so its name is not this run's own: a green
        // another re-run of a few tests left under it, on this tree, would answer for them.
        if let Ok(tree) =
            mason_landing::git::run(&p.path, &["rev-parse", &format!("{base}^{{tree}}")])
        {
            for (ran_as, _, _) in asked.iter().filter(|a| a.0.ends_with("~ledger")) {
                let _ = d.store.forget_suite_green(0, tree.trim(), ran_as);
            }
        }
        let log_dir = d
            .cfg
            .task_dir(0)
            .parent()
            .map_or_else(
                || std::path::PathBuf::from("."),
                std::path::Path::to_path_buf,
            )
            .join("batches");
        // An id of its own: under one used before, a run takes the earlier one's answer instead
        // of running (the recovery of a run a restart cut off), so nothing would be run again.
        let id = format!("redbase-lift-p{}-{nonce}", self.pid.0);
        let r = match crate::jobs::setup_own_checkout(&def, &wt) {
            Ok(()) => {
                let members = crate::suites::Members::default();
                let cover = crate::suites::BatchCover {
                    builds: crate::suites::build_first(
                        d, &p, &run_def, &run, &wt, base, &log_dir, &id, &members, None, false,
                        None,
                    ),
                    ..Default::default()
                };
                Some(crate::suites::run_over(
                    d, &p, &run_def, &run, &wt, base, &log_dir, &id, None, false, &members, false,
                    &cover, None,
                ))
            }
            Err(e) => {
                tracing::warn!("base-red lift: checkout not set up: {e}");
                None
            }
        };
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            mason_landing::git::remove_worktree(&p.path, &wt);
        }
        let Some(r) = r else {
            forget();
            return Err("checkout not set up".into());
        };
        // Stopped, cut off or out of time: it says nothing of a name, run or not.
        let cut = |n: &str| {
            r.network.is_some() || r.unfinished.contains_key(n) || r.timed_out.contains(n)
        };
        let answered = |n: &str| {
            !cut(n) && (r.passed.contains_key(n) || r.failing.get(n).is_some_and(|f| !f.is_empty()))
        };
        let mut passed = vec![];
        for (ran_as, suite, tests) in &asked {
            if !answered(ran_as) {
                continue;
            }
            let seen = r.test_report.passes.get(ran_as);
            let red = r.failing.get(ran_as);
            for t in tests {
                let same = |n: &String| n == t || crate::suites::exit_id(n) == t;
                if seen.is_some_and(|s| s.iter().any(same))
                    && !red.is_some_and(|f| f.iter().any(same))
                {
                    passed.push((suite.clone(), t.clone()));
                }
            }
        }
        if r.network.is_some() {
            forget();
        } else if !named.is_empty() && !run.iter().all(|n| answered(n)) {
            pause(d, self.pid, key);
        }
        // `passed` holds the suites proven green: one excused as known red (by the very red
        // that holds) proves nothing.
        let green = r.network.is_none() && gate.iter().all(|s| r.passed.contains_key(s));
        Ok(Held {
            suites: if !green {
                Err(r.notes.join("\n"))
            } else if gate.is_empty() {
                Ok(String::new())
            } else {
                Ok(format!("{} green in the lift run on it", suites.join(", ")))
            },
            passed,
            not_run: r.network.as_ref().map(|_| "network trouble".to_string()),
        })
    }
}

/// How long after a run that answered nothing the same base commit is run again.
const RETRY_MS: u64 = 60 * 60 * 1000;

/// A base commit whose red suites were run, or are being run, for one hold or freeze.
struct Probed {
    /// The daemon, by its data directory: several run in one process in tests.
    daemon: std::path::PathBuf,
    pid: ProjectId,
    base: String,
    /// The reason of the hold or freeze the run was for.
    reason: String,
    /// The run answered nothing for a name: when to run it again.
    retry_at: Option<u64>,
}

impl Probed {
    fn is(&self, d: &Daemon, pid: ProjectId) -> bool {
        self.pid == pid && self.daemon == d.cfg.data_dir
    }

    fn ran(&self, (base, reason): (&str, &str)) -> bool {
        self.base == base && self.reason == reason
    }
}

/// May a base commit that has a [`Probed`] entry be run again now? `again` (the fix task is
/// gone) does not wait for a run that answered, only for the pause after one that did not.
fn may_run(retry_at: Option<u64>, again: bool, now: u64) -> bool {
    retry_at.map_or(again, |at| now >= at)
}

/// How many runs of a project are remembered: a caller with an older tip than the last
/// one run must not start it over.
const REMEMBERED: usize = 16;

/// Mark the `(base, reason)` of `key` as being run, last in `seen`. False: it was run already and
/// may not be again.
fn take_base(
    seen: &mut Vec<Probed>,
    daemon: &std::path::Path,
    pid: ProjectId,
    key: (&str, &str),
    again: bool,
    now: u64,
) -> bool {
    let mine = |e: &Probed| e.pid == pid && e.daemon == daemon;
    if let Some(i) = seen.iter().position(|e| mine(e) && e.ran(key)) {
        if !may_run(seen[i].retry_at, again, now) {
            return false;
        }
        seen.remove(i);
    }
    if seen.iter().filter(|e| mine(e)).count() >= REMEMBERED {
        if let Some(i) = seen.iter().position(mine) {
            seen.remove(i);
        }
    }
    seen.push(Probed {
        daemon: daemon.to_path_buf(),
        pid,
        base: key.0.to_string(),
        reason: key.1.to_string(),
        retry_at: None,
    });
    true
}

/// The base commits and reasons each project's red suites were run for (or are being run for), oldest first.
static PROBED: std::sync::Mutex<Vec<Probed>> = std::sync::Mutex::new(Vec::new());

fn probed() -> std::sync::MutexGuard<'static, Vec<Probed>> {
    PROBED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Leave the `(base, reason)` of `key` alone until the pause is over.
fn pause(d: &Daemon, pid: ProjectId, key: (&str, &str)) {
    for e in probed().iter_mut() {
        if e.is(d, pid) && e.ran(key) {
            e.retry_at = Some(now_ms().saturating_add(RETRY_MS));
        }
    }
}

/// The fix tasks whose end was answered with a run: one run per task.
static FIX_GONE: std::sync::Mutex<Vec<(std::path::PathBuf, ProjectId, u64)>> =
    std::sync::Mutex::new(Vec::new());

fn fix_answered() -> std::sync::MutexGuard<'static, Vec<(std::path::PathBuf, ProjectId, u64)>> {
    FIX_GONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Did the last run for this hold answer nothing, with the pause before the next not over?
fn pausing(d: &Daemon, pid: ProjectId, reason: &str) -> bool {
    probed()
        .iter()
        .rev()
        .find(|e| e.is(d, pid) && e.reason == reason)
        .is_some_and(|e| e.retry_at.is_some_and(|at| now_ms() < at))
}

/// Is the fix task over with nothing landed: canceled, or closed as already done?
fn fix_gone(d: &Daemon, fix: u64) -> bool {
    d.world().ok().is_some_and(|w| {
        w.tasks.get(&TaskId(fix)).is_some_and(|t| {
            t.state == State::Canceled || t.landed == Some(LandedOutcome::ClosedNoChange)
        })
    })
}

/// The fix task of the hold or freeze, when it is gone, has had no run yet and one may start.
fn unanswered_fix(d: &Daemon, pid: ProjectId) -> Option<u64> {
    let (reason, fix, _) = frozen_or_held(d, pid)?;
    let fix = fix?;
    (fix_gone(d, fix)
        && !pausing(d, pid, &reason)
        && !fix_answered().contains(&(d.cfg.data_dir.clone(), pid, fix)))
    .then_some(fix)
}

/// A probe given in place of the run in a worktree.
pub type Given = Arc<dyn SuiteProbe + Send + Sync>;

/// One retest to run.
enum Ask {
    /// [`lift_base_red_with`] on this commit; `None`: the base branch's tip when it starts.
    Lift(Option<String>),
    /// The fix task is gone: [`lift_without_fix`] on the base branch's tip.
    FixGone,
}

/// What became of a request for a retest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// It runs now.
    Started,
    /// One is running: this is served after it, unless that one lifts.
    Queued,
    /// There is nothing to retest.
    Nothing,
}

/// A project of a daemon whose retest is running, and what was asked meanwhile.
struct Running {
    daemon: std::path::PathBuf,
    pid: ProjectId,
    lift: Option<Option<Given>>,
    fix_gone: Option<Option<Given>>,
}

static RUNNING: std::sync::Mutex<Vec<Running>> = std::sync::Mutex::new(Vec::new());

fn running() -> std::sync::MutexGuard<'static, Vec<Running>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The right to retest a project, given up when dropped.
struct Claim {
    daemon: std::path::PathBuf,
    pid: ProjectId,
    held: bool,
}

impl Claim {
    /// Claim the project, or, when a retest of it runs, leave the request for after it.
    fn take(d: &Daemon, pid: ProjectId, ask: &Ask, given: &Option<Given>) -> Option<Claim> {
        let daemon = d.cfg.data_dir.clone();
        let mut all = running();
        if let Some(r) = all.iter_mut().find(|r| r.pid == pid && r.daemon == daemon) {
            match ask {
                Ask::Lift(_) => r.lift = Some(given.clone()),
                Ask::FixGone => r.fix_gone = Some(given.clone()),
            }
            return None;
        }
        all.push(Running {
            daemon: daemon.clone(),
            pid,
            lift: None,
            fix_gone: None,
        });
        Some(Claim {
            daemon,
            pid,
            held: true,
        })
    }

    /// The next request left for this claim; with none, the claim is given up in the same
    /// breath, so that no request falls between. A gone fix task goes first: its run covers
    /// every suite. A lift asked for is then left for the turn after.
    fn next(&mut self) -> Option<(Ask, Option<Given>)> {
        let mut all = running();
        let i = all
            .iter()
            .position(|r| r.pid == self.pid && r.daemon == self.daemon)?;
        if let Some(given) = all[i].fix_gone.take() {
            return Some((Ask::FixGone, given));
        }
        if let Some(given) = all[i].lift.take() {
            return Some((Ask::Lift(None), given));
        }
        all.remove(i);
        self.held = false;
        None
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if self.held {
            running().retain(|r| r.pid != self.pid || r.daemon != self.daemon);
        }
    }
}

/// Is a retest of the project running?
pub fn retesting(d: &Daemon, pid: ProjectId) -> bool {
    running()
        .iter()
        .any(|r| r.pid == pid && r.daemon == d.cfg.data_dir)
}

/// Run `first`, then whatever was asked while a run was going, until nothing is.
fn serve(d: &Arc<Daemon>, mut claim: Claim, first: (Ask, Option<Given>)) {
    let pid = claim.pid;
    let mut next = Some(first);
    while let Some((ask, given)) = next {
        run_one(d, pid, ask, given);
        next = claim.next();
    }
}

/// One retest. A panic in it is reported, and the commit is run again after the pause.
fn run_one(d: &Arc<Daemon>, pid: ProjectId, ask: Ask, given: Option<Given>) {
    let Some(p) = d.project(pid).cloned() else {
        return;
    };
    let (fix, base) = match ask {
        Ask::Lift(base) => (None, base),
        Ask::FixGone => match unanswered_fix(d, pid) {
            Some(fix) => (Some(fix), None),
            None => return,
        },
    };
    let base = match base {
        Some(base) => base,
        None => match mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()]) {
            Ok(tip) => tip.trim().to_string(),
            Err(e) => return log_not_run(d, pid, &p.base_ref(), &e.to_string()),
        },
    };
    // As the hold stands now: one renewed during the run has not been run for.
    let reason = frozen_or_held(d, pid).map_or_else(String::new, |h| h.0);
    let base = match parse_trailer_suites(&reason) {
        None => base,
        Some((red, _, _)) => match retest_base(&p, &red, &base) {
            Ok(b) => {
                if b != base {
                    log_refused(d, pid, &base, &instead(&red, &b));
                }
                b
            }
            Err(why) => return log_refused(d, pid, &base, &why),
        },
    };
    // Taken only now that the run starts.
    let answered = fix.map(|fix| (d.cfg.data_dir.clone(), pid, fix));
    if let Some(a) = &answered {
        fix_answered().push(a.clone());
    }
    let release = || {
        if let Some(a) = &answered {
            fix_answered().retain(|e| e != a);
        }
    };
    let probe: Given = given.unwrap_or_else(|| {
        Arc::new(WorktreeProbe {
            d: d.clone(),
            pid,
            reason: reason.clone(),
            again: fix.is_some(),
        })
    });
    let mut panicked = false;
    let mut refused = false;
    crate::bg::guarded(
        d,
        "base-red lift",
        || panicked = true,
        || {
            if fix.is_some() {
                refused = !lift_without_fix(d, pid, &base, probe.as_ref());
            } else {
                match crate::ci_watch::source(&p, "ci_jobs") {
                    Ok((gh, _)) => lift_base_red_with(d, pid, &gh, &base, probe.as_ref()),
                    Err(_) => lift_base_red_with(d, pid, &NoCi, &base, probe.as_ref()),
                };
            }
        },
    );
    if panicked {
        pause(d, pid, (&base, &reason));
    }
    // A run that answered nothing is not this fix task's one run: ask again after it.
    if panicked || refused || pausing(d, pid, &reason) {
        release();
    }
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
                spawn_fix_gone(&d, *pid, None);
            }
        }
    });
}

/// Run the check for a fix task that is gone, once, off the caller's thread. `Nothing` when
/// there is no such task to answer.
pub fn spawn_fix_gone(d: &Arc<Daemon>, pid: ProjectId, given: Option<Given>) -> Asked {
    if unanswered_fix(d, pid).is_none() {
        return Asked::Nothing;
    }
    let Some(claim) = Claim::take(d, pid, &Ask::FixGone, &given) else {
        return Asked::Queued;
    };
    let d = d.clone();
    std::thread::spawn(move || serve(&d, claim, (Ask::FixGone, given)));
    Asked::Started
}

/// Off the caller's thread, [`lift_base_red_with`] with CI and a run of the suites it needs.
pub fn spawn_lift(d: &Arc<Daemon>, pid: ProjectId, base: &str) {
    spawn_lift_probed(d, pid, base, None);
}

/// [`spawn_lift`], with `given` in place of the run in a worktree.
pub fn spawn_lift_probed(
    d: &Arc<Daemon>,
    pid: ProjectId,
    base: &str,
    given: Option<Given>,
) -> Asked {
    if d.project(pid).is_none() || frozen_or_held(d, pid).is_none() {
        return Asked::Nothing;
    }
    let ask = Ask::Lift(Some(base.to_string()));
    let Some(claim) = Claim::take(d, pid, &ask, &given) else {
        return Asked::Queued;
    };
    let d = d.clone();
    std::thread::spawn(move || serve(&d, claim, (ask, given)));
    Asked::Started
}

/// The quick look, often: a freeze or hold whose fix task is gone is checked at once, and one
/// whose red suites all have no CI job runs them when the base moved past its commit.
pub fn spawn_suite_lift(d: &Arc<Daemon>, pid: ProjectId, base: &str) {
    if spawn_fix_gone(d, pid, None) != Asked::Nothing {
        return;
    }
    let Some((reason, _, _)) = frozen_or_held(d, pid) else {
        return;
    };
    let Some((froze_on, globs, suites)) = parse_trailer_suites(&reason) else {
        return;
    };
    if !globs.is_empty() || suites.is_empty() || base == froze_on {
        return;
    }
    let Some(p) = d.project(pid) else {
        return;
    };
    let base = match retest_base(p, &froze_on, base) {
        // The branch has not moved past the red commit.
        Ok(b) if b == froze_on => return log_refused(d, pid, base, &instead(&froze_on, &b)),
        Ok(b) => b,
        Err(why) => return log_refused(d, pid, base, &why),
    };
    let base = base.as_str();
    let ran = probed()
        .iter()
        .any(|e| e.is(d, pid) && e.ran((base, &reason)) && !may_run(e.retry_at, false, now_ms()));
    if !ran {
        spawn_lift(d, pid, base);
    }
}

#[cfg(test)]
mod tests {
    use super::{may_run, take_base, ProjectId, REMEMBERED};
    use std::path::Path;

    #[test]
    fn a_base_is_run_once_for_each_hold_and_not_again_after_a_newer_one() {
        let mut seen = vec![];
        let (d, p) = (Path::new("/d"), ProjectId(1));
        let mut take =
            |d, base: &str, reason, again| take_base(&mut seen, d, p, (base, reason), again, 10);
        assert!(take(d, "a", "hold", false));
        assert!(take(d, "b", "hold", false));
        assert!(!take(d, "a", "hold", false));
        // A renewed hold has its own run of a commit.
        assert!(take(d, "a", "renewed", false));
        assert!(!take(d, "a", "renewed", false));
        // Another daemon's runs are its own, and a gone fix task runs a commit again.
        assert!(take(Path::new("/e"), "a", "hold", false));
        assert!(take(d, "a", "hold", true));
        // Only so many are remembered, the oldest going first.
        for n in 0..REMEMBERED {
            assert!(take(d, &n.to_string(), "hold", false));
        }
        assert!(take(d, "b", "hold", false));
        assert_eq!(seen.len(), REMEMBERED + 1);
    }

    #[test]
    fn a_run_that_answered_nothing_is_tried_again_after_its_pause() {
        // Answered: only a gone fix task runs the commit again.
        assert!(!may_run(None, false, 10));
        assert!(may_run(None, true, 10));
        // Unanswered: nothing runs it before the pause is over.
        assert!(!may_run(Some(11), false, 10));
        assert!(!may_run(Some(11), true, 10));
        assert!(may_run(Some(10), false, 10));
    }
}
