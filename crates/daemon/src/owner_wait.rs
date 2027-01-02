// SPDX-License-Identifier: GPL-3.0-or-later

//! What happens to things that wait for the owner (task 2098, decision 1895).
//!
//! An unanswered question or diagnosis card used to wait for ever. Now, once its window
//! (`[health] owner_wait_window_h`) has passed:
//!
//! * a card that is low-risk takes its recommended option, the way an explorer's close does
//!   (`closer.rs`). A question is low-risk when its key is `explore-close` or starts with
//!   [`LOW_RISK_PREFIX`] and [`crate::triageguard`] finds nothing in it about skipping tests,
//!   landing now, gates, budgets, trust, protected paths, credentials or releases. A diagnosis
//!   or cause card is low-risk when triage may take its recommended option, which is the same
//!   screen. Nothing else is ever answered by the clock.
//! * every other card gets one reminder and stays.
//!
//! A pending cause card stops holding automatic retries after `[health] cause_hold_ttl_h`
//! ([`cause_holds`]). A task in landing that no batch, queue or run holds for
//! `[health] land_orphan_m` minutes is queued for landing again ([`requeue_orphans`]); health
//! sessions read the same fact in `task_state` ([`land_line`]).
//!
//! The decisions are pure; `expire` and `requeue_orphans` gather the facts. The loop in
//! `closer.rs` calls [`tick`].

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::card::Card;
use mason_core::{State, Task, TaskId};
use mason_store::health_log::HealthRow;
use serde_json::Value;
use std::sync::Arc;

/// A question whose key starts with this may be answered by the clock.
pub const LOW_RISK_PREFIX: &str = "low-risk:";
/// The health-log kind of the one reminder.
const REMINDED: &str = "owner_wait_reminded";
/// The health-log kind of a landing requeue.
const REQUEUED: &str = "land_requeue";
/// Accepted requeues of one task in a day, at most: a task that needs more is a finding.
const MAX_REQUEUES_PER_DAY: usize = 3;
const DAY_MS: u64 = 24 * 3_600_000;

/// What to do with one waiting card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Nothing,
    /// Take the option at this index.
    Take(usize),
    /// Say once that it waits.
    Remind,
}

/// Whether a question's key is on the low-risk list.
pub fn low_risk_key(key: &str) -> bool {
    key == "explore-close" || key.starts_with(LOW_RISK_PREFIX)
}

/// The index of the recommended option of `card`, when the clock may take it. `diagnosis`: the
/// card is a failure or cause card, whose options carry actions (`stored` is the stored card
/// JSON); otherwise it is a question and its key must be on the low-risk list.
pub fn takeable(card: &Card, diagnosis: Option<&Value>) -> Option<usize> {
    if card.key == crate::reviewcap::KEY || card.multi_select {
        return None;
    }
    let i = card.options.iter().position(|o| o.recommended)?;
    // The question may be out of date: the clock leaves it to the owner (task 4638).
    if card.options.iter().any(crate::movedcard::is_look_again) {
        return None;
    }
    // Only the owner's answer starts a wait for another task (task 4302).
    if !card.options[i].wait_for.is_empty() {
        return None;
    }
    match diagnosis {
        None => {
            if !low_risk_key(&card.key)
                || crate::triageguard::question_refusal(card, true).is_some()
                || crate::triageguard::answer_refusal(&card.options[i].label).is_some()
            {
                return None;
            }
        }
        Some(stored) => {
            if crate::triageguard::question_refusal(card, false).is_some() {
                return None;
            }
            let opt = &stored["options"][i];
            if crate::triageguard::option_refusal(
                &card.options[i].label,
                card.options[i].who,
                &opt["action"],
            )
            .is_some()
            {
                return None;
            }
        }
    }
    Some(i)
}

/// The decision for a card asked at `asked_ms`, at `now`, with `window_ms` (0: no expiry).
pub fn decide(take: Option<usize>, asked_ms: u64, now: u64, window_ms: u64, reminded: bool) -> Due {
    if window_ms == 0 || now.saturating_sub(asked_ms) < window_ms {
        return Due::Nothing;
    }
    match take {
        Some(i) => Due::Take(i),
        None if !reminded => Due::Remind,
        None => Due::Nothing,
    }
}

/// What the owner must do for a waiting card: its ask, and the recommended option (or the first)
/// when there is one, so a node step the card asks for is named in the reminder.
pub fn step_text(card: &Card) -> String {
    let opt = card
        .options
        .iter()
        .find(|o| o.recommended)
        .or_else(|| card.options.first());
    match opt {
        Some(o) if !o.label.is_empty() => format!("{} (step: {})", card.ask, o.label),
        _ => card.ask.clone(),
    }
}

