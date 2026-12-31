// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules of the base-branch CI watch (decision 0149), with no I/O: runs and jobs
//! in, what to file out. The clock is a parameter, so the long-red rule is tested with
//! an injected one.
//!
//! The rules, ported from starpipe's `watch_develop` (not its code):
//!
//! - **Seeding.** The first time a workflow is seen, its newest run that ended `success`
//!   or `failure` sets each job's baseline. Nothing is filed; a job already red is the
//!   known-red ledger.
//! - **Passed over.** A run that ended otherwise (cancelled by a newer push, ...) says
//!   nothing about the code. A job that is now `skipped` or `neutral` is no longer red.
//! - **A failure that tested nothing.** A finished run that says `failure` with no job `failure`
//!   or `timed_out` is kept on the workflow with the jobs that did not succeed (decision 4570).
//!   `agreement` of them in a row, of one kind (push or full), file one proposed task; any
//!   other finished run of that kind clears it. A `cancelled` run is passed over as before.
//! - **Infrastructure is not a regression.** `cancelled` and `startup_failure` are never
//!   filed. A job that hit its GitHub time limit is not infrastructure on the base branch:
//!   the daemon reads it as `timed_out` (a `cancelled` job inside a finished run whose
//!   annotation says it exceeded the maximum execution time; decision 0660), and `agreement`
//!   distinct runs that timed out with no finished result between file it once, as its own
//!   condition ("exceeds its time limit"). A success or failure clears the count.
//! - **The gate acts at once.** A gate job going red after green is filed (urgent) on that
//!   one run, and holds the freeze until the job is green again.
//! - **Other jobs need agreement.** The first red after green is pending; `agreement`
//!   distinct runs red with no green between file it. A green clears it as a flake.
//! - **Long reds.** A job red for `red_ticket_after` with no open ticket naming it is
//!   filed, and looked at again only after another threshold, and then only for a run
//!   newer than the one its last ticket covered (and, if that ticket landed a change, of
//!   a commit at or after the landing). The same run is never filed twice.
//! - **Dedupe and caps.** Nothing is filed while an open task or issue names the job; with
//!   `max_open_auto` auto-filed tasks open, a red is filed `proposed`.
//! - **Excluded workflows** keep their baseline but are never filed, never freeze and do not
//!   colour the project card. One that fails [`EXCLUDED_RED_RUNS`] finished runs in a row is
//!   named in the watch's status.

use std::collections::{BTreeMap, BTreeSet};

/// What the definition's `[watch.ci]` says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    /// Workflows to watch (run name or workflow file name); empty means all.
    pub workflows: Vec<String>,
    /// Workflows that are no gate: kept for their baseline, never filed, left off the card.
    pub exclude: Vec<String>,
    /// `workflow` (every job in it) or `workflow/job`.
    pub gate: Option<String>,
    /// Distinct red runs, with no green between, before a non-gate job is filed.
    pub agreement: u32,
    pub red_ticket_after_ms: u64,
    pub max_open_auto: u32,
    pub freeze_on_gate: bool,
    /// `auto_approve = "confirmed"` (decision 0798): a red seen on `agreement` finished runs
    /// that ran the job is filed approved; every other red is filed `proposed`.
    pub auto_approve: bool,
    /// With `auto_approve`, how many such tickets are open at once; beyond it they stay proposed.
    pub auto_approve_max: u32,
    /// Look for the one landed batch behind a red gate job and revert it (decision 1401).
    pub auto_revert: bool,
    /// With `auto_revert`: prove the batch and log the revert, but change nothing.
    pub dry_run: bool,
    /// Reverts allowed in any 24 hours.
    pub max_reverts_per_day: u32,
}

impl Rules {
    pub fn watches(&self, workflow: &str) -> bool {
        self.workflows.is_empty() || self.workflows.iter().any(|w| w == workflow)
    }
    pub fn excluded(&self, workflow: &str) -> bool {
        self.exclude.iter().any(|w| w == workflow)
    }
    pub fn is_gate(&self, workflow: &str, job: &str) -> bool {
        match &self.gate {
            None => false,
            Some(g) => match g.split_once('/') {
                Some((w, j)) => w == workflow && j == job,
                None => g == workflow,
            },
        }
    }
}

/// Failed finished runs in a row after which an excluded workflow is named (task 3819).
pub const EXCLUDED_RED_RUNS: usize = 5;

/// The excluded workflows whose last [`EXCLUDED_RED_RUNS`] finished runs all failed. A run
/// that ended otherwise (cancelled by a newer push, skipped) says nothing and is passed over.
pub fn excluded_failing(rules: &Rules, runs: &[RunRec]) -> Vec<String> {
    let failed = |w: &str| {
        let mut verdicts: Vec<(u64, u64, bool)> = runs
            .iter()
            .filter(|r| r.workflow == w)
            .filter_map(|r| {
                let red = match r.conclusion.as_deref()? {
                    "success" => false,
                    "failure" | "timed_out" | "startup_failure" => true,
                    _ => return None,
                };
                Some((r.created_ms, r.id, red))
            })
            .collect();
        verdicts.sort_by(|a, b| b.cmp(a));
        verdicts.len() >= EXCLUDED_RED_RUNS && verdicts.iter().take(EXCLUDED_RED_RUNS).all(|v| v.2)
    };
    rules
        .exclude
        .iter()
        .filter(|w| failed(w))
        .cloned()
        .collect()
}

/// The key a job goes by in titles and dedupe: `workflow/job`.
pub fn key(workflow: &str, job: &str) -> String {
    format!("{workflow}/{job}")
}

