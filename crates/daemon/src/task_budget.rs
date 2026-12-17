// SPDX-License-Identifier: GPL-3.0-or-later

//! A budget for one task's LLM use (task 2171, asked for by the owner on 2026-12-09). Task #2154
//! ran 231 develop sessions and drained two accounts' 5-hour windows; the only other budget is
//! monthly and per API-billed account. This one is provider-neutral: every recorded session of
//! the task counts (`usage_runs`), whatever its step, account or adapter.
//!
//! Enforced in three places (task 2416):
//!
//! - Before an agent session of an exploring, developing, testing or landing step starts, the
//!   task's recorded sessions and tokens are compared with `[task_budget]` in `daemon.toml`
//!   (each limit doubled once per raise the owner made). At a limit no session starts: the task
//!   waits on a decision card (raise this task's limit, or cancel) like any question. A review
//!   step's start is not held: a review cannot ask a question.
//! - While a session runs, a [`Guard`] sits in its token sink. It adds the figures recorded at
//!   the session's start to the live cumulative ones; at a limit it stops the session's host
//!   once. The run ends with the budget outcome, not a failure: the task goes on the card
//!   (or, for a review, fails the step, and the next question-capable start is held).
//! - The side sessions a task causes (triage, review validation, plan critic, refine) check the
//!   budget before they start and take their documented fallback at a limit (triage escalates,
//!   validation counts as not run, the critic is skipped, refine leaves the task as it is); each
//!   has the sink guard, and each records its tokens under the task.
//!
//! Nothing is estimated: an adapter that reports no cache figures counts input + output; a
//! figure it does not report counts 0.
//!
//! The task's raise count and the step it was held in are kept in `task-budget.json` in its
//! folder.

use crate::config::TaskBudgetCfg;
use crate::daemon::Daemon;
use crate::jobs::Ctx;
use mason_adapter_api::card::{Card, CardOption, Origin};
use mason_core::*;
use mason_store::UsageRun;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The card's key.
pub const KEY: &str = "task-budget";
pub const RAISE: &str = "Raise this task's limit (double it) and let it continue";
pub const CANCEL: &str = "Cancel the task (its branch is kept)";
/// The options' places on the card. Any other answer is a raise.
pub const RAISE_OPTION: usize = 0;
pub const CANCEL_OPTION: usize = 1;

const FILE: &str = "task-budget.json";

/// What a task's recorded sessions add up to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Used {
    pub sessions: u64,
    /// Input + cache writes + output.
    pub fresh: u64,
    /// Fresh and cache reads.
    pub total: u64,
}

impl Used {
    pub fn of(rows: &[UsageRun]) -> Used {
        let mut u = Used::default();
        for r in rows {
            u.sessions += 1;
            u.add(r);
        }
        u
    }

    fn add(&mut self, r: &UsageRun) {
        let fresh = r.input.unwrap_or(0) + r.cache_create.unwrap_or(0) + r.output.unwrap_or(0);
        self.fresh += fresh;
        self.total += fresh + r.cache_read.unwrap_or(0);
    }
}

/// The limits in force for a task that has been raised `raises` times. 0: no limit.
pub fn limits(cfg: &TaskBudgetCfg, raises: u32) -> TaskBudgetCfg {
    let k = 1u64.checked_shl(raises.min(30)).unwrap_or(1 << 30);
    TaskBudgetCfg {
        max_sessions: cfg.max_sessions.saturating_mul(k),
        max_fresh_tokens: cfg.max_fresh_tokens.saturating_mul(k),
        max_total_tokens: cfg.max_total_tokens.saturating_mul(k),
    }
}

/// The raise count after one more raise: at least `raises + 1`, and more until every limit in
/// force is at least twice what `used` is, so a task far over its limit is not stopped again at
/// once.
pub fn raises_after(cfg: &TaskBudgetCfg, raises: u32, used: &Used) -> u32 {
    let mut n = raises.saturating_add(1);
    while n < 30 {
        let l = limits(cfg, n);
        let ok = |u: u64, lim: u64| lim == 0 || lim >= u.saturating_mul(2);
        if ok(used.sessions, l.max_sessions)
            && ok(used.fresh, l.max_fresh_tokens)
            && ok(used.total, l.max_total_tokens)
        {
            break;
        }
        n += 1;
    }
    n
}

