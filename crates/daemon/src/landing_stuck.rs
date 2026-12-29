// SPDX-License-Identifier: GPL-3.0-or-later

//! Stuck, judged per landing step (#2659). Display and one alert only: no verdict, hold, retry
//! or re-dispatch reads anything here.
//!
//! Progress means change: a step's "last progress" is the latest step entry, change of a
//! progress figure or of its detail line, or new run output. A poll that returns the same data,
//! or a heartbeat, is not progress ([`Tracker`]). Then [`judge`] says, for the step the batch is
//! in, whether it is stuck, warns or is fine, and names the step in the reason.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::batch_progress::QUIET_LIMIT_MS;

/// With no history, a step without a progress figure is stuck after this long.
pub const NO_HISTORY_MS: u64 = 30 * 60_000;
/// No step without a figure is called stuck before this long, whatever its usual time.
pub const FLOOR_MS: u64 = 10 * 60_000;
/// A wait for capacity warns after this long when the step has no usual time to go by.
pub const WAIT_WARN_MS: u64 = 30 * 60_000;
/// Fewest finished stays that make a usual time.
pub const MIN_SAMPLES: usize = 3;

/// The key an alert of a stuck batch has, per batch: `landing:<project>:landing-stuck:b<batch>`.
pub const ALERT: &str = "landing-stuck";

/// What the judge reads of the batch's current step.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub step: String,
    pub name: String,
    pub round: u32,
    pub entered_ms: u64,
    /// The step's detail line ("resolving conflicts in #123").
    pub detail: String,
    /// `(done, total, unit)` when the step has a progress figure.
    pub figure: Option<(u64, u64, String)>,
    /// What the step waits on for capacity ("a node", "CI queued"), empty when nothing.
    pub waiting: String,
    /// When the wait began, as far as seen.
    pub wait_since_ms: u64,
    /// The latest change of figure, detail or run output (at least the step's entry).
    pub progress_ms: u64,
    /// The runs' own stale limit; the quiet limit is at least this.
    pub run_stale_ms: u64,
    /// The median of finished stays in this step, with at least [`MIN_SAMPLES`] of them.
    pub typical_ms: Option<u64>,
    /// The batch ahead of a stacked or forming batch, and the step it is stuck in, if it is.
    pub ahead: Option<(u64, Option<String>)>,
    pub now: u64,
}

/// The judge's answer for a step it has an opinion on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// `stuck` or `warn`.
    pub severity: &'static str,
    pub reason: String,
    /// The step id the batch is stuck in; empty for a warning.
    pub stuck_step: String,
}

fn mins(ms: u64) -> u64 {
    ms / 60_000
}

/// The usual time of a step: the median of its finished stays, from at least three.
pub fn typical(mut stays: Vec<u64>) -> Option<u64> {
    if stays.len() < MIN_SAMPLES {
        return None;
    }
    stays.sort_unstable();
    Some(stays[stays.len() / 2])
}

// b882f0f8b4 shortened promotions by reading the base tip once per pass.
const PROMOTION_SINCE_MS: u64 = 1_797_827_721_000;
const FOLD: &str = "promoting:fold";

fn history_key(step: &str, folded: bool) -> &str {
    if step == "promoting" && folded {
        FOLD
    } else {
        step
    }
}

fn is_fold(detail: &str, promote: Option<&crate::batch_progress::Promote>) -> bool {
    detail.starts_with("re-checking (fold ") || promote.is_some_and(|p| p.fold > 0)
}

/// Finished stays per step id, from a project's recent step rows: a stay is an entry that was
/// left, and not skipped or interrupted.
fn stays_by_step(
    rows: &[mason_store::BatchStepRow],
    fold_times: &[(u64, u64)],
    folded_batches: &HashSet<u64>,
) -> HashMap<String, Vec<u64>> {
    let mut out: HashMap<String, Vec<u64>> = HashMap::new();
    // Only the last promotion can be the one described by the landed batch note.
    let mut seen = HashSet::new();
    for r in rows.iter().rev() {
        let mut folded = false;
        if r.step == "promoting" {
            if r.entered_at < PROMOTION_SINCE_MS {
                continue;
            }
            folded = seen.insert(r.batch) && folded_batches.contains(&r.batch)
                || fold_times.iter().any(|&(batch, at)| {
                    batch == r.batch
                        && at >= r.entered_at
                        && r.left_at.is_some_and(|left| at <= left)
                });
        }
        let Some(left) = r.left_at else { continue };
        if matches!(r.outcome.as_str(), "skipped" | "interrupted") {
            continue;
        }
        out.entry(history_key(&r.step, folded).to_owned())
            .or_default()
            .push(left.saturating_sub(r.entered_at));
    }
    out
}

