// SPDX-License-Identifier: GPL-3.0-or-later

//! A lint red's signature carries its errors: an attempt that failed on one lint error does not
//! stop the fix rung from trying a different one in the same batch.

use crate::support::{self, lw::W, *};
use mason_core::{EventKind, TaskId};
use serde_json::{json, Value};
use std::time::Duration;

const BATCH: &str = "echo '1..1'\necho 'ok 1 - batch'\n";

fn lint_script(marker: &std::path::Path) -> String {
    format!(
        r#"
echo '1..1'
if [ -e repair ] || [ ! -e left ] || [ ! -e right ]; then
    echo 'ok 1 - lint'
    exit 0
fi
if [ -e '{m}' ]; then
    printf 'error[E0063]: missing field `second` in initializer of `Spec`\n --> crates/b/src/second.rs:21:5\n'
else
    printf 'error[E0063]: missing field `first` in initializer of `Spec`\n --> crates/a/src/first.rs:7:9\n'
fi
exit 1
"#,
        m = marker.display()
    )
}

fn fixture(turns: Vec<Value>, marker: &std::path::Path) -> W {
    fixture_with(turns, marker, true)
}

fn fixture_with(turns: Vec<Value>, marker: &std::path::Path, lint_tier: bool) -> W {
    let scratch = Scratch::new("true", json!({"turns": turns}));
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
max_rounds = 5

[suite.check]
command = "sh batch.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lint]
command = "sh lint.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let lint_part = if lint_tier {
        "[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n\n"
    } else {
        ""
    };
    // The test queues two tasks: the batch is full, and forms, when the second arrives.
    let landing = "window = \"60s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"check\"]\n\n[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\nfix_attempts = 2\nfix_failures = 3\n";
    let landing = landing.replacen("[on_red]", &format!("{lint_part}[on_red]"), 1);
    scratch.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", &landing),
            ("batch.sh", BATCH),
            ("lint.sh", &lint_script(marker)),
            (
                "tests/batch.rs",
                "#[test]\nfn batch() { assert_eq!(1, 1); }\n",
            ),
        ],
        "fix lint signature fixture",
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

/// The batch of two is red in lint only when both halves are there. The first fix attempt is
/// refused by the gate (it deletes a test) and leaves the second error behind. The search then
/// splits the batch: the clean half lands, and the other, run again on top of it (the base moved
/// since its probe), is red and goes back to its task. The lint red of that half is not tried a
/// second time, because nothing is left of the batch to repair (the signature itself, a
/// different error being a different red, is pinned by the `fixagent` unit tests).
#[test]
fn a_refused_fix_of_a_lint_red_lands_the_clean_half_and_sends_the_other_back_without_a_second_attempt() {
    let marker = std::env::temp_dir().join(format!("lint-sig-{}", std::process::id()));
    let _ = std::fs::remove_file(&marker);
    let turns = vec![
        agent(&format!(
            "touch '{}' && git rm tests/batch.rs",
            marker.display()
        )),
        agent("echo repaired > repair"),
    ];
    let w = fixture(turns, &marker);
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    let runs = || -> Vec<Value> {
        std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let sent_back = |t: TaskId| {
        w.d.store
            .read_since(0, 100_000)
            .unwrap()
            .iter()
            .any(|e| matches!(&e.event.kind, EventKind::SentBack { task, .. } if *task == t))
    };
    wait_for("the first fix attempt", 120, || !runs().is_empty());
    wait_for("the clean half to land", 240, || w.landed(a));
    wait_for("the other half to be sent back", 240, || sent_back(b));
    let runs = runs();
    assert_eq!(runs.len(), 1, "one attempt, none for the half sent back: {runs:?}");
    assert_eq!(runs[0]["outcome"], "refused by gate", "{runs:?}");
    assert!(!w.landed(b), "the half that breaks lint on top of the other stays out");
    let _ = std::fs::remove_file(&marker);
}
