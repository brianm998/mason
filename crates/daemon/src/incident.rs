// SPDX-License-Identifier: GPL-3.0-or-later

//! One incident per break of the base branch (task 4320).
//!
//! Each place that notices a red reports it here ([`report`]). A red joins the open incident
//! that shares a failing name or the same first error (run-specific parts removed), or one whose
//! names its failing exit script ran into. Joining adds the names and evidence to the incident's
//! fix task and files nothing; only a red no incident knows opens one. A commit alone never
//! joins: distinct causes at one commit stay apart, as the known-red ceiling counts them.
//!
//! An incident is closed by the tip's verdict ([`on_verdict`]) or by a close that MASON proved
//! for its fix task ([`closed_by`]). One whose fix landed and whose name is still red reopens
//! the landed task instead of filing a second one.
//!
//! The incidents of a project are one JSON value in the store's `meta` table. Nothing here
//! excuses a red: a red that joins is still red.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_core::failure_cause::reports_no_failure;
use mason_core::{Effect, EventKind, LandedOutcome, Priority, ProjectId, State, TaskId};
use mason_core::{Task, TrustSource};
use mason_landing::git;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Serialises every read and rewrite of the incidents, and with them every filing.
static LOCK: Mutex<()> = Mutex::new(());

/// Closed incidents kept per project.
const KEEP_CLOSED: usize = 50;

/// How long the run at the tip may wait for a test slot before the red is filed without it.
const PROBE_WAIT: Duration = Duration::from_secs(600);

/// A red as one filer saw it.
#[derive(Clone, Debug)]
pub struct Red<'a> {
    pub project: ProjectId,
    /// The suite or CI workflow; empty when none is named.
    pub suite: &'a str,
    /// The failing tests and scripts, when the run named them.
    pub names: Vec<String>,
    /// The first error; empty when there is none.
    pub error: &'a str,
    /// The run's output, read for what a failing exit script ran into.
    pub output: &'a str,
    /// The base commit it was seen at.
    pub at: &'a str,
    /// The line a fix task that this red joins is given; may be empty.
    pub evidence: String,
    /// The red stops work: its fix is urgent.
    pub urgent: bool,
    /// Join an incident whose names `output` mentions, whatever failed (a diagnosis).
    pub by_mention: bool,
    /// What a fix task filed for this red repairs, as far as the filer knows (#5055).
    pub cause: Cause,
}

/// The landed change behind a red.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cause {
    /// The filer does not know: the landing of the incident's first bad commit, if it is one.
    #[default]
    FirstBad,
    /// The filer knows the batch.
    Batch(u64, crate::fix_cause::How),
    /// The filer looked and could not tell: record nothing.
    Unknown,
}

impl<'a> Red<'a> {
    pub fn new(project: ProjectId, suite: &'a str, at: &'a str) -> Red<'a> {
        Red {
            project,
            suite,
            names: vec![],
            error: "",
            output: "",
            at,
            evidence: String::new(),
            urgent: true,
            by_mention: false,
            cause: Cause::default(),
        }
    }
}

/// The fix task to file for a red that no incident knows.
pub struct Filing {
    pub title: String,
    pub body: String,
    pub priority: Priority,
    pub trust: TrustSource,
    pub proposed: bool,
    pub explored: bool,
    pub blockers: Vec<TaskId>,
}

impl Filing {
    /// An urgent owner task, as the red filers file them.
    pub fn urgent(title: String, body: String) -> Filing {
        Filing {
            title,
            body,
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            proposed: false,
            explored: false,
            blockers: vec![],
        }
    }
}

/// Where an incident stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Open,
    /// Its fix task has landed; the tip has not proved its names green.
    FixLanded,
    Closed,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::FixLanded => "fix landed",
            Status::Closed => "closed",
        }
    }

    fn parse(s: &str) -> Status {
        match s {
            "fix landed" => Status::FixLanded,
            "closed" => Status::Closed,
            _ => Status::Open,
        }
    }
}

/// One break of the base branch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Incident {
    pub id: u64,
    /// The suite or CI workflow the first red that named one was seen in.
    pub suite: String,
    pub names: Vec<String>,
    /// First errors, normalised.
    pub errors: Vec<String>,
    /// The first commit it was seen red at, when known.
    pub first_bad: String,
    /// The latest commit it was seen red at.
    pub last_bad: String,
    pub fix: Option<u64>,
    pub state: Status,
    pub opened_ms: u64,
    /// The commit that closed it.
    pub closed_by: String,
    /// Why its break was not reverted by MASON itself (#4321), one entry per reason.
    pub refused: Vec<String>,
}

impl Incident {
    fn json(&self) -> Value {
        json!({
            "id": self.id, "suite": self.suite, "names": self.names, "errors": self.errors,
            "first_bad": self.first_bad, "last_bad": self.last_bad, "fix": self.fix,
            "state": self.state.name(), "opened_ms": self.opened_ms,
            "closed_by": self.closed_by, "refused": self.refused,
        })
    }