/// When a step without a figure counts as stuck: three times its usual time (ten minutes at
/// least), or 30 minutes without history.
pub fn limit_without_figure(typical_ms: Option<u64>) -> u64 {
    typical_ms.map_or(NO_HISTORY_MS, |t| t.saturating_mul(3).max(FLOOR_MS))
}

/// When a wait for capacity warns: three times its usual length, or 30 minutes.
pub fn wait_warn_after(typical_ms: Option<u64>) -> u64 {
    typical_ms.map_or(WAIT_WARN_MS, |t| t.saturating_mul(3).max(FLOOR_MS))
}

fn usually(typical_ms: Option<u64>) -> String {
    typical_ms.map_or(String::new(), |t| format!(" (usually {} min)", mins(t)))
}

/// The batch number a stacked batch's detail line names: "waiting for batch #7 (step suites)".
pub fn ahead_of(detail: &str) -> Option<u64> {
    let at = detail.find("batch #")? + "batch #".len();
    let digits: String = detail[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// What a queued task waits behind: "behind batch #7, step suites 3 of 5, 12 min" (#2659).
pub fn behind_text(batch: u64, step: &str, figure: Option<(u64, u64)>, in_step_ms: u64) -> String {
    let fig = figure.map_or(String::new(), |(d, t)| format!(" {d} of {t}"));
    format!(
        "behind batch #{batch}, step {step}{fig}, {} min",
        mins(in_step_ms)
    )
}

/// A queued task's reason with the batch and step it waits behind in place of the plain
/// "behind N batch(es)"; any other reason (a freeze, a pause, a window) stays.
pub fn with_batch_ahead(why: String, ahead: Option<String>) -> String {
    match ahead {
        Some(a) if why.starts_with("behind ") => a,
        _ => why,
    }
}

/// Is the batch stacked on, or forming behind, another one?
pub fn is_behind(step: &str) -> bool {
    matches!(step, "waiting_ahead" | "forming")
}

/// Judge the step. `None`: nothing to say.
pub fn judge(f: &Facts) -> Option<Verdict> {
    // A batch behind another one is only as stuck as that one.
    if is_behind(&f.step) {
        if let Some((n, stuck_in)) = &f.ahead {
            return stuck_in.as_ref().map(|s| Verdict {
                severity: "stuck",
                reason: format!("waiting behind batch #{n}, which is stuck in {s}"),
                stuck_step: f.step.clone(),
            });
        }
    }
    // Its time belongs to the batch ahead, which has its own rule (#3231).
    if f.step == "waiting_ahead" {
        return None;
    }
    let now = f.now;
    let said = if f.detail.is_empty() {
        f.name.as_str()
    } else {
        f.detail.as_str()
    };
    // Held for capacity is not stuck, but a long wait is worth a word.
    if !f.waiting.is_empty() {
        let since = if f.wait_since_ms > 0 {
            f.wait_since_ms
        } else {
            f.entered_ms
        };
        let waited = now.saturating_sub(since);
        return (waited > wait_warn_after(f.typical_ms)).then(|| Verdict {
            severity: "warn",
            reason: format!(
                "{} is waiting for {} since {}, {} min{}",
                f.step,
                f.waiting,
                crate::update::clock_at(since),
                mins(waited),
                usually(f.typical_ms)
            ),
            stuck_step: String::new(),
        });
    }
    if let Some((done, total, unit)) = &f.figure {
        let quiet = now.saturating_sub(f.progress_ms);
        // A fold reports a figure during re-check and drops it for the push.
        // Give both phases the same grace period while history accumulates.
        let fallback = if f.step == "promoting" && (unit == "folds" || is_fold(&f.detail, None)) {
            NO_HISTORY_MS
        } else {
            0
        };
        let limit = QUIET_LIMIT_MS
            .max(f.run_stale_ms)
            // The usual time is a median, which half of all normal runs pass.
            .max(f.typical_ms.map_or(fallback, |t| t.saturating_mul(2)));
        return (quiet > limit).then(|| Verdict {
            severity: "stuck",
            reason: format!(
                "stuck in {}: {said}, no progress for {} min at {done} of {total} {unit}{}; last: {}",
                f.step,
                mins(quiet),
                usually(f.typical_ms),
                last_seen(f)
            ),
            stuck_step: f.step.clone(),
        });
    }
    let stay = now.saturating_sub(f.entered_ms);
    (stay > limit_without_figure(f.typical_ms)).then(|| Verdict {
        severity: "stuck",
        reason: format!(
            "stuck in {}: {said} for {} min{}; last: {}",
            f.step,
            mins(stay),
            usually(f.typical_ms),
            last_seen(f)
        ),
        stuck_step: f.step.clone(),
    })
}

/// What was last seen of the step, with when.
fn last_seen(f: &Facts) -> String {
    let at = crate::update::clock_at(f.progress_ms);
    if f.detail.is_empty() {
        format!("nothing new since {at}")
    } else {
        format!("{} at {at}", f.detail)
    }
}

/// A batch, scoped by its daemon (two daemons in one process number their batches alike).
pub type Key = (usize, u64);

fn key_of(d: &crate::daemon::Daemon, batch: u64) -> Key {
    (std::ptr::from_ref(d) as usize, batch)
}

/// What the tracker keeps of one batch's current step.
#[derive(Clone, Debug)]
struct Seen {
    step: String,
    round: u32,
    fingerprint: u64,
    changed_ms: u64,
    wait_since_ms: u64,
}

/// Remembers, per batch, when the current step's data last changed (a pure state machine: the
/// caller passes the clock).
#[derive(Debug, Default)]
pub struct Tracker {
    seen: HashMap<Key, Seen>,
}

impl Tracker {
    /// Note what the step shows now. Returns `(last change, wait start)`: the first sight of a
    /// step counts as a change (after a restart nothing older is known); so does a new
    /// fingerprint; the same one does not, however often it is
    /// read. The wait start is when `waiting` was first seen non-empty, 0 when it is not.
    #[allow(clippy::too_many_arguments)]
    pub fn observe(
        &mut self,
        batch: Key,
        step: &str,
        round: u32,
        fingerprint: u64,
        waiting: bool,
        now: u64,
    ) -> (u64, u64) {
        let fresh = self
            .seen
            .get(&batch)
            .is_none_or(|s| s.step != step || s.round != round);
        let s = self.seen.entry(batch).or_insert_with(|| Seen {
            step: step.to_string(),
            round,
            fingerprint,
            changed_ms: now,
            wait_since_ms: 0,
        });
        if fresh {
            *s = Seen {
                step: step.to_string(),
                round,
                fingerprint,
                changed_ms: now,
                wait_since_ms: 0,
            };
        } else if s.fingerprint != fingerprint {
            s.fingerprint = fingerprint;
            s.changed_ms = now;
        }
        match (waiting, s.wait_since_ms) {
            (true, 0) => s.wait_since_ms = now,
            (false, _) => s.wait_since_ms = 0,
            _ => {}
        }
        (s.changed_ms, s.wait_since_ms)
    }
}

/// A hash of what shows progress: the figure, the detail and the run lines. Nothing that
/// changes only with the clock may be in it.
pub fn fingerprint(figure: &Option<(u64, u64, String)>, detail: &str, runs: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    figure.hash(&mut h);
    detail.hash(&mut h);
    runs.hash(&mut h);
    h.finish()
}

static TRACKER: Mutex<Option<Tracker>> = Mutex::new(None);

/// Each open batch's latest verdict, for the batch behind it to inherit: `(batch, stuck step)`.
static STATE: Mutex<Vec<(Key, Option<String>)>> = Mutex::new(Vec::new());

/// The step batch `n` was last judged stuck in, if it was.
pub fn stuck_state(n: Key) -> Option<String> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(b, _)| *b == n)
        .and_then(|(_, s)| s.clone())
}

