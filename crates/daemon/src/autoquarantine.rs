// SPDX-License-Identifier: GPL-3.0-or-later

//! Quarantining repeat flakes by itself (s253, decision 0248).
//!
//! A test of a cargo suite that can run one test alone is not quarantined: it goes on the
//! runs-alone list ([`crate::runs_alone`], decision 4786). What follows is for every other test.
//!
//! A test with flaky records from three or more distinct tasks within seven days, that is not
//! quarantined and that its suite has been seen to pass, is quarantined for 14 days (owner
//! `mason`, reason `auto: flaky in N tasks since <date>`), and one task, "flaky: <suite> <test>",
//! is filed (normal priority, not filed again while one with that title is open). The
//! quarantine is not lifted when that task lands: it goes on probation (`[probation n/20]` in the
//! reason) and is lifted once the test has passed in `PROBATION_PASSES` later green runs. Flakes
//! from before the last landed fix task do not count toward a new quarantine, and a flake during
//! probation (or a new quarantine of a test that had a fix) files a task that names the earlier
//! fixes and says they did not hold. A quarantine expires by itself otherwise. A quarantined test
//! still runs and is reported; it only stops deciding the step (`RedClass::Quarantined`).
//!
//! A landing batch counts as one sighting: a flake seen in its runs, its post-land run included,
//! is recorded under one of its tasks ([`batch_flake_task`]). Runs of no task and no batch
//! (scheduled full runs, base checks, debt repayment) record task 0, one sighting between them.
//!
//! A test on probation that fails again on a rerun and on a base that holds the fix's merge is
//! not flaky: the fix broke it (s3748, decision 3501). It is entered in the ledger as red at the
//! base, under `<suite>~ledger` beside the quarantine, and one urgent task names the fix.
//!
//! The quarantine never excuses a test in the run that judges the task filed to fix it.
//!
//! "Seen passing" is the guard against a parser that takes a log line for a test name: such a
//! name is never seen passing in a green run or at a base, so it is never quarantined.

use crate::daemon::{now_ms, Daemon};
use mason_core::*;
use mason_landing::git;
use mason_store::Store;
use mason_testing::gates::{check_quarantine, Quarantine};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Distinct tasks that must have seen the flake.
pub const MIN_TASKS: usize = 3;
/// ... within this many days.
pub const WINDOW_DAYS: u64 = 7;
/// How long the quarantine lasts.
pub const QUARANTINE_DAYS: u64 = 14;
/// Green runs a test must pass after its fix landed before the quarantine is lifted.
pub const PROBATION_PASSES: u32 = 20;
/// The owner an automatic quarantine carries.
pub const OWNER: &str = "mason";

const DAY_MS: u64 = 86_400_000;

/// One filing at a time: two tasks that flake together file one task.
static GATE: Mutex<()> = Mutex::new(());

/// The tasks that saw `(suite, test)` flake within the window, oldest first with the time of the
/// first. `rows` is `(suite, test, task, at_ms)`.
pub fn flaked_in(
    rows: &[(String, String, u64, u64)],
    suite: &str,
    test: &str,
    now: u64,
) -> (BTreeSet<u64>, Option<u64>) {
    flaked_after(rows, suite, test, now, 0)
}

/// Like `flaked_in`, but only flakes after `fixed_at` (when the last fix task of this test
/// landed; 0 for none): what happened before the fix says nothing about whether it held.
pub fn flaked_after(
    rows: &[(String, String, u64, u64)],
    suite: &str,
    test: &str,
    now: u64,
    fixed_at: u64,
) -> (BTreeSet<u64>, Option<u64>) {
    let since = now.saturating_sub(WINDOW_DAYS * DAY_MS);
    let mine: Vec<&(String, String, u64, u64)> = rows
        .iter()
        .filter(|r| {
            r.0 == suite && r.1 == test && r.3 >= since && (fixed_at == 0 || r.3 > fixed_at)
        })
        .collect();
    (
        mine.iter().map(|r| r.2).collect(),
        mine.iter().map(|r| r.3).min(),
    )
}

/// The base commits at which `(suite, test)` passed only alone, within the window and after
/// `fixed_at`, with the time of the first. `rows` is `(suite, test, commit, at_ms)`.
fn base_flaked_after(
    rows: &[(String, String, String, u64)],
    suite: &str,
    test: &str,
    now: u64,
    fixed_at: u64,
) -> (BTreeSet<String>, Option<u64>) {
    let since = now.saturating_sub(WINDOW_DAYS * DAY_MS);
    let mine: Vec<&(String, String, String, u64)> = rows
        .iter()
        .filter(|r| {
            r.0 == suite && r.1 == test && r.3 >= since && (fixed_at == 0 || r.3 > fixed_at)
        })
        .collect();
    (
        mine.iter().map(|r| r.2.clone()).collect(),
        mine.iter().map(|r| r.3).min(),
    )
}

/// The fix tasks of `(suite, test)` that landed: `(task, landed_at_ms)`, oldest first.
pub fn landed_fixes(
    d: &Arc<Daemon>,
    project: ProjectId,
    suite: &str,
    test: &str,
) -> Vec<(u64, u64)> {
    let Ok(w) = d.world() else { return vec![] };
    let title = title(suite, test);
    let mut v: Vec<(u64, u64)> = w
        .tasks
        .values()
        .filter(|t| t.project == project && t.state == State::Landed)
        .filter(|t| t.title == title || is_regression_title(&t.title, test))
        .map(|t| (t.id.0, t.state_entered_at.0))
        .collect();
    v.sort_by_key(|x| (x.1, x.0));
    v
}

const PROBATION_MARK: &str = " [probation ";

/// The passes counted so far when `reason` is on probation.
pub fn probation_of(reason: &str) -> Option<u32> {
    let rest = reason.rsplit_once(PROBATION_MARK)?.1;
    rest.split('/').next()?.parse().ok()
}