    fn of(v: &Value) -> Incident {
        let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let list = |k: &str| -> Vec<String> {
            v[k].as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        };
        Incident {
            id: v["id"].as_u64().unwrap_or(0),
            suite: text("suite"),
            names: list("names"),
            errors: list("errors"),
            first_bad: text("first_bad"),
            last_bad: text("last_bad"),
            fix: v["fix"].as_u64(),
            state: Status::parse(&text("state")),
            opened_ms: v["opened_ms"].as_u64().unwrap_or(0),
            closed_by: text("closed_by"),
            refused: list("refused"),
        }
    }

    /// The card's line: the names, the age, the fix and the state.
    pub fn line(&self, base: &str, now: u64) -> String {
        let mut what: Vec<String> = self
            .names
            .iter()
            .take(3)
            .map(|n| format!("`{n}`"))
            .collect();
        if self.names.len() > 3 {
            what.push(format!("and {} more", self.names.len() - 3));
        }
        if what.is_empty() {
            what.extend(self.errors.first().cloned());
        }
        let mins = now.saturating_sub(self.opened_ms) / 60_000;
        let age = if mins < 60 {
            format!("{mins} min")
        } else {
            format!("{} h", mins / 60)
        };
        let fix = self
            .fix
            .map_or_else(|| "no fix task".to_string(), |n| format!("fix #{n}"));
        let what = if what.is_empty() {
            String::new()
        } else {
            format!(" {}", what.join(", "))
        };
        let refused = self
            .refused
            .last()
            .map_or_else(String::new, |why| format!("; not reverted: {why}"));
        format!(
            "{base} red for {age}:{what} ({fix}, {}{refused})",
            self.state.name()
        )
    }
}

fn key(project: &str) -> String {
    format!("incidents:{project}")
}

fn load(d: &Daemon, project: &str) -> Vec<Incident> {
    d.store
        .meta(&key(project))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_array().map(|a| a.iter().map(Incident::of).collect()))
        .unwrap_or_default()
}

fn save(d: &Daemon, project: &str, list: &[Incident]) {
    let closed = list.iter().filter(|i| i.state == Status::Closed).count();
    let mut drop = closed.saturating_sub(KEEP_CLOSED);
    let kept: Vec<Value> = list
        .iter()
        .filter(|i| {
            let old = i.state == Status::Closed && drop > 0;
            if old {
                drop -= 1;
            }
            !old
        })
        .map(Incident::json)
        .collect();
    let text = Value::Array(kept).to_string();
    if let Err(e) = d
        .store
        .edit_meta(&key(project), move |_| Some(text.clone()))
    {
        tracing::warn!(project, "cannot keep the incidents: {e}");
    }
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn task_of(d: &Daemon, n: u64) -> Option<Task> {
    d.world().ok()?.tasks.get(&TaskId(n)).cloned()
}

fn landed(t: &Task) -> bool {
    t.state == State::Landed && t.landed == Some(LandedOutcome::Merged)
}

/// Set each unclosed incident's state from its fix task.
fn refresh(d: &Daemon, list: &mut [Incident]) {
    for i in list.iter_mut().filter(|i| i.state != Status::Closed) {
        let done = i
            .fix
            .and_then(|n| task_of(d, n))
            .is_some_and(|t| landed(&t));
        i.state = if done {
            Status::FixLanded
        } else {
            Status::Open
        };
    }
}

/// The unclosed incidents of `project`, oldest first.
pub fn open_of(d: &Daemon, project: &str) -> Vec<Incident> {
    let mut list = load(d, project);
    refresh(d, &mut list);
    list.retain(|i| i.state != Status::Closed);
    list
}

/// Every incident of `project` that is kept, the closed ones too.
pub fn all_of(d: &Daemon, project: &str) -> Vec<Incident> {
    let mut list = load(d, project);
    refresh(d, &mut list);
    list
}

// ---- matching ---------------------------------------------------------------------------------

/// A name that says which test or script failed (not `build` or a compiler line).
fn real(n: &str) -> bool {
    n != "build"
        && mason_testing::gates::is_test_name(n)
        && !crate::baselift::is_pseudo(n)
        && crate::exhausted::ran(n)
}

/// `error` with its run-specific parts removed, when it says enough to tell one cause from
/// another: a line every red of a kind shows (`assertion failed`, `cargo-workspace failed`)
/// does not.
pub fn telling(error: &str) -> Option<String> {
    let n = mason_testing::basered::normalise(error);
    let low = n.to_lowercase();
    let generic = [
        "assertion left",
        "assertion failed",
        "process exited",
        "could not compile",
        "test failed, to rerun",
        "build failed",
        "test result:",
        "aborting due to",
        "exit status",
        "process completed with exit code",
        "operation was canceled",
        "thread 'main' panicked",
        "thread '<unnamed>' panicked",
    ];
    let words = low.split(' ').count();
    let empty = n.len() < 10
        || generic.iter().any(|g| low.contains(g))
        || (words <= 2 && low.ends_with(" failed"))
        || (low.starts_with("test ") && low.ends_with(" fails"));
    (!empty).then_some(n)
}

/// The lines of `output` that report a failure, and the names listed under a `failures:` line
/// (up to the next blank or `test result:` line), which say so without the word. A runner's `|`
/// in front is removed.
fn failing_lines(output: &str) -> String {
    let mut listed = false;
    let mut out: Vec<&str> = vec![];
    for l in output.lines() {
        let t = l.trim_start();
        let t = t.strip_prefix('|').unwrap_or(t).trim();
        if listed && !t.is_empty() && !t.starts_with("test result:") {
            out.push(t);
            continue;
        }
        listed = t == "failures:";
        let low = t.to_lowercase();
        if !reports_no_failure(t)
            && ["fail", "panicked", "error"]
                .iter()
                .any(|w| low.contains(w))
        {
            out.push(t);
        }
    }
    out.join("\n")
}

/// The first word of a runner's `FAIL sNNN` or `NOT RUN sNNN` line.
fn failed_script(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix("FAIL ")
        .or_else(|| line.strip_prefix("NOT RUN "))?;
    Some(crate::suites::exit_id(rest)).filter(|id| crate::suites::is_script_id(id))
}

/// The part of `output` that belongs to the scripts `ids`. A runner's output holds several
/// scripts: each one's lines are indented `    | ` after its `FAIL` line. Indented lines ahead of
/// every runner line lost their `FAIL` line to the tail's cut: they are `ids`' when none of those
/// has a `FAIL` line of its own. Output with no such lines is one script's log, whole.
fn script_part(output: &str, ids: &[&str]) -> String {
    const INDENT: &str = "    | ";
    let indented = |l: &str| l.starts_with(INDENT) || l == INDENT.trim_end();
    if ids.is_empty() || !output.lines().any(indented) {
        return output.to_string();
    }
    let headed = output
        .lines()
        .filter_map(failed_script)
        .any(|s| ids.contains(&s));
    let mut mine = !headed;
    let mut out: Vec<&str> = vec![];
    for l in output.lines() {
        if let Some(id) = failed_script(l) {
            mine = ids.contains(&id);
        } else if l.starts_with("PASS ") || l.starts_with("MASON-EXIT-TIME ") {
            mine = false;
        } else if mine && indented(l) {
            out.push(l);
        }
    }
    out.join("\n")
}

/// The ids of the exit scripts `red` names.
fn scripts_of<'a>(red: &'a Red) -> Vec<&'a str> {
    red.names
        .iter()
        .map(|n| crate::suites::exit_id(n))
        .filter(|id| crate::suites::is_script_id(id))
        .collect()
}