fn remember(batch: Key, stuck: Option<String>) {
    let mut w = STATE.lock().unwrap_or_else(|e| e.into_inner());
    w.retain(|(b, _)| *b != batch);
    w.push((batch, stuck));
    let over = w.len().saturating_sub(64);
    w.drain(..over);
}

/// Batches whose push a pause holds or held: when the hold ended, `u64::MAX` while it lasts.
static HELD: Mutex<Vec<(Key, u64)>> = Mutex::new(Vec::new());

fn set_held(key: Key, until: u64) {
    let mut w = HELD.lock().unwrap_or_else(|e| e.into_inner());
    w.retain(|(k, _)| *k != key);
    w.push((key, until));
    let over = w.len().saturating_sub(64);
    w.drain(..over);
}

/// The owner's pause holds the batch's push: a wait, not a stuck step (#4266).
pub fn hold(d: &crate::daemon::Daemon, batch: u64) {
    set_held(key_of(d, batch), u64::MAX);
}

/// The hold ended at `now`: the step's time counts from here.
pub fn release(d: &crate::daemon::Daemon, batch: u64, now: u64) {
    set_held(key_of(d, batch), now);
}

fn held_until(key: Key) -> u64 {
    HELD.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| *k == key)
        .map_or(0, |(_, t)| *t)
}