/// `reason` with its probation mark replaced by `passes`/`PROBATION_PASSES`.
pub fn with_probation(reason: &str, passes: u32) -> String {
    format!(
        "{}{PROBATION_MARK}{passes}/{PROBATION_PASSES}]",
        without_probation(reason)
    )
}

/// `reason` without any probation mark.
pub fn without_probation(reason: &str) -> &str {
    match reason.rsplit_once(PROBATION_MARK) {
        Some((head, tail)) if tail.ends_with(']') => head,
        _ => reason,
    }
}

/// `YYYY-MM-DD` of a time in ms (UTC).
pub fn date_of(ms: u64) -> String {
    let days = (ms / DAY_MS) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

/// The reason an automatic quarantine carries (the task that tracks it follows).
pub fn reason(tasks: usize, since_ms: u64) -> String {
    format!("auto: flaky in {tasks} tasks since {}", date_of(since_ms))
}

/// The open fix task of `(suite, test)`: the one `named` by its quarantine, else the oldest
/// open task filed under its title.
pub(crate) fn open_fix<'a>(
    w: &'a mason_engine::World,
    project: ProjectId,
    suite: &str,
    test: &str,
    named: Option<u64>,
) -> Option<&'a Task> {
    let open = |t: &&Task| !t.state.is_terminal();
    if let Some(t) = named.and_then(|n| w.tasks.get(&TaskId(n))).filter(open) {
        return Some(t);
    }
    let title = title(suite, test);
    w.tasks
        .values()
        .filter(open)
        .filter(|t| t.project == project && t.title == title)
        .min_by_key(|t| t.id.0)
}

/// The causes a fix task may name in a `Flake-Cause:` line.
const CAUSES: [&str; 3] = ["race", "test", "outside"];
const CAUSE_TRAILER: &str = "Flake-Cause:";

/// What a fix task's body asks for.
const CAUSE_ASK: &str = "\n\nEnd one commit message with `Flake-Cause: race|test|outside`: `race` \
    (the fault is in the code), `test` (in the test itself, such as a time assumption) or \
    `outside` (the machine, the network or a service).";

/// The cause the commit messages `log` (newest first) name; `unknown` when none is named or
/// the value is not one of [`CAUSES`].
pub fn cause_in(log: &str) -> &'static str {
    log.lines()
        .find_map(|l| l.trim().strip_prefix(CAUSE_TRAILER))
        .and_then(|v| CAUSES.into_iter().find(|c| *c == v.trim()))
        .unwrap_or("unknown")
}

/// The submission of `task` was accepted: when quarantines name it as their fix, keep the cause
/// its own commits (`base..HEAD` in `wt`) name with each. Never refuses anything.
pub fn note_cause(d: &Daemon, task: u64, wt: &Path, base: &str) {
    let mine: Vec<(String, String)> = d
        .store
        .quarantined(now_ms())
        .unwrap_or_default()
        .into_iter()
        .filter(|q| task_in(&q.4) == Some(task))
        .map(|q| (q.0, q.1))
        .collect();
    if mine.is_empty() {
        return;
    }
    let range = format!("{base}..HEAD");
    let log = git::run(wt, &["log", "--no-merges", "--format=%B", &range]).unwrap_or_default();
    let cause = cause_in(&log);
    for (suite, test) in mine {
        if let Err(e) = d.store.set_quarantine_cause(&suite, &test, cause) {
            tracing::warn!(%suite, %test, "flake cause not stored: {e}");
        }
    }
}

fn person_key(task: u64) -> String {
    format!("priority_by_person:{task}")
}

/// A person set the priority of `task`: MASON never changes it again.
pub(crate) fn note_person_priority(store: &Store, task: u64) {
    if let Err(e) = store.edit_meta(&person_key(task), |_| Some("1".into())) {
        tracing::warn!(task, "a person's priority not noted: {e}");
    }
}

/// Raise `task` to `to`. Never lowers one, and never changes one a person set.
fn raise(d: &Arc<Daemon>, task: TaskId, to: Priority) -> bool {
    let Ok(w) = d.world() else { return false };
    let Some(t) = w.tasks.get(&task) else {
        return false;
    };
    // The order of `Priority` is the queue's: the more urgent is the smaller.
    if t.priority <= to
        || !t.state.priority_changeable()
        || d.store.meta(&person_key(task.0)).ok().flatten().is_some()
    {
        return false;
    }
    let done = d
        .emit(EventKind::TrackerEdited {
            task,
            title: t.title.clone(),
            body: t.body.clone(),
            priority: to,
        })
        .is_ok();
    if done {
        d.broker.set_task_priority(task, to as u8);
        tracing::info!(task = task.0, "flaky fix task raised to {to:?}");
    }
    done
}

/// How long a fix task may wait in the queue at normal priority before it is raised.
const QUEUED_TOO_LONG_MS: u64 = 2 * DAY_MS;

