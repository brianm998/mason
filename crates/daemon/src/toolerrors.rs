// SPDX-License-Identifier: GPL-3.0-or-later

//! Agents' failed tool calls (task 2273, decision 2072): each one is appended to
//! `tool-errors.jsonl` in its task's folder (an owner session's go to
//! `<data>/tool-errors/owner-<id>.jsonl`), and a daily pass of the introspection cycle groups
//! the last 24 hours by signature across tasks and owner sessions. A signature reached by
//! [`TOOL_ERROR_SOURCES`] of them becomes a `tool_error` finding filed as a proposal in MASON's
//! own project. Normal work (a red `run_check`, a failing test, a compile error) is left out by
//! [`mason_core::introspect::is_normal_work`].

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::AgentEvent;
use mason_core::introspect::{
    detect_tool_errors, group_tool_errors, Stats, ToolErr, TOOL_ERROR_SOURCES,
};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The file in a task's folder.
pub const FILE: &str = "tool-errors.jsonl";
/// A file stops growing past this size: a stream read again, or an agent stuck on one call,
/// must not fill the disk.
const MAX_FILE: u64 = 512 * 1024;
const DAY_MS: u64 = 24 * 3600 * 1000;
/// The window the daily pass groups over.
pub const WINDOW_MS: u64 = DAY_MS;

/// Where an owner session's tool errors go.
pub fn owner_file(d: &Daemon, session: u64) -> PathBuf {
    d.cfg
        .data_dir
        .join("tool-errors")
        .join(format!("owner-{session}.jsonl"))
}

/// Append `ev` to `file` when it is a failed tool call. `run` is the step run (0 for an
/// owner session). Other events are ignored.
pub fn record(file: &Path, run: u64, ev: &AgentEvent) {
    let AgentEvent::ToolError {
        tool,
        command,
        exit,
        line,
    } = ev
    else {
        return;
    };
    record_at(file, run, tool, command, *exit, line, now_ms());
}

/// [`record`] with its fields and time given.
pub fn record_at(
    file: &Path,
    run: u64,
    tool: &str,
    command: &str,
    exit: Option<i64>,
    line: &str,
    at: u64,
) {
    if std::fs::metadata(file).is_ok_and(|m| m.len() >= MAX_FILE) {
        return;
    }
    let sig = mason_core::introspect::tool_signature(tool, command, exit, line);
    let row = json!({"at_ms": at, "run": run, "tool": tool, "command": command,
                     "exit": exit, "line": line, "signature": sig});
    let write = || -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)?;
        writeln!(f, "{row}")
    };
    if let Err(e) = write() {
        tracing::warn!(run, "a tool error could not be recorded: {e}");
    }
}

/// The rows of one file recorded in `[from, to)`, as `source`'s.
fn read(file: &Path, source: &str, from: u64, to: u64) -> Vec<ToolErr> {
    // A file not written since `from` has nothing in the window.
    let fresh = std::fs::metadata(file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .is_none_or(|t| t.as_millis() as u64 >= from);
    if !fresh {
        return vec![];
    }
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            let at = v["at_ms"].as_u64()?;
            (at >= from && at < to).then(|| {
                ToolErr::new(
                    source,
                    v["tool"].as_str().unwrap_or(""),
                    v["command"].as_str().unwrap_or(""),
                    v["exit"].as_i64(),
                    v["line"].as_str().unwrap_or(""),
                    at,
                )
            })
        })
        .collect()
}

