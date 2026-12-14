// SPDX-License-Identifier: GPL-3.0-or-later

//! A restart reopens a landing batch that was in its first verification instead of abandoning
//! it (#2033).
//!
//! The runs of such a batch outlive the daemon: a node job is found again from its record in the
//! batch's log directory, and a local step host is found again by its tree. Both are named by
//! the batch id and round, so a batch started again under the same id, in the same integration
//! worktree, with the same tasks at the same heads, attaches to what is already running. Nothing
//! else is trusted: a head that moved, a task that did not come back, a worktree that no longer
//! holds the verified tree, a batch stacked, forced or promoting: the batch
//! is abandoned as before, and its note says which. A batch in a later round (a red one
//! re-running or splitting, #2089) is reopened the same way, in that round: the verdicts of its
//! split are in the store (`batch_runs`), so the search replays over them and runs only what had
//! no verdict, attaching to the runs still out.
//!
//! This module holds the pure decisions; `landing.rs` acts on them.

use crate::daemon::now_ms;
use crate::Daemon;
use mason_core::ProjectId;
use mason_store::{BatchRow, HeldBackRow, ResumeRow};
use std::sync::Arc;

/// How long the tasks of an offered batch get to rejoin the landing queue after a start.
pub const REJOIN_GRACE_MS: u64 = 180_000;

/// A batch of a dead daemon that may be started again under its own id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub batch: u64,
    pub project: String,
    /// The members and the head each had when the batch was verified, in landing order.
    pub tasks: Vec<(u64, String)>,
    /// The integration head that was verified.
    pub head: String,
    /// The base tip the batch was built on.
    pub base: String,
    /// The integration slot (worktree) it ran in.
    pub slot: usize,
    /// The verification round it was in (a red batch splitting is in a later one).
    pub round: u64,
    /// When the offer was made (ms since the epoch).
    pub since_ms: u64,
    /// The members the batch held back before the restart (deferred to the next batch, or sent
    /// back), which the reopened batch reports again (#2616). They are not in `tasks`.
    pub held_back: Vec<HeldBackRow>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// Not every task is back yet.
    Wait,
    /// Start the batch again.
    Reopen,
    /// Abandon it, for this reason.
    Drop(String),
}

/// Prefix of a resume row's `heads` that says why the batch kept nothing to resume from
/// (`skipped:forced`, `skipped:stacked on #N`).
pub const SKIPPED: &str = "skipped:";

/// `task:head,task:head` as kept by the store.
pub fn parse_heads(s: &str) -> Option<Vec<(u64, String)>> {
    let v: Vec<(u64, String)> = s
        .split(',')
        .filter(|x| !x.is_empty())
        .map(|x| {
            let (t, h) = x.split_once(':')?;
            Some((t.parse().ok()?, h.to_string()))
        })
        .collect::<Option<_>>()?;
    (!v.is_empty()).then_some(v)
}