/// What is left lying: an automatic quarantine that is not on probation gets a fix task (at
/// high priority) when it has none, and its task still queued at normal priority after 48 hours
/// is raised to high. Called from the sweep.
pub fn raise_lying(d: &Arc<Daemon>, now: u64) {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(w) = d.world() else { return };
    let flakes = d
        .store
        .flaky_since_with_project(now.saturating_sub(QUARANTINE_DAYS * DAY_MS))
        .unwrap_or_default();
    let ledger = d.store.ledger().unwrap_or_default();
    for q in d.store.quarantined(now).unwrap_or_default() {
        let (suite, test, owner, expires, why) = q;
        if owner != OWNER || probation_of(&why).is_some() {
            continue;
        }
        let named = task_in(&why);
        if let Some(t) = named.and_then(|n| w.tasks.get(&TaskId(n))) {
            // A task that is over puts the quarantine on probation ([`lift_landed`]).
            if t.state == State::Queued
                && t.priority == Priority::Normal
                && now.saturating_sub(t.state_entered_at.0) >= QUEUED_TOO_LONG_MS
            {
                raise(d, t.id, Priority::High);
            }
            continue;
        }
        // A quarantine names no project: the one its flakes were seen in, else the one whose
        // definition holds the suite.
        let seen = flakes
            .iter()
            .filter(|r| r.0 == suite && r.1 == test)
            .find_map(|r| d.project_id_by_name(r.4.as_deref()?));
        let project = seen.or_else(|| {
            let row = ledger.iter().find(|r| r.suite == suite && r.test == test)?;
            d.projects()
                .iter()
                .find(|(pid, p)| crate::known_red_view::belongs(d, &w, **pid, &p.id, row))
                .map(|(pid, _)| *pid)
        });
        let Some(project) = project else { continue };
        let base = strip_task(&why).to_string();
        let none = BTreeSet::new();
        let filed = file_once(d, project, &suite, &test, &base, &[], &none, Priority::High);
        let Some(task) = filed else { continue };
        let reason = format!("{base}; task #{}", task.0);
        let _ = d.store.put_flaky_quarantine(
            &suite,
            &test,
            OWNER,
            expires,
            &reason,
            "it had no fix task",
            now,
        );
    }
}

/// What the check at the base has seen of one quarantined test that is not on probation.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct BaseChecks {
    /// The base commits it was run at.
    checked: Vec<String>,
    /// The base commit it failed at since it last passed; empty when none.
    failed: String,
}

/// The base commits kept as checked.
const CHECKED_KEPT: usize = 50;

fn checks_key(suite: &str, test: &str) -> String {
    format!("flake_base:{suite}\u{1f}{test}")
}

fn edit_checks(store: &Store, suite: &str, test: &str, edit: impl FnOnce(&mut BaseChecks)) {
    let key = checks_key(suite, test);
    let old = store.meta(&key).ok().flatten();
    let mut c: BaseChecks = old
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    edit(&mut c);
    if let Ok(new) = serde_json::to_string(&c) {
        if let Err(e) = store.edit_meta(&key, move |_| Some(new)) {
            tracing::warn!(%suite, %test, "base check not noted: {e}");
        }
    }
}

/// Whether `(suite, test)` is to be run at `base`: it is held by an automatic quarantine that is
/// not on probation, is not in the ledger as red at the base, and was not yet checked at this
/// commit. A `true` claims the commit; [`unclaim_base`] gives it back when the run said nothing.
pub fn claim_base_check(store: &Store, suite: &str, test: &str, base: &str, now: u64) -> bool {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let automatic = store
        .quarantined(now)
        .unwrap_or_default()
        .iter()
        .any(|q| q.0 == suite && q.1 == test && q.2 == OWNER && probation_of(&q.4).is_none());
    let rerun = format!("{}~ledger", crate::baselift::base_suite(suite));
    let red = store.ledger().unwrap_or_default().iter().any(|r| {
        r.source == "base"
            && r.expires_at > now
            && r.test == test
            && (r.suite == suite || r.suite == rerun)
    });
    if !automatic || red {
        return false;
    }
    let mut claimed = false;
    edit_checks(store, suite, test, |c| {
        if !c.checked.iter().any(|b| b == base) {
            c.checked.push(base.to_string());
            let over = c.checked.len().saturating_sub(CHECKED_KEPT);
            c.checked.drain(..over);
            claimed = true;
        }
    });
    claimed
}

/// The run at `base` said nothing of the test: it may be checked there again.
pub fn unclaim_base(store: &Store, suite: &str, test: &str, base: &str) {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    edit_checks(store, suite, test, |c| c.checked.retain(|b| b != base));
}

/// The claimed check of `test` at `base` answered: `error` is how it failed there, `None` when it
/// passed. Failing at two base commits with no pass between them it is no longer just flaky: it
/// is entered in the ledger as red at the base, beside its quarantine, and its fix task becomes
/// urgent (one is filed if none is open).
pub fn base_checked(
    d: &Arc<Daemon>,
    project: ProjectId,
    suite: &str,
    test: &str,
    base: &str,
    error: Option<&str>,
) {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut first = String::new();
    edit_checks(&d.store, suite, test, |c| match error {
        None => c.failed.clear(),
        Some(_) if c.failed.is_empty() => c.failed = base.to_string(),
        Some(_) if c.failed != base => first = std::mem::take(&mut c.failed),
        Some(_) => {}
    });
    let Some(error) = error.filter(|_| !first.is_empty()) else {
        return;
    };
    let now = now_ms();
    let Some(name) = d.project(project).map(|p| p.id.clone()) else {
        return;
    };
    let Some(row) = d
        .store
        .quarantined(now)
        .unwrap_or_default()
        .into_iter()
        .find(|q| q.0 == suite && q.1 == test && q.2 == OWNER)
    else {
        return;
    };
    let ledger = format!("{}~ledger", crate::baselift::base_suite(suite));
    let _ = d.store.ledger_lift(&ledger, &[test.to_string()]);
    let _ = d.store.ledger_seen_red_with(
        &ledger,
        test,
        "base",
        &first,
        now,
        error,
        &name,
        now.saturating_add(crate::knownred::AUTO_ENTRY_DAYS * DAY_MS),
    );
    let said = format!(
        "This test no longer just flakes: it failed the run and its rerun, and failed alone at \
         the base commits {} and {} with no pass between them. It is now in the known-red ledger. \
         Error at the base: {error}",
        crate::basecheck::short(&first),
        crate::basecheck::short(base)
    );
    let named = task_in(&row.4);
    let open = d
        .world()
        .ok()
        .and_then(|w| open_fix(&w, project, suite, test, named).map(|t| t.id));
    let task = match open {
        Some(t) => {
            raise(d, t, Priority::Urgent);
            crate::ownernotes::append_as(
                &d.task_dir(t),
                now,
                crate::ownernotes::NOTE_STEP,
                &said,
                "reporter",
                "mason",
            );
            Some(t)
        }
        None => {
            let body = format!(
                "`{test}` of suite `{suite}` is quarantined as flaky. {said}\n\nFix the test or \
                 the code under it. Until this task lands the test stays quarantined; this task's \
                 own runs are not excused for it.{CAUSE_ASK}\n\nFiled by the automatic \
                 quarantine."
            );
            file(d, project, title(suite, test), body, Priority::Urgent)
        }
    };
    let Some(task) = task else { return };
    let _ = d.store.ledger_set_fix(&ledger, test, task.0);
    if named != Some(task.0) {
        let reason = format!("{}; task #{}", strip_task(&row.4), task.0);
        let _ = d.store.put_flaky_quarantine(
            suite,
            test,
            OWNER,
            row.3,
            &reason,
            "red at the base",
            now,
        );
    }
    tracing::info!(%suite, %test, "flaky test red at two bases: entered as red at the base");
}