/// The error lines of a compile failure in `output`; empty when it is none.
fn compile_errors(output: &str) -> Vec<&str> {
    if !output.contains("could not compile") && !output.contains("error[E") {
        return vec![];
    }
    output
        .lines()
        .map(str::trim)
        .filter(|l| {
            let t = l.strip_prefix('|').unwrap_or(l).trim_start();
            t.starts_with("error:") || t.starts_with("error[")
        })
        .collect()
}

/// What a red's output says went wrong, for [`Red::error`]: every compiler error line of a
/// compile failure, one per line, else the first failing line that [`telling`] accepts and that
/// is this red's own: it names one of the red's tests, or stands in a red script's part of a
/// runner's output. Where no line names a test, the first compile error or failing line of the
/// red's part. Empty when nothing tells.
pub(crate) fn error_of(red: &Red) -> String {
    let scripts = scripts_of(red);
    let part = script_part(red.output, &scripts);
    let cut_out = !scripts.is_empty() && part != red.output;
    let own = |l: &str| {
        cut_out
            || red
                .names
                .iter()
                .any(|n| mason_core::ci_watch::mentions(l, n))
    };
    let lines = compile_errors(&part);
    if !lines.is_empty() {
        let told: Vec<&str> = lines.into_iter().filter(|l| telling(l).is_some()).collect();
        return told.join("\n");
    }
    let failing = failing_lines(&part);
    let tells = |l: &&str| !l.starts_with("FAIL ") && telling(l).is_some();
    failing
        .lines()
        .filter(tells)
        .find(|l| own(l))
        // No line names a red test: the part's first compile error (Kotlin's `e: ` lines say
        // neither "error" nor "fail"), else its first failing line.
        .or_else(|| {
            part.lines()
                .map(str::trim)
                .filter(|l| l.starts_with("e: "))
                .find(tells)
        })
        .or_else(|| failing.lines().find(tells))
        .unwrap_or("")
        .to_string()
}

/// A normalised error without what only one reporter puts in front of it: the compiler's
/// `error:` or `error[..]:`, and the file the CI watch names.
fn bare(mut e: &str) -> &str {
    loop {
        let rest = if let Some(r) = e.strip_prefix("error: ") {
            r
        } else if let Some(r) = e.strip_prefix("<path> ") {
            r
        } else if let Some((_, r)) = e.strip_prefix("error[").and_then(|r| r.split_once(": ")) {
            r
        } else {
            return e;
        };
        e = rest;
    }
}

/// Each line of `error` that [`telling`] accepts.
fn told(error: &str) -> impl Iterator<Item = String> + '_ {
    error.lines().filter_map(telling)
}