/// What the views show of a batch's current step.
#[derive(Clone, Debug, Default)]
pub struct Assessment {
    pub verdict: Option<Verdict>,
    /// The step's usual time, sent as `typical_ms`.
    pub typical_ms: Option<u64>,
}

/// Judge batch `b`'s current step as shown (`step`, with landing's note and the figure applied)
/// and remember what is seen. `runs` are the batch's run lines (no clock in them);
/// `run_stale_ms` is the runs' own stale limit.
pub fn assess(
    d: &crate::daemon::Daemon,
    b: &mason_store::BatchRow,
    step: &mason_protocol::BatchCurrentStep,
    runs: &[String],
    run_stale_ms: u64,
    now: u64,
) -> Assessment {
    let figure = step
        .progress
        .as_ref()
        .map(|p| (p.done, p.total, p.unit.clone()));
    let print = fingerprint(&figure, &step.detail, runs);
    let (progress_ms, wait_since_ms) = {
        let mut g = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(Tracker::default).observe(
            key_of(d, b.id),
            &step.id,
            step.round,
            print,
            !step.waiting.is_empty(),
            now,
        )
    };
    let promoting = step.id == "promoting";
    let folded = promoting
        && is_fold(
            &step.detail,
            crate::batch_progress::promote_of(b.id).as_ref(),
        );
    let typical_ms = d
        .store
        .project_batch_steps(&b.project, 30)
        .ok()
        .and_then(|rows| {
            let mut folded_batches = HashSet::new();
            let mut times = Vec::new();
            if promoting {
                times = crate::batch_progress::fold_times();
                // After restart, recover folds recorded by landing::owe_moved.
                for batch in d.store.batches(Some(&b.project), 30).ok()? {
                    if batch.note.contains(&format!(
                        "{}batch #{} landed",
                        crate::suites::MOVED_BASE_DEBT,
                        batch.id
                    )) {
                        folded_batches.insert(batch.id);
                    }
                }
            }
            stays_by_step(&rows, &times, &folded_batches).remove(history_key(&step.id, folded))
        })
        .and_then(typical);
    let ahead = is_behind(&step.id)
        .then(|| ahead_of(&step.detail))
        .flatten()
        .map(|n| (n, stuck_state(key_of(d, n))));
    let held = held_until(key_of(d, b.id));
    let facts = Facts {
        step: step.id.clone(),
        name: step.name.clone(),
        round: step.round,
        entered_ms: step.entered_ms.max(held),
        detail: step.detail.clone(),
        figure,
        waiting: step.waiting.clone(),
        wait_since_ms,
        progress_ms: progress_ms.max(held),
        run_stale_ms,
        typical_ms,
        ahead,
        now,
    };
    let verdict = if held == u64::MAX {
        None
    } else {
        judge(&facts)
    };
    remember(
        key_of(d, b.id),
        verdict
            .as_ref()
            .filter(|v| !v.stuck_step.is_empty())
            .map(|v| v.stuck_step.clone()),
    );
    Assessment {
        verdict,
        typical_ms,
    }
}

