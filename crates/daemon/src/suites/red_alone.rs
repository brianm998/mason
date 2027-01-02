// SPDX-License-Identifier: GPL-3.0-or-later

//! A test that fails only because the machine was busy is not a break of the base (#4448,
//! decision 4188). Before a filer turns a named red at a commit into a fix task, a known-red
//! entry or a hold, [`sift`] runs each test alone at that commit, up to [`TRIES`] times,
//! stopping at the first pass. A test that passes is recorded as a flaky row at the base (task
//! 0, with the commit): it files and holds nothing, counts toward the automatic quarantine once
//! per commit, and lifts a hold that was only waiting on it. A test that fails every time, and
//! anything that cannot be run alone, is judged as before.

use super::*;
use std::collections::BTreeSet;

/// How often a test is run alone before its red stands.
const TRIES: u32 = 3;

/// Set for an alone run: the test has the run to itself.
const ALONE_ENV: &str = "MASON_RUN_ALONE";

/// More reds than this in one run is a break, not a busy machine: none is run alone (the same
/// number a shard failure is told by, `massflake`).
const MOST: usize = crate::massflake::MASS_FLAKE;

/// A named red at a commit, before it is filed.
pub(crate) struct Red<'a> {
    pub project: ProjectId,
    pub commit: &'a str,
    /// The suite, or for a plain-command test step the step's name.
    pub suite: &'a str,
    pub tests: &'a [String],
    /// What the failing run printed.
    pub printed: &'a str,
    /// The caller's run holds a `test-suite` slot: the alone runs go in it.
    pub held: bool,
    /// For a plain-command test step: the command that runs one test alone, if there is one.
    /// `None` to use the suite's `rerun` template.
    #[allow(clippy::type_complexity)]
    pub command: Option<&'a dyn Fn(&str) -> Option<String>>,
    pub build: Option<&'a str>,
}

/// What the alone runs found.
#[derive(Debug, Default)]
pub(crate) struct Sifted {
    /// The tests that passed alone: nobody's red.
    pub passed: Vec<String>,
    /// What the run that saw the red says of it; empty when nothing was run or nothing changed.
    pub note: String,
}

impl Sifted {
    pub fn passed(&self, test: &str) -> bool {
        self.passed.iter().any(|t| t == test)
    }

    /// Those of `tests` whose red stands.
    pub fn standing(&self, tests: &[String]) -> Vec<String> {
        tests.iter().filter(|t| !self.passed(t)).cloned().collect()
    }
}

/// One alone run for each (commit, suite) at a time, so that one break is run once.
static ONE: crate::basecheck::BaseRuns = crate::basecheck::BaseRuns::new();

/// `(data dir, commit, suite, test)` that failed alone every time, in this process.
static STOOD: Mutex<BTreeSet<(PathBuf, String, String, String)>> = Mutex::new(BTreeSet::new());

enum Answer {
    Passed,
    Failed,
    /// Why it could not be told.
    CouldNot(String),
}

