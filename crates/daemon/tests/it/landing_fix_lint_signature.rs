// SPDX-License-Identifier: GPL-3.0-or-later

//! A lint red's signature carries its errors: an attempt that failed on one lint error does not
//! stop the fix rung from trying a different one in the same batch.

use crate::support::{self, lw::W, *};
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
    let landing = "window = \"60s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"check\"]\n\n[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\nfix_attempts = 2\nfix_failures = 3\n";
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

/// The first attempt fails on the first lint error and leaves the second behind. The search then
/// finds that the two tasks break lint only together: one lands and the other is sent back
/// naming it (decision 2999). A different red in the same batch would get its own attempt (the
/// two signatures differ: `two_different_lint_reds_have_different_signatures`), but no red is
/// left in this batch for a second attempt once the search has sent the culprit back.
#[test]
fn a_lint_red_the_first_fix_failed_on_goes_to_the_search_and_the_joint_task_is_sent_back() {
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
    let count = || {
        std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
            .map(|t| t.lines().count())
            .unwrap_or(0)
    };
    wait_for("the first fix attempt", 120, || count() >= 1);
    let report = || {
        format!(
            "{}\n{}\n{}\n{}",
            describe_task(&w.d, a),
            describe_task(&w.d, b),
            std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
                .unwrap_or_default(),
            w.d.store
                .batches(None, 20)
                .unwrap_or_default()
                .iter()
                .map(|b| format!(
                    "batch {}: phase {} tasks [{}] landed [{}] parked [{}] round {} note {:?}",
                    b.id, b.phase, b.tasks, b.landed, b.parked, b.round, b.note
                ))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    wait_for_reporting(
        "one task to land and the other to be sent back",
        240,
        || {
            (w.landed(a) && w.sent_back(b).is_some()) || (w.landed(b) && w.sent_back(a).is_some())
        },
        report,
    );
    let runs: Vec<Value> = std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["outcome"], "refused by gate", "{runs:?}");
    assert!(
        runs[0]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("removed-test-file"),
        "{runs:?}"
    );
    assert!(!(w.landed(a) && w.landed(b)), "{}", report());
    let _ = std::fs::remove_file(&marker);
}
