// SPDX-License-Identifier: GPL-3.0-or-later
//! MASON starts its own updates (#1082). What `update.rs` does once told to go, this module
//! decides: whether a newer build matters to the running daemon, how urgent it is from what it
//! brings, and when a takeover costs least. The rules here are pure (a fake clock and a fake
//! channel drive the tests); the thin glue that reads the mirror, the store and the scheduler
//! is at the end.
//!
//! - **urgent**: a landed urgent task or a fix of a base red or a landing freeze whose own
//!   merge changes code the daemon runs (#3880), an unreadable base config, or a task the
//!   owner marked with `mason task update-priority`. A commit
//!   message never makes an update urgent (agent commits land in the range, #2417).
//!   Goes as soon as running landing batches finish.
//! - **normal**: code the daemon runs changed. Waits for a cheap moment, at most
//!   `normal_max_wait_s`.
//! - **off-peak**: only low-impact parts changed (the CLI, tests, docs, examples). Waits for
//!   the off-peak window or a quiet machine; a later normal or urgent update carries it.
//! - **none**: nothing the daemon or the CLI runs changed. No takeover.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::daemon::{now_ms, Daemon};
use crate::update::{self, Runtimes, UpdateCfg};
use mason_landing::git;

/// How much a pending update matters. The order is the order of urgency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    #[default]
    None,
    OffPeak,
    Normal,
    Urgent,
}

impl Priority {
    pub fn name(self) -> &'static str {
        match self {
            Priority::None => "none",
            Priority::OffPeak => "off-peak",
            Priority::Normal => "normal",
            Priority::Urgent => "urgent",
        }
    }
}

pub const DEFAULT_NORMAL_MAX_WAIT_S: u64 = 4 * 3600;
/// A takeover that would interrupt this many things or fewer counts as cheap.
pub const DEFAULT_COST_MAX: u32 = 0;
/// Seconds after a takeover during which the new daemon is still recovering its test steps,
/// checks and batches, so a zero cost means "not resumed yet", not "nothing to interrupt".
pub const DEFAULT_SETTLE_S: u64 = 900;
pub const DEFAULT_OFFPEAK: &str = "01:00-06:00";

/// Paths that decide a change's weight; entries are `dir/` prefixes (where a `*` segment
/// stands for any one directory), `*suffix` endings or exact paths.
pub fn default_none() -> Vec<String> {
    [
        "docs/",
        "clients/",
        // Exit scripts run from the task's worktree, never from the runtime.
        "scripts/exit/",
        ".github/",
        "*.md",
        "LICENSE",
        ".gitignore",
    ]
    .map(String::from)
    .to_vec()
}

pub fn default_low() -> Vec<String> {
    [
        "crates/cli/",
        // A crate's integration tests are not built into the daemon.
        "crates/*/tests/",
        "tests/",
        "examples/",
        "scripts/",
        ".mason/",
    ]
    .map(String::from)
    .to_vec()
}

/// `[auto]` of `update.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoCfg {
    /// Off unless `[auto] enabled = true`: the owner's rule is that an update needs their OK,
    /// so masond starts none of its own until the owner turns this on.
    pub enabled: bool,
    pub normal_max_wait_s: u64,
    /// After a takeover, how long a zero cost does not count as "nothing to interrupt".
    pub settle_s: u64,
    /// The least gap after a takeover before an urgent update goes (`urgent_min_gap_s`); `None`
    /// uses `min_gap_s`, 0 goes at once.
    pub urgent_min_gap_s: Option<u64>,
    /// The off-peak window as minutes of the local day, `(from, to)`; `None` has no window.
    pub offpeak: Option<(u32, u32)>,
    /// A normal update goes when a takeover would interrupt at most this many things.
    pub cost_max: u32,
    /// The owner's rules; they win over the repository's file and the defaults.
    pub none: Option<Vec<String>>,
    pub low: Option<Vec<String>>,
}

impl Default for AutoCfg {
    fn default() -> Self {
        AutoCfg {
            enabled: false,
            normal_max_wait_s: DEFAULT_NORMAL_MAX_WAIT_S,
            settle_s: DEFAULT_SETTLE_S,
            urgent_min_gap_s: None,
            offpeak: parse_window(DEFAULT_OFFPEAK),
            cost_max: DEFAULT_COST_MAX,
            none: None,
            low: None,
        }
    }
}

fn str_list(v: Option<&toml_edit::Item>) -> Option<Vec<String>> {
    v.and_then(|v| v.as_array()).map(|a| {
        a.iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect()
    })
}

impl AutoCfg {
    pub fn from_doc(doc: &toml_edit::DocumentMut) -> AutoCfg {
        let mut c = AutoCfg::default();
        let Some(t) = doc.get("auto").and_then(|t| t.as_table_like()) else {
            return c;
        };
        let int = |k: &str| {
            t.get(k)
                .and_then(|v| v.as_integer())
                .map(|n| n.max(0) as u64)
        };
        if let Some(b) = t.get("enabled").and_then(|v| v.as_bool()) {
            c.enabled = b;
        }
        if let Some(n) = int("normal_max_wait_s") {
            c.normal_max_wait_s = n;
        }
        if let Some(n) = int("settle_s") {
            c.settle_s = n;
        }
        if let Some(n) = int("urgent_min_gap_s") {
            c.urgent_min_gap_s = Some(n);
        }
        if let Some(n) = int("cost_max") {
            c.cost_max = n.min(1000) as u32;
        }
        if let Some(s) = t.get("offpeak").and_then(|v| v.as_str()) {
            c.offpeak = parse_window(s);
        }
        c.none = str_list(t.get("none"));
        c.low = str_list(t.get("low"));
        c
    }
}

/// `01:00-06:00` as minutes of the day; a window that crosses midnight is `22:00-04:00`.
pub fn parse_window(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.split_once('-')?;
    let m = |t: &str| {
        let (h, m) = t.trim().split_once(':')?;
        let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let (from, to) = (m(a)?, m(b)?);
    (from != to).then_some((from, to))
}

pub fn in_window(w: (u32, u32), minute: u32) -> bool {
    if w.0 < w.1 {
        minute >= w.0 && minute < w.1
    } else {
        minute >= w.0 || minute < w.1
    }
}

/// Minutes from `minute` until the window next opens (0 inside it).
pub fn minutes_to_window(w: (u32, u32), minute: u32) -> u32 {
    if in_window(w, minute) {
        0
    } else {
        (w.0 + 1440 - minute) % 1440
    }
}

/// The path rules in force: the owner's, else the repository's, else the defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    pub none: Vec<String>,
    pub low: Vec<String>,
}

impl Rules {
    /// `repo_file` is the text of `.mason/update-priority.toml` at the target, if there is one.
    pub fn resolve(cfg: &AutoCfg, repo_file: Option<&str>) -> Rules {
        let repo: Option<toml_edit::DocumentMut> = repo_file.and_then(|t| t.parse().ok());
        let repo_list = |k: &str| repo.as_ref().and_then(|d| str_list(d.get(k)));
        Rules {
            none: cfg
                .none
                .clone()
                .or_else(|| repo_list("none"))
                .unwrap_or_else(default_none),
            low: cfg
                .low
                .clone()
                .or_else(|| repo_list("low"))
                .unwrap_or_else(default_low),
        }
    }
}

fn matches(pat: &str, path: &str) -> bool {
    if let Some(suffix) = pat.strip_prefix('*') {
        // `*.md` is a file of the top level; deeper ones need a `dir/` rule of their own.
        !path.contains('/') && path.ends_with(suffix)
    } else if let Some(dirs) = pat.strip_suffix('/') {
        let mut parts = path.split('/');
        dirs.split('/')
            .all(|d| parts.next().is_some_and(|s| d == "*" || d == s))
            && parts.next().is_some()
    } else {
        path == pat
    }
}

/// What a set of changed files weighs: the heaviest file decides.
pub fn classify_paths(files: &[String], rules: &Rules) -> Priority {
    let mut worst = Priority::None;
    for f in files {
        let p = if rules.none.iter().any(|r| matches(r, f)) {
            Priority::None
        } else if rules.low.iter().any(|r| matches(r, f)) {
            Priority::OffPeak
        } else {
            Priority::Normal
        };
        worst = worst.max(p);
    }
    worst
}

/// What makes a landed range urgent.
#[derive(Clone, Debug, Default)]
pub struct Urgency {
    /// The task numbers named by the range's merge commits.
    pub landed: Vec<u64>,
    /// Tasks of urgent priority.
    pub urgent_tasks: BTreeSet<u64>,
    /// Fix tasks of a base red or a landing freeze.
    pub fix_tasks: BTreeSet<u64>,
    /// Tasks the owner marked with `mason task update-priority`.
    pub marked: BTreeSet<u64>,
    /// For each task with a merge in the range: a file its merge changes that the daemon is
    /// built from or reads, or `None` when it changes none. A task not listed has no merge to
    /// judge by, and counts as changing the daemon.
    pub runtime: BTreeMap<u64, Option<String>>,
    /// The running build cannot read the base's landing configuration (#1735): why.
    pub config_refused: Option<String>,
}

/// What [`Urgency::runtime`] holds, from the range's task merges and the files of each.
pub fn runtime_files(
    merges: &[(u64, Vec<String>)],
    rules: &Rules,
) -> BTreeMap<u64, Option<String>> {
    let mut out: BTreeMap<u64, Option<String>> = BTreeMap::new();
    for (t, files) in merges {
        let e = out.entry(*t).or_default();
        if e.is_none() {
            *e = deciding_file(files, Priority::Normal, rules).cloned();
        }
    }
    out
}

/// The first of `files` that alone weighs `p`.
fn deciding_file<'a>(files: &'a [String], p: Priority, rules: &Rules) -> Option<&'a String> {
    files
        .iter()
        .find(|f| classify_paths(std::slice::from_ref(*f), rules) == p)
}

/// Why the range is urgent, if it is.
pub fn urgent_reason(u: &Urgency) -> Option<String> {
    if let Some(e) = &u.config_refused {
        return Some(config_reason(e));
    }
    let pick = |set: &BTreeSet<u64>| u.landed.iter().find(|t| set.contains(t)).copied();
    if let Some(t) = pick(&u.marked) {
        return Some(format!("the owner marked #{t} urgent for updates"));
    }
    // A fix or an urgent task that changes nothing the daemon runs can wait (#3880).
    let pick_running = |set: &BTreeSet<u64>| {
        u.landed
            .iter()
            .filter(|t| set.contains(t))
            .find_map(|t| match u.runtime.get(t) {
                Some(None) => None,
                Some(Some(f)) => Some((*t, format!(" and changes {f}"))),
                None => Some((*t, String::new())),
            })
    };
    if let Some((t, file)) = pick_running(&u.fix_tasks) {
        return Some(format!("#{t} fixes a red base or a landing freeze{file}"));
    }
    pick_running(&u.urgent_tasks).map(|(t, file)| format!("urgent task #{t} landed{file}"))
}

/// The reason an update is urgent when the running build refuses the base's landing file.
pub fn config_reason(err: &str) -> String {
    format!("the running build cannot read the base's landing configuration ({err}); landing is held until it updates")
}

