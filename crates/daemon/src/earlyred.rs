// SPDX-License-Identifier: GPL-3.0-or-later

//! A failure seen while a develop check still runs (#1610).
//!
//! `run_check` answers once, when the check ends. A failing test or script that shows in the
//! live output minutes or hours before that is told to the waiting agent as news
//! ("STILL RUNNING, FAILED so far: ..."); the check goes on. The agent may end it by changing
//! the tree and calling again: the unfinished run is then red ("ended early"), never green,
//! and nothing is saved or recorded as proof from it.
//!
//! A [`Watch`] is per step run. Each run of a check is a generation; the output of an older
//! generation is ignored. Nothing here does I/O.

use std::sync::{Arc, Mutex};

/// The most output kept to read the digest from.
const KEEP: usize = 2 << 20;
/// How many failure lines are kept as the plain-words fallback.
const LINES: usize = 12;

/// Says what the tree is now: a key that differs when the agent changed anything.
pub type TreeFn = Arc<dyn Fn() -> String + Send + Sync>;

/// What `LongWait` is given: the watch, and how to read the worktree's state.
#[derive(Clone)]
pub struct Early {
    pub watch: Arc<Watch>,
    pub tree: TreeFn,
}

#[derive(Default)]
struct State {
    generation: u64,
    /// The tree key the current generation began on.
    tree: String,
    text: String,
    lines: Vec<String>,
    red: bool,
    told: bool,
    /// Every generation up to this one is ended.
    ended_through: u64,
}

#[derive(Default)]
pub struct Watch(Mutex<State>);

/// Is `line` one that says a test or script failed? Only these forms count; a line that merely
/// contains "failed" (a log message, a test's name) does not.
pub fn is_failure_line(line: &str) -> bool {
    let l = line.trim_end();
    l.starts_with("FAILED: ")
        || l.starts_with("FAILED scripts:")
        || l.starts_with("error: test failed")
        || l.starts_with("test result: FAILED")
        || (l.starts_with("test ") && {
            let rest = l.rsplit_once(" ... ").map(|(_, v)| v).unwrap_or("");
            rest.split_once(" <").map_or(rest, |(v, _)| v) == "FAILED"
        })
}

impl Watch {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new run begins on `tree`: the generation to pass to [`Watch::note`] and [`Watch::ended`].
    pub fn begin(&self, tree: String) -> u64 {
        let mut g = self.lock();
        g.generation += 1;
        g.tree = tree;
        g.text.clear();
        g.lines.clear();
        g.red = false;
        g.told = false;
        g.generation
    }

    /// The generation of the run in hand (0: none began).
    pub fn current(&self) -> u64 {
        self.lock().generation
    }

    /// One complete line of the output of generation `gen`.
    pub fn note(&self, gen: u64, line: &str) {
        let mut g = self.lock();
        if gen != g.generation {
            return;
        }
        if g.text.len() < KEEP {
            g.text.push_str(line.trim_end());
            g.text.push('\n');
        }
        if is_failure_line(line) {
            g.red = true;
            if g.lines.len() < LINES {
                g.lines.push(line.trim_end().to_string());
            }
        }
    }

    /// The failure the agent has not been told of: its words, once.
    pub fn news(&self, gen: u64) -> Option<String> {
        let mut g = self.lock();
        if gen != g.generation || !g.red || g.told {
            return None;
        }
        g.told = true;
        let digest = crate::rerun::failure_digest(&g.text);
        let lines = g.lines.join("\n");
        Some(if digest.is_empty() {
            format!("```\n{lines}\n```\n")
        } else {
            format!("{digest}Failure lines:\n```\n{lines}\n```\n")
        })
    }

    /// Has generation `gen` seen a failure?
    pub fn red(&self, gen: u64) -> bool {
        let g = self.lock();
        g.generation == gen && g.red
    }

    /// The tree key generation `gen` began on, when it is the current one.
    pub fn began_on(&self, gen: u64) -> Option<String> {
        let g = self.lock();
        (g.generation == gen).then(|| g.tree.clone())
    }

    /// End generation `gen` (and every one before it).
    pub fn end(&self, gen: u64) {
        let mut g = self.lock();
        g.ended_through = g.ended_through.max(gen);
    }

    pub fn ended(&self, gen: u64) -> bool {
        gen != 0 && gen <= self.lock().ended_through
    }
}

/// What an ended run answers: unfinished, so neither green nor proof.
pub const ENDED: &str = "FAILED: the check was ended early because you changed the tree after it \
     reported a failure. It did not finish: it is not green and proves nothing. Run `run_check` \
     again for the new tree.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_failure_forms_are_failures() {
        assert!(is_failure_line("test a::b ... FAILED"));
        assert!(is_failure_line("test a::b ... FAILED <0.2s>"));
        assert!(is_failure_line("test result: FAILED. 1 passed; 1 failed"));
        assert!(is_failure_line("error: test failed, to rerun pass `-p x`"));
        assert!(is_failure_line("FAILED: scripts/exit/s1.sh"));
        assert!(!is_failure_line("test a::b ... ok"));
        assert!(!is_failure_line("test a::failed_case ... ok"));
        assert!(!is_failure_line("the build failed over there"));
    }

    #[test]
    fn early_red_news_is_told_once_per_generation() {
        let w = Watch::default();
        let g = w.begin("t1".into());
        w.note(g, "test a ... ok");
        assert_eq!(w.news(g), None);
        w.note(g, "test m::bad ... FAILED");
        assert!(w.red(g));
        let n = w.news(g).expect("news");
        assert!(n.contains("m::bad"));
        assert_eq!(w.news(g), None);
        // A new generation starts clean; the old one's output is ignored.
        let g2 = w.begin("t2".into());
        w.note(g, "test old ... FAILED");
        assert!(!w.red(g2));
        assert_eq!(w.began_on(g2).as_deref(), Some("t2"));
        assert_eq!(w.began_on(g), None);
    }

    #[test]
    fn early_red_ended_flag_covers_older_generations_only() {
        let w = Watch::default();
        let g = w.begin("t".into());
        assert!(!w.ended(g));
        w.end(g);
        assert!(w.ended(g));
        let g2 = w.begin("u".into());
        assert!(!w.ended(g2));
        assert!(w.ended(g));
    }
}