fn matches(i: &Incident, red: &Red) -> bool {
    let names: Vec<&String> = red.names.iter().filter(|n| real(n)).collect();
    if names.iter().any(|n| i.names.contains(n)) {
        return true;
    }
    if told(red.error).any(|e| i.errors.iter().any(|x| bare(x) == bare(&e))) {
        return true;
    }
    let script = names
        .iter()
        .any(|n| crate::suites::is_script_id(crate::suites::exit_id(n)));
    let text = if red.by_mention {
        red.output.to_string()
    } else if script {
        failing_lines(&script_part(red.output, &scripts_of(red)))
    } else {
        return false;
    };
    i.names
        .iter()
        .any(|n| mason_core::ci_watch::mentions(&text, n))
}

/// Keep what `red` says on the incident.
fn absorb(i: &mut Incident, red: &Red) {
    for n in red.names.iter().filter(|n| real(n)) {
        if !i.names.contains(n) {
            i.names.push(n.clone());
        }
    }
    for e in told(red.error) {
        if !i.errors.contains(&e) {
            i.errors.push(e);
        }
    }
    if i.suite.is_empty() {
        i.suite = red.suite.to_string();
    }
    if i.first_bad.is_empty() {
        i.first_bad = red.at.to_string();
    }
    if !red.at.is_empty() {
        i.last_bad = red.at.to_string();
    }
}

/// Add the red's names and evidence to the fix task. An urgent red raises it and marks its own
/// check, so a light landing of the fix still runs that check.
fn add_to_task(d: &Arc<Daemon>, task: u64, red: &Red) {
    let Some(t) = task_of(d, task) else { return };
    if t.state.is_terminal() {
        return;
    }
    let mut lines: Vec<String> = red
        .names
        .iter()
        .filter(|n| real(n) && !t.body.contains(&format!("`{n}`")))
        .map(|n| format!("- `{n}`"))
        .collect();
    lines.push(red.evidence.clone());
    if red.urgent && !red.suite.is_empty() && !red.at.is_empty() {
        let checks = crate::redfix::checks_of([t.body.as_str()]);
        if !checks.iter().any(|c| c == red.suite) {
            lines.push(crate::redfix::mark_line(&crate::redfix::signature(
                red.suite, red.at,
            )));
        }
    }
    let body = crate::redfix::with_lines(&t.body, &lines);
    let priority = if red.urgent {
        Priority::Urgent
    } else {
        t.priority
    };
    if body.is_none() && priority == t.priority {
        return;
    }
    let _ = d.emit(EventKind::TrackerEdited {
        task: t.id,
        title: t.title.clone(),
        body: body.unwrap_or(t.body),
        priority,
    });
}

/// Send the landed fix task back to developing with the red as its feedback.
fn reopen_fix(d: &Arc<Daemon>, task: u64, red: &Red) -> bool {
    let names = red.names.join(", ");
    let reason = format!(
        "still red on the base after the fix landed, at {}",
        crate::basecheck::short(red.at)
    );
    let feedback = format!(
        "Your fix landed and the base is {reason}.\nFailing: {names}\nFirst error: {}\n{}\n",
        red.error, red.evidence
    );
    if !crate::jobs::reopen(d, TaskId(task), &reason, &feedback) {
        return false;
    }
    add_to_task(d, task, red);
    true
}

fn emit(d: &Arc<Daemon>, project: ProjectId, f: Filing) -> Option<u64> {
    let a = d
        .emit(EventKind::TaskFiled {
            project,
            title: f.title,
            body: f.body,
            priority: f.priority,
            trust: f.trust,
            explored: f.explored,
            proposed: f.proposed,
            blockers: f.blockers,
            not_before: None,
        })
        .map_err(|e| tracing::warn!("fix task not filed: {e}"))
        .ok()?;
    a.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(task.0),
        _ => None,
    })
}

fn name_of(d: &Daemon, pid: ProjectId) -> Option<String> {
    d.project(pid).map(|p| p.id.clone())
}

/// The incident that holds `task`, else the one `red` matches, else a new one. It gets `task`.
fn hold(d: &Daemon, list: &mut Vec<Incident>, task: u64, red: &Red) {
    let open = |i: &&mut Incident| i.state != Status::Closed;
    let at = list
        .iter_mut()
        .filter(open)
        .position(|i| i.fix == Some(task))
        .or_else(|| list.iter_mut().filter(open).position(|i| matches(i, red)));
    match at {
        Some(at) => {
            let Some(i) = list.iter_mut().filter(open).nth(at) else {
                return;
            };
            absorb(i, red);
            if i.fix
                .and_then(|n| task_of(d, n))
                .is_none_or(|t| t.state.is_terminal() && !landed(&t))
            {
                i.fix = Some(task);
            }
        }
        None => open_new(list, Some(task), red),
    }
}

fn open_new(list: &mut Vec<Incident>, fix: Option<u64>, red: &Red) {
    let mut i = Incident {
        id: list.iter().map(|i| i.id).max().unwrap_or(0) + 1,
        fix,
        opened_ms: now_ms(),
        ..Incident::default()
    };
    absorb(&mut i, red);
    list.push(i);
}