/// The shard prefix of a matrix job named `name (os, N)`: `name (os, `. `None` for a job that
/// does not end in a shard number.
fn shard_prefix(job: &str) -> Option<(&str, &'static str)> {
    // `name · shard N: <features>`: the group is `name · shard *`.
    if let Some(i) = job.find(" · shard ") {
        let rest = &job[i + " · shard ".len()..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && (rest[digits..].is_empty() || rest[digits..].starts_with(':')) {
            return Some((&job[..i + " · shard ".len()], ""));
        }
    }
    let inner = job.strip_suffix(')')?;
    let (head, n) = inner.rsplit_once(", ")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((&job[..head.len() + 2], ")"))
}

/// The key shared by the shards of one matrix job: `CI/exit-scripts (ubuntu-latest, *)` for
/// `CI/exit-scripts (ubuntu-latest, 5)`; any other job's own key.
pub fn group_key(workflow: &str, job: &str) -> String {
    match shard_prefix(job) {
        Some((p, tail)) => format!("{workflow}/{p}*{tail}"),
        None => key(workflow, job),
    }
}

/// Whether `text` names the job: its own key or its shard group's.
fn names_job(text: &str, workflow: &str, job: &str) -> bool {
    if text.contains(&key(workflow, job)) {
        return true;
    }
    match shard_prefix(job) {
        // The group key, or an old per-shard key (`workflow/name · shard N`) of any shard.
        // (The group key starts with the same prefix, so one test covers both.)
        Some((p, _)) => text.contains(&format!("{workflow}/{p}")),
        None => false,
    }
}

/// Whether `text` names the reusable job `job` (`caller / reusable`, a name with ` / `) as
/// called from any workflow: `<workflow>/<job>`. A plain job name never matches here.
pub fn names_reusable_job(text: &str, job: &str) -> bool {
    if !job.contains(" / ") {
        return false;
    }
    let suffix = format!("/{job}");
    text.match_indices(&suffix).any(|(i, _)| i > 0)
}

/// Prefix of a compiler-error signature: `error: <repo-relative path>: <message>`.
pub const ERROR_SIG: &str = "error: ";

/// Whether a signature is a compiler error, rather than a script or test name a command can run.
pub fn is_error_sig(sig: &str) -> bool {
    sig.starts_with(ERROR_SIG)
}

/// A path as the repository knows it: the checkout prefix of a GitHub runner
/// (`/Users/runner/work/<repo>/<repo>/`, `/home/runner/work/...`, `D:\a\<repo>\<repo>\`) and
/// a leading `./` or `file://` removed, backslashes turned into slashes. Another absolute path
/// is kept whole (its prefix cannot be known).
pub fn repo_relative(path: &str) -> String {
    let p = path.trim().trim_start_matches("file://").replace('\\', "/");
    let comps: Vec<&str> = p.split('/').collect();
    for (i, c) in comps.iter().enumerate() {
        let marker = *c == "work" || (*c == "a" && i > 0 && comps[i - 1].ends_with(':'));
        if marker && comps.len() > i + 3 {
            return comps[i + 3..].join("/");
        }
    }
    p.trim_start_matches("./").to_string()
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn error_sig(path: &str, msg: &str) -> Option<String> {
    let msg = squash(msg);
    if msg.is_empty() {
        return None;
    }
    let path = repo_relative(path);
    Some(if path.is_empty() {
        format!("{ERROR_SIG}{msg}")
    } else {
        format!("{ERROR_SIG}{path}: {msg}")
    })
}

/// `src/a.swift:12:5` or `src/a.swift:12` to `src/a.swift`.
fn strip_location(head: &str) -> Option<&str> {
    let mut h = head;
    for _ in 0..2 {
        match h.rsplit_once(':') {
            Some((a, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => h = a,
            _ => break,
        }
    }
    (h.len() < head.len() && !h.is_empty()).then_some(h)
}

/// A compiler error on one line: Swift/Clang/GCC `path:line:col: error: message`, MSVC and C#
/// `path(line,col): error C1234: message`, Kotlin `e: path:line:col message` and
/// `e: path: (line, col): message`.
fn compiler_error_line(l: &str) -> Option<String> {
    let l = l.trim();
    if let Some(rest) = l.strip_prefix("e: ") {
        if let Some((path, tail)) = rest.split_once(": (") {
            let (_, msg) = tail.split_once("): ")?;
            return error_sig(path, msg);
        }
        let (loc, msg) = rest.split_once(' ')?;
        let path = strip_location(loc)?;
        return error_sig(path, msg);
    }
    if let Some(i) = l.find("): error ") {
        let head = &l[..i];
        let (path, nums) = head.rsplit_once('(')?;
        if nums.is_empty()
            || !nums
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b',' || b == b' ')
        {
            return None;
        }
        let rest = &l[i + "): error ".len()..];
        let (code, msg) = rest.split_once(": ")?;
        let letters = code.bytes().take_while(u8::is_ascii_uppercase).count();
        if letters == 0
            || letters == code.len()
            || !code[letters..].bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        // MSVC ends the line with ` [project.vcxproj]`.
        let msg = match msg.rfind(" [") {
            Some(j) if msg.ends_with(']') => &msg[..j],
            _ => msg,
        };
        return error_sig(path, &format!("{code} {msg}"));
    }
    let i = l.find(": error: ")?;
    let path = strip_location(&l[..i])?;
    if path.contains(char::is_whitespace) && !path.contains('/') {
        return None;
    }
    error_sig(path, &l[i + ": error: ".len()..])
}

/// A failed XCTest assertion, `path:line: error: Class.test : ...` (Linux) or
/// `path:line: error: -[Module.Class test] : ...` (macOS), also behind GitHub's `##[error]`:
/// the test's name as `other_test_failure` gives it. A compiler puts a column after the line.
fn xctest_assertion_line(l: &str) -> Option<String> {
    let l = l.trim();
    let l = l.strip_prefix("##[error]").unwrap_or(l);
    let (head, rest) = l.split_once(": error: ")?;
    let (path, line) = head.rsplit_once(':')?;
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !number(line) || path.rsplit_once(':').is_some_and(|(_, n)| number(n)) {
        return None;
    }
    let (name, _) = rest.split_once(" : ")?;
    if let Some(n) = name.strip_prefix("-[").and_then(|n| n.strip_suffix(']')) {
        return n.contains(' ').then(|| n.replace(' ', "."));
    }
    let ident = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    (name.contains('.') && name.split('.').all(ident)).then(|| name.to_string())
}

/// The location line that follows a rustc error: `--> path:line:col`.
fn rustc_location(l: &str) -> Option<&str> {
    let rest = l.trim().strip_prefix("--> ")?;
    strip_location(rest.trim())
}

/// A rustc error head: `error[E0425]: message` or `error: message`, with the code.
fn rustc_head(l: &str) -> Option<(Option<&str>, &str)> {
    let rest = l.strip_prefix("error")?;
    if let Some(r) = rest.strip_prefix('[') {
        let (code, msg) = r.split_once("]: ")?;
        return Some((Some(code), msg));
    }
    rest.strip_prefix(": ").map(|m| (None, m))
}

/// A failed test of a runner that is not cargo's: Gradle/JUnit `Class > test() FAILED` as
/// `Class > test()`; XCTest `Test Case '-[Suite test]' failed` as `Suite.test`.
pub(crate) fn other_test_failure(l: &str) -> Option<String> {
    let t = l.trim();
    if let Some(head) = t.strip_suffix(" FAILED") {
        if head.contains(" > ")
            && !head.starts_with('>')
            && !head.contains("Task :")
            && !head.contains(": ")
        {
            return Some(squash(head));
        }
    }
    let rest = t.strip_prefix("Test Case '")?;
    let (name, after) = rest.split_once('\'')?;
    if !after.trim_start().starts_with("failed") {
        return None;
    }
    let name = match name.strip_prefix("-[").and_then(|n| n.strip_suffix(']')) {
        Some(n) => n.replace(' ', "."),
        None => name.to_string(),
    };
    (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(name)
}

/// What failed in a job's log: the `FAILED: scripts/exit/sNN.sh` lines of the exit-script
/// runner, the `test x ... FAILED` names and the `error: test failed, to rerun pass '...'`
/// lines of cargo, compiler errors (Swift/Clang/GCC, rustc, Kotlin, MSVC and C#) as
/// `error: <repo-relative path>: <message>` without checkout prefix, line, column or
/// timestamp, so the same error matches across systems, runners and nearby commits, and failed
/// tests of Gradle/JUnit and XCTest. Sorted and without repeats; empty for any other log (a
/// toolchain not listed here gives no signature and its excerpt is kept as it is).
pub fn signatures(log: &str) -> Vec<String> {
    let mut v: BTreeSet<String> = BTreeSet::new();
    let lines: Vec<String> = log.lines().map(clean_line).collect();
    let mut block = false;
    for (n, l) in lines.iter().enumerate() {
        if in_captured_block(&mut block, l) {
            continue;
        }
        if let Some(i) = l.find("FAILED: scripts/exit/") {
            let rest = &l[i + "FAILED: ".len()..];
            if let Some(w) = rest.split_whitespace().next() {
                v.insert(w.to_string());
            }
        } else if let Some(i) = l.find(" ... FAILED") {
            let head = &l[..i];
            if let Some(j) = head.rfind("test ") {
                let name = head[j + 5..].trim();
                if !name.is_empty() && !name.contains(char::is_whitespace) {
                    v.insert(name.to_string());
                }
            }
        } else if let Some(i) = l.find("error: test failed, to rerun pass '") {
            let rest = &l[i + "error: test failed, to rerun pass '".len()..];
            if let Some(e) = rest.find('\'') {
                let a = rest[..e].trim();
                if !a.is_empty() {
                    v.insert(a.to_string());
                }
            }
        } else if let Some(s) = other_test_failure(l).or_else(|| xctest_assertion_line(l)) {
            v.insert(s);
        } else if let Some((code, msg)) = rustc_head(l) {
            let at = lines[n + 1..]
                .iter()
                .take(3)
                .find_map(|x| rustc_location(x));
            let text = match code {
                Some(c) => format!("[{c}] {msg}"),
                None => msg.to_string(),
            };
            match at {
                Some(path) => v.extend(error_sig(path, &text)),
                None if code.is_some() => v.extend(error_sig("", &text)),
                None => {}
            }
        } else if let Some(s) = compiler_error_line(l) {
            v.insert(s);
        }
        if v.len() >= 50 {
            break;
        }
    }
    v.into_iter().collect()
}

/// Tracks libtest's `---- NAME stdout ----` blocks, as `CapturedBlock` in mason-testing does:
/// what a failing test printed is its own output (often fixture text such as
/// `test a::b ... FAILED`), not a result. A block runs until `failures:`, the next `---- `
/// header or `test result:`. True when `l` is inside a block or is its header.
pub(crate) fn in_captured_block(open: &mut bool, l: &str) -> bool {
    let t = l.trim();
    if t.starts_with("---- ") && t.ends_with(" stdout ----") {
        *open = true;
        return true;
    }
    if *open && (t == "failures:" || t.starts_with("---- ") || t.starts_with("test result:")) {
        *open = false;
    }
    *open
}

/// A signature as a person says it: `scripts/exit/s486.sh` is `s486`.
pub fn short(sig: &str) -> &str {
    sig.strip_prefix("scripts/exit/")
        .and_then(|s| s.strip_suffix(".sh"))
        .unwrap_or(sig)
}

/// Whether `text` names the failure `sig`: the full signature or its short form, as a whole
/// word (`s48` is not in `s486`).
pub fn mentions(text: &str, sig: &str) -> bool {
    let word = |needle: &str| {
        let ok = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        text.match_indices(needle).any(|(i, m)| {
            ok(text[..i].chars().next_back()) && ok(text[i + m.len()..].chars().next())
        })
    };
    word(sig) || word(short(sig))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRec {
    pub id: u64,
    pub name: String,
    /// `None`: not finished.
    pub conclusion: Option<String>,
    /// What failed, read from the log of a failed job (see `signatures`).
    pub signatures: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRec {
    pub id: u64,
    pub workflow: String,
    pub sha: String,
    pub url: String,
    pub created_ms: u64,
    /// `None`: not finished.
    pub conclusion: Option<String>,
    /// A full run (dispatched, s800) rather than a push run: only it has the full-only jobs.
    pub full: bool,
    pub jobs: Vec<JobRec>,
}

/// Where a red was seen.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RunRef {
    pub run: u64,
    pub job: u64,
    pub sha: String,
    pub url: String,
    /// When the run was created (ms).
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct JobState {
    pub red: bool,
    /// Already red when first seen: the known-red ledger. Never agreed into a ticket.
    pub known: bool,
    pub red_since: u64,
    /// The commit of the last run it succeeded in (empty: none seen).
    pub green_sha: String,
    /// The commit of the first run of the present red (empty: not red, or red when first seen).
    pub first_red_sha: String,
    /// Distinct runs it was red in, since the last green.
    pub pending: Vec<u64>,
    /// The latest run it was red in.
    pub last_red: RunRef,
    /// What failed in its latest red run (scripts, tests), when the log said.
    pub signatures: Vec<String>,
    /// The task filed (or found open) for it.
    pub ticket: Option<u64>,
    /// The error signatures its ticket was filed or attached for. `None`: unknown (an old
    /// saved state, or a red whose log named nothing), which keeps the dedupe by job name.
    pub ticket_sigs: Option<Vec<String>>,
    /// When it was last filed or looked at for the long-red rule.
    pub checked: Option<u64>,
    /// The gate went red and the freeze holds until it is green.
    pub freeze: bool,
    /// The newest run a ticket was filed for or found for (0: none known). The long-red
    /// rule files again only for a run newer than this.
    pub covered: u64,
    /// When that ticket landed with a change, once seen: a newer run must be of a commit
    /// at or after it.
    pub landed_ms: Option<u64>,
    /// Distinct runs it timed out in, since the last success or failure.
    pub timeouts: Vec<u64>,
    /// The latest run it timed out in.
    pub last_timeout: RunRef,
    /// The timeout was filed (or found named): nothing more until a result clears it.
    pub timeout_filed: bool,
    /// Finished runs of its workflow, in a row, that had no job of this name. At
    /// `agreement + 2` the job is forgotten (removed or renamed).
    pub absent: u32,
    /// The kind of run it last appeared in: a full run (true) or a push run. A job is absent
    /// only from a run of its own kind: a push run lacking the full-only jobs says nothing
    /// about them, and a full run lacking the fast jobs says nothing about those (s800).
    pub full: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct WorkflowState {
    pub last_run: u64,
    pub jobs: BTreeMap<String, JobState>,
    /// At most one for each kind of run.
    pub untested: Vec<Untested>,
}

/// The latest finished runs of one kind, in a row, that ended in `failure` with no job
/// `failure` or `timed_out`: nothing was judged and no job is red.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Untested {
    /// Full runs (true) or push runs.
    pub full: bool,
    /// How many runs in a row.
    pub runs: u32,
    /// When the first of them was created (ms).
    pub since_ms: u64,
    /// The latest of them.
    pub url: String,
    /// The jobs that have not succeeded in them, to their latest conclusion ([`ABSENT`]: not in
    /// the run at all). A forgotten job stays named here.
    pub jobs: BTreeMap<String, String>,
    /// The task was filed (or found open), at the agreement count.
    pub filed: bool,
}

/// The conclusion given to a known job that a run does not have.
pub const ABSENT: &str = "not in the run";

/// The conclusion the daemon gives a failed job whose failures only warn: neither red nor a
/// proven green, but it did test.
pub const WARNED: &str = "warned";

/// Keep or clear the workflow's record of failures that tested nothing, for one finished run.
fn note_untested(ws: &mut WorkflowState, r: &RunRec) {
    let judged = |j: &JobRec| {
        matches!(
            j.conclusion.as_deref(),
            Some("failure" | "timed_out" | WARNED)
        )
    };
    if r.conclusion.as_deref() != Some("failure") || r.jobs.iter().any(judged) {
        ws.untested.retain(|u| u.full != r.full);
        return;
    }
    let i = match ws.untested.iter().position(|u| u.full == r.full) {
        Some(i) => i,
        None => {
            ws.untested.push(Untested {
                full: r.full,
                since_ms: r.created_ms,
                ..Untested::default()
            });
            ws.untested.len() - 1
        }
    };
    let u = &mut ws.untested[i];
    u.runs += 1;
    u.url = r.url.clone();
    for (name, js) in &ws.jobs {
        if js.full == r.full && !r.jobs.iter().any(|j| &j.name == name) {
            u.jobs.insert(name.clone(), ABSENT.into());
        }
    }
    for j in &r.jobs {
        match j.conclusion.as_deref() {
            Some("success") => {
                u.jobs.remove(&j.name);
            }
            c => {
                u.jobs
                    .insert(j.name.clone(), c.unwrap_or("no conclusion").into());
            }
        }
    }
}

/// The records that reached the agreement count and have no task yet, by workflow.
pub fn untested_due(state: &State, rules: &Rules) -> Vec<(String, Untested)> {
    state
        .workflows
        .iter()
        .filter(|(w, _)| rules.watches(w) && !rules.excluded(w))
        .flat_map(|(w, ws)| ws.untested.iter().map(move |u| (w, u)))
        .filter(|(_, u)| !u.filed && u.runs >= rules.agreement.max(1))
        .map(|(w, u)| (w.clone(), u.clone()))
        .collect()
}

/// The task for a due record was filed, or one is open.
pub fn untested_filed(state: &mut State, workflow: &str, full: bool) {
    if let Some(ws) = state.workflows.get_mut(workflow) {
        for u in ws.untested.iter_mut().filter(|u| u.full == full) {
            u.filed = true;
        }
    }
}

/// The workflows that have been reported as not tested, to since when (ms).
pub fn untested_since(state: &State) -> Vec<(String, u64)> {
    state
        .workflows
        .iter()
        .filter_map(|(w, ws)| {
            let since = ws.untested.iter().filter(|u| u.filed).map(|u| u.since_ms);
            since.min().map(|at| (w.clone(), at))
        })
        .collect()
}

/// Something filed, for the status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filed {
    pub key: String,
    pub task: Option<u64>,
    pub at: u64,
    pub urgent: bool,
    pub proposed: bool,
    /// Filed approved by `auto_approve`, so the owner can see and cancel it.
    pub auto: bool,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct State {
    /// Only workflows that were seeded.
    pub workflows: BTreeMap<String, WorkflowState>,
    pub filed: Vec<Filed>,
    /// Jobs attached to open tasks in the latest pass; the daemon drains it, it is not saved.
    pub attached: Vec<Attached>,
    /// Jobs freed from a canceled fix ticket in the latest pass: `(key, ticket, adopted)`; the
    /// daemon drains it to log why, it is not saved.
    pub released: Vec<(String, u64, Option<u64>)>,
}

/// What a filing is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Gate,
    Agreed,
    LongRed,
    /// The job hit its time limit in `agreement` runs.
    Timeout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub workflow: String,
    pub job: String,
    pub urgent: bool,
    /// Past the cap: filed `proposed`.
    pub proposed: bool,
    /// Filed approved because the red was confirmed (`auto_approve`). The daemon turns it
    /// back into `proposed` when the ticket names a trust file.
    pub auto: bool,
    pub why: Why,
    pub at: RunRef,
    /// What failed (scripts, tests), merged over the shards filed together.
    pub signatures: Vec<String>,
    /// Other shards of the same matrix job filed under this one.
    pub also: Vec<String>,
    /// Tasks that landed within the lookback naming one of the failures.
    pub repeats: Vec<Repeat>,
    /// Jobs of other workflows filed under this one (the same failure on another system).
    pub others: Vec<Other>,
    /// Tickets, or jobs filed in this pass, that already name some of this job's failures
    /// (it was filed for the rest only).
    pub see: Vec<String>,
}

/// A job of another workflow that shares the failure of a filing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Other {
    pub workflow: String,
    pub job: String,
    pub at: RunRef,
}

/// A red job attached to a task that was already open: the daemon says so on the task, and
/// raises it to urgent for a gate job. Taken by the daemon after each pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    pub ticket: u64,
    pub workflow: String,
    pub job: String,
    pub urgent: bool,
    pub at: RunRef,
    /// The failures of the job in that run, when the log said.
    pub signatures: Vec<String>,
}

/// A landed task that named a failure which is red again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repeat {
    pub task: u64,
    pub title: String,
    pub landed_ms: u64,
    /// The failures of the file it named.
    pub signatures: Vec<String>,
}

impl File {
    pub fn key(&self) -> String {
        key(&self.workflow, &self.job)
    }
    /// The key shared by the shards of one matrix job.
    pub fn group(&self) -> String {
        group_key(&self.workflow, &self.job)
    }
}

/// What the daemon knows that the rules do not: who already names a job, how many
/// auto-filed tasks are open, and what time it is.
pub struct Ctx<'a> {
    pub rules: &'a Rules,
    pub now_ms: u64,
    /// `workflow/job` to the open task or issue naming it (`None`: an issue, no task).
    pub named: &'a BTreeMap<String, Option<u64>>,
    pub open_auto: u32,
    /// How many tickets filed by `auto_approve` are still open.
    pub open_approved: u32,
    /// Tasks that landed or closed within the lookback.
    pub recent: &'a [RecentTask],
    /// Tasks that landed with a change, to when (ms).
    pub landed: &'a BTreeMap<u64, u64>,
    /// A failure signature to the open task or issue naming it (`None`: an issue).
    pub named_sigs: &'a BTreeMap<String, Option<u64>>,
    /// Tasks that were canceled: a fix ticket among them never lands, so the job is freed.
    pub canceled: &'a BTreeSet<u64>,
    /// Open (not landed or canceled) tasks, to take one up that already names a red job.
    pub open: &'a [RecentTask],
}

/// A task that is over (landed or closed) and recent enough to count as having covered a red.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentTask {
    pub id: u64,
    pub title: String,
    pub body: String,
}

impl RecentTask {
    /// Its body cites this run.
    pub fn cites(&self, run: u64) -> bool {
        run != 0 && self.body.contains(&format!("/runs/{run}"))
    }
}

/// The runs that need their jobs read: for a workflow not yet seeded, the newest finished
/// success or failure; otherwise every finished one newer than the last processed.
pub fn needs_jobs(state: &State, rules: &Rules, runs: &[RunRec]) -> Vec<u64> {
    let mut out = vec![];
    for (w, rs) in by_workflow(rules, runs) {
        match state.workflows.get(&w) {
            None => out.extend(rs.last().map(|r| r.id)),
            Some(ws) => out.extend(rs.iter().filter(|r| r.id > ws.last_run).map(|r| r.id)),
        }
    }
    out
}

/// While a gate job holds the freeze, the newest unfinished run of its workflow, when that run
/// is newer than the job's last red: its jobs are read too, so a job that is already green
/// there lifts the freeze. At most one run per workflow, as `(run, frozen job names)`.
pub fn unfinished_needs_jobs(
    state: &State,
    rules: &Rules,
    runs: &[RunRec],
) -> Vec<(u64, Vec<String>)> {
    let mut out = vec![];
    for (w, ws) in &state.workflows {
        if !rules.watches(w) {
            continue;
        }
        let Some(r) = runs
            .iter()
            .filter(|r| r.workflow == *w && r.conclusion.is_none())
            .max_by_key(|r| (r.created_ms, r.id))
        else {
            continue;
        };
        let jobs: Vec<String> = ws
            .jobs
            .iter()
            .filter(|(name, js)| {
                holds_landing(js) && rules.is_gate(w, name) && r.id > js.last_red.run
            })
            .map(|(name, _)| name.clone())
            .collect();
        if !jobs.is_empty() {
            out.push((r.id, jobs));
        }
    }
    out
}

/// Clear the red and the freeze of a gate job that succeeded in a run still going. Nothing else
/// is taken from such a run: it is not seen, so it is processed whole when it finishes.
fn lift_from_unfinished(state: &mut State, runs: &[RunRec], rules: &Rules) {
    for (id, names) in unfinished_needs_jobs(state, rules, runs) {
        let Some(r) = runs.iter().find(|r| r.id == id) else {
            continue;
        };
        let Some(ws) = state.workflows.get_mut(&r.workflow) else {
            continue;
        };
        for name in names {
            let green = r
                .jobs
                .iter()
                .any(|j| j.name == name && j.conclusion.as_deref() == Some("success"));
            if let Some(js) = ws.jobs.get_mut(&name).filter(|_| green) {
                *js = JobState {
                    full: r.full,
                    green_sha: r.sha.clone(),
                    ..JobState::default()
                };
            }
        }
    }
}

/// Finished success/failure runs of each watched workflow, oldest first.
fn by_workflow<'a>(rules: &Rules, runs: &'a [RunRec]) -> BTreeMap<String, Vec<&'a RunRec>> {
    let mut m: BTreeMap<String, Vec<&RunRec>> = BTreeMap::new();
    for r in runs {
        if rules.watches(&r.workflow)
            && matches!(r.conclusion.as_deref(), Some("success" | "failure"))
        {
            m.entry(r.workflow.clone()).or_default().push(r);
        }
    }
    for v in m.values_mut() {
        v.sort_by_key(|r| (r.created_ms, r.id));
    }
    m
}

fn job_run_ref(r: &RunRec, j: &JobRec) -> RunRef {
    RunRef {
        run: r.id,
        job: j.id,
        sha: r.sha.clone(),
        url: r.url.clone(),
        at_ms: r.created_ms,
    }
}