/// What a landing hold for an unreadable configuration needs to know.
#[derive(Clone, Debug, Default)]
pub struct HoldFacts {
    /// The project is MASON's own (`[self]`).
    pub is_self: bool,
    /// The running build's commit.
    pub running: Option<String>,
    /// A newer build whose range changes something the daemon or CLI runs.
    pub newer: Option<String>,
}

/// Pure: the alert text when landing should be held instead of failed, else `None` (fail as
/// today: not MASON's own project). MASON's own project is always held (#2852): without a
/// newer build, or without a known running commit, the hold waits for one.
pub fn config_hold(err: &str, f: &HoldFacts) -> Option<String> {
    if !f.is_self {
        return None;
    }
    let running = f
        .running
        .as_deref()
        .map_or(String::new(), |r| format!(" ({})", &r[..r.len().min(8)]));
    let next = match f.newer.as_deref() {
        Some(n) => format!("waiting for the urgent update to {}", &n[..n.len().min(8)]),
        None => "no newer build is known yet, waiting for an update".to_string(),
    };
    Some(format!(
        "the running build{running} cannot read the base's landing configuration ({err}); landing is held until a build that reads it is running; {next}"
    ))
}

/// The newer build the channel has, if its range changes something the daemon runs.
pub fn newer_daemon_build(d: &Daemon) -> Option<(String, String)> {
    let running = d.cfg.runtime_sha.clone()?;
    let c = d
        .update_check
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if c.behind == 0 || c.channel == "release" || c.latest.is_empty() {
        return None;
    }
    let cfg = UpdateCfg::load(&d.cfg.config_dir).ok()?;
    let mirror = Runtimes::new(&d.cfg.data_dir).mirror();
    let files: Vec<String> = git::run(&mirror, &["diff", "--name-only", &running, &c.latest])
        .ok()?
        .lines()
        .map(String::from)
        .collect();
    let repo_file = git::run(
        &mirror,
        &["show", &format!("{}:.mason/update-priority.toml", c.latest)],
    )
    .ok();
    let rules = Rules::resolve(&cfg.auto, repo_file.as_deref());
    (classify_paths(&files, &rules) != Priority::None).then_some((running, c.latest))
}

/// Landing found the base's configuration refused: the hold's alert text if the update can
/// fix it, and a fresh look at the range so the update is planned as urgent.
pub fn landing_hold(
    d: &Arc<Daemon>,
    pid: mason_core::ProjectId,
    err: &str,
    first: bool,
) -> Option<String> {
    let is_self = crate::proposals::self_project(d).is_some_and(|(p, _)| p == pid);
    if !is_self {
        return None;
    }
    let found = newer_daemon_build(d);
    let running = match &found {
        Some((r, _)) => Some(r.clone()),
        None => d.cfg.runtime_sha.clone(),
    };
    let newer = found.map(|(_, n)| n);
    let text = config_hold(
        err,
        &HoldFacts {
            is_self,
            running,
            newer: newer.clone(),
        },
    )?;
    match (first, newer) {
        (true, Some(newer)) => {
            if let Ok(cfg) = UpdateCfg::load(&d.cfg.config_dir) {
                found_newer(d, &cfg, &newer);
            }
        }
        (true, None) => {
            // The update check has not seen the build that reads the file yet: look again at
            // once instead of waiting for the next poll (#2852).
            let d2 = d.clone();
            std::thread::spawn(move || {
                crate::update::check_once(&d2);
            });
        }
        _ => {}
    }
    Some(text)
}

/// The task numbers a git log names: `Merge branch 'mason/<project>/t<N>'`.
pub fn task_ids_in(log: &str) -> Vec<u64> {
    let mut out = vec![];
    for tok in log.split(|c: char| c.is_whitespace() || "'\"`,;()".contains(c)) {
        let parts: Vec<&str> = tok.split('/').collect();
        if let [m, _, t] = parts.as_slice() {
            if *m == "mason" || m.ends_with("/mason") {
                if let Some(n) = t.strip_prefix('t').and_then(|n| n.parse::<u64>().ok()) {
                    if !out.contains(&n) {
                        out.push(n);
                    }
                }
            }
        }
    }
    out
}

/// What a takeover would interrupt now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    /// Agent checks in flight whose bridge sent no call id: they would start over (#1051).
    pub checks_no_replay: u32,
    /// Test steps in the middle of their suites.
    pub test_steps: u32,
    /// Landing batches that are running.
    pub batches: u32,
    /// Known-red ledger re-runs that are dispatched and running.
    pub ledger_reruns: u32,
    /// An exclusive request is running.
    pub exclusive: bool,
    /// Runs of `suites` schedules that hold their slots and are on their suites.
    pub scheduled_suites: u32,
    /// How long the longest of them is expected to go on, from how long its schedule's last run
    /// took; `None`: unknown, or it has run longer than that already.
    pub scheduled_left_ms: Option<u64>,
}

impl Cost {
    pub fn total(&self) -> u32 {
        self.checks_no_replay
            + self.test_steps
            + self.batches
            + self.ledger_reruns
            + self.scheduled_suites
    }

    /// "3 checks would start over, 1 test step is mid-suite".
    pub fn describe(&self) -> String {
        let mut v = vec![];
        let pl = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        if self.exclusive {
            v.push("an exclusive request is running".to_string());
        }
        if self.checks_no_replay > 0 {
            v.push(format!(
                "{} would start over",
                pl(self.checks_no_replay, "check", "checks")
            ));
        }
        if self.test_steps > 0 {
            v.push(format!(
                "{} mid-suite",
                pl(self.test_steps, "test step is", "test steps are")
            ));
        }
        if self.batches > 0 {
            v.push(format!(
                "{} running",
                pl(self.batches, "landing batch is", "landing batches are")
            ));
        }
        if self.ledger_reruns > 0 {
            v.push(format!(
                "{} running",
                pl(self.ledger_reruns, "ledger re-run is", "ledger re-runs are")
            ));
        }
        if self.scheduled_suites > 0 {
            let left = self.scheduled_left_ms.map_or_else(String::new, |ms| {
                format!(" (about {} min left)", ms.div_ceil(60_000))
            });
            v.push(format!(
                "{} running{left}",
                pl(
                    self.scheduled_suites,
                    "scheduled test run is",
                    "scheduled test runs are"
                )
            ));
        }
        v.join(", ")
    }
}

/// An update that waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub target: String,
    pub priority: Priority,
    /// Why it has that priority, one entry per cause.
    pub reasons: Vec<String>,
    pub since_ms: u64,
    /// What it waits for now, and the latest time it goes (ms; 0: not bounded by time).
    pub waiting_for: String,
    pub latest_ms: u64,
}

impl Pending {
    pub fn why(&self) -> String {
        format!("{}: {}", self.priority.name(), self.reasons.join("; "))
    }
}

/// A newer build replaces the waiting one; the priority is the higher of the two and the
/// causes of both are kept. The wait began with the first of them.
pub fn merge(old: Option<&Pending>, new: Pending) -> Pending {
    let Some(old) = old else { return new };
    let mut reasons = old.reasons.clone();
    for r in &new.reasons {
        if !reasons.contains(r) {
            reasons.push(r.clone());
        }
    }
    Pending {
        priority: old.priority.max(new.priority),
        reasons,
        since_ms: old.since_ms.min(new.since_ms),
        ..new
    }
}

#[derive(Clone, Debug, Default)]
pub struct DecideInput {
    pub priority: Priority,
    pub now_ms: u64,
    pub since_ms: u64,
    pub cost: Cost,
    /// Minutes of the local day.
    pub minute: u32,
    /// No agent is past its first hour, no landing verifies and no step runs.
    pub quiet: bool,
    /// When the daemon last took over to a new runtime; `None`: never, or unknown.
    pub last_takeover_ms: Option<u64>,
    /// `min_gap_s` of `update.toml`: the least gap between planned takeovers.
    pub min_gap_s: u64,
    /// The update is urgent because the running build refuses the base's landing file: landing
    /// is held until it goes, so the gap after a takeover is not waited for (#2852).
    pub config_refused: bool,
    /// A testing pause (express) is open for MASON's own project (#2955).
    pub express: bool,
    /// This update was held while express was on: it goes only between batches.
    pub held_by_express: bool,
    /// The update's urgent reason blocks landing itself (see [`blocks_landing_reason`]).
    pub blocks_landing: bool,
}

/// What the update status says while express holds an update.
pub const EXPRESS_HELD: &str = "held: express on for mason until the queue is empty";

/// Pure: does this urgent reason block landing itself (an unreadable landing configuration, a
/// landing freeze fix)? Only those go during express (#2955).
pub fn blocks_landing_reason(reason: &str) -> bool {
    reason.contains("landing configuration") || reason.contains("landing freeze")
}

/// Pure: should the drain keep waiting past its cap? During express it waits for the batches
/// in flight to land or be parked, not for a fixed time; the owner's Update now still goes.
pub fn drain_waits_for_batches(express: bool, blocking: bool, owner_now: bool) -> bool {
    express && blocking && !owner_now
}

/// Is a testing pause (express) open for MASON's own project?
pub fn express_on(d: &Daemon) -> bool {
    crate::proposals::self_project(d)
        .is_some_and(|(pid, _)| crate::testing_pause::active(d, pid).is_some())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Go(String),
    /// What it waits for, and the latest time it goes (0: no bound).
    Wait {
        for_what: String,
        latest_ms: u64,
    },
    /// No takeover at all.
    Never,
}

/// A planned update inside the gap since the last takeover waits for the gap's end, unless a
/// takeover would interrupt nothing. `Some(wait)` is that wait.
fn gap_wait(cfg: &AutoCfg, i: &DecideInput) -> Option<Verdict> {
    if i.config_refused && i.priority == Priority::Urgent {
        return None;
    }
    let gap_s = if i.priority == Priority::Urgent {
        cfg.urgent_min_gap_s.unwrap_or(i.min_gap_s)
    } else {
        i.min_gap_s
    };
    let last = i.last_takeover_ms?;
    let end = last.saturating_add(gap_s.saturating_mul(1000));
    if gap_s == 0 || i.now_ms >= end {
        return None;
    }
    // Right after a takeover nothing has resumed yet, so a zero cost proves nothing.
    let settled = i.now_ms >= last.saturating_add(cfg.settle_s.saturating_mul(1000));
    // An urgent update never waits for a scheduled run: the schedule runs it again.
    let mut cut = i.cost.total();
    if i.priority == Priority::Urgent {
        cut -= i.cost.scheduled_suites;
    }
    if settled && cut == 0 && !i.cost.exclusive {
        return None;
    }
    let ago_min = i.now_ms.saturating_sub(last) / 60_000;
    Some(Verdict::Wait {
        for_what: format!(
            "the gap: last takeover {ago_min} min ago, goes at {}",
            update::clock_at(end)
        ),
        latest_ms: end,
    })
}