/// Forget what is kept of batches that are not open.
pub fn forget_closed(open: &HashSet<Key>, scope: usize) {
    let mine = |k: &Key| k.0 != scope || open.contains(k);
    if let Some(t) = TRACKER.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        t.seen.retain(|k, _| mine(k));
    }
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(k, _)| mine(k));
}

/// What the alert of a stuck batch says.
pub fn alert_text(project: &str, batch: u64, v: &Verdict) -> String {
    format!(
        "{project}: batch {batch} is stuck in {}: {}",
        v.stuck_step, v.reason
    )
}

/// What the alert sweep remembers: the step each batch's alert was raised for.
static RAISED: Mutex<Vec<((Key, u64), String)>> = Mutex::new(Vec::new());

/// What to do with a batch's alert: raise it, clear it, or leave it.
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    Raise,
    Clear,
    Keep,
}

/// The alert for a batch: raised once when it turns stuck in a step (and again if it gets stuck
/// in another), cleared when it is not stuck, and not raised at all while `covered` (a CI alert
/// already names it). `raised` is the step the standing alert is for.
pub fn act(stuck_step: Option<&str>, raised: Option<&str>, covered: bool) -> Act {
    match (stuck_step, raised) {
        (Some(_), r) if covered => {
            if r.is_some() {
                Act::Clear
            } else {
                Act::Keep
            }
        }
        (Some(s), Some(r)) if s == r => Act::Keep,
        (Some(_), _) => Act::Raise,
        (None, Some(_)) => Act::Clear,
        (None, None) => Act::Keep,
    }
}

