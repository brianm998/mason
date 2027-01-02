// SPDX-License-Identifier: GPL-3.0-or-later

//! #2875: a red batch whose failing test passes alone is confirmed by a rerun of only the test
//! binary that held it, and the batch lands on that: the whole suite runs once (the first run),
//! and the note names the binaries. A fake `cargo` (a script the suite's commands run after `sh`) has two test binaries, one of which fails the first time it runs. Nothing here
//! asserts a duration.

use crate::support::lw::*;

const DEFINITION: &str = r#"schema = 1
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

[suite.cargo-workspace]
command = "sh fakecargo.sh cargo test --workspace --no-fail-fast -- -Z unstable-options"
rerun = "sh fakecargo.sh cargo test --workspace --no-fail-fast -- --exact {tests}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok(?: <[0-9.]+s>)?$'
fail_regex = '^test (.+) \.\.\. FAILED(?: <[0-9.]+s>)?$'
min_tests = 1
level = "unit"
"#;

const LANDING: &str = "window = \"2s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo-workspace\"]\n[on_red]\nladder = [\"rerun-failed\", \"bisect\"]\n";

const FAKE_CARGO: &str = r#"
echo "$*" >> "$(cat calls.path)"
flaky="$(cat flaky.path)"
# `beta::flaky` fails its first two runs (the batch's and the suite's own immediate rerun).
runs() { if [ -e "$flaky" ]; then cat "$flaky"; else echo 0; fi; }
bump() { echo $(($(runs) + 1)) > "$flaky"; }
only=""; prev=""; exact=0
for a in "$@"; do
  [ "$prev" = --test ] && only="$a"
  [ "$a" = --exact ] && exact=1
  prev="$a"
done
rc=0
if [ "$exact" = 1 ]; then
  after=0
  for a in "$@"; do
    if [ "$after" = 1 ]; then
      if [ "$a" = beta::flaky ] && [ "$(runs)" -lt 2 ]; then
        bump; echo "test $a ... FAILED"; rc=101
      else
        echo "test $a ... ok"
      fi
    fi
    [ "$a" = --exact ] && after=1
  done
  exit $rc
fi
if [ -z "$only" ] || [ "$only" = alpha_bin ]; then
  echo "     Running tests/alpha_bin.rs (target/debug/deps/alpha_bin-1)"
  echo "test alpha::one ... ok"
  echo "test result: ok. 1 passed; 0 failed"
fi
if [ -z "$only" ] || [ "$only" = beta_bin ]; then
  echo "     Running tests/beta_bin.rs (target/debug/deps/beta_bin-2)"
  if [ "$(runs)" -ge 2 ]; then
    echo "test beta::flaky ... ok"
    echo "test result: ok. 1 passed; 0 failed"
  else
    bump
    echo "test beta::flaky ... FAILED"
    echo
    echo "failures:"
    echo "    beta::flaky"
    echo
    echo "test result: FAILED. 0 passed; 1 failed"
    echo
    echo "error: test failed, to rerun pass \`-p scratch --test beta_bin\`"
    rc=101
  fi
fi
exit $rc
"#;

#[test]
fn a_flaky_binary_is_confirmed_by_its_own_rerun_and_the_batch_lands() {
    let scratch = tempfile::tempdir().unwrap();
    let calls = scratch.path().join("calls");
    let flaky = scratch.path().join("flaky");
    let (calls_path, flaky_path) = (
        format!("{}\n", calls.display()),
        format!("{}\n", flaky.display()),
    );
    let w = world_full(
        LANDING,
        &|_| String::new(),
        &[
            (".mason/mason.toml", DEFINITION),
            ("fakecargo.sh", FAKE_CARGO),
            ("calls.path", &calls_path),
            ("flaky.path", &flaky_path),
        ],
        "true",
        false,
    );
    // A flake that also fails alone is the one a task is filed for (decision 4786).
    mason_daemon::runs_alone::note_failed_alone(
        &w.d.store,
        "scratch",
        "cargo-workspace",
        "beta::flaky",
        mason_daemon::daemon::now_ms(),
    );
    let a = w.task("first", &[("b/one.txt", "1")]);
    let b = w.task("second", &[("c/two.txt", "2")]);
    let start = std::time::Instant::now();
    while !(w.landed(a) && w.landed(b)) {
        if start.elapsed().as_secs() > 150 {
            let notes: Vec<String> =
                w.d.store
                    .batches(Some("scratch"), 20)
                    .unwrap()
                    .iter()
                    .map(|r| format!("#{} {} {}", r.id, r.phase, r.note))
                    .collect();
            panic!(
                "the tasks did not land; batches {notes:?}; calls {:?}",
                std::fs::read_to_string(&calls)
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
    let note = rows
        .iter()
        .map(|r| r.note.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(note.contains("green on rerun of binaries"), "{note}");
    assert!(note.contains("-p scratch --test beta_bin"), "{note}");
    // #3554: the triage saw it before any cause was searched for, and filed the flake once.
    assert!(note.contains("triage: 1 flaky: not this batch's"), "{note}");
    let title = mason_daemon::autoquarantine::title("cargo-workspace", "beta::flaky");
    let filed =
        w.d.world()
            .unwrap()
            .tasks
            .values()
            .filter(|t| t.title == title)
            .count();
    assert_eq!(filed, 1);
    let log = std::fs::read_to_string(&calls).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    let whole = lines
        .iter()
        .filter(|l| !l.contains("--test") && !l.contains("--exact"))
        .count();
    assert_eq!(whole, 1, "{log}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("-p scratch --test beta_bin") && !l.contains("--exact")),
        "{log}"
    );
    // The narrow rerun is a run of the binary whole, without the workspace flag.
    assert!(
        lines
            .iter()
            .filter(|l| l.contains("--test beta_bin") && !l.contains("--exact"))
            .all(|l| !l.contains("--workspace")),
        "{log}"
    );
}

/// The first run of `beta::flaky` hangs: the watchdog kills it and the parser marks the hang.
/// Its rerun passes.
const HANGING_CARGO: &str = r#"
echo "$*" >> "$(cat calls.path)"
for a in "$@"; do
  if [ "$a" = --exact ]; then
    echo "test beta::flaky ... ok"
    exit 0
  fi
done
echo "test alpha::one ... ok"
echo "mason-world-hung 600000 beta::flaky killed after 600 s"
echo "test beta::flaky ... FAILED"
echo "test result: FAILED. 1 passed; 1 failed"
exit 101
"#;

/// #4144: a hang whose test passes on its rerun is not red, and counts as a flake of the test.
#[test]
fn a_hang_whose_test_passes_on_its_rerun_lands_the_batch_as_its_flake() {
    let scratch = tempfile::tempdir().unwrap();
    let calls = scratch.path().join("calls");
    let calls_path = format!("{}\n", calls.display());
    let w = world_full(
        LANDING,
        &|_| String::new(),
        &[
            (".mason/mason.toml", DEFINITION),
            ("fakecargo.sh", HANGING_CARGO),
            ("calls.path", &calls_path),
        ],
        "true",
        false,
    );
    let a = w.task("first", &[("b/one.txt", "1")]);
    crate::support::wait_for("the task to land", 150, || w.landed(a));
    let flaky: Vec<String> =
        w.d.store
            .flaky_since(0)
            .unwrap()
            .into_iter()
            .map(|(_, test, _)| test)
            .collect();
    assert_eq!(flaky, ["beta::flaky"]);
    let log = std::fs::read_to_string(&calls).unwrap();
    assert_eq!(log.lines().count(), 2, "{log}");
}
