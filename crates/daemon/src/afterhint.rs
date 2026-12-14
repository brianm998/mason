// SPDX-License-Identifier: GPL-3.0-or-later
//! "Start after #N" in a task body or an agent's reason (#2672): a dependency the filer wrote in
//! words but not as `--after`. Pure text reading plus a look at the world; nothing is emitted here.

use mason_core::{ProjectId, State, TaskId};
use mason_engine::World;

/// The ids written as "after #N" / "after N" / "--after N" in `text` (in order, no repeats).
pub fn after_ids(text: &str) -> Vec<u64> {
    let lower = text.to_ascii_lowercase();
    let mut out = vec![];
    let mut from = 0;
    while let Some(i) = lower[from..].find("after") {
        let mut rest = lower[from + i + 5..].trim_start_matches([' ', '\t']);
        rest = rest.strip_prefix('#').unwrap_or(rest);
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(n) = digits.parse::<u64>() {
            if !out.contains(&n) {
                out.push(n);
            }
        }
        from += i + 5;
    }
    out
}

/// The Coordinate paragraph of a body: from a line starting with "**Coordinate" up to the next
/// blank line or the next bold heading line.
pub fn coordinate_paragraph(body: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in body.lines() {
        let t = line.trim_start();
        if !inside {
            if t.to_ascii_lowercase().starts_with("**coordinate") {
                inside = true;
                out.push_str(t);
                out.push('\n');
            }
            continue;
        }
        if t.is_empty() || t.starts_with("**") {
            break;
        }
        out.push_str(t);
        out.push('\n');
    }
    out
}

/// The ids the body's Coordinate paragraph says to start after.
pub fn body_hint(body: &str) -> Vec<u64> {
    after_ids(&coordinate_paragraph(body))
}

/// Of `ids`, the tasks of `project` that exist, have not landed, can still land, and are not in
/// `skip`.
pub fn unlanded(w: &World, project: ProjectId, ids: &[u64], skip: &[TaskId]) -> Vec<TaskId> {
    ids.iter()
        .map(|n| TaskId(*n))
        .filter(|id| !skip.contains(id))
        .filter(|id| {
            w.tasks.get(id).is_some_and(|t| {
                t.project == project
                    && !matches!(t.state, State::Landed | State::Canceled | State::Failed)
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinate_start_after_is_read() {
        let body = "Problem.\n\n**Coordinate.** Start after #12 has landed.\n\n**Trust.** none\n";
        assert_eq!(body_hint(body), vec![12]);
    }

    #[test]
    fn prose_elsewhere_gives_nothing() {
        let body =
            "Runs after #7 in the pipeline.\n\n**Coordinate.** nothing\n\n**Tests.** after #9\n";
        assert!(body_hint(body).is_empty());
    }

    #[test]
    fn reason_forms() {
        assert_eq!(
            after_ids("hold it with --after 2424, or after #5"),
            vec![2424, 5]
        );
        assert!(after_ids("afterwards, nothing").is_empty());
    }
}
