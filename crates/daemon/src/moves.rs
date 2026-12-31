// SPDX-License-Identifier: GPL-3.0-or-later

//! A session waiting at a provider limit, and moving it to another account (task 1645).
//!
//! When a running session hits a usage limit the account is held (`holds`), the session's slot
//! goes back and the step waits for the reset, then resumes with a note. This module keeps what
//! the owner sees of that wait (`waiting for <account> limit, expected about <time>`, or `time
//! unknown`), and the one action that does not wait: `mason task move <id> [--to <account>]`
//! (`POST /tasks/{id}/move`) ends the wait and starts the step again, in a fresh session, on the
//! account the proxy picks (or the one named), in the same worktree. A provider's session id
//! cannot be resumed by another provider, so the new session is told what happened in a
//! handoff note instead, cut to the bounds below.
//!
//! The same happens by itself, in every routing mode, as soon as another account accepts
//! (decision 4334): a session that hit its limit, a step about to start and a recovered session
//! alike, whether the account is held for a limit, overage, credits, budget, credentials or by
//! the owner. It stays when the reset is known and under 5 minutes away, and on an outage it
//! moves only after 2 minutes. `[llm] move_after = "30m"` in `daemon.toml` replaces all of that
//! with a wait of that long (5 minutes at most when the provider gave no reset time); a pause
//! still moves a step with no session at once. Waiting sessions move in the order the queue
//! ranks them, a move asked for counts as a session taken on the target, and the automatic move
//! keeps the project's pin, account and agent list and tier floor and never goes to an account
//! whose next session costs extra. A session that holds a slot is left alone until its provider
//! refuses it. A second develop attempt waits on its own account, and nothing moves back when
//! the first account opens again.
//!
//! The activity is kept here, beside the task's `Waiting` activity (whose text stays the hold's
//! own sentence), not as a new `Activity` variant: it is shown by `views::why_waiting`, `mason
//! task show` (`waiting_for_provider`) and the monitors that read them.
//!
//! The pure parts (the sentence, the choice of account, the note) are tested without a daemon.

use crate::daemon::{now_ms, Daemon};
use crate::providers::Account;
use crate::proxy::{AccountState, Choice, Request};
use mason_core::TaskId;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often, at most, the waiting steps run the periodic pass.
const PASS_EVERY: Duration = Duration::from_millis(400);

/// The task text in the handoff note is cut to this many characters.
pub const BODY_MAX: usize = 3000;
/// The step's plan, if one was submitted.
pub const PLAN_MAX: usize = 3000;
/// The diff against the base, committed and uncommitted.
pub const DIFF_MAX: usize = 12000;
/// How many of the earlier session's last messages the note carries, and the cut of each.
pub const MESSAGES_KEPT: usize = 5;
pub const MESSAGE_MAX: usize = 1500;
/// How many lines of the last progress reports (the message and the todo list).
pub const PROGRESS_LINES: usize = 12;

/// Where a session waits and for how long it is expected to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderWait {
    pub account: String,
    /// When the limit is expected to pass; `None` when the provider gave no reset we can read.
    pub until_ms: Option<u64>,
    pub reason: String,
    /// The hold's kind (see [`crate::holds`]).
    pub kind: String,
    pub since_ms: u64,
}

impl ProviderWait {
    /// "waiting for claude limit, expected about Tue 09:00 (in 2 h)" or "..., time unknown".
    pub fn text(&self, now_ms: u64) -> String {
        match self.until_ms {
            Some(u) if u > now_ms => format!(
                "waiting for {} limit, expected about {} (in {})",
                self.account,
                crate::holds::when(u / 1000),
                mason_core::usage_text::span(u / 1000 - now_ms / 1000)
            ),
            Some(_) => format!("waiting for {} limit, reset due", self.account),
            None => format!("waiting for {} limit, time unknown", self.account),
        }
    }

    pub fn json(&self, now_ms: u64) -> serde_json::Value {
        serde_json::json!({
            "account": self.account,
            "until_ms": self.until_ms,
            "reason": self.reason,
            "since_ms": self.since_ms,
            "text": self.text(now_ms),
        })
    }
}

struct Entry {
    wait: ProviderWait,
    /// A move was asked for: the account to start on.
    moving: Option<String>,
    /// Does a pause move it at once, whatever `move_after` says? Not a recovered session.
    pause_moves: bool,
}

#[derive(Default)]
struct Inner {
    waits: HashMap<u64, Entry>,
    /// The last messages of each task's running session, newest last.
    texts: HashMap<u64, VecDeque<String>>,
}

/// The sessions waiting at a limit, by task.
#[derive(Default)]
pub struct Waits {
    inner: Mutex<Inner>,
    /// Held while a move is chosen and asked for, so two cannot take the same free session.
    deciding: Mutex<()>,
    /// When a waiting step last ran the periodic pass (see [`Waits::beat`]).
    beat: Mutex<Option<Instant>>,
}

