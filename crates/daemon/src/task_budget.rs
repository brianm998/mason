// SPDX-License-Identifier: GPL-3.0-or-later

//! A budget for one task's LLM use (task 2171, asked for by the owner on 2026-12-09). Task #2154
//! ran 231 develop sessions and drained two accounts' 5-hour windows; the only other budget is
//! monthly and per API-billed account. This one is provider-neutral: every recorded session of
//! the task counts (`usage_runs`), whatever its step, account or adapter.
//!
//! Before an agent session of an exploring, developing, testing or landing step starts, the
//! task's recorded sessions and tokens are compared with `[task_budget]` in `daemon.toml`
//! (each limit doubled once per raise the owner made). At a limit no session starts: the task
//! waits on a decision card (raise this task's limit, or cancel) like any question. A session
//! already running finishes. Review steps are not held: a review cannot ask a question, so the
//! next develop session catches the loop one session later.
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

/// The first limit `used` has reached: its name, the figure and the limit.
pub fn reached(used: &Used, lim: &TaskBudgetCfg) -> Option<(&'static str, u64, u64)> {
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

/// Before an agent session of this step starts: hold the task for the owner when it is at a
/// limit. `true`: it was held, start nothing.
pub fn hold_if_over(c: &Ctx) -> bool {
    // The only categories a question can be asked from.
    if !matches!(
        c.state,
        State::Exploring | State::Developing | State::Testing | State::Landing
    ) {
        return false;
    }
    let rows = c.d.store.usage_runs_of_task(c.task.0).unwrap_or_default();
    let mut rec = record(&c.d, c.task);
    let used = Used::of(&rows);
    let lim = limits(&c.d.cfg.task_budget, rec.raises);
    let Some(hit) = reached(&used, &lim) else {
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
    r.raises += 1;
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
}
