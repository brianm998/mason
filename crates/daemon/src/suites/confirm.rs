// SPDX-License-Identifier: GPL-3.0-or-later

//! One ordinary, uninstrumented run of the exit scripts that exited red under measurement (task
//! 3745): all of them in one run of the exit-script suite at the given tip, at debt priority, the
//! way a ledger re-run is made. Nothing is excused at the base (the tip is the tree under test).

use super::*;
use std::collections::BTreeMap;
use std::time::Duration;

/// What a confirmation run said of the scripts asked for. A script in none of the lists was not
/// answered (not run, or the run could not tell) and is asked for again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Confirmed {
    pub passed: Vec<String>,
    /// Ran and failed: `(id, output tail)`.
    pub red: Vec<(String, String)>,
    /// Over its time limit: slow, not red.
    pub slow: Vec<String>,
}

/// The exit-script suite of a definition that a confirmation runs.
pub(crate) fn exit_suite(def: &Definition) -> Option<&Suite> {
    def.testing
        .suites
        .iter()
        .find(|s| runs_changed_exit_scripts(s))
}

/// Run the scripts `ids` (`s12`) of project `pid` at `tip`. Logs go under `dir`.
pub(crate) fn confirm_scripts(
    d: &Arc<Daemon>,
    pid: ProjectId,
    tip: &str,
    ids: &[String],
    dir: &Path,
) -> Result<Confirmed, String> {
    let p = d.project(pid).ok_or("the project is gone")?.clone();
    let def = d.current_def(pid);
    let suite = exit_suite(&def).ok_or("the definition has no exit-script suite")?;
    let debt_units =
        crate::remote::remote_cfg(d, &p.id).map_or(DEFAULT_DEBT_UNITS, |r| r.debt_units);
    let mut s = suite.clone();
    // A separate name, so the whole suite's evidence is not taken by a run of a few scripts.
    s.name = format!("{}~confirm", suite.name);
    s.min_tests = 1;
    s.shards = shared_units(s.shards, debt_units);
    let at = AtTip {
        tip,
        dir,
        prefix: format!("confirm-{}-{}", &tip[..tip.len().min(12)], now_ms()),
        what: "debt confirming exit scripts that failed under coverage",
        units: shared_units(u32::MAX, debt_units),
    };
    at_tip(d, pid, &s.clone(), &at, |who, lock, wt, tree, logs| {
        let mut out = Confirmed::default();
        let mut remaining = ids.to_vec();
        for round in 1..=LEDGER_CONTINUE_ROUNDS {
            s.command = rerun_command(suite, &remaining, false);
            let r = run_suite(who, &p.path, lock, &def, &s, wt, tree, &mut |_| {});
            let not_run = match r {
                SuiteRun::Done {
                    outcome: SuiteOutcome::Proven,
                    ..
                } => {
                    out.passed.append(&mut remaining);
                    break;
                }
                SuiteRun::Product {
                    failing, feedback, ..
                } => answer(&mut out, &mut remaining, &failing, logs, &feedback),
                SuiteRun::Done { notes, .. } => return Err(notes.join("; ")),
                SuiteRun::Network { line, .. } => return Err(line),
                SuiteRun::Gone => return Err("stopped".into()),
            };
            // Only scripts that never started are run again, and only while a round answers some.
            if !not_run || remaining.is_empty() || round == LEDGER_CONTINUE_ROUNDS {
                break;
            }
        }
        Ok(out)
    })
}

/// Where and as what [`at_tip`] runs.
struct AtTip<'a> {
    tip: &'a str,
    /// The run's own folder: its checkout and its logs.
    dir: &'a Path,
    prefix: String,
    what: &'a str,
    /// The most runner units it holds of the debts' share.
    units: u32,
}

