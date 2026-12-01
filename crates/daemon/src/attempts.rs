// SPDX-License-Identifier: GPL-3.0-or-later

//! Two develop attempts after a repeated red (task 1392, `develop_attempts`, off by default):
//! when it fires, which attempt is kept, and the record of what it cost. Nothing here starts
//! anything; `jobs/forked.rs` does.

use crate::roundbudget::{signature, Round, SAME};
use serde_json::{json, Value};
use std::path::Path;

/// The record, in the task's folder: one entry per develop run that ran two attempts.
pub const FILE: &str = "attempts.json";

/// Does the next develop round get two attempts? Only when the send-back that caused it has a
/// signature seen [`SAME`] times or more. Send-backs for different reasons never do, however
/// many there are.
pub fn trigger(rounds: &[Round]) -> bool {
    let Some(last) = rounds.last() else {
        return false;
    };
    let sig = signature(last);
    rounds.iter().filter(|r| signature(r) == sig).count() >= SAME
}

/// One attempt that submitted a change, as [`pick`] sees it.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// Its tests passed.
    pub green: bool,
    /// When its tests ended.
    pub finished_ms: u64,
    /// Its diff against the base.
    pub patch: String,
}

/// A patch without what differs between two spellings of one change: file headers other than
/// the file's name, hunk positions, context and whitespace.
pub fn normalize(patch: &str) -> String {
    let mut out = String::new();
    for l in patch.lines() {
        let keep = l.starts_with("+++ ")
            || l.starts_with("--- ")
            || ((l.starts_with('+') || l.starts_with('-')) && !l.starts_with("+++"));
        if keep {
            out.extend(l.chars().filter(|c| !c.is_whitespace()));
            out.push('\n');
        }
    }
    out
}

/// The lines a patch adds and removes.
pub fn diff_size(patch: &str) -> usize {
    patch
        .lines()
        .filter(|l| l.starts_with('+') || l.starts_with('-'))
        .filter(|l| !l.starts_with("+++ ") && !l.starts_with("--- "))
        .count()
}

/// The attempt to keep: the green one that was green first. Attempts green at the same moment
/// are ranked by how many green attempts made the same normalized patch (most first), then by
/// the smaller diff, then by order. `None` when none is green.
pub fn pick(all: &[Candidate]) -> Option<usize> {
    let votes = |c: &Candidate| {
        let n = normalize(&c.patch);
        all.iter()
            .filter(|o| o.green && normalize(&o.patch) == n)
            .count()
    };
    all.iter()
        .enumerate()
        .filter(|(_, c)| c.green)
        .min_by_key(|(i, c)| {
            (
                c.finished_ms,
                std::cmp::Reverse(votes(c)),
                diff_size(&c.patch),
                *i,
            )
        })
        .map(|(i, _)| i)
}

/// What one attempt did, for the record.
#[derive(Debug, Clone)]
pub struct Report {
    pub name: &'static str,
    pub submitted: bool,
    pub green: bool,
    /// Input, output and cache tokens of its sessions, as the provider reported them.
    pub tokens: u64,
}

/// Rounds saved: one when the attempt kept is green and attempt A, the one that stands for the
/// single session that would have run otherwise, is not. An estimate: nothing shows what a
/// single session would really have done.
pub fn rounds_saved(attempts: &[Report], winner: usize) -> u32 {
    let a_green = attempts.first().is_some_and(|a| a.green);
    u32::from(!a_green && attempts.get(winner).is_some_and(|w| w.green))
}

fn read(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Has `run` already chosen its attempt?
pub fn decided(dir: &Path, run: u64) -> bool {
    read(dir).iter().any(|e| e["run"] == run)
}

/// Add what `run` did to the record. `winner` is the attempt whose result the step took.
pub fn record(dir: &Path, run: u64, attempts: &[Report], winner: usize) -> std::io::Result<()> {
    let mut all = read(dir);
    all.retain(|e| e["run"] != run);
    let list: Vec<Value> = attempts
        .iter()
        .map(|a| {
            json!({"name": a.name, "submitted": a.submitted, "green": a.green, "tokens": a.tokens})
        })
        .collect();
    all.push(json!({
        "run": run,
        "attempts": list,
        "winner": attempts.get(winner).map(|a| a.name),
        "rounds_saved": rounds_saved(attempts, winner),
    }));
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, Value::Array(all).to_string())?;
    std::fs::rename(tmp, dir.join(FILE))
}