/// Take in the runs seen on the base branch. Returns what to file, in order. The state
/// is updated in place; the caller stores it only after acting. Runs whose jobs were not
/// read (empty `jobs`) are not counted as seen, so they are tried again.
/// Drop ANSI colour codes and a leading `2026-11-20T01:02:03.1234567Z ` timestamp.
pub fn clean_line(l: &str) -> String {
    let mut out = String::with_capacity(l.len());
    let mut it = l.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' && it.peek() == Some(&'[') {
            it.next();
            for d in it.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    let b = out.as_bytes();
    let stamped = b.len() > 21
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[..20]
            .iter()
            .all(|c| c.is_ascii_digit() || b"-T:.".contains(c))
        && b[20..].iter().take(12).any(|&c| c == b'Z');
    if stamped {
        if let Some(i) = out.find('Z') {
            return out[i + 1..].trim_start().to_string();
        }
    }
    out
}

fn is_failure_line(l: &str) -> bool {
    const MARKERS: &[&str] = &[
        "error[",
        "error:",
        "panicked at",
        "FAILED",
        "failures:",
        "Diff in",
        "FAIL",
        "failed",
        "missing ",
        "FAILURE:",
        "e: ",
        "conformance failed",
        "XCTAssert",
        "failed (",
        "unexpected:",
    ];
    if l.contains("test result: ok") || l.contains(" 0 failed") {
        return false;
    }
    MARKERS.iter().any(|m| l.contains(m))
}

/// The lines of a job's full log that say what broke, for a ticket body: the log is cut at
/// the first `##[error]` line (or where the post-job steps start), the lines with failure
/// markers and two lines of context around each are kept (the last `max_lines` of them), and
/// with no marker the last `max_lines` lines before the cut. Timestamps and colour codes are
/// removed, and the step's `Run <cmd>` header is named first when the log has one.
pub fn error_excerpt(log: &str, max_lines: usize) -> String {
    let lines: Vec<String> = log.lines().map(clean_line).collect();
    let is_post = |l: &str| {
        let t = l.trim_start_matches("##[group]");
        t.starts_with("Post job cleanup.") || t.starts_with("Post Run ")
    };
    let end = if let Some(i) = lines.iter().position(|l| l.contains("##[error]")) {
        i + 1
    } else {
        lines.iter().position(|l| is_post(l)).unwrap_or(lines.len())
    };
    let region = &lines[..end];
    let step = region
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix("##[group]Run "))
        .map(|c| format!("Step: Run {}", c.trim()));
    let mut keep = vec![false; region.len()];
    let mut any = false;
    for (i, l) in region.iter().enumerate() {
        if is_failure_line(l) {
            any = true;
            let hi = (i + 3).min(region.len());
            for flag in &mut keep[i.saturating_sub(2)..hi] {
                *flag = true;
            }
        }
    }
    let mut picked: Vec<&str> = if any {
        region
            .iter()
            .zip(&keep)
            .filter(|(l, k)| **k && !l.starts_with("##[group]") && !l.starts_with("##[endgroup]"))
            .map(|(l, _)| l.as_str())
            .collect()
    } else {
        region.iter().map(String::as_str).collect()
    };
    picked.drain(..picked.len().saturating_sub(max_lines));
    let mut out = String::new();
    if let Some(s) = step {
        out.push_str(&s);
        out.push('\n');
    }
    out.push_str(&picked.join("\n"));
    out
}

/// A red job that holds the freeze, whose ticket was canceled, is pinned to a fix that will never land: `held` would
/// suppress a new filing and the freeze would name the dead task for good. Free the job: clear
/// its ticket, coverage and landing time and mark it due, so the long-red rule files a new fix
/// in this pass unless an open task that names it is taken up first (later in `step`). A job
/// that holds nothing keeps its canceled ticket (the owner closed it on purpose) while it
/// fails with the error the ticket was for; with a new error it is freed too. Returns
/// the canceled tickets let go, which no cover rule may pick again, and the jobs freed.
fn release_dead_tickets(
    state: &mut State,
    runs: &[RunRec],
    ctx: &Ctx,
) -> (BTreeSet<u64>, Vec<(String, String, u64)>) {
    let mut cleared = BTreeSet::new();
    let mut released = vec![];
    for (w, ws) in state.workflows.iter_mut() {
        for (name, js) in ws.jobs.iter_mut() {
            // A job that holds nothing keeps its canceled ticket (the owner closed it on
            // purpose), unless it now fails with an error the ticket was not for.
            // The newest failing run not yet folded into the state counts as the current error.
            let newest = runs
                .iter()
                .filter(|r| {
                    r.workflow == *w
                        && r.conclusion.is_some()
                        && r.id > ws.last_run
                        && r.jobs
                            .iter()
                            .any(|j| j.name == *name && j.conclusion.as_deref() == Some("failure"))
                })
                .max_by_key(|r| (r.created_ms, r.id))
                .and_then(|r| r.jobs.iter().find(|j| j.name == *name))
                .map(|j| &j.signatures);
            let current = newest.unwrap_or(&js.signatures);
            let changed = js.ticket_sigs.as_ref().is_some_and(|ts| {
                !ts.is_empty() && !current.is_empty() && !current.iter().any(|s| ts.contains(s))
            });
            let Some(t) = js
                .ticket
                .filter(|t| js.red && (js.freeze || changed) && ctx.canceled.contains(t))
            else {
                continue;
            };
            cleared.insert(t);
            js.ticket = None;
            js.ticket_sigs = None;
            js.covered = 0;
            js.landed_ms = None;
            // Due now, whatever the red's age: `checked` of `FREED` is read by the long-red rule.
            js.checked = Some(FREED);
            released.push((w.clone(), name.clone(), t));
        }
    }
    (cleared, released)
}

/// Remember the errors the job's ticket stands for: its present signatures (none: unknown).
fn set_sigs(js: &mut JobState) {
    js.ticket_sigs = (!js.signatures.is_empty()).then(|| js.signatures.clone());
}

/// `JobState::checked` of a job freed from a canceled fix: the long-red rule files it at once.
const FREED: u64 = u64::MAX;

pub fn step(state: &mut State, runs: &[RunRec], ctx: &Ctx) -> Vec<File> {
    let rules = ctx.rules;
    let mut out: Vec<File> = vec![];
    let mut open_auto = ctx.open_auto;
    let mut open_approved = ctx.open_approved;
    let mut decided: BTreeSet<String> = BTreeSet::new();
    let (cleared, released) = release_dead_tickets(state, runs, ctx);

    let mut file = |state: &mut State, out: &mut Vec<File>, mut f: File| {
        let k = f.key();
        let js = state
            .workflows
            .get_mut(&f.workflow)
            .and_then(|w| w.jobs.get_mut(&f.job));
        let Some(js) = js else { return };
        if f.why == Why::Timeout {
            // Its own condition: it leaves the red job's ticket and coverage alone.
            js.timeout_filed = true;
            if ctx.named.contains_key(&k) || !decided.insert(format!("{k}#timeout")) {
                return;
            }
            if open_auto >= rules.max_open_auto {
                f.proposed = true;
            } else {
                open_auto += 1;
            }
            out.push(f);
            return;
        }
        js.checked = Some(ctx.now_ms);
        if f.urgent && rules.freeze_on_gate {
            js.freeze = true;
        }
        let group = f.group();
        f.signatures = js.signatures.clone();
        // Red on `agreement` finished runs that ran the job, with no green or skip between.
        let confirmed = js.pending.len() as u32 >= rules.agreement.max(2);
        if let Some(t) = ctx.named.get(&k).or_else(|| ctx.named.get(&group)) {
            // An open task or issue already names it: no second ticket, unless the job now
            // fails with an error its ticket was not for (then it is filed for that error).
            let fresh: Vec<String> = match &js.ticket_sigs {
                Some(ts) if js.ticket.is_some() => js
                    .signatures
                    .iter()
                    .filter(|s| !ts.contains(s) && !ctx.named_sigs.contains_key(*s))
                    .cloned()
                    .collect(),
                _ => vec![],
            };
            if fresh.is_empty() {
                if js.ticket.is_none() {
                    js.ticket = *t;
                    set_sigs(js);
                } else if js.ticket_sigs.is_some() {
                    set_sigs(js);
                }
                js.covered = js.covered.max(f.at.run);
                return;
            }
            f.signatures = fresh;
            f.see.push(match t.or(js.ticket) {
                Some(t) => format!("#{t}"),
                None => "an open issue".to_string(),
            });
        }
        // Open tasks or issues that name the failures of the job. When one ticket names all of
        // them the job is attached to it; when only some are named, the job is filed for the
        // rest and names the first ticket.
        let named: Vec<(&String, &Option<u64>)> = f
            .signatures
            .iter()
            .filter_map(|s| ctx.named_sigs.get(s).map(|t| (s, t)))
            .collect();
        if !named.is_empty() {
            let first = named
                .iter()
                .find_map(|(_, t)| **t)
                .or(named.first().and_then(|(_, t)| **t));
            if named.len() == f.signatures.len() {
                if let Some(t) = first {
                    js.ticket = Some(t);
                    set_sigs(js);
                    state.attached.push(Attached {
                        signatures: js.signatures.clone(),
                        ticket: t,
                        workflow: f.workflow.clone(),
                        job: f.job.clone(),
                        urgent: f.urgent,
                        at: f.at.clone(),
                    });
                }
                js.covered = js.covered.max(f.at.run);
                return;
            }
            let rest: Vec<String> = f
                .signatures
                .iter()
                .filter(|s| !ctx.named_sigs.contains_key(*s))
                .cloned()
                .collect();
            f.signatures = rest;
            f.see.push(match first {
                Some(t) => format!("#{t}"),
                None => "an open issue".to_string(),
            });
        }
        // An over task covered this run (its body cites it and names the job or its shard
        // group), or, for a long red whose history is unknown, its title names the job:
        // record it, file nothing.
        if let Some(t) = ctx
            .recent
            .iter()
            .filter(|t| !cleared.contains(&t.id))
            .find(|t| {
                (t.cites(f.at.run)
                    && (names_job(&t.title, &f.workflow, &f.job)
                        || names_job(&t.body, &f.workflow, &f.job)))
                    || (f.why == Why::LongRed
                    && js.covered == 0
                    // A task that landed before the red commit is a repeat, not cover.
                    && ctx.landed.get(&t.id).is_none_or(|l| *l > f.at.at_ms)
                    && (t.title.contains(&k) || names_reusable_job(&t.title, &f.job)))
            })
        {
            js.ticket = Some(t.id);
            set_sigs(js);
            js.covered = js.covered.max(f.at.run);
            js.landed_ms = ctx.landed.get(&t.id).copied();
            return;
        }
        if !f.signatures.is_empty() && !decided.contains(&group) {
            // The same failure on another system or in another workflow (filed in this pass):
            // one ticket naming both, when it names every failure of this job; when it names
            // only some, this job is filed for the rest and says so.
            let overlap: Vec<usize> = out
                .iter()
                .enumerate()
                .filter(|(_, g)| {
                    g.why != Why::Timeout
                        && g.group() != group
                        && g.signatures.iter().any(|s| f.signatures.contains(s))
                })
                .map(|(i, _)| i)
                .collect();
            let whole = overlap
                .iter()
                .copied()
                .find(|&i| f.signatures.iter().all(|s| out[i].signatures.contains(s)));
            if let Some(i) = whole {
                decided.insert(group.clone());
                let g = &mut out[i];
                if g.workflow == f.workflow {
                    g.also.push(f.job.clone());
                } else {
                    g.others.push(Other {
                        workflow: f.workflow.clone(),
                        job: f.job.clone(),
                        at: f.at.clone(),
                    });
                }
                g.urgent |= f.urgent;
                return;
            }
            if !overlap.is_empty() {
                let known: BTreeSet<&String> = overlap
                    .iter()
                    .flat_map(|&i| out[i].signatures.iter())
                    .collect();
                let rest: Vec<String> = f
                    .signatures
                    .iter()
                    .filter(|s| !known.contains(s))
                    .cloned()
                    .collect();
                for &i in &overlap {
                    f.see.push(format!("the ticket for {}", out[i].key()));
                }
                if !rest.is_empty() {
                    f.signatures = rest;
                }
            }
        }
        if !decided.insert(group.clone()) {
            // Another shard of the same job was filed in this pass: one ticket for both.
            if let Some(g) = out
                .iter_mut()
                .find(|g| g.why != Why::Timeout && g.workflow == f.workflow && g.group() == group)
            {
                g.also.push(f.job.clone());
                g.signatures.extend(f.signatures.iter().cloned());
                g.signatures.sort();
                g.signatures.dedup();
            }
            return;
        }
        f.repeats = ctx
            .recent
            .iter()
            .filter_map(|t| {
                let at = *ctx.landed.get(&t.id)?;
                let sigs: Vec<String> = f
                    .signatures
                    .iter()
                    .filter(|s| mentions(&t.title, s) || mentions(&t.body, s))
                    .cloned()
                    .collect();
                // A red with no signatures repeats a landed task whose title names its key or
                // the same reusable job.
                let by_title = f.signatures.is_empty()
                    && (t.title.contains(&key(&f.workflow, &f.job))
                        || names_reusable_job(&t.title, &f.job));
                (at <= f.at.at_ms && (!sigs.is_empty() || by_title)).then(|| Repeat {
                    task: t.id,
                    title: t.title.clone(),
                    landed_ms: at,
                    signatures: sigs,
                })
            })
            .collect();
        if rules.auto_approve && f.why != Why::Gate {
            if confirmed && open_approved < rules.auto_approve_max {
                open_approved += 1;
                f.auto = true;
            } else {
                f.proposed = true;
            }
        } else if open_auto >= rules.max_open_auto {
            f.proposed = true;
        } else {
            open_auto += 1;
        }
        out.push(f);
    };

    for (w, rs) in by_workflow(rules, runs) {
        let excluded = rules.excluded(&w);
        let seeded = state.workflows.contains_key(&w);
        let todo: Vec<&RunRec> = if seeded {
            let last = state.workflows[&w].last_run;
            rs.into_iter()
                .filter(|r| r.id > last && !r.jobs.is_empty())
                .collect()
        } else {
            rs.into_iter()
                .rev()
                .take(1)
                .filter(|r| !r.jobs.is_empty())
                .collect()
        };
        if todo.is_empty() {
            continue;
        }
        if !seeded {
            let r = todo[0];
            let ws = state.workflows.entry(w.clone()).or_default();
            ws.last_run = r.id;
            for j in &r.jobs {
                match j.conclusion.as_deref() {
                    Some("success") => {
                        ws.jobs.insert(
                            j.name.clone(),
                            JobState {
                                full: r.full,
                                green_sha: r.sha.clone(),
                                ..JobState::default()
                            },
                        );
                    }
                    Some("failure") => {
                        ws.jobs.insert(
                            j.name.clone(),
                            JobState {
                                red: true,
                                known: true,
                                full: r.full,
                                red_since: ctx.now_ms,
                                last_red: job_run_ref(r, j),
                                signatures: j.signatures.clone(),
                                ..JobState::default()
                            },
                        );
                    }
                    _ => {}
                }
            }
            note_untested(ws, r);
            continue;
        }
        for r in todo {
            if let Some(ws) = state.workflows.get_mut(&w) {
                ws.last_run = r.id;
            }
            for j in &r.jobs {
                let gate = rules.is_gate(&w, &j.name);
                let ws = state.workflows.entry(w.clone()).or_default();
                ws.jobs.entry(j.name.clone()).or_default().full = r.full;
                match j.conclusion.as_deref() {
                    // A job that now skips (a workflow change, an `if:`) is no longer red.
                    Some(c @ ("success" | "skipped" | "neutral" | WARNED)) => {
                        let js = ws.jobs.entry(j.name.clone()).or_default();
                        // A skipped run proves nothing: the last proven green stays.
                        let green_sha = if c == "success" {
                            r.sha.clone()
                        } else {
                            std::mem::take(&mut js.green_sha)
                        };
                        *js = JobState {
                            full: r.full,
                            green_sha,
                            ..JobState::default()
                        };
                    }
                    Some("timed_out") => {
                        let js = ws.jobs.entry(j.name.clone()).or_default();
                        js.last_timeout = job_run_ref(r, j);
                        if !js.timeouts.contains(&r.id) {
                            js.timeouts.push(r.id);
                        }
                        let n = js.timeouts.len() as u32;
                        if !excluded && !js.timeout_filed && n >= rules.agreement.max(1) {
                            let at = js.last_timeout.clone();
                            file(
                                state,
                                &mut out,
                                File {
                                    workflow: w.clone(),
                                    job: j.name.clone(),
                                    urgent: false,
                                    proposed: false,
                                    auto: false,
                                    why: Why::Timeout,
                                    at,
                                    signatures: vec![],
                                    also: vec![],
                                    repeats: vec![],
                                    others: vec![],
                                    see: vec![],
                                },
                            );
                        }
                    }
                    Some("failure") => {
                        let js = ws.jobs.entry(j.name.clone()).or_default();
                        js.timeouts.clear();
                        js.timeout_filed = false;
                        let at = job_run_ref(r, j);
                        js.last_red = at.clone();
                        js.signatures = j.signatures.clone();
                        if !js.red {
                            js.red = true;
                            js.known = false;
                            js.first_red_sha = r.sha.clone();
                            js.red_since = r.created_ms.min(ctx.now_ms).max(1);
                            js.pending = vec![r.id];
                            if gate && !excluded {
                                file(
                                    state,
                                    &mut out,
                                    File {
                                        workflow: w.clone(),
                                        job: j.name.clone(),
                                        urgent: true,
                                        proposed: false,
                                        auto: false,
                                        why: Why::Gate,
                                        at,
                                        signatures: vec![],
                                        also: vec![],
                                        repeats: vec![],
                                        others: vec![],
                                        see: vec![],
                                    },
                                );
                                continue;
                            }
                        } else if !js.known && !js.pending.contains(&r.id) {
                            js.pending.push(r.id);
                        }
                        let js = &state.workflows[&w].jobs[&j.name];
                        // A job with a ticket that now fails with an error the ticket was not
                        // for: file for the new error at once (the job-name dedupe in `file`
                        // lets only the new signatures through).
                        let new_error = !excluded
                            && js.red
                            && !js.known
                            && js.ticket.is_some()
                            && js
                                .ticket_sigs
                                .as_ref()
                                .is_some_and(|ts| js.signatures.iter().any(|s| !ts.contains(s)));
                        if new_error {
                            let at = js.last_red.clone();
                            file(
                                state,
                                &mut out,
                                File {
                                    workflow: w.clone(),
                                    job: j.name.clone(),
                                    urgent: gate,
                                    proposed: false,
                                    auto: false,
                                    why: if gate { Why::Gate } else { Why::Agreed },
                                    at,
                                    signatures: vec![],
                                    also: vec![],
                                    repeats: vec![],
                                    others: vec![],
                                    see: vec![],
                                },
                            );
                            continue;
                        }
                        let js = &state.workflows[&w].jobs[&j.name];
                        let agreed = !excluded
                            && !gate
                            && !js.known
                            && js.ticket.is_none()
                            && js.checked.is_none()
                            && js.pending.len() as u32 >= rules.agreement.max(1);
                        let at = js.last_red.clone();
                        if agreed {
                            file(
                                state,
                                &mut out,
                                File {
                                    workflow: w.clone(),
                                    job: j.name.clone(),
                                    urgent: false,
                                    proposed: false,
                                    auto: false,
                                    why: Why::Agreed,
                                    at,
                                    signatures: vec![],
                                    also: vec![],
                                    repeats: vec![],
                                    others: vec![],
                                    see: vec![],
                                },
                            );
                        }
                    }
                    // cancelled, startup_failure, action_required, stale: nothing about
                    // the code.
                    _ => {}
                }
            }
            // A job that a finished run does not have is absent; one that has it is not.
            // After `agreement + 2` runs in a row without it, it was removed or renamed:
            // its state, banner and freeze go.
            if let Some(ws) = state.workflows.get_mut(&w) {
                note_untested(ws, r);
                let limit = rules.agreement + 2;
                for (name, js) in ws.jobs.iter_mut() {
                    if r.jobs.iter().any(|j| &j.name == name) {
                        js.absent = 0;
                    } else if js.full == r.full {
                        js.absent += 1;
                    }
                }
                ws.jobs.retain(|_, js| js.absent < limit);
            }
        }
    }

    lift_from_unfinished(state, runs, rules);

    // A ticket that landed with a change: remember when.
    for ws in state.workflows.values_mut() {
        for js in ws.jobs.values_mut() {
            if let (Some(t), None) = (js.ticket, js.landed_ms) {
                js.landed_ms = ctx.landed.get(&t).copied();
            }
        }
    }

    // A freed job takes up an open task that already names it (against its newest red run, so
    // `held` keeps the long-red rule from filing a twin); otherwise it stays due.
    for (w, name, dead) in released {
        let Some(js) = state
            .workflows
            .get_mut(&w)
            .and_then(|ws| ws.jobs.get_mut(&name))
        else {
            continue;
        };
        let found = if js.red && js.ticket.is_none() {
            ctx.open
                .iter()
                .find(|o| names_job(&o.title, &w, &name) || names_job(&o.body, &w, &name))
                .map(|o| o.id)
        } else {
            None
        };
        if let Some(id) = found {
            js.ticket = Some(id);
            set_sigs(js);
            js.covered = js.covered.max(js.last_red.run);
            js.checked = None;
        }
        state.released.push((key(&w, &name), dead, found));
    }

    // Long reds.
    let mut due: Vec<(String, String, bool, RunRef)> = vec![];
    for (w, ws) in &state.workflows {
        if rules.excluded(w) {
            continue;
        }
        for (name, js) in &ws.jobs {
            let from = js.checked.unwrap_or(js.red_since);
            if js.red
                && (js.checked == Some(FREED)
                    || ctx.now_ms.saturating_sub(from) >= rules.red_ticket_after_ms)
                && !held(js)
                && !fixed_since(ctx, w, name, js.last_red.at_ms)
            {
                due.push((
                    w.clone(),
                    name.clone(),
                    rules.is_gate(w, name),
                    js.last_red.clone(),
                ));
            }
        }
    }
    for (workflow, job, gate, at) in due {
        file(
            state,
            &mut out,
            File {
                workflow,
                job,
                urgent: gate,
                proposed: false,
                auto: false,
                why: Why::LongRed,
                at,
                signatures: vec![],
                also: vec![],
                repeats: vec![],
                others: vec![],
                see: vec![],
            },
        );
    }

    // A job that went green clears its freeze with the rest of its state (above), and a
    // job that is red and checked is not looked at again until another threshold.
    out
}