/// File a task of the automatic quarantine.
fn file(
    d: &Arc<Daemon>,
    project: ProjectId,
    title: String,
    body: String,
    priority: Priority,
) -> Option<TaskId> {
    let a = d
        .emit(EventKind::TaskFiled {
            project,
            title,
            body,
            priority,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .ok()?;
    a.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(*task),
        _ => None,
    })
}

/// The title of the task filed for a flake.
pub fn title(suite: &str, test: &str) -> String {
    format!("flaky: {suite} {test}")
}

/// The title of the task filed when the fix `fix` of `test` left it red at `base`.
pub fn regression_title(test: &str, base: &str, fix: u64) -> String {
    let short = base.get(..10).unwrap_or(base);
    format!("{test} fails on {short}{REGRESSION_MARK}{fix}")
}

const REGRESSION_MARK: &str = " after the fix in #";

/// Whether `title` is a [`regression_title`] of `test`, after any fix and at any base.
fn is_regression_title(title: &str, test: &str) -> bool {
    title
        .strip_prefix(test)
        .and_then(|rest| rest.strip_prefix(" fails on "))
        .is_some_and(|rest| rest.contains(REGRESSION_MARK))
}

/// `(task, test)` of `suite`: the task an automatic quarantine names, and the fix task of each
/// ledger entry (its `~ledger` re-run's too).
fn filed_to_fix(store: &Store, suite: &str, now: u64) -> Vec<(u64, String)> {
    let rerun = format!("{suite}~ledger");
    let mut v: Vec<(u64, String)> = store
        .quarantined(now)
        .unwrap_or_default()
        .into_iter()
        .filter(|q| q.0 == suite && q.2 == OWNER)
        .filter_map(|q| Some((task_in(&q.4)?, q.1)))
        .collect();
    v.extend(
        store
            .ledger()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.suite == suite || r.suite == rerun)
            .filter_map(|r| Some((r.fix_task?, r.test))),
    );
    v
}

/// The tests of `suite` that one of `tasks` was filed to fix: nothing excuses them in a run that
/// judges that task's change.
pub fn fixed_by(store: &Store, suite: &str, tasks: &[u64], now: u64) -> Vec<String> {
    filed_to_fix(store, suite, now)
        .into_iter()
        .filter(|f| tasks.contains(&f.0))
        .map(|f| f.1)
        .collect()
}

/// [`fixed_by`] for the run over the checkout `tree`: the step's own `task`, and every task in
/// landing whose branch the checked-out commit holds. A run of the base alone holds none.
pub fn under_judgement(
    d: &Daemon,
    project: &str,
    suite: &str,
    task: Option<u64>,
    repo: &Path,
    tree: &Path,
) -> Vec<String> {
    let filed = filed_to_fix(&d.store, suite, now_ms());
    if filed.is_empty() {
        return vec![];
    }
    let p = d.project_id_by_name(project).and_then(|id| d.project(id));
    let world = d.world().ok();
    let head = git::run(tree, &["rev-parse", "HEAD"])
        .map(|h| h.trim().to_string())
        .ok();
    let mut tasks: Vec<u64> = task.into_iter().collect();
    if let (Some(p), Some(world), Some(head)) = (p, world, head) {
        tasks.extend(filed.iter().map(|f| f.0).filter(|n| {
            world
                .tasks
                .get(&TaskId(*n))
                .is_some_and(|t| t.state == State::Landing)
                && git::run(
                    repo,
                    &["rev-parse", &format!("{}^{{commit}}", p.branch(*n))],
                )
                .is_ok_and(|tip| crate::anc::is_ancestor(repo, tip.trim(), &head))
        }));
    }
    filed
        .into_iter()
        .filter(|f| tasks.contains(&f.0))
        .map(|f| f.1)
        .collect()
}

/// The fix task of `(suite, test)` when its automatic quarantine is on probation.
pub fn fix_on_probation(store: &Store, suite: &str, test: &str, now: u64) -> Option<u64> {
    store
        .quarantined(now)
        .unwrap_or_default()
        .into_iter()
        .find(|q| q.0 == suite && q.1 == test && q.2 == OWNER && probation_of(&q.4).is_some())
        .and_then(|q| task_in(&q.4))
}

/// A test on probation that failed again at a base holding its fix.
pub struct Regression<'a> {
    pub suite: &'a str,
    pub test: &'a str,
    /// The base it failed at.
    pub base: &'a str,
    /// The fix task, and the commit that merged it.
    pub fix: u64,
    pub merge: &'a str,
    /// How it failed at the base.
    pub error: &'a str,
}

