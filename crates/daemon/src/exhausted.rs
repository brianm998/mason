// SPDX-License-Identifier: GPL-3.0-or-later

//! A test still red after the last round (s282): is it the change or a known red?
//!
//! Before a test step fails its task on the last red round, the tests that failed on every
//! run of every round are run at the merge base (up to 3 times, targeted). Red there on any
//! run: the test is not this change's, so it goes into the ledger (`knownred::add`), its fix
//! task is filed, and the step goes on without it. Green every time: the change broke it, and
//! the failure says so. No result: nothing is recorded, and the failure says it could not
//! check. A test that fails on every run in the test steps of 3 different tasks within 7 days
//! is run at the merge base the same way, and added only if it is red there too (s416): failing
//! in many tasks is not proof, since each task's own change can break it (a format check fails
//! on each task's own unformatted code). The pure parts are first; the rest uses the daemon.
//!
//! A build suite's failures are compiler locations, which carry the path of the checkout they
//! were built in (s1469): every name is made relative to the repository and listed once before
//! it is recorded, compared or printed, so the task's checkout and the base's compare equal.

use crate::basecheck;
use crate::jobs::Ctx;
use mason_core::*;
use std::path::{Path, PathBuf};

/// Base runs of the failing tests before they are called green at the base.
pub const BASE_RUNS: usize = 3;
/// Different tasks in which a test must fail on every run before it is added.
pub const MIN_TASKS: usize = 3;
/// The span those tasks must fall in.
pub const WINDOW_MS: u64 = 7 * 86_400_000;

/// `rest` of an absolute `name` in a checkout whose root is not known here: a node's job slot
/// (`.../work/<coordinator>/<project>/<slot>/rest`) or a GitHub runner's workspace
/// (`.../runner/work/<repo>/<repo>/rest`).
fn in_remote_checkout(name: &str) -> impl Iterator<Item = &str> {
    name.match_indices("/work/").filter_map(move |(i, m)| {
        let after = &name[i + m.len()..];
        let mut p = after.splitn(3, '/');
        let (a, b, tail) = (p.next()?, p.next()?, p.next()?);
        if name[..i].ends_with("/runner") && a == b {
            return Some(tail);
        }
        let (slot, rest) = tail.split_once('/')?;
        (!slot.is_empty() && slot.bytes().all(|c| c.is_ascii_digit())).then_some(rest)
    })
}

/// A failing name with the checkout it was seen in taken off. A name under one of `roots` (the
/// run's checkout) becomes the path from that root. A name in a remote checkout's layout does
/// too, if `in_tree` says the file it names is in the repository. Any other name is unchanged.
pub fn relative_name(name: &str, roots: &[PathBuf], in_tree: &dyn Fn(&str) -> bool) -> String {
    if !name.starts_with('/') {
        return name.to_string();
    }
    for r in roots {
        let r = r.to_string_lossy();
        let rest = name
            .strip_prefix(r.trim_end_matches('/'))
            .and_then(|x| x.strip_prefix('/'));
        if let Some(rest) = rest.filter(|x| !x.is_empty()) {
            return rest.to_string();
        }
    }
    in_remote_checkout(name)
        .find(|rest| {
            // `path:line` names the file `path`.
            let file = rest.rsplit_once(':').map_or(*rest, |(f, _)| f);
            in_tree(file)
        })
        .map_or_else(|| name.to_string(), String::from)
}

/// [`relative_name`] of each of `names`, each result once, in the order first seen.
pub fn relative_names(
    names: &[String],
    roots: &[PathBuf],
    in_tree: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    names
        .iter()
        .map(|n| relative_name(n, roots, in_tree))
        .filter(|n| seen.insert(n.clone()))
        .collect()
}

/// [`relative_names`] for the checkout at `wt`, under the path given and the one it resolves to.
pub fn in_checkout(wt: &Path, names: &[String]) -> Vec<String> {
    let mut roots = vec![wt.to_path_buf()];
    roots.extend(std::fs::canonicalize(wt).ok().filter(|p| p != wt));
    relative_names(names, &roots, &|f| wt.join(f).is_file())
}

