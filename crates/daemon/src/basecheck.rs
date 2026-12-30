// SPDX-License-Identifier: GPL-3.0-or-later

//! A red on the command path that also fails at the merge base (s177, decision 0172).
//!
//! A test step that runs a plain `command` (not suites) has no baseline. When a test failed
//! on every run, including the targeted rerun, the same tests are run at the merge base,
//! once per (base commit, command, test set), in a throwaway worktree. A failure is excused
//! per test (s281): each test that failed on every run and also fails there is not this
//! change's; the others are. One task, "<test> fails on <base>", is filed for the base; a test already named
//! by an open task or an open tracker issue files nothing, and the excuse points at it.
//!
//! The base results share the `baselines` table with the suites path (keyed by a hash of
//! the command in place of a suite name) and the repository lock; `suites.rs` is untouched.

use crate::jobs::{pty_wrap, step_env_pairs, Ctx};
use mason_core::*;
use mason_landing::git;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// One base run at a time for each (project, base commit, command), and one filing at a time: a
/// second task with the same key waits, then finds the first one's result (or the first one's fix
/// task). Runs of other keys go on beside it (s1780, decision 1770).
pub(crate) static BASE_RUNS: BaseRuns = BaseRuns::new();
pub(crate) static FILING: Mutex<()> = Mutex::new(());

/// The base-run locks, one for each key. A lock nobody holds or waits for is dropped the next time
/// a lock is asked for.
#[derive(Default)]
pub struct BaseRuns {
    locks: Mutex<std::collections::BTreeMap<String, Arc<BaseRunLock>>>,
}

impl BaseRuns {
    pub const fn new() -> Self {
        BaseRuns {
            locks: Mutex::new(std::collections::BTreeMap::new()),
        }
    }

    /// The lock of `key` (see [`run_key`]).
    pub fn lock_for(&self, key: &str) -> Arc<BaseRunLock> {
        let mut m = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, l| Arc::strong_count(l) > 1);
        m.entry(key.to_string())
            .or_insert_with(|| Arc::new(BaseRunLock::new()))
            .clone()
    }

    /// Who holds a base run now, by key.
    pub fn holders(&self) -> Vec<(String, BaseHolder)> {
        let m = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        m.iter()
            .filter_map(|(k, l)| l.holder().map(|h| (k.clone(), h)))
            .collect()
    }
}

/// What one base run is of: the project, the base commit and the command (with its build). Two
/// tasks with the same key share one run and its cached result; different keys do not wait for each
/// other.
pub fn run_key(project: &str, base: &str, command_key: &str) -> String {
    format!("{project}\n{base}\n{command_key}")
}

/// The base runs that were stopped at their time limit (key: see [`run_key`]). Such a run gave no
/// result, so nothing is cached; the next task with the same key skips the run instead of starting
/// the same one again. The key has the base commit in it: once the base moves the key is new. Kept in
/// memory, so a restarted daemon tries once more.
static OUT_OF_TIME: Mutex<std::collections::BTreeSet<String>> =
    Mutex::new(std::collections::BTreeSet::new());

pub fn note_out_of_time(key: &str) {
    let mut s = OUT_OF_TIME.lock().unwrap_or_else(|e| e.into_inner());
    if s.len() >= 1000 {
        s.clear();
    }
    s.insert(key.to_string());
}

pub fn ran_out_of_time(key: &str) -> bool {
    OUT_OF_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(key)
}

/// How long a task waiting for another's base run sleeps between looks at whether it is still
/// wanted.
const WAIT_POLL: Duration = Duration::from_millis(200);

/// Who holds the base-run lock: the task, what it runs there, and since when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseHolder {
    pub task: u64,
    /// For example "`cargo-workspace` at 7f5d57d812".
    pub what: String,
    pub since_ms: u64,
}

/// The lock behind "one base run at a time" that also remembers its holder, so a task that
/// has to wait for it can say who it waits for (s536, decision 0529).
#[derive(Default)]
pub struct BaseRunLock {
    lock: Mutex<()>,
    holder: Mutex<Option<BaseHolder>>,
}

/// Held for the length of one base run; clears the holder when dropped.
pub struct BaseRunGuard<'a> {
    owner: &'a BaseRunLock,
    _held: MutexGuard<'a, ()>,
}

impl Drop for BaseRunGuard<'_> {
    // Runs before the fields drop, so the holder is cleared while the lock is still held.
    fn drop(&mut self) {
        *self.owner.holder.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// "Waiting for the base check: #452 is running `cargo-workspace` at 7f5d57d (22 min)".
pub(crate) fn base_wait_text(holder: Option<&BaseHolder>, now_ms: u64) -> String {
    match holder {
        Some(h) => {
            let mins = now_ms.saturating_sub(h.since_ms) / 60_000;
            let age = if mins == 0 {
                "under 1 min".to_string()
            } else {
                format!("{mins} min")
            };
            format!(
                "Waiting for the base check: #{} is running {} ({age})",
                h.task, h.what
            )
        }
        None => "Waiting for the base check: another task is running one (holder unknown)".into(),
    }
}

/// A command shortened to its first line and 60 characters, for a wait text.
pub(crate) fn command_label(cmd: &str) -> String {
    let line = cmd.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(60).collect();
    if out.len() < line.len() {
        out.push_str("...");
    }
    format!("`{out}`")
}

impl BaseRunLock {
    pub const fn new() -> Self {
        BaseRunLock {
            lock: Mutex::new(()),
            holder: Mutex::new(None),
        }
    }

    pub fn holder(&self) -> Option<BaseHolder> {
        self.holder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Take the lock for `task` running `what` (which already names the base). Free: no
    /// callback runs. Held: `on_wait` gets the text and says whether it announced a wait,
    /// then this blocks, and `on_end` runs once the lock is ours if it did.
    pub fn take_with(
        &self,
        task: u64,
        what: &str,
        now_ms: impl Fn() -> u64,
        on_wait: impl FnOnce(String) -> bool,
        on_end: impl FnOnce(),
    ) -> BaseRunGuard<'_> {
        self.take_with_alive(
            task,
            what,
            now_ms,
            on_wait,
            on_end,
            &|| true,
            Duration::ZERO,
        )
        .expect("a wait that is always wanted ends with the lock")
    }

    /// [`BaseRunLock::take_with`] for a task that may stop being wanted while it waits (it left
    /// testing: sent back, canceled, skipped): `alive` is asked every `poll`, and `None` is given
    /// when it says no, with `on_end` run if a wait had been announced.
    #[allow(clippy::too_many_arguments)]
    pub fn take_with_alive(
        &self,
        task: u64,
        what: &str,
        now_ms: impl Fn() -> u64,
        on_wait: impl FnOnce(String) -> bool,
        on_end: impl FnOnce(),
        alive: &dyn Fn() -> bool,
        poll: Duration,
    ) -> Option<BaseRunGuard<'_>> {
        let held = match self.lock.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let text = base_wait_text(self.holder().as_ref(), now_ms());
                let waiting = on_wait(text);
                let got = loop {
                    match self.lock.try_lock() {
                        Ok(g) => break Some(g),
                        Err(TryLockError::Poisoned(e)) => break Some(e.into_inner()),
                        Err(TryLockError::WouldBlock) if !alive() => break None,
                        Err(TryLockError::WouldBlock) => std::thread::sleep(poll),
                    }
                };
                if waiting {
                    on_end();
                }
                got?
            }
        };
        *self.holder.lock().unwrap_or_else(|e| e.into_inner()) = Some(BaseHolder {
            task,
            what: what.to_string(),
            since_ms: now_ms(),
        });
        Some(BaseRunGuard {
            owner: self,
            _held: held,
        })
    }

    /// As `take_with`, announcing a wait through the step's own events (class `base-run`).
    /// `None`: the step's run ended while it waited, so there is no base run to make.
    pub(crate) fn take(&self, c: &Ctx, what: &str) -> Option<BaseRunGuard<'_>> {
        self.take_with_alive(
            c.task.0,
            what,
            crate::daemon::now_ms,
            |text| {
                c.emit(EventKind::WaitStarted {
                    task: c.task,
                    on: text,
                    class: Some("base-run".into()),
                })
            },
            || {
                c.emit(EventKind::WaitEnded { task: c.task });
            },
            &|| step_wanted(c),
            WAIT_POLL,
        )
    }
}

/// Is the step run of `c` still the task's open one, and the daemon still up? A base run for a
/// task that has left testing is ended (decision 1770).
pub(crate) fn step_wanted(c: &Ctx) -> bool {
    c.d.world()
        .map(|w| w.open_run(c.task) == Some(c.run))
        .unwrap_or(true)
        && !c.d.is_shutting_down()
}

/// The name a command's base result is kept under in `baselines.suite`.
pub fn key_of(cmd: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in cmd.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("cmd:{h:016x}")
}

/// The tests that fail at `base` for `key`: from the cache, or by `run` (which gives the
/// failing names, or `None` if it could not tell). A result is worked out once.
pub fn cached_failures(
    store: &mason_store::Store,
    base: &str,
    key: &str,
    run: &mut dyn FnMut() -> Option<Vec<String>>,
) -> Option<Vec<String>> {
    if let Ok(Some((failing, _))) = store.baseline(base, key) {
        return Some(failing);
    }
    let failing = run()?;
    let _ = store.put_baseline(base, key, &failing, &failing, 0, crate::daemon::now_ms());
    Some(failing)
}

/// Every test in `persistent` is in `at_base` (and there is something to excuse).
pub fn all_excused(persistent: &[String], at_base: &[String]) -> bool {
    !persistent.is_empty() && persistent.iter().all(|t| at_base.contains(t))
}