/// Hold runners at debt priority (behind all task work), check `tip` out clean and run `body`
/// there.
fn at_tip<T>(
    d: &Arc<Daemon>,
    pid: ProjectId,
    s: &Suite,
    at: &AtTip,
    body: impl FnOnce(&Who, &crate::daemon::RepoLock, &Path, &Tree, &Path) -> Result<T, String>,
) -> Result<T, String> {
    let p = d.project(pid).ok_or("the project is gone")?.clone();
    let def = d.current_def(pid);
    let lease = hold_for_debt(
        d,
        &def,
        &p.id,
        TaskId(0),
        0,
        now_ms(),
        Some(s),
        at.units,
        at.what,
        false,
        &|| !d.is_shutting_down(),
        None,
    )?;
    let wt = at.dir.join("wt");
    let logs = at.dir.join("logs");
    let _ = std::fs::remove_dir_all(&logs);
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
        git::run(
            &p.path,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), at.tip],
        )
        .map_err(|e| e.to_string())?;
    }
    let result = (|| {
        crate::jobs::setup_own_checkout(&def, &wt)?;
        let who = Who {
            d: d.clone(),
            task: None,
            step: String::new(),
            project: p.id.clone(),
            log_dir: logs.clone(),
            id_prefix: at.prefix.clone(),
            sink: None,
            env: vec![],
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
                .map_err(|e| e.to_string())?
                .trim()
                .to_string(),
            base: at.tip.to_string(),
        };
        body(&who, &lock, &wt, &tree, &logs)
    })();
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(&p.path, &wt);
    }
    drop(lease);
    result
}

/// What one slice of the rolling full test said.
#[derive(Debug, Default)]
pub(crate) struct SliceRun {
    /// The end of the output of each failed test.
    pub reds: BTreeMap<String, String>,
    /// Every failure passed on the immediate rerun.
    pub flaky: bool,
}

/// One slice of the rolling full test (#3750): the tests `names` of the suite `suite` at `tip`,
/// on macOS when `macos`, else the suite's own system, on one runner for at most `limit`. What
/// passed and failed is kept by the run itself (`rolling::record_run`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_slice(
    d: &Arc<Daemon>,
    pid: ProjectId,
    tip: &str,
    suite: &str,
    macos: bool,
    names: &[String],
    limit: Duration,
    dir: &Path,
) -> Result<SliceRun, String> {
    let p = d.project(pid).ok_or("the project is gone")?.clone();
    let def = d.current_def(pid);
    let whole = def
        .testing
        .suite(suite)
        .ok_or_else(|| format!("the definition has no suite `{suite}`"))?;
    let s = slice_suite(whole, names, macos, limit);
    // The pool the debts share keeps the size a debt payment gives it; a slice takes one unit.
    let units = crate::remote::remote_cfg(d, &p.id).map_or(DEFAULT_DEBT_UNITS, |r| r.debt_units);
    let at = AtTip {
        tip,
        dir,
        prefix: format!("rolling-{}-{}", &tip[..tip.len().min(12)], now_ms()),
        what: "debt running a slice of the rolling full test",
        units,
    };
    at_tip(
        d,
        pid,
        &s.clone(),
        &at,
        |who, lock, wt, tree, logs| match run_suite(
            who,
            &p.path,
            lock,
            &def,
            &s,
            wt,
            tree,
            &mut |_| {},
        ) {
            SuiteRun::Product {
                failing, feedback, ..
            } => {
                let blocks = script_blocks(logs);
                let reds = failing
                    .iter()
                    .map(|n| {
                        let id = exit_id(n).to_string();
                        let log = blocks
                            .get(&id)
                            .cloned()
                            .unwrap_or_else(|| tail(&feedback, 30));
                        (id, log)
                    })
                    .collect();
                Ok(SliceRun { reds, flaky: false })
            }
            SuiteRun::Done { outcome, .. } => Ok(SliceRun {
                reds: BTreeMap::new(),
                flaky: matches!(outcome, SuiteOutcome::Flaky),
            }),
            SuiteRun::Network { line, .. } => Err(line),
            SuiteRun::Gone => Err("stopped".into()),
        },
    )
}