/// Is `test` this task's own to fix? `own` are the tests whose ledger fix is the task. The fix
/// of a suite's `build` entry is also the fix of the compiler locations that stand for it.
pub fn is_own(own: &[String], test: &str) -> bool {
    own.iter()
        .any(|o| o == test || (o == "build" && crate::baselift::is_pseudo(test)))
}

/// The tests that failed on every run of every round. A round whose failing tests are not
/// known (`None`) leaves nothing proved.
pub fn persistent_across(rounds: &[Option<Vec<String>>]) -> Vec<String> {
    let mut it = rounds.iter();
    let Some(Some(first)) = it.next() else {
        return vec![];
    };
    let mut out = first.clone();
    for r in it {
        match r {
            Some(r) => out.retain(|t| r.contains(t)),
            None => return vec![],
        }
    }
    out
}

/// What the runs at the base said of each test.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Judged {
    /// Failed at the base on some run.
    pub red: Vec<String>,
    /// Ran, and passed, on every run.
    pub green: Vec<String>,
    /// At least one run gave no result, and none failed.
    pub unknown: Vec<String>,
}

/// `runs`: for each base run, the names that failed there, or `None` if it gave no result (it
/// could not run, or ran none of the tests).
pub fn judge(tests: &[String], runs: &[Option<Vec<String>>]) -> Judged {
    let mut j = Judged::default();
    for t in tests {
        if runs.iter().flatten().any(|f| f.contains(t)) {
            j.red.push(t.clone());
        } else if !runs.is_empty() && runs.iter().all(Option::is_some) {
            j.green.push(t.clone());
        } else {
            j.unknown.push(t.clone());
        }
    }
    j
}