/// Where a fix for a base failure is already tracked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    Task(u64),
    Issue(u64),
}

impl Fix {
    pub fn text(&self) -> String {
        match self {
            Fix::Task(n) => format!("task #{n}"),
            Fix::Issue(n) => format!("issue #{n}"),
        }
    }
}

/// Is `title` the title of a base-failure task for `test`?
pub fn is_fix_title(title: &str, test: &str) -> bool {
    title.contains(test) && title.contains(" fails on ")
}

/// The test class (or file) of a test name: everything before the last `::`, ` > `, `/` or
/// `.`, in that order of preference. `None` for a name with no such part.
pub fn class_of(test: &str) -> Option<String> {
    for sep in ["::", " > ", "/", "."] {
        if let Some((head, tail)) = test.rsplit_once(sep) {
            if !head.is_empty() && !tail.is_empty() {
                return Some(head.to_string());
            }
        }
    }
    None
}

/// The line in a fix task's body that says which class and base it covers.
fn class_marker(class: &str, base: &str) -> String {
    format!("Test class: `{class}` at base `{}`", short(base))
}

/// Does a grouped fix task's body list `test`?
fn lists_test(t: &Task, test: &str) -> bool {
    (t.title.contains(" fail on ") || crate::redfix::signature_of(&t.body).is_some())
        && t.body.contains(&format!("\n- `{test}`\n"))
}

/// Does fix task `t` cover `test` (by its title or its list)?
pub(crate) fn names_test(t: &Task, test: &str) -> bool {
    is_fix_title(&t.title, test) || lists_test(t, test)
}

pub(crate) fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

/// The open task or tracker issue that already covers `test`, if any.
pub(crate) fn existing_fix(c: &Ctx, test: &str) -> Option<Fix> {
    existing_fix_in(&c.d, c.project_id, &c.project.id, test)
}

pub(crate) fn existing_fix_in(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    project: ProjectId,
    project_name: &str,
    test: &str,
) -> Option<Fix> {
    if let Ok(w) = d.world() {
        let mut open: Vec<&Task> = w
            .tasks
            .values()
            .filter(|t| t.project == project && !t.state.is_terminal())
            .filter(|t| is_fix_title(&t.title, test) || lists_test(t, test))
            .collect();
        open.sort_by_key(|t| t.id.0);
        if let Some(t) = open.first() {
            return Some(Fix::Task(t.id.0));
        }
    }
    d.store
        .tracker_items(project_name)
        .unwrap_or_default()
        .into_iter()
        .find(|it| it.open && (it.title.contains(test) || it.body.contains(test)))
        .map(|it| Fix::Issue(it.number))
}

/// What a fix task's exit script must do when the failing suite is the Swift or the Compose
/// client: CI's `exit-scripts` job (Linux) sets `MASON_SKIP_SWIFT` / `MASON_SKIP_COMPOSE`
/// because the clients have jobs of their own, and `scripts/check-exit-guards.sh` fails an
/// exit script that runs `swift` or `gradle` without testing the matching variable.
/// Empty when `text` (the command, step or test name) names neither client.
pub(crate) fn client_guard_note(text: &str) -> String {
    let t = text.to_lowercase();
    let mut out = String::new();
    if t.contains("swift") {
        out.push_str(
            "\n\nExit script: it runs `swift`, so it must start with the skip guard of \
             scripts/exit/s12.sh: print a reason and `exit 0` when `MASON_SKIP_SWIFT` is set, \
             `uname` is not Darwin or `swift` is missing.",
        );
    }
    if t.contains("gradle") || t.contains("compose") || t.contains("kotlin") {
        out.push_str(
            "\n\nExit script: it runs `gradle`, so it must start with the skip guard of \
             scripts/exit/s79.sh: print a reason and `exit 0` when `MASON_SKIP_COMPOSE` is set or \
             `gradle` is missing.",
        );
    }
    out
}

/// Where a base failure was seen: enough to file its fix task.
pub struct Seen<'a> {
    pub project: ProjectId,
    pub project_name: &'a str,
    /// The task whose run found it (0 for none: a landing or deferred run).
    pub task: u64,
    /// The step or suite that ran the test.
    pub step: &'a str,
    pub base: &'a str,
    pub cmd: &'a str,
    pub log_tail: &'a str,
    /// Where a GitHub run found it ("ran on GitHub (...), run <url>"), when it ran there: the
    /// task names the run so the agent can fetch its logs with `fetch_ci` (decision 1450).
    /// Or the base run on a node ("ran on node studio, 3 s"): the task names the node.
    pub run: Option<&'a str>,
    /// A fix task that landed with the test still red: the new task links it.
    pub follows: Option<u64>,
}

/// What the known-red filers remember for the storm brake and the attention list (task 2358).
#[derive(Default)]
pub struct FilerState {
    /// One entry per automatic filing in the last hour: `(key, tests, at_ms)`. The key is
    /// project, filer and base.
    recent: Mutex<Vec<(String, Vec<String>, u64)>>,
    /// Lines for the attention list: `(key, kind, text, at_ms)`. Each exists for a day.
    notes: Mutex<Vec<(String, String, String, u64)>>,
}
const HOUR_MS: u64 = 3_600_000;
const NOTE_MS: u64 = 24 * HOUR_MS;

/// Raise one attention line about the filer, once per key.
pub(crate) fn filer_note(d: &crate::daemon::Daemon, key: &str, kind: &str, text: &str) {
    let now = crate::daemon::now_ms();
    let mut n = d.filer.notes.lock().unwrap_or_else(|e| e.into_inner());
    n.retain(|x| now.saturating_sub(x.3) < NOTE_MS);
    if !n.iter().any(|x| x.0 == key) {
        n.push((key.to_string(), kind.to_string(), text.to_string(), now));
    }
}

/// The filer's attention lines that are still current, as `(key, kind, text)`.
pub fn filer_alerts(d: &crate::daemon::Daemon) -> Vec<(String, String, String)> {
    let now = crate::daemon::now_ms();
    d.filer
        .notes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|x| now.saturating_sub(x.3) < NOTE_MS)
        .map(|x| (x.0.clone(), x.1.clone(), x.2.clone()))
        .collect()
}

/// A name killed at its per-script limit (`s06 (over 900 s)`): `(script, seconds)`.
pub fn over_limit(name: &str) -> Option<(String, String)> {
    let (id, rest) = name.split_once(" (over ")?;
    let secs = rest.strip_suffix(" s)")?;
    if id.is_empty() || secs.is_empty() || !secs.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((id.to_string(), secs.to_string()))
}

/// Is there kept failing output to put in a task? Placeholder text is not output.
pub(crate) fn has_evidence(log_tail: &str) -> bool {
    let t = log_tail.trim();
    !t.is_empty() && !t.starts_with("(none kept")
}

/// Say a known-red task was not filed for want of output: logged, and one attention line.
pub(crate) fn no_evidence(d: &crate::daemon::Daemon, project: &str, base: &str, tests: &[String]) {
    tracing::warn!(project, base, tests = ?tests, "no known-red task filed: no failing output kept");
    filer_note(
        d,
        &format!("knownred-no-output:{project}:{base}"),
        "needs_you",
        &format!(
            "Known-red filer: no task filed for {} at {} in {project}: no failing output was kept",
            tests.join(", "),
            short(base)
        ),
    );
}

fn recent_for(d: &crate::daemon::Daemon, key: &str, now: u64) -> Vec<Vec<String>> {
    let mut r = d.filer.recent.lock().unwrap_or_else(|e| e.into_inner());
    r.retain(|x| now.saturating_sub(x.2) < HOUR_MS);
    r.iter()
        .filter(|x| x.0 == key)
        .map(|x| x.1.clone())
        .collect()
}

/// One automatic filing of `tests` was made (or joined to a storm task).
pub(crate) fn note_filed(d: &crate::daemon::Daemon, key: &str, tests: &[String]) {
    let now = crate::daemon::now_ms();
    d.filer
        .recent
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((key.to_string(), tests.to_vec(), now));
}

pub(crate) fn storm_key(project: ProjectId, filer: &str, base: &str) -> String {
    format!("{}:{filer}:{base}", project.0)
}