/// Enter the test in the ledger as red at the base, file one task that names the fix, and keep
/// the quarantine, pointing at that task, off probation until it lands. Does nothing once the
/// quarantine no longer is on probation for that fix: the first sighting did it all.
pub fn regressed(d: &Arc<Daemon>, project: ProjectId, r: &Regression) {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = now_ms();
    if fix_on_probation(&d.store, r.suite, r.test, now) != Some(r.fix) {
        return;
    }
    let Some(name) = d.project(project).map(|p| p.id.clone()) else {
        return;
    };
    let Some(row) = d
        .store
        .quarantined(now)
        .unwrap_or_default()
        .into_iter()
        .find(|q| q.0 == r.suite && q.1 == r.test)
    else {
        return;
    };
    // The quarantine holds the suite's own name, so the base entry goes beside it.
    let ledger = format!("{}~ledger", r.suite);
    // An older entry would keep its own `first_base`.
    let _ = d.store.ledger_lift(&ledger, &[r.test.to_string()]);
    let _ = d.store.ledger_seen_red_with(
        &ledger,
        r.test,
        "base",
        r.base,
        now,
        r.error,
        &name,
        now.saturating_add(crate::knownred::AUTO_ENTRY_DAYS * DAY_MS),
    );
    let tail = format!("{REGRESSION_MARK}{}", r.fix);
    let open = d.world().ok().and_then(|w| {
        w.tasks
            .values()
            .filter(|t| t.project == project && !t.state.is_terminal())
            .find(|t| is_regression_title(&t.title, r.test) && t.title.ends_with(&tail))
            .map(|t| t.id)
    });
    let task = open.or_else(|| {
        let body = format!(
            "`{test}` of suite `{suite}` fails on the base {base}, on a rerun too. It was \
             quarantined as flaky and on probation after its fix #{fix} landed (merge {merge}). \
             The fix did not hold: the test now fails at a base that contains it.\n\nRead what \
             the merge changed (`git show -m --first-parent {merge}`) and fix the test or the code \
             under it. Until this task lands the test stays quarantined and in the known-red \
             ledger; this task's own runs are not excused for it.\n\nError at the base: \
             {error}{CAUSE_ASK}\n\nFiled by the automatic quarantine.",
            test = r.test,
            suite = r.suite,
            base = r.base,
            fix = r.fix,
            merge = r.merge,
            error = r.error,
        );
        file(
            d,
            project,
            regression_title(r.test, r.base, r.fix),
            body,
            Priority::Urgent,
        )
    });
    let Some(task) = task else { return };
    let _ = d.store.ledger_set_fix(&ledger, r.test, task.0);
    let reason = format!(
        "{}; task #{}",
        strip_task(without_probation(&row.4)),
        task.0
    );
    let _ = d.store.put_flaky_quarantine(
        r.suite,
        r.test,
        OWNER,
        now + QUARANTINE_DAYS * DAY_MS,
        &reason,
        &format!("the fix did not hold: #{} left it red at the base", r.fix),
        now,
    );
    tracing::info!(suite = %r.suite, test = %r.test, "red at the base after its fix: {reason}");
}