/// Does a pending cause card (created at `at_ms`) still hold automatic retries? `ttl_h` 0 means
/// it holds until answered.
pub fn cause_holds(at_ms: u64, now: u64, ttl_h: u64) -> bool {
    ttl_h == 0 || now.saturating_sub(at_ms) < ttl_h.saturating_mul(3_600_000)
}

/// Should a task in landing be queued again? Nothing holds it: no batch, no queue, no run
/// (`held` says any does), for `orphan_m` minutes (0: never), and fewer than the day's limit of
/// requeues were made.
pub fn orphaned(
    state: State,
    in_state_ms: u64,
    held: bool,
    orphan_m: u64,
    requeued: usize,
) -> bool {
    state == State::Landing
        && orphan_m > 0
        && !held
        && in_state_ms >= orphan_m.saturating_mul(60_000)
        && requeued < MAX_REQUEUES_PER_DAY
}

/// Does anything hold the landing task `t`: a running batch, the project's landing queue, a
/// drain or an offline network, a batch record that is not finished, or a wait the restart guard
/// would refuse the requeue for.
fn held(d: &Daemon, t: &Task) -> bool {
    d.landing.in_batch(t.id)
        // The owner wants it waiting (task 4179).
        || crate::landing_hold::of(d, t.id).is_some()
        || d.landing.queued(t.project).contains(&t.id)
        || d.landing.draining()
        || d.landing.offline(t.project)
        || crate::restartguard::batch_of(d, t).id.is_some()
        // The guard's own test, so the two cannot disagree (task 4305).
        || crate::restartguard::waiting(d, t).is_some()
}

/// The accepted requeues of the task `key` among the day's rows: a refused try uses up none.
fn requeues_made(day: &[HealthRow], key: &str) -> usize {
    day.iter()
        .filter(|r| r.key == key && r.detail.contains(": Ok("))
        .count()
}

/// Is `detail` a refusal of the task `key` not yet among the day's rows? Numbers (minutes, ids)
/// are ignored, so one reason is recorded once however its figures move.
fn new_refusal(day: &[HealthRow], key: &str, detail: &str) -> bool {
    let reason = |s: &str| s.replace(|c: char| c.is_ascii_digit(), "");
    let new = reason(detail);
    !day.iter().any(|r| r.key == key && reason(&r.detail) == new)
}

/// The batch that holds `t`'s landing, in words, for a health session reading `task_state`.
pub fn land_line(d: &Daemon, t: &Task, now: u64) -> String {
    if t.state != State::Landing {
        return String::new();
    }
    let b = crate::restartguard::batch_of(d, t);
    let min = now.saturating_sub(t.state_entered_at.0) / 60_000;
    let mut s = String::from("\nLand attempt:\n");
    match b.id {
        Some(id) => s.push_str(&format!(
            "- held by batch #{id} ({}); read it with `batch_state`\n",
            b.phase
        )),
        None if d.landing.queued(t.project).contains(&t.id) => s.push_str(&format!(
            "- no batch yet: it is in the project's landing queue ({min} min in landing)\n"
        )),
        None => s.push_str(&format!(
            "- no batch holds it and it is not queued ({min} min in landing). The daemon queues \
             it for landing again by itself after {} min: do not ask the owner about it\n",
            d.cfg.health.land_orphan_m
        )),
    }
    s
}

/// Queue the orphaned landing tasks for landing again. Returns the tasks it restarted.
pub fn requeue_orphans(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let m = d.cfg.health.land_orphan_m;
    let Ok(w) = d.world() else { return vec![] };
    let mut done = vec![];
    let cands: Vec<(TaskId, u64, u64)> = w
        .tasks
        .values()
        .filter(|t| t.state == State::Landing)
        .map(|t| {
            (
                t.id,
                t.state_entered_at.0,
                crate::http::latest_run(&w, t.id),
            )
        })
        .collect();
    let landing: Vec<Task> = cands
        .iter()
        .filter_map(|(id, _, _)| w.tasks.get(id).cloned())
        .collect();
    drop(w);
    for (t, (_, entered, latest)) in landing.iter().zip(cands) {
        let key = t.id.0.to_string();
        let day = d
            .store
            .health_since(&[REQUEUED], now.saturating_sub(DAY_MS))
            .unwrap_or_default();
        let n = requeues_made(&day, &key);
        if !orphaned(t.state, now.saturating_sub(entered), held(d, t), m, n) {
            continue;
        }
        let r = crate::http::retry_task(
            d,
            t.id.0,
            crate::http::RetryAsk {
                to: Some(mason_store::state_name(State::Landing).to_string()),
                seen: Some(latest),
                restart: true,
                auto: true,
                message: Some(
                    "No batch, queue or run held this landing, so it was queued again.".into(),
                ),
                ..Default::default()
            },
        );
        let detail = format!(
            "{} min in landing: {r:?}",
            now.saturating_sub(entered) / 60_000
        );
        // Every accepted requeue is a row; a refusal that repeats is written once a day.
        if r.is_ok() || new_refusal(&day, &key, &detail) {
            let _ = d.store.add_health(REQUEUED, &key, None, &detail, now);
        }
        if r.is_ok() {
            tracing::info!(task = t.id.0, "landing with no batch or run: queued again");
            done.push(t.id.0);
        }
    }
    done
}