/// The storm brake (task 2358): if filing `tests` would take the filer past its limit at this
/// base within an hour, file them (with the ones filed singly in that hour) as one task, or
/// join the one already open. `None`: under the limit, file as usual. A real failure with
/// output is still filed at once while under the limit; only a storm is merged.
#[allow(clippy::too_many_arguments)]
pub(crate) fn storm_task(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    project: ProjectId,
    project_name: &str,
    filer: &str,
    base: &str,
    tests: &[String],
    filings: usize,
    step: &str,
    cmd: &str,
    log_tail: &str,
) -> Option<Fix> {
    let key = storm_key(project, filer, base);
    let now = crate::daemon::now_ms();
    let earlier_filings = recent_for(d, &key, now);
    let limit = d.cfg.filer_storm_limit;
    if earlier_filings.len() + filings <= limit {
        return None;
    }
    let earlier: Vec<String> = earlier_filings.into_iter().flatten().collect();
    let marker = format!("<!-- known-red-storm:{key} -->");
    let open = d.world().ok().and_then(|w| {
        w.tasks
            .values()
            .filter(|t| t.project == project && !t.state.is_terminal() && t.body.contains(&marker))
            .map(|t| t.id.0)
            .min()
    });
    if let Some(n) = open {
        note_filed(d, &key, tests);
        return Some(Fix::Task(n));
    }
    let mut all: Vec<String> = earlier;
    for t in tests {
        if !all.contains(t) {
            all.push(t.clone());
        }
    }
    let lines: Vec<String> = all.iter().map(|t| format!("- `{t}`")).collect();
    let body = format!(
        "{} tests or scripts failed at `{base}` in {project_name} within an hour, more than the \
         limit of {limit} automatic filings, so they are one task instead of one each:\n\n{}\n\n\
         Each fails at the base without any task's change; tasks that hit them are excused until \
         this lands. Names that join this storm after this task was filed are in the known-red \
         ledger with this task as their fix.\n\n{marker}\n{red}\n\nCommand at the base (`{step}`):\n```\n{cmd}\n```\n\n\
         Output tail:\n```\n{log_tail}\n```\n\nFiled by the known-red filer's storm brake ({filer}).",
        all.len(),
        lines.join("\n"),
        red = if filer == "basecheck" {
            crate::redfix::mark_line(&crate::redfix::signature(step, base))
        } else {
            String::new()
        },
    );
    let mut red = crate::incident::Red::new(project, step, base);
    red.names = all.clone();
    red.output = log_tail;
    let mut filed = false;
    let task = crate::incident::report(
        d,
        &red,
        || None,
        || {
            filed = true;
            Some(crate::incident::Filing::urgent(
                format!(
                    "{} tests fail on {} (storm of {filer} filings)",
                    all.len(),
                    short(base)
                ),
                body,
            ))
        },
    )?;
    note_filed(d, &key, tests);
    if filed {
        filer_note(
            d,
            &format!("knownred-storm:{key}"),
            "needs_you",
            &format!(
                "Known-red filer: {} failures at {} in {project_name} were merged into one task \
                 (limit {limit} filings an hour)",
                all.len(),
                short(base)
            ),
        );
    }
    Some(Fix::Task(task))
}

/// A script killed at its per-script limit is slow, not red: one normal-priority task, found
/// again while it is open, and no ledger entry (task 2358).
pub(crate) fn file_slow(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    project: ProjectId,
    project_name: &str,
    base: &str,
    name: &str,
) -> Option<Fix> {
    let (id, secs) = over_limit(name)?;
    let _g = FILING.lock().unwrap_or_else(|e| e.into_inner());
    let marker = format!("<!-- slow-script:{id} -->");
    let w = d.world().ok()?;
    if let Some(t) = w
        .tasks
        .values()
        .filter(|t| t.project == project && !t.state.is_terminal() && t.body.contains(&marker))
        .min_by_key(|t| t.id.0)
    {
        return Some(Fix::Task(t.id.0));
    }
    drop(w);
    let body = format!(
        "`{id}` was killed at its per-script limit of {secs} s when run at `{base}` in \
         {project_name}. That is a script that is too slow, not a failing test: it is not \
         known red and is not excused beyond the task that hit it. Make it finish well inside \
         the limit (narrow what it runs, or split it).\n\n{marker}\n\nFiled by the known-red \
         filer (task 2358)."
    );
    let a = d
        .emit(EventKind::TaskFiled {
            project,
            title: format!("{id} is slow (over {secs} s at base {})", short(base)),
            body,
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .ok()?;
    a.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(Fix::Task(task.0)),
        _ => None,
    })
}

/// The fix for `test` failing at the base: the one already open, or a new urgent task.
fn file_fix(d: &std::sync::Arc<crate::daemon::Daemon>, s: &Seen, test: &str) -> Option<Fix> {
    file_group(d, s, &[test.to_string()])
}

/// The open task for a class and base, if one was filed (s512).
fn existing_group(d: &std::sync::Arc<crate::daemon::Daemon>, s: &Seen, class: &str) -> Option<Fix> {
    let marker = class_marker(class, s.base);
    let w = d.world().ok()?;
    let mut open: Vec<&Task> = w
        .tasks
        .values()
        .filter(|t| t.project == s.project && !t.state.is_terminal())
        .filter(|t| t.body.contains(&marker))
        .collect();
    open.sort_by_key(|t| t.id.0);
    open.first().map(|t| Fix::Task(t.id.0))
}

/// Which run of the base a fix task's failure was seen in, naming the node it ran on (s4200).
fn found_at(task: u64, project: &str, run: Option<&str>) -> String {
    let at = run
        .and_then(crate::node_exec::node_in)
        .map_or_else(String::new, |n| format!(" on node {n}"));
    if task == 0 {
        format!("a run over the base{at}")
    } else {
        format!("the merge base of task #{task} in {project}{at}")
    }
}

/// The names once each, in order: a test seen twice is one test (#1615).
fn distinct(tests: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for t in tests {
        if !out.contains(t) {
            out.push(t.clone());
        }
    }
    out
}

/// The line of a task body that names the GitHub run a failure was seen in.
fn run_note(run: Option<&str>) -> String {
    match run {
        Some(r) if !r.is_empty() => format!(
            "\n\nSeen in a GitHub run: {r}. Its job logs are not in this task's folder yet: \
             ask `fetch_ci` for that run (by its number, from the address above) to list the \
             jobs and download the failed job's whole log before you read the tail below."
        ),
        _ => String::new(),
    }
}

/// What every fix task for a red test of develop says last (decision 2756): the test goes into the
/// regression set, so a repeat of the break is caught before it lands.
pub const REGRESSION_NOTE: &str =
    "Add the test that failed to `.mason/regression-tests.txt` (under 10 s).";

/// `body` ending in [`REGRESSION_NOTE`], once.
pub fn with_regression_note(body: String) -> String {
    if body.contains(REGRESSION_NOTE) {
        body
    } else {
        format!("{body}\n\n{REGRESSION_NOTE}")
    }
}

/// One fix for `tests`, which failed together at one base (s512): a task already open for
/// any of them, or for their class at this base, or one new urgent task naming all of them.
/// Tests of different classes are filed separately by the caller: each class is its own cause,
/// as the known-red ceiling counts them.
fn file_group(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    s: &Seen,
    tests: &[String],
) -> Option<Fix> {
    let tests = distinct(tests);
    let tests = tests.as_slice();
    let class = tests.first().and_then(|t| class_of(t));
    let mut red = crate::incident::Red::new(s.project, s.step, s.base);
    red.names = tests.to_vec();
    red.output = s.log_tail;
    red.evidence = format!("Also seen at {}.", short(s.base));
    let error = crate::incident::error_of(&red);
    red.error = &error;
    // The open task or issue that already names one of the tests, or their class at this base.
    let existing = || {
        tests
            .iter()
            .find_map(|t| existing_fix_in(d, s.project, s.project_name, t))
            .or_else(|| class.as_ref().and_then(|c| existing_group(d, s, c)))
    };
    match existing() {
        Some(Fix::Task(n)) => {
            crate::incident::attach(d, n, &red);
            return Some(Fix::Task(n));
        }
        Some(issue) => return Some(issue),
        None => {}
    }
    // Fixed on develop after this base: an old merge base reporting it again files nothing.
    if crate::fix_moot::known_fixed(d, s.project, s.project_name, s.base, tests).is_some() {
        return None;
    }
    if !has_evidence(s.log_tail) {
        no_evidence(d, s.project_name, s.base, tests);
        return None;
    }
    if let Some(f) = storm_task(
        d,
        s.project,
        s.project_name,
        "basecheck",
        s.base,
        tests,
        1,
        s.step,
        s.cmd,
        s.log_tail,
    ) {
        return Some(f);
    }
    note_filed(d, &storm_key(s.project, "basecheck", s.base), tests);
    let found = found_at(s.task, s.project_name, s.run);
    let (title, names, verb) = match tests {
        [one] => (
            format!("{one} fails on {}", short(s.base)),
            format!("`{one}`"),
            "fails",
        ),
        many => (
            format!(
                "{}: {} tests fail on {}",
                class.as_deref().unwrap_or("tests"),
                many.len(),
                short(s.base)
            ),
            many.iter()
                .map(|t| format!("`{t}`"))
                .collect::<Vec<_>>()
                .join(", "),
            "fail",
        ),
    };
    let list = {
        let lines: Vec<String> = tests.iter().map(|t| format!("- `{t}`")).collect();
        format!(
            "\n\nThe tests, all of one class, to fix together:\n{}\n\n{}\n",
            lines.join("\n"),
            crate::redfix::mark_line(&crate::redfix::signature(s.step, s.base))
        )
    };
    let marker = class.as_ref().map_or(String::new(), |c| {
        format!("\n\n{}", class_marker(c, s.base))
    });
    let all = tests.join(" ");
    let run = run_note(s.run.filter(|r| r.contains("GitHub")));
    let body = format!(
        "{names} {verb} on `{}` ({found}), so {} for every \
         task that runs `{}` there. Tasks that hit it are excused (it fails without their \
         change) until this lands. This task's own test step is not excused for {}: \
         {} must pass.{list}{marker}{run}\n\nCommand at the base:\n```\n{}\n```\n\nOutput tail:\n```\n{}\n```\n\n\
         Filed by the known-red ledger (decision 0225). Reds of the same class at this base \
         are added to this task rather than filed again (decision 0505).{}{}",
        s.base,
        if tests.len() > 1 { "they fail" } else { "it fails" },
        s.step,
        if tests.len() > 1 { "them" } else { "it" },
        if tests.len() > 1 { "each of them" } else { names.as_str() },
        s.cmd,
        s.log_tail,
        s.follows
            .or_else(|| canceled_fix_of(d, tests))
            .map_or(String::new(), |n| follow_note(d, n)),
        client_guard_note(&format!("{} {} {all}", s.step, s.cmd))
    );
    let body = with_regression_note(body);
    let known = || match existing() {
        Some(Fix::Task(n)) => Some(n),
        _ => None,
    };
    crate::incident::report(d, &red, known, || {
        Some(crate::incident::Filing::urgent(title, body))
    })
    .map(Fix::Task)
}