/// Run the named reds of `red` alone and keep those that pass out of the filing.
pub(crate) fn sift(d: &Arc<Daemon>, red: &Red) -> Sifted {
    let mut out = Sifted::default();
    let Some(p) = d.project(red.project).cloned() else {
        return out;
    };
    let suite_name = crate::baselift::base_suite(red.suite).to_string();
    let def = d.current_def(red.project);
    let suite = def.testing.suite(&suite_name).cloned();
    if red.command.is_none()
        && suite
            .as_ref()
            .is_none_or(|s| s.rerun.is_none() || is_exit_runner(s))
    {
        return out;
    }
    if is_lint(d, red.project, &suite_name) || crate::net::tool_failure(red.printed).is_some() {
        return out;
    }
    let mut wanted: Vec<String> = vec![];
    for t in red.tests {
        if !wanted.contains(t) && can_run_one(t) && !already_known(d, &p.id, &suite_name, t) {
            wanted.push(t.clone());
        }
    }
    if wanted.is_empty() || wanted.len() > MOST {
        return out;
    }
    let lock = ONE.lock_for(&crate::basecheck::run_key(&p.id, red.commit, &suite_name));
    let _one = lock.take_with(0, "alone run", now_ms, |_| true, || {});
    let me = d.cfg.data_dir.clone();
    let key = |t: &str| {
        (
            me.clone(),
            red.commit.to_string(),
            suite_name.clone(),
            t.to_string(),
        )
    };
    let passed_before = d.store.base_flaky_since(0).unwrap_or_default();
    let mut to_run = vec![];
    for t in wanted {
        if passed_before
            .iter()
            .any(|r| r.0 == suite_name && r.1 == t && r.2 == red.commit)
        {
            out.passed.push(t);
        } else if !STOOD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&key(&t))
        {
            to_run.push(t);
        }
    }
    let mut could_not = vec![];
    let mut fresh = vec![];
    if !to_run.is_empty() {
        match run_each(d, &p, &def, suite.as_ref(), red, &to_run) {
            Ok(answers) => {
                for (test, answer) in to_run.into_iter().zip(answers) {
                    match answer {
                        Answer::Passed => fresh.push(test),
                        Answer::Failed => {
                            crate::runs_alone::note_failed_alone(
                                &d.store,
                                &p.id,
                                &suite_name,
                                &test,
                                now_ms(),
                            );
                            STOOD
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(key(&test));
                        }
                        Answer::CouldNot(why) => could_not.push(format!("{test} ({why})")),
                    }
                }
            }
            Err(why) => could_not.extend(to_run.iter().map(|t| format!("{t} ({why})"))),
        }
    }
    let now = now_ms();
    for test in &fresh {
        if let Err(e) =
            d.store
                .record_base_flaky(&suite_name, test, red.commit, &p.id, red.printed, now)
        {
            tracing::warn!(%test, "flake at the base not recorded: {e}");
        }
    }
    out.passed.extend(fresh.clone());
    if !fresh.is_empty() {
        // It just passed: the guard against a log line taken for a test name is met.
        let _ = d.store.note_passing(&suite_name, &fresh, now);
        crate::autoquarantine::consider(d, red.project, &suite_name, &fresh);
    }
    if !out.passed.is_empty() {
        lift(d, red.project, &p.id, &suite_name, &out.passed);
    }
    let mut notes = vec![];
    if !out.passed.is_empty() {
        notes.push(format!(
            "{} test(s) failed under load and passed alone: {}",
            out.passed.len(),
            out.passed.join(", ")
        ));
    }
    if !could_not.is_empty() {
        notes.push(format!(
            "could not run alone, so the red stands: {}",
            could_not.join(", ")
        ));
    }
    out.note = notes.join("; ");
    if !out.note.is_empty() {
        tracing::info!(project = %p.id, suite = %suite_name, commit = %red.commit, "{}", out.note);
    }
    out
}

/// [`sift`] on the named reds of a post-land or outside-push run at `commit`, before anything is
/// held or filed for it: the tests that pass alone leave `r`, a suite with none left is no
/// longer red, and `r` with no red suite left is green. Returns what to say of it.
pub(crate) fn sift_run(
    d: &Arc<Daemon>,
    project: ProjectId,
    commit: &str,
    r: &mut OverRun,
) -> String {
    let mut notes = vec![];
    for suite in crate::outside_push::real_red(r) {
        let Some(tests) = r.failing.get(&suite).cloned() else {
            continue;
        };
        if r.timed_out.contains(&suite) {
            continue;
        }
        let printed: Vec<&str> = r.notes.iter().map(String::as_str).collect();
        let alone = sift(
            d,
            &Red {
                project,
                commit,
                suite: &suite,
                tests: &tests,
                printed: &printed.join("\n"),
                held: false,
                command: None,
                build: None,
            },
        );
        if !alone.note.is_empty() {
            notes.push(format!("{suite}: {}", alone.note));
        }
        let left = alone.standing(&tests);
        if left.is_empty() && !tests.is_empty() {
            r.failing.remove(&suite);
            r.failed.remove(&suite);
        } else {
            r.failing.insert(suite, left);
        }
    }
    r.green = r.green || (r.failed.is_empty() && r.network.is_none());
    notes.join("; ")
}

/// What the alone runs of a CI run's failed jobs found.
#[derive(Debug, Default)]
pub(crate) struct SiftedLogs {
    /// The tests that passed alone.
    pub passed: BTreeSet<String>,
    /// The jobs that named nothing but tests that passed alone: not red.
    pub cleared: BTreeSet<String>,
    pub note: String,
}

