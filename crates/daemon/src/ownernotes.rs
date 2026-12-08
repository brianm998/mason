// SPDX-License-Identifier: GPL-3.0-or-later

//! The notes the owner gave a task's retries (task 988). A retry note is shown once to the next
//! agent step (`jobs::take_retry_note`); the owner's are also kept here, per task, so the
//! reviewer and later develop rounds see the decisions too. They go when the task lands or is
//! canceled, or when the owner clears them.

use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

/// One JSON object per line: `{"at_ms", "step", "note"}`.
pub const FILE: &str = "owner-notes";

fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

/// Append an owner's note, with the time and the step the retry started from.
pub fn append(dir: &Path, at_ms: u64, step: &str, note: &str) {
    append_as(dir, at_ms, step, note, "owner", "");
}

/// The step an owner's `mason task note` is filed under (not tied to a retry).
pub const NOTE_STEP: &str = "note";

/// Append a note with its kind (`owner`, later `refine` and `reporter`) and who wrote it.
pub fn append_as(dir: &Path, at_ms: u64, step: &str, note: &str, kind: &str, by: &str) {
    append_with(dir, at_ms, step, note, kind, by, Value::Null);
}

/// [`append_as`] with `extra` (an object) merged into the line: a refine note's verdict.
pub fn append_with(
    dir: &Path,
    at_ms: u64,
    step: &str,
    note: &str,
    kind: &str,
    by: &str,
    extra: Value,
) {
    let note = note.trim();
    if note.is_empty() {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    let mut v = json!({"at_ms": at_ms, "step": step, "note": note, "kind": kind, "by": by});
    if let Some(m) = extra.as_object() {
        for (k, x) in m {
            v[k] = x.clone();
        }
    }
    let line = v.to_string();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path(dir))
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Every kept note, oldest first.
pub fn list(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(path(dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["note"].as_str().is_some_and(|n| !n.trim().is_empty()))
        .collect()
}

/// Remove them all. Says how many went.
pub fn clear(dir: &Path) -> usize {
    let n = list(dir).len();
    let _ = std::fs::remove_file(path(dir));
    n
}

/// The prompt section for the notes in `dir`, if any.
pub fn block(dir: &Path) -> Option<String> {
    render(&list(dir))
}

pub fn render(notes: &[Value]) -> Option<String> {
    // A reporter's words are outside text, and a refine's brief is a model's: neither is in the
    // owner section.
    let notes: Vec<&Value> = notes
        .iter()
        .filter(|n| !matches!(n["kind"].as_str(), Some("reporter" | "refine")))
        .collect();
    if notes.is_empty() {
        return None;
    }
    let mut s = String::from(
        "=== Owner decisions on this task ===\nThe owner gave these notes when retrying this task. They are the owner's decisions: where one conflicts with the task text above, the note wins (a reduced scope, an accepted deviation). Judge and work against them.\n",
    );
    for n in notes {
        let text = n["note"].as_str().unwrap_or("").trim();
        if n["step"].as_str() == Some(NOTE_STEP) {
            s.push_str(&format!("- (owner note) {text}\n"));
        } else {
            s.push_str(&format!(
                "- (at the `{}` step) {text}\n",
                n["step"].as_str().unwrap_or("?")
            ));
        }
    }
    s.push_str("=== end of owner decisions ===");
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_kept_in_order_and_cleared() {
        let d = tempfile::tempdir().unwrap();
        assert!(block(d.path()).is_none());
        append(d.path(), 1, "develop", "scope is reduced");
        append(d.path(), 2, "review", "  ");
        append(d.path(), 3, "review", "deviation accepted");
        let l = list(d.path());
        assert_eq!(l.len(), 2);
        let b = block(d.path()).unwrap();
        assert!(b.contains("Owner decisions on this task"));
        assert!(b.contains("the note wins"));
        assert!(b.find("scope is reduced") < b.find("deviation accepted"));
        append_as(d.path(), 4, NOTE_STEP, "look in x.rs", "owner", "me");
        append_as(d.path(), 5, NOTE_STEP, "from outside", "reporter", "them");
        let b = block(d.path()).unwrap();
        assert!(b.contains("- (owner note) look in x.rs"));
        assert!(!b.contains("from outside"));
        assert_eq!(list(d.path()).len(), 4);
        assert_eq!(clear(d.path()), 4);
        assert!(block(d.path()).is_none());
    }
}
