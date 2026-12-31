// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #1670: the submit gate. A develop run whose submit is accepted is first checked by the daemon
//! (the test step's fast legs): a red goes back to the agent and the task stays in develop, three
//! reds let the next submit through, and a green is recorded under the tree so the test step
//! skips those suites on that tree and says so. The suites are fixtures keyed on files and
//! events, never on a clock.

use crate::support;
use mason_core::*;
use serde_json::json;
use std::path::Path;
use support::*;

/// The `fmt` fixture: red while `bad.txt` is in the worktree. Every run is recorded.
const FMT: &str = r#"#!/bin/sh
G=$1
echo fmt >> "$G/events"
if [ -f bad.txt ]; then echo "test fmt_clean ... FAILED"; exit 1; fi
echo "test fmt_clean ... ok"
"#;

/// The cargo suite fixture: always green, and records that it ran.
const CARGO: &str = r#"#!/bin/sh
G=$1
echo cargo >> "$G/events"
echo "test it_works ... ok"
"#;

fn definition(g: &Path, reds: Option<u32>) -> String {
    let g = g.display();
    let reds = reds.map_or(String::new(), |n| format!("submit_gate_reds = {n}\n"));
    format!(
        r#"schema = 1
start = "develop"

[resource.compile]
count = 2

[resource.test-suite]
count = 2

[step.develop]
type = "agent"
category = "developing"
submit_gate = true
{reds}next = "test"

[step.test]
type = "test"
category = "testing"
uses = {{ test-suite = 1 }}
suites = ["fmt", "cargo-workspace"]
on_red = "develop"
max_rounds = 2
next = "land"

[suite.fmt]
command = "sh fmt.sh {g}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
uses = {{ test-suite = 1 }}

[suite.cargo-workspace]
command = "sh cargo.sh {g}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
uses = {{ test-suite = 1 }}

[binding.unit]
when = ["development", "test_step"]

[impact]
"hello.txt" = ["fmt", "cargo-workspace"]

[step.land]
type = "landing"
category = "landing"
"#
    )
}

const COMMIT: &str = "git add -A && git -c user.name=t -c user.email=t@t commit -qm change";

struct Fx {
    _s: Scratch,
    d: std::sync::Arc<mason_daemon::Daemon>,
    t: TaskId,
    g: tempfile::TempDir,
}

impl Fx {
    fn events(&self) -> Vec<String> {
        std::fs::read_to_string(self.g.path().join("events"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn count(&self, what: &str) -> usize {
        self.events().iter().filter(|e| *e == what).count()
    }

    /// The test step's notes once they hold `needle`.
    fn test_notes_with(&self, needle: &str) -> String {
        let path = self.d.task_dir(self.t).join("test-notes.txt");
        let mut text = String::new();
        wait_for(needle, 180, || {
            text = std::fs::read_to_string(&path).unwrap_or_default();
            text.contains(needle)
        });
        text
    }

    /// The gate's note of a red, once it is written.
    fn gate_note(&self) -> String {
        let dir = self.d.task_dir(self.t);
        let mut text = String::new();
        wait_for("the gate's note of a red", 180, || {
            text = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("submit-gate-r"))
                .filter_map(|e| std::fs::read_to_string(e.path()).ok())
                .collect::<Vec<_>>()
                .join("\n");
            !text.is_empty()
        });
        text
    }
}

/// A task whose agent runs `turns`, one per session turn, in a project with the gate on.
fn start(turns: Vec<serde_json::Value>, reds: Option<u32>) -> Fx {
    start_with(turns, reds, |def| def)
}

/// [`start`] with the definition changed by `edit`.
fn start_with(
    turns: Vec<serde_json::Value>,
    reds: Option<u32>,
    edit: impl FnOnce(String) -> String,
) -> Fx {
    let g = tempfile::tempdir().unwrap();
    let s = Scratch::new("false", json!({"steps": {"develop": turns}}));
    let def = edit(definition(g.path(), reds));
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("fmt.sh", FMT),
            ("cargo.sh", CARGO),
        ],
        "project setup",
    );
    let d = s.start_with(|_| {});
    let t = file_task_as(&d, "Gate", "Do it.", true, TrustSource::Owner, false);
    Fx { _s: s, d, t, g }
}