/// `red` is on the fix task `task`, which a filer found for itself: keep it on that task's
/// incident and give the task the names and evidence.
pub fn attach(d: &Arc<Daemon>, task: u64, red: &Red) {
    let Some(project) = name_of(d, red.project) else {
        return;
    };
    let _g = lock();
    let mut list = load(d, &project);
    refresh(d, &mut list);
    hold(d, &mut list, task, red);
    add_to_task(d, task, red);
    save(d, &project, &list);
}

/// The commit `task` last landed as: the head of the newest batch that lists it as landed.
fn landed_commit(d: &Daemon, pid: ProjectId, task: u64) -> Option<String> {
    let rows = d.store.batches(Some(&name_of(d, pid)?), 500).ok()?;
    rows.into_iter()
        .find(|b| {
            !b.head.is_empty()
                && b.landed
                    .split(',')
                    .any(|t| t.trim().parse::<u64>() == Ok(task))
        })
        .map(|b| b.head)
}

/// Was a red seen at `at` without what the fix task `task` landed? `false` when either commit
/// cannot be resolved.
fn predates_fix(d: &Daemon, pid: ProjectId, at: &str, task: u64) -> bool {
    let Some(p) = d.project(pid) else {
        return false;
    };
    if at.len() < 7 || !at.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let commit = |rev: &str| {
        git::rev_parse(&p.path, &format!("{rev}^{{commit}}"))
            .ok()
            .map(|s| s.trim().to_string())
    };
    let (Some(at), Some(fix)) = (
        commit(at),
        landed_commit(d, pid, task).and_then(|c| commit(&c)),
    ) else {
        return false;
    };
    !git::is_ancestor(&p.path, &fix, &at)
}

/// The one way a red of the base is filed. `known` is the filer's own look for a task that
/// already covers it; `make` builds the task for a red nothing holds, or `None` to file nothing.
/// Returns the task the red is on now; `None` when it is fixed on the tip, was seen at a commit
/// without its incident's landed fix, or nothing was filed.
///
/// Must not be called with [`crate::basecheck::FILING`] held: it may run tests.
pub fn report(
    d: &Arc<Daemon>,
    red: &Red,
    known: impl FnOnce() -> Option<u64>,
    make: impl FnOnce() -> Option<Filing>,
) -> Option<u64> {
    let project = name_of(d, red.project)?;
    if fixed_on_tip(d, red) {
        tracing::info!(
            project = %project,
            suite = red.suite,
            at = red.at,
            names = ?red.names,
            "red already fixed on the tip: nothing filed"
        );
        return None;
    }
    let _g = lock();
    let mut list = load(d, &project);
    refresh(d, &mut list);
    if let Some(task) = known() {
        hold(d, &mut list, task, red);
        add_to_task(d, task, red);
        save(d, &project, &list);
        return Some(task);
    }
    let found = list
        .iter()
        .position(|i| i.state != Status::Closed && matches(i, red));
    if let Some(at) = found {
        let fix = list[at].fix.and_then(|n| task_of(d, n));
        if let Some(t) = fix
            .as_ref()
            .filter(|t| landed(t) && predates_fix(d, red.project, red.at, t.id.0))
        {
            tracing::info!(
                project = %project,
                suite = red.suite,
                at = red.at,
                names = ?red.names,
                fix = t.id.0,
                "red of a commit without the landed fix: nothing reopened or filed"
            );
            return None;
        }
        let joined = match fix {
            // A ticket still waiting for the owner's approval fixes nothing that stops work.
            Some(t) if !(t.state.is_terminal() || red.urgent && t.state == State::Proposed) => {
                add_to_task(d, t.id.0, red);
                Some(t.id.0)
            }
            Some(t) if landed(&t) && reopen_fix(d, t.id.0, red) => {
                list[at].state = Status::Open;
                Some(t.id.0)
            }
            _ => None,
        };
        let mut filed = None;
        let joined = joined.or_else(|| {
            let task = emit(d, red.project, make()?)?;
            list[at].fix = Some(task);
            list[at].state = Status::Open;
            filed = Some(task);
            Some(task)
        });
        absorb(&mut list[at], red);
        save(d, &project, &list);
        if let Some(task) = filed {
            note_cause(d, task, red, &list[at].first_bad);
        }
        return joined;
    }
    if older_than_a_close(d, &list, red) {
        tracing::info!(
            project = %project,
            suite = red.suite,
            at = red.at,
            names = ?red.names,
            "red of a commit older than what closed its incident: nothing filed"
        );
        return None;
    }
    let task = emit(d, red.project, make()?)?;
    open_new(&mut list, Some(task), red);
    save(d, &project, &list);
    if let Some(i) = list.last() {
        note_cause(d, task, red, &i.first_bad);
    }
    Some(task)
}