/// [`sift`] on the tests the logs of failed jobs at `commit` name. A job group that names no
/// test, and an exit script, stand as they are.
pub(crate) fn sift_logs(
    d: &Arc<Daemon>,
    project: ProjectId,
    commit: &str,
    logs: &[mason_core::full_causes::JobLog],
) -> SiftedLogs {
    let units = mason_core::full_causes::units(logs);
    let mut by_suite: std::collections::BTreeMap<String, (Vec<String>, String)> =
        Default::default();
    for u in units.iter().filter(|u| u.group.is_none()) {
        for name in u.names.iter().filter(|n| !u.scripts.contains(*n)) {
            let Some(suite) = crate::full_causes::suite_of(d, project, false, &u.jobs) else {
                continue;
            };
            let entry = by_suite.entry(suite).or_default();
            entry.0.push(name.clone());
            entry.1.push_str(&u.log);
        }
    }
    let mut out = SiftedLogs::default();
    let mut notes = vec![];
    for (suite, (tests, printed)) in by_suite {
        let alone = sift(
            d,
            &Red {
                project,
                commit,
                suite: &suite,
                tests: &tests,
                printed: &printed,
                held: false,
                command: None,
                build: None,
            },
        );
        out.passed.extend(alone.passed);
        if !alone.note.is_empty() {
            notes.push(alone.note);
        }
    }
    let cleared = |u: &mason_core::full_causes::Unit| {
        u.group.is_none() && !u.names.is_empty() && u.names.iter().all(|n| out.passed.contains(n))
    };
    let jobs: BTreeSet<&String> = units.iter().flat_map(|u| &u.jobs).collect();
    out.cleared = jobs
        .into_iter()
        .filter(|j| units.iter().filter(|u| u.jobs.contains(*j)).all(cleared))
        .cloned()
        .collect();
    out.note = notes.join("; ");
    out
}

/// A name one run can be asked for: a test, not a build, a script or a script over its limit.
fn can_run_one(test: &str) -> bool {
    gates::is_test_name(test)
        && test != "build"
        && !crate::baselift::is_pseudo(test)
        && !is_synthetic_case(test)
        && !is_script_id(exit_id(test))
        && crate::basecheck::over_limit(test).is_none()
}

fn is_lint(d: &Daemon, project: ProjectId, suite: &str) -> bool {
    suite == "lint"
        || crate::landing::load_config(d, project)
            .ok()
            .is_some_and(|c| {
                c.tier("lint")
                    .is_some_and(|t| t.suites.iter().any(|s| s == suite))
            })
}

/// Whether the known-red ledger already holds the test: that break was decided, and nothing
/// new is entered for it. An entry whose fix was cancelled is decided again (task 3430).
fn already_known(d: &Daemon, project: &str, suite: &str, test: &str) -> bool {
    let Ok(w) = d.world() else { return false };
    let now = now_ms();
    d.store.ledger().unwrap_or_default().iter().any(|r| {
        crate::baselift::base_suite(&r.suite) == suite
            && r.test == test
            && (r.project.is_empty() || r.project == project)
            && r.expires_at > now
            && r.fix_task.is_none_or(|n| {
                w.tasks
                    .get(&TaskId(n))
                    .is_none_or(|t| t.state != State::Canceled)
            })
    })
}

/// Lift what was only waiting on `passed`: their known-red entries, and their names in the
/// post-land hold (the hold itself when no name is left).
fn lift(d: &Arc<Daemon>, pid: ProjectId, project: &str, suite: &str, passed: &[String]) {
    let _ = d.store.ledger_lift(suite, passed);
    let Ok(holds) = d.store.postland_holds() else {
        return;
    };
    let Some((_, reason, fix)) = holds.into_iter().find(|h| h.0 == project) else {
        return;
    };
    let red = d.store.postland_hold_red(project).unwrap_or_default();
    let left: Vec<(String, String)> = red
        .iter()
        .filter(|(s, t)| !(s == suite && passed.contains(t)))
        .cloned()
        .collect();
    if left.len() == red.len() {
        return;
    }
    if left.is_empty() {
        d.landing().lift_post_land_hold_stored(d, pid);
        tracing::info!(%project, "post-land hold lifted: its red tests passed alone");
    } else if let Some(h) = d.landing().post_land_hold(pid) {
        crate::landing::narrow_hold(d, pid, project, &h, left);
    } else {
        // The hold keeps when it began (#4344): rewriting it must not restart its time limit.
        let since = d.store.stamp_postland_hold(project, now_ms()).unwrap_or(0);
        let _ = d
            .store
            .put_postland_hold_red(project, &reason, fix, &left, since);
    }
}

