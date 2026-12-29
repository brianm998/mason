// SPDX-License-Identifier: GPL-3.0-or-later

//! A restart reopens a landing batch that was in its first verification instead of abandoning
//! it (#2033).
//!
//! The runs of such a batch outlive the daemon: a node job is found again from its record in the
//! batch's log directory, and a local step host is found again by its tree. Both are named by
//! the batch id and round, so a batch started again under the same id, in the same integration
//! worktree, with the same tasks at the same heads, attaches to what is already running. Nothing
//! else is trusted: a head that moved, a task that did not come back, a worktree that no longer
//! holds the verified tree, a batch forced: the batch is abandoned as before, and its note says
//! which. A batch stacked on another keeps a record of its parent and is assembled again
//! (re-stacking if the parent is verifying again), and a promoting batch finishes promotion when
//! its head is still a fast-forward of the base, else verifies again (#3346). A batch in a later round (a red one
//! re-running or splitting, #2089) is reopened the same way, in that round: the verdicts of its
//! split are in the store (`batch_runs`), so the search replays over them and runs only what had
//! no verdict, attaching to the runs still out.
//!
//! Members that landed early or were parked before the restart never rejoin the queue, so they
//! are not waited for (#3898): the offer carries them apart, the reopened batch remembers them,
//! and a recorded tree that held them is assembled again from the remaining members.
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
    /// The members still to be verified and the head each had when the batch was verified, in
    /// landing order. The only ones waited for.
    pub tasks: Vec<(u64, String)>,
    /// The members that had landed before the restart (#3898).
    pub landed: Vec<u64>,
    /// The members that had been parked before the restart (#3898).
    pub parked: Vec<u64>,
    /// The batch row's note at the restart, which the reopened batch keeps.
    pub note: String,
    /// The base the batch's first push went onto, or empty.
    pub onto: String,
    /// The recorded tree held a member that is not in `tasks`: it is not the tree of the
    /// remaining ones, so they are assembled again.
    pub tree_stale: bool,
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
    /// The batch it was stacked on when it was verified (#3346). Its tree held that batch's
    /// commits, so it is never resumed as it stands: it re-stacks on the parent if that one is
    /// verifying again, else it is assembled again on the current tip, in this same batch.
    pub stacked_on: Option<u64>,
    /// It was pushing to the base when the daemon died (#3346): see [`promote_plan`].
    pub promoting: bool,
}

impl Offer {
    /// Take the members the batch held back out of the ones waited for (#2616, #3898).
    pub fn hold_back(&mut self, rows: Vec<HeldBackRow>) {
        let before = self.tasks.len();
        self.tasks
            .retain(|(t, _)| !rows.iter().any(|h| h.task == *t));
        self.tree_stale |= self.tasks.len() != before;
        self.held_back = rows;
    }

    /// Has the batch any member left to verify? One with none is finished, not offered.
    pub fn has_work(&self) -> bool {
        !self.tasks.is_empty()
    }
}

/// What a reopened batch that was promoting does (#3346).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum PromotePlan {
    /// The base is still where the batch was built or an ancestor of its head: the verified tree
    /// is resumed and promotion is finished (its results are reused).
    Finish,
    /// The base moved or already holds the head: verify again on the current tip.
    Reverify,
}