/// The canceled fix task a ledger entry of one of `tests` still names. The run that finds the
/// test red may file the next fix before the re-run's follow-up does, and it names this one too.
fn canceled_fix_of(d: &crate::daemon::Daemon, tests: &[String]) -> Option<u64> {
    let w = d.world().ok()?;
    d.store
        .ledger()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.source != "owner" && r.source != "flaky" && tests.contains(&r.test))
        .filter_map(|r| r.fix_task)
        .find(|n| {
            w.tasks
                .get(&TaskId(*n))
                .is_some_and(|t| t.state == State::Canceled)
        })
}

/// What a follow-up's body says of the earlier fix task `n`.
fn follow_note(d: &crate::daemon::Daemon, n: u64) -> String {
    let canceled = d.world().is_ok_and(|w| {
        w.tasks
            .get(&TaskId(n))
            .is_some_and(|t| t.state == State::Canceled)
    });
    let ended = if canceled {
        "was canceled, and this test is still red"
    } else {
        "landed while this test was still red"
    };
    format!("\n\nFollow-up to task #{n}, which {ended}.")
}

/// The fix for `test` failing at `base`: the one already open, or a new urgent task.
#[allow(dead_code)]
pub(crate) fn fix_for(c: &Ctx, test: &str, base: &str, cmd: &str, log_tail: &str) -> Option<Fix> {
    let s = Seen {
        project: c.project_id,
        project_name: &c.project.id,
        task: c.task.0,
        step: &c.step.name,
        base,
        cmd,
        log_tail,
        run: None,
        follows: None,
    };
    file_fix(&c.d, &s, test)
}

/// The fix landed and `test` is still red: file a follow-up that links it and point the
/// ledger entry at it. `None` if nothing could be filed.
pub fn follow_up(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    ledger_suite: &str,
    s: &Seen,
    test: &str,
) -> Option<u64> {
    // The landed task is terminal, so it is not found as "already open".
    if let Fix::Task(n) = file_fix(d, s, test)? {
        let _ = d.store.ledger_set_fix(ledger_suite, test, n);
        return Some(n);
    }
    None
}

/// The tests in `suite`'s ledger (and that of its `~ledger` re-run) whose fix is task `task`.
pub fn own_tests(store: &mason_store::Store, suite: &str, task: u64) -> Vec<String> {
    if task == 0 {
        return vec![];
    }
    let rerun = format!("{suite}~ledger");
    store
        .ledger()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| (r.suite == suite || r.suite == rerun) && r.fix_task == Some(task))
        .map(|r| r.test)
        .collect()
}

/// The name a fix is filed and found under. A bare `build` stands for one suite's build, and
/// every suite has one, so it carries the suite's name.
pub fn fix_name(suite: &str, test: &str) -> String {
    if test == "build" {
        format!("{suite} build")
    } else {
        test.to_string()
    }
}

/// File (or find) the fix of a ledger entry that has none, and point the entry at it (s1469).
/// `None` if there is no task to point at.
pub fn fix_entry(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    ledger_suite: &str,
    s: &Seen,
    test: &str,
) -> Option<u64> {
    if let Fix::Task(n) = file_fix(d, s, &fix_name(ledger_suite, test))? {
        let _ = d.store.ledger_set_fix(ledger_suite, test, n);
        return Some(n);
    }
    None
}

/// Is `commit` one this repository holds and the base branch of `project` does not? The base of
/// a batch stacked on another is the unlanded merge commit of the batch ahead: a red there is
/// that batch's own, never a red of the base branch, so it must enter no known-red ledger and
/// file no fix (batch #2848 landed on an entry the batch stacked on it wrote). `false` for a
/// commit this repository does not know.
pub(crate) fn off_base(d: &crate::daemon::Daemon, project: ProjectId, commit: &str) -> bool {
    d.project(project)
        .is_some_and(|p| not_on(&p.path, &[p.base_ref(), p.base.clone()], commit))
}

/// [`off_base`] by git: `commit` resolves in `repo`, a ref of `bases` does too, and none of
/// those that do holds it.
fn not_on(repo: &std::path::Path, bases: &[String], commit: &str) -> bool {
    if git::rev_parse(repo, commit).is_err() {
        return false;
    }
    let tips: Vec<String> = bases
        .iter()
        .filter_map(|r| git::rev_parse(repo, r).ok())
        .collect();
    !tips.is_empty() && !tips.iter().any(|t| git::is_ancestor(repo, commit, t))
}

/// Put the tests seen red at the base into the ledger and give each a fix: the first
/// sighting adds the entry and files (or finds) one task, later sightings only refresh it.
/// Names that are not test names are never added. Returns `(test, fix)` for every test.
pub fn record_red(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    ledger_suite: &str,
    s: &Seen,
    tests: &[String],
) -> Vec<(String, Option<Fix>)> {
    record_red_with_errors(d, ledger_suite, s, tests, &[])
}

/// [`record_red`] with how each test failed: `(test, first error)`. The error is kept on the
/// ledger entry, which later excuses only a red that fails the same way, and the entry expires
/// [`mason_store::KNOWN_RED_TTL_MS`] after its first sighting.
pub fn record_red_with_errors(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    ledger_suite: &str,
    s: &Seen,
    tests: &[String],
    errors: &[(String, String)],
) -> Vec<(String, Option<Fix>)> {
    record_red_in(d, ledger_suite, s, tests, errors, s.log_tail)
}

/// [`record_red_with_errors`] given the run's full output as well as the tail: a test whose own
/// block shows the network was not there is nobody's red, and when most of the run's failures
/// are like that the whole run is (the outage is noted once).
pub fn record_red_in(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    ledger_suite: &str,
    s: &Seen,
    tests: &[String],
    errors: &[(String, String)],
    full: &str,
) -> Vec<(String, Option<Fix>)> {
    // The network was not there: these are nobody's red, so no ledger entry and no fix task.
    if crate::net::tool_failure(s.log_tail).is_some() {
        return tests.iter().map(|t| (t.clone(), None)).collect();
    }
    let blocked = crate::net::network_blocked(full, tests);
    if !blocked.is_empty() {
        if blocked.len() * 2 >= tests.len() {
            d.net.note(crate::daemon::now_ms(), s.task);
            return tests.iter().map(|t| (t.clone(), None)).collect();
        }
        let rest: Vec<String> = tests
            .iter()
            .filter(|t| !blocked.contains(t))
            .cloned()
            .collect();
        let mut out = record_red_in(d, ledger_suite, s, &rest, errors, "");
        out.extend(blocked.into_iter().map(|t| (t, None)));
        return out;
    }
    let now = crate::daemon::now_ms();
    let mut out: Vec<(String, Option<Fix>)> = vec![];
    // Tests with no fix yet, in order; grouped by class below.
    let mut todo: Vec<String> = vec![];
    for t in &distinct(tests) {
        if !mason_testing::gates::is_test_name(t) {
            continue;
        }
        // Killed at its limit: slow, not red; no ledger entry (task 2358).
        if over_limit(t).is_some() {
            out.push((
                t.clone(),
                file_slow(d, s.project, s.project_name, s.base, t),
            ));
            continue;
        }
        let error = errors
            .iter()
            .find(|(n, _)| n == t)
            .map_or("", |(_, e)| e.as_str());
        if d.store
            .ledger_seen_red_with(
                ledger_suite,
                t,
                "base",
                s.base,
                now,
                error,
                s.project_name,
                now.saturating_add(mason_store::KNOWN_RED_TTL_MS),
            )
            .is_err()
        {
            out.push((t.clone(), None));
            continue;
        }
        let known = d
            .store
            .ledger()
            .unwrap_or_default()
            .into_iter()
            .find(|r| r.suite == ledger_suite && &r.test == t)
            .and_then(|r| r.fix_task)
            // A fix task that was cancelled fixes nothing: decide again (task 3430).
            .filter(|n| {
                d.world()
                    .ok()
                    .and_then(|w| w.tasks.get(&TaskId(*n)).map(|t| t.state != State::Canceled))
                    .unwrap_or(true)
            });
        match known {
            Some(n) => out.push((t.clone(), Some(Fix::Task(n)))),
            None => todo.push(t.clone()),
        }
    }
    let mut groups: Vec<Vec<String>> = vec![];
    for t in todo {
        let class = class_of(&t);
        match class.as_ref().and_then(|c| {
            groups
                .iter_mut()
                .find(|g| class_of(&g[0]).as_ref() == Some(c))
        }) {
            Some(g) => g.push(t),
            None => groups.push(vec![t]),
        }
    }
    // A storm: more than the limit at once is one task for all of them.
    let storm = if groups.is_empty() || !has_evidence(s.log_tail) {
        None
    } else {
        let all: Vec<String> = groups.iter().flatten().cloned().collect();
        let open_each = all
            .iter()
            .any(|t| existing_fix_in(d, s.project, s.project_name, t).is_some());
        if open_each {
            None
        } else {
            storm_task(
                d,
                s.project,
                s.project_name,
                "basecheck",
                s.base,
                &all,
                groups.len(),
                s.step,
                s.cmd,
                s.log_tail,
            )
        }
    };
    if let Some(f) = storm {
        for t in groups.into_iter().flatten() {
            if let Fix::Task(n) = &f {
                let _ = d.store.ledger_set_fix(ledger_suite, &t, *n);
            }
            out.push((t, Some(f.clone())));
        }
        return out;
    }
    for g in groups {
        let f = file_group(d, s, &g);
        for t in g {
            if let Some(Fix::Task(n)) = &f {
                let _ = d.store.ledger_set_fix(ledger_suite, &t, *n);
            }
            out.push((t, f.clone()));
        }
    }
    out
}