/// Apply the window to every waiting card. Returns `(taken, reminded)` task numbers.
pub fn expire(d: &Arc<Daemon>, now: u64) -> (Vec<u64>, Vec<u64>) {
    let window = d.cfg.health.owner_wait_window_h.saturating_mul(3_600_000);
    let (mut taken, mut reminded) = (vec![], vec![]);
    if window == 0 {
        return (taken, reminded);
    }
    let Ok(w) = d.world() else {
        return (taken, reminded);
    };
    let tasks: Vec<Task> = w
        .tasks
        .values()
        .filter(|t| {
            matches!(
                t.state,
                State::NeedsAttention | State::Failed | State::Landing
            )
        })
        .cloned()
        .collect();
    drop(w);
    for t in tasks {
        // An explorer's close has its own window and its own owner (`closer.rs`).
        if matches!(d.store.explore_close(t.id.0), Ok(Some(_))) {
            continue;
        }
        // The owner answered and the answer waits for another task: no reminder, no expiry.
        if crate::deferred::waiting(d, t.id.0) {
            continue;
        }
        // Joined to another task's card (#5060): that card is the one reminded and answered.
        if crate::questiononce::primary_of(d, t.id).is_some() {
            continue;
        }
        let (card, hash, asked, stored) = if t.state == State::NeedsAttention {
            let Some((c, h)) = crate::attention::card_of(d, &t) else {
                continue;
            };
            (c, h, t.state_entered_at.0, None)
        } else {
            let Some(row) = crate::diagnose::pending_card(d, &t) else {
                continue;
            };
            let Some((c, h)) = crate::diagnose::row_card(&row) else {
                continue;
            };
            let stored = serde_json::from_str::<Value>(&row.card).unwrap_or(Value::Null);
            (c, h, row.at_ms, Some(stored))
        };
        let key = format!("{}:{hash}", t.id.0);
        let was = d
            .store
            .health_since(&[REMINDED], 0)
            .unwrap_or_default()
            .iter()
            .any(|r| r.key == key);
        match decide(takeable(&card, stored.as_ref()), asked, now, window, was) {
            Due::Nothing => {}
            Due::Take(i) => {
                if crate::attention::answer_as_expiry(d, t.id, &(i + 1).to_string(), &hash).is_ok()
                {
                    crate::attention::intervene(
                        d,
                        "owner_wait_expired",
                        Some(t.id),
                        crate::health::WHO,
                        &format!("took the recommended option of {:?}", card.ask),
                        "",
                    );
                    taken.push(t.id.0);
                }
            }
            Due::Remind => {
                let _ = d.store.add_health(REMINDED, &key, None, &card.ask, now);
                crate::attention::intervene(
                    d,
                    "owner_wait_reminder",
                    Some(t.id),
                    crate::health::WHO,
                    &format!(
                        "#{} has waited {} h for you: {}",
                        t.id.0,
                        now.saturating_sub(asked) / 3_600_000,
                        step_text(&card)
                    ),
                    "",
                );
                reminded.push(t.id.0);
            }
        }
    }
    (taken, reminded)
}

/// One pass of both rules.
pub fn tick(d: &Arc<Daemon>) {
    let now = now_ms();
    expire(d, now);
    requeue_orphans(d, now);
}

#[cfg(test)]
mod tests {
    use super::*;
    const H: u64 = 3_600_000;

