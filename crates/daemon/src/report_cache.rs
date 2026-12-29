// SPDX-License-Identifier: GPL-3.0-or-later

//! The report's "Prompt cache" section: how much of each provider's input was read from the
//! cache, what was written, and how the agents' resumes after a wait found it. The figures
//! come from the store's usage rows and from the `resumes.jsonl` of the window's tasks only.
//! A figure a provider does not report is `null`, never zero.

use mason_store::UsageRun;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

/// The provider of a recorded turn whose run has no usage row yet: only Claude's stream
/// reports turns.
const TURN_PROVIDER: &str = "claude";

/// One line of a task's `resumes.jsonl`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub run: u64,
    /// `first`, `interim`, `final` or `fresh`.
    pub kind: String,
    /// Epoch ms it was recorded; a line written before this was recorded has none.
    pub at: Option<u64>,
    pub read: u64,
    pub written: u64,
}

impl Line {
    pub fn parse(line: &str) -> Option<Line> {
        let v: Value = serde_json::from_str(line).ok()?;
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        Some(Line {
            run: v["run"].as_u64()?,
            kind: v["kind"].as_str()?.to_string(),
            at: v["at"].as_u64(),
            read: n("read"),
            written: n("write_5m") + n("write_1h") + n("write_other"),
        })
    }
}

/// One recorded turn, with whose it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub provider: String,
    pub project: String,
    pub line: Line,
}

/// The turns in the window of one task's file. A run has one first turn: a session found
/// again after a restart may record it anew. A line with no time of its own is dated by when
/// its run began, and counted when that is not known either.
pub fn lines_in(
    text: &str,
    started: impl Fn(u64) -> Option<u64>,
    (from, to): (u64, u64),
) -> Vec<Line> {
    let mut begun = HashSet::new();
    text.lines()
        .filter_map(Line::parse)
        .filter(|l| l.kind != "first" || begun.insert(l.run))
        .filter(|l| {
            l.at.or_else(|| started(l.run))
                .is_none_or(|at| at >= from && at < to)
        })
        .collect()
}

/// Read the turns of the tasks active in the window: those an event or a usage row names.
/// No other task's folder is opened.
pub fn read(
    active: &BTreeSet<u64>,
    usage: &[UsageRun],
    project_of: impl Fn(u64) -> Option<String>,
    started: impl Fn(u64) -> Option<u64>,
    dir: impl Fn(u64) -> PathBuf,
    window: (u64, u64),
    project: Option<&str>,
) -> Vec<Turn> {
    let mut tasks = active.clone();
    tasks.extend(usage.iter().map(|u| u.task));
    let mut adapters: BTreeMap<(u64, u64), &str> = BTreeMap::new();
    for u in usage.iter().filter(|u| !u.adapter.is_empty()) {
        if let Some(run) = crate::provider_stats::run_of(&u.attempt) {
            adapters.insert((u.task, run), &u.adapter);
        }
    }
    let mut out = vec![];
    for task in tasks {
        let name = project_of(task)
            .or_else(|| {
                usage
                    .iter()
                    .find(|u| u.task == task)
                    .map(|u| u.project.clone())
            })
            .unwrap_or_default();
        if project.is_some_and(|p| p != name) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(dir(task).join("resumes.jsonl")) else {
            continue;
        };
        for line in lines_in(&text, &started, window) {
            let provider = adapters.get(&(task, line.run)).copied();
            out.push(Turn {
                provider: provider.unwrap_or(TURN_PROVIDER).to_string(),
                project: name.clone(),
                line,
            });
        }
    }
    out
}

#[derive(Default)]
struct Tally {
    /// Input read from the cache and all input, over the rows that say both.
    read: Option<(u64, u64)>,
    written: Option<u64>,
    /// Whether any turn was recorded: without one the stream reports none.
    turns: bool,
    warm: u64,
    cold: u64,
    cold_rewritten: u64,
    fresh: u64,
    sessions: u64,
    first_written: u64,
}

/// One row per provider and project.
pub fn section(usage: &[UsageRun], turns: &[Turn], project: Option<&str>) -> Value {
    let wanted = |p: &str| project.is_none_or(|x| x == p);
    let mut by: BTreeMap<(&str, &str), Tally> = BTreeMap::new();
    for u in usage.iter().filter(|u| wanted(&u.project)) {
        let t = by.entry((&u.adapter, &u.project)).or_default();
        if let (Some(read), Some(input)) = (u.cache_read, u.input) {
            let (r, all) = t.read.get_or_insert((0, 0));
            *r += read;
            *all += input + read + u.cache_create.unwrap_or(0);
        }
        if let Some(w) = u.cache_create {
            *t.written.get_or_insert(0) += w;
        }
    }
    for turn in turns.iter().filter(|t| wanted(&t.project)) {
        let t = by.entry((&turn.provider, &turn.project)).or_default();
        let l = &turn.line;
        t.turns = true;
        // A fresh continuation is a new session: its turn is a first turn, and reading
        // nothing back is what was chosen, so it is neither warm nor cold.
        if l.kind == "first" || l.kind == "fresh" {
            t.sessions += 1;
            t.first_written += l.written;
        }
        match l.kind.as_str() {
            "first" => {}
            "fresh" => t.fresh += 1,
            // Cold: more was written again than was read back.
            _ if l.written > l.read => {
                t.cold += 1;
                t.cold_rewritten += l.written;
            }
            _ => t.warm += 1,
        }
    }
    by.into_iter()
        .map(|((provider, project), t)| {
            let share = t
                .read
                .filter(|(_, all)| *all > 0)
                .map(|(read, all)| (read as f64 * 1000.0 / all as f64).round() / 10.0);
            let resumes = t.turns.then(|| {
                json!({"warm": t.warm, "cold": t.cold,
                       "cold_rewritten": t.cold_rewritten, "fresh": t.fresh})
            });
            let first = (t.sessions > 0).then(|| {
                json!({"sessions": t.sessions, "avg_written": t.first_written / t.sessions})
            });
            json!({"provider": provider, "project": project, "read_share_percent": share,
                   "tokens_written": t.written, "resumes": resumes, "first_turn": first})
        })
        .collect()
}