/// Pure: may a reopened promoting batch finish promotion? Only when its head is still a
/// fast-forward of the base (`base_is_ancestor_of_head`) and the head is not on the base already
/// (`head_on_base`), a push that may have happened just before the daemon died.
pub fn promote_plan(base_is_ancestor_of_head: bool, head_on_base: bool) -> PromotePlan {
    if base_is_ancestor_of_head && !head_on_base {
        PromotePlan::Finish
    } else {
        PromotePlan::Reverify
    }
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

/// Prefix of a resume row's `heads` for a batch stacked on another: `stacked#N|task:head,...`.
pub const STACKED: &str = "stacked#";

/// The resume record's `heads` of a batch stacked on batch `parent`.
pub fn format_stacked(parent: u64, heads: &str) -> String {
    format!("{STACKED}{parent}|{heads}")
}

/// Split the parent off a resume record's `heads`: `(Some(parent), heads)` when stacked.
pub fn split_stacked(s: &str) -> (Option<u64>, &str) {
    if let Some(rest) = s.strip_prefix(STACKED) {
        if let Some((n, heads)) = rest.split_once('|') {
            if let Ok(n) = n.parse() {
                return (Some(n), heads);
            }
        }
    }
    (None, s)
}

/// `task:head,task:head` as kept by the store (after any `stacked#N|` prefix).
pub fn parse_heads(s: &str) -> Option<Vec<(u64, String)>> {
    let s = split_stacked(s).1;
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

/// Every phase landing leaves an unfinished batch in, and what a restart does with it (#2970):
/// `None` reopens it, `Some(why)` drops it with that reason. A phase landing writes that is not
/// here is dropped as unknown, and the `every_phase_landing_writes_is_reopened_or_named_as_dropped`
/// test fails, so a new phase cannot be forgotten silently.
pub const UNFINISHED_PHASES: &[(&str, Option<&str>)] = &[
    (
        "forming",
        Some("nothing was merged or run yet, so its tasks form the next batch"),
    ),
    (
        "merged",
        Some("its tree was assembled but no verification was recorded for it"),
    ),
    ("verifying", None),
    ("red", None),
    ("waiting", None),
    // Reopened as red at its recorded round: the red verdict is in the store, so the ladder
    // (and the fix rung) starts again from it instead of verifying every task from scratch.
    ("fixing", None),
    // Reopened with its verified tree: it finishes promotion when its head is still a
    // fast-forward of the base, else it verifies again (#3346, see `promote_plan`).
    ("promoting", None),
];

/// The phases of a batch that has ended. A restart never sees them on an unfinished batch.
pub const FINISHED_PHASES: &[&str] = &["landed", "parked", "failed", "yielded", "abandoned"];

/// Mark a batch so a restart does not reopen it: its resume record becomes `SKIPPED` + `why`.
/// Shared by the owner's abandon and the Update now takeover, so the two cannot drift.
pub fn mark_not_to_reopen(store: &mason_store::Store, id: u64, project: &str, why: &str) {
    if let Ok(Some(r)) = store.batch_resume(id) {
        let _ = store.put_batch_resume(
            id,
            project,
            &format!("{SKIPPED}{why}"),
            &r.base,
            r.slot,
            now_ms(),
        );
    }
}

/// Can this unfinished batch of a dead daemon be reopened? `Err` says why not.
pub fn classify(b: &BatchRow, resume: Option<&ResumeRow>, now_ms: u64) -> Result<Offer, String> {
    match UNFINISHED_PHASES.iter().find(|(p, _)| *p == b.phase) {
        Some((_, None)) => {}
        Some((_, Some(why))) => {
            return Err(format!(
                "it was {}; only a batch verifying, red, waiting, fixing, promoting or stacked is \
                 reopened ({why})",
                b.phase
            ));
        }
        None => {
            return Err(format!(
                "it was {}, a phase a restart does not know; only a batch verifying, red, \
                 waiting, fixing, promoting or stacked is reopened",
                b.phase
            ));
        }
    }
    // A record that says why nothing was kept (forced, Update now) is the reason, whatever the
    // phase.
    if let Some(why) = resume.and_then(|r| r.heads.strip_prefix(SKIPPED)) {
        return Err(format!("it was {why}, so it kept no record to resume from"));
    }
    // A batch promoting after a red round (early landing, #1396, or a fix) holds in memory what
    // it landed and parked; a restart would lose that, so only a plain first promotion reopens.
    if b.phase == "promoting" && (b.round > 1 || !b.landed.is_empty() || !b.parked.is_empty()) {
        return Err(
            "it was promoting after a red round, with tasks already landed or parked that a \
             reopened batch would not remember"
                .to_string(),
        );
    }
    let r = resume.ok_or(
        "it has no resume record (none was written by this or an older daemon, or it was pruned)",
    )?;
    let mut tasks = parse_heads(&r.heads).ok_or("its resume record could not be read")?;
    let ids = |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
    let (landed, parked) = (ids(&b.landed), ids(&b.parked));
    let recorded = tasks.len();
    tasks.retain(|(t, _)| !landed.contains(t) && !parked.contains(t));
    Ok(Offer {
        tree_stale: tasks.len() != recorded,
        landed,
        parked,
        note: b.note.clone(),
        onto: b.base_tip.clone(),
        stacked_on: split_stacked(&r.heads).0,
        promoting: b.phase == "promoting",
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

/// Pure: will the new daemon reopen this unfinished batch from its recorded state (#3556)? Such a
/// batch is never waited for or abandoned by a self-update takeover: its runs continue in step
/// hosts and on nodes or GitHub, and the new daemon adopts them.
pub fn survives_restart(b: &BatchRow, resume: Option<&ResumeRow>) -> bool {
    classify(b, resume, 0).is_ok()
}

/// Pure: the batches among `rows` that a restart reopens, as `<project> #<id> (<phase>)`.
pub fn resumed_lines<'a>(
    rows: impl IntoIterator<Item = (&'a BatchRow, Option<&'a ResumeRow>)>,
) -> Vec<String> {
    rows.into_iter()
        .filter(|(b, r)| survives_restart(b, *r))
        .map(|(b, _)| format!("{} #{} ({})", b.project, b.id, b.phase))
        .collect()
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
                o.hold_back(d.store.batch_held_back(b.id).unwrap_or_default());
                if o.has_work() {
                    offers.push(o)
                } else {
                    finish_one(d, &b, now);
                }
            }
            Err(why) => abandon_one(d, &b, &why, now),
        }
    }
    d.landing.set_offers(pid, offers);
    let _ = d.store.prune_batch_resume();
}

fn abandon_one(d: &Arc<Daemon>, b: &BatchRow, why: &str, now: u64) {
    crate::takeover_cost::batch(d, b.id, "abandoned", why);
    discard_runs(d, b.id);
    let _ = d.store.abandon_batch(
        b.id,
        &format!("the daemon restarted; {why}; its tasks were queued again"),
        now,
    );
    d.stop_hosts(&format!("b{}-", b.id));
}

/// The suite runs of a batch that is given up are thrown away with it: its tasks are assembled
/// again in another.
fn discard_runs(d: &Arc<Daemon>, batch: u64) {
    crate::suites::discard_reassembled(
        d,
        &crate::landing::batch_log_dir(d, batch),
        &format!("b{batch}-"),
    );
}

/// A batch with nothing left to verify is over: every member landed or had left it (#3898).
fn finish_one(d: &Arc<Daemon>, b: &BatchRow, now: u64) {
    let phase = if b.landed.is_empty() {
        "parked"
    } else {
        "landed"
    };
    let note = "the daemon restarted; every member had landed or left the batch";
    let note = if b.note.is_empty() {
        note.to_string()
    } else {
        format!("{}; {note}", b.note)
    };
    crate::takeover_cost::batch(d, b.id, "finished", "no member was left to verify");
    let _ = d.store.end_batch_step(b.id, "done", now);
    let _ = d.store.add_batch_step(
        b.id,
        mason_core::landing_step::StepId::Ended.id(),
        b.round,
        now,
    );
    let _ = d.store.end_batch_step(b.id, phase, now);
    let _ = d
        .store
        .set_batch(b.id, phase, &b.landed, &b.parked, &note, &b.head, true, now);
    d.stop_hosts(&format!("b{}-", b.id));
}

/// At daemon start, for every unfinished batch of `project` that cannot be reopened: abandon it
/// now. Batches that can be reopened are left for the coordinator's first pass, and a batch this
/// daemon formed is not a dead daemon's: it is running.
pub fn abandon_unreopenable(d: &Arc<Daemon>, project: &str, now: u64) {
    for b in d.store.batches(Some(project), 50).unwrap_or_default() {
        if b.finished_at.is_some() || b.at >= d.started_ms {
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
    discard_runs(d, o.batch);
    let _ = d.store.abandon_batch(
        o.batch,
        &format!(
            "the daemon restarted; it could not be reopened: {why}; its tasks were queued again"
        ),
        now_ms(),
    );
    d.stop_hosts(&format!("b{}-", o.batch));
}

/// What is known of a run that finished before a restart, for [`kept`] (#2992).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptRun {
    /// Its record is for the same command (and the same batch, round and step: the id says so).
    pub key_match: bool,
    /// Its record is for the integration tree the reopened batch has now.
    pub tree_match: bool,
    /// Its result was collected: the log and the exit or run record are complete.
    pub collected: bool,
    /// It was killed by a signal (a stop, a timeout, the restart).
    pub signal: bool,
    /// It ran out of time.
    pub timed_out: bool,
    /// It was stopped before it ended (land now, force, a skip).
    pub stopped: bool,
}

/// Is a finished run's result the result of the step again? Only in the batch's first round
/// (a later round has its verdicts in the store), and only when the run is the same command over
/// the same tree and ended by itself with its result collected. Green or red does not matter: a
/// red result is a result. Anything cut off or not collected runs again.
pub fn kept(run: &KeptRun, first_round: bool) -> bool {
    first_round
        && run.key_match
        && run.tree_match
        && run.collected
        && !run.signal
        && !run.timed_out
        && !run.stopped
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
            stacked_on: None,
            promoting: false,
            landed: vec![],
            parked: vec![],
            note: String::new(),
            onto: String::new(),
            tree_stale: false,
        }
    }

    fn landed_row(landed: &str) -> (BatchRow, ResumeRow) {
        let mut b = row("red", 2);
        b.landed = landed.into();
        let r = ResumeRow {
            heads: "1:aa,2:bb".into(),
            base: "b".into(),
            slot: 1,
        };
        (b, r)
    }

    #[test]
    fn a_member_that_landed_early_is_not_waited_for() {
        let (b, r) = landed_row("1");
        let o = classify(&b, Some(&r), 1_000).unwrap();
        assert_eq!(o.tasks, vec![(2, "bb".to_string())]);
        assert_eq!(o.landed, vec![1]);
        assert!(o.tree_stale, "the recorded tree held the landed task");
        let q = vec![(2, "bb".to_string())];
        assert_eq!(decide(&o, &q, 1_001), Decision::Reopen);
    }

    #[test]
    fn a_remaining_member_that_is_missing_still_drops_the_batch() {
        let (b, r) = landed_row("1");
        let o = classify(&b, Some(&r), 1_000).unwrap();
        assert_eq!(decide(&o, &[], 1_001), Decision::Wait);
        match decide(&o, &[], 1_000 + REJOIN_GRACE_MS) {
            Decision::Drop(w) => assert!(w.starts_with("#2 did not rejoin"), "{w}"),
            d => panic!("{d:?}"),
        }
    }

    #[test]
    fn a_batch_with_every_member_landed_is_not_offered() {
        let (b, r) = landed_row("1,2");
        let o = classify(&b, Some(&r), 1_000).unwrap();
        assert!(!o.has_work());
        assert_eq!(o.landed, vec![1, 2]);
        assert!(
            survives_restart(&b, Some(&r)),
            "it is finished, not abandoned"
        );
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
        assert!(
            classify(&row("promoting", 1), Some(&r), 5)
                .unwrap()
                .promoting
        );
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
    fn a_fixing_batch_is_reopened_as_red() {
        // #1599 and #1602 (2026-12-15) were abandoned in `fixing` and every suite ran again.
        let r = ResumeRow {
            heads: "1:aa,2:bb".into(),
            base: "b".into(),
            slot: 3,
        };
        let o = classify(&row("fixing", 2), Some(&r), 5).unwrap();
        assert_eq!(o.round, 2, "it starts again in the round it was fixing");
        assert_eq!(o.tasks, vec![(1, "aa".to_string()), (2, "bb".to_string())]);
        assert_eq!(o.slot, 3);
        assert_eq!(o.head, "h");
        // Without its resume record it is still dropped, saying so.
        assert!(classify(&row("fixing", 2), None, 5)
            .unwrap_err()
            .contains("no resume record"));
    }

    #[test]
    fn a_stacked_record_round_trips_and_keeps_its_parent() {
        let h = format_stacked(4, "1:aa,2:bb");
        assert_eq!(split_stacked(&h), (Some(4), "1:aa,2:bb"));
        assert_eq!(split_stacked("1:aa"), (None, "1:aa"));
        assert_eq!(parse_heads(&h).unwrap().len(), 2);
        let r = ResumeRow {
            heads: h,
            base: "b".into(),
            slot: 2,
        };
        let o = classify(&row("verifying", 1), Some(&r), 5).unwrap();
        assert_eq!(o.stacked_on, Some(4));
        assert!(!o.promoting);
    }

    #[test]
    fn promotion_finishes_only_on_a_fast_forward_not_yet_pushed() {
        assert_eq!(promote_plan(true, false), PromotePlan::Finish);
        assert_eq!(promote_plan(false, false), PromotePlan::Reverify);
        assert_eq!(promote_plan(true, true), PromotePlan::Reverify);
    }

    #[test]
    fn a_dropped_phase_says_why_and_an_unknown_one_is_named() {
        let r = ResumeRow {
            heads: "1:aa".into(),
            base: "b".into(),
            slot: 1,
        };
        assert!(classify(&row("promoting", 1), Some(&r), 5).is_ok());
        assert!(classify(&row("promoting", 2), Some(&r), 5).is_err());
        let e = classify(&row("forming", 1), Some(&r), 5).unwrap_err();
        assert!(e.contains("next batch"), "{e}");
        let e = classify(&row("sideways", 1), Some(&r), 5).unwrap_err();
        assert!(e.contains("sideways") && e.contains("does not know"), "{e}");
    }

    /// The string literal given as the phase (the second argument) of each `.record(` and
    /// `.set_batch(` call in landing.rs, and the phase a batch is inserted with.
    fn phases_landing_writes() -> std::collections::BTreeSet<String> {
        let src = include_str!("landing.rs");
        let mut out = std::collections::BTreeSet::new();
        for pat in ["self.record(", ".set_batch("] {
            for (i, _) in src.match_indices(pat) {
                let rest = &src[i + pat.len()..];
                let Some(comma) = rest.find(',') else {
                    continue;
                };
                let arg = rest[comma + 1..].trim_start();
                if let Some(lit) = arg.strip_prefix('"') {
                    if let Some(end) = lit.find('"') {
                        out.insert(lit[..end].to_string());
                    }
                }
            }
        }
        let store = include_str!("../../store/src/lib.rs");
        for (i, _) in store.match_indices("INSERT INTO batches(") {
            let rest = &store[i..];
            let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
            for p in UNFINISHED_PHASES.iter().map(|(p, _)| *p) {
                if line.contains(&format!("'{p}'")) {
                    out.insert(p.to_string());
                }
            }
        }
        out
    }

    #[test]
    fn every_phase_landing_writes_is_reopened_or_named_as_dropped() {
        let written = phases_landing_writes();
        // The scan itself must see the phases this module is about, or it proves nothing.
        for p in [
            "forming",
            "merged",
            "verifying",
            "red",
            "waiting",
            "fixing",
            "promoting",
        ] {
            assert!(
                written.contains(p),
                "the scan of landing.rs missed {p}: {written:?}"
            );
        }
        for p in &written {
            let known = UNFINISHED_PHASES.iter().any(|(q, _)| q == p)
                || FINISHED_PHASES.contains(&p.as_str());
            assert!(
                known,
                "landing writes batch phase {p:?}, which reopen::UNFINISHED_PHASES neither \
                 reopens nor drops with a reason"
            );
        }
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

    fn done() -> KeptRun {
        KeptRun {
            key_match: true,
            tree_match: true,
            collected: true,
            signal: false,
            timed_out: false,
            stopped: false,
        }
    }

    #[test]
    fn a_finished_clean_run_of_the_same_tree_is_kept() {
        assert!(kept(&done(), true));
    }

    #[test]
    fn an_uncollected_or_cut_run_is_not_kept() {
        for run in [
            KeptRun {
                collected: false,
                ..done()
            },
            KeptRun {
                signal: true,
                ..done()
            },
            KeptRun {
                timed_out: true,
                ..done()
            },
            KeptRun {
                stopped: true,
                ..done()
            },
        ] {
            assert!(!kept(&run, true), "{run:?}");
        }
    }

    #[test]
    fn another_tree_or_key_is_not_kept() {
        assert!(!kept(
            &KeptRun {
                tree_match: false,
                ..done()
            },
            true
        ));
        assert!(!kept(
            &KeptRun {
                key_match: false,
                ..done()
            },
            true
        ));
    }

    #[test]
    fn a_later_round_is_not_kept() {
        assert!(!kept(&done(), false));
    }
}