/// Raise, log once and clear the `landing-stuck` alerts of the open batches, from what the
/// views judged: `(project id, batch, verdict)` per open batch.
pub fn sweep(d: &crate::daemon::Daemon, judged: &[(String, u64, Option<Verdict>)]) {
    let projects = d.projects();
    for (project, batch, verdict) in judged {
        let Some((pid, _)) = projects.iter().find(|(_, p)| &p.id == project) else {
            continue;
        };
        let key = format!("{ALERT}:b{batch}");
        let covered = d.landing.alert_raised(*pid, &format!("ci-stuck:b{batch}"))
            || d.landing
                .alert_raised(*pid, &format!("ci-stuck-outside:b{batch}"));
        let stuck = verdict
            .as_ref()
            .filter(|v| v.severity == "stuck" && !v.stuck_step.is_empty());
        let mut w = RAISED.lock().unwrap_or_else(|e| e.into_inner());
        let at = w.iter().position(|(k, _)| *k == (key_of(d, *batch), pid.0));
        let raised = at.map(|i| w[i].1.clone());
        match act(
            stuck.map(|v| v.stuck_step.as_str()),
            raised.as_deref(),
            covered,
        ) {
            Act::Raise => {
                let v = stuck.expect("raise needs a stuck verdict");
                let text = alert_text(project, *batch, v);
                tracing::warn!("{text}");
                d.landing.raise(*pid, &key, "landing", &text);
                match at {
                    Some(i) => w[i].1.clone_from(&v.stuck_step),
                    None => w.push(((key_of(d, *batch), pid.0), v.stuck_step.clone())),
                }
                d.poke();
            }
            Act::Clear => {
                d.landing.clear(*pid, &key);
                if let Some(i) = at {
                    w.remove(i);
                }
                d.poke();
            }
            Act::Keep => {}
        }
    }
    // A batch that is no longer open leaves no alert behind.
    let me = key_of(d, 0).0;
    let open: HashSet<Key> = judged.iter().map(|(_, b, _)| key_of(d, *b)).collect();
    let mut w = RAISED.lock().unwrap_or_else(|e| e.into_inner());
    w.retain(|(((scope, b), p), _)| {
        let keep = *scope != me || open.contains(&(*scope, *b));
        if !keep {
            d.landing()
                .clear(mason_core::ProjectId(*p), &format!("{ALERT}:b{b}"));
        }
        keep
    });
    drop(w);
    forget_closed(&open, me);
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    fn figure_step(progress_ms: u64, now: u64) -> Facts {
        Facts {
            step: "suites".into(),
            name: "Suites".into(),
            entered_ms: 0,
            detail: "suite 3 of 5".into(),
            figure: Some((2, 5, "suites".into())),
            progress_ms,
            now,
            ..Default::default()
        }
    }

    /// (1) A step with a figure that polls the same data turns stuck after the limit; a changed
    /// figure resets the clock.
    #[test]
    fn the_same_data_polled_again_is_not_progress() {
        let mut t = Tracker::default();
        let fig = Some((2, 5, "suites".to_string()));
        let print = fingerprint(&fig, "suite 3 of 5", &[]);
        let (at, _) = t.observe((0, 7), "suites", 1, print, false, 0);
        assert_eq!(at, 0);
        // Polled again and again with the same data: still the entry time.
        for now in [MIN, 5 * MIN, 11 * MIN] {
            assert_eq!(t.observe((0, 7), "suites", 1, print, false, now).0, 0);
        }
        let v = judge(&figure_step(0, 11 * MIN)).expect("stuck");
        assert_eq!(v.severity, "stuck");
        assert_eq!(v.stuck_step, "suites");
        assert!(v.reason.contains("stuck in suites"), "{}", v.reason);
        assert!(v.reason.contains("no progress for 11 min"), "{}", v.reason);
        assert!(judge(&figure_step(0, 9 * MIN)).is_none());
        // A changed figure resets it.
        let fig = Some((3, 5, "suites".to_string()));
        let print = fingerprint(&fig, "suite 4 of 5", &[]);
        let (at, _) = t.observe((0, 7), "suites", 1, print, false, 12 * MIN);
        assert_eq!(at, 12 * MIN);
        assert!(judge(&figure_step(at, 21 * MIN)).is_none());
        assert!(judge(&figure_step(at, 23 * MIN)).is_some());
    }

    #[test]
    fn a_figure_step_quiet_less_than_its_usual_time_is_not_stuck() {
        let mut f = figure_step(20 * MIN, 40 * MIN);
        f.typical_ms = Some(33 * MIN);
        assert!(judge(&f).is_none());
        f.now = 54 * MIN;
        assert!(judge(&f).is_none());
    }

    #[test]
    fn a_figure_step_quiet_past_its_usual_time_is_stuck() {
        let mut f = figure_step(20 * MIN, 87 * MIN);
        f.typical_ms = Some(33 * MIN);
        let v = judge(&f).expect("67 quiet minutes");
        assert_eq!(v.stuck_step, "suites");
        assert!(v.reason.contains("usually 33 min"));
    }

    #[test]
    fn a_fold_recheck_is_judged_by_fold_stays_not_plain_promotions() {
        let start = PROMOTION_SINCE_MS + MIN;
        let stay = |batch, minutes: u64| mason_store::BatchStepRow {
            batch,
            step: "promoting".into(),
            round: 1,
            entered_at: start,
            left_at: Some(start + minutes * MIN),
            outcome: "done".into(),
        };
        let mut rows = vec![stay(1, 0), stay(2, 0), stay(3, 0), stay(4, 15), stay(5, 20)];
        let times = [(4, start + MIN), (5, start + MIN)];
        let notes = HashSet::from([6, 7]);
        rows.push(mason_store::BatchStepRow {
            entered_at: start - 2 * MIN,
            ..stay(7, 90)
        });
        let mut history = stays_by_step(&rows, &times, &notes);
        let mut f = Facts {
            step: "promoting".into(),
            detail: "re-checking (fold 1 of 3)".into(),
            figure: Some((1, 3, "folds".into())),
            now: 29 * MIN,
            ..Default::default()
        };
        let key = history_key(&f.step, is_fold(&f.detail, None));
        assert_eq!(history[key].len(), 2);
        f.typical_ms = typical(history.remove(key).unwrap());
        assert_eq!(f.typical_ms, None);
        assert!(judge(&f).is_none());
        f.now = 31 * MIN;
        assert!(judge(&f).is_some());
        f.figure = None;
        f.detail = "pushing".into();
        f.now = 29 * MIN;
        assert!(judge(&f).is_none());
        rows.push(stay(6, 25));
        let mut history = stays_by_step(&rows, &times, &notes);
        let push = crate::batch_progress::Promote {
            fold: 1,
            step: "pushing".into(),
            ..Default::default()
        };
        f.typical_ms = typical(
            history
                .remove(history_key(&f.step, is_fold(&f.detail, Some(&push))))
                .unwrap(),
        );
        assert_eq!(f.typical_ms, Some(20 * MIN));
        f.now = 38 * MIN;
        assert!(judge(&f).is_none());
        f.now = 61 * MIN;
        assert_eq!(judge(&f).unwrap().stuck_step, "promoting");
        f.typical_ms = typical(history.remove("promoting").unwrap());
        assert_eq!(f.typical_ms, Some(0));
        f.now = 11 * MIN;
        assert!(judge(&f).is_some());
    }

    #[test]
    fn a_runs_own_stale_time_raises_the_limit() {
        let mut f = figure_step(0, 30 * MIN);
        f.run_stale_ms = 45 * MIN;
        assert!(judge(&f).is_none());
        f.now = 46 * MIN;
        assert!(judge(&f).is_some());
    }

    /// (2) A step without a figure uses the median of three recorded stays; with fewer, 30 min.
    #[test]
    fn a_step_without_a_figure_goes_by_its_usual_time() {
        let rows = |stays: &[u64]| -> Vec<mason_store::BatchStepRow> {
            stays
                .iter()
                .enumerate()
                .map(|(i, s)| mason_store::BatchStepRow {
                    batch: i as u64,
                    step: "merging".into(),
                    round: 1,
                    entered_at: 1_000,
                    left_at: Some(1_000 + s * MIN),
                    outcome: "done".into(),
                })
                .collect()
        };
        let three = typical(
            stays_by_step(&rows(&[2, 4, 30]), &[], &HashSet::new())
                .remove("merging")
                .unwrap(),
        );
        assert_eq!(three, Some(4 * MIN));
        assert_eq!(typical(vec![MIN, 2 * MIN]), None);
        // Open and skipped stays are not stays.
        let mut r = rows(&[4]);
        r.push(mason_store::BatchStepRow {
            left_at: None,
            ..r[0].clone()
        });
        r.push(mason_store::BatchStepRow {
            outcome: "skipped".into(),
            ..r[0].clone()
        });
        assert_eq!(stays_by_step(&r, &[], &HashSet::new())["merging"].len(), 1);
        let at = |typical_ms, stay| Facts {
            step: "merging".into(),
            name: "Merging".into(),
            detail: "resolving conflicts in #123".into(),
            typical_ms,
            now: stay,
            ..Default::default()
        };
        // Usually 4 min: the limit is the 10-minute floor... and 12 min is stuck.
        assert!(judge(&at(Some(4 * MIN), 9 * MIN)).is_none());
        let v = judge(&at(Some(4 * MIN), 52 * MIN)).expect("stuck");
        assert!(
            v.reason.starts_with(
                "stuck in merging: resolving conflicts in #123 for 52 min (usually 4 min)"
            ),
            "{}",
            v.reason
        );
        // Three times a 20-minute usual stay is an hour.
        assert!(judge(&at(Some(20 * MIN), 59 * MIN)).is_none());
        assert!(judge(&at(Some(20 * MIN), 61 * MIN)).is_some());
        // No history: 30 minutes.
        assert!(judge(&at(None, 29 * MIN)).is_none());
        assert!(judge(&at(None, 31 * MIN)).is_some());
    }

    /// (3) A capacity wait warns but is never stuck, and names what it waits for.
    #[test]
    fn a_capacity_wait_warns_and_is_never_stuck() {
        let f = |now| Facts {
            step: "suites".into(),
            name: "Suites".into(),
            waiting: "a node (marmot busy)".into(),
            wait_since_ms: 0,
            entered_ms: 0,
            now,
            ..Default::default()
        };
        assert!(judge(&f(29 * MIN)).is_none());
        let v = judge(&f(31 * MIN)).expect("warn");
        assert_eq!(v.severity, "warn");
        assert!(v.stuck_step.is_empty());
        assert!(
            v.reason.contains("waiting for a node (marmot busy)"),
            "{}",
            v.reason
        );
        assert!(v.reason.contains("since"), "{}", v.reason);
        // However long, it is never stuck.
        assert_eq!(judge(&f(24 * 60 * MIN)).unwrap().severity, "warn");
        // With history the wait warns at three times the usual length.
        let mut g = f(35 * MIN);
        g.typical_ms = Some(20 * MIN);
        assert!(judge(&g).is_none());
        g.now = 61 * MIN;
        assert!(judge(&g).is_some());
    }

    #[test]
    fn the_wait_start_is_when_the_wait_was_first_seen() {
        let mut t = Tracker::default();
        assert_eq!(t.observe((0, 1), "suites", 1, 9, false, 10).1, 0);
        assert_eq!(t.observe((0, 1), "suites", 1, 9, true, 20).1, 20);
        assert_eq!(t.observe((0, 1), "suites", 1, 9, true, 90).1, 20);
        assert_eq!(t.observe((0, 1), "suites", 1, 9, false, 95).1, 0);
    }

    /// (4) A stacked batch inherits the stuck state of the one ahead.
    #[test]
    fn a_batch_behind_a_stuck_one_says_so() {
        let f = |ahead| Facts {
            step: "waiting_ahead".into(),
            name: "Waiting".into(),
            detail: "waiting for batch #41 (step suites)".into(),
            ahead,
            now: 600 * MIN,
            ..Default::default()
        };
        assert_eq!(ahead_of("waiting for batch #41 (step suites)"), Some(41));
        assert_eq!(ahead_of("merging"), None);
        let v = judge(&f(Some((41, Some("suites".into()))))).expect("stuck");
        assert_eq!(v.severity, "stuck");
        assert_eq!(v.stuck_step, "waiting_ahead");
        assert_eq!(
            v.reason,
            "waiting behind batch #41, which is stuck in suites"
        );
        // Behind a batch that is fine, however long: nothing to say.
        assert!(judge(&f(Some((41, None)))).is_none());
        let mut g = f(Some((41, Some("ci".into()))));
        g.step = "forming".into();
        assert!(judge(&g).unwrap().reason.contains("stuck in ci"));
    }

    /// (5) The alert is raised once, cleared on the next step, and not raised when a CI alert
    /// covers the batch.
    #[test]
    fn the_alert_is_raised_once_and_cleared_when_the_step_moves() {
        assert_eq!(act(Some("merging"), None, false), Act::Raise);
        assert_eq!(act(Some("merging"), Some("merging"), false), Act::Keep);
        // Stuck in another step: a new alert.
        assert_eq!(act(Some("suites"), Some("merging"), false), Act::Raise);
        // Progress resumed or the step changed: cleared.
        assert_eq!(act(None, Some("merging"), false), Act::Clear);
        assert_eq!(act(None, None, false), Act::Keep);
        // `ci-stuck` already covers it: not raised, and one standing is cleared.
        assert_eq!(act(Some("ci"), None, true), Act::Keep);
        assert_eq!(act(Some("ci"), Some("ci"), true), Act::Clear);
        let v = Verdict {
            severity: "stuck",
            reason: "stuck in ci: x".into(),
            stuck_step: "ci".into(),
        };
        assert_eq!(
            alert_text("p", 9, &v),
            "p: batch 9 is stuck in ci: stuck in ci: x"
        );
    }

    /// (6) A queued task's reason names the batch and step ahead.
    #[test]
    fn a_queued_tasks_why_names_the_batch_and_step_ahead() {
        let ahead = behind_text(12, "suites", Some((3, 5)), 12 * MIN + 5);
        assert_eq!(ahead, "behind batch #12, step suites 3 of 5, 12 min");
        assert_eq!(
            behind_text(12, "merging", None, 4 * MIN),
            "behind batch #12, step merging, 4 min"
        );
        assert_eq!(
            with_batch_ahead("behind 1 batch".into(), Some(ahead.clone())),
            ahead
        );
        assert_eq!(with_batch_ahead("frozen".into(), Some(ahead)), "frozen");
        assert_eq!(
            with_batch_ahead("behind 2 batches".into(), None),
            "behind 2 batches"
        );
    }

    #[test]
    fn a_new_step_starts_the_clock_again() {
        let mut t = Tracker::default();
        assert_eq!(
            t.observe((0, 3), "merging", 1, 1, false, 5 * MIN).0,
            5 * MIN
        );
        assert_eq!(
            t.observe((0, 3), "merging", 1, 1, false, 9 * MIN).0,
            5 * MIN
        );
        assert_eq!(t.observe((0, 3), "lint", 1, 1, false, 9 * MIN).0, 9 * MIN);
        // The same step in another round is a new entry too.
        assert_eq!(t.observe((0, 3), "lint", 2, 1, false, 21 * MIN).0, 21 * MIN);
    }
}