/// Record what the newly filed fix task `task` repairs.
fn note_cause(d: &Daemon, task: u64, red: &Red, first_bad: &str) {
    use crate::fix_cause::{self, How};
    match red.cause {
        Cause::FirstBad => {
            fix_cause::of_commit(d, red.project, task, first_bad, How::FirstBad);
        }
        Cause::Batch(batch, how) => fix_cause::of_batch(d, red.project, task, batch, how),
        Cause::Unknown => {}
    }
}

/// Was `red` seen at a commit that the commit which closed its matching incident descends from?
/// Then that close answered it. A red at or after the closing commit is a new break.
fn older_than_a_close(d: &Daemon, list: &[Incident], red: &Red) -> bool {
    let Some(p) = d.project(red.project) else {
        return false;
    };
    if red.at.len() < 7 || !red.at.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let commit = |rev: &str| {
        git::rev_parse(&p.path, &format!("{rev}^{{commit}}"))
            .ok()
            .map(|s| s.trim().to_string())
    };
    let Some(at) = commit(red.at) else {
        return false;
    };
    list.iter()
        .filter(|i| i.state == Status::Closed && !i.closed_by.is_empty() && matches(i, red))
        .filter_map(|i| commit(&i.closed_by))
        .any(|closed| closed != at && git::is_ancestor(&p.path, &at, &closed))
}

/// An agent's report `said` names a test of an open incident of `project`: add it, quoted so that
/// none of it reads as a marker or a list of the task's own, to that incident's fix task. The
/// reporter's own task `from` is not given its own report back. Returns the fix task, and whether
/// it holds the report: one task adds at most `most` to it.
pub(crate) fn add_report(
    d: &Arc<Daemon>,
    project: &str,
    from: u64,
    said: &str,
    most: u32,
) -> Option<(u64, bool)> {
    let _g = lock();
    let mut list = load(d, project);
    refresh(d, &mut list);
    let task = list
        .iter()
        .filter(|i| i.state == Status::Open)
        .filter(|i| {
            i.names
                .iter()
                .any(|n| mason_core::ci_watch::mentions(said, n))
        })
        .filter_map(|i| i.fix)
        .find(|n| *n != from && task_of(d, *n).is_some_and(|t| !t.state.is_terminal()))?;
    let quoted: Vec<String> = said.lines().take(60).map(|l| format!("> {l}")).collect();
    let by = format!("Also reported by #{from}:\n");
    let note = format!("{by}{}", quoted.join("\n"));
    let t = task_of(d, task)?;
    if !t.body.contains(&note) {
        if t.body.matches(&by).count() >= most as usize {
            return Some((task, false));
        }
        d.emit(EventKind::TrackerEdited {
            task: t.id,
            title: t.title.clone(),
            body: format!("{}\n\n{note}\n", t.body.trim_end()),
            priority: t.priority,
        })
        .map_err(|e| tracing::warn!("#{task}: report not added: {e}"))
        .ok()?;
    }
    Some((task, true))
}

/// Is `task` the fix of one of the incidents kept for `project`?
pub(crate) fn is_fix_of_one(d: &Daemon, project: &str, task: u64) -> bool {
    load(d, project).iter().any(|i| i.fix == Some(task))
}

// ---- the tip ----------------------------------------------------------------------------------

/// Is the red of an older commit already gone on the tip? A green verdict of the tip says so for
/// tests; otherwise the failing names are run there. Anything that cannot be told is `false`.
fn fixed_on_tip(d: &Arc<Daemon>, red: &Red) -> bool {
    let Some(p) = d.project(red.project).cloned() else {
        return false;
    };
    if red.at.len() < 7 || !red.at.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let commit = |rev: &str| {
        git::rev_parse(&p.path, &format!("{rev}^{{commit}}"))
            .ok()
            .map(|s| s.trim().to_string())
    };
    let (Some(at), Some(tip)) = (commit(red.at), commit(&p.base_ref())) else {
        return false;
    };
    if at == tip || !git::is_ancestor(&p.path, &at, &tip) {
        return false;
    }
    let scripts = red
        .names
        .iter()
        .any(|n| crate::suites::is_script_id(crate::suites::exit_id(n)));
    let green = crate::base_verdict::verdict_of(d, &p.id, &tip)
        .is_some_and(|v| v.state == crate::base_verdict::State::Green);
    // Not every exit script is part of a verdict, so those are run.
    if green && !scripts {
        return true;
    }
    run_on_tip(d, red.project, red.suite, &red.names, &tip)
        .is_some_and(|failing| failing.is_empty())
}

/// Run `names` of `suite` at `tip`: the ones that failed, or `None` when that cannot be told (a
/// name that is no test, no suite that can run them, or no run).
pub(crate) fn run_on_tip(
    d: &Arc<Daemon>,
    pid: ProjectId,
    suite: &str,
    names: &[String],
    tip: &str,
) -> Option<Vec<String>> {
    if names.is_empty() || !names.iter().all(|n| real(n)) {
        return None;
    }
    let scripts = names
        .iter()
        .any(|n| crate::suites::is_script_id(crate::suites::exit_id(n)));
    let def = d.current_def(pid);
    let suite = def.testing.suite(suite).cloned().or_else(|| {
        let name = crate::full_causes::suite_of(d, pid, scripts, &[])?;
        def.testing.suite(&name).cloned()
    })?;
    let started = Instant::now();
    crate::redwatch::probe(d, pid, &suite, tip, names, &|| {
        started.elapsed() > PROBE_WAIT
    })
}