impl Waits {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Is it time for a waiting step to run [`auto`] again? One pass covers every waiting
    /// session, so the steps that wait share one beat rather than each running its own.
    pub fn beat(&self) -> bool {
        let mut at = self.beat.lock().unwrap_or_else(|e| e.into_inner());
        if at.is_some_and(|t| t.elapsed() < PASS_EVERY) {
            return false;
        }
        *at = Some(Instant::now());
        true
    }

    fn decide(&self) -> std::sync::MutexGuard<'_, ()> {
        self.deciding.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn begin(&self, task: u64, wait: ProviderWait) {
        self.lock().waits.insert(
            task,
            Entry {
                wait,
                moving: None,
                pause_moves: true,
            },
        );
    }

    /// The hold a waiting task waits on has changed: show the new one. The wait keeps its
    /// start, its `pause_moves` and any move already asked for.
    pub fn refresh(&self, task: u64, reason: String, kind: String, until_ms: Option<u64>) {
        if let Some(e) = self.lock().waits.get_mut(&task) {
            e.wait.reason = reason;
            e.wait.kind = kind;
            e.wait.until_ms = until_ms;
        }
    }

    /// Say whether a pause moves the waiting task at once (see [`auto`]).
    pub fn set_pause_moves(&self, task: u64, on: bool) {
        if let Some(e) = self.lock().waits.get_mut(&task) {
            e.pause_moves = on;
        }
    }

    /// The tasks asked to move to `account` that have not started there yet.
    pub fn moving_to(&self, account: &str) -> HashSet<u64> {
        self.lock()
            .waits
            .iter()
            .filter(|(_, e)| e.moving.as_deref() == Some(account))
            .map(|(t, _)| *t)
            .collect()
    }

    /// The waiting tasks with no move asked for: task, wait, `pause_moves`.
    fn unasked(&self) -> Vec<(u64, ProviderWait, bool)> {
        self.lock()
            .waits
            .iter()
            .filter(|(_, e)| e.moving.is_none())
            .map(|(t, e)| (*t, e.wait.clone(), e.pause_moves))
            .collect()
    }

    pub fn end(&self, task: u64) {
        self.lock().waits.remove(&task);
    }

    /// Every task waiting at an account's gate: task, wait.
    pub fn all(&self) -> Vec<(u64, ProviderWait)> {
        let mut v: Vec<_> = self
            .lock()
            .waits
            .iter()
            .map(|(t, e)| (*t, e.wait.clone()))
            .collect();
        v.sort_by_key(|(t, w)| (w.since_ms, *t));
        v
    }

    pub fn get(&self, task: u64) -> Option<ProviderWait> {
        self.lock().waits.get(&task).map(|e| e.wait.clone())
    }

    /// Ask for the move; `false` when the task is not waiting.
    pub fn request(&self, task: u64, to: &str) -> bool {
        match self.lock().waits.get_mut(&task) {
            Some(e) => {
                e.moving = Some(to.to_string());
                true
            }
            None => false,
        }
    }

    /// The account a requested move starts on.
    pub fn moving(&self, task: u64) -> Option<String> {
        self.lock().waits.get(&task).and_then(|e| e.moving.clone())
    }

    /// Keep a message of the running session (the last [`MESSAGES_KEPT`]).
    pub fn note_text(&self, task: u64, text: &str) {
        let mut g = self.lock();
        let q = g.texts.entry(task).or_default();
        q.push_back(text.to_string());
        while q.len() > MESSAGES_KEPT {
            q.pop_front();
        }
    }

    pub fn take_texts(&self, task: u64) -> Vec<String> {
        self.lock()
            .texts
            .remove(&task)
            .map(Vec::from)
            .unwrap_or_default()
    }

    /// The task's job is over.
    pub fn forget(&self, task: u64) {
        let mut g = self.lock();
        g.waits.remove(&task);
        g.texts.remove(&task);
    }
}

// ---- pure parts ----