/// Why the tests that are still the change's are, for the failure text.
pub fn why_not_excused(base: &str, j: &Judged, runs: usize) -> Option<String> {
    let mut parts = vec![];
    if !j.green.is_empty() {
        parts.push(format!(
            "passes at base {} on {runs} run{}; your change breaks `{}`",
            basecheck::short(base),
            if runs == 1 { "" } else { "s" },
            j.green.join("`, `")
        ));
    }
    if !j.unknown.is_empty() {
        parts.push(format!(
            "could not check at the base {}: `{}`",
            basecheck::short(base),
            j.unknown.join("`, `")
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// The tests of `tests` that failed on every run in at least [`MIN_TASKS`] different tasks
/// since `now - WINDOW_MS` (counting the rows in the store, one per task and test).
pub fn across_tasks(
    store: &mason_store::Store,
    scope: &str,
    tests: &[String],
    now_ms: u64,
) -> Vec<String> {
    tests
        .iter()
        .filter(|t| {
            store
                .persistent_red_tasks(scope, t, now_ms.saturating_sub(WINDOW_MS))
                .is_ok_and(|v| v.len() >= MIN_TASKS)
        })
        .cloned()
        .collect()
}

// ---- with the daemon -------------------------------------------------------

/// Did the script or test named run at all? An exit script the runner never started for lack of
/// time is reported as `FAIL sN (not run: out of time; ...)`. That is no failure: run at the base
/// under the same budget it is "not run" there too, and on 2026-12-06 one exit-scripts check
/// filed 90 "fails at the merge base" tasks and known-red entries that way. Such a name is
/// never recorded, compared at the base or added to the ledger.
pub fn ran(name: &str) -> bool {
    !mason_testing::gates::never_ran(name)
}

/// Is this the last round the step may go back for (so another red fails the task)?
pub fn is_last_round(c: &Ctx) -> bool {
    let limit = c
        .res
        .max_rounds
        .as_ref()
        .map(|a| a.value)
        .or(c.step.max_rounds)
        .unwrap_or(1);
    c.step.on_red.is_some() && c.round() >= limit
}

fn round_file(c: &Ctx, run: u64) -> std::path::PathBuf {
    c.task_dir().join(format!("red-run-{run}.txt"))
}

/// Keep what failed on every run of this run's round, for the last round to read. Keyed by
/// run id, so a round number reused after a green run or a retry never reads an old file.
pub fn record_round(c: &Ctx, persistent: &[String]) {
    let names = in_checkout(&c.wt, persistent);
    let _ = std::fs::write(round_file(c, c.run.0), names.join("\n"));
}

/// What failed in each counted run ([`Ctx::round_runs`]); a missing file is unknown.
fn rounds_so_far(c: &Ctx) -> Vec<Option<Vec<String>>> {
    c.round_runs()
        .unwrap_or_else(|| vec![c.run.0])
        .into_iter()
        .map(|r| {
            std::fs::read_to_string(round_file(c, r)).ok().map(|t| {
                let names: Vec<String> = t.lines().map(String::from).collect();
                // A file written before names were made relative (s1469).
                in_checkout(&c.wt, &names)
            })
        })
        .collect()
}

/// Note the tests that failed on every run of this task's test step, and return those that,
/// not yet known red, have now done so in [`MIN_TASKS`] or more different tasks within 7 days.
/// The caller runs those at the merge base ([`repeated_at_base`]); failing in many tasks alone
/// does not make a test known red (s416). A retry of the same task counts once.
pub fn record_persistent(c: &Ctx, scope: &str, tests: &[String]) -> Vec<String> {
    let now = crate::daemon::now_ms();
    let mut tests = in_checkout(&c.wt, tests);
    tests.retain(|t| ran(t));
    for t in &tests {
        let _ = c.d.store.record_persistent_red(scope, t, c.task.0, now);
    }
    let known = crate::knownred::known_for(&c.d.store, scope);
    let fresh: Vec<String> = tests
        .iter()
        .filter(|t| !known.iter().any(|k| &k.test == *t))
        .cloned()
        .collect();
    across_tasks(&c.d.store, scope, &fresh, now)
}

/// The open fix for `test` (an open task or issue naming it), or a new urgent task.
fn file_fix(c: &Ctx, test: &str, base: &str, body: &str) -> Option<basecheck::Fix> {
    let _g = basecheck::FILING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = basecheck::existing_fix(c, test) {
        return Some(f);
    }
    if let Some(f) = basecheck::storm_task(
        &c.d,
        c.project_id,
        &c.project.id,
        "exhausted",
        base,
        &[test.to_string()],
        1,
        &c.step.name,
        "(the step's command)",
        body,
    ) {
        return Some(f);
    }
    basecheck::note_filed(
        &c.d,
        &basecheck::storm_key(c.project_id, "exhausted", base),
        &[test.to_string()],
    );
    let a =
        c.d.emit(EventKind::TaskFiled {
            project: c.project_id,
            title: format!("{test} fails on {}", basecheck::short(base)),
            body: body.to_string(),
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .ok()?;
    let task = a.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(task.0),
        _ => None,
    })?;
    // The red is at the merge base: the landing that brought that commit (#5055).
    crate::fix_cause::of_commit(
        &c.d,
        c.project_id,
        task,
        base,
        crate::fix_cause::How::FirstBad,
    );
    Some(basecheck::Fix::Task(task))
}

/// Write `fix` to the ledger entry of `test`: a new entry, or the existing one whose earlier
/// fix has landed (#3285).
fn record_fix(store: &mason_store::Store, scope: &str, test: &str, fix: &basecheck::Fix) {
    crate::knownred::add(store, scope, test, &fix.text());
    if let basecheck::Fix::Task(n) = fix {
        let _ = store.ledger_set_fix(scope, test, *n);
    }
}

/// The fix of the suite's `build` ledger entry, which a red at the base of its compiler
/// locations is (s1469): the entry's task while it is open, else the one filed for it now.
/// `None` when the suite has no such entry.
fn build_entry_fix(c: &Ctx, scope: &str, base: &str, body: &str) -> Option<Option<basecheck::Fix>> {
    let row =
        c.d.store
            .ledger()
            .unwrap_or_default()
            .into_iter()
            .find(|r| r.suite == scope && r.test == "build")?;
    if row.source == "base" {
        let now = crate::daemon::now_ms();
        let _ = c.d.store.ledger_seen_red(scope, "build", "base", base, now);
    }
    let open = row.fix_task.filter(|n| {
        c.d.world().is_ok_and(|w| {
            w.tasks
                .get(&TaskId(*n))
                .is_some_and(|t| !t.state.is_terminal())
        })
    });
    if let Some(n) = open {
        return Some(Some(basecheck::Fix::Task(n)));
    }
    let fix = file_fix(c, &basecheck::fix_name(scope, "build"), base, body);
    if let Some(basecheck::Fix::Task(n)) = &fix {
        let _ = c.d.store.ledger_set_fix(scope, "build", *n);
    }
    Some(fix)
}

/// A check run at the base, given the command that runs only the tests it is given.
pub type BaseCheck<'a> = &'a dyn Fn(&dyn Fn(&[String]) -> String) -> Exhausted;

/// What the last-round check found.
#[derive(Debug, Default)]
pub struct Exhausted {
    /// Tests that are red at the base: in the ledger now, with a fix task. Each is here by its
    /// repository-relative name and by every name the caller gave it.
    pub excused: Vec<String>,
    /// One line for each of those tests.
    pub lines: Vec<String>,
    /// Why the tests that are not excused are the change's (or could not be checked).
    pub why: Option<String>,
}

/// The step is on its last red round. `candidates` are this round's failing tests that the
/// ledger and the base check did not already excuse; those that failed on every run of every
/// round are run at the merge base through `cmd_for` (the command that runs only the tests it
/// is given), after `build` if any. `scope` is the suite or step the ledger keeps them under.
pub fn on_last_round(
    c: &Ctx,
    scope: &str,
    build: Option<&str>,
    cmd_for: &dyn Fn(&[String]) -> String,
    candidates: &[String],
) -> Exhausted {
    let every = persistent_across(&rounds_so_far(c));
    let tests: Vec<String> = candidates
        .iter()
        .filter(|t| {
            in_checkout(&c.wt, std::slice::from_ref(*t))
                .iter()
                .all(|r| every.contains(r))
        })
        .cloned()
        .collect();
    check_at_base(c, scope, build, cmd_for, &tests, Origin::LastRound)
}

/// Tests the repeat check found failing in [`MIN_TASKS`] tasks: run at the merge base, and
/// added to the ledger, with a fix task, only if red there (s416). This task's step is not
/// changed by it.
pub fn repeated_at_base(
    c: &Ctx,
    scope: &str,
    build: Option<&str>,
    cmd_for: &dyn Fn(&[String]) -> String,
    tests: &[String],
) -> Exhausted {
    let ex = check_at_base(c, scope, build, cmd_for, tests, Origin::Repeat);
    if let Some(why) = &ex.why {
        tracing::info!(
            task = c.task.0,
            scope,
            "repeat check: not added to the ledger: {why}"
        );
    }
    ex
}

/// Which check asked for the base run: it changes only the fix task's text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    LastRound,
    Repeat,
}

fn check_at_base(
    c: &Ctx,
    scope: &str,
    build: Option<&str>,
    cmd_for: &dyn Fn(&[String]) -> String,
    tests: &[String],
    origin: Origin,
) -> Exhausted {
    let mut out = Exhausted::default();
    let given = tests;
    let mut tests = in_checkout(&c.wt, given);
    tests.retain(|t| ran(t));
    if tests.is_empty() {
        return out;
    }
    let Some(base) = basecheck::merge_base(c) else {
        out.why = Some(format!(
            "could not check at the base (no merge base): `{}`",
            tests.join("`, `")
        ));
        return out;
    };
    // A suite's own parser reads the base run too: only it knows a build suite's failures.
    let suite = c.def.testing.suites.iter().find(|s| s.name == scope);
    // A red found on a node is asked of that node: what its machine lacks is red at the base
    // there too, and is never reported as the change's (s1468).
    let nid = crate::node_exec::node_of_red(&c.task_dir(), c.run.0, scope);
    let node = nid.as_deref().map(|nid| basecheck::OnNode { nid, scope });
    let at = nid.as_deref().map_or_else(String::new, |nid| {
        let name =
            c.d.nodes
                .snapshot()
                .0
                .into_iter()
                .find(|r| r.nid == nid)
                .map_or_else(|| nid.to_string(), |r| r.name);
        format!(" on node {name}")
    });
    let mut runs: Vec<Option<Vec<String>>> = vec![];
    let mut done = 0;
    let mut red: Vec<String> = vec![];
    let mut tail = String::new();
    for _ in 0..BASE_RUNS {
        let left: Vec<String> = tests.iter().filter(|t| !red.contains(t)).cloned().collect();
        if left.is_empty() {
            break;
        }
        done += 1;
        let base_cmd = cmd_for(&left);
        let run_key = basecheck::run_key(
            &c.project.id,
            &base,
            &basecheck::key_of(&match build {
                Some(b) => format!("{b}\n{base_cmd}"),
                None => base_cmd.clone(),
            }),
        );
        let r = {
            let lock = basecheck::BASE_RUNS.lock_for(&run_key);
            let Some(_g) = lock.take(
                c,
                &format!(
                    "{} at {}{at}",
                    basecheck::command_label(&base_cmd),
                    basecheck::short(&base)
                ),
            ) else {
                // The task left testing while it waited.
                break;
            };
            if basecheck::ran_out_of_time(&run_key) {
                None
            } else {
                match basecheck::run_at_base_why(
                    c,
                    &base,
                    build,
                    &base_cmd,
                    &left,
                    suite,
                    node.as_ref(),
                ) {
                    Ok(r) => Some(r),
                    Err(basecheck::NoBase::OutOfTime) => {
                        basecheck::note_out_of_time(&run_key);
                        None
                    }
                    Err(basecheck::NoBase::Gone) => break,
                    Err(basecheck::NoBase::Failed) => None,
                }
            }
        };
        let Some((failing, t, ran)) = r else {
            runs.push(None);
            // A node that gave no result is not waited for again.
            if node.is_some() {
                break;
            }
            continue;
        };
        tail = t;
        let hit: Vec<String> = left
            .iter()
            .filter(|t| failing.contains(t))
            .cloned()
            .collect();
        if ran {
            red.extend(hit);
            runs.push(Some(failing));
        } else {
            // A build stops at its first errors, so not every location need appear: one that
            // failed here is red all the same, and the others are not told.
            let hit: Vec<String> = hit
                .into_iter()
                .filter(|t| crate::baselift::is_pseudo(t))
                .collect();
            let none = hit.is_empty();
            if !none {
                red.extend(hit.iter().cloned());
                runs.push(Some(hit));
            }
            runs.push(None);
            // Nor one whose run told nothing.
            if none && node.is_some() {
                break;
            }
        }
    }
    let mut j = judge(&tests, &runs);
    // The task filed to fix a red is not excused for it.
    let own = basecheck::own_tests(&c.d.store, scope, c.task.0);
    let (mine, others): (Vec<String>, Vec<String>) = std::mem::take(&mut j.red)
        .into_iter()
        .partition(|t| is_own(&own, t));
    j.red = others;
    let one = |t: &str| {
        let cmd = cmd_for(&[t.to_string()]);
        (cmd != cmd_for(&[])).then_some(cmd)
    };
    let held = c
        .lease
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|l| l.holds("test-suite"));
    let alone = crate::suites::red_alone::sift(
        &c.d,
        &crate::suites::red_alone::Red {
            project: c.project_id,
            commit: &base,
            suite: scope,
            tests: &j.red,
            printed: &tail,
            held,
            command: if suite.is_some() { None } else { Some(&one) },
            build,
        },
    );
    for t in &j.red {
        if alone.passed(t) {
            out.lines.push(format!(
                "{t}: failed under load at the merge base {}{at} and passed alone; flaky, nothing filed",
                basecheck::short(&base)
            ));
            continue;
        }
        let (what, by) = match origin {
            Origin::LastRound => (
                format!("failed on every run of every round of task #{}", c.task.0),
                "last-round check",
            ),
            Origin::Repeat => (
                format!(
                    "failed on every run in {MIN_TASKS} or more different tasks within 7 days \
                     (task #{} was the latest)",
                    c.task.0
                ),
                "repeat check",
            ),
        };
        let body = format!(
            "`{t}` {what} in `{scope}`, and also fails at `{base}` (the merge base){at}, so it fails \
             without the task's change. It is now known red (tasks that fail only on it are \
             excused) until a run proves it green.\n\n\
             Output tail:\n```\n{tail}\n```\n\nFiled by the test step's {by}.{guard}",
            guard = basecheck::client_guard_note(&format!("{scope} {t} {tail}"))
        );
        // A pseudo-test (a broken build) has no test to add.
        let body = if crate::baselift::is_pseudo(t) {
            body
        } else {
            basecheck::with_regression_note(body)
        };
        let matched = crate::baselift::is_pseudo(t)
            .then(|| build_entry_fix(c, scope, &base, &body))
            .flatten();
        let (fix, ledger) = match matched {
            Some(fix) => (fix, "the known-red ledger has the suite's `build`"),
            None if basecheck::over_limit(t).is_some() => {
                // Slow, not red: a normal task, no ledger entry (task 2358).
                let fix = basecheck::file_slow(&c.d, c.project_id, &c.project.id, &base, t);
                (
                    fix,
                    "not added to the known-red ledger (a script over its time limit)",
                )
            }
            None => {
                let fix = if basecheck::has_evidence(&tail) {
                    file_fix(c, &basecheck::fix_name(scope, t), &base, &body)
                } else {
                    basecheck::no_evidence(&c.d, &c.project.id, &base, std::slice::from_ref(t));
                    None
                };
                if let Some(f) = &fix {
                    record_fix(&c.d.store, scope, t, f);
                }
                (fix, "added to the known-red ledger")
            }
        };
        out.lines.push(format!(
            "{t}: red at the merge base {}{at} too; {ledger}, {}",
            basecheck::short(&base),
            fix.map_or("no fix could be filed".to_string(), |f| format!(
                "fix: {}",
                f.text()
            ))
        ));
        out.excused.push(t.clone());
        for g in given {
            let same = g != t && in_checkout(&c.wt, std::slice::from_ref(g)).contains(t);
            if same && !out.excused.contains(g) {
                out.excused.push(g.clone());
            }
        }
    }
    let mut why: Vec<String> = why_not_excused(&base, &j, done).into_iter().collect();
    if !mine.is_empty() {
        why.push(format!(
            "red at the base {} too, but this task is the fix for it: `{}`",
            basecheck::short(&base),
            mine.join("`, `")
        ));
    }
    out.why = (!why.is_empty()).then(|| {
        let why = why.join("; ");
        if at.is_empty() {
            why
        } else {
            format!("{why} (checked{at}, where it failed)")
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_never_started_did_not_run_and_is_never_a_failure() {
        assert!(!ran(
            "s584 (not run: out of time; run the check again to continue)"
        ));
        assert!(!ran("s3 (not run: out of time)"));
        assert!(ran("s584"));
        assert!(ran(
            "daemon::it::limits::a_hot_die_holds_further_machine_work"
        ));
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn only_a_test_that_failed_in_every_round_is_a_candidate() {
        let r = [Some(s(&["a", "b"])), Some(s(&["a"])), Some(s(&["a", "c"]))];
        assert_eq!(persistent_across(&r), s(&["a"]));
        // A round whose failing tests are not known proves nothing.
        let r = [Some(s(&["a"])), None, Some(s(&["a"]))];
        assert!(persistent_across(&r).is_empty());
        assert!(persistent_across(&[]).is_empty());
    }

    #[test]
    fn red_at_the_base_on_any_run_is_red_and_green_needs_every_run() {
        let runs = [Some(s(&[])), Some(s(&["a"])), Some(s(&[]))];
        let j = judge(&s(&["a", "b"]), &runs);
        assert_eq!(j.red, s(&["a"]));
        assert_eq!(j.green, s(&["b"]));
        assert!(j.unknown.is_empty());
    }

    #[test]
    fn a_run_with_no_result_adds_no_proof() {
        // Green on two runs and one without a result: not proved green.
        let runs = [Some(s(&[])), None, Some(s(&[]))];
        let j = judge(&s(&["a"]), &runs);
        assert_eq!(j.unknown, s(&["a"]));
        assert!(j.red.is_empty() && j.green.is_empty());
        assert_eq!(judge(&s(&["a"]), &[]).unknown, s(&["a"]));
        let why = why_not_excused("0123456789abcdef", &j, 3).unwrap();
        assert!(why.contains("could not check at the base"), "{why}");
    }

    #[test]
    fn green_at_the_base_names_the_base_and_the_runs() {
        let j = judge(&s(&["a"]), &[Some(s(&[])), Some(s(&[])), Some(s(&[]))]);
        let why = why_not_excused("0123456789abcdef", &j, 3).unwrap();
        assert!(
            why.contains("passes at base 0123456789 on 3 runs; your change breaks `a`"),
            "{why}"
        );
        assert!(why_not_excused("b", &Judged::default(), 3).is_none());
    }

    #[test]
    fn a_base_runs_location_matches_the_tasks_after_normalisation() {
        let head = relative_names(
            &s(&["/w/star/1404/a/b.swift:6"]),
            &[PathBuf::from("/w/star/1404")],
            &|_| false,
        );
        let base = relative_names(
            &s(&["/t/1404/base-r1/a/b.swift:6"]),
            &[PathBuf::from("/t/1404/base-r1/")],
            &|_| false,
        );
        let j = judge(&head, &[Some(base)]);
        assert_eq!(j.red, s(&["a/b.swift:6"]));
        assert!(j.green.is_empty() && j.unknown.is_empty());
    }

    #[test]
    fn the_same_location_sixteen_times_is_printed_once() {
        let many = vec!["/w/star/1404/a/b.swift:6".to_string(); 16];
        let names = relative_names(&many, &[PathBuf::from("/w/star/1404")], &|_| false);
        let why = why_not_excused("0123456789abcdef", &judge(&names, &[None]), 1).unwrap();
        assert_eq!(why, "could not check at the base 0123456789: `a/b.swift:6`");
    }

    #[test]
    fn only_a_name_in_a_checkout_is_rewritten_and_order_is_kept() {
        let roots = [PathBuf::from("/w/star/14")];
        let in_tree = |f: &str| f == "a/b.swift";
        let names = s(&[
            "z::test",
            "/w/star/1404/a/b.swift:6",
            "/n/work/mac/star/2/a/b.swift:6",
            "/Users/runner/work/star/star/a/b.swift:6",
            "a/b.swift:6",
            "/n/work/mac/star/2/other.swift:1",
            "/usr/include/a/b.swift:6",
            "build",
        ]);
        assert_eq!(
            relative_names(&names, &roots, &in_tree),
            s(&[
                "z::test",
                // Another checkout whose number only starts the same.
                "/w/star/1404/a/b.swift:6",
                "a/b.swift:6",
                "/n/work/mac/star/2/other.swift:1",
                "/usr/include/a/b.swift:6",
                "build",
            ])
        );
    }

    #[test]
    fn the_fix_of_a_build_entry_owns_its_locations_and_nothing_else() {
        let own = s(&["build"]);
        assert!(is_own(&own, "build"));
        assert!(is_own(&own, "a/b.swift:6"));
        assert!(!is_own(&own, "a::test"));
        assert!(!is_own(&[], "a/b.swift:6"));
        assert!(is_own(&s(&["a::test"]), "a::test"));
    }

    #[test]
    fn a_new_fix_for_a_known_red_whose_fix_landed_is_written_to_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(dir.path().join("s.db")).unwrap();
        store
            .ledger_seen_red("exit-scripts", "s1", "base", "abc", crate::daemon::now_ms())
            .unwrap();
        record_fix(&store, "exit-scripts", "s1", &basecheck::Fix::Task(5));
        assert_eq!(store.ledger().unwrap()[0].fix_task, Some(5));
        record_fix(&store, "exit-scripts", "s1", &basecheck::Fix::Task(9));
        let rows = store.ledger().unwrap();
        let r = rows.iter().find(|r| r.test == "s1").unwrap();
        assert_eq!(r.fix_task, Some(9));
        assert_eq!(rows.iter().filter(|r| r.test == "s1").count(), 1);
    }

    #[test]
    fn three_different_tasks_count_and_three_retries_of_one_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(dir.path().join("s.db")).unwrap();
        let now = 10 * WINDOW_MS;
        let t = s(&["a"]);
        // One task, retried: the table keeps one row.
        for _ in 0..3 {
            store.record_persistent_red("test", "a", 7, now).unwrap();
        }
        assert!(across_tasks(&store, "test", &t, now).is_empty());
        store.record_persistent_red("test", "a", 8, now).unwrap();
        assert!(across_tasks(&store, "test", &t, now).is_empty());
        store.record_persistent_red("test", "a", 9, now).unwrap();
        assert_eq!(across_tasks(&store, "test", &t, now), t);
        // Old failures fall out of the window; another suite's do not count.
        assert!(across_tasks(&store, "test", &t, now + 2 * WINDOW_MS).is_empty());
        assert!(across_tasks(&store, "other", &t, now).is_empty());
    }
}