/// The task number at the end of an automatic quarantine's reason (`; task #12`).
pub fn task_in(reason: &str) -> Option<u64> {
    reason
        .rsplit_once("; task #")?
        .1
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// The task a flake seen in a run for landing batch `batch` is recorded under, so that the batch
/// is one sighting however many rounds, reruns or post-land runs it takes, and three batches are
/// three. The first caller settles it: `first` (the batch's first active member as it first
/// verifies), else the first task the batch was formed with. Kept in the store, so a restart
/// and the batch's post-land run give the same answer. `None`: the batch has no task (a revert's
/// row, or an unknown batch).
pub fn batch_flake_task(store: &Store, batch: u64, first: Option<TaskId>) -> Option<TaskId> {
    let key = format!("batch_flake_task:{batch}");
    let kept = || store.meta(&key).ok().flatten()?.parse().ok().map(TaskId);
    if let Some(t) = kept() {
        return Some(t);
    }
    let formed = || {
        let row = store.batch(batch).ok().flatten()?;
        let id = row.tasks.split(',').next()?.trim().trim_start_matches('#');
        id.parse().ok().map(TaskId)
    };
    let pick = first.or_else(formed)?;
    let _ = store.edit_meta(&key, move |old| old.is_none().then(|| pick.0.to_string()));
    kept().or(Some(pick))
}

/// Called after flakes were recorded for `tests` of `scope` (a suite, or a test step's name):
/// quarantines each one that has reached the threshold.
pub fn consider(d: &Arc<Daemon>, project: ProjectId, scope: &str, tests: &[String]) {
    let fixes: Vec<Vec<(u64, u64)>> = tests
        .iter()
        .map(|t| landed_fixes(d, project, scope, t))
        .collect();
    consider_at(d, project, scope, tests, now_ms(), &fixes);
}

/// When task `n` was canceled, if it is.
fn canceled_at(d: &Daemon, n: u64) -> Option<u64> {
    let w = d.world().ok()?;
    w.tasks
        .get(&TaskId(n))
        .filter(|t| t.state == State::Canceled)
        .map(|t| t.state_entered_at.0)
}

/// `consider` at a given time, with the landed fix tasks of each test (`(task, landed_at_ms)`).
pub fn consider_at(
    d: &Arc<Daemon>,
    project: ProjectId,
    scope: &str,
    tests: &[String],
    now: u64,
    fixes: &[Vec<(u64, u64)>],
) {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(rows) = d
        .store
        .flaky_tasks_since(now.saturating_sub(WINDOW_DAYS * DAY_MS))
    else {
        return;
    };
    let base_rows = d
        .store
        .base_flaky_since(now.saturating_sub(WINDOW_DAYS * DAY_MS))
        .unwrap_or_default();
    let own_rows = d
        .store
        .own_flaky_since(now.saturating_sub(WINDOW_DAYS * DAY_MS))
        .unwrap_or_default();
    let active = d.store.quarantined(now).unwrap_or_default();
    let project_name = d.project(project).map(|p| p.id.clone()).unwrap_or_default();
    let suite = d.current_def(project).testing.suite(scope).cloned();
    let listed = crate::runs_alone::listed(&d.store, &project_name, scope);
    for (i, test) in tests.iter().enumerate() {
        // On the runs-alone list already: it flaked again, so its passes start over.
        if listed.contains(test) {
            crate::runs_alone::add(&d.store, &project_name, scope, test, now);
            continue;
        }
        let prior = fixes.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let active_one = active.iter().find(|q| q.0 == scope && &q.1 == test);
        // On probation after a canceled fix: only flakes after the cancel count against it.
        let canceled_at = active_one
            .filter(|q| q.2 == OWNER && probation_of(&q.4).is_some())
            .and_then(|q| canceled_at(d, task_in(&q.4)?));
        let fixed_at = prior
            .iter()
            .map(|f| f.1)
            .chain(canceled_at)
            .max()
            .unwrap_or(0);
        let (tasks, first) = flaked_after(&rows, scope, test, now, fixed_at);
        // A flake at the base counts as one task for each commit it was seen at (#4448).
        let at_base = base_flaked_after(&base_rows, scope, test, now, fixed_at);
        let commits: Vec<&str> = at_base.0.iter().map(String::as_str).collect();
        let count = tasks.len() + commits.len();
        let first = first.into_iter().chain(at_base.1).min();
        if let Some(q) = active_one {
            // A flake during probation: the fix did not hold. Keep the quarantine, send the
            // test back as a task that names the earlier fix.
            if q.2 == OWNER && probation_of(&q.4).is_some() && count > 0 {
                let base = without_probation(&q.4).to_string();
                let priority = filing_priority(prior);
                let task = file_once(d, project, scope, test, &base, prior, &tasks, priority);
                let reason = match task {
                    Some(t) => format!("{}; task #{}", strip_task(&base), t.0),
                    None => base,
                };
                let _ = d.store.put_flaky_quarantine(
                    scope,
                    test,
                    OWNER,
                    now + QUARANTINE_DAYS * DAY_MS,
                    &reason,
                    "the fix did not hold: flaked during probation",
                    now,
                );
                tracing::info!(%scope, %test, "flaked on probation: {reason}");
            }
            continue;
        }
        let Some(first) = first.filter(|_| count >= MIN_TASKS) else {
            continue;
        };
        // The first flake was on the change that made the test flaky: the test is that change's
        // doing, not a long-standing flake that others met. Never quarantined for it (#2390).
        if let Some(own_first) = own_flaky_first(&own_rows, scope, test).filter(|o| *o <= first) {
            tracing::info!(%scope, %test, "first flaked on its own change: not quarantined");
            file_own_attention(d, project, scope, test, own_first, &tasks);
            continue;
        }
        // A name no run of the suite has ever passed is a parser's mistake, not a test.
        if !d.store.seen_passing(scope, test).unwrap_or(false) {
            tracing::info!(%scope, %test, "flaky in {count} tasks, but never seen passing: not quarantined");
            continue;
        }
        // Each sighting is a red that passed when run again by name: in a cargo suite it runs
        // alone from now on instead, still deciding the run (decision 4786).
        if suite
            .as_ref()
            .is_some_and(|s| crate::runs_alone::can_run_alone(s, test))
        {
            crate::runs_alone::add(&d.store, &project_name, scope, test, now);
            tracing::info!(%scope, %test, "flaky in {count} tasks: runs alone from now on");
            continue;
        }
        let q = Quarantine {
            suite: scope.into(),
            test: test.clone(),
            owner: OWNER.into(),
            expires_at_ms: now + QUARANTINE_DAYS * DAY_MS,
            reason: reason(count, first),
        };
        if let Err(e) = check_quarantine(&q, now, 30) {
            tracing::warn!(%scope, %test, "automatic quarantine refused: {e}");
            continue;
        }
        let priority = filing_priority(prior);
        let task = file_once(d, project, scope, test, &q.reason, prior, &tasks, priority);
        let full = match task {
            Some(t) => format!("{}; task #{}", q.reason, t.0),
            None => q.reason.clone(),
        };
        let seen: Vec<String> = tasks
            .iter()
            .map(|t| format!("#{t}"))
            .chain(
                commits
                    .iter()
                    .map(|c| format!("base {}", crate::basecheck::short(c))),
            )
            .collect();
        let note = format!(
            "flaked in tasks {}; first on {}",
            seen.join(", "),
            date_of(first)
        );
        let _ =
            d.store
                .put_flaky_quarantine(scope, test, OWNER, q.expires_at_ms, &full, &note, now);
        tracing::info!(%scope, %test, "quarantined for {QUARANTINE_DAYS} days: {full}");
    }
}

/// When `(suite, test)` first flaked on its own task's change, from `own` rows
/// `(suite, test, at_ms)`; `None` if it never did.
pub fn own_flaky_first(own: &[(String, String, u64)], suite: &str, test: &str) -> Option<u64> {
    own.iter()
        .filter(|r| r.0 == suite && r.1 == test)
        .map(|r| r.2)
        .min()
}

/// The title of the proposed task that says a test flaked on the change that made it flaky.
pub fn own_title(suite: &str, test: &str) -> String {
    format!("flaky on its own change: {suite} {test}")
}

/// File (once while one is open) a proposed task for a test that flaked in `tasks` but first on
/// its own task's change: nothing quarantines it, a person decides.
fn file_own_attention(
    d: &Arc<Daemon>,
    project: ProjectId,
    suite: &str,
    test: &str,
    first: u64,
    tasks: &BTreeSet<u64>,
) {
    let title = own_title(suite, test);
    if let Ok(w) = d.world() {
        if w.tasks
            .values()
            .any(|t| t.project == project && !t.state.is_terminal() && t.title == title)
        {
            return;
        }
    }
    let list = tasks
        .iter()
        .map(|t| format!("#{t}"))
        .collect::<Vec<_>>()
        .join(", ");
    let body = format!(
        "`{test}` of suite `{suite}` flaked in tasks {list}, but its first flake (on {}) was in the \
         task whose change added, changed or selected it. A test that flakes on the change that \
         made it flaky is that change's bug, so it is not quarantined automatically: it still \
         decides test steps. Find out whether the test or the code under it is racy.\n\nFiled by \
         the automatic quarantine.",
        date_of(first)
    );
    let _ = d.emit(EventKind::TaskFiled {
        project,
        title,
        body,
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: false,
        proposed: true,
        blockers: vec![],
        not_before: None,
    });
}

/// `reason` without its `; task #N` tail.
fn strip_task(reason: &str) -> &str {
    reason.rsplit_once("; task #").map_or(reason, |x| x.0)
}

/// High when an earlier fix did not hold, else normal.
fn filing_priority(prior: &[(u64, u64)]) -> Priority {
    if prior.is_empty() {
        Priority::Normal
    } else {
        Priority::High
    }
}

/// The open task for this flake, or a new one at `priority`. When fix tasks of this test had
/// landed, the body names them and says they did not hold.
#[allow(clippy::too_many_arguments)]
fn file_once(
    d: &Arc<Daemon>,
    project: ProjectId,
    suite: &str,
    test: &str,
    why: &str,
    prior: &[(u64, u64)],
    since_fix: &BTreeSet<u64>,
    priority: Priority,
) -> Option<TaskId> {
    let title = title(suite, test);
    if let Ok(w) = d.world() {
        let mut open: Vec<TaskId> = w
            .tasks
            .values()
            .filter(|t| t.project == project && !t.state.is_terminal() && t.title == title)
            .map(|t| t.id)
            .collect();
        open.sort_by_key(|t| t.0);
        if let Some(t) = open.first() {
            return Some(*t);
        }
    }
    let body = if prior.is_empty() {
        format!(
            "`{test}` of suite `{suite}` flaked in tasks that did not touch it ({why}; a flake seen \
             while landing is listed under one task of its batch). It is \
             quarantined for {QUARANTINE_DAYS} days: it still runs and is reported, but it no longer \
             decides a test step. Find why it flakes and fix it; once this task has landed the \
             quarantine stays on probation until the test has passed in {PROBATION_PASSES} later \
             runs.\n\nFiled by the automatic quarantine."
        )
    } else {
        let fixes = prior
            .iter()
            .map(|(t, at)| format!("#{t} (landed {})", date_of(*at)))
            .collect::<Vec<_>>()
            .join(", ");
        let flakes = since_fix
            .iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "`{test}` of suite `{suite}` flaked again after an earlier fix landed ({why}). The \
             earlier fix did not hold. Earlier fix tasks: {fixes}. Flakes since the last one, in \
             tasks: {flakes} (a landing batch's flake is listed under one of its tasks). Read what those tasks changed (`git log --merges --grep` for their \
             branch names `mason/mason/t<N>`) and find what they missed, rather than starting \
             again. The test stays quarantined (it still runs and is reported, but does not \
             decide a test step) and goes on probation again when this task lands.\n\nFiled by \
             the automatic quarantine."
        )
    };
    file(d, project, title, format!("{body}{CAUSE_ASK}"), priority)
}

