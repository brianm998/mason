// SPDX-License-Identifier: GPL-3.0-or-later

//! What a light LLM session is asked about a red batch, and how its reply is read (#2100).
//!
//! Two questions: whether a base's red and a task's red have the same cause when their first
//! error lines differ, and which task a red the search could not pin belongs to. The reply is
//! advisory: `unsure`, a missing reply or anything unreadable leaves the answer the pipeline
//! already had. Nothing here runs a session; the daemon does.

use serde_json::Value;

/// The answer to "same cause?".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Same,
    Different,
    Unsure,
}

/// Read a `submit_blame` reply as an answer to "same cause?". Only an explicit `same` excuses.
pub fn cause_of(reply: &Value) -> Cause {
    match reply.get("verdict").and_then(Value::as_str) {
        Some("same") => Cause::Same,
        Some("different") => Cause::Different,
        _ => Cause::Unsure,
    }
}

/// Tasks a reply names to send back, and what to tell them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendBack {
    pub tasks: Vec<u64>,
    pub note: String,
    pub reason: String,
}

/// Read a reply as a send-back of tasks among `active`. A reply that names none of them (or
/// does not say `send_back`) gives `None`: today's behaviour stands.
pub fn send_back_of(reply: &Value, active: &[u64]) -> Option<SendBack> {
    if reply.get("verdict").and_then(Value::as_str) != Some("send_back") {
        return None;
    }
    let mut tasks: Vec<u64> = vec![];
    for t in reply.get("tasks")?.as_array()? {
        if let Some(id) = t.as_u64().filter(|id| active.contains(id)) {
            if !tasks.contains(&id) {
                tasks.push(id);
            }
        }
    }
    if tasks.is_empty() || tasks.len() > 2 {
        return None;
    }
    let text = |k: &str| {
        reply
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    Some(SendBack {
        tasks,
        note: text("note"),
        reason: text("reason"),
    })
}

/// The last `max` lines of `text`.
pub fn tail(text: &str, max: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(max)..].join("\n")
}

/// The prompt for "same cause?": the branch's red and the base's, both as far as they are known.
pub fn cause_prompt(suite: &str, task_first: &str, task_tail: &str, base_text: &str) -> String {
    format!(
        "Suite `{suite}` is red on a task's branch and the base branch is red too, but the first \
         error lines differ, so a plain comparison cannot say whether it is the same failure. \
         Parallel compile output reorders lines, so a different first line does not mean a \
         different cause.\n\nTask's first error:\n{task_first}\n\nTask's log tail:\n{task_tail}\n\n\
         The base's red:\n{base_text}\n\nCall submit_blame once: verdict `same` if both are one \
         cause that the task did not bring, `different` if the task has a failure of its own, \
         `unsure` if you cannot tell. Say why in `reason`. Do not change files."
    )
}

/// The prompt for a red the ladder could not pin on one task.
pub fn ask_prompt(failed: &str, failing: &str, per_task: &[(u64, String)], notes: &str) -> String {
    let mut diffs = String::new();
    for (id, d) in per_task {
        diffs.push_str(&format!("--- task #{id}\n{d}\n"));
    }
    format!(
        "A landing batch is red in {failed} and neither blame by impact nor the bisect could \
         pin the red on one task, so every task in it would go back. Look at the evidence and \
         say whether one task (or two that interact) is to blame.\n\nFailing tests:\n{failing}\n\n\
         What each task changed:\n{diffs}\nWhat the ladder found:\n{notes}\n\nCall submit_blame \
         once: verdict `send_back` with `tasks` (one task, or an interacting pair) and a `note` \
         that tells the author what to fix; or `none` / `unsure` if you cannot name one. Name \
         only tasks you have a reason for. Do not change files."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_an_explicit_same_excuses() {
        assert_eq!(cause_of(&json!({"verdict": "same"})), Cause::Same);
        assert_eq!(cause_of(&json!({"verdict": "different"})), Cause::Different);
        assert_eq!(cause_of(&json!({"verdict": "unsure"})), Cause::Unsure);
        assert_eq!(cause_of(&json!({"verdict": "send_back"})), Cause::Unsure);
        assert_eq!(cause_of(&json!({})), Cause::Unsure);
    }

    #[test]
    fn a_send_back_names_active_tasks_only() {
        let r =
            json!({"verdict": "send_back", "tasks": [4, 9, 4], "note": " fix it ", "reason": "r"});
        let s = send_back_of(&r, &[3, 4, 5]).unwrap();
        assert_eq!(s.tasks, vec![4]);
        assert_eq!(s.note, "fix it");
        assert!(send_back_of(&r, &[1, 2]).is_none());
        assert!(send_back_of(&json!({"verdict": "none", "tasks": [3]}), &[3]).is_none());
        assert!(send_back_of(
            &json!({"verdict": "send_back", "tasks": [1, 2, 3]}),
            &[1, 2, 3]
        )
        .is_none());
    }

    #[test]
    fn the_tail_keeps_the_last_lines() {
        assert_eq!(tail("a\nb\nc", 2), "b\nc");
        assert_eq!(tail("a", 5), "a");
    }
}
