// SPDX-License-Identifier: GPL-3.0-or-later

//! #3007: a lint red whose files exactly one member touches parks that member before any fix.

use crate::support::{self, lw::W, *};
use mason_core::TaskId;
use serde_json::{json, Value};
use std::time::Duration;

/// Fails when `bad`, `shared`, `a.rs` or `note.md` exists, naming it; `a.rs` is named as a rustc
/// error, `note.md` as a guard does, with no colon after the path.
const LINT: &str = r#"
echo '1..1'
if [ -e a.rs ] && [ ! -e fixed ]; then
    echo 'error[E0063]: missing field `x`'
    echo ' --> a.rs:1:1'
    echo 'not ok 1 - lint'
    exit 1
fi
if [ -e note.md ]; then
    echo "  note.md has no line starting 'Summary: '"
    echo 'not ok 1 - lint'
    exit 1
fi
for f in bad shared; do
    if [ -e "$f" ]; then
        echo "$f: lint error"
        echo 'not ok 1 - lint'
        exit 1
    fi
done
echo 'ok 1 - lint'
"#;

const BATCH: &str = "echo '1..1'\necho 'ok 1 - batch'\n";

fn fixture(actions: Value) -> W {
    let scratch = Scratch::new("true", json!({"turns": [actions]}));
    scratch.write_project("scratch", "true", "");
    let definition = r#"
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.integration]
command = "sh batch.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lint]
command = "sh lint.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lint-fix]
command = "echo repaired > repair"
parser = "tap"
min_tests = 1
level = "landing"
"#;
    let landing = r#"
window = "60s"
max_size = 2
[[tier]]
name = "batch"
suites = ["integration"]

[[tier]]
name = "lint"
suites = ["lint"]

[on_red]
ladder = ["rerun-failed", "fix", "bisect"]
"#;
    scratch.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", landing),
            ("lint.sh", LINT),
            ("batch.sh", BATCH),
        ],
        "lint blame fixture",
    );
    support::lw::retry_git(&scratch.repo, &["fetch", "-q", "origin"]);
    let d = scratch.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s: scratch, d }
}

fn agent(edit: &str) -> Value {
    json!([{"sh": format!(
        "{edit} && git add -A && git -c user.name=Fix -c user.email=fix@fixture commit -sm 'Repair the batch'"
    )}])
}

fn batch(w: &W) -> mason_store::BatchRow {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .into_iter()
        .last()
        .unwrap()
}

fn outcomes(w: &W) -> Vec<Value> {
    std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn pair(w: &W, first: (&str, &str), second: (&str, &str)) -> (TaskId, TaskId) {
    (
        w.task("first task", &[first]),
        w.task("second task", &[second]),
    )
}

#[test]
fn a_lint_error_in_a_file_one_member_added_parks_it_before_any_fix() {
    let w = fixture(agent("git rm -q bad"));
    let (bad, good) = pair(&w, ("bad", "1"), ("right", "2"));
    wait_for(
        "the author to be sent back and the other to land",
        180,
        || w.sent_back(bad).is_some() && w.landed(good) && batch(&w).finished_at.is_some(),
    );
    assert!(outcomes(&w).is_empty(), "{:?}", outcomes(&w));
    assert!(!w.on_main("bad"));
}

#[test]
fn a_guard_line_without_a_colon_parks_only_its_author() {
    let w = fixture(agent("git rm -q note.md"));
    let (bad, good) = pair(&w, ("note.md", "1"), ("right", "2"));
    wait_for(
        "the author to be sent back and the other to land",
        180,
        || w.sent_back(bad).is_some() && w.landed(good) && batch(&w).finished_at.is_some(),
    );
    assert!(outcomes(&w).is_empty(), "{:?}", outcomes(&w));
    assert!(!w.on_main("note.md"));
}

#[test]
fn a_lint_error_in_a_file_two_members_touch_still_goes_to_fix_first() {
    let w = fixture(agent("git rm -q shared"));
    // Same content in both members: the file is in both diffs.
    w.task("first task", &[("shared", "1"), ("left", "1")]);
    w.task("second task", &[("shared", "1"), ("right", "2")]);
    wait_for("a fix attempt to be recorded", 180, || {
        !outcomes(&w).is_empty()
    });
}

#[test]
fn a_compile_error_lint_red_still_goes_to_fix_first() {
    let w = fixture(agent("touch fixed"));
    pair(&w, ("a.rs", "1"), ("right", "2"));
    wait_for("a fix attempt to be recorded", 180, || {
        !outcomes(&w).is_empty()
    });
}