/// A node to run a base check on: the one a red was found on, and the suite (or step) it is of.
pub(crate) struct OnNode<'a> {
    pub nid: &'a str,
    pub scope: &'a str,
}

/// Where a base check runs, preferring the node that found the red.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Spot {
    /// This Mac, in a local `test-suite` slot under the heat hold.
    Here,
    /// A paired node, by its id.
    Node(String),
    /// GitHub Actions, as a remote run of the base commit.
    GitHub,
    /// Wait for any node that can take the run.
    WaitForNode,
}

/// Where a step's red ran, as kept next to its results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RedPlace {
    Here,
    Node(String),
    GitHub,
}

fn github_red_path(task_dir: &std::path::Path, run: u64, step: &str) -> std::path::PathBuf {
    let step: String = step
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    task_dir.join(format!("red-place-r{run}-{step}"))
}

/// Keep where the red of `step`'s run `run` ran when it was not on a node (a node's red is kept
/// by `node_exec`): on GitHub, or here.
pub(crate) fn note_red_place(task_dir: &std::path::Path, run: u64, step: &str, github: bool) {
    let _ = std::fs::write(
        github_red_path(task_dir, run, step),
        if github { "github" } else { "here" },
    );
}

/// Where the red of this run was found. Check node notes under the step, the empty scope,
/// or a suite before falling back to the step's GitHub note.
pub(crate) fn red_place(task_dir: &std::path::Path, run: u64, step: &str) -> RedPlace {
    if let Some(nid) = crate::node_exec::node_of_red(task_dir, run, step) {
        return RedPlace::Node(nid);
    }
    let nid = crate::node_exec::node_of_red(task_dir, run, "").or_else(|| {
        let prefix = format!("node-red-r{run}-");
        let mut notes: Vec<_> = std::fs::read_dir(task_dir)
            .ok()?
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
            .map(|entry| entry.path())
            .collect();
        notes.sort_unstable();
        notes
            .iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .find(|nid| !nid.is_empty())
    });
    match nid {
        Some(nid) => RedPlace::Node(nid),
        None if std::fs::read_to_string(github_red_path(task_dir, run, step))
            .is_ok_and(|s| s.trim() == "github") =>
        {
            RedPlace::GitHub
        }
        None => RedPlace::Here,
    }
}

/// Where a command-path base check runs. A red that ran on a node is checked on that node; one
/// that ran on GitHub, on GitHub when it can be; a red that ran here stays here, unless the mode
/// sends runs away (`remote_mode`: `favor-remote` or `remote`) and this Mac is held for heat
/// (`heat_held`): then a node with room, else GitHub. A coordinator without a red node
/// takes a node with room, then GitHub, then waits for a node.
pub(crate) fn choose_spot(
    red: &RedPlace,
    coordinator: bool,
    remote_mode: bool,
    heat_held: bool,
    node_room: Option<String>,
    github: bool,
) -> Spot {
    match red {
        RedPlace::Node(nid) => Spot::Node(nid.clone()),
        _ if coordinator => match node_room {
            Some(nid) => Spot::Node(nid),
            None if github => Spot::GitHub,
            None => Spot::WaitForNode,
        },
        RedPlace::GitHub if github => Spot::GitHub,
        RedPlace::GitHub => Spot::Here,
        RedPlace::Here if remote_mode && heat_held => match node_room {
            Some(nid) => Spot::Node(nid),
            None if github => Spot::GitHub,
            None => Spot::Here,
        },
        RedPlace::Here => Spot::Here,
    }
}

/// The base run of `cmd` as a check of GitHub or a node: the one a test step sends out, with
/// the checkout `wt` (at the base) in place of the change's.
fn base_spec(
    c: &Ctx,
    wt: &std::path::Path,
    build: Option<&str>,
    cmd: &str,
    id_prefix: String,
) -> crate::hostedcheck::CheckSpec {
    let (d, task, run) = (c.d.clone(), c.task, c.run);
    crate::hostedcheck::CheckSpec {
        id_prefix,
        log_dir: c.task_dir(),
        cmd: cmd.to_string(),
        build: build.map(str::to_string),
        cwd: wt.to_path_buf(),
        env: step_env_pairs(c),
        limit: c
            .res
            .budget
            .as_ref()
            .map_or(c.project.test_timeout, |a| a.value),
        tree: crate::hostedcheck::tree_key(wt),
        holds: c.step.uses.clone(),
        label: format!("#{} {} (base check)", c.task.0, c.step.name),
        // The task left testing (or the daemon stops): the remote run is ended with it.
        stop: Some(Arc::new(move || {
            let ended = d.world().is_ok_and(|w| w.open_run(task) != Some(run));
            (ended || d.is_shutting_down())
                .then(|| "the task left testing; its base check was ended".to_string())
        })),
        place: Some((Some(c.task), Box::new(crate::jobs::placed_suite(c)))),
        global: false,
        reuse_delivered: false,
    }
}

/// Where the base check of `cmd` runs for this step (task 2013).
fn command_spot(c: &Ctx, build: Option<&str>, cmd: &str) -> Spot {
    let red = red_place(&c.task_dir(), c.run.0, &c.step.name);
    let probe = base_spec(c, &c.wt, build, cmd, String::new());
    let github = crate::hostedcheck::pool_units(&c.d, &probe).is_some();
    let coordinator = crate::place::coordinator_only(&c.d);
    let remote_mode = matches!(
        crate::place::task_choice(&c.d, Some(c.task.0))
            .unwrap_or_else(|| crate::place::project_effective(&c.d, &c.project.id).0),
        crate::place::Mode::Remote | crate::place::Mode::FavorRemote
    );
    let heat_held = remote_mode
        && c.d
            .broker
            .load_reading(crate::daemon::now_ms())
            .held
            .is_some();
    let room = || {
        crate::nodes::best_room(&c.d, &c.project.id, Some(&crate::jobs::placed_suite(c)))
            .map(|r| r.nid)
    };
    let node_room = ((coordinator && !matches!(red, RedPlace::Node(_)))
        || (heat_held && matches!(red, RedPlace::Here)))
    .then(room)
    .flatten();
    choose_spot(&red, coordinator, remote_mode, heat_held, node_room, github)
}

/// The words after a base check's command that say where it runs: " on marmot", " on GitHub".
fn spot_words(c: &Ctx, spot: &Spot) -> String {
    match spot {
        Spot::Here => String::new(),
        Spot::GitHub => " on GitHub".to_string(),
        Spot::WaitForNode => " waiting for a node".to_string(),
        Spot::Node(nid) => {
            let name =
                c.d.nodes
                    .snapshot()
                    .0
                    .into_iter()
                    .find(|r| &r.nid == nid)
                    .map_or_else(|| nid.clone(), |r| r.name);
            format!(" on {name}")
        }
    }
}

/// Removes the build directory of the throwaway checkout `wt` when dropped.
struct DropBuild<'a> {
    d: &'a crate::daemon::Daemon,
    p: &'a crate::config::ProjectCfg,
    wt: std::path::PathBuf,
}

impl Drop for DropBuild<'_> {
    fn drop(&mut self) {
        crate::taskcache::remove_build_of(self.d, self.p, &self.wt);
    }
}

/// How long a base check bound to a node waits for the node to take it.
const NODE_ROOM_WAIT: Duration = Duration::from_secs(600);

/// Why a base run gave no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoBase {
    /// The worktree, the run or the node did not give one.
    Failed,
    /// The run was stopped at its time limit.
    OutOfTime,
    /// The task left testing (or the daemon is stopping) and the run was ended.
    Gone,
}

/// The local `test-suite` slot a base run on this Mac takes (decision 1770), unless the step's own
/// lease already holds one. It is the slot every local test run waits for, so the machine's heat
/// hold and limits apply to it, and it shows in `mason resources`. `None` when the definition has no
/// such resource.
fn local_slot(c: &Ctx) -> Result<Option<crate::sched::Lease>, NoBase> {
    const SLOT: &str = "test-suite";
    if !c.def.resources.contains_key(SLOT) {
        return Ok(None);
    }
    let holds = c
        .lease
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|l| l.holds(SLOT));
    if holds {
        return Ok(None);
    }
    let needs = crate::sched::needs_of(
        &std::collections::BTreeMap::from([(SLOT.to_string(), 1)]),
        None,
    );
    crate::jobs::acquire_needs_local(c, needs, &|| step_wanted(c))
        .map(Some)
        .map_err(|_| NoBase::Gone)
}

/// Run `cmd` (after `build`, if any) in a throwaway worktree at `base`; the failing names,
/// relative to the repository, each once. With `suite`, its parser reads the output too.
/// `None` if the worktree, the run or its time limit did not give a result.
/// The third part says whether the output shows every test of `expect` ran (true when
/// `expect` is empty): a run that ran none of them proves nothing about them. A build that
/// passed prints none of the locations it was asked about, and counts as having run them.
/// With `node`, the command runs there and nowhere else (s1468). Otherwise a coordinator
/// waits for a node and a Mac that can run locally takes a local slot.
pub(crate) fn run_at_base_why(
    c: &Ctx,
    base: &str,
    build: Option<&str>,
    cmd: &str,
    expect: &[String],
    suite: Option<&mason_testing::Suite>,
    node: Option<&OnNode>,
) -> Result<(Vec<String>, String, bool), NoBase> {
    run_at_base_in(c, base, build, cmd, expect, suite, node, false)
}

