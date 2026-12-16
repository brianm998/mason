// SPDX-License-Identifier: GPL-3.0-or-later

//! #2817: the daemon offers a testing pause (#2811) when a project's landing queue is stuck and
//! something important waits in it. It never starts one on its own.
//!
//! A queue is *stuck* when at least [`Thresholds::queue`] tasks are in landing and the last
//! finished batches took on average at least [`Thresholds::batch_ms`]. *Important* is an urgent
//! task or the fix of a red at the base (a base-failure task: its title says `fails on`). While
//! no pause is on, a stuck queue with an important task raises one `needs_you` card per
//! *episode*. An episode ends when the queue falls below half the threshold or a pause runs.
//!
//! The card's options are answered with [`answer`] (`POST /projects/{name}/testing-pause/suggestion`
//! with `{"answer": "pause"|"later"|"episode"}`): `pause` starts a pause with the defaults
//! (scope landing, until the queue is empty, 24 h; the full test follows, #2813), `later` hides
//! the card for [`HIDE_MS`], `episode` hides it for the rest of the episode.

use crate::daemon::{now_ms, Daemon};
use mason_core::{Priority, ProjectId, State};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// How long "Not now" hides the card: 4 h.
pub const HIDE_MS: u64 = 4 * 3_600_000;
/// The default queue length that counts as stuck.
pub const QUEUE: usize = 20;
/// The default mean batch time that counts as slow: 1 h.
pub const BATCH_MS: u64 = 3_600_000;
/// The pause the card offers lasts this long.
pub const HOURS: u64 = 24;

/// When a queue is stuck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thresholds {
    /// Tasks in landing.
    pub queue: usize,
    /// Mean time of the last finished batches; 0 turns the batch test off.
    pub batch_ms: u64,
}

impl Default for Thresholds {
    /// `MASON_TESTING_PAUSE_SUGGEST_QUEUE` and `MASON_TESTING_PAUSE_SUGGEST_BATCH_S` override.
    fn default() -> Self {
        let n = |k: &str| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        Thresholds {
            queue: n("MASON_TESTING_PAUSE_SUGGEST_QUEUE").map_or(QUEUE, |v| v as usize),
            batch_ms: n("MASON_TESTING_PAUSE_SUGGEST_BATCH_S").map_or(BATCH_MS, |s| s * 1000),
        }
    }
}

/// Is a queue of `len` tasks, whose last batches took `mean_batch_ms` (`None`: too few to say),
/// stuck? Pure.
pub fn stuck(len: usize, mean_batch_ms: Option<u64>, th: &Thresholds) -> bool {
    len >= th.queue.max(1) && (th.batch_ms == 0 || mean_batch_ms.is_some_and(|m| m >= th.batch_ms))
}

/// Has the episode ended for a queue of `len`? Pure.
pub fn episode_over(len: usize, th: &Thresholds) -> bool {
    len < th.queue / 2
}

/// Is a task with this priority and title important?
pub fn important(priority: Priority, title: &str) -> bool {
    priority == Priority::Urgent || title.contains(" fails on ")
}

/// The card's text.
pub fn card_text(project: &str, len: usize, mean_batch_ms: Option<u64>) -> String {
    let took = mean_batch_ms.map_or(String::new(), |m| {
        format!(" and the last batches took {} min each", m / 60_000)
    });
    format!(
        "The {project} landing queue has {len} tasks{took}, and important fixes wait in it; pause its testing? \
         Options: Pause testing (recommended), Not now (hide for 4 h), Don't ask for this episode"
    )
}

#[derive(Clone, Debug, Default)]
struct Episode {
    n: u64,
    open: bool,
    hidden_until: u64,
    dismissed: bool,
}

/// Each project's episode, kept in memory: a restart begins a fresh one.
#[derive(Default)]
pub struct Suggest(Mutex<BTreeMap<u64, Episode>>);

