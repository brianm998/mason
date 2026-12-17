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
if [ -e repair ] || [ ! -e left ] || [ ! -e right ]; then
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

[suite.batch]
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
    let landing = "window = \"60s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"batch\"]\n\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n\n[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\nfix_attempts = 2\nfix_failures = 3\n";
    scratch.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", landing),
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

/// On a failing run, say what the batches and the fix runs recorded.
struct Diag<'a>(&'a W);

impl Drop for Diag<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let root = self.0.s.data_dir.join("t").join("batches");
            for dir in std::fs::read_dir(&root).into_iter().flatten().flatten() {
                for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                    if let Ok(text) = std::fs::read_to_string(f.path()) {
                        let tail: String = text.chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect();
                        eprintln!("== {}\n{tail}", f.path().display());
                    }
                }
            }
            let runs = std::fs::read_to_string(self.0.s.data_dir.join("landing-fix-runs.jsonl"));
            eprintln!("fix runs: {}", runs.unwrap_or_default());
        }
    }
}

#[test]
fn a_second_different_lint_red_gets_its_own_fix_attempt() {
    let marker = std::env::temp_dir().join(format!("lint-sig-{}", std::process::id()));
    let _ = std::fs::remove_file(&marker);
    // Attempt 1 fails (the gate refuses a deleted test) and leaves the second error behind;
    // attempt 2 repairs it.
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
    let _diag = Diag(&w);
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    let runs: Vec<Value> = std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(runs.len(), 2, "{runs:?}");
    let _ = std::fs::remove_file(&marker);
}