/// Inside the settle time after a takeover, recovered work has not restarted.
fn in_settle(cfg: &AutoCfg, i: &DecideInput) -> bool {
    i.last_takeover_ms
        .is_some_and(|l| i.now_ms < l.saturating_add(cfg.settle_s.saturating_mul(1000)))
}

pub fn decide(cfg: &AutoCfg, i: &DecideInput) -> Verdict {
    if i.priority != Priority::None {
        if i.express && !(i.priority == Priority::Urgent && i.blocks_landing) {
            return Verdict::Wait {
                for_what: EXPRESS_HELD.into(),
                latest_ms: 0,
            };
        }
        // Express ended: a held update goes in a gap between batches, never in the middle of one.
        if i.held_by_express && i.cost.batches > 0 {
            return Verdict::Wait {
                for_what: "the batch in flight to land or be parked".into(),
                latest_ms: 0,
            };
        }
        if let Some(w) = gap_wait(cfg, i) {
            return w;
        }
    }
    match i.priority {
        Priority::None => Verdict::Never,
        Priority::Urgent => Verdict::Go("urgent".into()),
        _ if i.cost.exclusive => Verdict::Wait {
            for_what: "an exclusive request to finish".into(),
            latest_ms: 0,
        },
        Priority::Normal => {
            let latest = i.since_ms.saturating_add(cfg.normal_max_wait_s * 1000);
            if i.cost.total() <= cfg.cost_max && !in_settle(cfg, i) {
                Verdict::Go("a takeover interrupts nothing".into())
            } else if i.now_ms >= latest {
                Verdict::Go("the longest wait is over".into())
            } else {
                Verdict::Wait {
                    for_what: i.cost.describe(),
                    latest_ms: latest,
                }
            }
        }
        Priority::OffPeak => {
            let window = cfg.offpeak;
            if window.is_some_and(|w| in_window(w, i.minute)) {
                Verdict::Go("the off-peak window".into())
            } else if i.quiet && i.cost.total() == 0 && !in_settle(cfg, i) {
                Verdict::Go("a quiet machine".into())
            } else {
                let latest_ms = window.map_or(0, |w| {
                    i.now_ms + u64::from(minutes_to_window(w, i.minute)) * 60_000
                });
                Verdict::Wait {
                    for_what: "the off-peak window or a quiet machine".into(),
                    latest_ms,
                }
            }
        }
    }
}

// ---- what is in flight ----------------------------------------------------------------------------

/// What runs in this process that a takeover would cut.
#[derive(Debug)]
pub struct InFlight {
    checks_no_replay: AtomicUsize,
    test_steps: AtomicUsize,
}

impl InFlight {
    pub const fn new() -> InFlight {
        InFlight {
            checks_no_replay: AtomicUsize::new(0),
            test_steps: AtomicUsize::new(0),
        }
    }

    /// Held while a `run_check` call runs; only one without a call id counts (#1051).
    pub fn check(&'static self, has_call_id: bool) -> Option<Guard> {
        (!has_call_id).then(|| Guard::new(&self.checks_no_replay))
    }

    /// Held while a test step runs its suites.
    pub fn test_step(&'static self) -> Guard {
        Guard::new(&self.test_steps)
    }
}

impl Default for InFlight {
    fn default() -> Self {
        InFlight::new()
    }
}

static IN_FLIGHT: InFlight = InFlight::new();

/// Dispatched ledger re-runs per daemon (by address), so daemons sharing a process (tests) do not
/// count each other's.
static LEDGER_RERUNS: Mutex<BTreeMap<usize, u32>> = Mutex::new(BTreeMap::new());

/// One ledger re-run count for one daemon, given back when dropped.
pub struct LedgerRerunGuard(usize);

impl Drop for LedgerRerunGuard {
    fn drop(&mut self) {
        let mut m = lock(&LEDGER_RERUNS);
        if let Some(n) = m.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.0);
            }
        }
    }
}