/// Take a slot (unless the caller holds one), check `red.commit` out and run each of `tests`.
/// `Err` says why none of them could be run.
fn run_each(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    def: &Definition,
    suite: Option<&Suite>,
    red: &Red,
    tests: &[String],
) -> Result<Vec<Answer>, String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let wait = d.cfg.red_alone_wait;
    let began = Instant::now();
    let _lease = if red.held {
        None
    } else {
        let at = now_ms();
        let rank = mason_scheduler::Rank::new(false, 0, 2, at, 0, false).landing();
        hold_for_debt(
            d,
            def,
            &p.id,
            TaskId(0),
            0,
            at,
            None,
            1,
            "a red test run alone",
            false,
            &|| !d.is_shutting_down() && began.elapsed() < wait,
            Some(rank),
        )
        .map_err(|_| format!("no test slot within {} min", wait.as_secs() / 60))?
    };
    let short = crate::basecheck::short(red.commit).to_string();
    let prefix = format!("alone-{}-{short}-{}-{n}", p.id, now_ms());
    let dir = d.cfg.data_dir.join("red-alone").join(&p.id);
    let wt = dir.join(format!("wt-{short}-{n}"));
    let lock = d.repo_lock(red.project);
    let remove = || {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let commit_here = format!("{}^{{commit}}", red.commit);
    if p.remote.is_some() && git::run(&p.path, &["rev-parse", "--verify", &commit_here]).is_err() {
        let _ = d.fetch_remote(red.project);
    }
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        git::run(
            &p.path,
            &[
                "worktree",
                "add",
                "--detach",
                &wt.to_string_lossy(),
                red.commit,
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    if let Err(e) = crate::jobs::setup_checkout(def, &wt) {
        remove();
        return Err(e);
    }
    let who = Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: p.id.clone(),
        log_dir: dir.clone(),
        id_prefix: prefix.clone(),
        sink: None,
        env: vec![(ALONE_ENV.to_string(), "1".to_string())],
        trust_base: false,
        fresh: true,
        candidate: false,
        credit: false,
        members: Members::default(),
        reuse: None,
        stop: None,
        own_files: vec![],
        rerun_on: Default::default(),
        cut: Default::default(),
        cover: Cover::default(),
        local_passes: false,
        flake_task: None,
    };
    let answers = tests
        .iter()
        .enumerate()
        .map(|(i, test)| {
            let mut answer = Answer::Failed;
            for attempt in 0..TRIES {
                let id = format!("{prefix}-{i}-{attempt}");
                answer = run_one(&who, def, suite, red, test, &wt, &id);
                if !matches!(answer, Answer::Failed) {
                    break;
                }
            }
            answer
        })
        .collect();
    remove();
    Ok(answers)
}

/// One run of `test` alone in `wt`, limited to `red_alone_limit`.
fn run_one(
    who: &Who,
    def: &Definition,
    suite: Option<&Suite>,
    red: &Red,
    test: &str,
    wt: &Path,
    id: &str,
) -> Answer {
    let limit = who.d.cfg.red_alone_limit;
    let with_build = |build: Option<&str>, cmd: String| match build {
        Some(b) => format!("({b}) && ({cmd})"),
        None => cmd,
    };
    if let Some(command) = red.command {
        let Some(cmd) = command(test) else {
            return Answer::CouldNot("the step has no filter that runs one test".into());
        };
        let cmd = with_build(red.build, cmd);
        let ran = run_hosted(
            &who.d,
            &who.project,
            id,
            &cmd,
            wt,
            limit,
            &who.log_dir,
            who.check(red.suite),
            None,
            None,
            who.thresholds(),
            who.env.clone(),
            None,
            &who.cover,
        );
        return match ran {
            Ok(r) if r.stop != Stop::No => Answer::CouldNot("the run was stopped".into()),
            Ok(r) => {
                let text = r.output.as_str();
                if ran_clean(&r)
                    && crate::rerun::ran_them(text, &[test.to_string()])
                    && !crate::rerun::failing_names(text).iter().any(|t| t == test)
                {
                    Answer::Passed
                } else {
                    Answer::Failed
                }
            }
            Err(e) => Answer::CouldNot(e),
        };
    }
    let Some(suite) = suite else {
        return Answer::CouldNot("no such suite".into());
    };
    let mut s = suite.clone();
    s.min_tests = 1;
    s.shards = 1;
    s.timeout = Some(suite.timeout.map_or(limit, |t| t.min(limit)));
    let tests = [test.to_string()];
    s.rerun = Some(with_build(
        suite.build.as_deref(),
        rerun_command(suite, &tests, true),
    ));
    let Ok(dev) = lease_dev(who, def, &s) else {
        return Answer::CouldNot("no free device".into());
    };
    let answer = if env_up(who, def, &s, wt, dev.as_ref()).is_err() {
        Answer::CouldNot("the suite's environment did not come up".into())
    } else {
        match run_tests_alone_in(who, &s, wt, &tests, id, false, dev.as_ref(), None) {
            Rerun::Ran(failed) if failed.is_empty() => Answer::Passed,
            Rerun::Ran(_) => Answer::Failed,
            Rerun::Infra(why) => Answer::CouldNot(why),
            Rerun::NoneSelected => Answer::CouldNot("no test of that name ran".into()),
            Rerun::Unclear | Rerun::Gone => Answer::CouldNot("the run gave no result".into()),
        }
    };
    env_down(who, def, &s, wt, dev.as_ref());
    answer
}