/// The first limit `used` has reached: its name, the figure and the limit.
pub fn reached(used: &Used, lim: &TaskBudgetCfg) -> Option<Hit> {
    [
        ("sessions", used.sessions, lim.max_sessions),
        ("fresh tokens", used.fresh, lim.max_fresh_tokens),
        ("total tokens", used.total, lim.max_total_tokens),
    ]
    .into_iter()
    .find(|(_, u, l)| *l > 0 && u >= l)
}

#[derive(Clone, Debug, Default)]
struct Record {
    raises: u32,
    /// The category the task was held in, while the card waits.
    held: Option<String>,
}

fn record(d: &Daemon, task: TaskId) -> Record {
    let v: Value = std::fs::read_to_string(d.cfg.task_dir(task.0).join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    Record {
        raises: v["raises"].as_u64().unwrap_or(0) as u32,
        held: v["held"].as_str().map(String::from),
    }
}

fn put(d: &Daemon, task: TaskId, r: &Record) {
    let dir = d.cfg.task_dir(task.0);
    let _ = std::fs::create_dir_all(&dir);
    let v = json!({"raises": r.raises, "held": r.held});
    if let Err(e) = std::fs::write(dir.join(FILE), v.to_string()) {
        tracing::warn!(task = task.0, "the task budget could not be kept: {e}");
    }
}

/// The task's figures and limits now.
pub fn status(d: &Daemon, task: TaskId) -> (Used, TaskBudgetCfg, u32) {
    let rows = d.store.usage_runs_of_task(task.0).unwrap_or_default();
    let raises = record(d, task).raises;
    (Used::of(&rows), limits(&d.cfg.task_budget, raises), raises)
}

/// The top steps by fresh tokens, for the card: `step: N sessions, M fresh tokens`.
fn top_steps(rows: &[UsageRun], n: usize) -> Vec<String> {
    let mut by: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for r in rows {
        let mut u = Used::default();
        u.add(r);
        let e = by.entry(r.step.as_str()).or_default();
        e.0 += 1;
        e.1 += u.fresh;
    }
    let mut v: Vec<_> = by.into_iter().collect();
    v.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then(a.0.cmp(b.0)));
    v.into_iter()
        .take(n)
        .map(|(s, (n, f))| format!("step `{s}`: {n} session(s), {f} fresh tokens"))
        .collect()
}

fn card(task: u64, rows: &[UsageRun], used: &Used, hit: (&str, u64, u64)) -> Card {
    let option = |label: &str, recommended| CardOption {
        label: label.into(),
        recommended,
        ..Default::default()
    };
    let mut evidence = vec![
        format!("{}: {} used, limit {}", hit.0, hit.1, hit.2),
        format!(
            "sessions {}, fresh tokens {}, total tokens {} (cache reads included)",
            used.sessions, used.fresh, used.total
        ),
    ];
    evidence.extend(top_steps(rows, 3));
    Card {
        ask: format!(
            "Task #{task} has used {} {} (limit {}). Raise its limit or cancel it?",
            hit.1, hit.0, hit.2
        ),
        why: "A task that uses far more than any normal one may be looping and draining the accounts' windows; no further session starts until the owner decides.".into(),
        options: vec![option(RAISE, true), option(CANCEL, false)],
        evidence,
        links: vec![],
        key: KEY.into(),
        origin: Origin::Agent,
        problems: vec![],
        multi_select: false,
    }
}