/// A task that named this job landed a change after the red commit: the red may predate the
/// fix, so wait for a run of a newer commit instead of filing (task 1577).
fn fixed_since(ctx: &Ctx, workflow: &str, job: &str, red_ms: u64) -> bool {
    ctx.recent.iter().any(|t| {
        ctx.landed.get(&t.id).is_some_and(|l| *l > red_ms)
            && (names_job(&t.title, workflow, job)
                || names_job(&t.body, workflow, job)
                || names_reusable_job(&t.title, job)
                || names_reusable_job(&t.body, job))
    })
}

/// A red job whose latest red run is already covered by a ticket: no new evidence, so the
/// long-red rule does not file it again.
fn held(js: &JobState) -> bool {
    js.covered != 0
        && (js.last_red.run <= js.covered || js.landed_ms.is_some_and(|l| js.last_red.at_ms < l))
}

/// Red jobs the long-red rule holds back: `(key, run, ticket)`.
pub fn held_back(state: &State, rules: &Rules) -> Vec<(String, u64, Option<u64>)> {
    let mut v = vec![];
    for (w, ws) in &state.workflows {
        if rules.excluded(w) {
            continue;
        }
        for (j, js) in &ws.jobs {
            if js.red && js.ticket.is_some() && held(js) {
                let item = (group_key(w, j), js.last_red.run, js.ticket);
                if !v.contains(&item) {
                    v.push(item);
                }
            }
        }
    }
    v
}

/// The shard number of a job name `name (os, N)`.
fn shard_of(job: &str) -> Option<&str> {
    let inner = job.strip_suffix(')')?;
    let (_, n) = inner.rsplit_once(", ")?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(n)
}

/// One line of the held-back view: the shards of a job (or the job) under one ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldLine {
    /// The group key (`CI/exit-scripts (ubuntu-latest, *)` for shards).
    pub key: String,
    pub run: u64,
    pub ticket: u64,
    pub shards: Vec<String>,
    /// The ticket landed a change.
    pub landed: bool,
    /// The job runs only in the full run: it is confirmed by the next one.
    pub full: bool,
}

impl HeldLine {
    /// `CI/exit-scripts (ubuntu-latest): shards 1, 4` or the plain job key.
    pub fn name(&self) -> String {
        match (self.key.strip_suffix(", *)"), self.shards.is_empty()) {
            (Some(head), false) => format!(
                "{head}): shard{} {}",
                if self.shards.len() == 1 { "" } else { "s" },
                self.shards.join(", ")
            ),
            _ => self.key.clone(),
        }
    }
    /// The banner for a job whose open ticket is fixing it.
    pub fn open_text(&self) -> String {
        format!("{} red; #{} is fixing it", self.name(), self.ticket)
    }
}

/// Held-back red jobs, by shard group and ticket. Jobs with a ticket that has no landing
/// recorded are `open` (being fixed); with one, landed and not yet confirmed by a finished run.
pub fn held_lines(state: &State, rules: &Rules) -> Vec<HeldLine> {
    let mut v: Vec<HeldLine> = vec![];
    for (w, ws) in &state.workflows {
        if rules.excluded(w) {
            continue;
        }
        for (j, js) in &ws.jobs {
            let (true, Some(t), true) = (js.red, js.ticket, held(js)) else {
                continue;
            };
            let key = group_key(w, j);
            let landed = js.landed_ms.is_some();
            let i = match v
                .iter()
                .position(|l| l.key == key && l.ticket == t && l.landed == landed)
            {
                Some(i) => i,
                None => {
                    v.push(HeldLine {
                        key,
                        run: 0,
                        ticket: t,
                        shards: vec![],
                        landed,
                        full: js.full,
                    });
                    v.len() - 1
                }
            };
            v[i].run = v[i].run.max(js.last_red.run);
            if let Some(n) = shard_of(j) {
                v[i].shards.push(n.to_string());
            }
        }
    }
    v
}

/// The quiet line for jobs whose fix landed and that no finished run has confirmed yet.
pub fn unconfirmed_text(lines: &[HeldLine]) -> Option<String> {
    let l: Vec<&HeldLine> = lines.iter().filter(|l| l.landed).collect();
    if l.is_empty() {
        return None;
    }
    let items: Vec<String> = l
        .iter()
        .map(|l| {
            let wait = if l.full { ", next full run" } else { "" };
            format!("{} (#{}{wait})", l.name(), l.ticket)
        })
        .collect();
    let n = items.len();
    Some(format!(
        "{n} CI job{}: fix landed, not yet confirmed by a finished run: {}",
        if n == 1 { "" } else { "s" },
        items.join("; ")
    ))
}

/// The text the status shows for a held-back job.
pub fn held_text(key: &str, run: u64, ticket: Option<u64>) -> String {
    match ticket {
        Some(t) => {
            format!("{key} still red on run {run}; #{t} covered it; waiting for a newer run")
        }
        None => format!("{key} still red on run {run}; waiting for a newer run"),
    }
}

/// Like `held_text`, for a job whose newer runs `timed_out` of them did not finish it:
/// "CI/x still red on run N; #T landed 3h ago; the 5 runs since timed out before finishing it".
/// With no such runs it is `held_text`.
pub fn held_text_timeouts(
    key: &str,
    run: u64,
    ticket: Option<u64>,
    landed_ms: Option<u64>,
    timed_out_since: usize,
    now_ms: u64,
) -> String {
    if timed_out_since == 0 {
        return held_text(key, run, ticket);
    }
    let runs = if timed_out_since == 1 {
        "the 1 run since timed out".to_string()
    } else {
        format!("the {timed_out_since} runs since timed out")
    };
    let t = match (ticket, landed_ms) {
        (Some(t), Some(l)) => format!("#{t} landed {}; ", ago(now_ms.saturating_sub(l))),
        (Some(t), None) => format!("#{t} covered it; "),
        _ => String::new(),
    };
    format!("{key} still red on run {run}; {t}{runs} before finishing it")
}

fn ago(ms: u64) -> String {
    let m = ms / 60_000;
    match m {
        0..=59 => format!("{m}m ago"),
        60..=2879 => format!("{}h ago", m / 60),
        _ => format!("{}d ago", m / 1440),
    }
}

/// For a held-back job: when its ticket landed, and how many runs newer than its last red
/// timed out. `(key, landed_ms, timed_out_since)` for every red job, held or not.
pub fn timeout_notes(state: &State) -> BTreeMap<String, (Option<u64>, usize)> {
    let mut m = BTreeMap::new();
    for (w, ws) in &state.workflows {
        for (j, js) in &ws.jobs {
            let n = js.timeouts.iter().filter(|r| **r > js.last_red.run).count();
            m.insert(key(w, j), (js.landed_ms, n));
        }
    }
    m
}

/// Jobs that hit their time limit since their last result: `(key, runs, filed)`.
pub fn timeouts(state: &State, rules: &Rules) -> Vec<(String, usize, bool)> {
    let mut v = vec![];
    for (w, ws) in &state.workflows {
        if rules.excluded(w) {
            continue;
        }
        for (j, js) in &ws.jobs {
            if !js.timeouts.is_empty() {
                v.push((key(w, j), js.timeouts.len(), js.timeout_filed));
            }
        }
    }
    v
}

/// The job's red names the tests (or scripts) that fail and nothing else, so landing can tell
/// a candidate's own failure from this one. A compile error, or a log that gave no name, cannot
/// be told apart: every candidate would fail the same way.
pub fn names_tests(js: &JobState) -> bool {
    !js.signatures.is_empty() && !js.signatures.iter().any(|s| s.starts_with(ERROR_SIG))
}

/// A red that holds landing: a frozen job whose red does not name its failing tests (one
/// that does is judged by landing, excused where a candidate fails the same test).
fn holds_landing(js: &JobState) -> bool {
    js.red && js.freeze && !names_tests(js)
}

/// The jobs whose red holds the freeze: `workflow/job` and the task that fixes it.
pub fn freezing(state: &State) -> Vec<(String, Option<u64>)> {
    let mut v = vec![];
    for (w, ws) in &state.workflows {
        for (j, js) in &ws.jobs {
            if holds_landing(js) {
                v.push((key(w, j), js.ticket));
            }
        }
    }
    v
}

/// Gate jobs red on the base that name their failing tests: landing continues and excuses a
/// candidate's red in the same tests. `(key, fix ticket)`.
pub fn landing_continues(state: &State) -> Vec<(String, Option<u64>)> {
    let mut v = vec![];
    for (w, ws) in &state.workflows {
        for (j, js) in &ws.jobs {
            if js.red && js.freeze && names_tests(js) {
                v.push((key(w, j), js.ticket));
            }
        }
    }
    v
}

/// Jobs red and waiting for agreement: `(key, red runs so far)`.
pub fn pending(state: &State, rules: &Rules) -> Vec<(String, usize)> {
    let mut v = vec![];
    for (w, ws) in &state.workflows {
        if rules.excluded(w) {
            continue;
        }
        for (j, js) in &ws.jobs {
            if js.red && !js.known && js.ticket.is_none() && js.checked.is_none() {
                v.push((key(w, j), js.pending.len()));
            }
        }
    }
    v
}