/// The account a session waiting on `from` may start on: `to` if named, else the proxy's pick
/// among the others. `Err` says why there is none, naming each account's reason.
///
/// `force` is the owner's own Move: it sets aside the project's pin, its account list and its
/// agent list (decision 2907), so every configured account can accept. Unforced (the automatic
/// move) an unattended move never leaves what the owner set. The owner's move also ignores
/// pacing; an unforced one goes to a paced account only as [`crate::proxy::select`] allows.
pub fn pick(
    accounts: &[Account],
    states: &BTreeMap<String, AccountState>,
    req: &Request,
    from: &str,
    to: Option<&str>,
    force: bool,
) -> Result<String, String> {
    let mut req = req.clone();
    // A provider's session cannot be resumed elsewhere, so nothing ties the step to `from`.
    req.resume_on = None;
    if force {
        req.pin = None;
        req.allowed = vec![];
        let mut every: Vec<crate::config::Provider> = vec![];
        for a in accounts {
            if !every.contains(&a.adapter) {
                every.push(a.adapter);
            }
        }
        req.adapters = every;
    }
    let mut states = states.clone();
    if force {
        states.values_mut().for_each(|s| s.paced = None);
    } else {
        // Unattended, a move never starts a session that costs extra, whatever the policy.
        states
            .values_mut()
            .filter(|s| s.extra)
            .for_each(|s| s.paused = Some("its next session costs extra".into()));
    }
    if let Some(to) = to {
        if to == from {
            return Err(format!("it already waits on {to}"));
        }
        if !accounts.iter().any(|a| a.name == to) {
            return Err(format!("there is no account {to}"));
        }
        req.pin = Some(to.to_string());
        req.allowed = vec![];
    }
    states.entry(from.to_string()).or_default().held =
        Some(format!("the session waits at its limit ({from})"));
    match crate::proxy::select(accounts, &states, &req) {
        Choice::Use { account, .. } => Ok(account),
        Choice::Wait { skipped } => {
            let others: Vec<(String, String)> =
                skipped.into_iter().filter(|(a, _)| a != from).collect();
            Err(format!(
                "no other account is accepting a session now ({})",
                crate::proxy::skipped_text(&others)
            ))
        }
    }
}