/// [`run_at_base_why`], on GitHub when `github` (and no `node`): a remote run of the base commit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_at_base_in(
    c: &Ctx,
    base: &str,
    build: Option<&str>,
    cmd: &str,
    expect: &[String],
    suite: Option<&mason_testing::Suite>,
    node: Option<&OnNode>,
    github: bool,
) -> Result<(Vec<String>, String, bool), NoBase> {
    let coordinator = crate::place::coordinator_only(&c.d);
    let away = node.is_some() || github || coordinator;
    // On this Mac the run waits for a slot first, and is listed with the machine's runs.
    let _slot = if away { None } else { local_slot(c)? };
    let _listed = (!away).then(|| {
        crate::running::start(
            &c.d.cfg.hosts_dir(),
            crate::running::Run {
                id: format!("t{}r{}-base", c.task.0, c.run.0),
                project: c.project.id.clone(),
                task: Some(c.task.0),
                kind: crate::running::Kind::Suite,
                name: format!("{} (base check)", c.step.name),
                host: crate::running::Host::Local,
                since_ms: crate::daemon::now_ms(),
                url: String::new(),
            },
        )
    });
    let repo = &c.project.path;
    let wt = c.task_dir().join(format!("base-r{}", c.run.0));
    // However the run ends, what it built goes: nothing builds in this checkout again, and each
    // such directory is gigabytes.
    let _build = DropBuild {
        d: &c.d,
        p: &c.project,
        wt: wt.clone(),
    };
    let lock = c.d.repo_lock(c.project_id);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
        git::run(
            repo,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), base],
        )
        .map_err(|_| NoBase::Failed)?;
    }
    if let Err(e) = crate::schedule_place::setup_own_checkout(&c.d, &c.def, &wt) {
        tracing::warn!(task = c.task.0, "base check at {base}: {e}");
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
        return Err(NoBase::Failed);
    }
    let log = c.task_dir().join(format!("base-r{}.log", c.run.0));
    let here = || {
        let full = match build {
            Some(b) => format!("({b}) && ({cmd})"),
            None => cmd.to_string(),
        };
        let out = std::fs::File::create(&log).map_err(|_| NoBase::Failed)?;
        let err = out.try_clone().map_err(|_| NoBase::Failed)?;
        let mut env = step_env_pairs(c);
        for (k, v) in env.iter_mut() {
            if k == "MASON_WORKTREE" {
                *v = wt.to_string_lossy().into_owned();
            }
        }
        // This build starts in an empty directory and is thrown away: incremental data only
        // costs it (5.2 GB against 2.7 GB for the same build time, s4083). Never 1, which
        // sccache refuses.
        env.retain(|(k, _)| k != "CARGO_INCREMENTAL");
        env.push(("CARGO_INCREMENTAL".into(), "0".into()));
        // With the project's sandbox on, the run starts like every other command of a check:
        // from the allow-list, inside the profile (s3934). Without it, as it always has.
        let sandboxed = c.project.agent().sandbox != mason_adapters::sandbox::SandboxKind::None;
        let id = format!("t{}r{}-base", c.task.0, c.run.0);
        let egress =
            crate::sandboxing::command_egress(&c.d, &c.project, Some(c.task.0), &id, &c.task_dir());
        if sandboxed {
            env = crate::runenv::from_process(&env, &crate::runenv::needs_of_suites(suite));
        }
        let argv = vec!["sh".to_string(), "-c".into(), pty_wrap(c.step.pty, &full)];
        let argv =
            crate::sandboxing::confine(&c.d, Some(&c.project), &wt, argv, &mut env, Some(&egress))
                .map_err(|e| {
                    tracing::warn!(task = c.task.0, "base check: {e}");
                    NoBase::Failed
                })?;
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .current_dir(&wt)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        if sandboxed {
            command.env_clear();
        }
        command.envs(env);
        let mut child =
            mason_platform::process::spawn_group(&mut command).map_err(|_| NoBase::Failed)?;
        let limit = c
            .res
            .budget
            .as_ref()
            .map_or(c.project.test_timeout, |a| a.value);
        let end = Instant::now() + limit;
        let kill = |child: &mut std::process::Child| {
            let _ = Command::new("kill")
                .args(["-KILL", &format!("-{}", child.id())])
                .status();
            let _ = child.kill();
            let _ = child.wait();
        };
        let mut looked = Instant::now();
        let passed = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if Instant::now() >= end => {
                    kill(&mut child);
                    return Err(NoBase::OutOfTime);
                }
                Ok(None) => {
                    std::thread::sleep(Duration::from_millis(100));
                    // The task left testing: the run is ended with it.
                    if looked.elapsed() >= Duration::from_secs(1) {
                        looked = Instant::now();
                        if !step_wanted(c) {
                            kill(&mut child);
                            return Err(NoBase::Gone);
                        }
                    }
                }
                Err(_) => return Err(NoBase::Failed),
            }
        };
        let text = std::fs::read(&log)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        Ok((text, passed))
    };
    let ran_out = match node {
        Some(n) => on_node(
            c,
            &wt,
            build,
            cmd,
            suite,
            &crate::place::only_nid(n.nid),
            n.scope,
        ),
        // A coordinator runs nothing itself: the base is checked on whichever node has room,
        // or not at all (no result excuses nothing).
        None if github => on_github(c, &wt, build, cmd),
        None if coordinator => on_node(
            c,
            &wt,
            build,
            cmd,
            suite,
            &crate::place::wait_nid(""),
            "base",
        ),
        None => here(),
    };
    // A base run that could not reach the network says nothing about the base: no answer.
    let ran_out = ran_out.and_then(|(text, passed)| {
        if !passed && crate::net::tool_failure(&text).is_some() {
            c.d.net.note(crate::daemon::now_ms(), c.task.0);
            Err(NoBase::Failed)
        } else {
            Ok((text, passed))
        }
    });
    let result = ran_out.map(|(text, passed)| {
        let mut failing = crate::rerun::failing_names(&text);
        // A script that failed for want of the network says nothing about the base.
        let blocked = crate::net::network_blocked(&text, &failing);
        if !blocked.is_empty() {
            c.d.net.note(crate::daemon::now_ms(), c.task.0);
            failing.retain(|t| !blocked.contains(t));
        }
        let read = suite.and_then(|s| {
            let results = match &s.results_file {
                Some(f) => std::fs::read_to_string(wt.join(f)).ok()?,
                None => text.clone(),
            };
            mason_testing::parse::parse(s.parser, &results, s).ok()
        });
        let mut built = false;
        if let Some(r) = read {
            let names = r.failed_names();
            built = passed
                && names.is_empty()
                && !r.cases.is_empty()
                && expect.iter().all(|t| crate::baselift::is_pseudo(t));
            failing.extend(names);
        }
        (
            crate::exhausted::in_checkout(&wt, &failing),
            crate::jobs::tail(&text, 30),
            built || crate::rerun::ran_them(&text, expect),
        )
    });
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
    }
    result
}

/// `cmd` in the checkout `wt` (at the base), run on GitHub as a remote run through the same
/// place a test step goes to, holding runner units through the broker: its output and whether it
/// passed, or why not. The task leaving testing ends the run (its `stop`).
fn on_github(
    c: &Ctx,
    wt: &std::path::Path,
    build: Option<&str>,
    cmd: &str,
) -> Result<(String, bool), NoBase> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let prefix = format!(
        "t{}r{}-base-gh{}-{}-",
        c.task.0,
        c.run.0,
        crate::daemon::now_ms(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    let spec = base_spec(c, wt, build, cmd, prefix);
    let grant = match c.lease.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(l) => crate::remote::Grant::borrowed(Some(l.giver()), l.units()),
        None => crate::remote::Grant::attached(),
    };
    match crate::hostedcheck::run_with(&c.d, &spec, None, &grant) {
        Ok(o) if o.stopped.is_some() => Err(NoBase::Gone),
        Ok(o) if o.timed_out => Err(NoBase::OutOfTime),
        Ok(o) => Ok((o.full, o.passed)),
        Err(e) => {
            tracing::warn!(task = c.task.0, "base check on GitHub: {e}");
            if step_wanted(c) {
                Err(NoBase::Failed)
            } else {
                Err(NoBase::Gone)
            }
        }
    }
}

