// SPDX-License-Identifier: GPL-3.0-or-later

//! The conflict plan in the landing views and the CLI's data (#2826): waiting tasks list their
//! predicted and semantic conflicts, the batch carries its plan note, and `GET /landing` (what
//! `mason landing --conflicts` prints) holds the pairs with their files. Real git, the real
//! coordinator; nothing asserts a duration, each step waits for a condition.

use crate::support;
use mason_daemon::conflict_view::{Graph, Inputs, PREDICTED, RESOLVED, SEMANTIC};
use mason_landing::semantic::{Finding, Kind};
use support::lw::*;
use support::*;

const BASE_STRUCT: &str = "pub struct Task {\n    pub id: u64,\n}\n";
const FIELD: &str = "pub struct Task {\n    pub id: u64,\n    pub approved_text: String,\n}\n";
const LITERAL: &str = "pub fn make() -> Task {\n    Task {\n        id: 2,\n    }\n}\n";

fn items(w: &W) -> Vec<mason_protocol::TaskLanding> {
    let world = w.d.world().unwrap();
    mason_daemon::views::Ctx::new(&w.d, &world)
        .landing("")
        .items
}

fn conflicts_of(w: &W, t: mason_core::TaskId) -> Vec<mason_protocol::ConflictInfo> {
    items(w)
        .into_iter()
        .find(|i| i.task == t.0)
        .map(|i| i.conflicts)
        .unwrap_or_default()
}

#[test]
fn a_fixed_set_of_findings_lands_on_the_right_tasks_and_in_the_plan_note() {
    let g = Graph::build(&Inputs {
        pairs: vec![(2751, 2611, vec!["landing.rs".into()])],
        sem_pairs: vec![(
            7,
            8,
            vec![Finding {
                kind: Kind::Literal,
                summary: "adds `x` to `T`".into(),
                evidence: vec!["src/new.rs:3 literal".into()],
            }],
        )],
        resolved: vec![(1, 2)],
        ..Default::default()
    });
    let kinds = |t| g.seen_by(t).iter().map(|s| s.kind).collect::<Vec<_>>();
    assert_eq!(kinds(2611), vec![PREDICTED]);
    assert_eq!(kinds(8), vec![SEMANTIC]);
    assert_eq!(kinds(2), vec![RESOLVED]);
    assert!(kinds(99).is_empty());
    let (note, held) = g.plan_note(&[10, 11, 12], &[2751, 2611, 7, 8]);
    assert!(
        note.starts_with("3 tasks with no conflict between them; 4 waiting: "),
        "{note}"
    );
    assert!(
        note.contains("#2611 conflicts with #2751 in landing.rs"),
        "{note}"
    );
    assert!(note.contains("#8 conflicts with #7"), "{note}");
    assert_eq!(held, 2, "{note}");
}

#[test]
fn waiting_tasks_list_their_predicted_and_semantic_conflicts_and_the_cli_data_has_the_pairs() {
    let w = world("window = \"600s\"\n", &[("src/task.rs", BASE_STRUCT)]);
    let a = w.task("a edits shared", &[("shared.txt", "from a\n")]);
    let b = w.task("b edits shared", &[("shared.txt", "from b\n")]);
    let s1 = w.task("adds a field", &[("src/task.rs", FIELD)]);
    let s2 = w.task("adds a literal", &[("src/new.rs", LITERAL)]);
    wait_for("the predicted conflict to show on both tasks", 300, || {
        [a, b].iter().all(|t| {
            conflicts_of(&w, *t)
                .iter()
                .any(|c| c.kind == "predicted" && c.files.iter().any(|f| f == "shared.txt"))
        })
    });
    let on_b = conflicts_of(&w, b);
    assert!(
        on_b.iter().any(|c| c.with == format!("#{}", a.0)),
        "{on_b:?}"
    );
    wait_for("the semantic overlap to show on both tasks", 300, || {
        [s1, s2]
            .iter()
            .all(|t| conflicts_of(&w, *t).iter().any(|c| c.kind == "semantic"))
    });
    let on_s2 = conflicts_of(&w, s2);
    assert!(
        on_s2
            .iter()
            .any(|c| c.with == format!("#{}", s1.0) && c.evidence.contains("approved_text")),
        "{on_s2:?}"
    );
    // What `mason landing --conflicts` prints comes from `GET /landing`.
    let (code, body) = crate::newproject::call(
        &w.d,
        "GET",
        &w.d.cfg.owner_names[0],
        "/landing",
        serde_json::json!({}),
    );
    assert_eq!(code, 200, "{body}");
    let p = body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project"] == "scratch")
        .unwrap();
    let edges = p["conflicts"].as_array().unwrap();
    assert!(
        edges.iter().any(|e| e["kind"] == "predicted"
            && e["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "shared.txt")),
        "{edges:?}"
    );
    assert!(edges.iter().any(|e| e["kind"] == "semantic"), "{edges:?}");
    let lines = p["conflict_lines"].as_array().unwrap();
    assert!(
        lines
            .iter()
            .any(|l| l["task"] == b.0 && l["line"].as_str().unwrap().contains("shared.txt")),
        "{lines:?}"
    );
}

#[test]
fn an_open_batch_carries_its_plan_note_and_what_it_holds_out() {
    let w = world_built(
        "window = \"4s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n",
        &[],
    );
    let gate = w.s.root.path().join("gate");
    std::fs::write(&gate, "").unwrap();
    let held = w.task("gated", &[("a/gate.alpha", &gate.to_string_lossy())]);
    let a = w.task("a edits shared", &[("a/shared.txt", "from a\n")]);
    let b = w.task("b edits shared", &[("a/shared.txt", "from b\n")]);
    wait_for("the batch's suite to start", 300, || {
        gate.with_extension("entered").exists()
    });
    let world = w.d.world().unwrap();
    let view = mason_daemon::views::Ctx::new(&w.d, &world).landing("");
    let batch = view
        .batches
        .iter()
        .find(|bl| bl.tasks.contains(&held.0))
        .expect("the batch of the gated task");
    assert!(
        batch.plan_note.contains("no conflict between them"),
        "{}",
        batch.plan_note
    );
    let left = if batch.tasks.contains(&a.0) { b } else { a };
    assert!(!batch.tasks.contains(&left.0), "{:?}", batch.tasks);
    assert!(batch.plan_note.contains("waiting"), "{}", batch.plan_note);
    assert!(
        batch.plan_note.contains("shared.txt"),
        "{}",
        batch.plan_note
    );
    assert!(batch.held_out >= 1);
    std::fs::remove_file(gate).unwrap();
}