/// Close only the incidents actually checked, while the tip and the set of reds still match.
pub(crate) fn close_green(d: &Daemon, project: &str, checked: &[Incident], commit: &str) -> bool {
    let _g = lock();
    let Some(p) = d.project_id_by_name(project).and_then(|id| d.project(id)) else {
        return false;
    };
    let rev = format!("{}^{{commit}}", p.base_ref());
    if !mason_landing::git::rev_parse(&p.path, &rev).is_ok_and(|tip| tip.trim() == commit) {
        return false;
    }
    let mut list = load(d, project);
    refresh(d, &mut list);
    if !list
        .iter()
        .filter(|i| i.state != Status::Closed)
        .eq(checked)
    {
        return false;
    }
    for i in list.iter_mut().filter(|i| i.state != Status::Closed) {
        i.state = Status::Closed;
        i.closed_by = commit.to_string();
    }
    save(d, project, &list);
    true
}

/// `task` is now the fix of incident `id`.
pub(crate) fn take_over(d: &Daemon, project: &str, id: u64, task: u64) {
    let _g = lock();
    let mut list = load(d, project);
    for i in list
        .iter_mut()
        .filter(|i| i.id == id && i.state != Status::Closed)
    {
        i.fix = Some(task);
        i.state = Status::Open;
    }
    save(d, project, &list);
}

/// Why the green verdict of `green` does not answer what incident `i` last saw at its commit, or
/// `None` when it does. A commit on the base must be in `green`. One that never reached the base
/// (a batch's temporary merge) can be in no commit of it, so `green` must hold what the landed
/// fix task landed. Anything that cannot be told about such a fix keeps the incident open.
fn unanswered(
    d: &Daemon,
    p: &ProjectCfg,
    pid: ProjectId,
    i: &Incident,
    green: &str,
) -> Option<&'static str> {
    let commit = |rev: &str| {
        git::rev_parse(&p.path, &format!("{rev}^{{commit}}"))
            .ok()
            .map(|s| s.trim().to_string())
    };
    let at = commit(&i.last_bad)?;
    if git::is_ancestor(&p.path, &at, green) {
        return None;
    }
    if commit(&p.base_ref()).is_none_or(|tip| git::is_ancestor(&p.path, &at, &tip)) {
        return Some("newer red");
    }
    let held = i.state == Status::FixLanded
        && i.fix
            .and_then(|task| landed_commit(d, pid, task))
            .and_then(|c| commit(&c))
            .is_some_and(|fix| git::is_ancestor(&p.path, &fix, green));
    (!held).then_some("commit not on the base and no landed fix in the verdict")
}

/// The tip's verdict `v` is in. A green one closes every incident it covers: none of its names
/// still in the known-red ledger, and its last red answered ([`unanswered`]). A red one that names a
/// test of an incident whose fix has landed reopens that fix, unless its commit does not hold what
/// the fix landed.
pub fn on_verdict(d: &Arc<Daemon>, pid: ProjectId, v: &crate::base_verdict::Verdict) {
    let Some(p) = d.project(pid).cloned() else {
        return;
    };
    let _g = lock();
    let mut list = load(d, &p.id);
    if list.iter().all(|i| i.state == Status::Closed) {
        return;
    }
    refresh(d, &mut list);
    match v.state {
        crate::base_verdict::State::Green => {
            let now = now_ms();
            let ledger = d.store.ledger().unwrap_or_default();
            let known = |n: &String| {
                ledger.iter().any(|r| {
                    r.source == "base" && r.project == p.id && r.expires_at > now && &r.test == n
                })
            };
            for i in list.iter_mut().filter(|i| i.state != Status::Closed) {
                let why = unanswered(d, &p, pid, i, &v.sha)
                    .or_else(|| i.names.iter().any(known).then_some("name still known red"));
                if let Some(why) = why {
                    tracing::info!(
                        project = %p.id,
                        incident = i.id,
                        at = %v.sha,
                        "left open by a green verdict: {why}"
                    );
                    continue;
                }
                i.state = Status::Closed;
                i.closed_by = v.sha.clone();
                tracing::info!(project = %p.id, incident = i.id, "closed: green at {}", v.sha);
            }
        }
        crate::base_verdict::State::Red => {
            for i in list.iter_mut().filter(|i| i.state == Status::FixLanded) {
                let still: Vec<String> = v
                    .reds
                    .iter()
                    .filter(|r| i.names.contains(&r.test))
                    .map(|r| r.test.clone())
                    .collect();
                let (Some(first), Some(task)) =
                    (v.reds.iter().find(|r| still.contains(&r.test)), i.fix)
                else {
                    continue;
                };
                let mut red = Red::new(pid, &first.suite, &v.sha);
                if predates_fix(d, pid, &v.sha, task) {
                    tracing::info!(
                        project = %p.id,
                        incident = i.id,
                        at = %v.sha,
                        fix = task,
                        "red of a commit without the landed fix: not reopened"
                    );
                    continue;
                }
                red.names = still;
                red.evidence = format!(
                    "Still red at {} after this fix landed.",
                    crate::basecheck::short(&v.sha)
                );
                if reopen_fix(d, task, &red) {
                    i.state = Status::Open;
                    absorb(i, &red);
                }
            }
        }
        crate::base_verdict::State::Untested => return,
    }
    save(d, &p.id, &list);
}