/// `cmd` in the checkout `wt`, run on the node `n` names: its output and whether it passed, or
/// why not: the node did not take it in time or did not finish it, it hit its limit, or the step's
/// run ended.
/// The `suite`'s results file, if it has one, is left in `wt`.
fn on_node(
    c: &Ctx,
    wt: &std::path::Path,
    build: Option<&str>,
    cmd: &str,
    suite: Option<&mason_testing::Suite>,
    want: &str,
    scope: &str,
) -> Result<(String, bool), NoBase> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = format!(
        "t{}r{}-base-{}-{}",
        c.task.0,
        c.run.0,
        crate::daemon::now_ms(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    let limit = c
        .res
        .budget
        .as_ref()
        .map_or(c.project.test_timeout, |a| a.value);
    let mut spec = crate::remote::spec_for(
        &c.project.id,
        &id,
        None,
        &pty_wrap(c.step.pty, cmd),
        limit,
        &step_env_pairs(c),
        "node",
        "",
    );
    spec.suite = scope.to_string();
    spec.results_file = suite.and_then(|s| s.results_file.clone());
    spec.build = build.map(|b| pty_wrap(c.step.pty, b));
    let dir = c.task_dir();
    let began = Instant::now();
    let stop = || {
        let ended = c.d.world().is_ok_and(|w| w.open_run(c.task) != Some(c.run));
        if ended || c.d.is_shutting_down() {
            return Some(crate::remote::StopWhy::Gone);
        }
        let waited = began.elapsed();
        let no_room = waited >= NODE_ROOM_WAIT && !crate::node_exec::is_sent(&dir, &id);
        (no_room || waited >= NODE_ROOM_WAIT + limit).then_some(crate::remote::StopWhy::Skipped)
    };
    let _bound = crate::node_exec::bound_to_node(&id);
    let out = crate::node_exec::execute(
        &c.d,
        Some(want),
        &spec,
        wt,
        &c.project.base_ref(),
        &dir,
        &stop,
        &mut |_, _| {},
    );
    match out {
        Ok(crate::remote::Outcome::Done(f)) if !f.timed_out && f.signal == 0 => {
            Ok((f.output, f.code == 0))
        }
        Ok(crate::remote::Outcome::Done(f)) if f.timed_out => Err(NoBase::OutOfTime),
        Ok(_) if !step_wanted(c) => Err(NoBase::Gone),
        Ok(_) => Err(NoBase::Failed),
        Err(e) => {
            tracing::warn!(task = c.task.0, "base check on a node: {e:?}");
            Err(NoBase::Failed)
        }
    }
}

/// The merge base of the change and the project's base.
pub(crate) fn merge_base(c: &Ctx) -> Option<String> {
    let head = git::run(&c.wt, &["rev-parse", "HEAD"])
        .ok()?
        .trim()
        .to_string();
    git::run(&c.wt, &["merge-base", &c.project.base_ref(), &head])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Is `cmd` the exit-scripts runner, which with no list runs everything its selector picks?
fn runs_exit_scripts(cmd: &str) -> bool {
    cmd.contains("run-changed-exit-scripts")
}

/// The failing names that really failed: a script the runner never started for lack of time
/// (`s12 (not run: out of time; ...)`, `NOT RUN s12 (...)`) is no failure and is not checked at
/// the base (decision 1770).
pub fn really_failed(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|n| crate::exhausted::ran(n))
        .cloned()
        .collect()
}

/// The command a base run of `names` runs: the exit-scripts runner is given the failed scripts by
/// id (`MASON_EXIT_ONLY`, replacing a list the command carries), never its whole selection; any
/// other command follows the step's own rerun filter, or is the whole command.
pub fn base_command(cmd: &str, filter: Option<&str>, filter_off: bool, names: &[String]) -> String {
    let real = really_failed(names);
    if runs_exit_scripts(cmd) {
        let mut ids: Vec<String> = real
            .iter()
            .map(|n| crate::suites::exit_id(n).to_string())
            .filter(|i| crate::suites::is_script_id(i))
            .collect();
        ids.sort();
        ids.dedup();
        return crate::suites::exit_only_command(cmd, &ids);
    }
    if filter_off {
        cmd.to_string()
    } else {
        crate::rerun::command(cmd, filter, &real)
    }
}

/// What to run at the base for the tests that failed on every run of a red step.
#[derive(Debug, PartialEq, Eq)]
pub enum BasePlan {
    /// Run `cmd` at the base; `tests` are the names it can excuse.
    Run { cmd: String, tests: Vec<String> },
    /// Run nothing: the reason, for the step's log.
    Skip(String),
}

/// The base check of `names`: only those that really failed, and for the exit-scripts runner only
/// by script id. Nothing to check, or no id to name, is a skip, never a whole run of the runner's
/// selection at the base (decision 1770). Any other command is run as the step's rerun does:
/// narrowed by `rerun_filter`, or whole when the step has none (the step itself ran it whole).
pub fn base_plan(cmd: &str, filter: Option<&str>, filter_off: bool, names: &[String]) -> BasePlan {
    let real = really_failed(names);
    if real.is_empty() {
        return BasePlan::Skip(format!(
            "nothing to check at the base: {} did not run (out of time or too slow), which is not a failure",
            names.join(", ")
        ));
    }
    if runs_exit_scripts(cmd) {
        let tests: Vec<String> = real
            .into_iter()
            .filter(|n| crate::suites::is_script_id(crate::suites::exit_id(n)))
            .collect();
        if tests.is_empty() {
            return BasePlan::Skip(
                "no failing name is an exit script id, so the exit-scripts runner is not run at the base (it would run its whole selection)".into(),
            );
        }
        return BasePlan::Run {
            cmd: base_command(cmd, filter, filter_off, &tests),
            tests,
        };
    }
    BasePlan::Run {
        cmd: base_command(cmd, filter, filter_off, &real),
        tests: real,
    }
}

/// What the base check excused: the tests that also fail at the merge base (s281: per test,
/// so one new failure beside a known one no longer sends both back), and a line for each.
pub struct Excused {
    pub tests: Vec<String>,
    pub lines: Vec<String>,
}

/// The red step's tests (`persistent`: failed on every run) are checked at the merge base.
/// `base_cmd` is the command to run there: the rerun filter's command with only those
/// tests, or the whole command. Each one that also fails there is excused (and its fix filed
/// or found); the rest are the change's. `None` if there is no base result or nothing is
/// excused. The lines are also written next to the step's log for `task show`.
pub fn excuse(
    c: &Ctx,
    suffix: &str,
    build: Option<&str>,
    base_cmd: &str,
    persistent: &[String],
    one: &dyn Fn(&str) -> Option<String>,
    notes: &mut Vec<String>,
) -> Option<Excused> {
    if persistent.is_empty() {
        return None;
    }
    // The fix task's own step is not excused for the tests it was filed for.
    let own = own_tests(&c.d.store, &c.step.name, c.task.0);
    let base = merge_base(c)?;
    let key = key_of(&match build {
        Some(b) => format!("{b}\n{base_cmd}"),
        None => base_cmd.to_string(),
    });
    let run_key = run_key(&c.project.id, &base, &key);
    let mut tail = String::new();
    // Where the red ran is where its base check runs (task 2013).
    let spot = command_spot(c, build, base_cmd);
    // Held until the fix is filed, not only for the run: a task that waited reads the cached
    // failures with no output of the run, and files nothing from that.
    let lock = BASE_RUNS.lock_for(&run_key);
    let _one = lock.take(
        c,
        &format!(
            "{} at {}{}",
            command_label(base_cmd),
            short(&base),
            spot_words(c, &spot)
        ),
    )?;
    let failing = cached_failures(&c.d.store, &base, &key, &mut || {
        if ran_out_of_time(&run_key) {
            notes.push(format!(
                "{} at {} already ran out of time; not started again for this base, so nothing is excused",
                command_label(base_cmd),
                short(&base)
            ));
            return None;
        }
        let scope = c.step.name.as_str();
        let node = match &spot {
            Spot::Node(nid) => Some(OnNode { nid, scope }),
            _ => None,
        };
        match run_at_base_in(
            c,
            &base,
            build,
            base_cmd,
            &[],
            None,
            node.as_ref(),
            spot == Spot::GitHub,
        ) {
            Ok((names, t, _)) => {
                tail = t;
                Some(names)
            }
            Err(NoBase::OutOfTime) => {
                note_out_of_time(&run_key);
                notes.push(format!(
                    "{} at {} ran out of time; it is not run again for this base",
                    command_label(base_cmd),
                    short(&base)
                ));
                None
            }
            Err(NoBase::Gone) => None,
            Err(NoBase::Failed) => {
                notes.push("the run at the base gave no result; nothing is excused".into());
                None
            }
        }
    })?;
    let mut tests = at_base(persistent, &failing);
    tests.retain(|t| !own.contains(t));
    if tests.is_empty() {
        return None;
    }
    let seen = Seen {
        project: c.project_id,
        project_name: &c.project.id,
        task: c.task.0,
        step: &c.step.name,
        base: &base,
        cmd: base_cmd,
        log_tail: &tail,
        run: None,
        follows: None,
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
            suite: &c.step.name,
            tests: &tests,
            printed: &tail,
            held,
            command: Some(one),
            build,
        },
    );
    if !alone.note.is_empty() {
        notes.push(alone.note.clone());
    }
    let fixes = record_red(&c.d, &c.step.name, &seen, &alone.standing(&tests));
    let mut lines = vec![];
    for t in &tests {
        if alone.passed(t) {
            lines.push(format!(
                "{t}: failed under load at the merge base {} and passed alone; flaky, nothing filed",
                short(&base)
            ));
            continue;
        }
        let fix = fixes
            .iter()
            .find(|(n, _)| n == t)
            .and_then(|(_, f)| f.clone());
        lines.push(format!(
            "{t}: also fails at the merge base {}; {}",
            short(&base),
            fix.as_ref()
                .map_or("no fix could be filed".to_string(), |f| format!(
                    "fix: {}",
                    f.text()
                ))
        ));
    }
    let _ = std::fs::write(
        c.task_dir().join(format!("{suffix}-r{}.excused", c.run.0)),
        lines.join("\n"),
    );
    Some(Excused { tests, lines })
}

/// The tests of `persistent` that also fail at the base.
pub fn at_base(persistent: &[String], at_base: &[String]) -> Vec<String> {
    persistent
        .iter()
        .filter(|t| at_base.contains(t))
        .cloned()
        .collect()
}