/// What a move to `to` (an account of `to_adapter`) leaves of the project's own routing: its
/// pin, its account list, its agent list. `None` when the account fits all of them.
pub fn left_text(req: &Request, to: &str, to_adapter: crate::config::Provider) -> Option<String> {
    let mut parts = vec![];
    if let Some(p) = &req.pin {
        if p != to {
            parts.push(format!("the project is pinned to {p}"));
        }
    } else if !req.allowed.is_empty() && !req.allowed.iter().any(|a| a == to) {
        parts.push(format!(
            "the project's accounts are {}",
            req.allowed.join(", ")
        ));
    }
    if !req.allows(to_adapter) {
        let want: Vec<&str> = req.adapter_list().iter().map(|p| p.name()).collect();
        parts.push(format!("the project's agent list is {}", want.join(", ")));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

/// Is a wait that began at `since_ms` due for an automatic move at `now_ms`?
pub fn auto_due(since_ms: u64, move_after_ms: Option<u64>, now_ms: u64) -> bool {
    move_after_ms.is_some_and(|m| now_ms >= since_ms.saturating_add(m))
}

/// How long a wait with no reset time sits before it moves, at most: with no end in sight there
/// is nothing to wait for.
pub const UNKNOWN_RESET_MOVE_AFTER_MS: u64 = 5 * 60 * 1000;

/// With `move_after` unset, a session whose known reset is nearer than this stays.
pub const NEAR_RESET_STAYS_MS: u64 = 5 * 60 * 1000;

/// With `move_after` unset, a wait on an outage moves only after this long: a short blip does
/// not restart every session.
pub const OUTAGE_MOVE_AFTER_MS: u64 = 2 * 60 * 1000;

/// Is `wait` due for an automatic move at `now_ms`? With `move_after` set: as [`auto_due`], but
/// a wait whose reset time is unknown moves after `min(move_after, 5 min)`. Unset: at once,
/// except near a known reset ([`NEAR_RESET_STAYS_MS`]) and early in an outage
/// ([`OUTAGE_MOVE_AFTER_MS`]).
pub fn auto_due_for(wait: &ProviderWait, move_after_ms: Option<u64>, now_ms: u64) -> bool {
    if let Some(m) = move_after_ms {
        let span = match wait.until_ms {
            Some(_) => m,
            None => m.min(UNKNOWN_RESET_MOVE_AFTER_MS),
        };
        return auto_due(wait.since_ms, Some(span), now_ms);
    }
    if wait
        .until_ms
        .is_some_and(|u| u < now_ms.saturating_add(NEAR_RESET_STAYS_MS))
    {
        return false;
    }
    wait.kind != "outage" || auto_due(wait.since_ms, Some(OUTAGE_MOVE_AFTER_MS), now_ms)
}

/// `text` cut to `max` characters, with a mark when it was cut.
pub fn cut(text: &str, max: usize) -> String {
    let t = text.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut out: String = t.chars().take(max).collect();
    out.push_str("\n[cut]");
    out
}

/// What the new session is told. The bounds are the constants above; the whole note is at most
/// about 25 000 characters.
pub struct Handoff<'a> {
    pub from: &'a str,
    pub to: &'a str,
    /// Why `from` could not take more work.
    pub why: &'a str,
    pub task: u64,
    pub title: &'a str,
    pub body: &'a str,
    pub plan: Option<&'a str>,
    pub diff: &'a str,
    /// The step's last progress reports: its message, then its todo list.
    pub progress: &'a [String],
    pub messages: &'a [String],
    /// What the move left of the project's own routing (see [`left_text`]).
    pub left: Option<&'a str>,
}

pub fn handoff_note(h: &Handoff) -> String {
    let mut out = format!(
        "This step moved from account {} to {} because {} could not take more work ({}). You are \
         a new session: the earlier one is gone and its transcript is not available to you, but its \
         worktree is as it left it (commits and uncommitted changes). Carry on from there; do \
         not start over.\n\nTask #{}: {}\n{}\n",
        h.from,
        h.to,
        h.from,
        h.why,
        h.task,
        h.title,
        cut(h.body, BODY_MAX)
    );
    if let Some(l) = h.left {
        out.push_str(&format!(
            "\nThe owner asked for this move, and it left the project's own routing: {l}. \
             Only this restarted session runs on {}; the task's later steps go back to the \
             project's routing.\n",
            h.to
        ));
    }
    if let Some(p) = h.plan.filter(|p| !p.trim().is_empty()) {
        out.push_str(&format!("\nThe step's plan:\n{}\n", cut(p, PLAN_MAX)));
    }
    if h.diff.trim().is_empty() {
        out.push_str("\nThe worktree has no changes against the base yet.\n");
    } else {
        out.push_str(&format!(
            "\nThe diff so far (against the base):\n{}\n",
            cut(h.diff, DIFF_MAX)
        ));
    }
    if !h.progress.is_empty() {
        out.push_str("\nIts last progress reports:\n");
        for l in h.progress.iter().take(PROGRESS_LINES) {
            out.push_str(&format!("- {}\n", cut(l, 200)));
        }
    }
    let skip = h.messages.len().saturating_sub(MESSAGES_KEPT);
    let msgs: Vec<&String> = h.messages.iter().skip(skip).collect();
    if !msgs.is_empty() {
        out.push_str("\nThe earlier session's last messages, oldest first:\n");
        for m in msgs {
            out.push_str(&format!("---\n{}\n", cut(m, MESSAGE_MAX)));
        }
    }
    out
}

// ---- with the daemon ----

/// The sessions moved off an account during one hold (task 4594): the hold's start, then the
/// count by destination. Kept in `meta` so a restart keeps it.
type Moved = (u64, BTreeMap<String, u32>);

fn moved_key(account: &str) -> String {
    format!("moved_off:{account}")
}

/// Count one session moved from `from`, which is out, to `to`. A move off an account that is
/// not held is not counted.
pub fn record_moved(d: &Daemon, from: &str, to: &str) {
    let Some(hold) = crate::holds::hold_of(d, from).filter(|h| crate::holds::in_force(h, now_ms()))
    else {
        return;
    };
    let to = to.to_string();
    let wrote = d.store.edit_meta(&moved_key(from), move |old| {
        let mut m: Moved = old
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        // An earlier hold's count is over.
        if m.0 != hold.since_ms {
            m = (hold.since_ms, BTreeMap::new());
        }
        *m.1.entry(to).or_default() += 1;
        serde_json::to_string(&m).ok()
    });
    if let Err(e) = wrote {
        tracing::warn!(from, "cannot count the moved session: {e}");
    }
}

/// How many sessions moved off `account` since its hold at `since_ms` began, by destination,
/// the most first.
pub fn moved_off(d: &Daemon, account: &str, since_ms: u64) -> Vec<(String, u32)> {
    let m: Moved = d
        .store
        .meta(&moved_key(account))
        .ok()
        .flatten()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if m.0 != since_ms {
        return vec![];
    }
    let mut out: Vec<(String, u32)> = m.1.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// Ask to move the task's waiting session to another account. `Ok` is the account it will
/// start on. `Err`: it does not wait at a limit, or no other account is accepting. `force`: the
/// owner's move, which overrides the project's pin and agent list (see [`pick`]).
pub fn request(d: &Daemon, task: u64, to: Option<&str>, force: bool) -> Result<String, String> {
    let _one = d.provider_waits.decide();
    ask(d, task, to, force, &|_| false)
}

/// [`request`], with the deciding lock held; an account `shut` names is not taken.
fn ask(
    d: &Daemon,
    task: u64,
    to: Option<&str>,
    force: bool,
    shut: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    let Some(wait) = d.provider_waits.get(task) else {
        return Err(not_waiting(d, task));
    };
    crate::holds::due_accounts(d, crate::daemon::now_ms());
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w
        .tasks
        .get(&TaskId(task))
        .ok_or_else(|| format!("no task #{task}"))?;
    let target = d.move_target(&w, t, &wait.account, to, force)?;
    if shut(&target) {
        return Err(format!("{target} opened during this pass"));
    }
    // An account waiting for its check takes one task: claimed with the move.
    if !crate::holds::claim_check(d, &target, task, crate::daemon::now_ms()) {
        return Err(format!("another task is checking {target} now"));
    }
    if !d.provider_waits.request(task, &target) {
        crate::holds::unclaim(d, &target, task);
        return Err(format!("task #{task} stopped waiting meanwhile"));
    }
    Ok(target)
}

/// Why a task with no recorded wait cannot be moved.
fn not_waiting(d: &Daemon, task: u64) -> String {
    let open = d
        .world()
        .ok()
        .is_some_and(|w| w.open_run(TaskId(task)).is_some());
    if open {
        format!(
            "task #{task}'s session is still running and cannot be handed off: it is not \
             waiting at a provider limit"
        )
    } else {
        format!("task #{task} is not waiting at a provider limit, so there is nothing to move")
    }
}

/// Where a move would go now, if one is offered (another account is accepting).
pub fn offered(d: &Daemon, task: u64) -> Option<String> {
    let wait = d.provider_waits.get(task)?;
    let w = d.world().ok()?;
    let t = w.tasks.get(&TaskId(task))?;
    d.move_target(&w, t, &wait.account, None, true).ok()
}

/// What a task row says of "Move to another provider": the account a move would start on now,
/// or why the daemon refuses. Both empty when the task does not wait at a limit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MoveOffer {
    pub offered: String,
    pub refusal: String,
}

impl MoveOffer {
    /// From what `Daemon::move_target` answered.
    pub fn from_target(r: Result<String, String>) -> Self {
        match r {
            Ok(offered) => Self {
                offered,
                refusal: String::new(),
            },
            Err(refusal) => Self {
                offered: String::new(),
                refusal,
            },
        }
    }
}

/// The move offer of `task`'s row, from the world the row is made from; empty when the task
/// does not wait at a provider limit.
pub fn offer_in(d: &Daemon, w: &mason_engine::World, task: u64) -> MoveOffer {
    let Some(wait) = d.provider_waits.get(task) else {
        return MoveOffer::default();
    };
    let Some(t) = w.tasks.get(&TaskId(task)) else {
        return MoveOffer::default();
    };
    MoveOffer::from_target(d.move_target(w, t, &wait.account, None, true))
}

/// The automatic move (see the module text), at `now_ms` (the tests inject the clock): asks for
/// every waiting session that is due, in the order the queue ranks them, so long as its target
/// has a session free; the rest are asked for on a later call. `true` when it asked for `task`.
///
/// An account that was closed to routing when the pass began is not taken in it: opened between
/// two asks, it would go to a lower-ranked session than the one just refused.
pub fn auto(d: &Daemon, task: u64, now_ms: u64) -> bool {
    auto_observed(d, task, now_ms, &|_| {})
}

/// [`auto`], calling `asked` with each task right after it was asked for, moved or not (the
/// tests change an account in the middle of a pass).
#[doc(hidden)]
pub fn auto_observed(d: &Daemon, task: u64, now_ms: u64, asked: &dyn Fn(u64)) -> bool {
    let _one = d.provider_waits.decide();
    crate::holds::due_accounts(d, crate::daemon::now_ms());
    let shut = d.proxy_holds();
    let Ok(w) = d.world() else {
        return false;
    };
    let mut due = vec![];
    for (id, mut wait, pause_moves) in d.provider_waits.unasked() {
        // An account that is no longer held opens its gate; there is nothing to leave.
        let Some(hold) = crate::holds::hold_of(d, &wait.account) else {
            continue;
        };
        // The hold as it is now: it may have changed since the wait began.
        wait.until_ms = hold.until_ms;
        wait.kind = hold.kind;
        let paused = pause_moves && wait.kind == "manual" && d.cfg.move_after_ms.is_some();
        if !paused && !auto_due_for(&wait, d.cfg.move_after_ms, now_ms) {
            continue;
        }
        let Some(t) = w.tasks.get(&TaskId(id)) else {
            continue;
        };
        let rank = d.rank_for(t, &d.current_def(t.project), &t.step);
        due.push((rank, id, wait.account));
    }
    due.sort();
    let mut mine = false;
    for (_, id, from) in due {
        if let Ok(to) = ask(d, id, None, false, &|a| shut.contains_key(a)) {
            tracing::info!(task = id, %from, %to, "moving a session that waited at a held account");
            mine |= id == task;
        }
        asked(id);
    }
    mine
}

const MOVES_FILE: &str = "moves-done";

/// How many times the step in `task_dir` was moved to another account.
pub fn moves_done(task_dir: &std::path::Path) -> u32 {
    std::fs::read_to_string(task_dir.join(MOVES_FILE))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}

pub fn count_move(task_dir: &std::path::Path) {
    let _ = std::fs::write(
        task_dir.join(MOVES_FILE),
        (moves_done(task_dir) + 1).to_string(),
    );
}

/// What a waiting task shows, if it waits at a limit.
pub fn line(d: &Daemon, task: u64) -> Option<String> {
    d.provider_waits.get(task).map(|w| w.text(now_ms()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Provider;
    use crate::providers::Billing;

    fn acct(name: &str, prio: i64) -> Account {
        let mut a = Account::plain(name, Provider::Claude, Billing::Subscription);
        a.priority = Some(prio);
        a
    }

    fn req() -> Request {
        Request {
            step: "develop".into(),
            read_only: false,
            min_tier: None,
            resume_on: Some("a".into()),
            adapters: vec![Provider::Claude],
            prefer: None,
            pin: None,
            allowed: vec![],
            // Fields added later (the spend policy) keep their defaults.
            ..Default::default()
        }
    }

    fn states(v: &[(&str, u32, Option<&str>)]) -> BTreeMap<String, AccountState> {
        v.iter()
            .map(|(n, free, held)| {
                (
                    n.to_string(),
                    AccountState {
                        held: held.map(String::from),
                        paused: None,
                        free: *free,
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    #[test]
    fn the_sentence_names_the_account_and_the_time() {
        let w = ProviderWait {
            account: "a".into(),
            until_ms: Some(10_000_000),
            reason: "usage limit".into(),
            kind: "limit".into(),
            since_ms: 0,
        };
        let t = w.text(1_000_000);
        assert!(t.starts_with("waiting for a limit, expected about "), "{t}");
        let w = ProviderWait {
            until_ms: None,
            ..w
        };
        assert_eq!(w.text(0), "waiting for a limit, time unknown");
    }

    #[test]
    fn the_proxy_picks_another_account_or_the_named_one() {
        let accts = [acct("a", 1), acct("b", 2), acct("c", 3)];
        let st = states(&[("a", 1, None), ("b", 1, None), ("c", 1, None)]);
        // `a` is where it waits: never the answer, even if it shows free.
        assert_eq!(pick(&accts, &st, &req(), "a", None, false), Ok("b".into()));
        assert_eq!(
            pick(&accts, &st, &req(), "a", Some("c"), false),
            Ok("c".into())
        );
        assert!(pick(&accts, &st, &req(), "a", Some("a"), false).is_err());
        assert!(pick(&accts, &st, &req(), "a", Some("zz"), false).is_err());
    }

    #[test]
    fn a_move_is_refused_when_no_other_account_accepts() {
        let accts = [acct("a", 1), acct("b", 2)];
        let st = states(&[("a", 1, None), ("b", 1, Some("usage limit"))]);
        let e = pick(&accts, &st, &req(), "a", None, false).unwrap_err();
        assert!(
            e.contains("no other account") && e.contains("b: held"),
            "{e}"
        );
        let full = states(&[("a", 1, None), ("b", 0, None)]);
        assert!(pick(&accts, &full, &req(), "a", None, false).is_err());
        // Named, but full.
        assert!(pick(&accts, &full, &req(), "a", Some("b"), false).is_err());
    }

    #[test]
    fn a_waiting_row_carries_the_offered_account_and_the_refusal() {
        let accts = [acct("a", 1), acct("b", 2)];
        let ok = states(&[("a", 1, None), ("b", 1, None)]);
        let o = MoveOffer::from_target(pick(&accts, &ok, &req(), "a", None, true));
        assert_eq!(o.offered, "b");
        assert!(o.refusal.is_empty());
        let held = states(&[("a", 1, None), ("b", 1, Some("usage limit"))]);
        let o = MoveOffer::from_target(pick(&accts, &held, &req(), "a", None, true));
        assert!(o.offered.is_empty());
        assert!(o.refusal.contains("no other account"), "{}", o.refusal);
        assert_eq!(MoveOffer::default().offered, "");
    }

    #[test]
    fn the_automatic_move_is_due_after_the_wait_by_the_injected_clock() {
        assert!(!auto_due(1000, None, u64::MAX));
        assert!(!auto_due(1000, Some(500), 1499));
        assert!(auto_due(1000, Some(500), 1500));
    }

    fn wait(until_ms: Option<u64>) -> ProviderWait {
        ProviderWait {
            account: "a".into(),
            until_ms,
            reason: String::new(),
            kind: "limit".into(),
            since_ms: 1000,
        }
    }

    #[test]
    fn auto_due_for_uses_the_shorter_span_when_the_reset_is_unknown() {
        let hour = 3_600_000;
        let w = wait(None);
        assert!(!auto_due_for(
            &w,
            Some(hour),
            1000 + UNKNOWN_RESET_MOVE_AFTER_MS - 1
        ));
        assert!(auto_due_for(
            &w,
            Some(hour),
            1000 + UNKNOWN_RESET_MOVE_AFTER_MS
        ));
        let known = wait(Some(5_000_000));
        assert!(!auto_due_for(
            &known,
            Some(hour),
            1000 + UNKNOWN_RESET_MOVE_AFTER_MS
        ));
        assert!(auto_due_for(&known, Some(hour), 1000 + hour));
    }

    #[test]
    fn auto_due_for_moves_at_once_when_move_after_is_unset() {
        let w = wait(None);
        assert!(auto_due_for(&w, None, w.since_ms));
        for kind in [
            "limit",
            "overage",
            "credits",
            "budget",
            "credentials",
            "manual",
        ] {
            let w = ProviderWait {
                kind: kind.into(),
                ..wait(Some(10_000_000))
            };
            assert!(auto_due_for(&w, None, w.since_ms), "{kind}");
        }
    }

    #[test]
    fn auto_due_for_stays_when_the_known_reset_is_under_five_minutes_away() {
        let w = wait(Some(1_000_000));
        let edge = 1_000_000 - NEAR_RESET_STAYS_MS;
        assert!(auto_due_for(&w, None, edge));
        assert!(!auto_due_for(&w, None, edge + 1));
        assert!(!auto_due_for(&w, None, 2_000_000));
    }

    #[test]
    fn auto_due_for_waits_two_minutes_on_an_outage() {
        let w = ProviderWait {
            kind: "outage".into(),
            ..wait(None)
        };
        assert!(!auto_due_for(&w, None, 1000 + OUTAGE_MOVE_AFTER_MS - 1));
        assert!(auto_due_for(&w, None, 1000 + OUTAGE_MOVE_AFTER_MS));
    }

    #[test]
    fn auto_due_for_still_waits_a_set_move_after() {
        let w = wait(Some(10_000_000));
        assert!(!auto_due_for(&w, Some(60_000), 1000 + 59_999));
        assert!(auto_due_for(&w, Some(60_000), 1000 + 60_000));
    }

    #[test]
    fn an_unforced_move_never_goes_to_an_account_that_costs_extra() {
        let accts = [acct("a", 1), acct("b", 2)];
        let mut st = states(&[("a", 1, None), ("b", 1, None)]);
        st.get_mut("b").unwrap().extra = true;
        // Even where the policy would spend; the owner's move may.
        let mut r = req();
        r.policy = crate::proxy::Policy::Speed;
        let e = pick(&accts, &st, &r, "a", None, false).unwrap_err();
        assert!(e.contains("costs extra"), "{e}");
        assert_eq!(pick(&accts, &st, &r, "a", None, true), Ok("b".into()));
    }

    #[test]
    fn auto_due_for_keeps_a_shorter_move_after_when_the_reset_is_unknown() {
        let w = wait(None);
        assert!(!auto_due_for(&w, Some(60_000), 1000 + 59_999));
        assert!(auto_due_for(&w, Some(60_000), 1000 + 60_000));
    }

    fn pinned() -> (Vec<Account>, BTreeMap<String, AccountState>, Request) {
        let accts = vec![acct("a", 1), acct("b", 2)];
        let st = states(&[("a", 1, None), ("b", 1, None)]);
        let mut r = req();
        r.pin = Some("a".into());
        (accts, st, r)
    }

    #[test]
    fn a_forced_move_leaves_the_projects_pin() {
        let (accts, st, r) = pinned();
        assert_eq!(pick(&accts, &st, &r, "a", None, true), Ok("b".into()));
        assert_eq!(pick(&accts, &st, &r, "a", Some("b"), true), Ok("b".into()));
        let mut r = req();
        r.allowed = vec!["a".into()];
        assert_eq!(pick(&accts, &st, &r, "a", None, true), Ok("b".into()));
    }

    #[test]
    fn the_automatic_move_keeps_the_projects_pin() {
        let (accts, st, r) = pinned();
        let e = pick(&accts, &st, &r, "a", None, false).unwrap_err();
        assert!(e.contains("pinned to a"), "{e}");
        let mut r = req();
        r.allowed = vec!["a".into()];
        assert!(pick(&accts, &st, &r, "a", None, false).is_err());
    }

    #[test]
    fn a_forced_move_goes_to_a_paced_account_whatever_the_others_do() {
        let accts = [acct("a", 1), acct("b", 2), acct("c", 3)];
        let mut st = states(&[("a", 1, None), ("b", 1, None), ("c", 1, None)]);
        st.get_mut("b").unwrap().paced = Some("climbing".into());
        st.get_mut("c").unwrap().paced = Some("climbing".into());
        assert_eq!(pick(&accts, &st, &req(), "a", None, true), Ok("b".into()));
        assert_eq!(
            pick(&accts, &st, &req(), "a", Some("c"), true),
            Ok("c".into())
        );
    }

    #[test]
    fn an_unforced_move_goes_to_a_paced_account_only_when_the_others_are_held() {
        let accts = [acct("a", 1), acct("b", 2), acct("c", 3)];
        let mut st = states(&[("a", 1, None), ("b", 1, None), ("c", 0, None)]);
        st.get_mut("b").unwrap().paced = Some("climbing".into());
        // `c` is only full, so pacing stays.
        assert!(pick(&accts, &st, &req(), "a", None, false).is_err());
        st.get_mut("c").unwrap().held = Some("usage limit".into());
        assert_eq!(pick(&accts, &st, &req(), "a", None, false), Ok("b".into()));
    }

    #[test]
    fn a_forced_move_ignores_the_projects_agent_list() {
        let mut codex = Account::plain("a", Provider::Codex, Billing::Subscription);
        codex.priority = Some(1);
        let accts = vec![codex, acct("b", 2)];
        let st = states(&[("a", 1, None), ("b", 1, None)]);
        let mut r = req();
        r.adapters = vec![Provider::Codex];
        let e = pick(&accts, &st, &r, "a", None, false).unwrap_err();
        assert!(e.contains("the project's agent is codex"), "{e}");
        assert_eq!(pick(&accts, &st, &r, "a", None, true), Ok("b".into()));
    }

    #[test]
    fn the_handoff_note_names_the_pin_the_move_left() {
        let mut r = req();
        r.pin = Some("a".into());
        r.adapters = vec![Provider::Codex];
        let left = left_text(&r, "b", Provider::Claude).unwrap();
        assert_eq!(
            left,
            "the project is pinned to a; the project's agent list is codex"
        );
        assert_eq!(left_text(&req(), "b", Provider::Claude), None);
        let n = handoff_note(&Handoff {
            from: "a",
            to: "b",
            why: "usage limit",
            task: 7,
            title: "T",
            body: "B",
            plan: None,
            diff: "",
            progress: &[],
            messages: &[],
            left: Some(&left),
        });
        assert!(
            n.contains("pinned to a") && n.contains("agent list is codex"),
            "{n}"
        );
        assert!(n.contains("later steps go back"), "{n}");
        // The model of the pinned project's provider is dropped on the other provider's account.
        use mason_definition::layers::{Attr, Resolved, Source};
        let res = Resolved {
            model: Some(Attr {
                value: "gpt-5".into(),
                source: Source::Project,
            }),
            ..Default::default()
        };
        let (out, note) = crate::jobs::drop_foreign_model(&res, Provider::Codex, Provider::Claude);
        assert!(out.model.is_none());
        assert_eq!(
            note.as_deref(),
            Some("gpt-5 names a codex model; claude used its mapping")
        );
    }

    #[test]
    fn the_note_is_bounded() {
        let big = "x".repeat(100_000);
        let msgs: Vec<String> = (0..9).map(|i| format!("m{i} {big}")).collect();
        let progress: Vec<String> = (0..40).map(|i| format!("p{i}")).collect();
        let n = handoff_note(&Handoff {
            from: "a",
            to: "b",
            why: "usage limit",
            task: 7,
            title: "T",
            body: &big,
            plan: Some(&big),
            diff: &big,
            progress: &progress,
            messages: &msgs,
            left: None,
        });
        assert!(n.chars().count() < 30_000, "{}", n.chars().count());
        assert!(n.contains("from account a to b") && n.contains("Task #7: T"));
        // The last five messages, not the first four.
        assert!(n.contains("m8 ") && n.contains("m4 ") && !n.contains("m3 "));
        assert!(n.contains("p11") && !n.contains("p12"));
        assert!(n.contains("[cut]"));
    }

    #[test]
    fn the_registry_keeps_a_request_until_the_wait_ends() {
        let w = Waits::default();
        assert!(!w.request(1, "b"));
        w.begin(
            1,
            ProviderWait {
                account: "a".into(),
                until_ms: None,
                reason: "usage limit".into(),
                kind: "limit".into(),
                since_ms: 5,
            },
        );
        assert!(w.moving(1).is_none());
        assert!(w.request(1, "b"));
        assert_eq!(w.moving(1).as_deref(), Some("b"));
        w.end(1);
        assert!(w.get(1).is_none() && w.moving(1).is_none());
        for i in 0..8 {
            w.note_text(2, &format!("t{i}"));
        }
        assert_eq!(w.take_texts(2).len(), MESSAGES_KEPT);
        assert!(w.take_texts(2).is_empty());
    }
}