/// One count, given back when dropped.
pub struct Guard(&'static AtomicUsize);

impl Guard {
    fn new(n: &'static AtomicUsize) -> Guard {
        n.fetch_add(1, Ordering::SeqCst);
        Guard(n)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn check_started(has_call_id: bool) -> Option<Guard> {
    IN_FLIGHT.check(has_call_id)
}

/// A dispatched ledger re-run, counted until the guard drops.
pub fn ledger_rerun_started(d: &Daemon) -> LedgerRerunGuard {
    let key = d as *const Daemon as usize;
    *lock(&LEDGER_RERUNS).entry(key).or_insert(0) += 1;
    LedgerRerunGuard(key)
}

pub fn test_step_started() -> Guard {
    IN_FLIGHT.test_step()
}

/// A run of a `suites` schedule that is on its suites in this process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledRun {
    pub project: String,
    pub schedule: String,
    /// The commit it runs on.
    pub commit: String,
    /// When it took its slots in this daemon.
    pub since_ms: u64,
    /// When it is expected to end.
    pub ends_ms: Option<u64>,
}

/// Keyed by the daemon, as [`LEDGER_RERUNS`] is: one process can hold several in tests.
static SCHEDULED: Mutex<BTreeMap<(usize, u64), ScheduledRun>> = Mutex::new(BTreeMap::new());
static SCHEDULED_SEQ: AtomicUsize = AtomicUsize::new(0);

/// Holds a [`ScheduledRun`] on record until it drops.
#[derive(Debug)]
pub struct ScheduledGuard((usize, u64));

impl Drop for ScheduledGuard {
    fn drop(&mut self) {
        lock(&SCHEDULED).remove(&self.0);
    }
}

pub fn scheduled_run_started(d: &Daemon, run: ScheduledRun) -> ScheduledGuard {
    let key = (
        d as *const Daemon as usize,
        SCHEDULED_SEQ.fetch_add(1, Ordering::SeqCst) as u64,
    );
    lock(&SCHEDULED).insert(key, run);
    ScheduledGuard(key)
}

/// The scheduled runs on their suites now.
pub fn scheduled_runs(d: &Daemon) -> Vec<ScheduledRun> {
    let daemon = d as *const Daemon as usize;
    lock(&SCHEDULED)
        .range((daemon, 0)..=(daemon, u64::MAX))
        .map(|(_, r)| r.clone())
        .collect()
}

/// The cost of a takeover now.
pub fn cost_now(d: &Daemon) -> Cost {
    let scheduled = scheduled_runs(d);
    let now = now_ms();
    Cost {
        scheduled_suites: scheduled.len() as u32,
        scheduled_left_ms: scheduled
            .iter()
            .filter_map(|r| r.ends_ms?.checked_sub(now))
            .max(),
        checks_no_replay: IN_FLIGHT.checks_no_replay.load(Ordering::SeqCst) as u32,
        test_steps: IN_FLIGHT.test_steps.load(Ordering::SeqCst) as u32,
        batches: d.landing.busy_projects().len() as u32,
        ledger_reruns: lock(&LEDGER_RERUNS)
            .get(&(d as *const Daemon as usize))
            .copied()
            .unwrap_or(0),
        exclusive: d.broker.exclusive_running(),
    }
}

// ---- the owner's marks ----------------------------------------------------------------------------

fn marks_file(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("update-urgent.txt")
}

pub fn marked_tasks(data_dir: &Path) -> BTreeSet<u64> {
    std::fs::read_to_string(marks_file(data_dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

/// `mason task update-priority <id> urgent|normal`: whether a landing of the task takes
/// over at once.
pub fn mark_task(data_dir: &Path, task: u64, urgent: bool) -> std::io::Result<()> {
    let mut s = marked_tasks(data_dir);
    if urgent {
        s.insert(task);
    } else {
        s.remove(&task);
    }
    let text: String = s.iter().map(|t| format!("{t}\n")).collect();
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(marks_file(data_dir), text)
}

// ---- state kept by the daemon ---------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct PlanState {
    pub pending: Option<Pending>,
    /// The target a planned update is building or taking over to; nothing else is scheduled
    /// meanwhile.
    pub running: Option<String>,
    /// The newest target found with priority none, and why.
    pub none_target: Option<(String, String)>,
    /// A target whose build failed, and when: not tried again for an hour.
    pub failed: Option<(String, u64)>,
    /// A target whose update failed because a host or the network was away: the target, how
    /// many tries failed, when to try again (ms), and why (#2012).
    pub retry: Option<Retry>,
    /// What the last look found in the range running..target, whether or not `[auto]` is on.
    pub range: Option<RangeFacts>,
    /// The built, proven target that waits for the drain to end, and when the drain gives up
    /// (ms). A newer target never replaces it (#1964).
    pub draining: Option<(String, u64)>,
    /// Newer targets filed while a planned update was running, since the daemon started.
    pub replaced: u32,
    /// The waiting update was held by express (#2955): it goes between batches.
    pub express_held: bool,
}

const RETRY_AFTER_FAILURE_MS: u64 = 3_600_000;

/// An update waiting to be tried again after an environmental failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retry {
    pub target: String,
    pub tries: u32,
    pub at_ms: u64,
    pub why: String,
}

/// Pure: how long to wait after the `tries`-th environmental failure of one target:
/// 2, 5, 10, 20 minutes, then hourly.
pub fn backoff_ms(tries: u32) -> u64 {
    const STEPS_MIN: [u64; 4] = [2, 5, 10, 20];
    match tries {
        0 => 0,
        n => STEPS_MIN
            .get(n as usize - 1)
            .map_or(RETRY_AFTER_FAILURE_MS, |m| m * 60_000),
    }
}

/// Pure: is `target` not to be filed now, because it failed lately (an hour) or an
/// environmental failure's backoff has not run out?
pub fn held_back(
    failed: Option<&(String, u64)>,
    retry: Option<&Retry>,
    target: &str,
    now: u64,
) -> bool {
    failed.is_some_and(|(t, at)| t == target && now.saturating_sub(*at) < RETRY_AFTER_FAILURE_MS)
        || retry.is_some_and(|r| r.target == target && now < r.at_ms)
}

/// Pure: record how an update failed.
pub fn note_failure(p: &mut PlanState, target: &str, err: &str, now: u64) {
    if update::is_try_later(err) {
        let tries = p
            .retry
            .as_ref()
            .filter(|r| r.target == target)
            .map_or(0, |r| r.tries)
            + 1;
        let why = err.lines().next().unwrap_or("").to_string();
        p.retry = Some(Retry {
            target: target.to_string(),
            tries,
            at_ms: now + backoff_ms(tries),
            why,
        });
        p.failed = None;
    } else {
        p.failed = Some((target.to_string(), now));
        p.retry = None;
    }
    p.running = None;
}

/// Pure: an update to `target` went through (built and proven): no retry is owed any more.
pub fn note_success(p: &mut PlanState, target: &str) {
    if p.retry.as_ref().is_some_and(|r| r.target == target) {
        p.retry = None;
    }
}

/// Pure: a newer target than the one waiting to be retried was filed: the old retry is moot.
pub fn note_newer_target(p: &mut PlanState, target: &str) {
    if p.retry.as_ref().is_some_and(|r| r.target != target) {
        p.retry = None;
    }
}

/// How many environmental failures of one target before the owner is told: by then the backoff
/// has reached 10 minutes and the host has been away for over 15 (#2197).
pub const RETRY_ALERT_TRIES: u32 = 3;

/// Pure: the owner alert for an update that keeps failing because a host or the network is
/// away, as (key, kind, text). `next_at` renders the time of the next try.
pub fn retry_alert(
    retry: Option<&Retry>,
    next_at: impl Fn(u64) -> String,
) -> Option<(String, String, String)> {
    let r = retry.filter(|r| r.tries >= RETRY_ALERT_TRIES)?;
    let short = &r.target[..r.target.len().min(8)];
    let why = if r.why.is_empty() {
        "no reason given"
    } else {
        r.why.as_str()
    };
    Some((
        format!("update-retry:{short}"),
        "needs_you".to_string(),
        format!(
            "Self-update to {short} has failed {} times because something is away: {why}. \
             The old build keeps running; next try at {}. Bring the host back (restart the \
             relay, wake the machine) or run `mason update` by hand",
            r.tries,
            next_at(r.at_ms)
        ),
    ))
}

/// The update planner's owner alerts (#2197).
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let p = lock(&d.update_plan);
    retry_alert(p.retry.as_ref(), update::clock_at)
        .into_iter()
        .collect()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Why the running build refuses MASON's own landing file on its base, if it does.
fn refused_base_config(d: &Daemon) -> Option<String> {
    let (pid, _) = crate::proposals::self_project(d)?;
    match crate::landing::read_config(d, pid) {
        Err(crate::landing::ConfigError::Refused(e)) => Some(e),
        _ => None,
    }
}

/// What the last look at the mirror says about `running..target`.
pub fn assess_range(
    d: &Daemon,
    cfg: &UpdateCfg,
    mirror: &Path,
    running: &str,
    target: &str,
) -> Result<(Priority, Vec<String>), String> {
    let range = format!("{running}..{target}");
    let files: Vec<String> = git::run(mirror, &["diff", "--name-only", running, target])
        .map_err(|e| e.to_string())?
        .lines()
        .map(String::from)
        .collect();
    let repo_file = git::run(
        mirror,
        &["show", &format!("{target}:.mason/update-priority.toml")],
    )
    .ok();
    let rules = Rules::resolve(&cfg.auto, repo_file.as_deref());
    let by_paths = classify_paths(&files, &rules);
    let log = git::run(mirror, &["log", "--format=%s%n%b", &range]).unwrap_or_default();
    let landed = task_ids_in(&log);
    let merges = parse_landed(&merge_log(mirror, &range));
    let mut u = Urgency {
        runtime: runtime_files(&merges, &rules),
        marked: marked_tasks(&d.cfg.data_dir),
        config_refused: refused_base_config(d),
        landed: landed.clone(),
        ..Default::default()
    };
    if let Ok(w) = d.world() {
        for t in &landed {
            if w.tasks
                .get(&mason_core::TaskId(*t))
                .is_some_and(|t| t.priority == mason_core::Priority::Urgent)
            {
                u.urgent_tasks.insert(*t);
            }
        }
    }
    if let Ok(fs) = d.store.freezes() {
        u.fix_tasks
            .extend(fs.into_iter().filter_map(|f| f.fix_task));
    }
    if let Some(why) = urgent_reason(&u) {
        // An urgent change that touches nothing the daemon runs needs no takeover.
        if by_paths != Priority::None {
            return Ok((Priority::Urgent, vec![why]));
        }
    }
    let tasks = if landed.is_empty() {
        String::new()
    } else {
        format!(
            " in {}",
            landed
                .iter()
                .take(4)
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    // The file that gave the range its weight, and the task whose merge brought it.
    let decided = deciding_file(&files, by_paths, &rules).map_or(String::new(), |f| {
        match merges.iter().find(|(_, fs)| fs.contains(f)) {
            Some((t, _)) => format!(" ({f} from #{t})"),
            None => format!(" ({f}, from no task's merge)"),
        }
    });
    let why = match by_paths {
        Priority::None => "nothing the daemon or the CLI runs changed".to_string(),
        Priority::OffPeak => format!("only low-impact parts changed{tasks}{decided}"),
        _ => format!("daemon code changed{tasks}{decided}"),
    };
    Ok((by_paths, vec![why]))
}

// ---- the advice the monitors show ------------------------------------------------------------------

/// What is known about the range `running..target`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RangeFacts {
    pub running: String,
    pub target: String,
    pub priority: Priority,
    /// Why it has that priority.
    pub reasons: Vec<String>,
    pub commits: u32,
    pub files: Vec<String>,
    /// Landed tasks whose merge changed something the daemon or CLI runs: number and title.
    pub behaviour: Vec<(u64, String)>,
    /// Why the range could not be read.
    pub error: Option<String>,
}

/// The log [`parse_landed`] reads: every commit of the range, a merge with the files it changed
/// against its first parent. Not `--first-parent`: a batch's sync with the base puts earlier
/// landings' task merges on a second parent.
fn merge_log(mirror: &Path, range: &str) -> String {
    git::run(
        mirror,
        &[
            "log",
            "--diff-merges=first-parent",
            "--name-only",
            "--format=@@%s",
            range,
        ],
    )
    .unwrap_or_default()
}

/// The merge commits of [`merge_log`]: for each task branch merged, the files the merge changed.
pub fn parse_landed(log: &str) -> Vec<(u64, Vec<String>)> {
    let mut out: Vec<(u64, Vec<String>)> = vec![];
    let mut cur: Option<usize> = None;
    for l in log.lines() {
        if let Some(subject) = l.strip_prefix("@@") {
            cur = None;
            // Not `Merge branch 'develop' into mason/..`: its files are not the task's.
            if subject.starts_with("Merge branch 'mason/") {
                if let Some(t) = task_ids_in(subject).first() {
                    out.push((*t, vec![]));
                    cur = Some(out.len() - 1);
                }
            }
        } else if let (Some(i), false) = (cur, l.trim().is_empty()) {
            out[i].1.push(l.trim().to_string());
        }
    }
    out
}

/// Read the range in the mirror. Never fails: what could not be read is in `error`.
pub fn gather_range(
    d: &Daemon,
    cfg: &UpdateCfg,
    mirror: &Path,
    running: &str,
    target: &str,
) -> RangeFacts {
    let mut f = RangeFacts {
        running: running.to_string(),
        target: target.to_string(),
        ..Default::default()
    };
    let (priority, reasons) = match assess_range(d, cfg, mirror, running, target) {
        Ok(x) => x,
        Err(e) => {
            f.error = Some(e);
            return f;
        }
    };
    f.priority = priority;
    f.reasons = reasons;
    let range = format!("{running}..{target}");
    f.commits = git::run(mirror, &["rev-list", "--count", &range])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    match git::run(mirror, &["diff", "--name-only", running, target]) {
        Ok(s) => f.files = s.lines().map(String::from).collect(),
        Err(e) => {
            f.error = Some(e.to_string());
            return f;
        }
    }
    let repo_file = git::run(
        mirror,
        &["show", &format!("{target}:.mason/update-priority.toml")],
    )
    .ok();
    let rules = Rules::resolve(&cfg.auto, repo_file.as_deref());
    let log = merge_log(mirror, &range);
    let world = d.world().ok();
    for (t, files) in parse_landed(&log) {
        if classify_paths(&files, &rules) == Priority::None
            || f.behaviour.iter().any(|(n, _)| *n == t)
        {
            continue;
        }
        let title = world
            .as_ref()
            .and_then(|w| w.tasks.get(&mason_core::TaskId(t)).map(|x| x.title.clone()))
            .unwrap_or_else(|| "(title not known)".into());
        f.behaviour.push((t, title));
    }
    f
}

/// What the monitors show about a pending update.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Advice {
    /// `none`, `wait`, `soon` or `now`.
    pub advice: String,
    pub headline: String,
    pub why: String,
    pub next_cycle: String,
}

pub fn advice_name(p: Priority) -> &'static str {
    match p {
        Priority::None => "none",
        Priority::OffPeak => "wait",
        Priority::Normal => "soon",
        Priority::Urgent => "now",
    }
}

fn hhmm(m: u32) -> String {
    format!("{:02}:{:02}", m / 60 % 24, m % 60)
}

/// When the regular cycle next runs; empty when none is configured. `minute` is the local
/// minute of the day.
pub fn next_cycle(a: &AutoCfg, minute: u32) -> String {
    if !a.enabled {
        return String::new();
    }
    let Some(w) = a.offpeak else {
        return "at any quiet moment".into();
    };
    let to = minutes_to_window(w, minute);
    if to == 0 {
        format!("now (the {}-{} window is open)", hhmm(w.0), hhmm(w.1))
    } else {
        format!("{} (in {} h {} min)", hhmm(w.0), to / 60, to % 60)
    }
}

const NO_CYCLE: &str = "no regular update cycle: updates only when you press Update";

/// Pure: the advice for a range. `cost` is `Cost::describe` now (empty: nothing to interrupt).
pub fn render_advice(f: &RangeFacts, a: &AutoCfg, cost: &str, minute: u32) -> Advice {
    let cycle = next_cycle(a, minute);
    let unreadable = f.error.is_some();
    // A range that could not be read cannot be ruled harmless.
    let advice = if unreadable {
        "soon"
    } else {
        advice_name(f.priority)
    };
    let window = a
        .offpeak
        .map(|w| format!("the off-peak window {}-{}", hhmm(w.0), hhmm(w.1)))
        .unwrap_or_else(|| "a quiet moment".into());
    let reasons = f.reasons.join("; ");
    let verdict = match advice {
        "none" => format!("No takeover is needed: {reasons}."),
        "wait" => format!("This can wait until {window}: {reasons}."),
        "now" => format!("Update now because {reasons}."),
        _ if unreadable => {
            "Could not tell what it changes, so update at the next quiet moment.".to_string()
        }
        _ => "Update at the next quiet moment; it need not be at once.".to_string(),
    };
    let mut why: Vec<String> = vec![];
    if let Some(e) = &f.error {
        why.push(format!(
            "Could not read the range {}..{} ({e}), so I could not tell what this update changes.",
            &f.running[..f.running.len().min(8)],
            &f.target[..f.target.len().min(8)]
        ));
    } else {
        let mut crates: Vec<&str> = f
            .files
            .iter()
            .filter_map(|p| p.strip_prefix("crates/")?.split('/').next())
            .collect();
        crates.sort();
        crates.dedup();
        let n = f.files.len();
        why.push(format!(
            "{} commit{} ({} → {}) changed {n} file{}{}.",
            f.commits,
            if f.commits == 1 { "" } else { "s" },
            &f.running[..f.running.len().min(8)],
            &f.target[..f.target.len().min(8)],
            if n == 1 { "" } else { "s" },
            if crates.is_empty() {
                ", none under crates/".to_string()
            } else {
                format!(", in the crates {}", crates.join(", "))
            }
        ));
        if f.behaviour.is_empty() {
            why.push("No landed task changed how the pipeline behaves.".into());
        } else {
            why.push("Changes to how the pipeline behaves:".into());
            for (t, title) in &f.behaviour {
                why.push(format!("  #{t} {title}"));
            }
        }
        let schemas = f.files.iter().any(|p| p.starts_with("schemas/"));
        let store = f.files.iter().any(|p| p.starts_with("crates/store/"));
        why.push(match (schemas, store) {
            (false, false) => "schemas/ and crates/store did not change: nodes need no matching build and a rollback is safe.".into(),
            (true, false) => "schemas/ changed: nodes need the same build, and a rollback may not be safe.".into(),
            (false, true) => "crates/store changed (migrations): a rollback may not be safe.".into(),
            (true, true) => "schemas/ and crates/store changed: nodes need the same build, and a rollback may not be safe.".into(),
        });
        if f.files.iter().any(|p| p.starts_with("crates/telemetry/")) {
            why.push("Telemetry changed; it is off by default.".into());
        }
    }
    why.push(if cost.is_empty() {
        "A takeover now would interrupt nothing.".to_string()
    } else {
        format!("A takeover now would interrupt: {cost}. It waits for running checks and landing batches to finish.")
    });
    why.push(verdict);
    why.push(if a.enabled {
        format!(
            "Regular update cycle: on; next {}; a normal update waits at most {} h.",
            cycle,
            a.normal_max_wait_s / 3600
        )
    } else {
        format!(
            "There is {NO_CYCLE}. To turn one on, put `[auto]` and `enabled = true` in update.toml (the off-peak window is {DEFAULT_OFFPEAK} unless you set `offpeak`)."
        )
    });
    let lead = match advice {
        "none" => "No takeover needed".to_string(),
        "wait" => "Can wait for quiet".to_string(),
        "now" => format!(
            "Update now: {}",
            f.reasons.first().map_or("", |s| s.as_str())
        ),
        _ if unreadable => "Could not tell what it changes; update at the next quiet moment".into(),
        _ => "Update at the next quiet moment".to_string(),
    };
    let headline = if a.enabled {
        format!("{lead}; next regular window {cycle}")
    } else {
        format!("{lead}; {NO_CYCLE}")
    };
    Advice {
        advice: advice.into(),
        headline,
        why: why.join("\n"),
        next_cycle: cycle,
    }
}

/// The advice for the monitors: only while the daemon is behind the channel and the last look
/// at the range is for this target.
pub fn advice_now(d: &Daemon, c: &update::Check) -> Option<Advice> {
    if !c.outdated || c.channel == "release" {
        return None;
    }
    let f = lock(&d.update_plan).range.clone()?;
    if f.target != c.latest {
        return None;
    }
    let a = UpdateCfg::load(&d.cfg.config_dir)
        .map(|c| c.auto)
        .unwrap_or_default();
    let minute = if a.enabled && a.offpeak.is_some() {
        clock_minute(now_ms())
    } else {
        0
    };
    Some(render_advice(&f, &a, &cost_now(d).describe(), minute))
}

/// Called after every look at the channel: file what a newer build brings. A newer build
/// replaces a waiting one.
pub fn found_newer(d: &Arc<Daemon>, cfg: &UpdateCfg, target: &str) {
    // Reading the range changes nothing, so it is done whether or not `[auto]` is on: the
    // monitors show what it says (#1556). Only taking over needs `[auto]`.
    if let Some(running) = d.cfg.runtime_sha.clone() {
        let rt = Runtimes::new(&d.cfg.data_dir);
        let facts = gather_range(d, cfg, &rt.mirror(), &running, target);
        lock(&d.update_plan).range = Some(facts);
    }
    // A channel switched to an improvement's own branch is the owner's to take over, as its
    // `switch` setting says.
    if !cfg.auto.enabled || crate::improve::switched(d).is_some() {
        lock(&d.update_plan).pending = None;
        return;
    }
    let Some(running) = d.cfg.runtime_sha.clone() else {
        return;
    };
    let rt = Runtimes::new(&d.cfg.data_dir);
    let (priority, reasons) = match assess_range(d, cfg, &rt.mirror(), &running, target) {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("auto-update: could not read what {target} brings: {e}");
            return;
        }
    };
    let mut p = lock(&d.update_plan);
    // The build under way is not a newer one: filing it again would replace it with itself.
    if p.running.as_deref() == Some(target) {
        return;
    }
    if held_back(p.failed.as_ref(), p.retry.as_ref(), target, now_ms()) {
        return;
    }
    note_newer_target(&mut p, target);
    if priority == Priority::None {
        p.none_target = Some((target.to_string(), reasons.join("; ")));
        // What waits already carries the newer build's changes: it is built from the newer target.
        if let Some(old) = p.pending.take() {
            p.pending = Some(Pending {
                target: target.to_string(),
                ..old
            });
        }
        drop(p);
        d.poke();
        return;
    }
    p.none_target = None;
    let new = Pending {
        target: target.to_string(),
        priority,
        reasons,
        since_ms: now_ms(),
        waiting_for: String::new(),
        latest_ms: 0,
    };
    let same = p
        .pending
        .as_ref()
        .is_some_and(|o| o.target == target && o.priority >= priority);
    if !same {
        let merged = merge(p.pending.as_ref(), new);
        p.pending = Some(merged);
        if p.running.is_some() {
            // A planned update is under way: it keeps its place, and the newer target runs
            // after its takeover (#1964).
            p.replaced += 1;
            if let Some((cur, _)) = &p.draining {
                tracing::warn!(
                    "auto-update: {target} filed while {cur} was built and drains; {cur} is taken over first"
                );
            }
        }
    }
    drop(p);
    d.poke();
}

/// One look at what waits: go, or say what it waits for. Cheap; no fetch.
pub fn tick(d: &Arc<Daemon>) {
    let Ok(cfg) = UpdateCfg::load(&d.cfg.config_dir) else {
        return;
    };
    if !cfg.auto.enabled {
        return;
    }
    let busy = matches!(
        lock(&d.update_status).phase.as_str(),
        "fetching" | "building" | "testing" | "waiting for landing" | "taking over"
    );
    let mut p = lock(&d.update_plan);
    if p.running.is_some() || busy {
        return;
    }
    let Some(mut pending) = p.pending.clone() else {
        return;
    };
    let now = now_ms();
    let minute = clock_minute(now);
    let (n, oldest) = d.broker.task_work(now);
    let cost = cost_now(d);
    let express = express_on(d);
    let held_by_express = p.express_held;
    let blocks_landing = pending.reasons.iter().any(|r| blocks_landing_reason(r));
    let v = decide(
        &cfg.auto,
        &DecideInput {
            priority: pending.priority,
            now_ms: now,
            since_ms: pending.since_ms,
            cost,
            minute,
            quiet: n == 0 && oldest < 3_600_000 && d.landing.busy_projects().is_empty(),
            last_takeover_ms: last_takeover_ms(d),
            min_gap_s: cfg.min_gap_s,
            config_refused: pending.reasons.iter().any(|r| {
                r.starts_with("the running build cannot read the base's landing configuration")
            }),
            express,
            held_by_express,
            blocks_landing,
        },
    );
    if express && matches!(&v, Verdict::Wait { for_what, .. } if for_what == EXPRESS_HELD) {
        p.express_held = true;
    }
    match v {
        Verdict::Never => {
            p.pending = None;
            p.express_held = false;
        }
        Verdict::Wait {
            for_what,
            latest_ms,
        } => {
            if pending.waiting_for != for_what || pending.latest_ms != latest_ms {
                if for_what.starts_with("the gap:") && pending.waiting_for != for_what {
                    tracing::info!("auto-update to {} waits for {for_what}", pending.target);
                }
                pending.waiting_for = for_what;
                pending.latest_ms = latest_ms;
                p.pending = Some(pending);
                drop(p);
                d.poke();
            }
        }
        Verdict::Go(why) => {
            p.running = Some(pending.target.clone());
            p.pending = None;
            p.express_held = false;
            drop(p);
            tracing::info!(
                "auto-update to {} goes now ({}): {why}",
                pending.target,
                pending.why()
            );
            let d2 = d.clone();
            let spawned = std::thread::Builder::new()
                .name("update-auto".into())
                .spawn(move || guard_update(&d2, "update-auto", || run_planned(&d2, pending)));
            if spawned.is_err() {
                lock(&d.update_plan).running = None;
            }
        }
    }
}

/// When the daemon last took over to a new runtime, from the boot log (as `gap_input` reads it).
fn last_takeover_ms(d: &Daemon) -> Option<u64> {
    let rt = Runtimes::new(&d.cfg.data_dir);
    update::Boots::new(&rt)
        .all()
        .iter()
        .rev()
        .find(|b| b.event == "start")
        .map(|b| b.at_ms)
}

/// Local minute of the day (`date` knows the time zone).
fn clock_minute(now: u64) -> u32 {
    let t = update::clock_at(now);
    let t = t.trim_end_matches(" UTC");
    t.split_once(':')
        .and_then(|(h, m)| Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?))
        .unwrap_or(0)
}

