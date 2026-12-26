// SPDX-License-Identifier: GPL-3.0-or-later

//! Two develop attempts after a repeated red (task 1392, `develop_attempts`, off by default):
//! when it fires, which attempt is kept, and the record of what it cost. Nothing here starts
//! anything; `jobs/forked.rs` does.

use crate::daemon::Daemon;
use crate::roundbudget::{signature, Round, SAME};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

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

/// What an attempt's sessions ran on (task 3796); all empty when nothing was launched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    pub account: String,
    pub provider: String,
    /// The model asked for; empty when the CLI chose.
    pub asked: String,
    /// The model the CLI reported; empty when it said none.
    pub reported: String,
    pub effort: String,
}

impl Ran {
    /// The model that ran, as far as it is known.
    pub fn model(&self) -> &str {
        if self.reported.is_empty() {
            &self.asked
        } else {
            &self.reported
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "account": self.account,
            "provider": self.provider,
            "asked": self.asked,
            "reported": self.reported,
            "effort": self.effort,
        })
    }

    /// Missing fields read as empty: records written before this had none.
    pub fn from_json(v: &Value) -> Ran {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Ran {
            account: s("account"),
            provider: s("provider"),
            asked: s("asked"),
            reported: s("reported"),
            effort: s("effort"),
        }
    }
}

fn ran_file(dir: &Path, run: u64, name: &str) -> PathBuf {
    dir.join(format!("attempt-ran-r{run}-{name}.json"))
}

/// What attempt `name` (`a` or `b`) of `run` last launched, kept for a restarted daemon: the
/// run's launch rows do not say which attempt they belong to.
pub fn ran(dir: &Path, run: u64, name: &str) -> Option<Ran> {
    read_json(&ran_file(dir, run, name)).map(|v| Ran::from_json(&v))
}

pub fn save_ran(dir: &Path, run: u64, name: &str, ran: &Ran) {
    write_json(&ran_file(dir, run, name), &ran.to_json());
}

pub fn drop_ran(dir: &Path, run: u64, name: &str) {
    let _ = std::fs::remove_file(ran_file(dir, run, name));
}

/// The runs of the task in `dir` whose kept attempt was B (task 3796).
pub fn kept_second(dir: &Path) -> Vec<u64> {
    read(dir)
        .iter()
        .filter(|e| e["winner"] == "B")
        .filter_map(|e| e["run"].as_u64())
        .collect()
}

