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

static STAGE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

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
    let data = w.s.data_dir.clone();
    let daemon = w.d.clone();
    std::thread::spawn(move || {
        use std::io::Write;
        let mut err = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/stderr")
            .unwrap();
        std::thread::sleep(Duration::from_secs(420));
        let _ = writeln!(err, "WATCHDOG: stage {} data dir {}", STAGE.load(std::sync::atomic::Ordering::SeqCst), data.display());
        let _ = writeln!(err, "{:?}", std::fs::read_dir(&data).map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>()));
        let _ = writeln!(err, "{:?}", std::fs::read_dir(data.join("t")).map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>()));
        if let Ok(events) = daemon.store.read_since(0, 100_000) {
            for e in events.iter().rev().take(40).rev() {
                let line = format!("{:?}", e.event.kind);
                let _ = writeln!(err, "EVENT {}", &line[..line.len().min(300)]);
            }
        }
        let _ = writeln!(err, "BATCHES {:?}", daemon.store.batches(Some("scratch"), 20));
        let mut stack = vec![data.clone()];
        while let Some(p) = stack.pop() {
            for e in std::fs::read_dir(&p).into_iter().flatten().flatten() {
                let path = e.path();
                let skip = ["git", ".git", "covmap", "locks"];
                if skip.iter().any(|n| path.ends_with(n)) {
                    continue;
                }
                match e.file_type() {
                    Ok(t) if t.is_dir() => stack.push(path),
                    Ok(t) if t.is_file() => {
                        let text = std::fs::read_to_string(&path).unwrap_or_default();
                        if text.is_empty() {
                            continue;
                        }
                        let n = text.len().saturating_sub(if path.to_string_lossy().contains("/w/") { 0 } else { 600 });
                        if path.to_string_lossy().contains("/w/") && !path.to_string_lossy().ends_with(".log") {
                            let _ = writeln!(err, "FILE {}", path.display());
                            continue;
                        }
                        let tail = text.get(n..).unwrap_or("");
                        let _ = writeln!(err, "== {}\n{tail}", path.display());
                    }
                    _ => {}
                }
            }
        }
        let _ = std::fs::read_to_string(data.join("landing-fix-runs.jsonl"))
            .map(|t| writeln!(err, "fix runs: {t}"));
        std::process::exit(1);
    });
    STAGE.store(1, std::sync::atomic::Ordering::SeqCst);
    let a = w.task("left half", &[("left", "1")]);
    STAGE.store(2, std::sync::atomic::Ordering::SeqCst);
    let b = w.task("right half", &[("right", "2")]);
    let count = || {
        std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
            .map(|t| t.lines().count())
            .unwrap_or(0)
    };
    STAGE.store(3, std::sync::atomic::Ordering::SeqCst);
    wait_for("the first fix attempt", 120, || count() >= 1);
    STAGE.store(4, std::sync::atomic::Ordering::SeqCst);
    wait_for("the second fix attempt", 120, || count() >= 2);
    STAGE.store(5, std::sync::atomic::Ordering::SeqCst);
    wait_for("both tasks to land", 240, || w.landed(a) && w.landed(b));
    let runs: Vec<Value> = std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(runs.len(), 2, "{runs:?}");
    let _ = std::fs::remove_file(&marker);
}

#[test]
fn probe_without_lint_tier() {
    let marker = std::env::temp_dir().join("probe-a");
    let w = fixture_with(vec![], &marker, false);
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    wait_for("probe a lands", 150, || w.landed(a) && w.landed(b));
}

#[test]
fn probe_with_lint_tier() {
    let marker = std::env::temp_dir().join("probe-b");
    let w = fixture_with(vec![], &marker, true);
    let a = w.task("left half", &[("left", "1")]);
    let b = w.task("right half", &[("right", "2")]);
    wait_for("probe b lands", 150, || w.landed(a) && w.landed(b));
}
