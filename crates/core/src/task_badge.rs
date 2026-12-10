// SPDX-License-Identifier: GPL-3.0-or-later

//! The task health badge (#2206): one verdict per task that says whether a running task looks
//! wrong, and what. Pure over its inputs and a given `now`, so the daemon decides once and
//! every client draws the same thing.
//!
//! Kinds, in the order they win: `needs_you`, `circling` (level `act`), `quiet`,
//! `waiting_long`, `slow` (`warn`), `held` (`info`). Every kind that fires is kept; the first
//! is shown and the rest are listed in `also`. A deliberate hold is never a warning and hides
//! `quiet` and `waiting_long`: heat-shed time is not silence (#1961).

use crate::progress::MIN_SAMPLES;

/// A scheduler wait is long only past this many times the usual wait ...
pub const WAIT_FACTOR: u64 = 3;
/// ... and at least this long.
pub const WAIT_MIN_MS: u64 = 10 * 60_000;
/// Tokens past this share (percent) of the task's hold limit count as circling.
pub const TOKENS_PERCENT: u64 = 50;

/// What kind of trouble, in precedence order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    NeedsYou,
    Circling,
    Quiet,
    WaitingLong,
    Slow,
    Held,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::NeedsYou => "needs_you",
            Kind::Circling => "circling",
            Kind::Quiet => "quiet",
            Kind::WaitingLong => "waiting_long",
            Kind::Slow => "slow",
            Kind::Held => "held",
        }
    }

    /// `act` (the owner should look), `warn` or `info`.
    pub fn level(self) -> &'static str {
        match self {
            Kind::NeedsYou | Kind::Circling => "act",
            Kind::Quiet | Kind::WaitingLong | Kind::Slow => "warn",
            Kind::Held => "info",
        }
    }
}

/// The running step's record: when anything in it last moved and how long it may be quiet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Quiet {
    pub updated_at_ms: u64,
    pub stale_after_ms: u64,
    /// `ProgressCell.history_samples`-style count of past runs the limit comes from (0: the default).
    pub samples: u32,
    /// The last action (`ProgressCell.doing`).
    pub doing: String,
    /// When the stall watcher steps in, if one is set (0: none).
    pub stall_after_ms: u64,
}

/// A wait in the scheduler.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaitIn {
    pub resource: String,
    pub since_ms: u64,
    /// Past waits for this resource, in ms.
    pub history: Vec<u64>,
}

/// A deliberate hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeldIn {
    pub reason: String,
    pub since_ms: u64,
}

/// What the daemon knows about one task. `None`/`false` for everything that does not apply.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inputs {
    /// An open owner question, or held for the owner: the sentence and since when.
    pub needs_you: Option<(String, u64)>,
    /// Circling: the sentence and since when.
    pub circling: Option<(String, u64)>,
    /// Only for a running step.
    pub quiet: Option<Quiet>,
    pub wait: Option<WaitIn>,
    /// `TaskRow.slow`, with the `typical` sentence.
    pub slow: Option<String>,
    pub held: Option<HeldIn>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskBadge {
    pub kind: String,
    pub level: String,
    pub text: String,
    pub detail: String,
    pub since_ms: u64,
    pub also: Vec<String>,
}

/// "14 min", "2 h 5 min", "40 s".
pub fn dur(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        return format!("{s} s");
    }
    let m = s / 60;
    if m < 120 {
        return format!("{m} min");
    }
    let h = m / 60;
    match m % 60 {
        0 => format!("{h} h"),
        r => format!("{h} h {r} min"),
    }
}

/// The usual wait: the high end of the middle half, none under five samples.
pub fn usual_wait(history: &[u64]) -> Option<u64> {
    crate::progress::history_total(history)
}

struct Hit {
    kind: Kind,
    text: String,
    detail: String,
    since: u64,
}

