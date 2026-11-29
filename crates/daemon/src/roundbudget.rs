// SPDX-License-Identifier: GPL-3.0-or-later

//! Send-backs counted across steps (task 1288). A step's `max_rounds` fails a task after that
//! many reds of one step, and an owner retry starts the count again, so a task could go back
//! ten times without anything noticing. This counts every send-back of the task together (from
//! the feedback history, which a retry keeps): after [`TOTAL`] in all, or [`SAME`] with one
//! signature, the next develop round starts with a fresh-eyes note. Rounds are still allowed;
//! only the per-step limit fails a task.

use std::collections::BTreeMap;
use std::path::Path;

/// Send-backs, of any reason, after which the next round gets the note.
pub const TOTAL: usize = 4;
/// Send-backs with one signature after which the next round gets the note.
pub const SAME: usize = 2;

/// History entries that record something and send nothing back: they are not counted.
pub const RUNNER_TIME: &str = "runner time of this round's checks";
/// An approving review's advice.
pub const ADVICE: &str = "approved with minor findings";

/// One send-back: the step it came from and the reason given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round {
    pub run: u64,
    pub step: String,
    pub reason: String,
}

/// The send-backs in a feedback history (`## After run N (step): reason` headings), leaving out
/// the runs in `skip` (conflicts with the base, which have their own limit) and the entries
/// that are not send-backs ([`RUNNER_TIME`], [`ADVICE`]).
pub fn parse(history: &str, skip: &[u64]) -> Vec<Round> {
    history
        .lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("## After run ")?;
            let (run, rest) = rest.split_once(' ')?;
            let run: u64 = run.parse().ok()?;
            let rest = rest.strip_prefix('(')?;
            let (step, reason) = rest.split_once("): ")?;
            Some(Round {
                run,
                step: step.to_string(),
                reason: reason.trim().to_string(),
            })
        })
        .filter(|r| !skip.contains(&r.run) && r.reason != RUNNER_TIME && r.reason != ADVICE)
        .collect()
}

/// What makes two reasons the same: the step and the reason's words, without numbers.
pub fn signature(r: &Round) -> String {
    let words: String = r
        .reason
        .to_lowercase()
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    format!("{}: {}", r.step, words)
}

/// How many send-backs each reason has, most first (ties in alphabetical order).
pub fn by_reason(rounds: &[Round]) -> Vec<(String, usize)> {
    let mut m: BTreeMap<String, usize> = BTreeMap::new();
    for r in rounds {
        *m.entry(signature(r)).or_default() += 1;
    }
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    v
}

/// Why the next round needs fresh eyes, if it does.
pub fn trigger(rounds: &[Round]) -> Option<String> {
    if let Some((sig, n)) = by_reason(rounds).into_iter().find(|(_, n)| *n >= SAME) {
        return Some(format!("sent back {n} times for the same reason ({sig})"));
    }
    (rounds.len() >= TOTAL).then(|| format!("sent back {} times in all", rounds.len()))
}

/// The note that opens the next round.
pub fn note(rounds: &[Round]) -> Option<String> {
    let why = trigger(rounds)?;
    let mut s = format!(
        "This task has been {why}. Before changing anything, stop and diagnose with fresh eyes: \
         read the reasons below as a set, say what they have in common, and ask whether the \
         approach itself, not the last detail, is wrong. State your diagnosis first, then fix \
         the cause.\n"
    );
    for (sig, n) in by_reason(rounds) {
        s.push_str(&format!("- {n}x {sig}\n"));
    }
    Some(s)
}

/// The send-backs of the task whose folder is `dir`.
pub fn of_task(dir: &Path) -> Vec<Round> {
    let history = std::fs::read_to_string(dir.join("feedback-history.txt")).unwrap_or_default();
    parse(&history, &crate::jobs::conflict_runs(dir))
}

/// The page's lines: `<n> x <step>: <reason>`, plus the total.
pub fn lines(dir: &Path) -> Vec<String> {
    let rounds = of_task(dir);
    if rounds.is_empty() {
        return vec![];
    }
    let mut v: Vec<String> = by_reason(&rounds)
        .into_iter()
        .map(|(sig, n)| format!("{n} x {sig}"))
        .collect();
    v.push(format!("{} send-backs in all", rounds.len()));
    // What two develop attempts saved and cost (task 1392).
    v.extend(crate::attempts::lines(dir));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hist(entries: &[(u64, &str, &str)]) -> String {
        entries
            .iter()
            .map(|(r, s, why)| format!("## After run {r} ({s}): {why}\nbody\n\n"))
            .collect()
    }

    #[test]
    fn the_fourth_send_back_triggers_and_a_third_different_one_does_not() {
        let h = hist(&[
            (1, "test", "test red"),
            (2, "review", "the reviewer asked for changes"),
            (3, "land", "landing blame"),
        ]);
        let r = parse(&h, &[]);
        assert_eq!(r.len(), 3);
        assert!(note(&r).is_none());
        let h = hist(&[
            (1, "test", "test red"),
            (2, "review", "the reviewer asked for changes"),
            (3, "land", "landing blame"),
            (4, "approve", "rejected by the owner: no"),
        ]);
        let r = parse(&h, &[]);
        assert!(trigger(&r).unwrap().contains("4 times in all"));
        assert!(note(&r).unwrap().contains("fresh eyes"));
    }

    #[test]
    fn the_second_send_back_with_one_signature_triggers_despite_numbers() {
        let h = hist(&[(1, "test", "3 tests red"), (5, "test", "7 tests red")]);
        let r = parse(&h, &[]);
        assert_eq!(by_reason(&r), vec![("test: tests red".to_string(), 2)]);
        assert!(trigger(&r).unwrap().contains("same reason"));
        let one = parse(&hist(&[(1, "test", "3 tests red")]), &[]);
        assert!(note(&one).is_none());
    }

    #[test]
    fn runner_time_and_review_advice_are_not_send_backs() {
        let h = hist(&[
            (1, "develop", RUNNER_TIME),
            (2, "test", "test red"),
            (3, "develop", RUNNER_TIME),
            (4, "review", ADVICE),
            (5, "review", ADVICE),
        ]);
        let r = parse(&h, &[]);
        assert_eq!(by_reason(&r), vec![("test: test red".to_string(), 1)]);
        assert!(note(&r).is_none());
    }

    #[test]
    fn conflicts_are_left_out_and_counts_group_by_reason() {
        let h = hist(&[
            (1, "land", "conflict a"),
            (2, "land", "conflict b"),
            (3, "test", "red"),
        ]);
        let r = parse(&h, &[1, 2]);
        assert_eq!(r.len(), 1);
        let r = parse(&h, &[]);
        assert_eq!(by_reason(&r)[0].1, 1);
        assert_eq!(by_reason(&r).len(), 3);
    }
}