fn mean_batch_ms(d: &Daemon, project: &str) -> Option<u64> {
    let rows = d.store.batches(Some(project), 5).ok()?;
    let times: Vec<u64> = rows
        .iter()
        .filter_map(|b| b.finished_at.map(|f| f.saturating_sub(b.at)))
        .collect();
    (times.len() >= 2).then(|| times.iter().sum::<u64>() / times.len() as u64)
}

/// The cards: `(key, kind, text)`, at most one per project.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    cards(d, now_ms(), &Thresholds::default())
}

/// [`alerts`] at `now` with `th`; also moves each project's episode on.
pub fn cards(d: &Daemon, now: u64, th: &Thresholds) -> Vec<(String, String, String)> {
    let Ok(w) = d.world() else { return vec![] };
    let mut out = vec![];
    for (pid, proj) in d.projects() {
        let paused = d
            .store
            .open_testing_pause(pid.0)
            .ok()
            .flatten()
            .is_some_and(|p| p.live_at(now));
        let (mut len, mut hot) = (0usize, false);
        for t in w.tasks.values().filter(|t| t.project == pid) {
            if t.state == State::Landing {
                len += 1;
                hot |= important(t.priority, &t.title);
            }
        }
        let mean = mean_batch_ms(d, &proj.id);
        let mut g = d.pause_suggest.0.lock().unwrap_or_else(|e| e.into_inner());
        let ep = g.entry(pid.0).or_default();
        if paused || episode_over(len, th) {
            ep.open = false;
            continue;
        }
        if !ep.open {
            if !(hot && stuck(len, mean, th)) {
                continue;
            }
            *ep = Episode {
                n: ep.n + 1,
                open: true,
                ..Default::default()
            };
        }
        if ep.dismissed || now < ep.hidden_until {
            continue;
        }
        out.push((
            format!("testing-pause-suggest:{}:{}", proj.id, ep.n),
            "needs_you".into(),
            card_text(&proj.id, len, mean),
        ));
    }
    out
}

/// The owner's answer to the card: `pause`, `later` or `episode`. Anyone else is refused.
pub fn answer(
    d: &Arc<Daemon>,
    pid: ProjectId,
    choice: &str,
    who: &str,
    now: u64,
) -> Result<String, (u16, String)> {
    if !crate::attention::is_owner(d, who) {
        return Err(crate::selfguard::refuse_not_owner(d, who));
    }
    let n = d
        .pause_suggest
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&pid.0)
        .filter(|e| e.open)
        .map(|e| e.n)
        .ok_or((409, "no testing pause is being suggested".to_string()))?;
    match choice {
        "pause" => {
            crate::testing_pause::start(
                d,
                pid,
                "landing",
                "until_empty",
                &[],
                HOURS,
                "the landing queue is stuck and important fixes wait in it (suggested by the daemon)",
                who,
                now,
            )?;
            Ok(format!("testing paused for {HOURS} h"))
        }
        "later" | "episode" => {
            let mut g = d.pause_suggest.0.lock().unwrap_or_else(|e| e.into_inner());
            let ep = g.entry(pid.0).or_default();
            if ep.n == n {
                if choice == "later" {
                    ep.hidden_until = now + HIDE_MS;
                } else {
                    ep.dismissed = true;
                }
            }
            Ok("hidden".into())
        }
        _ => Err((400, "answer is `pause`, `later` or `episode`".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TH: Thresholds = Thresholds {
        queue: 20,
        batch_ms: 3_600_000,
    };

    #[test]
    fn stuck_needs_a_long_queue_and_slow_batches() {
        assert!(stuck(20, Some(3_600_000), &TH));
        assert!(!stuck(19, Some(9_000_000), &TH));
        assert!(!stuck(50, Some(60_000), &TH));
        assert!(!stuck(50, None, &TH));
    }

    #[test]
    fn an_episode_ends_below_half_the_threshold() {
        assert!(!episode_over(10, &TH));
        assert!(episode_over(9, &TH));
    }

    #[test]
    fn urgent_and_base_fixes_are_important() {
        assert!(important(Priority::Urgent, "x"));
        assert!(important(Priority::Normal, "t::a fails on abc123"));
        assert!(!important(Priority::High, "x"));
    }
}