/// What one attempt did, for the record.
#[derive(Debug, Clone)]
pub struct Report {
    pub name: &'static str,
    pub submitted: bool,
    pub green: bool,
    /// Input, output and cache tokens of its sessions, as the provider reported them.
    pub tokens: u64,
    pub ran: Ran,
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
            json!({"name": a.name, "submitted": a.submitted, "green": a.green, "tokens": a.tokens,
                "ran": a.ran.to_json()})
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
                    let ran = Ran::from_json(&a["ran"]);
                    let on = if ran.account.is_empty() {
                        String::new()
                    } else {
                        let or = |s: &str| if s.is_empty() { "default" } else { s }.to_string();
                        format!(" {} {} {}", ran.account, or(ran.model()), or(&ran.effort))
                    };
                    format!(
                        "{}{on} {} tokens ({})",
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

/// In the task's folder: the run whose second worktree `<worktree>-alt` is. Only that run's job
/// removes it, so the job of a run that was retried never takes the next run's.
pub(crate) const OWNER_FILE: &str = "alt-owner";
/// In the task's folder: when a second attempt was chosen but could not become the task's
/// branch. Its worktree and branch are kept for the project's keep period from then.
pub(crate) const KEPT_FILE: &str = "alt-kept";

/// What one attempt came to once its session ended and, for a submission, its tests did.
/// Kept in the task's folder, so a restarted daemon neither runs nor judges it again.
#[derive(Debug, Clone)]
pub struct Verdict {
    /// The submit call it ended with; `None` when it submitted nothing.
    pub submission: Option<(String, Value)>,
    /// The head that was judged.
    pub head: String,
    pub green: bool,
    pub finished_ms: u64,
    pub patch: String,
    pub tokens: u64,
    pub ran: Ran,
    pub proposals: Vec<Value>,
}

/// What one attempt did, as the choice keeps it for the record.
#[derive(Debug, Clone)]
pub struct Did {
    pub submitted: bool,
    pub green: bool,
    pub tokens: u64,
    pub ran: Ran,
}

/// The attempt that was kept, written before the task's branch is changed: a daemon that stops
/// anywhere after this finishes the same choice.
#[derive(Debug, Clone)]
pub struct Choice {
    /// 0 is attempt A, 1 is attempt B.
    pub winner: usize,
    /// The task's branch is at the kept head already (only attempt B needs moving).
    pub promoted: bool,
    pub kept: Verdict,
    pub attempts: Vec<Did>,
    /// What the discarded attempt noticed outside the task, still worth filing.
    pub lost_proposals: Vec<Value>,
}

impl Verdict {
    fn to_json(&self) -> Value {
        json!({
            "tool": self.submission.as_ref().map(|s| &s.0),
            "args": self.submission.as_ref().map(|s| &s.1),
            "head": self.head,
            "green": self.green,
            "finished_ms": self.finished_ms,
            "patch": self.patch,
            "tokens": self.tokens,
            "ran": self.ran.to_json(),
            "proposals": self.proposals,
        })
    }

    fn from_json(v: &Value) -> Option<Verdict> {
        Some(Verdict {
            submission: v["tool"]
                .as_str()
                .map(|t| (t.to_string(), v["args"].clone())),
            head: v["head"].as_str()?.to_string(),
            green: v["green"].as_bool()?,
            finished_ms: v["finished_ms"].as_u64()?,
            patch: v["patch"].as_str()?.to_string(),
            tokens: v["tokens"].as_u64()?,
            ran: Ran::from_json(&v["ran"]),
            proposals: v["proposals"].as_array()?.clone(),
        })
    }
}

impl Choice {
    fn to_json(&self) -> Value {
        let attempts: Vec<Value> = self
            .attempts
            .iter()
            .map(|a| {
                json!({"submitted": a.submitted, "green": a.green, "tokens": a.tokens,
                    "ran": a.ran.to_json()})
            })
            .collect();
        json!({
            "winner": self.winner,
            "promoted": self.promoted,
            "kept": self.kept.to_json(),
            "attempts": attempts,
            "lost_proposals": self.lost_proposals,
        })
    }

    fn from_json(v: &Value) -> Option<Choice> {
        let attempts = v["attempts"]
            .as_array()?
            .iter()
            .map(|a| {
                Some(Did {
                    submitted: a["submitted"].as_bool()?,
                    green: a["green"].as_bool()?,
                    tokens: a["tokens"].as_u64()?,
                    ran: Ran::from_json(&a["ran"]),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Choice {
            winner: usize::try_from(v["winner"].as_u64()?).ok()?,
            promoted: v["promoted"].as_bool()?,
            kept: Verdict::from_json(&v["kept"])?,
            attempts,
            lost_proposals: v["lost_proposals"].as_array()?.clone(),
        })
    }

    pub fn reports(&self) -> Vec<Report> {
        self.attempts
            .iter()
            .zip(["A", "B"])
            .map(|(a, name)| Report {
                name,
                submitted: a.submitted,
                green: a.green,
                tokens: a.tokens,
                ran: a.ran.clone(),
            })
            .collect()
    }
}

fn verdict_file(dir: &Path, run: u64, name: &str) -> PathBuf {
    dir.join(format!("attempt-verdict-r{run}-{name}.json"))
}

fn choice_file(dir: &Path, run: u64) -> PathBuf {
    dir.join(format!("attempt-choice-r{run}.json"))
}

fn write_json(path: &Path, value: &Value) {
    let tmp = path.with_extension("tmp");
    let done = std::fs::write(&tmp, value.to_string()).and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = done {
        tracing::warn!("cannot write {}: {e}", path.display());
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// `name` is `a` or `b`.
pub fn verdict(dir: &Path, run: u64, name: &str) -> Option<Verdict> {
    Verdict::from_json(&read_json(&verdict_file(dir, run, name))?)
}

pub fn save_verdict(dir: &Path, run: u64, name: &str, v: &Verdict) {
    write_json(&verdict_file(dir, run, name), &v.to_json());
}

pub fn drop_verdict(dir: &Path, run: u64, name: &str) {
    let _ = std::fs::remove_file(verdict_file(dir, run, name));
}

pub fn choice(dir: &Path, run: u64) -> Option<Choice> {
    Choice::from_json(&read_json(&choice_file(dir, run))?)
}

pub fn save_choice(dir: &Path, run: u64, c: &Choice) {
    write_json(&choice_file(dir, run), &c.to_json());
}

/// The second attempt while its round runs, for `mason task show`.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub run: u64,
    /// "waiting for a session", "working", "testing", "green" or "red".
    pub state: &'static str,
    pub since_ms: u64,
    pub silent_ms: Option<u64>,
    /// Tokens so far, by output stream (each figure is the stream's own running total).
    pub streams: HashMap<String, u64>,
    /// Tokens of sessions that ended before a restart.
    pub earlier_tokens: u64,
}

/// Change the live entry of `task`'s second attempt, if it has one for `run`.
pub(crate) fn live_update(d: &Daemon, task: u64, run: u64, f: impl FnOnce(&mut Live)) {
    let mut m = d.second_attempts.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = m.get_mut(&task).filter(|l| l.run == run) {
        f(l);
    }
}

/// `second_attempt` in the task's JSON: `null` when no second attempt is running.
pub fn view(d: &Daemon, task: u64, now_ms: u64) -> Value {
    let m = d.second_attempts.lock().unwrap_or_else(|e| e.into_inner());
    m.get(&task).map_or(Value::Null, |l| {
        json!({
            "run": l.run,
            "state": l.state,
            "since_ms": l.since_ms,
            "elapsed_ms": now_ms.saturating_sub(l.since_ms),
            "tokens": l.earlier_tokens + l.streams.values().sum::<u64>(),
            "silent_ms": l.silent_ms,
        })
    })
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
                ran: Ran::default(),
            },
            Report {
                name: "B",
                submitted: true,
                green: true,
                tokens: 250,
                ran: Ran::default(),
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
