// SPDX-License-Identifier: GPL-3.0-or-later

//! What the owner can see of a red batch's repair (s2959): the live progress of the repair or
//! conflict-resolver session, what it left on the batch, and every rung of the red ladder with
//! the runs it made. Plain files under the data directory and views over the suite runs the batch
//! already keeps; nothing here decides anything.

use mason_adapter_api::AgentEvent;
use mason_protocol::{BatchSuiteRun, FixLive, FixResult, RungDetail};
use std::path::{Path, PathBuf};

const LIVE_DIR: &str = "landing-fix-live";
const SESSION_DIR: &str = "landing-fix-session";
const RESULTS_FILE: &str = "landing-fix-results.jsonl";
/// The most characters of a session's closing summary that are kept.
pub const SUMMARY_MAX: usize = 600;

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Live {
    pub kind: String,
    pub started_ms: u64,
    pub turns: u32,
    pub last_tool: String,
    pub journal: String,
}

fn live_path(data: &Path, key: &str) -> PathBuf {
    data.join(LIVE_DIR).join(format!("{key}.json"))
}

/// Replace a file whole, so a reader never sees half of it.
fn put(path: &Path, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Lower the first letter: "Editing x" reads as "editing x".
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Follows one running session and keeps its progress line in a file.
pub struct Tracker {
    path: PathBuf,
    live: Live,
}

impl Tracker {
    /// `key` is `b<batch>` for a repair session and `p<project>` for a conflict resolver.
    pub fn start(data: &Path, key: &str, kind: &str, run_key: &str) -> Tracker {
        let t = Tracker {
            path: live_path(data, key),
            live: Live {
                kind: kind.to_string(),
                started_ms: crate::daemon::now_ms(),
                turns: 0,
                last_tool: String::new(),
                journal: format!("{}/h/{run_key}-*/journal", data.display()),
            },
        };
        t.write();
        t
    }

    fn write(&self) {
        let l = &self.live;
        let v = serde_json::json!({
            "kind": l.kind, "started_ms": l.started_ms, "turns": l.turns,
            "last_tool": l.last_tool, "journal": l.journal,
        });
        put(&self.path, &v.to_string());
    }

    /// Note one event of the session. A turn is one message of the agent: a text or a tool call.
    pub fn event(&mut self, ev: &AgentEvent) {
        match ev {
            AgentEvent::ToolCall { summary, name } => {
                self.live.turns += 1;
                self.live.last_tool = if summary.trim().is_empty() {
                    lower_first(name)
                } else {
                    lower_first(summary)
                };
            }
            AgentEvent::Text(_) => self.live.turns += 1,
            _ => return,
        }
        self.write();
    }

    /// The session ended: there is no live line any more.
    pub fn finish(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn live(data: &Path, key: &str, now_ms: u64) -> Option<FixLive> {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(live_path(data, key)).ok()?).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let started_ms = v["started_ms"].as_u64().unwrap_or(0);
    Some(FixLive {
        kind: s("kind"),
        started_ms,
        elapsed_ms: now_ms.saturating_sub(started_ms),
        turns: v["turns"].as_u64().unwrap_or(0) as u32,
        last_tool: s("last_tool"),
        journal: s("journal"),
    })
}

/// What one repair session left, before the ladder says how it ended.
#[derive(Default, Clone, Debug)]
pub struct Session {
    pub commit: String,
    pub files: Vec<String>,
    pub summary: String,
}

/// The first [`SUMMARY_MAX`] characters of a closing summary, on one paragraph's worth of lines.
pub fn clip_summary(text: &str) -> String {
    text.trim().chars().take(SUMMARY_MAX).collect()
}

pub fn keep_session(data: &Path, batch: u64, s: &Session) {
    let v = serde_json::json!({"commit": s.commit, "files": s.files, "summary": s.summary});
    put(
        &data.join(SESSION_DIR).join(format!("{batch}.json")),
        &v.to_string(),
    );
}

/// The session's leavings, once: the next attempt starts from nothing.
pub fn take_session(data: &Path, batch: u64) -> Option<Session> {
    let path = data.join(SESSION_DIR).join(format!("{batch}.json"));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
    let _ = std::fs::remove_file(path);
    Some(Session {
        commit: v["commit"].as_str().unwrap_or("").to_string(),
        files: v["files"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        summary: v["summary"].as_str().unwrap_or("").to_string(),
    })
}

/// Keep how an attempt ended, with what its session left (if it ran one).
#[allow(clippy::too_many_arguments)]
pub fn keep_result(
    data: &Path,
    batch: u64,
    round: usize,
    attempt: usize,
    at_ms: u64,
    outcome: &str,
    detail: &str,
) {
    let s = take_session(data, batch).unwrap_or_default();
    let commit = if outcome == "fixed" && s.commit.is_empty() {
        detail.to_string()
    } else {
        s.commit
    };
    let line = serde_json::json!({
        "batch": batch, "round": round, "attempt": attempt, "at_ms": at_ms,
        "outcome": outcome, "commit": commit, "files": s.files, "summary": s.summary,
        "detail": detail.chars().take(1000).collect::<String>(),
    });
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join(RESULTS_FILE))
    {
        let _ = writeln!(f, "{line}");
    }
}

pub fn results(data: &Path, batch: u64) -> Vec<FixResult> {
    let text = std::fs::read_to_string(data.join(RESULTS_FILE)).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["batch"].as_u64() == Some(batch))
        .map(|v| {
            let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
            FixResult {
                round: v["round"].as_u64().unwrap_or(0) as u32,
                attempt: v["attempt"].as_u64().unwrap_or(0) as u32,
                at_ms: v["at_ms"].as_u64().unwrap_or(0),
                outcome: s("outcome"),
                commit: s("commit"),
                files: v["files"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                summary: s("summary"),
                detail: s("detail"),
            }
        })
        .collect()
}

/// Which rung a run's id belongs to: `(round, name, ordinal, the rung's own id)`.
/// `b1619-r1-bis2` is the second bisect subset of round 1; `b1619-r1-fix-base` the base reading;
/// `b1619-r1-fix1` the first repair's verification; `b1619-r1x` the rerun; `b1619-r1` the suites.
fn parse_rung(batch: u64, id: &str) -> Option<(u32, &'static str, u32, String)> {
    let rest = id.strip_prefix(&format!("b{batch}-r"))?;
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let round: u32 = rest[..digits].parse().ok()?;
    let tail = &rest[digits..];
    let own = |suffix: &str| format!("b{batch}-r{round}{suffix}");
    let number = |s: &str| -> u32 {
        s.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap_or(0)
    };
    Some(if tail.is_empty() {
        (round, "suites", 0, own(""))
    } else if tail.starts_with('x') {
        (round, "rerun-failed", 0, own("x"))
    } else if tail.starts_with("-fix-base") {
        (round, "fix-base", 0, own("-fix-base"))
    } else if let Some(n) = tail.strip_prefix("-fix") {
        let n = number(n);
        (round, "fix-forward", n, own(&format!("-fix{n}")))
    } else if let Some(n) = tail.strip_prefix("-bis") {
        let n = number(n);
        (round, "bisect", n, own(&format!("-bis{n}")))
    } else {
        return None;
    })
}

fn rank(name: &str) -> u32 {
    match name {
        "suites" => 0,
        "rerun-failed" => 1,
        "fix-base" => 2,
        "fix-forward" => 3,
        _ => 4,
    }
}

/// "green" when every run was, "red" when one was, "warn" when the others only warned,
/// otherwise empty (not known yet).
fn verdict_of(runs: &[BatchSuiteRun]) -> &'static str {
    if runs.iter().any(|r| r.result == "red") {
        "red"
    } else if !runs.is_empty() && runs.iter().all(|r| r.result == "green") {
        "green"
    } else if !runs.is_empty()
        && runs
            .iter()
            .all(|r| matches!(r.result.as_str(), "green" | "warn"))
    {
        "warn"
    } else {
        ""
    }
}

/// Every rung, in order, from the suite runs the batch kept, the repair attempts, and the
/// bisect's own subsets (`splits`, the tasks of each run in the order the search made them).
pub fn rungs(
    batch: u64,
    runs: &[BatchSuiteRun],
    fixes: &[FixResult],
    splits: &[(u32, Vec<u64>)],
) -> Vec<RungDetail> {
    let mut out: Vec<(u32, &'static str, u32, RungDetail)> = vec![];
    for run in runs {
        let Some((round, name, n, id)) = parse_rung(batch, &run.round) else {
            continue;
        };
        match out.iter_mut().find(|(_, _, _, r)| r.id == id) {
            Some((_, _, _, r)) => r.runs.push(run.clone()),
            None => out.push((
                round,
                name,
                n,
                RungDetail {
                    round,
                    name: name.to_string(),
                    id,
                    runs: vec![run.clone()],
                    ..Default::default()
                },
            )),
        }
    }
    for f in fixes {
        let id = format!("b{batch}-r{}-fix{}", f.round, f.attempt);
        if !out.iter().any(|(_, _, _, r)| r.id == id) {
            out.push((
                f.round,
                "fix-forward",
                f.attempt,
                RungDetail {
                    round: f.round,
                    name: "fix-forward".into(),
                    id,
                    ..Default::default()
                },
            ));
        }
    }
    for (_, _, n, r) in &mut out {
        r.verdict = match r.name.as_str() {
            "fix-forward" => fixes
                .iter()
                .find(|f| f.round == r.round && f.attempt == *n)
                .map(|f| f.outcome.clone())
                .unwrap_or_else(|| verdict_of(&r.runs).to_string()),
            "fix-base" => match verdict_of(&r.runs) {
                "red" => "red at base".to_string(),
                "green" => "green at base".to_string(),
                _ => String::new(),
            },
            _ => verdict_of(&r.runs).to_string(),
        };
        if r.name == "bisect" {
            let nth = splits
                .iter()
                .filter(|(round, _)| *round == r.round)
                .nth((*n as usize).saturating_sub(1));
            r.members = nth.map(|(_, t)| t.clone()).unwrap_or_default();
        }
    }
    out.sort_by_key(|(round, name, n, _)| (*round, rank(name), *n));
    out.into_iter().map(|(_, _, _, r)| r).collect()
}

fn minutes(ms: u64) -> String {
    if ms < 90_000 {
        format!("{} s", ms / 1000)
    } else {
        format!("{} min", ms / 60_000)
    }
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The runner labels a rung's runs ran on, once each, in order.
fn runners(r: &RungDetail) -> String {
    let mut out: Vec<&str> = vec![];
    for run in &r.runs {
        if !run.runner.is_empty() && !out.contains(&run.runner.as_str()) {
            out.push(&run.runner);
        }
    }
    out.join(", ")
}

/// One line for the rungs of the latest round that has any beyond the first run:
/// `round 1: fix-forward fixed 2 files (2 min); fix-base windows-check red at base, on
/// ubuntu-latest; bisect 2 subsets`.
pub fn rung_line(rungs: &[RungDetail], fixes: &[FixResult]) -> String {
    let Some(round) = rungs
        .iter()
        .filter(|r| r.name != "suites")
        .map(|r| r.round)
        .max()
    else {
        return String::new();
    };
    let mut parts: Vec<String> = vec![];
    let mut bisects = 0;
    let mut last_bisect = "";
    for r in rungs.iter().filter(|r| r.round == round) {
        match r.name.as_str() {
            "suites" => {}
            "fix-forward" => {
                let f = fixes
                    .iter()
                    .find(|f| f.round == r.round && r.id.ends_with(&format!("-fix{}", f.attempt)));
                let ms: u64 = r
                    .runs
                    .iter()
                    .flat_map(|x| &x.segments)
                    .map(|s| s.duration_ms)
                    .sum();
                let files = f.map_or(String::new(), |f| {
                    if f.files.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", plural(f.files.len(), "file"))
                    }
                });
                let took = if ms > 0 {
                    format!(" ({})", minutes(ms))
                } else {
                    String::new()
                };
                parts.push(format!("fix-forward {}{files}{took}", r.verdict));
            }
            "fix-base" => {
                let suites: Vec<&str> = r.runs.iter().map(|x| x.suite.as_str()).collect();
                let on = runners(r);
                parts.push(format!(
                    "fix-base {} {}{}",
                    suites.join("+"),
                    r.verdict,
                    if on.is_empty() {
                        String::new()
                    } else {
                        format!(", on {on}")
                    }
                ));
            }
            "bisect" => {
                bisects += 1;
                last_bisect = if r.verdict.is_empty() {
                    "running"
                } else {
                    &r.verdict
                };
            }
            name => parts.push(format!("{name} {}", r.verdict)),
        }
    }
    if bisects > 0 {
        parts.push(format!(
            "bisect {} (last {last_bisect})",
            plural(bisects, "subset")
        ));
    }
    format!("round {round}: {}", parts.join("; "))
}

/// The one line `mason landing` shows for the repair: live while it runs, else the last result.
pub fn fix_line(live: Option<&FixLive>, fixes: &[FixResult]) -> String {
    if let Some(l) = live {
        let tool = if l.last_tool.is_empty() {
            "starting".to_string()
        } else {
            l.last_tool.clone()
        };
        return format!(
            "{} running {}: {tool}, {} turn(s); journal {}",
            l.kind,
            minutes(l.elapsed_ms),
            l.turns,
            l.journal
        );
    }
    let Some(f) = fixes.last() else {
        return String::new();
    };
    let commit = if f.commit.is_empty() {
        String::new()
    } else {
        format!(" commit {}", f.commit.chars().take(10).collect::<String>())
    };
    let files = if f.files.is_empty() {
        String::new()
    } else {
        format!(", {}", plural(f.files.len(), "file"))
    };
    let summary: String = f
        .summary
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    format!(
        "repair round {} attempt {}: {}{commit}{files}{}",
        f.round,
        f.attempt,
        f.outcome,
        if summary.is_empty() {
            String::new()
        } else {
            format!(": {summary}")
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(round: &str, suite: &str, result: &str, runner: &str) -> BatchSuiteRun {
        BatchSuiteRun {
            round: round.into(),
            suite: suite.into(),
            result: result.into(),
            runner: runner.into(),
            ..Default::default()
        }
    }

    #[test]
    fn rungs_come_in_ladder_order_with_their_verdicts() {
        let runs = vec![
            run("b7-r1-bis1", "lint", "green", "this Mac"),
            run("b7-r1-fix-base", "windows-check", "green", "ubuntu-latest"),
            run("b7-r1", "cargo", "red", "marmot"),
            run("b7-r1-bis2", "windows-check", "red", "windows-2022"),
        ];
        let fixes = vec![FixResult {
            round: 1,
            attempt: 1,
            outcome: "still red".into(),
            files: vec!["a".into(), "b".into()],
            ..Default::default()
        }];
        let r = rungs(7, &runs, &fixes, &[(1, vec![3, 4]), (1, vec![3])]);
        let names: Vec<_> = r.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            ["suites", "fix-base", "fix-forward", "bisect", "bisect"]
        );
        assert_eq!(r[1].verdict, "green at base");
        assert_eq!(r[2].verdict, "still red");
        assert_eq!(r[3].members, vec![3, 4]);
        assert_eq!(r[4].verdict, "red");
        let line = rung_line(&r, &fixes);
        assert!(
            line.contains("fix-base windows-check green at base, on ubuntu-latest"),
            "{line}"
        );
        assert!(line.contains("fix-forward still red 2 files"), "{line}");
        assert!(line.contains("bisect 2 subsets (last red)"), "{line}");
    }

    #[test]
    fn a_session_is_followed_then_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Tracker::start(dir.path(), "b3", "repair", "fix3x1");
        t.event(&AgentEvent::ToolCall {
            name: "Edit".into(),
            summary: "Editing crates/core/src/access.rs".into(),
        });
        let l = live(dir.path(), "b3", crate::daemon::now_ms() + 5).unwrap();
        assert_eq!(l.last_tool, "editing crates/core/src/access.rs");
        assert_eq!(l.turns, 1);
        t.finish();
        assert!(live(dir.path(), "b3", 0).is_none());
    }
}