/// Whether a fix task in `state` will change nothing more: it landed, or was canceled (the passes
/// on probation are then the only proof).
pub fn fix_is_over(state: State) -> bool {
    matches!(state, State::Landed | State::Canceled)
}

/// The automatic quarantines (`(suite, test, owner, expires, reason)`) whose task is over and
/// that are not on probation yet.
pub fn to_probation(
    quarantined: &[(String, String, String, u64, String)],
    landed: impl Fn(u64) -> bool,
) -> Vec<(String, String)> {
    quarantined
        .iter()
        .filter(|q| q.2 == OWNER && probation_of(&q.4).is_none())
        .filter(|q| task_in(&q.4).is_some_and(&landed))
        .map(|q| (q.0.clone(), q.1.clone()))
        .collect()
}

/// Put the automatic quarantines whose task has landed or was canceled on probation. Called from
/// the sweep.
pub fn lift_landed(d: &Arc<Daemon>) {
    let Ok(w) = d.world() else { return };
    start_probation(d, now_ms(), |t| {
        w.tasks
            .get(&TaskId(t))
            .is_some_and(|t| fix_is_over(t.state))
    });
}

/// `lift_landed` at a given time, with `landed` saying whether a task landed.
pub fn start_probation(d: &Arc<Daemon>, now: u64, landed: impl Fn(u64) -> bool) {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let q = d.store.quarantined(now).unwrap_or_default();
    for (suite, test) in to_probation(&q, landed) {
        let Some(row) = q.iter().find(|r| r.0 == suite && r.1 == test) else {
            continue;
        };
        let _ = d.store.put_flaky_quarantine(
            &suite,
            &test,
            OWNER,
            now + QUARANTINE_DAYS * DAY_MS,
            &with_probation(&row.4, 0),
            "its fix task is over: on probation until it has passed in later runs",
            now,
        );
        tracing::info!(%suite, %test, "fix task over: quarantine on probation for {PROBATION_PASSES} passes");
    }
}

