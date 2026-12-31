// SPDX-License-Identifier: GPL-3.0-or-later

//! One run of named tests on the base branch's tip with no known-red entry before it, for the
//! failures of a red full run that owe no fix (see [`crate::full_settled`]). A pass is told to
//! the caller, since a run on this Mac leaves no `test_greens` row; a red enters the ledger and
//! gets its fix task the normal way, and only then.

use super::*;

/// How often a run that answered nothing for a name is tried, per process.
const TRIES: u32 = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    /// It ran, and whether the name passed.
    Answered(bool),
    /// Stopped, cut off or not run: how often so far, and when last.
    Unanswered(u32, u64),
}

struct Entry {
    /// One daemon's record, by its data directory: several run in one process in tests, and
    /// one dropped there may leave its address to the next.
    daemon: PathBuf,
    project: String,
    /// The full run asking.
    run: String,
    name: String,
    state: State,
}

static ASKED: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

fn asked() -> std::sync::MutexGuard<'static, Vec<Entry>> {
    ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

/// The names that have had their run, and those of them that passed it.
#[derive(Default)]
pub(crate) struct Had {
    pub answered: Vec<String>,
    pub passed: Vec<String>,
}

/// Ask for one run of each of `wanted`, `(suite, name)`, for the red full run `run`, all in one
/// thread with one run per suite; a project has one such thread at a time. Returns what has
/// had its run by now, which the caller records so that it is not asked again.
pub(crate) fn run_once(
    d: &Arc<Daemon>,
    pid: ProjectId,
    run: &str,
    wanted: &[(String, String)],
    now: u64,
) -> Had {
    let me = d.cfg.data_dir.clone();
    let Some(project) = d.project(pid).map(|p| p.id.clone()) else {
        return Had::default();
    };
    let mut had_run = Had::default();
    let mut start = vec![];
    {
        let mut l = asked();
        // An earlier run's are forgotten; one still running keeps its place in the shared checkout.
        l.retain(|e| {
            e.daemon != me || e.project != project || e.run == run || e.state == State::Running
        });
        let busy = l
            .iter()
            .any(|e| e.daemon == me && e.project == project && e.state == State::Running);
        for (suite, name) in wanted {
            let had = l
                .iter()
                .position(|e| e.daemon == me && e.project == project && e.name == *name);
            let tries = match had.map(|i| l[i].state) {
                Some(State::Answered(passed)) => {
                    had_run.answered.push(name.clone());
                    if passed {
                        had_run.passed.push(name.clone());
                    }
                    continue;
                }
                Some(State::Running) => continue,
                Some(State::Unanswered(n, at)) => {
                    if n >= TRIES || now < at.saturating_add(LEDGER_RETRY_MS) {
                        continue;
                    }
                    n
                }
                None => 0,
            };
            if busy || d.is_shutting_down() {
                continue;
            }
            if let Some(i) = had {
                l.remove(i);
            }
            l.push(Entry {
                daemon: me.clone(),
                project: project.clone(),
                run: run.to_string(),
                name: name.clone(),
                state: State::Running,
            });
            start.push((suite.clone(), name.clone(), tries));
        }
    }
    if start.is_empty() {
        return had_run;
    }
    let names: Vec<String> = start.iter().map(|s| s.1.clone()).collect();
    let (d2, of, at) = (d.clone(), project.clone(), me.clone());
    let what = format!("full-rerun-{project}");
    let spawned = std::thread::Builder::new()
        .name(what.clone())
        .spawn(move || {
            // A panic answers nothing, so its names are tried again instead of staying
            // `Running`, which would bar every later run of the project.
            crate::bg::guarded(
                &d2,
                &what,
                || settle(&at, &of, &start, now, &Default::default()),
                || {
                    let done = run_on_tip(&d2, pid, &start).unwrap_or_else(|e| {
                        tracing::warn!("rerun of a red full run's failures: {e}");
                        Default::default()
                    });
                    settle(&at, &of, &start, now, &done);
                },
            );
        });
    if spawned.is_err() {
        asked().retain(|e| e.daemon != me || e.project != project || !names.contains(&e.name));
    }
    had_run
}