    #[test]
    fn the_window_decides_and_a_reminder_is_sent_once() {
        assert_eq!(decide(Some(0), 0, H - 1, H, false), Due::Nothing);
        assert_eq!(decide(Some(1), 0, H, H, false), Due::Take(1));
        assert_eq!(decide(None, 0, H, H, false), Due::Remind);
        assert_eq!(decide(None, 0, 5 * H, H, true), Due::Nothing);
        assert_eq!(decide(Some(0), 0, 5 * H, 0, false), Due::Nothing);
    }

    #[test]
    fn a_diagnosis_is_not_reminded_before_its_window() {
        assert_eq!(decide(None, 0, 23 * H, 24 * H, false), Due::Nothing);
        assert_eq!(decide(None, 0, 24 * H + 1, 24 * H, false), Due::Remind);
        assert_eq!(decide(None, 0, 30 * H, 24 * H, true), Due::Nothing);
    }

    #[test]
    fn the_reminder_names_the_node_step() {
        let card = Card::from_json(&serde_json::json!({
            "key": "diagnosis",
            "ask": "Run star on a node",
            "why": "needs .test-data",
            "options": [{"label": "Run the star suite on marmot", "recommended": true}]
        }))
        .expect("card");
        let t = step_text(&card);
        assert!(t.contains("Run star on a node"));
        assert!(t.contains("Run the star suite on marmot"));
    }

    #[test]
    fn the_clock_never_takes_an_owner_option() {
        use mason_adapter_api::card::{CardOption, Origin, Who};
        use serde_json::json;
        let card = |who| Card {
            ask: "What now?".into(),
            why: String::new(),
            options: vec![
                CardOption {
                    label: "Run it again".into(),
                    recommended: true,
                    who,
                    ..Default::default()
                },
                CardOption {
                    label: "Cancel it".into(),
                    ..Default::default()
                },
            ],
            evidence: vec![],
            links: vec![],
            key: "diagnosis:1".into(),
            origin: Origin::Agent,
            problems: vec![],
            multi_select: false,
        };
        let stored =
            json!({"options": [{"action": {"action": "retry"}}, {"action": {"action": "cancel"}}]});
        assert_eq!(takeable(&card(Who::Mason), Some(&stored)), Some(0));
        assert_eq!(takeable(&card(Who::Owner), Some(&stored)), None);
        assert_eq!(takeable(&card(Who::Both), Some(&stored)), None);
    }

    #[test]
    fn low_risk_keys() {
        assert!(low_risk_key("explore-close"));
        assert!(low_risk_key("low-risk:cleanup"));
        assert!(!low_risk_key("trust:selfguard"));
        assert!(!low_risk_key(""));
    }

    #[test]
    fn a_cause_card_holds_until_its_ttl() {
        assert!(cause_holds(0, 5 * H, 6));
        assert!(!cause_holds(0, 6 * H, 6));
        assert!(cause_holds(0, 99 * H, 0));
    }

    #[test]
    fn refused_requeues_do_not_use_up_the_days_limit() {
        let row = |key: &str, detail: &str| HealthRow {
            id: 0,
            at_ms: 0,
            kind: REQUEUED.into(),
            key: key.into(),
            session: None,
            detail: detail.into(),
        };
        let refused = "40 min in landing: Err(\"#7 has a live run: 2 min ago\")";
        let mut day = vec![row("7", refused); MAX_REQUEUES_PER_DAY];
        let made = requeues_made(&day, "7");
        assert_eq!(made, 0);
        assert!(orphaned(State::Landing, DAY_MS, false, 30, made));
        // The same reason is not written again, whatever its figures; another one is.
        let later = "95 min in landing: Err(\"#7 has a live run: 11 min ago\")";
        assert!(!new_refusal(&day, "7", later));
        assert!(new_refusal(&day, "8", later));
        assert!(new_refusal(
            &day,
            "7",
            "95 min in landing: Err(\"already retried\")"
        ));
        day.extend(vec![
            row("7", "40 min in landing: Ok((Landing, \"land\"))");
            MAX_REQUEUES_PER_DAY
        ]);
        let made = requeues_made(&day, "7");
        assert!(!orphaned(State::Landing, DAY_MS, false, 30, made));
    }

    #[test]
    fn only_a_landing_task_nothing_holds_is_orphaned() {
        let m = 30 * 60_000;
        assert!(orphaned(State::Landing, m, false, 30, 0));
        assert!(!orphaned(State::Landing, m - 1, false, 30, 0));
        assert!(!orphaned(State::Landing, m, true, 30, 0));
        assert!(!orphaned(State::Landing, m, false, 0, 0));
        assert!(!orphaned(State::Landing, m, false, 30, 3));
        assert!(!orphaned(State::Testing, m, false, 30, 0));
    }
}