/// A limit reached: its name, the figure and the limit.
pub type Hit = (&'static str, u64, u64);

/// The categories a question can be asked from.
fn can_ask(state: State) -> bool {
    matches!(
        state,
        State::Exploring | State::Developing | State::Testing | State::Landing
    )
}

/// The limit the task's recorded sessions have reached, if any.
pub fn over(d: &Daemon, task: TaskId) -> Option<Hit> {
    let (used, lim, _) = status(d, task);
    reached(&used, &lim)
}

/// What a running session's token sink watches: the task's recorded use when the session
/// started plus the session's live cumulative figures (per stream, replaced, never added).
pub struct Guard {
    base: Used,
    lim: TaskBudgetCfg,
    live: std::sync::Mutex<BTreeMap<String, (u64, u64)>>,
    tripped: std::sync::Mutex<Option<Hit>>,
}

impl Guard {
    pub fn new(base: Used, lim: TaskBudgetCfg) -> Guard {
        Guard {
            base,
            lim,
            live: Default::default(),
            tripped: Default::default(),
        }
    }

    /// The guard of a session of `task` starting now.
    pub fn for_task(d: &Daemon, task: TaskId) -> Arc<Guard> {
        let (used, lim, _) = status(d, task);
        Arc::new(Guard::new(used, lim))
    }

    /// A cumulative update from `stream`. `Some` only the first time a limit is reached.
    pub fn observe(&self, stream: &str, t: &mason_adapter_api::TokenReport) -> Option<Hit> {
        let fresh = t.input.unwrap_or(0) + t.cache_create.unwrap_or(0) + t.output.unwrap_or(0);
        let total = fresh + t.cache_read.unwrap_or(0);
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.insert(stream.to_string(), (fresh, total));
        // A session already recorded counts as a session; the running one is not added, so one
        // that started under the limit is not stopped for being the last allowed.
        let now = Used {
            sessions: self.base.sessions,
            fresh: self.base.fresh + live.values().map(|v| v.0).sum::<u64>(),
            total: self.base.total + live.values().map(|v| v.1).sum::<u64>(),
        };
        drop(live);
        let hit = reached(&now, &self.lim)?;
        let mut tr = self.tripped.lock().unwrap_or_else(|e| e.into_inner());
        if tr.is_some() {
            return None;
        }
        *tr = Some(hit);
        Some(hit)
    }

    /// The limit this session crossed, once it has.
    pub fn tripped(&self) -> Option<Hit> {
        *self.tripped.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Feed an update; on the first crossing stop the session's host.
    pub fn watch(&self, d: &Daemon, stream: &str, t: &mason_adapter_api::TokenReport) {
        if let Some(h) = self.observe(stream, t) {
            tracing::warn!(
                stream,
                "the task budget is reached ({}: {} of {}); stopping the session",
                h.0,
                h.1,
                h.2
            );
            d.stop_hosts(stream);
        }
    }
}

/// Before an agent session of this step starts: hold the task for the owner when it is at a
/// limit. `true`: it was held, start nothing.
pub fn hold_if_over(c: &Ctx) -> bool {
    if !can_ask(c.state) {
        return false;
    }
    hold(c, None)
}

/// A session was stopped at `hit`: hold the task on the card when it can ask. `false` for a
/// review step (it cannot); the caller ends the step.
pub fn hold_after_stop(c: &Ctx, hit: Hit) -> bool {
    can_ask(c.state) && hold(c, Some(hit))
}

fn hold(c: &Ctx, forced: Option<Hit>) -> bool {
    let rows = c.d.store.usage_runs_of_task(c.task.0).unwrap_or_default();
    let mut rec = record(&c.d, c.task);
    let used = Used::of(&rows);
    let lim = limits(&c.d.cfg.task_budget, rec.raises);
    let Some(hit) = reached(&used, &lim).or(forced) else {
        return false;
    };
    let text = card(c.task.0, &rows, &used, hit).to_text();
    rec.held = Some(format!("{:?}", c.state));
    put(&c.d, c.task, &rec);
    if !c.emit(EventKind::QuestionAsked {
        task: c.task,
        question: text,
    }) {
        rec.held = None;
        put(&c.d, c.task, &rec);
        return false;
    }
    true
}

/// The card this task waits on is this module's.
pub fn pending(d: &Daemon, task: TaskId, key: &str) -> bool {
    key == KEY && record(d, task).held.is_some()
}

/// The owner picked "raise": double the limits. Returns the category to resume in.
pub fn raised(d: &Daemon, task: TaskId) -> Option<String> {
    let mut r = record(d, task);
    let rows = d.store.usage_runs_of_task(task.0).unwrap_or_default();
    r.raises = raises_after(&d.cfg.task_budget, r.raises, &Used::of(&rows));
    let held = r.held.take();
    put(d, task, &r);
    held
}

/// The owner picked "cancel" (or the task ended): the hold is over.
pub fn released(d: &Daemon, task: TaskId) {
    let mut r = record(d, task);
    r.held = None;
    put(d, task, &r);
}

/// `mason task budget <id> --raise`: double the limits; a task waiting on this module's card is
/// answered and goes on.
pub fn raise(d: &Arc<Daemon>, task: TaskId) -> Result<Value, (u16, String)> {
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or((404, format!("no task #{}", task.0)))?;
    let waiting = t.state == State::NeedsAttention && record(d, task).held.is_some();
    let decision = t.decision;
    let held = raised(d, task);
    if waiting {
        if let Some(decision) = decision {
            let def = d
                .pinned_def(&t.def)
                .filter(|_| !t.def.is_empty())
                .unwrap_or_else(|| d.current_def(t.project));
            let cat = if held.as_deref() == Some("Exploring") {
                State::Exploring
            } else {
                State::Developing
            };
            let step = def
                .first_in(cat)
                .map(|s| s.name.clone())
                .unwrap_or_default();
            d.emit(EventKind::Answered {
                task,
                decision,
                answer: RAISE.into(),
                step,
            })
            .map_err(|e| (409, format!("{e}")))?;
        }
    }
    Ok(view(d, task))
}

/// What the monitors and `mason task show` print.
pub fn view(d: &Daemon, task: TaskId) -> Value {
    let (used, lim, raises) = status(d, task);
    json!({
        "sessions": used.sessions, "max_sessions": lim.max_sessions,
        "fresh_tokens": used.fresh, "max_fresh_tokens": lim.max_fresh_tokens,
        "total_tokens": used.total, "max_total_tokens": lim.max_total_tokens,
        "raises": raises,
        "held": record(d, task).held.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(step: &str, account: &str, adapter: &str, i: u64, o: u64, cr: Option<u64>) -> UsageRun {
        UsageRun {
            attempt: format!("{step}{i}{o}"),
            task: 1,
            project: "p".into(),
            step: step.into(),
            account: account.into(),
            input: Some(i),
            output: Some(o),
            cache_read: cr,
            cache_create: None,
            adapter: adapter.into(),
            ..Default::default()
        }
    }

    #[test]
    fn two_accounts_and_adapters_add_up() {
        let rows = vec![
            run("develop", "a", "claude", 10, 5, Some(100)),
            run("explore", "b", "codex", 20, 5, None),
        ];
        let u = Used::of(&rows);
        assert_eq!((u.sessions, u.fresh, u.total), (2, 40, 140));
    }

    #[test]
    fn a_codex_shaped_report_counts_cache_reads_once() {
        // Codex input_tokens 120 with 100 cached reports input 20, cache_read 100.
        let u = Used::of(&[run("develop", "a", "codex", 20, 4, Some(100))]);
        assert_eq!((u.fresh, u.total), (24, 124));
    }

    #[test]
    fn no_cache_figures_count_input_and_output() {
        let u = Used::of(&[run("develop", "a", "codex", 7, 3, None)]);
        assert_eq!((u.fresh, u.total), (10, 10));
    }

    #[test]
    fn limits_hold_at_the_limit_and_double_per_raise() {
        let cfg = TaskBudgetCfg {
            max_sessions: 3,
            max_fresh_tokens: 100,
            max_total_tokens: 1000,
        };
        let rows: Vec<UsageRun> = (0..3)
            .map(|i| run("develop", "a", "claude", i, 0, None))
            .collect();
        let u = Used::of(&rows);
        assert_eq!(reached(&u, &limits(&cfg, 0)).map(|h| h.0), Some("sessions"));
        assert_eq!(reached(&u, &limits(&cfg, 1)), None);
        let big = Used {
            sessions: 1,
            fresh: 100,
            total: 100,
        };
        assert_eq!(reached(&big, &cfg).map(|h| h.0), Some("fresh tokens"));
        assert_eq!(reached(&big, &limits(&cfg, 1)), None);
    }

    #[test]
    fn one_raise_lifts_the_limit_past_twice_the_usage() {
        let cfg = TaskBudgetCfg {
            max_sessions: 0,
            max_fresh_tokens: 5_000_000,
            max_total_tokens: 0,
        };
        let used = Used {
            sessions: 1,
            fresh: 46_421_178,
            total: 46_421_178,
        };
        let n = raises_after(&cfg, 0, &used);
        let lim = limits(&cfg, n);
        assert!(lim.max_fresh_tokens >= 2 * used.fresh);
        assert_eq!(reached(&used, &lim), None);
        // Under the limit: exactly one doubling.
        assert_eq!(raises_after(&cfg, 0, &Used::default()), 1);
    }

    #[test]
    fn a_raise_below_usage_is_never_left_in_force() {
        let cfg = TaskBudgetCfg {
            max_sessions: 3,
            max_fresh_tokens: 100,
            max_total_tokens: 1000,
        };
        for raises in 0..4 {
            let used = Used {
                sessions: 50,
                fresh: 700,
                total: 90_000,
            };
            let l = limits(&cfg, raises_after(&cfg, raises, &used));
            assert!(l.max_sessions >= 100 && l.max_fresh_tokens >= 1400);
            assert!(l.max_total_tokens >= 180_000);
            assert_eq!(reached(&used, &l), None);
        }
    }

    #[test]
    fn zero_turns_a_limit_off() {
        let cfg = TaskBudgetCfg {
            max_sessions: 0,
            max_fresh_tokens: 0,
            max_total_tokens: 0,
        };
        let u = Used {
            sessions: 99,
            fresh: 99,
            total: 99,
        };
        assert_eq!(reached(&u, &cfg), None);
    }

    fn tok(i: u64, o: u64, cr: u64) -> mason_adapter_api::TokenReport {
        mason_adapter_api::TokenReport {
            input: Some(i),
            output: Some(o),
            cache_read: Some(cr),
            cache_create: None,
            cost_usd: None,
        }
    }

    fn lim(s: u64, f: u64, t: u64) -> TaskBudgetCfg {
        TaskBudgetCfg {
            max_sessions: s,
            max_fresh_tokens: f,
            max_total_tokens: t,
        }
    }

    #[test]
    fn the_guard_trips_once_when_recorded_plus_live_crosses() {
        let base = Used {
            sessions: 1,
            fresh: 60,
            total: 60,
        };
        let g = Guard::new(base, lim(0, 100, 0));
        assert_eq!(g.observe("h", &tok(20, 10, 0)), None);
        assert_eq!(
            g.observe("h", &tok(30, 10, 0)),
            Some(("fresh tokens", 100, 100))
        );
        assert_eq!(g.observe("h", &tok(50, 10, 0)), None);
        assert_eq!(g.tripped().map(|h| h.0), Some("fresh tokens"));
    }

    #[test]
    fn a_limit_of_zero_never_trips() {
        let g = Guard::new(Used::default(), lim(0, 0, 0));
        assert_eq!(g.observe("h", &tok(u64::MAX / 4, 5, 5)), None);
        assert_eq!(g.tripped(), None);
    }

    #[test]
    fn each_limit_trips_on_its_own() {
        let base = Used {
            sessions: 3,
            fresh: 0,
            total: 0,
        };
        let g = Guard::new(base, lim(3, 0, 0));
        assert_eq!(g.observe("h", &tok(1, 1, 0)).map(|h| h.0), Some("sessions"));
        let g = Guard::new(Used::default(), lim(0, 50, 0));
        assert_eq!(
            g.observe("h", &tok(30, 30, 0)).map(|h| h.0),
            Some("fresh tokens")
        );
        // Cache reads count only toward the total.
        let g = Guard::new(Used::default(), lim(0, 0, 100));
        assert_eq!(g.observe("h", &tok(10, 10, 50)), None);
        assert_eq!(
            g.observe("h", &tok(10, 10, 90)).map(|h| h.0),
            Some("total tokens")
        );
    }

    #[test]
    fn live_figures_are_replaced_per_stream_not_added() {
        let g = Guard::new(Used::default(), lim(0, 100, 0));
        assert_eq!(g.observe("h", &tok(40, 0, 0)), None);
        assert_eq!(g.observe("h", &tok(45, 0, 0)), None);
        assert_eq!(
            g.observe("h2", &tok(60, 0, 0)).map(|h| h.0),
            Some("fresh tokens")
        );
    }
}
