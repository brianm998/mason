// SPDX-License-Identifier: GPL-3.0-or-later

//! What the owner sees of a red batch's repair (s2959): the live progress of the session, what
//! it left on the batch, and every rung of the round with where each run ran.

use super::landing_fix_budget::{finished, fixture, outcomes};
use crate::support::wait_for;
use mason_daemon::views::Ctx;
use mason_protocol::BatchDetail;
use serde_json::{json, Value};

fn detail(w: &crate::support::lw::W) -> BatchDetail {
    // The batch forms after the tasks are filed: nothing to show before it does.
    let Some(id) =
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .into_iter()
            .last()
            .map(|b| b.id)
    else {
        return BatchDetail::default();
    };
    let world = w.d.world().unwrap();
    Ctx::new(&w.d, &world).batch_detail(id)
}

/// A session that makes an edit call, waits for `go` to exist, then repairs and commits.
fn session(go: &std::path::Path) -> Value {
    json!([
        {"tool": {"name": "Edit", "input": {"file_path": "crates/core/src/access.rs"}}},
        {"sh": format!(
            "while [ ! -e '{}' ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done; echo repaired > repair && git add -A && git -c user.name=Fix -c user.email=fix@fixture commit -sm 'Repair the batch'",
            go.display(), owner = std::process::id()
        )},
        {"say": "Removed the duplicate access rows. I could not run windows-check here."}
    ])
}

#[test]
fn a_running_repair_session_shows_its_last_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let w = fixture(vec![session(&go)], "");
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    wait_for("the session's progress line", 240, || {
        detail(&w)
            .fix_live
            .is_some_and(|l| l.last_tool.contains("access.rs"))
    });
    let d = detail(&w);
    let live = d.fix_live.unwrap();
    assert_eq!(live.last_tool, "editing crates/core/src/access.rs");
    assert!(live.turns >= 1, "{live:?}");
    assert!(live.journal.ends_with("/journal"), "{live:?}");
    let line = d.batch.unwrap().fix_line;
    assert!(line.contains("editing crates/core/src/access.rs"), "{line}");
    std::fs::write(&go, "").unwrap();
    finished(&w, &[a, b]);
    assert!(detail(&w).fix_live.is_none());
}

#[test]
fn a_finished_repair_keeps_its_outcome_commit_files_and_summary() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    std::fs::write(&go, "").unwrap();
    let w = fixture(vec![session(&go)], "");
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    assert_eq!(outcomes(&w).len(), 1);
    let d = detail(&w);
    assert_eq!(d.fix_results.len(), 1, "{:?}", d.fix_results);
    let r = &d.fix_results[0];
    assert_eq!(r.outcome, "fixed");
    assert_eq!(r.commit.len(), 40, "{r:?}");
    assert_eq!(r.files, vec!["repair".to_string()]);
    assert!(
        r.summary.starts_with("Removed the duplicate access rows"),
        "{r:?}"
    );
    let line = d.batch.unwrap().fix_line;
    assert!(
        line.contains("fixed") && line.contains(&r.commit[..10]),
        "{line}"
    );
    assert!(line.contains("Removed the duplicate access rows"), "{line}");
}

#[test]
fn a_round_lists_fix_forward_then_the_bisect_with_where_each_run_ran() {
    // The session says it is done but changes nothing, so the ladder goes on to the bisect.
    let w = fixture(vec![json!([{"say": "I found nothing to change."}])], "");
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    finished(&w, &[a, b]);
    let d = detail(&w);
    let names: Vec<&str> = d.rungs.iter().map(|r| r.name.as_str()).collect();
    let fix = names.iter().position(|n| *n == "fix-forward");
    let bis = names.iter().position(|n| *n == "bisect");
    assert!(fix.is_some() && bis.is_some() && fix < bis, "{names:?}");
    assert_ne!(d.rungs[fix.unwrap()].verdict, "");
    for rung in d.rungs.iter().filter(|r| r.name == "bisect") {
        assert!(!rung.runs.is_empty(), "{rung:?}");
        for run in &rung.runs {
            assert!(!run.runner.is_empty() && !run.result.is_empty(), "{run:?}");
        }
    }
    assert!(d.batch.unwrap().rung_line.contains("fix-forward"));
}