/// `names` of `scope` passed in a green run: count it for each test on probation, and lift the
/// quarantine of those that reached `PROBATION_PASSES`. Called where passing runs are noted.
pub fn count_passes(d: &Arc<Daemon>, scope: &str, names: &[String], now: u64) {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    for q in d.store.quarantined(now).unwrap_or_default() {
        if q.0 != scope || q.2 != OWNER || !names.contains(&q.1) {
            continue;
        }
        if d.store
            .meta(&checks_key(&q.0, &q.1))
            .ok()
            .flatten()
            .is_some()
        {
            edit_checks(&d.store, &q.0, &q.1, |c| c.failed.clear());
        }
        let Some(n) = probation_of(&q.4) else {
            continue;
        };
        if n + 1 >= PROBATION_PASSES {
            let _ = d.store.remove_quarantine(&q.0, &q.1);
            tracing::info!(suite = %q.0, test = %q.1, "quarantine lifted: passed {PROBATION_PASSES} runs on probation after its fix");
        } else {
            let _ = d.store.put_flaky_quarantine(
                &q.0,
                &q.1,
                OWNER,
                q.3,
                &with_probation(&q.4, n + 1),
                "on probation after its fix",
                now,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(suite: &str, test: &str, task: u64, at: u64) -> (String, String, u64, u64) {
        (suite.into(), test.into(), task, at)
    }

    #[test]
    fn three_distinct_tasks_within_seven_days_reach_the_threshold_and_one_task_flaking_three_times_does_not(
    ) {
        let now = 100 * DAY_MS;
        let rows = vec![
            row("s", "a", 1, now - DAY_MS),
            row("s", "a", 2, now - 2 * DAY_MS),
            row("s", "a", 3, now - 6 * DAY_MS),
            // The same task three times, and a record that is too old.
            row("s", "b", 7, now - DAY_MS),
            row("s", "b", 7, now - DAY_MS),
            row("s", "b", 7, now - 2 * DAY_MS),
            row("s", "c", 1, now - 8 * DAY_MS),
            row("s", "c", 2, now - DAY_MS),
            row("s", "c", 3, now - DAY_MS),
            // Another suite's test of the same name.
            row("t", "a", 9, now - DAY_MS),
        ];
        let (tasks, first) = flaked_in(&rows, "s", "a", now);
        assert_eq!(tasks.len(), 3);
        assert_eq!(first, Some(now - 6 * DAY_MS));
        assert_eq!(flaked_in(&rows, "s", "b", now).0.len(), 1);
        assert_eq!(
            flaked_in(&rows, "s", "c", now).0.len(),
            2,
            "the old one is out of the window"
        );
    }

    #[test]
    fn the_reason_names_the_count_and_the_first_date_and_the_task_is_read_back() {
        let r = reason(3, 20_040 * DAY_MS);
        assert_eq!(r, "auto: flaky in 3 tasks since 2024-11-13");
        assert_eq!(task_in(&format!("{r}; task #42")), Some(42));
        assert_eq!(task_in(&r), None);
        assert_eq!(
            title("cargo-workspace", "a::b"),
            "flaky: cargo-workspace a::b"
        );
    }

    #[test]
    fn a_quarantine_goes_on_probation_when_its_task_has_landed_and_only_an_automatic_one() {
        let q = |owner: &str, why: &str| {
            (
                "s".to_string(),
                "t".to_string(),
                owner.to_string(),
                1,
                why.to_string(),
            )
        };
        let landed = |n: u64| n == 5;
        assert_eq!(
            to_probation(
                &[q(
                    "mason",
                    "auto: flaky in 3 tasks since 2026-11-01; task #5"
                )],
                landed
            )
            .len(),
            1
        );
        assert!(to_probation(
            &[q(
                "mason",
                "auto: flaky in 3 tasks since 2026-11-01; task #6"
            )],
            landed
        )
        .is_empty());
        // The owner's own quarantine, even if it names a landed task, stays.
        assert!(to_probation(&[q("brian", "fixed by; task #5")], landed).is_empty());
        assert!(to_probation(
            &[q("mason", "auto: flaky in 3 tasks since 2026-11-01")],
            landed
        )
        .is_empty());
        // A canceled task is over too; one still open is not.
        let by_state = |n: u64| {
            fix_is_over(match n {
                5 => State::Canceled,
                _ => State::Developing,
            })
        };
        let auto = |n: u64| {
            q(
                "mason",
                &format!("auto: flaky in 3 tasks since 2026-11-01; task #{n}"),
            )
        };
        assert_eq!(to_probation(&[auto(5), auto(6)], by_state).len(), 1);
    }

    #[test]
    fn the_automatic_quarantine_is_one_the_gate_accepts() {
        let now = 1_000 * DAY_MS;
        let q = Quarantine {
            suite: "s".into(),
            test: "t".into(),
            owner: OWNER.into(),
            expires_at_ms: now + QUARANTINE_DAYS * DAY_MS,
            reason: reason(3, now),
        };
        assert!(check_quarantine(&q, now, 30).is_ok());
    }

    #[test]
    fn flakes_before_a_landed_fix_do_not_count_toward_the_threshold() {
        let now = 100 * DAY_MS;
        let rows = vec![
            row("s", "a", 1, now - 5 * DAY_MS),
            row("s", "a", 2, now - 4 * DAY_MS),
            row("s", "a", 3, now - DAY_MS),
        ];
        let fixed = now - 2 * DAY_MS;
        let (tasks, first) = flaked_after(&rows, "s", "a", now, fixed);
        assert_eq!(tasks.len(), 1);
        assert_eq!(first, Some(now - DAY_MS));
        assert_eq!(flaked_after(&rows, "s", "a", now, 0).0.len(), 3);
    }

    #[test]
    fn the_probation_mark_is_read_written_and_stripped_without_hiding_the_task() {
        let base = "auto: flaky in 3 tasks since 2026-11-01; task #5";
        assert_eq!(probation_of(base), None);
        let p = with_probation(base, 7);
        assert_eq!(probation_of(&p), Some(7));
        assert_eq!(task_in(&p), Some(5));
        assert_eq!(without_probation(&p), base);
        assert_eq!(probation_of(&with_probation(&p, 8)), Some(8));
        // Already on probation: not put there again.
        let q = |why: &str| ("s".into(), "t".into(), "mason".into(), 1, why.to_string());
        assert!(to_probation(&[q(&p)], |_| true).is_empty());
        assert_eq!(to_probation(&[q(base)], |_| true).len(), 1);
    }
}