pub fn format_heads(v: &[(u64, String)]) -> String {
    v.iter()
        .map(|(t, h)| format!("{t}:{h}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Can this unfinished batch of a dead daemon be reopened? `Err` says why not.
pub fn classify(b: &BatchRow, resume: Option<&ResumeRow>, now_ms: u64) -> Result<Offer, String> {
    if !matches!(b.phase.as_str(), "verifying" | "red" | "waiting") {
        return Err(format!(
            "it was {}; only a batch verifying, red or waiting is reopened",
            b.phase
        ));
    }
    let r = resume.ok_or(
        "it has no resume record (none was written by this or an older daemon, or it was pruned)",
    )?;
    if let Some(why) = r.heads.strip_prefix(SKIPPED) {
        return Err(format!("it was {why}, so it kept no record to resume from"));
    }
    let tasks = parse_heads(&r.heads).ok_or("its resume record could not be read")?;
    Ok(Offer {
        batch: b.id,
        project: b.project.clone(),
        tasks,
        head: b.head.clone(),
        base: r.base.clone(),
        slot: r.slot as usize,
        round: b.round.max(1),
        since_ms: now_ms,
        held_back: vec![],
    })
}

/// Pure: may the offered batch start again, given the queue as it is (`task`, `head`)?
pub fn decide(o: &Offer, waiting: &[(u64, String)], now_ms: u64) -> Decision {
    let mut missing = vec![];
    for (t, h) in &o.tasks {
        match waiting.iter().find(|w| w.0 == *t) {
            Some(w) if w.1 != *h => {
                return Decision::Drop(format!("the head of task #{t} moved"));
            }
            Some(_) => {}
            None => missing.push(*t),
        }
    }
    if missing.is_empty() {
        return Decision::Reopen;
    }
    if now_ms >= o.since_ms.saturating_add(REJOIN_GRACE_MS) {
        let list: Vec<String> = missing.iter().map(|t| format!("#{t}")).collect();
        return Decision::Drop(format!(
            "{} did not rejoin the landing queue within {} s (retried, canceled, parked or still working)",
            list.join(", "),
            REJOIN_GRACE_MS / 1000
        ));
    }
    Decision::Wait
}

/// At a project's first coordinator pass after a start: offer the batches that can be
/// reopened, abandon the rest (their step hosts are stopped) with the reason in their note.
pub fn on_start(d: &Arc<Daemon>, pid: ProjectId, project: &str) {
    let now = now_ms();
    let mut offers = vec![];
    for b in d.store.batches(Some(project), 50).unwrap_or_default() {
        if b.finished_at.is_some() {
            continue;
        }
        let resume = d.store.batch_resume(b.id).ok().flatten();
        match classify(&b, resume.as_ref(), now) {
            Ok(mut o) => {
                o.held_back = d.store.batch_held_back(b.id).unwrap_or_default();
                offers.push(o)
            }
            Err(why) => abandon_one(d, &b, &why, now),
        }
    }
    d.landing.set_offers(pid, offers);
    let _ = d.store.prune_batch_resume();
}

fn abandon_one(d: &Arc<Daemon>, b: &BatchRow, why: &str, now: u64) {
    crate::takeover_cost::batch(d, b.id, "abandoned", why);
    let _ = d.store.abandon_batch(
        b.id,
        &format!("the daemon restarted; {why}; its tasks were queued again"),
        now,
    );
    d.stop_hosts(&format!("b{}-", b.id));
}

/// At daemon start, for every unfinished batch of `project` that cannot be reopened: abandon it
/// now. Batches that can be reopened are left for the coordinator's first pass.
pub fn abandon_unreopenable(d: &Arc<Daemon>, project: &str, now: u64) {
    for b in d.store.batches(Some(project), 50).unwrap_or_default() {
        if b.finished_at.is_some() {
            continue;
        }
        let resume = d.store.batch_resume(b.id).ok().flatten();
        if let Err(why) = classify(&b, resume.as_ref(), now) {
            abandon_one(d, &b, &why, now);
        }
    }
}

/// Abandon an offered batch that cannot be reopened, saying why.
pub fn give_up(d: &Arc<Daemon>, o: &Offer, why: &str) {
    crate::takeover_cost::batch(
        d,
        o.batch,
        "abandoned",
        &format!("could not be reopened: {why}"),
    );
    let _ = d.store.abandon_batch(
        o.batch,
        &format!(
            "the daemon restarted; it could not be reopened: {why}; its tasks were queued again"
        ),
        now_ms(),
    );
    d.stop_hosts(&format!("b{}-", o.batch));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer() -> Offer {
        Offer {
            batch: 7,
            project: "p".into(),
            tasks: vec![(1, "aa".into()), (2, "bb".into())],
            head: "h".into(),
            base: "b".into(),
            slot: 1,
            round: 1,
            since_ms: 1_000,
            held_back: vec![],
        }
    }

    fn row(phase: &str, round: u64) -> BatchRow {
        BatchRow {
            id: 7,
            project: "p".into(),
            at: 0,
            finished_at: None,
            phase: phase.into(),
            tasks: "1,2".into(),
            landed: String::new(),
            parked: String::new(),
            note: String::new(),
            head: "h".into(),
            round,
            base_tip: String::new(),
        }
    }

    #[test]
    fn heads_round_trip() {
        let v = vec![(1, "aa".to_string()), (22, "bb".to_string())];
        assert_eq!(parse_heads(&format_heads(&v)), Some(v));
        assert_eq!(parse_heads(""), None);
        assert_eq!(parse_heads("x:y"), None);
    }

    #[test]
    fn only_a_first_verification_with_a_record_is_offered() {
        let r = ResumeRow {
            heads: "1:aa,2:bb".into(),
            base: "b".into(),
            slot: 1,
        };
        let o = classify(&row("verifying", 1), Some(&r), 5).unwrap();
        assert_eq!(o.tasks.len(), 2);
        assert_eq!(o.slot, 1);
        assert!(classify(&row("red", 2), Some(&r), 5).is_ok());
        assert!(classify(&row("waiting", 2), Some(&r), 5).is_ok());
        assert!(classify(&row("promoting", 1), Some(&r), 5)
            .unwrap_err()
            .contains("promoting"));
        // A red batch in a later round is reopened in that round (#2089).
        assert_eq!(
            classify(&row("verifying", 2), Some(&r), 5).unwrap().round,
            2
        );
        assert!(classify(&row("verifying", 1), None, 5)
            .unwrap_err()
            .contains("no resume record"));
        let sk = ResumeRow {
            heads: format!("{SKIPPED}stacked on #4"),
            base: "b".into(),
            slot: 1,
        };
        let e = classify(&row("verifying", 1), Some(&sk), 5).unwrap_err();
        assert!(e.contains("stacked on #4"), "{e}");
        assert!(!e.contains("older daemon"), "{e}");
    }

    #[test]
    fn it_reopens_when_every_task_is_back_at_its_head() {
        let q = vec![
            (2, "bb".to_string()),
            (1, "aa".to_string()),
            (9, "zz".into()),
        ];
        assert_eq!(decide(&offer(), &q, 2_000), Decision::Reopen);
    }

    #[test]
    fn a_task_whose_head_moved_drops_a_later_round_batch_with_that_reason() {
        let mut o = offer();
        o.round = 2;
        let q = vec![(1, "aa".to_string()), (2, "moved".to_string())];
        assert_eq!(
            decide(&o, &q, 2_000),
            Decision::Drop("the head of task #2 moved".into())
        );
    }

    #[test]
    fn it_waits_for_a_task_until_the_grace_is_over() {
        let q = vec![(1, "aa".to_string())];
        assert_eq!(decide(&offer(), &q, 2_000), Decision::Wait);
        match decide(&offer(), &q, 1_000 + REJOIN_GRACE_MS) {
            Decision::Drop(w) => assert!(w.contains("#2 did not rejoin")),
            d => panic!("{d:?}"),
        }
    }

    #[test]
    fn a_moved_head_drops_it_at_once() {
        let q = vec![(1, "aa".to_string()), (2, "new".to_string())];
        assert_eq!(
            decide(&offer(), &q, 1_001),
            Decision::Drop("the head of task #2 moved".into())
        );
    }
}