/// Every tool error recorded in `[from, to)`: every task's folder and every owner session's
/// file. The signature is worked out again, so a change to it applies to old rows too.
pub fn load(d: &Daemon, from: u64, to: u64) -> Vec<ToolErr> {
    let mut out = vec![];
    let tasks = d.cfg.data_dir.join("t");
    for e in std::fs::read_dir(&tasks).into_iter().flatten().flatten() {
        let Some(id) = e.file_name().to_str().and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        out.extend(read(&e.path().join(FILE), &format!("#{id}"), from, to));
    }
    let owners = d.cfg.data_dir.join("tool-errors");
    for e in std::fs::read_dir(&owners).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(id) = name
            .strip_prefix("owner-")
            .and_then(|n| n.strip_suffix(".jsonl"))
        else {
            continue;
        };
        out.extend(read(&e.path(), &format!("owner session {id}"), from, to));
    }
    out.sort_by(|a, b| a.at.cmp(&b.at).then(a.source.cmp(&b.source)));
    out
}

/// The daily pass: group the last day's tool errors and file each signature that reached
/// enough tasks, in MASON's own project. Returns (filed, already known, refused).
pub fn pass(d: &Arc<Daemon>, now: u64) -> (Vec<u64>, u64, Vec<String>) {
    let (mut filed, mut skipped, mut refused) = (vec![], 0u64, vec![]);
    let Some((_, own)) = crate::proposals::self_project(d) else {
        return (filed, skipped, refused);
    };
    if !own.introspect().enabled {
        return (filed, skipped, refused);
    }
    let from = now.saturating_sub(WINDOW_MS);
    let rows = load(d, from, now);
    let closed = d.store.findings().unwrap_or_default();
    let stats = Stats {
        tool_errors: rows.clone(),
        span_ms: WINDOW_MS,
        ..Default::default()
    };
    for f in detect_tool_errors(&own.id, &rows, TOOL_ERROR_SOURCES, WINDOW_MS) {
        // A fix that did not help is reported, not filed again (as the other rules).
        let latest = closed
            .iter()
            .filter(|r| r.project == f.project && r.rule == f.rule && r.subject == f.subject)
            .max_by_key(|r| r.id);
        if latest.is_some_and(|r| r.verdict == "didnt_help") {
            skipped += 1;
            continue;
        }
        match crate::introspect::file_finding(d, f, &stats) {
            Ok(Some(t)) => filed.push(t.0),
            Ok(None) => skipped += 1,
            Err(why) => refused.push(why),
        }
    }
    (filed, skipped, refused)
}

/// The window since a fix landed, for the close-the-loop pass: the tool errors of
/// `signature` from `from` to `now`.
pub fn after_fix(d: &Daemon, stats: &mut Stats, signature: &str, from: u64, now: u64) {
    stats.tool_errors = load(d, from, now);
    stats.tool_subject = Some(signature.to_string());
    stats.span_ms = now.saturating_sub(from);
}

/// The nightly review's `tool-errors.json`: the top signatures of the last 7 days, with the
/// tasks that hit each one, the count and a sample line.
pub fn facts(d: &Daemon, now: u64) -> Value {
    let rows = load(d, now.saturating_sub(7 * DAY_MS), now);
    let top: Vec<Value> = group_tool_errors(&rows)
        .into_iter()
        .take(30)
        .map(|g| {
            json!({"signature": g.signature, "tool": g.tool, "count": g.count,
                   "tasks": g.sources, "sample": g.sample})
        })
        .collect();
    json!({"window_days": 7, "min_tasks_for_a_finding": TOOL_ERROR_SOURCES, "top": top})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_call_is_appended_with_its_signature_and_other_events_are_not() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("3").join(FILE);
        record(&file, 9, &AgentEvent::Text("hi".into()));
        assert!(!file.exists());
        let ev = AgentEvent::ToolError {
            tool: "Bash".into(),
            command: "gh".into(),
            exit: Some(4),
            line: "You are not logged into any GitHub hosts.".into(),
        };
        record(&file, 9, &ev);
        record(&file, 9, &ev);
        let rows = read(&file, "#3", 0, u64::MAX);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0].signature,
            "gh exit 4: you are not logged into any github hosts"
        );
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("\"signature\":\"gh exit 4: you are not logged into any github hosts\"")
        );
        // Rows outside the window are not read.
        assert!(read(&file, "#3", 0, 1).is_empty());
    }
}