/// Record what a run of `start` came to: a name in `done` is answered, any other of them still
/// `Running` for this daemon and project counts as one unanswered try.
fn settle(
    daemon: &std::path::Path,
    project: &str,
    start: &[(String, String, u32)],
    now: u64,
    done: &std::collections::BTreeMap<String, bool>,
) {
    let mut l = asked();
    for (_, name, tries) in start {
        let mine = |e: &&mut Entry| e.daemon == daemon && e.project == project && e.name == *name;
        for e in l.iter_mut().filter(mine) {
            if e.state == State::Running {
                e.state = match done.get(name) {
                    Some(passed) => State::Answered(*passed),
                    None => State::Unanswered(tries + 1, now),
                };
            }
        }
    }
}

/// Whether the test `mine` picks passed, by a run's results. `None` when they do not show that
/// it ran here: not named, or only as skipped, not run or credited from another run.
fn said(results: &Results, mine: impl Fn(&str) -> bool) -> Option<bool> {
    let mut passed = None;
    let ran = |c: &&mason_testing::Case| !c.credited && crate::exhausted::ran(&c.name);
    for c in results.cases.iter().filter(ran).filter(|c| mine(&c.name)) {
        match c.status {
            mason_testing::Status::Pass => passed = Some(true),
            mason_testing::Status::Fail(_) => return Some(false),
            mason_testing::Status::Skip => {}
        }
    }
    passed
}

