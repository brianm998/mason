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

/// Ends the `Running` entries of one thread's names however the run ends: a name with no result,
/// as after a panic, is unanswered. One left `Running` would keep the project from ever having
/// another such run.
struct Settle {
    daemon: PathBuf,
    project: String,
    /// `(suite, name, how often it went unanswered)`.
    names: Vec<(String, String, u32)>,
    now: u64,
    /// Each name the run answered, and whether it passed.
    done: std::collections::BTreeMap<String, bool>,
}

impl Drop for Settle {
    fn drop(&mut self) {
        let mut l = asked();
        for (_, name, tries) in &self.names {
            let mine = |e: &&mut Entry| {
                e.daemon == self.daemon && e.project == self.project && e.name == *name
            };
            for e in l.iter_mut().filter(mine) {
                if e.state == State::Running {
                    e.state = match self.done.get(name) {
                        Some(passed) => State::Answered(*passed),
                        None => State::Unanswered(tries + 1, self.now),
                    };
                }
            }
        }
    }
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
    let d2 = d.clone();
    let mut settle = Settle {
        daemon: me.clone(),
        project: project.clone(),
        names: start,
        now,
        done: Default::default(),
    };
    let spawned = std::thread::Builder::new()
        .name(format!("full-rerun-{project}"))
        .spawn(move || {
            let body = || {
                settle.done = run_on_tip(&d2, pid, &settle.names).unwrap_or_else(|e| {
                    tracing::warn!("rerun of a red full run's failures: {e}");
                    Default::default()
                });
                drop(settle);
            };
            crate::bg::guarded(&d2, "the rerun of a red full run's failures", || {}, body);
        });
    if spawned.is_err() {
        asked().retain(|e| e.daemon != me || e.project != project || !names.contains(&e.name));
    }
    had_run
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
            cover: Cover {
                giver: lease.as_ref().map(|l| l.giver()),
                runners: lease.as_ref().and_then(|l| l.granted_runners()),
                ..Cover::default()
            },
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
                let passed = results.as_ref().map(passed_names).unwrap_or_default();
                for t in &tests {
                    done.insert(t.clone(), passed.iter().any(|n| same(n, t)));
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
        crate::basecheck::record_red(d, name, &seen, &reds);
    }
    Ok(done)
}

#[cfg(test)]
mod panic_guard_tests {
    use super::*;

    #[test]
    fn a_panic_in_the_rerun_leaves_no_name_running() {
        let daemon = PathBuf::from("/nonexistent/once-panic-guard-test");
        asked().push(Entry {
            daemon: daemon.clone(),
            project: "p".into(),
            run: "r".into(),
            name: "t".into(),
            state: State::Running,
        });
        let settle = Settle {
            daemon: daemon.clone(),
            project: "p".into(),
            names: vec![("s".into(), "t".into(), 1)],
            now: 7,
            done: Default::default(),
        };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _settle = settle;
            panic!("injected rerun panic");
        }));
        assert!(r.is_err());
        let mut l = asked();
        let left = l.iter().find(|e| e.daemon == daemon).map(|e| e.state);
        l.retain(|e| e.daemon != daemon);
        assert!(left == Some(State::Unanswered(2, 7)));
    }
}
