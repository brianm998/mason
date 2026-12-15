// SPDX-License-Identifier: GPL-3.0-or-later

//! A new project's milestone is done (task 2707). The owner of a project made in design mode has
//! a stored plan (task 2706); each landed task is announced on its own, and nothing said "go and
//! test it". This pass finds the lowest milestone not yet announced, and when every one of its
//! tasks is finished (landed, or canceled by the owner, with at least one landed) it raises one
//! `project_ready` alert, `project_ready:<project>:<milestone>`, and records that it did in the
//! plan, so a restart does not raise it again. It stays among the alerts until acknowledged.
//! A milestone with a task that failed or is held raises nothing: the failure alerts cover that.

use crate::daemon::Daemon;
use mason_core::*;
use serde_json::{json, Value};

/// The alert kind.
pub const KIND: &str = "project_ready";

/// Lines of the How to try it section that go into the alert.
const TRY_LINES: usize = 8;

/// What became of a plan task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Landed,
    Canceled,
    /// Anything else: queued, running, failed, held.
    Open,
}

/// The lowest milestone not in `raised`, if it is done: no task of it is open and at least one
/// landed. A milestone that is not done blocks the ones after it.
pub fn next_ready(tasks: &[(u64, Fate)], raised: &[u64]) -> Option<u64> {
    let m = tasks
        .iter()
        .map(|(m, _)| *m)
        .filter(|m| !raised.contains(m))
        .min()?;
    let of: Vec<Fate> = tasks
        .iter()
        .filter(|(x, _)| *x == m)
        .map(|(_, f)| *f)
        .collect();
    let done = of.iter().all(|f| *f != Fate::Open) && of.contains(&Fate::Landed);
    done.then_some(m)
}

/// The "How to try it" section of a STARTUP.md, cut to a few lines.
pub fn how_to_try(startup: &str) -> String {
    let mut lines = vec![];
    let mut inside = false;
    for l in startup.lines() {
        if let Some(h) = l.strip_prefix("## ") {
            if inside {
                break;
            }
            inside = h.trim().eq_ignore_ascii_case("how to try it");
            continue;
        }
        if inside {
            lines.push(l.trim_end());
        }
    }
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let cut = lines.len() > TRY_LINES;
    lines.truncate(TRY_LINES);
    let mut out = lines.join("\n");
    if cut {
        out.push_str("\n...");
    }
    out
}

/// The alert's text.
pub fn text(project: &str, milestone: u64, try_it: &str, landed: usize) -> String {
    let mut t = format!("{project}: Milestone {milestone} is done and ready for you to test");
    t.push_str("\n\n");
    if try_it.is_empty() {
        t.push_str("STARTUP.md has no How to try it section.\n");
    } else {
        t.push_str(&format!(
            "How to try it:\n{try_it}\nSee STARTUP.md for the rest.\n"
        ));
    }
    t.push_str(&format!("\n{landed} task(s) landed in this milestone."));
    t
}

fn fate(d: &Daemon, w: &mason_engine::World, id: u64) -> Fate {
    match w.tasks.get(&TaskId(id)) {
        Some(t) if t.landed.is_some() || t.state == State::Landed => Fate::Landed,
        Some(t) if t.state == State::Canceled => Fate::Canceled,
        _ => {
            let _ = d;
            Fate::Open
        }
    }
}