/// The task page's lines, one per run with two attempts.
pub fn lines(dir: &Path) -> Vec<String> {
    read(dir)
        .iter()
        .map(|e| {
            let list = e["attempts"].as_array().cloned().unwrap_or_default();
            let tokens: Vec<String> = list
                .iter()
                .map(|a| {
                    format!(
                        "{} {} tokens ({})",
                        a["name"].as_str().unwrap_or("?"),
                        a["tokens"].as_u64().unwrap_or(0),
                        if a["green"] == true {
                            "green"
                        } else {
                            "not green"
                        }
                    )
                })
                .collect();
            let total: u64 = list.iter().filter_map(|a| a["tokens"].as_u64()).sum();
            format!(
                "run {}: {} attempts, winner {}, saved {} round(s), {total} tokens: {}",
                e["run"],
                list.len(),
                e["winner"].as_str().unwrap_or("none"),
                e["rounds_saved"],
                tokens.join(", ")
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roundbudget::parse;

    fn rounds(entries: &[(u64, &str, &str)]) -> Vec<Round> {
        let h: String = entries
            .iter()
            .map(|(r, s, why)| format!("## After run {r} ({s}): {why}\nbody\n\n"))
            .collect();
        parse(&h, &[])
    }

    #[test]
    fn two_send_backs_with_one_signature_trigger_and_many_different_ones_do_not() {
        assert!(!trigger(&[]));
        assert!(!trigger(&rounds(&[(1, "test", "3 tests red")])));
        assert!(trigger(&rounds(&[
            (1, "test", "3 tests red"),
            (2, "test", "7 tests red")
        ])));
        // Four in all: the fresh-eyes note's trigger, not this one.
        let four = rounds(&[
            (1, "test", "test red"),
            (2, "review", "the reviewer asked for changes"),
            (3, "land", "landing blame"),
            (4, "approve", "rejected by the owner: no"),
        ]);
        assert!(crate::roundbudget::trigger(&four).is_some());
        assert!(!trigger(&four));
        // An older repeat does not count once the red is a different one.
        assert!(!trigger(&rounds(&[
            (1, "test", "red"),
            (2, "test", "red"),
            (3, "review", "the reviewer asked for changes")
        ])));
        // Two rounds that only recorded their checks' runner time are no repeated red.
        let time = crate::roundbudget::RUNNER_TIME;
        assert!(!trigger(&rounds(&[
            (1, "develop", time),
            (2, "develop", time)
        ])));
        // Nor does that record hide the repeat it follows.
        assert!(trigger(&rounds(&[
            (1, "test", "red"),
            (2, "test", "red"),
            (3, "develop", time)
        ])));
    }

    fn c(green: bool, finished_ms: u64, patch: &str) -> Candidate {
        Candidate {
            green,
            finished_ms,
            patch: patch.into(),
        }
    }

    #[test]
    fn the_first_green_attempt_wins() {
        assert_eq!(pick(&[]), None);
        assert_eq!(pick(&[c(false, 1, "+a"), c(false, 2, "+b")]), None);
        assert_eq!(pick(&[c(false, 1, "+a"), c(true, 2, "+b")]), Some(1));
        assert_eq!(pick(&[c(true, 9, "+a"), c(true, 2, "+b\n+c")]), Some(1));
    }

    #[test]
    fn a_tie_goes_to_the_vote_then_the_smaller_diff() {
        let vote = [
            c(true, 5, "+x"),
            c(true, 5, "@@ -1 +1 @@\n+a = 1\n+b\n"),
            c(true, 5, "@@ -9 +9 @@\n+a=1\n+b\n"),
        ];
        assert_eq!(pick(&vote), Some(1));
        let size = [c(true, 5, "+a\n+b\n"), c(true, 5, "+c\n")];
        assert_eq!(pick(&size), Some(1));
    }

    #[test]
    fn the_record_gives_the_winner_the_rounds_saved_and_each_attempts_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let two = [
            Report {
                name: "A",
                submitted: true,
                green: false,
                tokens: 100,
            },
            Report {
                name: "B",
                submitted: true,
                green: true,
                tokens: 250,
            },
        ];
        assert!(!decided(dir.path(), 7));
        record(dir.path(), 7, &two, 1).unwrap();
        record(dir.path(), 7, &two, 1).unwrap();
        assert!(decided(dir.path(), 7));
        let want = "run 7: 2 attempts, winner B, saved 1 round(s), 350 tokens: \
                    A 100 tokens (not green), B 250 tokens (green)";
        assert_eq!(lines(dir.path()), vec![want.to_string()]);
        // The page's lines carry it, after the send-backs.
        std::fs::write(
            dir.path().join("feedback-history.txt"),
            "## After run 1 (test): red\nx\n",
        )
        .unwrap();
        assert!(crate::roundbudget::lines(dir.path()).contains(&want.to_string()));
        // Nothing saved when A would have passed by itself.
        let mut both = two.clone();
        both[0].green = true;
        assert_eq!(rounds_saved(&both, 1), 0);
    }
}