/// The badge of one task now, or none.
pub fn badge(i: &Inputs, now: u64) -> Option<TaskBadge> {
    let mut hits: Vec<Hit> = vec![];
    if let Some((why, since)) = &i.needs_you {
        hits.push(Hit {
            kind: Kind::NeedsYou,
            text: format!("Needs you: {why}"),
            detail: "The task cannot go on until you answer.".into(),
            since: *since,
        });
    }
    if let Some((why, since)) = &i.circling {
        hits.push(Hit {
            kind: Kind::Circling,
            text: format!("Circling: {why}"),
            detail: why.clone(),
            since: *since,
        });
    }
    let held = i.held.is_some();
    if !held {
        if let Some(q) = &i.quiet {
            if crate::progress::is_stale(now, q.updated_at_ms, q.stale_after_ms) {
                let quiet = now.saturating_sub(q.updated_at_ms);
                let mut detail = if q.samples >= MIN_SAMPLES as u32 {
                    format!(
                        "Usually quiet for at most {} (from {} past runs).",
                        dur(q.stale_after_ms),
                        q.samples
                    )
                } else {
                    format!(
                        "Shown after {} of silence (too few past runs to say what is usual).",
                        dur(q.stale_after_ms)
                    )
                };
                if !q.doing.is_empty() {
                    detail.push_str(&format!(" Last action: {}.", q.doing));
                }
                if q.stall_after_ms > 0 {
                    detail.push_str(&format!(
                        " The stall watcher steps in after {}.",
                        dur(q.stall_after_ms)
                    ));
                }
                hits.push(Hit {
                    kind: Kind::Quiet,
                    text: format!("No output for {}", dur(quiet)),
                    detail,
                    since: q.updated_at_ms,
                });
            }
        }
        if let Some(w) = &i.wait {
            if let Some(usual) = usual_wait(&w.history) {
                let waited = now.saturating_sub(w.since_ms);
                if w.since_ms > 0 && waited >= WAIT_MIN_MS && waited > WAIT_FACTOR * usual {
                    hits.push(Hit {
                        kind: Kind::WaitingLong,
                        text: format!(
                            "Waiting {} for {} (usually {})",
                            dur(waited),
                            w.resource,
                            dur(usual)
                        ),
                        detail: format!(
                            "Usual wait for {}: {}, from {} past waits.",
                            w.resource,
                            dur(usual),
                            w.history.len()
                        ),
                        since: w.since_ms,
                    });
                }
            }
        }
    }
    if let Some(typical) = &i.slow {
        hits.push(Hit {
            kind: Kind::Slow,
            text: "Slower than usual".into(),
            detail: if typical.is_empty() {
                "Running past the typical time for this step.".into()
            } else {
                format!("Running past the typical time ({typical}).")
            },
            since: 0,
        });
    }
    if let Some(h) = &i.held {
        hits.push(Hit {
            kind: Kind::Held,
            text: format!("Held: {}", h.reason),
            detail: "A deliberate hold, not a fault; it lifts by itself or by the owner.".into(),
            since: h.since_ms,
        });
    }
    hits.sort_by_key(|h| h.kind);
    let mut it = hits.into_iter();
    let first = it.next()?;
    Some(TaskBadge {
        kind: first.kind.name().into(),
        level: first.kind.level().into(),
        text: first.text,
        detail: first.detail,
        since_ms: first.since,
        also: it.map(|h| h.kind.name().to_string()).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 10_000_000;

    fn quiet(ago: u64, stale: u64) -> Quiet {
        Quiet {
            updated_at_ms: NOW - ago,
            stale_after_ms: stale,
            samples: 8,
            doing: "cargo test".into(),
            stall_after_ms: 5_400_000,
        }
    }

    fn wait(ago: u64, hist: &[u64]) -> WaitIn {
        WaitIn {
            resource: "compile".into(),
            since_ms: NOW - ago,
            history: hist.to_vec(),
        }
    }

    const HIST: [u64; 5] = [60_000, 90_000, 120_000, 150_000, 180_000];

    #[test]
    fn nothing_fires_for_a_healthy_task() {
        assert_eq!(badge(&Inputs::default(), NOW), None);
        let i = Inputs {
            quiet: Some(quiet(1000, 300_000)),
            ..Default::default()
        };
        assert_eq!(badge(&i, NOW), None);
    }

    #[test]
    fn quiet_follows_stale_after() {
        let mut i = Inputs {
            quiet: Some(quiet(300_000, 300_000)),
            ..Default::default()
        };
        assert_eq!(badge(&i, NOW), None, "exactly the limit is not past it");
        i.quiet = Some(quiet(300_001, 300_000));
        let b = badge(&i, NOW).unwrap();
        assert_eq!((b.kind.as_str(), b.level.as_str()), ("quiet", "warn"));
        assert_eq!(b.text, "No output for 5 min");
        assert!(b.detail.contains("8 past runs"));
        assert!(b.detail.contains("cargo test"));
        assert!(b.detail.contains("90 min"));
        assert_eq!(b.since_ms, NOW - 300_001);
        i.quiet = Some(quiet(300_001, 600_000));
        assert_eq!(badge(&i, NOW), None);
    }

    #[test]
    fn waiting_long_needs_five_samples_three_times_usual_and_ten_minutes() {
        let mut i = Inputs {
            wait: Some(wait(3_600_000, &HIST[..4])),
            ..Default::default()
        };
        assert_eq!(badge(&i, NOW), None, "four samples say nothing");
        i.wait = Some(wait(3_600_000, &HIST));
        let b = badge(&i, NOW).unwrap();
        assert_eq!(b.kind, "waiting_long");
        assert_eq!(b.text, "Waiting 60 min for compile (usually 2 min)");
        // 3x usual (usual = 150 s) is 450 s, but ten minutes is the floor.
        i.wait = Some(wait(599_000, &HIST));
        assert_eq!(badge(&i, NOW), None);
        i.wait = Some(wait(600_000, &HIST));
        assert!(badge(&i, NOW).is_some());
        // A usual wait of 5 min: 3x is 15 min.
        let long = [300_000u64; 5];
        i.wait = Some(wait(900_000, &long));
        assert_eq!(badge(&i, NOW), None);
        i.wait = Some(wait(900_001, &long));
        assert!(badge(&i, NOW).is_some());
    }

    #[test]
    fn held_hides_quiet_and_waiting_long_and_is_info() {
        let i = Inputs {
            quiet: Some(quiet(9_000_000, 300_000)),
            wait: Some(wait(9_000_000, &HIST)),
            held: Some(HeldIn {
                reason: "too hot".into(),
                since_ms: 5,
            }),
            ..Default::default()
        };
        let b = badge(&i, NOW).unwrap();
        assert_eq!((b.kind.as_str(), b.level.as_str()), ("held", "info"));
        assert!(b.also.is_empty());
        assert_eq!(b.since_ms, 5);
    }

    #[test]
    fn precedence_and_also() {
        let i = Inputs {
            needs_you: Some(("budget".into(), 1)),
            circling: Some(("same 2 tests red".into(), 2)),
            quiet: Some(quiet(900_000, 300_000)),
            wait: Some(wait(3_600_000, &HIST)),
            slow: Some("usually 5 to 8 min".into()),
            held: None,
        };
        let b = badge(&i, NOW).unwrap();
        assert_eq!((b.kind.as_str(), b.level.as_str()), ("needs_you", "act"));
        assert_eq!(b.also, ["circling", "quiet", "waiting_long", "slow"]);
        let j = Inputs {
            needs_you: None,
            ..i.clone()
        };
        let b = badge(&j, NOW).unwrap();
        assert_eq!((b.kind.as_str(), b.level.as_str()), ("circling", "act"));
        let k = Inputs {
            circling: None,
            ..j
        };
        assert_eq!(badge(&k, NOW).unwrap().kind, "quiet");
    }

    #[test]
    fn slow_alone_is_a_warning() {
        let i = Inputs {
            slow: Some(String::new()),
            ..Default::default()
        };
        let b = badge(&i, NOW).unwrap();
        assert_eq!((b.kind.as_str(), b.level.as_str()), ("slow", "warn"));
    }

    #[test]
    fn durations_read_plainly() {
        assert_eq!(dur(40_000), "40 s");
        assert_eq!(dur(14 * 60_000), "14 min");
        assert_eq!(dur(125 * 60_000), "2 h 5 min");
        assert_eq!(dur(120 * 60_000), "2 h");
    }
}