/// Build, prove and take over. A newer target filed meanwhile does not replace the proven
/// build: it waits as the next pending update and runs after the takeover (#1964).
fn run_planned(d: &Arc<Daemon>, cur: Pending) {
    let req = update::Request {
        sha: Some(cur.target.clone()),
        auto: true,
        planned: true,
        urgent: cur.priority == Priority::Urgent,
        ..Default::default()
    };
    let target = match update::run(d, &req) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("auto-update to {} did not go: {e}", cur.target);
            note_failure(&mut lock(&d.update_plan), &cur.target, &e, now_ms());
            return;
        }
    };
    note_success(&mut lock(&d.update_plan), &cur.target);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let cap = update::drain_cap(d);
    lock(&d.update_plan).draining = Some((target.clone(), now_ms() + cap.as_secs() * 1000));
    update::drain_planned(d, cap, cur.priority == Priority::Urgent);
    // Only returns if the new runtime could not be started.
    update::take_over(d, &target);
    d.landing.set_draining(false);
    let mut p = lock(&d.update_plan);
    p.failed = Some((target, now_ms()));
    p.running = None;
    p.draining = None;
}

/// Run an update thread's body so that a panic in it leaves nothing set (#2926): the phase
/// is failed (later updates are accepted), the planner's `running` and `draining` are
/// cleared, and the landing drain is lifted, which would otherwise hold every new batch.
pub fn guard_update(d: &Arc<Daemon>, name: &str, body: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).is_ok() {
        return;
    }
    d.record_bug(
        "update-thread-panic",
        &format!("the {name} thread panicked"),
    );
    {
        let mut s = d.update_status.lock().unwrap_or_else(|e| e.into_inner());
        s.phase = "failed".into();
        s.error = Some(format!("the {name} thread panicked"));
        s.log.push(format!("failed: the {name} thread panicked"));
    }
    crate::takeover_cost::abort();
    {
        let mut p = lock(&d.update_plan);
        p.running = None;
        p.draining = None;
    }
    d.landing.set_draining(false);
    d.poke();
}

/// How often the planner looks again (a test build may look sooner).
fn planner_tick() -> std::time::Duration {
    crate::testcfg::num("update_plan_tick_ms").map_or(
        std::time::Duration::from_secs(30),
        std::time::Duration::from_millis,
    )
}

