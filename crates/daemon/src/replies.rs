// SPDX-License-Identifier: GPL-3.0-or-later

//! Reporter replies (#1751). After the owner's `mason task note --post` asks the reporter
//! something, the task is *waiting on reporter*: a `reply-wait` file in its folder, beside the
//! refine marker files. The tracker poll reads comments only for those tasks, from the wait's
//! start (or the newest recorded reply). A comment by anyone but the owner or the token's
//! account becomes a note of kind `reporter` (outside text: never in the owner section of a
//! prompt) that records the tracker's comment id, ends the wait, makes the refine brief stale
//! (the note's time is after the brief's basis, so `refine::tick` re-runs it within its loop
//! guard) and raises one alert. The note store is on disk, so a comment already recorded is
//! neither added nor announced again after a restart.

use crate::config::TrackerCfg;
use crate::daemon::Daemon;
use mason_adapter_api::service::TrackerAdapter;
use mason_core::*;
use serde_json::{json, Value};
use std::path::Path;

/// The tracker's clock and ours may differ; read a little before the cursor (ids dedupe).
const SLACK_MS: u64 = 60_000;

const WAIT_FILE: &str = "reply-wait";

/// The task starts waiting on the reporter from `at_ms`.
pub fn start_wait(dir: &Path, at_ms: u64) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join(WAIT_FILE), at_ms.to_string());
}

/// When the wait began, if the task is waiting.
pub fn waiting_since(dir: &Path) -> Option<u64> {
    std::fs::read_to_string(dir.join(WAIT_FILE))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn end_wait(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(WAIT_FILE));
}

/// The recorded reporter comments: `(comment id, comment time)`.
fn recorded(dir: &Path) -> Vec<(String, u64)> {
    crate::ownernotes::list(dir)
        .iter()
        .filter(|n| n["kind"].as_str() == Some("reporter"))
        .filter_map(|n| {
            Some((
                n["comment_id"].as_str()?.to_string(),
                n["comment_at_ms"].as_u64().unwrap_or(0),
            ))
        })
        .collect()
}

/// Where to read from: the wait's start, or the newest reply recorded, whichever is later.
fn cursor(dir: &Path, since: u64) -> u64 {
    recorded(dir)
        .iter()
        .map(|(_, t)| *t)
        .max()
        .unwrap_or(0)
        .max(since)
}

/// Whether the wait has lasted longer than `cfg.reply_wait_days` at `now_ms`.
pub fn overdue(dir: &Path, cfg: &TrackerCfg, now_ms: u64) -> bool {
    waiting_since(dir).is_some_and(|s| now_ms >= s.saturating_add(cfg.reply_wait_days * 86_400_000))
}

/// A task's view of it: `{since_ms, overdue}`, or null when it is not waiting.
pub fn view(d: &Daemon, t: &Task, now_ms: u64) -> Value {
    let dir = d.task_dir(t.id);
    let Some(since) = waiting_since(&dir) else {
        return Value::Null;
    };
    let over = d
        .project(t.project)
        .and_then(|p| p.services.tracker.clone())
        .is_some_and(|c| overdue(&dir, &c, now_ms));
    json!({"since_ms": since, "overdue": over})
}

/// Read the comments of every task of `pid` that is waiting on its reporter. Returns the
/// numbers of the issues that got a new reply.
pub fn poll(d: &Daemon, pid: ProjectId, adapter: &dyn TrackerAdapter, now_ms: u64) -> Vec<u64> {
    let Some(p) = d.project(pid) else {
        return vec![];
    };
    let Ok(w) = d.world() else { return vec![] };
    let can = adapter.capabilities().comments;
    let own = adapter.own_login();
    let mut got = vec![];
    for row in d.store.tracker_items(&p.id).unwrap_or_default() {
        let key = format!("reply-{}", row.number);
        let Some(t) = w.tasks.get(&TaskId(row.task)) else {
            continue;
        };
        if t.project != pid || t.state.is_terminal() {
            d.landing().clear(pid, &key);
            continue;
        }
        let dir = d.task_dir(t.id);
        let Some(since) = waiting_since(&dir) else {
            continue;
        };
        // A tracker that cannot list comments leaves the task waiting (and flagged when overdue).
        if !can {
            continue;
        }
        let comments =
            match adapter.comments(row.number, cursor(&dir, since).saturating_sub(SLACK_MS)) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(issue = row.number, "reading the comments failed: {e}");
                    continue;
                }
            };
        let seen: Vec<String> = recorded(&dir).into_iter().map(|(i, _)| i).collect();
        let mut by = String::new();
        for c in comments {
            let mine = own
                .as_deref()
                .is_some_and(|o| o.eq_ignore_ascii_case(&c.author))
                || d.cfg
                    .owner_names
                    .iter()
                    .any(|o| o.eq_ignore_ascii_case(&c.author));
            if mine || seen.contains(&c.id) {
                continue;
            }
            crate::ownernotes::append_with(
                &dir,
                now_ms,
                crate::ownernotes::NOTE_STEP,
                &c.body,
                "reporter",
                &c.author,
                json!({"comment_id": c.id, "comment_at_ms": c.at_ms}),
            );
            by = c.author;
        }
        if !by.is_empty() {
            end_wait(&dir);
            d.landing().raise(
                pid,
                &key,
                "notice",
                &format!("{}: reporter replied on #{} ({by})", p.id, row.number),
            );
            got.push(row.number);
        }
    }
    got
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_starts_ends_and_resumes_from_the_newest_reply() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(waiting_since(d.path()), None);
        start_wait(d.path(), 500);
        assert_eq!(waiting_since(d.path()), Some(500));
        assert_eq!(cursor(d.path(), 500), 500);
        crate::ownernotes::append_with(
            d.path(),
            900,
            "note",
            "it crashes",
            "reporter",
            "x",
            json!({"comment_id": "7", "comment_at_ms": 800}),
        );
        assert_eq!(cursor(d.path(), 500), 800);
        assert_eq!(recorded(d.path()), vec![("7".to_string(), 800)]);
        end_wait(d.path());
        assert_eq!(waiting_since(d.path()), None);
    }
}