/// Run each suite's names on the tip. Returns each name the run answered, and whether it passed.
fn run_on_tip(
    d: &Arc<Daemon>,
    pid: ProjectId,
    wanted: &[(String, String, u32)],
) -> Result<std::collections::BTreeMap<String, bool>, String> {
    let p = d.project(pid).ok_or("its project is gone")?.clone();
    let def = d.current_def(pid);
    let debt_units =
        crate::remote::remote_cfg(d, &p.id).map_or(DEFAULT_DEBT_UNITS, |r| r.debt_units);
    let debt_units = shared_units(u32::MAX, debt_units);
    let dir = d.cfg.data_dir.join("full-rerun").join(&p.id);
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    let mut suites: Vec<&str> = wanted.iter().map(|w| w.0.as_str()).collect();
    suites.sort_unstable();
    suites.dedup();
    let mut done = std::collections::BTreeMap::new();
    for name in suites {
        let Some(suite) = def.testing.suite(name) else {
            continue;
        };
        let tests: Vec<String> = wanted
            .iter()
            .filter(|w| w.0 == name)
            .map(|w| w.1.clone())
            .collect();
        // A separate name, as a ledger re-run has, so a run of a few tests is not taken for
        // the whole suite.
        let mut s = suite.clone();
        s.name = format!("{name}~ledger");
        s.min_tests = 1;
        s.shards = shared_units(s.shards, debt_units);
        // Owed work like a ledger re-run: the debts band, behind every task's steps.
        let lease = hold_for_debt(
            d,
            &def,
            &p.id,
            TaskId(0),
            0,
            now_ms(),
            Some(&s),
            debt_units,
            "rerun of a red full run's failures",
            false,
            &|| !d.is_shutting_down(),
            None,
        )?;
        let _running = crate::update_plan::ledger_rerun_started(d);
        if p.remote.is_some() {
            let _ = d.fetch_remote(pid);
        }
        let tip = git::run(&p.path, &["rev-parse", &p.base_ref()])
            .map_err(|e| e.to_string())?
            .trim()
            .to_string();
        {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
            git::run(
                &p.path,
                &["worktree", "add", "--detach", &wt.to_string_lossy(), &tip],
            )
            .map_err(|e| e.to_string())?;
        }
        let remove = || {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            git::remove_worktree(&p.path, &wt);
        };
        if let Err(e) = crate::jobs::setup_checkout(&def, &wt) {
            remove();
            return Err(e);
        }
        let floor_s = ledger_floor(std::env::var("MASON_LEDGER_MIN_WAIT_S").ok().as_deref());
        let (_yieldable, yield_flag) = Yieldable::new(&format!("full-rerun-{}", p.id), 0);
        let who = Who {
            d: d.clone(),
            task: None,
            step: String::new(),
            project: p.id.clone(),
            log_dir: dir.clone(),
            id_prefix: format!("full-rerun-{}", p.id),
            sink: None,
            env: ledger_env(floor_s),
            trust_base: false,
            fresh: false,
            candidate: false,
            credit: true,
            members: Members::default(),
            reuse: None,
            stop: Some(yield_flag),
            own_files: vec![],
            rerun_on: Default::default(),
            cut: Default::default(),
            cover: Cover {
                giver: lease.as_ref().map(|l| l.giver()),
                runners: lease.as_ref().and_then(|l| l.granted_runners()),
                ..Cover::default()
            },
            local_passes: false,
            flake_task: None,
        };
        let tree = Tree {
            tree: git::run(&wt, &["rev-parse", "HEAD^{tree}"])
                .map(|s| s.trim().to_string())
                .map_err(|e| e.to_string())?,
            base: tip.clone(),
        };
        s.command = rerun_command(suite, &tests, false);
        let r = run_suite(&who, &p.path, &lock, &def, &s, &wt, &tree, &mut |_| {});
        remove();
        let reds = reopened(&tests, &r);
        let same = |a: &str, b: &str| a == b || (is_exit_runner(suite) && exit_id(a) == exit_id(b));
        let log = match &r {
            SuiteRun::Done { notes, results, .. } => {
                for t in &tests {
                    let said = results.as_ref().and_then(|r| said(r, |n| same(n, t)));
                    done.extend(said.map(|passed| (t.clone(), passed)));
                }
                notes.join("; ")
            }
            // Of a red run only what it names red is answered: the rest may not have run, and
            // are run again without those.
            SuiteRun::Product { feedback, .. } => {
                done.extend(reds.iter().map(|t| (t.clone(), false)));
                feedback.clone()
            }
            SuiteRun::Gone | SuiteRun::Network { .. } => String::new(),
        };
        // The alone runs take their own slot, at a landing's rank (#4448).
        drop(lease);
        if reds.is_empty() {
            continue;
        }
        let tail = tail(&log, 30);
        let seen = crate::basecheck::Seen {
            project: pid,
            project_name: &p.id,
            task: 0,
            step: name,
            base: &tip,
            cmd: &suite.command,
            log_tail: &tail,
            run: None,
            follows: None,
        };
        let alone = red_alone::sift(
            d,
            &red_alone::Red {
                project: pid,
                commit: &tip,
                suite: name,
                tests: &reds,
                printed: &tail,
                held: false,
                command: None,
                build: None,
            },
        );
        for t in &alone.passed {
            done.insert(t.clone(), true);
        }
        crate::basecheck::record_red(d, name, &seen, &alone.standing(&reds));
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_test_the_run_executed_is_answered() {
        use mason_testing::Case;
        let results = Results::new(vec![
            Case::pass("passed"),
            Case::fail("failed", "x"),
            Case::skip("skipped"),
            Case::pass("credited").credited(),
            Case::fail("s2 (not run: out of time)", "x"),
            Case::pass("s3"),
            Case::fail("s3", "x"),
        ]);
        let of = |name: &str| said(&results, |n| exit_id(n) == name);
        assert_eq!(of("passed"), Some(true));
        assert_eq!(of("failed"), Some(false));
        assert_eq!(of("s3"), Some(false));
        for name in ["skipped", "credited", "s2", "absent"] {
            assert_eq!(of(name), None, "{name}");
        }
    }

    #[test]
    fn a_settled_run_leaves_no_name_running() {
        // `ASKED` is the process's: a directory no other test uses.
        let me = PathBuf::from("/once-settle-test");
        let start = [
            ("s".to_string(), "a".to_string(), 0),
            ("s".to_string(), "b".to_string(), 1),
        ];
        let running = || {
            let mut l = asked();
            l.retain(|e| e.daemon != me);
            l.extend(start.iter().map(|w| Entry {
                daemon: me.clone(),
                project: "p".into(),
                run: "r".into(),
                name: w.1.clone(),
                state: State::Running,
            }));
        };
        let states = || {
            let l = asked();
            let mine = l.iter().filter(|e| e.daemon == me);
            mine.map(|e| e.state).collect::<Vec<_>>()
        };

        // As after a panic: nothing answered, so each counts a try.
        running();
        settle(&me, "p", &start, 7, &Default::default());
        assert!(states() == [State::Unanswered(1, 7), State::Unanswered(2, 7)]);

        running();
        settle(&me, "p", &start, 7, &[("a".to_string(), true)].into());
        assert!(states() == [State::Answered(true), State::Unanswered(2, 7)]);
        asked().retain(|e| e.daemon != me);
    }
}