pub fn spawn_planner(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "update-plan", move |weak| {
        let Some(d) = weak.upgrade() else {
            return false;
        };
        tick(&d);
        drop(d);
        crate::bg::sleep(planner_tick());
        true
    });
}

/// The status line for a built, proven target that waits for the drain to end.
pub fn drain_line(cur: &str, deadline_ms: u64, next: Option<&str>) -> String {
    let short = |s: &str| s[..s.len().min(8)].to_string();
    let mut l = format!(
        "taking over {} when the drain ends at {}",
        short(cur),
        update::clock_at(deadline_ms)
    );
    if let Some(n) = next.filter(|n| *n != cur) {
        l.push_str(&format!("; {} follows", short(n)));
    }
    l
}

/// The lines `mason update status` and the monitor's banner add.
pub fn status_lines(d: &Daemon, now: u64) -> Vec<String> {
    let p = lock(&d.update_plan);
    let mut out = vec![];
    if let Some(r) = &p.retry {
        out.push(format!(
            "auto-update to {}: {} ({} tries), trying again at {}",
            &r.target[..r.target.len().min(8)],
            r.why,
            r.tries,
            update::clock_at(r.at_ms)
        ));
    }
    if let Some((cur, at)) = &p.draining {
        out.push(drain_line(
            cur,
            *at,
            p.pending.as_ref().map(|n| n.target.as_str()),
        ));
    }
    if p.replaced > 0 {
        out.push(format!(
            "{} newer target(s) filed while an update was running",
            p.replaced
        ));
    }
    if let Some(p) = p.pending.as_ref() {
        out.push(format!(
            "{} update to {} waits ({})",
            p.priority.name(),
            &p.target[..p.target.len().min(8)],
            p.why()
        ));
        if !p.waiting_for.is_empty() {
            out.push(format!("waiting for: {}", p.waiting_for));
        }
        // Never a reason to hold the update: only a warning that a monitor will be refused.
        out.extend(crate::monitor_lockout::lines_for(d, &p.target));
        if p.latest_ms > now {
            out.push(format!(
                "goes at {} at the latest",
                update::clock_at(p.latest_ms)
            ));
        }
    }
    if let Some((t, why)) = &p.none_target {
        out.push(format!(
            "none: {} needs no takeover ({why})",
            &t[..t.len().min(8)]
        ));
    }
    out
}