/// Record that `key` was filed as `task`.
pub fn filed(state: &mut State, f: &File, task: Option<u64>, now_ms: u64, url: &str) {
    if f.why != Why::Timeout {
        let ws = state.workflows.get_mut(&f.workflow);
        if let Some(ws) = ws {
            for name in std::iter::once(&f.job).chain(&f.also) {
                if let Some(js) = ws.jobs.get_mut(name) {
                    js.ticket = task;
                    set_sigs(js);
                    js.covered = js.covered.max(if *name == f.job {
                        f.at.run
                    } else {
                        js.last_red.run
                    });
                    js.landed_ms = None;
                }
            }
        }
    }
    if f.why != Why::Timeout {
        for o in &f.others {
            let js = state
                .workflows
                .get_mut(&o.workflow)
                .and_then(|w| w.jobs.get_mut(&o.job));
            if let Some(js) = js {
                js.ticket = task;
                set_sigs(js);
                js.covered = js.covered.max(o.at.run.max(js.last_red.run));
                js.landed_ms = None;
            }
        }
    }
    state.filed.push(Filed {
        key: f.group(),
        task,
        at: now_ms,
        urgent: f.urgent,
        proposed: f.proposed,
        auto: f.auto,
        url: url.to_string(),
    });
    let n = state.filed.len();
    if n > 20 {
        state.filed.drain(..n - 20);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            workflows: vec![],
            exclude: vec!["Gherkin".into()],
            gate: Some("CI/pr-gate".into()),
            agreement: 2,
            red_ticket_after_ms: 3 * 3_600_000,
            max_open_auto: 2,
            freeze_on_gate: true,
            auto_approve: false,
            auto_approve_max: 5,
            auto_revert: false,
            dry_run: true,
            max_reverts_per_day: 1,
        }
    }

    fn run(id: u64, wf: &str, concl: &str, jobs: &[(&str, &str)]) -> RunRec {
        RunRec {
            id,
            workflow: wf.into(),
            sha: format!("sha{id}"),
            url: format!("https://x/runs/{id}"),
            created_ms: id * 1000,
            conclusion: Some(concl.into()),
            full: false,
            jobs: jobs
                .iter()
                .enumerate()
                .map(|(i, (n, c))| JobRec {
                    id: id * 10 + i as u64,
                    name: (*n).into(),
                    conclusion: Some((*c).into()),
                    signatures: vec![],
                })
                .collect(),
        }
    }

    fn go(
        s: &mut State,
        runs: &[RunRec],
        now: u64,
        named: &BTreeMap<String, Option<u64>>,
        open: u32,
    ) -> Vec<File> {
        let r = rules();
        step(
            s,
            runs,
            &Ctx {
                rules: &r,
                now_ms: now,
                named,
                open_auto: open,
                open_approved: 0,
                recent: &[],
                landed: &BTreeMap::new(),
                named_sigs: &BTreeMap::new(),
                canceled: &BTreeSet::new(),
                open: &[],
            },
        )
    }

    fn none() -> BTreeMap<String, Option<u64>> {
        BTreeMap::new()
    }

    #[test]
    fn seeding_files_nothing_even_for_a_red() {
        let mut s = State::default();
        let f = go(
            &mut s,
            &[run(
                1,
                "CI",
                "failure",
                &[("pr-gate", "failure"), ("a", "success")],
            )],
            5000,
            &none(),
            0,
        );
        assert!(f.is_empty());
        assert!(s.workflows["CI"].jobs["pr-gate"].known);
        assert!(freezing(&s).is_empty());
    }

    #[test]
    fn failed_runs_with_no_failed_job_are_due_at_agreement_and_a_success_clears() {
        let mut s = State::default();
        let ok = &[("a", "success"), ("live", "success"), ("pack", "success")];
        go(&mut s, &[run(1, "CI", "success", ok)], 5000, &none(), 0);
        // One cancelled run says nothing.
        let cancelled = run(2, "CI", "cancelled", &[("a", "cancelled")]);
        go(&mut s, &[cancelled], 6000, &none(), 0);
        assert!(s.workflows["CI"].untested.is_empty());
        // `pack` does not appear at all, `live` is cancelled, `a` is skipped.
        let bad = &[("a", "skipped"), ("live", "cancelled")];
        let f = go(&mut s, &[run(3, "CI", "failure", bad)], 7000, &none(), 0);
        assert!(f.is_empty());
        assert!(untested_due(&s, &rules()).is_empty());
        assert!(untested_since(&s).is_empty());
        go(&mut s, &[run(4, "CI", "failure", bad)], 8000, &none(), 0);
        let due = untested_due(&s, &rules());
        assert_eq!(due.len(), 1);
        let (w, u) = &due[0];
        assert_eq!((w.as_str(), u.runs, u.since_ms), ("CI", 2, 3000));
        let jobs: Vec<(&str, &str)> = u
            .jobs
            .iter()
            .map(|(j, c)| (j.as_str(), c.as_str()))
            .collect();
        assert_eq!(
            jobs,
            [("a", "skipped"), ("live", "cancelled"), ("pack", ABSENT)]
        );
        untested_filed(&mut s, "CI", false);
        assert!(untested_due(&s, &rules()).is_empty());
        assert_eq!(untested_since(&s), [("CI".to_string(), 3000)]);
        // A full run that passed says nothing about the push runs.
        let mut full = run(5, "CI", "success", ok);
        full.full = true;
        go(&mut s, &[full], 9000, &none(), 0);
        assert_eq!(untested_since(&s).len(), 1);
        go(&mut s, &[run(6, "CI", "success", ok)], 10_000, &none(), 0);
        assert!(s.workflows["CI"].untested.is_empty());
    }

    #[test]
    fn a_failed_timed_out_or_warned_job_is_a_tested_run() {
        for judged in ["failure", "timed_out", WARNED] {
            let mut s = State::default();
            let skipped = &[("a", "skipped")];
            go(
                &mut s,
                &[run(1, "CI", "failure", skipped)],
                5000,
                &none(),
                0,
            );
            assert_eq!(s.workflows["CI"].untested[0].runs, 1, "seeding counts");
            let r = run(2, "CI", "failure", &[("a", judged), ("b", "cancelled")]);
            go(&mut s, &[r], 6000, &none(), 0);
            assert!(s.workflows["CI"].untested.is_empty(), "{judged}");
        }
    }

    #[test]
    fn a_cancelled_newest_run_does_not_seed() {
        let mut s = State::default();
        let runs = [
            run(1, "CI", "success", &[("a", "success")]),
            run(2, "CI", "cancelled", &[("a", "cancelled")]),
        ];
        assert_eq!(needs_jobs(&s, &rules(), &runs), vec![1]);
        go(&mut s, &runs, 5000, &none(), 0);
        assert!(!s.workflows["CI"].jobs["a"].red);
        assert_eq!(s.workflows["CI"].last_run, 1);
    }

    #[test]
    fn a_gate_red_that_names_its_tests_does_not_freeze_landing() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("pr-gate", "success")])],
            5000,
            &none(),
            0,
        );
        let mut red = run(2, "CI", "failure", &[("pr-gate", "failure")]);
        red.jobs[0].signatures = vec!["suite::a_test".into()];
        let f = go(&mut s, &[red], 6000, &none(), 0);
        assert_eq!(f.len(), 1);
        filed(&mut s, &f[0], Some(7), 6000, "u");
        // Filed for (the fix task exists), but landing is not held.
        assert!(freezing(&s).is_empty());
        assert_eq!(
            landing_continues(&s),
            vec![("CI/pr-gate".to_string(), Some(7))]
        );
    }

    #[test]
    fn a_gate_red_of_one_xctest_does_not_freeze_landing() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("pr-gate", "success")])],
            5000,
            &none(),
            0,
        );
        let mut red = run(2, "CI", "failure", &[("pr-gate", "failure")]);
        red.jobs[0].signatures = signatures(
            "/home/runner/work/star/star/Tests/A/VideoTests.swift:42: error: VideoTests.testStop : XCTAssertTrue failed - x\n\
             Test Case 'VideoTests.testStop' failed (0.1 seconds)\n",
        );
        let f = go(&mut s, &[red], 6000, &none(), 0);
        filed(&mut s, &f[0], Some(7), 6000, "u");
        assert!(freezing(&s).is_empty());
        assert_eq!(landing_continues(&s).len(), 1);
    }

    fn unfinished(id: u64, jobs: &[(&str, &str)]) -> RunRec {
        let mut r = run(id, "CI", "success", jobs);
        r.conclusion = None;
        r
    }

    /// `pr-gate` green in run 1 and red, with no test named, in run 2.
    fn frozen() -> State {
        let mut s = State::default();
        let jobs = |c| [("pr-gate", c), ("lint", "success")];
        go(
            &mut s,
            &[run(1, "CI", "success", &jobs("success"))],
            5000,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(2, "CI", "failure", &jobs("failure"))],
            6000,
            &none(),
            0,
        );
        filed(&mut s, &f[0], Some(7), 6000, "u");
        assert_eq!(freezing(&s).len(), 1);
        s
    }

    #[test]
    fn a_green_gate_job_in_an_unfinished_run_lifts_the_freeze() {
        let mut s = frozen();
        // Anything but a success changes nothing.
        for c in ["failure", "cancelled", "skipped"] {
            go(
                &mut s,
                &[unfinished(3, &[("pr-gate", c)])],
                7000,
                &none(),
                1,
            );
            assert_eq!(freezing(&s).len(), 1, "{c}");
        }
        let mut running = unfinished(3, &[("pr-gate", "success")]);
        running.jobs[0].conclusion = None;
        go(&mut s, &[running], 7000, &none(), 1);
        assert_eq!(freezing(&s).len(), 1);
        // An older run than the red proves nothing.
        go(
            &mut s,
            &[unfinished(1, &[("pr-gate", "success")])],
            7000,
            &none(),
            1,
        );
        assert_eq!(freezing(&s).len(), 1);
        let green = unfinished(3, &[("pr-gate", "success")]);
        assert_eq!(
            unfinished_needs_jobs(&s, &rules(), std::slice::from_ref(&green)),
            vec![(3, vec!["pr-gate".to_string()])]
        );
        go(&mut s, std::slice::from_ref(&green), 8000, &none(), 1);
        assert!(freezing(&s).is_empty());
        assert!(!s.workflows["CI"].jobs["pr-gate"].red);
        // Nothing more is asked once lifted.
        assert!(unfinished_needs_jobs(&s, &rules(), &[green]).is_empty());
    }

    #[test]
    fn an_unfinished_run_files_nothing_and_is_read_again_when_it_finishes() {
        let mut s = frozen();
        let jobs = [("pr-gate", "success"), ("lint", "failure")];
        let f = go(&mut s, &[unfinished(3, &jobs)], 7000, &none(), 1);
        assert!(f.is_empty());
        assert_eq!(s.workflows["CI"].last_run, 2);
        assert!(!s.workflows["CI"].jobs["lint"].red);
        let done = run(3, "CI", "failure", &jobs);
        assert_eq!(
            needs_jobs(&s, &rules(), std::slice::from_ref(&done)),
            vec![3]
        );
        go(&mut s, &[done], 8000, &none(), 1);
        assert_eq!(s.workflows["CI"].last_run, 3);
        assert!(s.workflows["CI"].jobs["lint"].red);
        // A rerun that leaves the gate red freezes again, as for any new red.
        go(
            &mut s,
            &[run(4, "CI", "failure", &[("pr-gate", "failure")])],
            9000,
            &none(),
            1,
        );
        assert_eq!(freezing(&s).len(), 1);
    }

    #[test]
    fn an_xctest_assertion_line_names_the_test_and_is_no_compile_error() {
        let linux = "/home/runner/work/star/star/Tests/A/VideoTests.swift:42: error: VideoTests.testStop : XCTAssertTrue failed - x";
        let mac = "/Users/runner/work/star/star/Tests/A/VideoTests.swift:42: error: -[StarTests.VideoTests testStop] : XCTAssertEqual failed: (\"1\")";
        for prefix in ["", "##[error]", "2026-12-23T13:50:00.0000000Z ##[error]"] {
            assert_eq!(
                signatures(&format!("{prefix}{linux}\n")),
                vec!["VideoTests.testStop".to_string()]
            );
            assert_eq!(
                signatures(&format!("{prefix}{mac}\n")),
                vec!["StarTests.VideoTests.testStop".to_string()]
            );
        }
        let compile =
            "/home/runner/work/star/star/Sources/A/a.swift:3:7: error: cannot find 'x' in scope";
        assert_eq!(
            signatures(&format!("{linux}\n{compile}\n")),
            vec![
                "VideoTests.testStop".to_string(),
                "error: Sources/A/a.swift: cannot find 'x' in scope".to_string(),
            ]
        );
    }

    #[test]
    fn a_gate_red_that_names_nothing_still_freezes_landing() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("pr-gate", "success")])],
            5000,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(2, "CI", "failure", &[("pr-gate", "failure")])],
            6000,
            &none(),
            0,
        );
        filed(&mut s, &f[0], Some(7), 6000, "u");
        assert_eq!(freezing(&s), vec![("CI/pr-gate".to_string(), Some(7))]);
        assert!(landing_continues(&s).is_empty());
    }

    #[test]
    fn a_gate_red_files_at_once_and_freezes_until_green() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("pr-gate", "success")])],
            5000,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(2, "CI", "failure", &[("pr-gate", "failure")])],
            6000,
            &none(),
            0,
        );
        assert_eq!(f.len(), 1);
        assert!(f[0].urgent && !f[0].proposed);
        assert_eq!(f[0].why, Why::Gate);
        assert_eq!(f[0].at.sha, "sha2");
        filed(&mut s, &f[0], Some(7), 6000, "u");
        assert_eq!(freezing(&s), vec![("CI/pr-gate".to_string(), Some(7))]);
        // Still red on the next run: no second filing.
        let f = go(
            &mut s,
            &[run(3, "CI", "failure", &[("pr-gate", "failure")])],
            7000,
            &none(),
            1,
        );
        assert!(f.is_empty());
        assert_eq!(freezing(&s).len(), 1);
        go(
            &mut s,
            &[run(4, "CI", "success", &[("pr-gate", "success")])],
            8000,
            &none(),
            1,
        );
        assert!(freezing(&s).is_empty());
    }

    #[test]
    fn a_gate_red_with_freeze_off_files_and_does_not_freeze() {
        let mut s = State::default();
        let mut r = rules();
        r.freeze_on_gate = false;
        let named = none();
        let go2 = |s: &mut State, runs: &[RunRec]| {
            step(
                s,
                runs,
                &Ctx {
                    rules: &r,
                    now_ms: 9000,
                    named: &named,
                    open_auto: 0,
                    open_approved: 0,
                    recent: &[],
                    landed: &BTreeMap::new(),
                    named_sigs: &BTreeMap::new(),
                    canceled: &BTreeSet::new(),
                    open: &[],
                },
            )
        };
        go2(
            &mut s,
            &[run(1, "CI", "success", &[("pr-gate", "success")])],
        );
        let f = go2(
            &mut s,
            &[run(2, "CI", "failure", &[("pr-gate", "failure")])],
        );
        assert_eq!(f.len(), 1);
        assert!(freezing(&s).is_empty());
    }

    #[test]
    fn a_job_red_once_then_green_files_nothing() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("a", "success")])],
            5000,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(2, "CI", "failure", &[("a", "failure")])],
            6000,
            &none(),
            0,
        );
        assert!(f.is_empty());
        assert_eq!(pending(&s, &rules()), vec![("CI/a".to_string(), 1)]);
        let f = go(
            &mut s,
            &[run(3, "CI", "success", &[("a", "success")])],
            7000,
            &none(),
            0,
        );
        assert!(f.is_empty());
        assert!(pending(&s, &rules()).is_empty());
    }

    #[test]
    fn red_on_two_different_runs_files_one_task() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("a", "success")])],
            5000,
            &none(),
            0,
        );
        go(
            &mut s,
            &[run(2, "CI", "failure", &[("a", "failure")])],
            6000,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(3, "CI", "failure", &[("a", "failure")])],
            7000,
            &none(),
            0,
        );
        assert_eq!(f.len(), 1);
        assert!(!f[0].urgent);
        assert_eq!(f[0].why, Why::Agreed);
        filed(&mut s, &f[0], Some(9), 7000, "u");
        let f = go(
            &mut s,
            &[run(4, "CI", "failure", &[("a", "failure")])],
            8000,
            &none(),
            1,
        );
        assert!(f.is_empty());
    }

    #[test]
    fn red_runs_of_one_job_on_different_commits_share_the_workflow_key() {
        // The workflow's name, never a run's display title, is what the adapter hands over (s928).
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("windows", "success")])],
            5000,
            &none(),
            0,
        );
        go(
            &mut s,
            &[run(2, "CI", "failure", &[("windows", "failure")])],
            6000,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(3, "CI", "failure", &[("windows", "failure")])],
            7000,
            &none(),
            0,
        );
        assert_eq!(f.len(), 1);
        assert_eq!(key(&f[0].workflow, &f[0].job), "CI/windows");
        assert_eq!(s.workflows.keys().collect::<Vec<_>>(), vec!["CI"]);
    }

    #[test]
    fn the_same_run_seen_twice_is_not_agreement() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("a", "success")])],
            5000,
            &none(),
            0,
        );
        let r2 = run(2, "CI", "failure", &[("a", "failure")]);
        go(&mut s, std::slice::from_ref(&r2), 6000, &none(), 0);
        let f = go(&mut s, &[r2], 7000, &none(), 0);
        assert!(f.is_empty());
    }

    fn red_then_timeouts(s: &mut State, n: u64) -> Vec<File> {
        go(
            s,
            &[run(1, "CI", "success", &[("a", "success")])],
            0,
            &none(),
            0,
        );
        go(
            s,
            &[run(2, "CI", "failure", &[("a", "failure")])],
            1000,
            &none(),
            0,
        );
        let mut all = vec![];
        for id in 3..3 + n {
            all.extend(go(
                s,
                &[run(id, "CI", "failure", &[("a", "timed_out")])],
                2000,
                &none(),
                0,
            ));
        }
        all
    }

    #[test]
    fn timeouts_agree_into_one_ticket_and_no_more() {
        let mut s = State::default();
        let f = red_then_timeouts(&mut s, 4);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].why, Why::Timeout);
        assert_eq!(f[0].at.run, 4);
        assert_eq!(timeouts(&s, &rules()), vec![("CI/a".to_string(), 4, true)]);
        // The red job's own ticket state is untouched.
        assert!(s.workflows["CI"].jobs["a"].ticket.is_none());
    }

    #[test]
    fn one_timeout_is_not_agreement() {
        let mut s = State::default();
        assert!(red_then_timeouts(&mut s, 1).is_empty());
        assert_eq!(timeouts(&s, &rules()), vec![("CI/a".to_string(), 1, false)]);
    }

    #[test]
    fn a_superseded_cancelled_run_changes_nothing() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("a", "success")])],
            0,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(2, "CI", "cancelled", &[("a", "cancelled")])],
            1000,
            &none(),
            0,
        );
        assert!(f.is_empty());
        assert!(timeouts(&s, &rules()).is_empty());
    }

    #[test]
    fn a_result_clears_the_timeouts() {
        let mut s = State::default();
        assert_eq!(red_then_timeouts(&mut s, 2).len(), 1);
        go(
            &mut s,
            &[run(9, "CI", "success", &[("a", "success")])],
            3000,
            &none(),
            0,
        );
        assert!(timeouts(&s, &rules()).is_empty());
        assert!(!s.workflows["CI"].jobs["a"].red);
        // A failure also ends the count, and a new run of timeouts can file again.
        let f = red_then_timeouts_from(&mut s, 10);
        assert_eq!(f.len(), 1);
    }

    fn red_then_timeouts_from(s: &mut State, from: u64) -> Vec<File> {
        let mut all = vec![];
        for id in from..from + 2 {
            all.extend(go(
                s,
                &[run(id, "CI", "failure", &[("a", "timed_out")])],
                4000,
                &none(),
                0,
            ));
        }
        all
    }

    #[test]
    fn held_text_names_the_runs_that_timed_out_and_the_landing() {
        let mut s = State::default();
        red_then_timeouts(&mut s, 5);
        let notes = timeout_notes(&s);
        let (_, n) = notes["CI/a"];
        assert_eq!(n, 5);
        let h = 3_600_000;
        let t = held_text_timeouts("CI/a", 2, Some(7), Some(h), n, 4 * h);
        assert_eq!(
            t,
            "CI/a still red on run 2; #7 landed 3h ago; the 5 runs since timed out before finishing it"
        );
        assert_eq!(
            held_text_timeouts("CI/a", 2, Some(7), None, 0, 0),
            held_text("CI/a", 2, Some(7))
        );
    }

    #[test]
    fn infrastructure_conclusions_file_nothing() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(
                1,
                "CI",
                "success",
                &[("pr-gate", "success"), ("a", "success")],
            )],
            5000,
            &none(),
            0,
        );
        for (i, c) in ["cancelled", "startup_failure"].iter().enumerate() {
            let id = 2 + i as u64;
            // A failed run whose jobs ended in infrastructure.
            let f = go(
                &mut s,
                &[run(id, "CI", "failure", &[("pr-gate", c), ("a", c)])],
                6000,
                &none(),
                0,
            );
            assert!(f.is_empty(), "{c}");
        }
        assert!(!s.workflows["CI"].jobs["pr-gate"].red);
        // A skipped job inside a finished run changes nothing either.
        go(
            &mut s,
            &[run(9, "CI", "success", &[("pr-gate", "skipped")])],
            6000,
            &none(),
            0,
        );
        assert!(!s.workflows["CI"].jobs["pr-gate"].red);
    }

    fn fixture(n: &str) -> String {
        match n {
            "lint_spdx.log" => include_str!("../tests/fixtures/ci_logs/lint_spdx.log"),
            "monitor_compose.log" => include_str!("../tests/fixtures/ci_logs/monitor_compose.log"),
            "cargo_test.log" => include_str!("../tests/fixtures/ci_logs/cargo_test.log"),
            "rustfmt_diff.log" => include_str!("../tests/fixtures/ci_logs/rustfmt_diff.log"),
            "no_marker.log" => include_str!("../tests/fixtures/ci_logs/no_marker.log"),
            other => panic!("unknown ci log fixture {other}"),
        }
        .to_string()
    }

    #[test]
    fn excerpt_of_the_lint_log_has_the_spdx_line_and_no_post_job_noise() {
        let e = error_excerpt(&fixture("lint_spdx.log"), 60);
        assert!(
            e.contains("missing SPDX-License-Identifier: GPL-3.0-or-later in scripts/exit/s653.sh")
        );
        assert!(e.contains("Step: Run bash scripts/check-spdx.sh"), "{e}");
        assert!(!e.contains("Post job cleanup"), "{e}");
        assert!(!e.contains('\u{1b}') && !e.contains("2026-11-20T"), "{e}");
    }

    #[test]
    fn excerpt_of_monitor_compose_has_the_conformance_lines() {
        let e = error_excerpt(&fixture("monitor_compose.log"), 60);
        assert!(e.contains("conformance failed: 21 difference(s)"), "{e}");
        assert!(e.contains("checkpoint-"), "{e}");
        assert!(!e.contains("Cache cleanup"), "{e}");
    }

    #[test]
    fn excerpt_of_a_cargo_failure_names_the_test() {
        let e = error_excerpt(&fixture("cargo_test.log"), 60);
        assert!(e.contains("panicked at"), "{e}");
        assert!(e.contains("ci_watch::tests::red_is_filed"), "{e}");
    }

    #[test]
    fn excerpt_of_a_rustfmt_failure_has_the_diff() {
        let e = error_excerpt(&fixture("rustfmt_diff.log"), 60);
        assert!(
            e.contains("Diff in /home/runner/work/mason/crates/core/src/lib.rs:12:"),
            "{e}"
        );
    }

    #[test]
    fn excerpt_with_no_marker_is_the_lines_before_the_post_job_section() {
        let e = error_excerpt(&fixture("no_marker.log"), 3);
        assert!(
            e.ends_with("step three done\nthe thing stopped talking"),
            "{e}"
        );
        assert!(!e.contains("Post job cleanup"), "{e}");
        assert!(!e.contains("step one done"), "{e}");
    }

    #[test]
    fn a_red_job_whose_next_run_skips_or_is_neutral_is_no_longer_red() {
        for c in ["skipped", "neutral"] {
            let mut s = State::default();
            go(
                &mut s,
                &[run(1, "CI", "failure", &[("a", "failure")])],
                5000,
                &none(),
                0,
            );
            assert!(s.workflows["CI"].jobs["a"].red);
            go(
                &mut s,
                &[run(2, "CI", "success", &[("a", c)])],
                6000,
                &none(),
                0,
            );
            assert!(!s.workflows["CI"].jobs["a"].red, "{c}");
        }
    }

    #[test]
    fn a_cancelled_job_leaves_a_red_job_red() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "failure", &[("a", "failure")])],
            5000,
            &none(),
            0,
        );
        go(
            &mut s,
            &[run(2, "CI", "failure", &[("a", "cancelled")])],
            6000,
            &none(),
            0,
        );
        assert!(s.workflows["CI"].jobs["a"].red);
    }

    #[test]
    fn a_long_red_is_filed_once_per_threshold_on_an_injected_clock() {
        let mut s = State::default();
        let h = 3_600_000;
        go(
            &mut s,
            &[run(1, "CI", "success", &[("a", "success")])],
            0,
            &none(),
            0,
        );
        go(
            &mut s,
            &[run(2, "CI", "failure", &[("a", "failure")])],
            1000,
            &none(),
            0,
        );
        // One red run, not agreed; not yet long.
        assert!(go(&mut s, &[], 2 * h, &none(), 0).is_empty());
        let f = go(&mut s, &[], 3 * h + 2000, &none(), 0);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].why, Why::LongRed);
        filed(&mut s, &f[0], Some(5), 3 * h + 2000, "u");
        // Still red on the same run: never again, however long.
        assert!(go(&mut s, &[], 4 * h, &none(), 0).is_empty());
        assert!(go(&mut s, &[], 60 * h, &none(), 0).is_empty());
        // A newer red run is new evidence.
        go(
            &mut s,
            &[run(3, "CI", "failure", &[("a", "failure")])],
            61 * h,
            &none(),
            0,
        );
        assert_eq!(go(&mut s, &[], 70 * h, &none(), 0).len(), 1);
    }

    const H: u64 = 3_600_000;

    fn go_r(
        s: &mut State,
        runs: &[RunRec],
        now: u64,
        recent: &[RecentTask],
        landed: &BTreeMap<u64, u64>,
    ) -> Vec<File> {
        let r = rules();
        step(
            s,
            runs,
            &Ctx {
                rules: &r,
                now_ms: now,
                named: &none(),
                open_auto: 0,
                open_approved: 0,
                recent,
                landed,
                named_sigs: &none(),
                canceled: &BTreeSet::new(),
                open: &[],
            },
        )
    }

    fn red_filed(s: &mut State, task: u64) {
        go(
            s,
            &[run(1, "CI", "success", &[("a", "success")])],
            0,
            &none(),
            0,
        );
        go(
            s,
            &[run(2, "CI", "failure", &[("a", "failure")])],
            1000,
            &none(),
            0,
        );
        let f = go_r(s, &[], 4 * H, &[], &BTreeMap::new());
        assert_eq!(f.len(), 1);
        filed(s, &f[0], Some(task), 4 * H, "u");
    }

    #[test]
    fn a_landed_ticket_with_no_newer_run_files_nothing() {
        let mut s = State::default();
        red_filed(&mut s, 5);
        let landed: BTreeMap<u64, u64> = [(5, 5 * H)].into();
        let recent = [RecentTask {
            id: 5,
            title: "CI/a red on develop".into(),
            body: "Run: https://x/runs/2".into(),
        }];
        for i in 1..=10 {
            assert!(go_r(&mut s, &[], 5 * H + i * 4 * H, &recent, &landed).is_empty());
        }
        assert_eq!(
            held_back(&s, &rules()),
            vec![("CI/a".to_string(), 2, Some(5))]
        );
        // A newer red run, of a commit after the landing: filed once.
        let mut r3 = run(3, "CI", "failure", &[("a", "failure")]);
        r3.created_ms = 6 * H;
        go_r(&mut s, &[r3], 50 * H, &recent, &landed);
        let f = go_r(&mut s, &[], 60 * H, &recent, &landed);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].at.run, 3);
        filed(&mut s, &f[0], Some(6), 60 * H, "u");
        assert!(go_r(&mut s, &[], 90 * H, &recent, &landed).is_empty());
    }

    #[test]
    fn names_reusable_job_needs_a_slash_name_and_a_workflow() {
        let j = "OpenCV (windows) / OpenCV (Windows, MSVC 14.40)";
        assert!(names_reusable_job(&format!("`CLI Build/{j}` red"), j));
        assert!(!names_reusable_job(&format!("{j} red"), j));
        assert!(!names_reusable_job("CI/a red", "a"));
    }

    /// A red of `B/<job>` at `sha`-time 2000 ms, filed once; returns the state after the first
    /// green and the red run.
    fn reusable_red(job: &str, red_at: u64) -> (State, RunRec) {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "B", "success", &[(job, "success")])],
            0,
            &none(),
            0,
        );
        let mut r = run(2, "B", "failure", &[(job, "failure")]);
        r.created_ms = red_at;
        go(&mut s, &[r.clone()], red_at + 1, &none(), 0);
        (s, r)
    }

    fn landed_task(job: &str) -> ([RecentTask; 1], BTreeMap<u64, u64>) {
        (
            [RecentTask {
                id: 7,
                title: format!("A/{job} red on develop"),
                body: String::new(),
            }],
            [(7, 10 * H)].into(),
        )
    }

    #[test]
    fn a_fix_for_the_same_reusable_job_from_another_workflow_holds_back_an_older_red() {
        let job = "caller / reusable";
        let (mut s, _) = reusable_red(job, 2 * H);
        let (recent, landed) = landed_task(job);
        assert!(go_r(&mut s, &[], 20 * H, &recent, &landed).is_empty());
    }

    #[test]
    fn a_fix_for_a_plain_job_of_another_workflow_does_not_hold_back_the_red() {
        let job = "reusable";
        let (mut s, _) = reusable_red(job, 2 * H);
        let (recent, landed) = landed_task(job);
        assert_eq!(go_r(&mut s, &[], 20 * H, &recent, &landed).len(), 1);
    }

    #[test]
    fn a_signature_less_red_after_a_landed_fix_names_it_as_a_repeat() {
        let job = "caller / reusable";
        let (mut s, _) = reusable_red(job, 12 * H);
        let (recent, landed) = landed_task(job);
        let f = go_r(&mut s, &[], 20 * H, &recent, &landed);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].repeats.len(), 1);
        assert_eq!(f[0].repeats[0].task, 7);
    }

    #[test]
    fn a_signature_less_red_after_its_own_keys_landed_ticket_is_a_repeat() {
        let (mut s, _) = reusable_red("a", 12 * H);
        let recent = [RecentTask {
            id: 7,
            title: "B/a red on develop".into(),
            body: String::new(),
        }];
        let landed: BTreeMap<u64, u64> = [(7, 10 * H)].into();
        let f = go_r(&mut s, &[], 20 * H, &recent, &landed);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].repeats[0].task, 7);
    }

    #[test]
    fn a_job_a_task_landed_for_after_the_red_is_not_filed() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("a", "success")])],
            0,
            &none(),
            0,
        );
        go(
            &mut s,
            &[run(2, "CI", "failure", &[("a", "failure")])],
            1000,
            &none(),
            0,
        );
        let t = RecentTask {
            id: 9,
            title: "CI/a red on develop".into(),
            body: String::new(),
        };
        let landed: BTreeMap<u64, u64> = [(9, 2 * H)].into();
        assert!(go_r(&mut s, &[], 4 * H, &[t], &landed).is_empty());
        assert_eq!(go_r(&mut s, &[], 5 * H, &[], &BTreeMap::new()).len(), 1);
    }

    #[test]
    fn a_newer_run_of_a_commit_before_the_landing_is_held() {
        let mut s = State::default();
        red_filed(&mut s, 5);
        let landed: BTreeMap<u64, u64> = [(5, 50 * H)].into();
        let mut r3 = run(3, "CI", "failure", &[("a", "failure")]);
        r3.created_ms = 10 * H;
        go_r(&mut s, &[r3], 60 * H, &[], &landed);
        assert!(go_r(&mut s, &[], 70 * H, &[], &landed).is_empty());
    }

    #[test]
    fn a_task_closed_citing_the_run_is_recorded_not_refiled() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("a", "success")])],
            0,
            &none(),
            0,
        );
        go(
            &mut s,
            &[run(2, "CI", "failure", &[("a", "failure")])],
            1000,
            &none(),
            0,
        );
        let recent = [RecentTask {
            id: 9,
            title: "something else".into(),
            body: "`CI/a` Run: https://x/runs/2".into(),
        }];
        assert!(go_r(&mut s, &[], 4 * H, &recent, &BTreeMap::new()).is_empty());
        let js = &s.workflows["CI"].jobs["a"];
        assert_eq!((js.ticket, js.covered), (Some(9), 2));
    }

    #[test]
    fn a_terminal_task_outside_the_lookback_does_not_hold_a_newer_run() {
        // The daemon passes only tasks inside the lookback, so an older one is absent.
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("a", "success")])],
            0,
            &none(),
            0,
        );
        go(
            &mut s,
            &[run(2, "CI", "failure", &[("a", "failure")])],
            1000,
            &none(),
            0,
        );
        assert_eq!(go_r(&mut s, &[], 4 * H, &[], &BTreeMap::new()).len(), 1);
    }

    #[test]
    fn the_gate_freeze_holds_while_a_refile_is_held_back() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("pr-gate", "success")])],
            0,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(2, "CI", "failure", &[("pr-gate", "failure")])],
            1000,
            &none(),
            0,
        );
        assert_eq!(f.len(), 1);
        filed(&mut s, &f[0], Some(4), 1000, "u");
        assert!(go_r(&mut s, &[], 100 * H, &[], &BTreeMap::new()).is_empty());
        assert_eq!(freezing(&s), vec![("CI/pr-gate".to_string(), Some(4))]);
        assert_eq!(held_back(&s, &rules()).len(), 1);
    }

    #[test]
    fn a_name_in_an_open_task_or_issue_stops_a_second_filing() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(
                1,
                "CI",
                "success",
                &[("pr-gate", "success"), ("a", "success")],
            )],
            0,
            &none(),
            0,
        );
        let named: BTreeMap<String, Option<u64>> = [
            ("CI/pr-gate".to_string(), Some(4)),
            ("CI/a".to_string(), None),
        ]
        .into();
        let f = go(
            &mut s,
            &[run(
                2,
                "CI",
                "failure",
                &[("pr-gate", "failure"), ("a", "failure")],
            )],
            1000,
            &named,
            0,
        );
        assert!(f.is_empty());
        // The gate still freezes, on the task that names it.
        assert_eq!(freezing(&s), vec![("CI/pr-gate".to_string(), Some(4))]);
        let f = go(
            &mut s,
            &[run(3, "CI", "failure", &[("a", "failure")])],
            2000,
            &named,
            0,
        );
        assert!(f.is_empty());
    }

    #[test]
    fn past_the_cap_a_red_is_proposed() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "CI", "success", &[("pr-gate", "success")])],
            0,
            &none(),
            2,
        );
        let f = go(
            &mut s,
            &[run(2, "CI", "failure", &[("pr-gate", "failure")])],
            1000,
            &none(),
            2,
        );
        assert_eq!(f.len(), 1);
        assert!(f[0].proposed && f[0].urgent);
    }

    #[test]
    fn an_excluded_workflow_keeps_its_baseline_and_is_never_filed() {
        let mut s = State::default();
        go(
            &mut s,
            &[run(1, "Gherkin", "success", &[("a", "success")])],
            0,
            &none(),
            0,
        );
        go(
            &mut s,
            &[run(2, "Gherkin", "failure", &[("a", "failure")])],
            1000,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run(3, "Gherkin", "failure", &[("a", "failure")])],
            2000,
            &none(),
            0,
        );
        assert!(f.is_empty());
        assert!(s.workflows["Gherkin"].jobs["a"].red);
        assert!(go(&mut s, &[], 100 * 3_600_000, &none(), 0).is_empty());
        assert!(pending(&s, &rules()).is_empty());
    }

    /// A run with a failing script per job, for the auto-approval tests.
    fn run_sigs(id: u64, jobs: &[(&str, &str)]) -> RunRec {
        let mut r = run(id, "CI", "failure", jobs);
        for j in &mut r.jobs {
            if j.conclusion.as_deref() == Some("failure") {
                j.signatures = vec!["scripts/exit/s9.sh".into()];
            }
        }
        r
    }

    fn auto_go(
        s: &mut State,
        runs: &[RunRec],
        named: &BTreeMap<String, Option<u64>>,
        open_approved: u32,
    ) -> Vec<File> {
        let mut r = rules();
        r.auto_approve = true;
        step(
            s,
            runs,
            &Ctx {
                rules: &r,
                now_ms: 5000,
                named,
                open_auto: 0,
                open_approved,
                recent: &[],
                landed: &BTreeMap::new(),
                named_sigs: &none(),
                canceled: &BTreeSet::new(),
                open: &[],
            },
        )
    }

    fn seeded() -> State {
        let mut s = State::default();
        auto_go(
            &mut s,
            &[run(
                1,
                "CI",
                "success",
                &[("a", "success"), ("b", "success")],
            )],
            &none(),
            0,
        );
        s
    }

    #[test]
    fn auto_approve_files_a_red_seen_on_two_runs_approved_and_one_run_not_at_all() {
        let mut s = seeded();
        // Seen once: nothing is filed yet (agreement), so nothing is approved either.
        assert!(auto_go(&mut s, &[run_sigs(2, &[("a", "failure")])], &none(), 0).is_empty());
        let f = auto_go(&mut s, &[run_sigs(3, &[("a", "failure")])], &none(), 0);
        assert_eq!(f.len(), 1);
        assert!(f[0].auto && !f[0].proposed);
    }

    #[test]
    fn auto_approve_off_leaves_filing_as_it_was() {
        let mut s = seeded();
        go(
            &mut s,
            &[run_sigs(2, &[("a", "failure")])],
            5000,
            &none(),
            0,
        );
        let f = go(
            &mut s,
            &[run_sigs(3, &[("a", "failure")])],
            5000,
            &none(),
            0,
        );
        assert!(!f[0].auto && !f[0].proposed);
    }

    #[test]
    fn a_long_red_seen_on_one_run_is_proposed() {
        let mut s = seeded();
        auto_go(&mut s, &[run_sigs(2, &[("a", "failure")])], &none(), 0);
        let mut r = rules();
        r.auto_approve = true;
        r.agreement = 1;
        r.red_ticket_after_ms = 1;
        let f = step(
            &mut s,
            &[],
            &Ctx {
                rules: &r,
                now_ms: 9_000_000,
                named: &none(),
                open_auto: 0,
                open_approved: 0,
                recent: &[],
                landed: &BTreeMap::new(),
                named_sigs: &none(),
                canceled: &BTreeSet::new(),
                open: &[],
            },
        );
        // One red run only: not confirmed.
        assert_eq!(f.len(), 1);
        assert!(f[0].proposed && !f[0].auto);
    }

    #[test]
    fn a_red_an_open_task_covers_files_nothing() {
        let mut s = seeded();
        let named: BTreeMap<String, Option<u64>> = [("CI/a".to_string(), Some(7))].into();
        auto_go(&mut s, &[run_sigs(2, &[("a", "failure")])], &named, 0);
        assert!(auto_go(&mut s, &[run_sigs(3, &[("a", "failure")])], &named, 0).is_empty());
    }

    #[test]
    fn shards_of_one_job_fold_into_one_ticket() {
        let mut s = State::default();
        let shards = ["x (ubuntu, 1)", "x (ubuntu, 2)", "x (ubuntu, 4)"];
        let green: Vec<(&str, &str)> = shards.iter().map(|n| (*n, "success")).collect();
        let red: Vec<(&str, &str)> = shards.iter().map(|n| (*n, "failure")).collect();
        auto_go(&mut s, &[run(1, "CI", "success", &green)], &none(), 0);
        auto_go(&mut s, &[run_sigs(2, &red)], &none(), 0);
        let f = auto_go(&mut s, &[run_sigs(3, &red)], &none(), 0);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].also.len(), 2);
        assert!(f[0].auto);
    }

    const D1: &str = "desktop (windows-2022) · shard 1: a, b";
    const D3: &str = "desktop (windows-2022) · shard 3: c";

    #[test]
    fn dot_shard_jobs_share_a_group_key() {
        assert_eq!(group_key("CI", D1), "CI/desktop (windows-2022) · shard *");
        assert_eq!(group_key("CI", D1), group_key("CI", D3));
        assert_ne!(
            group_key("CI", D1),
            group_key("CI", "desktop (macos-14) · shard 1: a, b")
        );
        assert_eq!(group_key("CI", "x (ubuntu, 5)"), "CI/x (ubuntu, *)");
        assert_eq!(group_key("CI", "plain"), "CI/plain");
    }

    #[test]
    fn two_red_dot_shards_give_one_filing() {
        let mut s = State::default();
        let green = [(D1, "success"), (D3, "success")];
        let red = [(D1, "failure"), (D3, "failure")];
        auto_go(&mut s, &[run(1, "CI", "success", &green)], &none(), 0);
        auto_go(&mut s, &[run(2, "CI", "failure", &red)], &none(), 0);
        let f = auto_go(&mut s, &[run(3, "CI", "failure", &red)], &none(), 0);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].also, vec![D3.to_string()]);
    }

    #[test]
    fn dot_shards_of_different_systems_stay_separate() {
        let mut s = State::default();
        let m1 = "desktop (macos-14) · shard 1: a, b";
        let green = [(D1, "success"), (m1, "success")];
        let red = [(D1, "failure"), (m1, "failure")];
        auto_go(&mut s, &[run(1, "CI", "success", &green)], &none(), 0);
        auto_go(&mut s, &[run(2, "CI", "failure", &red)], &none(), 0);
        let f = auto_go(&mut s, &[run(3, "CI", "failure", &red)], &none(), 0);
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn a_title_with_an_old_per_shard_key_covers_the_job() {
        let old = "CI/desktop (windows-2022) · shard 1 red";
        assert!(names_job(old, "CI", D3));
        assert!(names_job(old, "CI", D1));
        let group = "CI/desktop (windows-2022) · shard * red";
        assert!(names_job(group, "CI", D3));
        assert!(!names_job("CI/desktop (macos-14) · shard 1", "CI", D1));
        assert!(names_job("CI/x (ubuntu, 2) red", "CI", "x (ubuntu, 5)"));
    }

    #[test]
    fn one_failure_on_two_systems_is_one_ticket_naming_both() {
        let mut s = State::default();
        let green = [("t (ubuntu)", "success"), ("t (macos)", "success")];
        let red = [("t (ubuntu)", "failure"), ("t (macos)", "failure")];
        auto_go(&mut s, &[run(1, "CI", "success", &green)], &none(), 0);
        auto_go(&mut s, &[run_sigs(2, &red)], &none(), 0);
        let f = auto_go(&mut s, &[run_sigs(3, &red)], &none(), 0);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].also, vec!["t (macos)".to_string()]);
    }

    #[test]
    fn the_cap_on_auto_approved_tickets_holds() {
        let mut s = seeded();
        let two = [("a", "failure"), ("b", "failure")];
        // Different failures, so they are two tickets.
        let mut r2 = run_sigs(2, &two);
        let mut r3 = run_sigs(3, &two);
        for r in [&mut r2, &mut r3] {
            r.jobs[1].signatures = vec!["scripts/exit/s10.sh".into()];
        }
        auto_go(&mut s, &[r2], &none(), 4);
        let f = auto_go(&mut s, &[r3], &none(), 4);
        assert_eq!(f.len(), 2);
        assert_eq!(f.iter().filter(|x| x.auto).count(), 1);
        assert_eq!(f.iter().filter(|x| x.proposed).count(), 1);
    }

    // ---- one ticket per cause (task 1527) -----------------------------------------------

    const SWIFT_ERR: &str = "error: StarCore/Sources/StarCore/HorizonSubmissionUploader.swift: 'UUID' is ambiguous for type lookup in this context";

    fn swift_log(prefix: &str, line: u32) -> String {
        format!(
            "2026-11-30T07:01:02.1234567Z {prefix}StarCore/Sources/StarCore/HorizonSubmissionUploader.swift:{line}:17: error: 'UUID' is ambiguous for type lookup in this context\n\
             2026-11-30T07:01:02.1234567Z warning: unrelated\n"
        )
    }

    #[test]
    fn one_swift_error_has_one_signature_whatever_the_checkout() {
        let a = signatures(&swift_log("/Users/runner/work/star/star/", 12));
        let b = signatures(&swift_log("/home/runner/work/star/star/", 14));
        let c = signatures(&swift_log("D:\\a\\star\\star\\", 99));
        assert_eq!(a, vec![SWIFT_ERR.to_string()]);
        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn other_toolchains_are_read() {
        let rustc = "error[E0425]: cannot find value `x` in this scope\n  --> crates/a/src/lib.rs:10:5\n   |\n";
        assert_eq!(
            signatures(rustc),
            vec![
                "error: crates/a/src/lib.rs: [E0425] cannot find value `x` in this scope"
                    .to_string()
            ]
        );
        let kotlin =
            "e: file:///home/runner/work/app/app/src/Main.kt:12:5 Unresolved reference: foo\n";
        assert_eq!(
            signatures(kotlin),
            vec!["error: src/Main.kt: Unresolved reference: foo".to_string()]
        );
        let kotlin2 =
            "e: /home/runner/work/app/app/src/Main.kt: (12, 5): Unresolved reference: foo\n";
        assert_eq!(signatures(kotlin2), signatures(kotlin));
        let msvc = "D:\\a\\p\\p\\src\\x.cpp(12,3): error C2065: 'y': undeclared identifier [D:\\a\\p\\p\\x.vcxproj]\n";
        assert_eq!(
            signatures(msvc),
            vec!["error: src/x.cpp: C2065 'y': undeclared identifier".to_string()]
        );
        // Not a compile error: cargo's own summary lines.
        assert!(
            signatures("error: could not compile `a` (lib) due to 1 previous error\n").is_empty()
        );
    }

    #[test]
    fn signatures_skip_a_failing_tests_captured_output() {
        // s2308: a test that echoes fixture text `test a::b ... FAILED` must not name `a::b`.
        let log = "2026-12-03T10:00:00.0000000Z test real::one ... FAILED\n\
                   test real::two ... ok\n\n\
                   failures:\n\n\
                   ---- real::one stdout ----\n\
                   test a::b ... FAILED\n\
                   error: test failed, to rerun pass '-p fixture --lib'\n\
                   thread 'real::one' panicked at x.rs:1:1:\nboom\n\n\
                   ---- real::three stdout ----\n\
                   test a::c ... FAILED\n\n\
                   failures:\n    real::one\n\n\
                   test result: FAILED. 1 passed; 1 failed\n\
                   test real::four ... FAILED\n\
                   error: test failed, to rerun pass '-p mason-core --lib'\n";
        assert_eq!(
            signatures(log),
            vec![
                "-p mason-core --lib".to_string(),
                "real::four".to_string(),
                "real::one".to_string(),
            ]
        );
        // A doc test line has a space in its name and is not taken as `a::b`.
        assert!(signatures("test src/lib.rs - a::b (line 3) ... FAILED\n").is_empty());
    }

    #[test]
    fn failed_tests_of_gradle_and_xctest_are_read() {
        let mac = "GeneratedFeatureTests > uiVideoImportCancelFeature() FAILED\n    java.lang.AssertionError\n> Task :desktop:test FAILED\n";
        let ubuntu =
            "2026-11-30T07:01:02.1Z GeneratedFeatureTests > uiVideoImportCancelFeature() FAILED\n";
        let want = vec!["GeneratedFeatureTests > uiVideoImportCancelFeature()".to_string()];
        assert_eq!(signatures(mac), want);
        assert_eq!(signatures(ubuntu), want);
        assert_eq!(
            signatures("Test Case '-[StarTests.UploaderTests testRetry]' failed (0.4 seconds).\n"),
            vec!["StarTests.UploaderTests.testRetry".to_string()]
        );
    }

    fn cause_rules() -> Rules {
        Rules {
            exclude: vec![],
            agreement: 1,
            max_open_auto: 20,
            ..rules()
        }
    }

    fn red_with(id: u64, wf: &str, jobs: &[(&str, &[&str])]) -> RunRec {
        let named: Vec<(&str, &str)> = jobs.iter().map(|(n, _)| (*n, "failure")).collect();
        let mut r = run(id, wf, "failure", &named);
        for (j, (_, sigs)) in r.jobs.iter_mut().zip(jobs) {
            j.signatures = sigs.iter().map(|s| s.to_string()).collect();
        }
        r
    }

    fn green(id: u64, wf: &str, jobs: &[&str]) -> RunRec {
        let named: Vec<(&str, &str)> = jobs.iter().map(|n| (*n, "success")).collect();
        run(id, wf, "success", &named)
    }

    fn cause_go(
        s: &mut State,
        runs: &[RunRec],
        now: u64,
        sigs: &BTreeMap<String, Option<u64>>,
        landed: &BTreeMap<u64, u64>,
    ) -> Vec<File> {
        let r = cause_rules();
        step(
            s,
            runs,
            &Ctx {
                rules: &r,
                now_ms: now,
                named: &none(),
                open_auto: 0,
                open_approved: 0,
                recent: &[],
                landed,
                named_sigs: sigs,
                canceled: &BTreeSet::new(),
                open: &[],
            },
        )
    }

    fn base() -> State {
        let mut s = State::default();
        let r1 = green(1, "CLI Build", &["build", "build-linux"]);
        let r2 = green(2, "Gherkin", &["desktop"]);
        cause_go(&mut s, &[r1, r2], 5000, &none(), &BTreeMap::new());
        s
    }

    #[test]
    fn jobs_of_two_workflows_with_one_error_file_one_task_naming_all() {
        let mut s = base();
        let runs = [
            red_with(
                3,
                "CLI Build",
                &[("build", &[SWIFT_ERR]), ("build-linux", &[SWIFT_ERR])],
            ),
            red_with(4, "Gherkin", &[("desktop", &[SWIFT_ERR])]),
        ];
        let f = cause_go(&mut s, &runs, 6000, &none(), &BTreeMap::new());
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].also.len() + f[0].others.len(), 2);
        assert_eq!(f[0].others[0].workflow, "Gherkin");
        filed(&mut s, &f[0], Some(7), 6000, "u");
        let j = &s.workflows["Gherkin"].jobs["desktop"];
        assert_eq!(j.ticket, Some(7));
        assert!(held(j));
        assert_eq!(held_back(&s, &cause_rules()).len(), 3);
    }

    #[test]
    fn a_job_in_a_later_pass_attaches_to_the_open_task() {
        let mut s = base();
        let f = cause_go(
            &mut s,
            &[red_with(3, "CLI Build", &[("build", &[SWIFT_ERR])])],
            6000,
            &none(),
            &BTreeMap::new(),
        );
        filed(&mut s, &f[0], Some(7), 6000, "u");
        let sigs: BTreeMap<String, Option<u64>> = [(SWIFT_ERR.to_string(), Some(7))].into();
        let f = cause_go(
            &mut s,
            &[red_with(4, "Gherkin", &[("desktop", &[SWIFT_ERR])])],
            7000,
            &sigs,
            &BTreeMap::new(),
        );
        assert!(f.is_empty());
        assert_eq!(s.workflows["Gherkin"].jobs["desktop"].ticket, Some(7));
        assert_eq!(s.attached.len(), 1);
        assert_eq!(s.attached[0].ticket, 7);
        assert!(!s.attached[0].urgent);
        assert!(held(&s.workflows["Gherkin"].jobs["desktop"]));
    }

    #[test]
    fn a_job_with_a_second_error_files_for_the_second() {
        let mut s = base();
        let other = "error: StarCore/Sources/StarCore/Other.swift: cannot find 'x' in scope";
        let sigs: BTreeMap<String, Option<u64>> = [(SWIFT_ERR.to_string(), Some(7))].into();
        let f = cause_go(
            &mut s,
            &[red_with(3, "CLI Build", &[("build", &[SWIFT_ERR, other])])],
            6000,
            &sigs,
            &BTreeMap::new(),
        );
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].signatures, vec![other.to_string()]);
        assert_eq!(f[0].see, vec!["#7".to_string()]);
        assert!(s.attached.is_empty());
    }

    #[test]
    fn different_messages_in_one_file_stay_apart() {
        let mut s = base();
        let a = "error: A.swift: 'UUID' is ambiguous";
        let b = "error: A.swift: cannot find 'x' in scope";
        let runs = [
            red_with(3, "CLI Build", &[("build", &[a])]),
            red_with(4, "Gherkin", &[("desktop", &[b])]),
        ];
        let f = cause_go(&mut s, &runs, 6000, &none(), &BTreeMap::new());
        assert_eq!(f.len(), 2);
        assert!(f.iter().all(|x| x.others.is_empty() && x.also.is_empty()));
    }

    fn named_go(
        s: &mut State,
        runs: &[RunRec],
        now: u64,
        named: &BTreeMap<String, Option<u64>>,
        canceled: &[u64],
    ) -> Vec<File> {
        let r = cause_rules();
        let canceled: BTreeSet<u64> = canceled.iter().copied().collect();
        step(
            s,
            runs,
            &Ctx {
                rules: &r,
                now_ms: now,
                named,
                open_auto: 0,
                open_approved: 0,
                recent: &[],
                landed: &BTreeMap::new(),
                named_sigs: &none(),
                canceled: &canceled,
                open: &[],
            },
        )
    }

    const ERR_A: &str = "error: a.rs: cannot find value `x` in this scope";
    const ERR_B: &str = "error: b.rs: mismatched types";

    /// `CLI Build/build` red with `ERR_A`, ticket 7 filed for it and open.
    fn ticketed_for_a() -> (State, BTreeMap<String, Option<u64>>) {
        let mut s = base();
        let f = cause_go(
            &mut s,
            &[red_with(3, "CLI Build", &[("build", &[ERR_A])])],
            6000,
            &none(),
            &BTreeMap::new(),
        );
        assert_eq!(f.len(), 1);
        filed(&mut s, &f[0], Some(7), 6000, "u");
        let named = [("CLI Build/build".to_string(), Some(7))].into();
        (s, named)
    }

    #[test]
    fn a_new_error_on_a_job_an_open_ticket_names_is_filed_for_the_new_error() {
        let (mut s, named) = ticketed_for_a();
        let f = named_go(
            &mut s,
            &[red_with(4, "CLI Build", &[("build", &[ERR_B])])],
            7000,
            &named,
            &[],
        );
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].signatures, vec![ERR_B.to_string()]);
        assert_eq!(f[0].see, vec!["#7".to_string()]);
    }

    #[test]
    fn the_same_error_on_a_job_an_open_ticket_names_files_nothing() {
        let (mut s, named) = ticketed_for_a();
        let f = named_go(
            &mut s,
            &[red_with(4, "CLI Build", &[("build", &[ERR_A])])],
            7000,
            &named,
            &[],
        );
        assert!(f.is_empty(), "{f:?}");
        assert_eq!(s.workflows["CLI Build"].jobs["build"].ticket, Some(7));
    }

    #[test]
    fn a_canceled_ticket_of_a_job_that_holds_nothing_is_released_when_its_error_changed() {
        let (mut s, _) = ticketed_for_a();
        let f = named_go(
            &mut s,
            &[red_with(4, "CLI Build", &[("build", &[ERR_B])])],
            7000,
            &none(),
            &[7],
        );
        assert_eq!(s.released, vec![("CLI Build/build".to_string(), 7, None)]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].signatures, vec![ERR_B.to_string()]);
        // The same error stays as the owner closed it.
        let (mut s, _) = ticketed_for_a();
        let f = named_go(
            &mut s,
            &[red_with(4, "CLI Build", &[("build", &[ERR_A])])],
            7000,
            &none(),
            &[7],
        );
        assert!(f.is_empty() && s.released.is_empty(), "{f:?}");
    }

    #[test]
    fn a_job_with_no_recorded_ticket_signatures_keeps_todays_dedupe() {
        let (mut s, named) = ticketed_for_a();
        s.workflows
            .get_mut("CLI Build")
            .unwrap()
            .jobs
            .get_mut("build")
            .unwrap()
            .ticket_sigs = None;
        let f = named_go(
            &mut s,
            &[red_with(4, "CLI Build", &[("build", &[ERR_B])])],
            7000,
            &named,
            &[],
        );
        assert!(f.is_empty(), "{f:?}");
        let f = named_go(&mut s, &[], 7000 + 4 * 3_600_000, &named, &[7]);
        assert!(f.is_empty() && s.released.is_empty(), "{f:?}");
    }

    #[test]
    fn a_gate_job_attaching_is_urgent_and_freezes() {
        let mut s = State::default();
        let r1 = green(1, "CLI Build", &["build"]);
        let r2 = green(2, "CI", &["pr-gate"]);
        cause_go(&mut s, &[r1, r2], 5000, &none(), &BTreeMap::new());
        let sigs: BTreeMap<String, Option<u64>> = [(SWIFT_ERR.to_string(), Some(7))].into();
        let f = cause_go(
            &mut s,
            &[red_with(3, "CI", &[("pr-gate", &[SWIFT_ERR])])],
            6000,
            &sigs,
            &BTreeMap::new(),
        );
        assert!(f.is_empty());
        assert!(s.attached[0].urgent);
        assert_eq!(freezing(&s), vec![("CI/pr-gate".to_string(), Some(7))]);
        // A compile error names no test: landing cannot judge a candidate against it.
    }

    #[test]
    fn a_job_still_red_after_the_ticket_landed_is_filed_again() {
        let mut s = base();
        let sigs: BTreeMap<String, Option<u64>> = [(SWIFT_ERR.to_string(), Some(7))].into();
        cause_go(
            &mut s,
            &[red_with(3, "CLI Build", &[("build", &[SWIFT_ERR])])],
            6000,
            &sigs,
            &BTreeMap::new(),
        );
        // Ticket 7 landed at 3500 ms; run 4 is of a later commit and still red.
        let landed: BTreeMap<u64, u64> = [(7, 3500)].into();
        let f = cause_go(
            &mut s,
            &[red_with(4, "CLI Build", &[("build", &[SWIFT_ERR])])],
            6000 + 4 * 3_600_000,
            &none(),
            &landed,
        );
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].why, Why::LongRed);
    }

    // ---- a canceled fix ticket frees its job -------------------------------------------

    fn go_dead(
        s: &mut State,
        runs: &[RunRec],
        now: u64,
        canceled: &[u64],
        open: &[RecentTask],
        recent: &[RecentTask],
    ) -> Vec<File> {
        let r = rules();
        let canceled: BTreeSet<u64> = canceled.iter().copied().collect();
        step(
            s,
            runs,
            &Ctx {
                rules: &r,
                now_ms: now,
                named: &none(),
                open_auto: 0,
                open_approved: 0,
                recent,
                landed: &BTreeMap::new(),
                named_sigs: &none(),
                canceled: &canceled,
                open,
            },
        )
    }

    fn freeze_a(s: &mut State) {
        s.workflows
            .get_mut("CI")
            .unwrap()
            .jobs
            .get_mut("a")
            .unwrap()
            .freeze = true;
    }

    #[test]
    fn a_canceled_ticket_of_a_job_that_holds_nothing_is_left_as_the_owner_closed_it() {
        let mut s = State::default();
        red_filed(&mut s, 5);
        let r3 = run(3, "CI", "failure", &[("a", "failure")]);
        let f = go_dead(&mut s, &[r3], 5 * H, &[5], &[], &[]);
        assert!(f.is_empty() && s.released.is_empty());
        assert_eq!(s.workflows["CI"].jobs["a"].ticket, Some(5));
    }

    #[test]
    fn a_canceled_ticket_is_cleared_and_the_job_is_filed_again() {
        let mut s = State::default();
        red_filed(&mut s, 5);
        freeze_a(&mut s);
        assert!(held(&s.workflows["CI"].jobs["a"]) || s.workflows["CI"].jobs["a"].covered == 2);
        // The same commit is red again: no newer evidence, but the ticket is dead.
        let r3 = run(3, "CI", "failure", &[("a", "failure")]);
        let recent = [RecentTask {
            id: 5,
            title: "CI/a red on develop".into(),
            body: "Run: https://x/runs/2".into(),
        }];
        let f = go_dead(&mut s, &[r3], 5 * H, &[5], &[], &recent);
        assert_eq!(
            f.len(),
            1,
            "a new fix is filed, not held back by the dead one"
        );
        assert_eq!(s.released, vec![("CI/a".to_string(), 5, None)]);
        let js = &s.workflows["CI"].jobs["a"];
        assert_eq!((js.ticket, js.landed_ms), (None, None));
    }

    #[test]
    fn a_canceled_ticket_gives_way_to_an_open_task_that_names_the_job() {
        let mut s = State::default();
        red_filed(&mut s, 5);
        freeze_a(&mut s);
        let r3 = run(3, "CI", "failure", &[("a", "failure")]);
        let open = [RecentTask {
            id: 9,
            title: "something".into(),
            body: "red from a 429: CI/a fails".into(),
        }];
        let f = go_dead(&mut s, &[r3], 5 * H, &[5], &open, &[]);
        assert!(f.is_empty(), "no duplicate is filed: {f:?}");
        let js = &s.workflows["CI"].jobs["a"];
        assert_eq!((js.ticket, js.covered), (Some(9), 3));
        assert_eq!(s.released, vec![("CI/a".to_string(), 5, Some(9))]);
        assert_eq!(freezing(&s), vec![("CI/a".to_string(), Some(9))]);
    }

    #[test]
    fn a_live_ticket_and_a_green_job_are_left_alone() {
        let mut s = State::default();
        red_filed(&mut s, 5);
        freeze_a(&mut s);
        go_dead(&mut s, &[], 5 * H, &[6], &[], &[]);
        assert_eq!(s.workflows["CI"].jobs["a"].ticket, Some(5));
        assert!(s.released.is_empty());
        // Green clears the job as before, canceled ticket or not.
        go_dead(
            &mut s,
            &[run(4, "CI", "success", &[("a", "success")])],
            6 * H,
            &[5],
            &[],
            &[],
        );
        assert!(!s.workflows["CI"].jobs["a"].red);
    }
}