/// The excuse lines recorded for a task, for `mason task show`.
pub fn recorded(dir: &std::path::Path) -> Vec<String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "excused"))
        .collect();
    files.sort();
    files
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .flat_map(|t| t.lines().map(String::from).collect::<Vec<_>>())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fix_ticket_body_asks_for_the_test_to_join_the_regression_set_once() {
        let once = with_regression_note("`x` fails on abc.".to_string());
        assert!(once
            .ends_with("Add the test that failed to `.mason/regression-tests.txt` (under 10 s)."));
        assert_eq!(with_regression_note(once.clone()), once);
    }

    #[test]
    fn an_uncontended_base_run_take_announces_nothing() {
        let lock = BaseRunLock::new();
        let mut waits = 0;
        let mut ends = 0;
        let g = lock.take_with(
            7,
            "`x` at abc",
            || 5,
            |_| {
                waits += 1;
                true
            },
            || ends += 1,
        );
        assert_eq!(lock.holder().map(|h| h.task), Some(7));
        drop(g);
        assert_eq!((waits, ends), (0, 0));
        assert_eq!(lock.holder(), None);
    }

    #[test]
    fn a_task_waiting_for_the_base_run_names_the_holder_and_takes_over() {
        use std::sync::mpsc::channel;
        let lock = BaseRunLock::new();
        let (text_tx, text_rx) = channel::<String>();
        let (end_tx, end_rx) = channel::<()>();
        std::thread::scope(|s| {
            let a = lock.take_with(452, "`cargo-workspace` at 7f5d57d", || 0, |_| true, || {});
            let b = s.spawn(|| {
                let g = lock.take_with(
                    451,
                    "`other` at 7f5d57d",
                    || 22 * 60_000,
                    |t| {
                        text_tx.send(t).unwrap();
                        true
                    },
                    || end_tx.send(()).unwrap(),
                );
                let holder = lock.holder();
                drop(g);
                holder
            });
            let text = text_rx.recv().unwrap();
            assert_eq!(
                text,
                "Waiting for the base check: #452 is running `cargo-workspace` at 7f5d57d (22 min)"
            );
            drop(a);
            let holder = b.join().unwrap();
            assert_eq!(holder.map(|h| h.task), Some(451));
        });
        end_rx.recv().unwrap();
        assert!(end_rx.try_recv().is_err(), "on_end ran once");
        assert_eq!(lock.holder(), None);
    }

    #[test]
    fn an_unknown_holder_is_said_to_be_unknown() {
        assert!(base_wait_text(None, 0).contains("holder unknown"));
    }

    #[test]
    fn a_client_suite_gets_the_exit_script_guard_requirement() {
        let sw = client_guard_note("swift test --filter TopBarFitTests");
        assert!(sw.contains("MASON_SKIP_SWIFT") && !sw.contains("MASON_SKIP_COMPOSE"));
        let kt = client_guard_note("cd clients/compose && gradle :core:test");
        assert!(kt.contains("MASON_SKIP_COMPOSE") && !kt.contains("MASON_SKIP_SWIFT"));
        assert_eq!(client_guard_note("cargo test -p mason-core"), "");
    }

    #[test]
    fn a_failure_is_excused_only_when_every_failing_test_fails_at_the_base() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(all_excused(&s(&["a"]), &s(&["a", "z"])));
        assert!(!all_excused(&s(&["a", "b"]), &s(&["a"])));
        assert!(!all_excused(&s(&["a"]), &[]));
        assert!(!all_excused(&[], &s(&["a"])));
    }

    #[test]
    fn each_test_is_excused_on_its_own() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(at_base(&s(&["a", "b"]), &s(&["a", "z"])), s(&["a"]));
        assert!(at_base(&s(&["b"]), &s(&["a"])).is_empty());
    }

    #[test]
    fn the_base_runs_once_per_base_command_and_test_set() {
        let dir = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(dir.path().join("s.db")).unwrap();
        let runs = std::cell::Cell::new(0);
        let k = key_of("cargo test -- --exact 'a'");
        let mut run = || {
            runs.set(runs.get() + 1);
            Some(vec!["a".to_string()])
        };
        assert_eq!(
            cached_failures(&store, "b1", &k, &mut run),
            Some(vec!["a".to_string()])
        );
        assert_eq!(
            cached_failures(&store, "b1", &k, &mut run),
            Some(vec!["a".to_string()])
        );
        assert_eq!(runs.get(), 1, "the second task used the cache");
        // Another base, or another test set, runs again.
        cached_failures(&store, "b2", &k, &mut run);
        cached_failures(&store, "b1", &key_of("cargo test -- --exact 'b'"), &mut run);
        assert_eq!(runs.get(), 3);
        // A run that gave no result is not cached.
        let mut none = || None;
        assert_eq!(cached_failures(&store, "b3", &k, &mut none), None);
        assert!(store.baseline("b3", &k).unwrap().is_none());
    }

    #[test]
    fn a_test_class_is_what_precedes_the_last_separator() {
        assert_eq!(class_of("MascotTest > a b").as_deref(), Some("MascotTest"));
        assert_eq!(class_of("a::b::c").as_deref(), Some("a::b"));
        assert_eq!(
            class_of("pkg.MascotTest.go").as_deref(),
            Some("pkg.MascotTest")
        );
        assert_eq!(
            class_of("MascotTests/testA").as_deref(),
            Some("MascotTests")
        );
        assert_eq!(class_of("plain"), None);
    }

    #[test]
    fn a_fix_title_names_the_test_and_the_base() {
        assert!(is_fix_title("a::b fails on 1234567890", "a::b"));
        assert!(!is_fix_title("a::b is slow", "a::b"));
        assert!(!is_fix_title("c fails on 1234567890", "a::b"));
    }

    #[test]
    fn a_red_on_a_node_is_checked_on_that_node_and_one_on_github_on_github() {
        let n = RedPlace::Node("n1".into());
        assert_eq!(
            choose_spot(&n, false, false, true, None, true),
            Spot::Node("n1".into())
        );
        assert_eq!(
            choose_spot(&RedPlace::GitHub, false, false, true, None, true),
            Spot::GitHub
        );
        // GitHub cannot take it: here, in a slot under the heat hold as before.
        assert_eq!(
            choose_spot(&RedPlace::GitHub, false, false, false, None, false),
            Spot::Here
        );
    }

    #[test]
    fn a_red_here_goes_away_only_when_the_mode_sends_runs_away_and_the_mac_is_held() {
        let h = RedPlace::Here;
        assert_eq!(
            choose_spot(&h, false, false, true, Some("n1".into()), true),
            Spot::Here
        );
        assert_eq!(
            choose_spot(&h, false, true, false, Some("n1".into()), true),
            Spot::Here
        );
        assert_eq!(
            choose_spot(&h, false, true, true, Some("n1".into()), true),
            Spot::Node("n1".into())
        );
        assert_eq!(choose_spot(&h, false, true, true, None, true), Spot::GitHub);
        assert_eq!(choose_spot(&h, false, true, true, None, false), Spot::Here);
    }

    #[test]
    fn a_coordinator_keeps_node_affinity_and_uses_node_room_github_or_a_node_wait() {
        let red = RedPlace::Node("red-node".into());
        assert_eq!(
            choose_spot(&red, true, false, false, Some("other".into()), true),
            Spot::Node("red-node".into())
        );
        assert_eq!(
            choose_spot(&red, true, false, false, None, false),
            Spot::Node("red-node".into())
        );
        for red in [RedPlace::Here, RedPlace::GitHub] {
            assert_eq!(
                choose_spot(&red, true, false, false, Some("room".into()), true),
                Spot::Node("room".into())
            );
            assert_eq!(
                choose_spot(&red, true, false, false, None, true),
                Spot::GitHub
            );
            assert_eq!(
                choose_spot(&red, true, false, false, None, false),
                Spot::WaitForNode
            );
        }
    }

    #[test]
    fn a_node_red_note_can_use_a_suite_or_empty_scope() {
        for scope in ["cargo_workspace", ""] {
            let t = tempfile::tempdir().unwrap();
            std::fs::write(t.path().join(format!("node-red-r7-{scope}")), "n1").unwrap();
            assert_eq!(red_place(t.path(), 7, "test"), RedPlace::Node("n1".into()));
            note_red_place(t.path(), 7, "test", true);
            assert_eq!(red_place(t.path(), 7, "test"), RedPlace::Node("n1".into()));
            assert_eq!(red_place(t.path(), 8, "test"), RedPlace::Here);
        }
    }

    #[test]
    fn where_a_red_ran_is_kept_beside_the_step_results() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(red_place(t.path(), 4, "test"), RedPlace::Here);
        note_red_place(t.path(), 4, "test", true);
        assert_eq!(red_place(t.path(), 4, "test"), RedPlace::GitHub);
        assert_eq!(red_place(t.path(), 5, "test"), RedPlace::Here);
        note_red_place(t.path(), 4, "test", false);
        assert_eq!(red_place(t.path(), 4, "test"), RedPlace::Here);
    }
}

#[cfg(test)]
mod off_base_tests {
    use super::not_on;
    use mason_landing::git;

    #[test]
    fn only_a_known_commit_the_base_does_not_hold_is_off_it() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let run = |args: &[&str]| git::run(repo, args).unwrap();
        run(&["init", "-q", "-b", "develop"]);
        let commit = |name: &str| {
            std::fs::write(repo.join(name), name).unwrap();
            run(&["add", name]);
            run(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-q",
                "-m",
                name,
            ]);
            git::rev_parse(repo, "HEAD").unwrap()
        };
        let landed = commit("one");
        run(&["checkout", "-q", "-b", "mason/int/ahead"]);
        let unlanded = commit("two");
        run(&["checkout", "-q", "develop"]);
        let bases = ["origin/develop".to_string(), "develop".to_string()];
        assert!(!not_on(repo, &bases, &landed));
        assert!(not_on(repo, &bases, &unlanded));
        // A name git does not know, and a base it cannot read, say nothing.
        assert!(!not_on(
            repo,
            &bases,
            "0123456789012345678901234567890123456789"
        ));
        assert!(!not_on(repo, &["nowhere".to_string()], &unlanded));
        run(&["merge", "-q", "--ff-only", "mason/int/ahead"]);
        assert!(!not_on(repo, &bases, &unlanded), "it landed");
    }
}