/// The cost now, for `mason update status`.
pub fn cost_line(d: &Daemon) -> String {
    let c = cost_now(d);
    if c.total() == 0 && !c.exclusive {
        "a takeover would interrupt nothing".into()
    } else {
        format!("a takeover now: {}", c.describe())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_parse_accepts_green_branch() {
        use crate::update::Channel;
        assert_eq!(
            Channel::parse("green:develop").unwrap(),
            Channel::Green("develop".into())
        );
        assert!(Channel::parse("green:-rf").is_err());
        assert!(Channel::parse("green").is_err());
    }

    #[test]
    fn environmental_failure_retries_on_backoff_real_failure_waits_an_hour() {
        let mut p = PlanState::default();
        let t0 = 1_000_000u64;
        note_failure(&mut p, "aaa", "try again later: marmot unreachable", t0);
        let r = p.retry.clone().unwrap();
        assert_eq!(r.at_ms, t0 + 120_000);
        assert!(held_back(
            p.failed.as_ref(),
            p.retry.as_ref(),
            "aaa",
            t0 + 119_999
        ));
        assert!(!held_back(
            p.failed.as_ref(),
            p.retry.as_ref(),
            "aaa",
            t0 + 120_000
        ));
        // A newer target is not held back.
        assert!(!held_back(p.failed.as_ref(), p.retry.as_ref(), "bbb", t0));
        // Backoff grows, then is hourly.
        note_failure(&mut p, "aaa", "try again later: x", t0);
        assert_eq!(p.retry.as_ref().unwrap().at_ms, t0 + 300_000);
        for _ in 0..5 {
            note_failure(&mut p, "aaa", "try again later: x", t0);
        }
        assert_eq!(p.retry.as_ref().unwrap().at_ms, t0 + 3_600_000);
        // A real failure waits the hour.
        note_failure(&mut p, "aaa", "self-test failed", t0);
        assert!(p.retry.is_none());
        assert!(held_back(
            p.failed.as_ref(),
            p.retry.as_ref(),
            "aaa",
            t0 + 3_599_999
        ));
        assert!(!held_back(
            p.failed.as_ref(),
            p.retry.as_ref(),
            "aaa",
            t0 + 3_600_000
        ));
        assert!(!held_back(p.failed.as_ref(), p.retry.as_ref(), "bbb", t0));
    }

    fn at(ms: u64) -> String {
        format!("t{ms}")
    }

    #[test]
    fn update_retry_alert_after_three_tries_names_target_and_reason() {
        let mut p = PlanState::default();
        let t0 = 1_000_000u64;
        let target = "5f01deb3f0123456";
        for _ in 0..2 {
            note_failure(&mut p, target, "try again later: marmot unreachable", t0);
        }
        assert_eq!(retry_alert(p.retry.as_ref(), at), None);
        note_failure(&mut p, target, "try again later: marmot unreachable", t0);
        let (key, kind, text) = retry_alert(p.retry.as_ref(), at).unwrap();
        assert_eq!(key, "update-retry:5f01deb3");
        assert_eq!(kind, "needs_you");
        assert!(text.contains("5f01deb3"), "{text}");
        assert!(text.contains("marmot unreachable"), "{text}");
        assert!(text.contains("3 times"), "{text}");
        assert!(text.contains(&format!("t{}", t0 + backoff_ms(3))), "{text}");
    }

    #[test]
    fn update_retry_alert_clears_on_success_real_failure_or_newer_target() {
        let t0 = 1_000_000u64;
        let failing = |p: &mut PlanState| {
            for _ in 0..3 {
                note_failure(p, "aaaaaaaa11", "try again later: marmot unreachable", t0);
            }
            assert!(retry_alert(p.retry.as_ref(), at).is_some());
        };
        // A later success.
        let mut p = PlanState::default();
        failing(&mut p);
        note_success(&mut p, "aaaaaaaa11");
        assert_eq!(retry_alert(p.retry.as_ref(), at), None);
        // A failure that is not environmental.
        let mut p = PlanState::default();
        failing(&mut p);
        note_failure(&mut p, "aaaaaaaa11", "self-test failed", t0);
        assert_eq!(retry_alert(p.retry.as_ref(), at), None);
        // A newer target filed; filing the same target again keeps it.
        let mut p = PlanState::default();
        failing(&mut p);
        note_newer_target(&mut p, "aaaaaaaa11");
        assert!(retry_alert(p.retry.as_ref(), at).is_some());
        note_newer_target(&mut p, "bbbbbbbb22");
        assert_eq!(retry_alert(p.retry.as_ref(), at), None);
        // A newer target failing environmentally starts its own count.
        let mut p = PlanState::default();
        failing(&mut p);
        note_failure(
            &mut p,
            "bbbbbbbb22",
            "try again later: marmot unreachable",
            t0,
        );
        assert_eq!(retry_alert(p.retry.as_ref(), at), None);
    }

    #[test]
    fn retry_shows_in_status_lines_shape() {
        assert_eq!(backoff_ms(0), 0);
        assert_eq!(backoff_ms(4), 1_200_000);
        assert_eq!(backoff_ms(5), 3_600_000);
    }

    #[test]
    fn drain_line_names_the_target_deadline_and_follower() {
        let l = drain_line("b3ce8878aaaa", 0, Some("2341d6bdbbbb"));
        assert!(
            l.starts_with("taking over b3ce8878 when the drain ends at "),
            "{l}"
        );
        assert!(l.ends_with("; 2341d6bd follows"), "{l}");
        assert!(!drain_line("b3ce8878aaaa", 0, None).contains("follows"));
        assert!(!drain_line("b3ce8878aaaa", 0, Some("b3ce8878aaaa")).contains("follows"));
    }

    #[test]
    fn a_newer_pending_keeps_the_first_since() {
        let mk = |t: &str, since| Pending {
            target: t.into(),
            priority: Priority::Normal,
            reasons: vec![],
            since_ms: since,
            waiting_for: String::new(),
            latest_ms: 0,
        };
        let m = merge(Some(&mk("a", 10)), mk("b", 99));
        assert_eq!((m.target.as_str(), m.since_ms), ("b", 10));
    }

    fn rules() -> Rules {
        Rules::resolve(&AutoCfg::default(), None)
    }
    fn files(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn paths_classify() {
        let r = rules();
        assert_eq!(
            classify_paths(&files(&["crates/daemon/src/x.rs"]), &r),
            Priority::Normal
        );
        assert_eq!(
            classify_paths(&files(&["Cargo.lock"]), &r),
            Priority::Normal
        );
        assert_eq!(
            classify_paths(&files(&["crates/cli/src/main.rs", "tests/a.sh"]), &r),
            Priority::OffPeak
        );
        assert_eq!(
            classify_paths(&files(&["README.md", "docs/a.md", "clients/x/y.swift"]), &r),
            Priority::None
        );
        // One daemon file among low ones makes the whole range normal: the low ones ride along.
        assert_eq!(
            classify_paths(&files(&["crates/cli/a.rs", "crates/daemon/b.rs"]), &r),
            Priority::Normal
        );
    }

    #[test]
    fn owner_rules_win_over_the_repository() {
        let repo = "none = [\"a/\"]\nlow = [\"b/\"]\n";
        let c = AutoCfg::default();
        let r = Rules::resolve(&c, Some(repo));
        assert_eq!(classify_paths(&files(&["a/x"]), &r), Priority::None);
        assert_eq!(classify_paths(&files(&["b/x"]), &r), Priority::OffPeak);
        let owner = AutoCfg {
            none: Some(vec!["b/".into()]),
            ..AutoCfg::default()
        };
        let r = Rules::resolve(&owner, Some(repo));
        assert_eq!(classify_paths(&files(&["b/x"]), &r), Priority::None);
        // The repository's `low` still applies where the owner said nothing.
        assert_eq!(
            classify_paths(&files(&["b/x", "a/x"]), &r),
            Priority::Normal
        );
    }

    #[test]
    fn urgency_comes_from_what_landed() {
        let mut u = Urgency {
            landed: vec![5, 6],
            ..Default::default()
        };
        assert_eq!(urgent_reason(&u), None);
        u.urgent_tasks.insert(6);
        assert!(urgent_reason(&u).unwrap().contains("#6"));
        let u2 = Urgency {
            landed: vec![5],
            fix_tasks: [5].into(),
            ..Default::default()
        };
        assert!(urgent_reason(&u2).unwrap().contains("fixes"));
        let u3 = Urgency {
            landed: vec![5],
            marked: [5].into(),
            ..Default::default()
        };
        assert!(urgent_reason(&u3).unwrap().contains("owner"));
        // No commit-message source: a range with nothing from the owner or the daemon is not urgent.
        let u4 = Urgency {
            landed: vec![5],
            ..Default::default()
        };
        assert_eq!(urgent_reason(&u4), None);
    }

    /// A range of merged tasks #5 (a fix) and #6 (urgent), each with the files of its merge.
    fn landed_merges(fix: &[&str], urgent: &[&str]) -> Urgency {
        let merges = [(5, files(fix)), (6, files(urgent))];
        Urgency {
            landed: vec![5, 6],
            fix_tasks: [5].into(),
            urgent_tasks: [6].into(),
            runtime: runtime_files(&merges, &rules()),
            ..Default::default()
        }
    }

    #[test]
    fn a_test_only_fix_does_not_make_the_range_urgent() {
        let u = landed_merges(
            &["crates/daemon/tests/it/a.rs", "scripts/exit/s1.sh"],
            &["docs/a.md", "crates/cli/src/main.rs"],
        );
        assert_eq!(urgent_reason(&u), None);
    }

    #[test]
    fn a_fix_that_changes_daemon_source_makes_the_range_urgent() {
        let u = landed_merges(
            &["crates/daemon/tests/it/a.rs", "crates/daemon/src/b.rs"],
            &["docs/a.md"],
        );
        let why = urgent_reason(&u).unwrap();
        assert_eq!(
            why,
            "#5 fixes a red base or a landing freeze and changes crates/daemon/src/b.rs"
        );
        // An urgent task by its own merge, not by the fix beside it.
        let u = landed_merges(&["docs/a.md"], &["Cargo.lock"]);
        assert_eq!(
            urgent_reason(&u).unwrap(),
            "urgent task #6 landed and changes Cargo.lock"
        );
    }

    #[test]
    fn an_owner_mark_and_a_refused_configuration_stay_urgent() {
        let mut u = landed_merges(&["docs/a.md"], &["docs/b.md"]);
        u.marked = [5].into();
        assert!(urgent_reason(&u).unwrap().contains("owner marked #5"));
        u.config_refused = Some("unknown key".into());
        assert_eq!(urgent_reason(&u).unwrap(), config_reason("unknown key"));
    }

    #[test]
    fn the_default_rules_weigh_tests_and_exit_scripts_below_normal() {
        let r = rules();
        let w = |p: &str| classify_paths(&files(&[p]), &r);
        assert_eq!(w("crates/daemon/tests/it/a.rs"), Priority::OffPeak);
        assert_eq!(w("crates/store/tests/migration_lock.rs"), Priority::OffPeak);
        assert_eq!(w("scripts/exit/s1.sh"), Priority::None);
        assert_eq!(w("docs/stages/s1.md"), Priority::None);
        assert_eq!(w("crates/daemon/src/tests/a.rs"), Priority::Normal);
    }

    #[test]
    fn a_refused_base_config_with_a_newer_build_holds_and_is_urgent() {
        let f = HoldFacts {
            is_self: true,
            running: Some("6d3b6553aaaa".into()),
            newer: Some("f57eac712bbb".into()),
        };
        let text = config_hold("unknown key `resolve`", &f).unwrap();
        assert!(text.contains("unknown key `resolve`") && text.contains("6d3b6553"));
        assert!(text.contains("f57eac71"));
        let u = Urgency {
            config_refused: Some("unknown key `resolve`".into()),
            ..Default::default()
        };
        assert!(urgent_reason(&u).unwrap().contains("unknown key `resolve`"));
    }

    #[test]
    fn a_refused_config_for_self_holds_without_a_newer_build() {
        let f = HoldFacts {
            is_self: true,
            running: Some("6d3b6553".into()),
            newer: None,
        };
        let text = config_hold("unknown rung \"fix\"", &f).unwrap();
        assert!(text.contains("unknown rung \"fix\"") && text.contains("6d3b6553"));
        // Without a known running commit the self project is held all the same (#2852).
        let h = HoldFacts {
            is_self: true,
            running: None,
            newer: None,
        };
        let held = config_hold("unknown rung \"fix\"", &h).unwrap();
        assert!(held.contains("unknown rung \"fix\""), "{held}");
        assert!(
            held.contains("landing is held until a build that reads it is running"),
            "{held}"
        );
        let g = HoldFacts {
            is_self: false,
            running: Some("6d3b6553".into()),
            newer: Some("f57eac71".into()),
        };
        assert_eq!(config_hold("x", &g), None);
    }

    #[test]
    fn a_readable_config_is_not_urgent() {
        assert_eq!(urgent_reason(&Urgency::default()), None);
    }

    #[test]
    fn task_ids_are_read_from_merge_subjects() {
        let log = "Merge branch 'mason/mason/t975'\nMerge remote-tracking branch 'origin/develop' into claude/fix-1025\nMerge branch 'mason/star/t1058'\nRegenerate the README status block";
        assert_eq!(task_ids_in(log), vec![975, 1058]);
    }

    fn input(priority: Priority, cost: Cost) -> DecideInput {
        DecideInput {
            priority,
            now_ms: 1_000_000,
            since_ms: 1_000_000,
            cost,
            minute: 12 * 60,
            quiet: false,
            last_takeover_ms: None,
            min_gap_s: 7200,
            ..Default::default()
        }
    }
    fn check_without_call() -> Cost {
        Cost {
            checks_no_replay: 1,
            ..Default::default()
        }
    }

    #[test]
    fn normal_waits_for_a_cheap_moment_or_its_longest_wait() {
        let c = AutoCfg::default();
        let busy = input(Priority::Normal, check_without_call());
        match decide(&c, &busy) {
            Verdict::Wait {
                for_what,
                latest_ms,
            } => {
                assert!(for_what.contains("1 check would start over"));
                assert_eq!(latest_ms, 1_000_000 + c.normal_max_wait_s * 1000);
            }
            v => panic!("{v:?}"),
        }
        // The check ends.
        assert!(matches!(
            decide(&c, &input(Priority::Normal, Cost::default())),
            Verdict::Go(_)
        ));
        // Or the longest wait runs out.
        let late = DecideInput {
            now_ms: 1_000_000 + c.normal_max_wait_s * 1000,
            ..busy.clone()
        };
        assert!(matches!(decide(&c, &late), Verdict::Go(_)));
        // Never in the middle of an exclusive request, even past the longest wait.
        let excl = DecideInput {
            cost: Cost {
                exclusive: true,
                ..Default::default()
            },
            ..late
        };
        assert!(matches!(decide(&c, &excl), Verdict::Wait { .. }));
    }

    #[test]
    fn urgent_goes_at_once_and_none_never() {
        let c = AutoCfg::default();
        let cost = Cost {
            checks_no_replay: 3,
            test_steps: 2,
            batches: 1,
            ledger_reruns: 0,
            exclusive: false,
            ..Default::default()
        };
        assert_eq!(
            decide(&c, &input(Priority::Urgent, cost.clone())),
            Verdict::Go("urgent".into())
        );
        assert_eq!(decide(&c, &input(Priority::None, cost)), Verdict::Never);
    }

    #[test]
    fn off_peak_waits_for_the_window_or_a_quiet_machine() {
        let c = AutoCfg::default();
        let noon = input(Priority::OffPeak, Cost::default());
        match decide(&c, &noon) {
            Verdict::Wait { latest_ms, .. } => {
                // 12:00 to 01:00 is 13 hours.
                assert_eq!(latest_ms, 1_000_000 + 13 * 3_600_000);
            }
            v => panic!("{v:?}"),
        }
        let night = DecideInput {
            minute: 2 * 60,
            ..noon.clone()
        };
        assert!(matches!(decide(&c, &night), Verdict::Go(_)));
        let quiet = DecideInput {
            quiet: true,
            ..noon
        };
        assert!(matches!(decide(&c, &quiet), Verdict::Go(_)));
        // A running scheduled suite: a quiet machine is not enough, and inside the gap a
        // takeover does not go on a zero cost, in the window or out of it.
        let nightly = DecideInput {
            cost: scheduled(),
            ..quiet
        };
        assert!(matches!(decide(&c, &nightly), Verdict::Wait { .. }));
        for minute in [12 * 60, 2 * 60] {
            let i = DecideInput {
                minute,
                ..gap_input(Priority::OffPeak, scheduled(), 30)
            };
            assert!(matches!(decide(&c, &i), Verdict::Wait { .. }), "{minute}");
        }
    }

    fn scheduled() -> Cost {
        Cost {
            scheduled_suites: 1,
            scheduled_left_ms: Some(40 * 60_000),
            ..Default::default()
        }
    }

    #[test]
    fn a_running_scheduled_suite_is_a_cost_and_a_normal_update_waits_for_it() {
        let c = AutoCfg::default();
        assert_eq!(scheduled().total(), 1);
        // Inside the gap and settled, where a zero cost would go.
        let busy = gap_input(Priority::Normal, scheduled(), 30);
        match decide(&c, &busy) {
            Verdict::Wait { for_what, .. } => assert!(for_what.starts_with("the gap:")),
            v => panic!("{v:?}"),
        }
        // Past the gap it waits as it does for a test step.
        match decide(&c, &input(Priority::Normal, scheduled())) {
            Verdict::Wait { for_what, .. } => assert_eq!(
                for_what,
                "1 scheduled test run is running (about 40 min left)"
            ),
            v => panic!("{v:?}"),
        }
        assert!(matches!(
            decide(&c, &gap_input(Priority::Normal, Cost::default(), 30)),
            Verdict::Go(_)
        ));
    }

    #[test]
    fn an_urgent_update_does_not_wait_for_a_scheduled_suite() {
        let c = AutoCfg::default();
        for i in [
            input(Priority::Urgent, scheduled()),
            gap_input(Priority::Urgent, scheduled(), 30),
        ] {
            assert_eq!(decide(&c, &i), Verdict::Go("urgent".into()));
        }
    }

    fn gap_input(priority: Priority, cost: Cost, since_last_min: u64) -> DecideInput {
        let base = input(priority, cost);
        DecideInput {
            now_ms: 100_000_000,
            last_takeover_ms: Some(100_000_000 - since_last_min * 60_000),
            ..base
        }
    }

    #[test]
    fn a_normal_update_inside_the_gap_waits_for_its_end() {
        let c = AutoCfg::default();
        let i = gap_input(Priority::Normal, check_without_call(), 41);
        let end = 100_000_000 + 79 * 60_000;
        match decide(&c, &i) {
            Verdict::Wait {
                for_what,
                latest_ms,
            } => {
                assert_eq!(latest_ms, end);
                assert!(
                    for_what.starts_with("the gap: last takeover 41 min ago"),
                    "{for_what}"
                );
            }
            v => panic!("{v:?}"),
        }
        // Nothing to interrupt: it goes.
        let i = gap_input(Priority::Normal, Cost::default(), 41);
        assert!(matches!(decide(&c, &i), Verdict::Go(_)));
        // Past the gap, as before.
        let i = gap_input(Priority::Normal, Cost::default(), 121);
        assert!(matches!(decide(&c, &i), Verdict::Go(_)));
    }

    #[test]
    fn zero_cost_right_after_a_takeover_still_waits_for_the_gap() {
        let c = AutoCfg::default();
        // 2 min after the takeover, nothing resumed yet: cost 0 proves nothing.
        let i = gap_input(Priority::Normal, Cost::default(), 2);
        assert!(
            matches!(decide(&c, &i), Verdict::Wait { latest_ms, .. } if latest_ms == 100_000_000 + 118 * 60_000)
        );
        // Off-peak window and a quiet machine wait too.
        let i = DecideInput {
            minute: 2 * 60,
            quiet: true,
            ..gap_input(Priority::OffPeak, Cost::default(), 2)
        };
        assert!(matches!(decide(&c, &i), Verdict::Wait { .. }));
        // Past the settle time with cost 0: as today.
        let i = gap_input(Priority::Normal, Cost::default(), 16);
        assert!(matches!(decide(&c, &i), Verdict::Go(_)));
    }

    #[test]
    fn a_range_changing_only_exit_scripts_weighs_nothing() {
        let r = Rules::resolve(&AutoCfg::default(), None);
        let f = |p: &str| vec![p.to_string()];
        assert_eq!(classify_paths(&f("scripts/exit/s1.sh"), &r), Priority::None);
        assert_eq!(classify_paths(&f("scripts/run.sh"), &r), Priority::OffPeak);
    }

    #[test]
    fn an_urgent_update_keeps_the_gap_too() {
        let c = AutoCfg::default();
        let i = gap_input(Priority::Urgent, check_without_call(), 180);
        assert!(matches!(decide(&c, &i), Verdict::Go(_)));
        let i = gap_input(Priority::Urgent, check_without_call(), 60);
        assert!(
            matches!(decide(&c, &i), Verdict::Wait { latest_ms, .. } if latest_ms == 100_000_000 + 60 * 60_000)
        );
        let i = gap_input(Priority::Urgent, Cost::default(), 60);
        assert!(matches!(decide(&c, &i), Verdict::Go(_)));
        let zero = AutoCfg {
            urgent_min_gap_s: Some(0),
            ..AutoCfg::default()
        };
        let i = gap_input(Priority::Urgent, check_without_call(), 1);
        assert!(matches!(decide(&zero, &i), Verdict::Go(_)));
    }

    #[test]
    fn a_newer_target_keeps_the_earlier_wait() {
        let mk = |t: &str, since| Pending {
            target: t.into(),
            priority: Priority::Urgent,
            reasons: vec![],
            since_ms: since,
            waiting_for: String::new(),
            latest_ms: 0,
        };
        let m = merge(Some(&mk("a", 5)), mk("b", 9));
        assert_eq!((m.target.as_str(), m.since_ms), ("b", 5));
    }

    #[test]
    fn the_urgent_gap_config_parses() {
        let p = |t: &str| AutoCfg::from_doc(&t.parse::<toml_edit::DocumentMut>().unwrap());
        assert_eq!(p("[auto]\n").urgent_min_gap_s, None);
        assert_eq!(
            p("[auto]\nurgent_min_gap_s = 0\n").urgent_min_gap_s,
            Some(0)
        );
        assert_eq!(
            p("[auto]\nurgent_min_gap_s = 900\n").urgent_min_gap_s,
            Some(900)
        );
    }

    #[test]
    fn windows_cross_midnight() {
        let w = parse_window("22:00-04:00").unwrap();
        assert!(in_window(w, 23 * 60));
        assert!(in_window(w, 3 * 60));
        assert!(!in_window(w, 12 * 60));
        assert_eq!(minutes_to_window(w, 21 * 60), 60);
        assert_eq!(parse_window("nonsense"), None);
    }

    fn pend(target: &str, p: Priority, why: &str, since: u64) -> Pending {
        Pending {
            target: target.into(),
            priority: p,
            reasons: vec![why.into()],
            since_ms: since,
            waiting_for: String::new(),
            latest_ms: 0,
        }
    }

    #[test]
    fn a_newer_build_replaces_a_waiting_one_and_keeps_the_higher_priority() {
        let old = pend("aaa", Priority::Urgent, "urgent task #1 landed", 10);
        let new = pend(
            "bbb",
            Priority::OffPeak,
            "only low-impact parts changed",
            50,
        );
        let m = merge(Some(&old), new);
        assert_eq!(m.target, "bbb");
        assert_eq!(m.priority, Priority::Urgent);
        assert_eq!(m.reasons.len(), 2);
        assert_eq!(m.since_ms, 10);
        let m2 = merge(
            Some(&pend("a", Priority::OffPeak, "x", 5)),
            pend("b", Priority::Normal, "y", 9),
        );
        assert_eq!(m2.priority, Priority::Normal);
        assert_eq!(merge(None, pend("c", Priority::Normal, "z", 1)).target, "c");
    }

    #[test]
    fn marks_round_trip() {
        let dir = std::env::temp_dir().join(format!("mason-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        mark_task(&dir, 7, true).unwrap();
        mark_task(&dir, 9, true).unwrap();
        mark_task(&dir, 7, false).unwrap();
        assert_eq!(marked_tasks(&dir), [9].into());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guards_count_checks_without_a_call_id() {
        // Its own counters: other tests of this process run checks too.
        let f: &'static InFlight = Box::leak(Box::new(InFlight::new()));
        let counts = || {
            (
                f.checks_no_replay.load(Ordering::SeqCst),
                f.test_steps.load(Ordering::SeqCst),
            )
        };
        let a = f.check(false);
        let b = f.check(true);
        let s = f.test_step();
        assert_eq!(counts(), (1, 1));
        drop((a, b, s));
        assert_eq!(counts(), (0, 0));
    }

    #[test]
    fn auto_config_reads_the_table() {
        let doc: toml_edit::DocumentMut =
            "[auto]\nenabled = true\nnormal_max_wait_s = 60\noffpeak = \"02:00-03:00\"\ncost_max = 2\nnone = [\"x/\"]\n"
                .parse()
                .unwrap();
        let c = AutoCfg::from_doc(&doc);
        assert!(c.enabled);
        assert_eq!(c.normal_max_wait_s, 60);
        assert_eq!(c.offpeak, Some((120, 180)));
        assert_eq!(c.cost_max, 2);
        assert_eq!(c.none, Some(vec!["x/".to_string()]));
        // Nothing is switched on by silence: no `[auto]`, or one without `enabled`.
        assert!(!AutoCfg::from_doc(&"".parse().unwrap()).enabled);
        assert!(!AutoCfg::from_doc(&"[auto]\ncost_max = 1\n".parse().unwrap()).enabled);
    }

    fn facts(paths: &[&str], reasons: &[&str], p: Priority) -> RangeFacts {
        RangeFacts {
            running: "41f574816aaa".into(),
            target: "61d8a179abbb".into(),
            priority: p,
            reasons: reasons.iter().map(|s| s.to_string()).collect(),
            commits: 100,
            files: files(paths),
            ..Default::default()
        }
    }

    #[test]
    fn advice_follows_the_changed_paths() {
        let r = rules();
        let a = AutoCfg::default();
        for (paths, want) in [
            (vec!["docs/a.md", "clients/x.swift"], "none"),
            (vec!["crates/cli/src/main.rs"], "wait"),
            (vec!["crates/daemon/src/landing.rs"], "soon"),
        ] {
            let p = classify_paths(&files(&paths), &r);
            let adv = render_advice(&facts(&paths, &["why"], p), &a, "", 0);
            assert_eq!(adv.advice, want, "{paths:?}");
        }
        let adv = render_advice(
            &facts(
                &["crates/daemon/src/a.rs"],
                &["the owner marked #7 urgent for updates"],
                Priority::Urgent,
            ),
            &a,
            "",
            0,
        );
        assert_eq!(adv.advice, "now");
        assert!(adv
            .why
            .contains("Update now because the owner marked #7 urgent for updates"));
        assert!(adv.headline.starts_with("Update now:"));
    }

    #[test]
    fn a_later_normal_range_keeps_the_urgent_advice() {
        let old = Pending {
            target: "a".into(),
            priority: Priority::Urgent,
            reasons: vec!["urgent task #5 landed".into()],
            since_ms: 1,
            waiting_for: String::new(),
            latest_ms: 0,
        };
        let new = Pending {
            target: "b".into(),
            priority: Priority::Normal,
            reasons: vec!["daemon code changed".into()],
            since_ms: 2,
            waiting_for: String::new(),
            latest_ms: 0,
        };
        let m = merge(Some(&old), new);
        assert_eq!(advice_name(m.priority), "now");
        assert!(m.reasons.contains(&"urgent task #5 landed".to_string()));
    }

    #[test]
    fn the_why_names_tasks_schemas_and_failures() {
        let mut f = facts(
            &["crates/daemon/src/a.rs", "schemas/mason.proto"],
            &["daemon code changed"],
            Priority::Normal,
        );
        f.behaviour = vec![(1528, "A cancelled run starts no agent".into())];
        let adv = render_advice(&f, &AutoCfg::default(), "1 check would start over", 0);
        assert!(adv.why.contains("#1528 A cancelled run starts no agent"));
        assert!(adv.why.contains("schemas/ changed"));
        assert!(adv.why.contains("1 check would start over"));
        assert!(adv.why.contains("in the crates daemon"));
        let g = facts(&["crates/daemon/src/a.rs"], &["x"], Priority::Normal);
        assert!(render_advice(&g, &AutoCfg::default(), "", 0)
            .why
            .contains("schemas/ and crates/store did not change"));
        let bad = RangeFacts {
            error: Some("git failed".into()),
            ..Default::default()
        };
        let adv = render_advice(&bad, &AutoCfg::default(), "", 0);
        assert!(adv.why.contains("Could not read the range"));
        assert_eq!(adv.advice, "soon");
    }

    #[test]
    fn the_cycle_is_empty_when_auto_is_off() {
        let f = facts(&["crates/daemon/src/a.rs"], &["x"], Priority::Normal);
        let off = render_advice(&f, &AutoCfg::default(), "", 0);
        assert_eq!(off.next_cycle, "");
        assert!(off
            .headline
            .contains("no regular update cycle: updates only when you press Update"));
        assert!(off.why.contains("enabled = true"));
        let on = AutoCfg {
            enabled: true,
            ..AutoCfg::default()
        };
        let adv = render_advice(&f, &on, "", 22 * 60);
        assert_eq!(adv.next_cycle, "01:00 (in 3 h 0 min)");
        assert!(adv.why.contains("a normal update waits at most 4 h"));
        assert!(next_cycle(&on, 2 * 60).starts_with("now"));
    }

    #[test]
    fn landed_tasks_come_from_merge_commits_with_their_files() {
        let log = "@@Merge branch 'develop' into mason/mason/t7\n\ny.rs\n@@Merge branch 'mason/mason/t1499'\n\ncrates/daemon/src/a.rs\n@@Merge remote-tracking branch 'origin/develop' into mason/mason/t1499\n\nx.rs\n@@Fix a thing\n\ndocs/b.md\n";
        assert_eq!(
            parse_landed(log),
            vec![(1499, vec!["crates/daemon/src/a.rs".to_string()])]
        );
    }
}