fn submit() -> serde_json::Value {
    json!({"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}})
}

#[test]
fn a_red_gate_sends_the_note_back_and_the_fixed_submit_goes_through_with_its_suites_reused() {
    let first = json!([
        {"sh": format!("echo hello > hello.txt && echo x > bad.txt && {COMMIT}")},
        submit()
    ]);
    let second = json!([
        {"sh": format!("git rm -q bad.txt && {COMMIT}")},
        submit()
    ]);
    let fx = start(vec![first, second], None);
    // The first submit was checked by the daemon and refused with the check's note.
    let note = fx.gate_note();
    assert!(note.contains("fmt"), "{note}");
    // The second goes through, and the test step leaves the gate's suite out of its run.
    let notes = fx.test_notes_with("green at the submit gate on this tree, not run again");
    assert!(
        notes.contains("fmt: green at the submit gate on this tree, not run again"),
        "{notes}"
    );
    // fmt ran twice at the gate (red, then green) and not again in the test step; the cargo
    // suite is no gate suite, so the test step ran it.
    assert_eq!(fx.count("fmt"), 2, "{:?}", fx.events());
    assert_eq!(fx.count("cargo"), 1, "{:?}", fx.events());
}

#[test]
fn a_gate_that_lists_its_suites_runs_only_those_and_a_red_in_one_refuses_the_submit() {
    let first = json!([
        {"sh": format!("echo hello > hello.txt && echo x > bad.txt && {COMMIT}")},
        submit()
    ]);
    let second = json!([
        {"sh": format!("git rm -q bad.txt && {COMMIT}")},
        submit()
    ]);
    let fx = start_with(vec![first, second], None, |def| {
        def.replace(
            "submit_gate = true\n",
            "submit_gate = true\nsubmit_gate_suites = [\"fmt\"]\n",
        )
        .replace(
            r#""hello.txt" = ["fmt", "cargo-workspace"]"#,
            r#""hello.txt" = ["fmt", "cargo-workspace", "unit-check"]"#,
        ) + "\n[suite.unit-check]\ncheck = \"unit\"\ncommand = \"echo 'test u ... FAILED'; exit 1\"\n\
             parser = \"regex\"\npass_regex = '^test (.+) \\.\\.\\. ok$'\n\
             fail_regex = '^test (.+) \\.\\.\\. FAILED$'\nmin_tests = 1\nlevel = \"check\"\n"
    });
    // The listed suite's red refused the first submit. The `unit` check suite is not listed: it
    // is always red, so had the gate run it the fixed submit would have been refused too, and
    // the note would name it.
    let note = fx.gate_note();
    assert!(
        note.contains("fmt") && !note.contains("unit-check"),
        "{note}"
    );
    let notes = fx.test_notes_with("green at the submit gate on this tree, not run again");
    assert!(
        notes.contains("fmt: green at the submit gate on this tree, not run again"),
        "{notes}"
    );
    assert_eq!(fx.count("fmt"), 2, "{:?}", fx.events());
}

#[test]
fn after_the_allowed_reds_the_next_submit_goes_through_and_the_test_step_decides() {
    let bad = json!([
        {"sh": format!("echo hello > hello.txt && echo x > bad.txt && {COMMIT}")},
        submit()
    ]);
    let again = json!([{"sh": "echo more >> hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm more"}, submit()]);
    let fx = start(vec![bad, again], Some(1));
    // One gate red, then the submit is let through unchecked; the test step runs fmt itself,
    // finds it red, and nothing says it was green at the gate.
    wait_for("the test step to run fmt", 180, || fx.count("fmt") >= 2);
    let notes =
        std::fs::read_to_string(fx.d.task_dir(fx.t).join("test-notes.txt")).unwrap_or_default();
    assert!(!notes.contains("green at the submit gate"), "{notes}");
}