/// MASON did not revert the break of `names` (fix task `fix`): keep `why` on its incident.
pub fn refused(d: &Daemon, pid: ProjectId, fix: Option<u64>, names: &[String], why: &str) {
    let Some(project) = name_of(d, pid) else {
        return;
    };
    let _g = lock();
    let mut list = load(d, &project);
    let Some(i) = list
        .iter_mut()
        .filter(|i| i.state != Status::Closed)
        .find(|i| {
            (fix.is_some() && i.fix == fix) || names.iter().any(|n| real(n) && i.names.contains(n))
        })
    else {
        return;
    };
    let why = why.to_string();
    if !i.refused.contains(&why) {
        i.refused.push(why);
        save(d, &project, &list);
    }
}

/// MASON proved that `commit` fixed what `task` was filed for and closed the task: its incident
/// closes with it.
pub fn closed_by(d: &Daemon, pid: ProjectId, task: u64, commit: &str) {
    let Some(project) = name_of(d, pid) else {
        return;
    };
    let _g = lock();
    let mut list = load(d, &project);
    let mut any = false;
    for i in list
        .iter_mut()
        .filter(|i| i.state != Status::Closed && i.fix == Some(task))
    {
        i.state = Status::Closed;
        i.closed_by = commit.to_string();
        any = true;
    }
    if any {
        save(d, &project, &list);
    }
}

#[cfg(test)]
mod tests {
    use super::{bare, error_of, failing_lines, script_part, telling, Red};

    /// The tail of #4750: the `panicked` line is cut off, and the name stands alone under
    /// `failures:`, behind the runner's `|`.
    const TAIL: &str = "s1080: test the_step_selects_it ... ok\n\
        \x20   |     \"command = \\\"bash scripts/ios-unit.sh\\\"\",\n\
        \x20   | ]\n\
        \x20   | \n\
        \x20   | failures:\n\
        \x20   |     no_suite_command_runs_a_script_by_a_bare_path\n\
        \x20   | \n\
        \x20   | test result: FAILED. 15 passed; 1 failed; 0 ignored\n\
        MASON-EXIT-TIME s1088 36\n\
        PASS s1088\n\
        exit-scripts: 17 passed, 1 failed, 0 not run";

    #[test]
    fn a_name_listed_under_failures_is_kept_without_the_word() {
        let name = "no_suite_command_runs_a_script_by_a_bare_path";
        let kept = failing_lines(&script_part(TAIL, &["s1080"]));
        assert!(kept.lines().any(|l| l == name), "{kept}");
        // Another script's part of the same run is not this one's.
        let two = format!(
            "FAIL s7\n    | error: mine\n{}\nFAIL s9\n    | error: theirs",
            "PASS s8"
        );
        assert_eq!(script_part(&two, &["s7"]), "    | error: mine");
        assert_eq!(script_part(&two, &["s9"]), "    | error: theirs");
    }

    #[test]
    fn a_red_whose_names_no_line_mentions_still_has_an_error() {
        let error = |output: &str| {
            let mut red = Red::new(mason_core::ProjectId(1), "ci", "");
            red.names = vec!["ExportTest.defaultNames".into()];
            red.output = output;
            error_of(&red)
        };
        assert_eq!(
            error("FAIL s7\n> Task :app:compileKotlin FAILED\ne: ExportTest.kt:708:5 Unresolved reference: x"),
            "e: ExportTest.kt:708:5 Unresolved reference: x"
        );
        assert_eq!(
            error("FAIL s7 took too long\nerror: disk quota exceeded here"),
            "error: disk quota exceeded here"
        );
        assert_eq!(error("FAIL s7 took too long\nall fine"), "");
    }

    #[test]
    fn one_compile_error_reads_alike_from_both_reporters() {
        let ci = telling("crates/daemon/tests/it/x.rs: constant `DEF` is never used").unwrap();
        let suite = telling("error: constant `DEF` is never used").unwrap();
        assert_eq!(bare(&ci), bare(&suite));
    }

    #[test]
    fn a_line_every_red_shows_tells_nothing() {
        for e in [
            "",
            "cargo-workspace failed",
            "##[error]Process completed with exit code 101.",
            "test a::b fails",
            "assertion `left == right` failed",
            "error: could not compile `x` (lib) due to 1 previous error",
        ] {
            assert_eq!(telling(e), None, "{e}");
        }
        assert_eq!(
            telling("no row for MASON_X in census.tsv at line 12"),
            telling("no row for MASON_X in census.tsv at line 40")
        );
        assert!(telling("first error").is_some());
    }
}