/// `whole` cut down to the tests `names`: one GitHub runner of the system their rows name, whatever
/// the project's placement mode is. On this machine the result would count for its own system, and
/// a Linux row would never get a pass.
fn slice_suite(whole: &Suite, names: &[String], macos: bool, limit: Duration) -> Suite {
    let mut s = whole.clone();
    s.name = format!("{}~rolling", whole.name);
    s.min_tests = 0;
    s.shards = 1;
    s.shard_command = None;
    s.timeout = Some(limit);
    s.github_only = true;
    let named_macos = s.runs_on.as_deref().is_some_and(|r| r.contains("macos"));
    if macos && !named_macos {
        s.runs_on = Some("macos-latest".into());
    } else if s.runs_on.is_none() {
        s.runs_on = Some("ubuntu-latest".into());
    }
    s.command = rerun_command(whole, names, false);
    s
}

/// Take what one red run answered out of `remaining` into `out`. Returns whether it left scripts
/// that never started while answering others.
fn answer(
    out: &mut Confirmed,
    remaining: &mut Vec<String>,
    failing: &[String],
    logs: &Path,
    feedback: &str,
) -> bool {
    // A red that names something other than a script (the selection itself broke), or nothing,
    // says nothing of the scripts it does not name.
    let only_scripts = !failing.is_empty() && failing.iter().all(|n| is_script_id(exit_id(n)));
    let blocks = script_blocks(logs);
    let mut not_run = false;
    let before = remaining.len();
    remaining.retain(|id| {
        let Some(name) = failing.iter().find(|n| exit_id(n) == id) else {
            if only_scripts {
                out.passed.push(id.clone());
            }
            return !only_scripts;
        };
        if crate::basecheck::over_limit(name).is_some() {
            out.slow.push(id.clone());
            false
        } else if !crate::exhausted::ran(name) {
            not_run = true;
            true
        } else {
            let log = blocks
                .get(id)
                .cloned()
                .unwrap_or_else(|| tail(feedback, 30));
            out.red.push((id.clone(), log));
            false
        }
    });
    not_run && remaining.len() < before
}

/// The output the runner kept after each `FAIL sNNN` line (indented `| `), from the logs in `dir`.
fn script_blocks(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    let mut files = vec![];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else {
                files.push(p);
            }
        }
    }
    files.sort();
    for f in files {
        let Ok(bytes) = std::fs::read(&f) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = text.lines().peekable();
        while let Some(l) = lines.next() {
            let Some(name) = l.strip_prefix("FAIL ") else {
                continue;
            };
            let mut block = vec![];
            while let Some(b) = lines.peek().and_then(|b| b.strip_prefix("    | ")) {
                block.push(b.to_string());
                lines.next();
            }
            if !block.is_empty() {
                out.insert(exit_id(name).to_string(), block.join("\n"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #3750: a slice runs on GitHub on its row's system under every placement mode, also where
    /// `favor-local` keeps ordinary runs here with `overflow = false`.
    #[test]
    fn a_slice_goes_to_github_on_the_system_of_its_row() {
        let mut whole = Suite::new("cw", "cargo test", mason_testing::ParserKind::Tap);
        whole.shards = 4;
        for (macos, runner) in [(false, "ubuntu-latest"), (true, "macos-latest")] {
            let s = slice_suite(&whole, &["a".into()], macos, Duration::from_secs(60));
            let mut f = crate::place::Facts::plain(crate::place::Mode::FavorLocal);
            f.project_runs_on = Some("macos-15".into());
            f.overflow = false;
            f.suite_github_only = s.github_only;
            f.suite_runs_on = s.runs_on.clone();
            match crate::place::decide(&f) {
                crate::place::Place::GitHub { runs_on, .. } => assert_eq!(runs_on, runner),
                other => panic!("{other:?}"),
            }
            assert_eq!(s.shards, 1);
        }
    }
}