/// The `project_ready` alerts true now as `(key, kind, text)`; raises (and records) a milestone
/// that has just finished. An alert the owner acknowledged is no longer listed.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let mut out = vec![];
    let Ok(w) = d.world() else { return out };
    let mut acked: Option<Vec<String>> = None;
    for s in d.store.all_owner_sessions(None).unwrap_or_default() {
        let Some(pid) = s.project.filter(|_| s.kind == crate::newproject::KIND) else {
            continue;
        };
        let (brief, _, _) = crate::newproject::stored(d, s.id);
        let plan = &brief["_plan"];
        if plan["state"] != "filed" {
            continue;
        }
        let Some(p) = d.project(ProjectId(pid)) else {
            continue;
        };
        let tasks: Vec<(u64, Fate)> = plan["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| Some((t["milestone"].as_u64()?, fate(d, &w, t["id"].as_u64()?))))
            .collect();
        let mut raised: Vec<Value> = plan["announced"].as_array().cloned().unwrap_or_default();
        let done: Vec<u64> = raised
            .iter()
            .filter_map(|r| r["milestone"].as_u64())
            .collect();
        if let Some(m) = next_ready(&tasks, &done) {
            let startup = mason_landing::git::run(
                &p.path,
                &["show", &format!("{}:STARTUP.md", p.base_ref())],
            )
            .unwrap_or_default();
            let landed = tasks
                .iter()
                .filter(|(x, f)| *x == m && *f == Fate::Landed)
                .count();
            let row =
                json!({"milestone": m, "text": text(&p.id, m, &how_to_try(&startup), landed)});
            raised.push(row);
            let saved = raised.clone();
            // Not recorded means not raised: the next pass tries again.
            if crate::newproject_plan::set_plan(d, s.id, |pl| pl["announced"] = json!(saved))
                .is_err()
            {
                raised.pop();
            }
        }
        for r in &raised {
            let (Some(m), Some(t)) = (r["milestone"].as_u64(), r["text"].as_str()) else {
                continue;
            };
            let key = format!("{KIND}:{}:{m}", p.id);
            let acked = acked.get_or_insert_with(|| {
                d.store
                    .alerts(false)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|a| a.kind == KIND && a.acked_at.is_some())
                    .map(|a| a.key)
                    .collect()
            });
            if !acked.contains(&key) {
                out.push((key, KIND.into(), t.to_string()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Fate::*;

    #[test]
    fn all_landed_raises() {
        assert_eq!(
            next_ready(&[(1, Landed), (1, Landed), (2, Open)], &[]),
            Some(1)
        );
    }

    #[test]
    fn one_queued_does_not() {
        assert_eq!(next_ready(&[(1, Landed), (1, Open)], &[]), None);
    }

    #[test]
    fn landed_plus_canceled_raises() {
        assert_eq!(next_ready(&[(1, Landed), (1, Canceled)], &[]), Some(1));
    }

    #[test]
    fn all_canceled_does_not() {
        assert_eq!(next_ready(&[(1, Canceled), (1, Canceled)], &[]), None);
    }

    #[test]
    fn one_failed_or_held_does_not() {
        // A failed or held task is neither landed nor canceled: it is `Open`.
        assert_eq!(
            next_ready(&[(1, Landed), (1, Open), (1, Landed)], &[]),
            None
        );
    }

    #[test]
    fn milestone_two_waits_for_milestone_one_to_be_raised() {
        let t = [(1, Open), (2, Landed)];
        assert_eq!(next_ready(&t, &[]), None);
        let t = [(1, Landed), (2, Landed)];
        assert_eq!(next_ready(&t, &[]), Some(1));
        assert_eq!(next_ready(&t, &[1]), Some(2));
        assert_eq!(next_ready(&t, &[1, 2]), None);
    }

    #[test]
    fn the_try_section_is_cut_and_the_text_names_the_milestone() {
        let md = "# P\n\n## Goals\n- x\n\n## How to try it\n\nRun `p add hi`.\n1\n2\n3\n4\n5\n6\n7\n8\n\n## After\nz\n";
        let t = how_to_try(md);
        assert!(t.starts_with("Run `p add hi`."), "{t}");
        assert!(t.ends_with("..."), "{t}");
        assert!(!t.contains("After"), "{t}");
        assert_eq!(how_to_try("# P\n## Goals\nx\n"), "");
        let a = text("notes", 1, "Run it.", 2);
        assert!(a.starts_with("notes: Milestone 1 is done and ready for you to test"));
        assert!(a.contains("Run it.") && a.contains("STARTUP.md") && a.contains("2 task(s)"));
    }
}
