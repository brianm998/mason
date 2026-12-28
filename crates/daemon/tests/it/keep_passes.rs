// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! A test that passed is kept when its run does not end green: a run cut off at its limit keeps
//! the tests that had finished, a retry of the step does not run them again, and the next round
//! after a change runs only what the change can affect.
//!
//! The suite is a stand-in for `cargo test`: it prints a libtest line for each test of the
//! packages it is asked for, less those given to `--skip`. Nothing here asserts how long
//! anything took.

use crate::support;
use mason_core::*;
use mason_daemon::suites::{family_hash, LOCAL_STEP_KIND};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use support::*;

/// `hang`: after the tests of `a` and `b` but the last, print half a line and block, until the
/// file `<log>.go` exists. `red-b`: `b_two` fails while `crates/b/src/lib.rs` has no `fixed`.
const RUN: &str = r##"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
all=" $* "
pkgs=""; prev=""
for w in "$@"; do
  [ "$prev" = "-p" ] && pkgs="$pkgs $w"
  prev="$w"
done
[ -z "$pkgs" ] && pkgs="a b"
rc=0
for c in $pkgs; do
  for t in "${c}_one" "${c}_two"; do
    case "$all" in *" --skip $t "*) continue ;; esac
    if [ $t = b_two ] && [ -e hang ] && [ ! -e "$log.go" ]; then
      printf 'test b_two ... o'
      exec sleep 600
    fi
    if [ $t = b_two ] && [ -e red-b ] && ! grep -q fixed crates/b/src/lib.rs; then
      echo "test $t ... FAILED"; rc=1
    else
      echo "test $t ... ok"
    fi
  done
done
exit $rc
"##;

fn definition(log: &Path) -> String {
    format!(
        r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["cargo"]
on_red = "develop"
max_rounds = 3
next = "land"
uses = {{ compile = 1 }}

[step.land]
type = "landing"
category = "landing"

[suite.cargo]
command = "sh run.sh {log} whole"
dev_command = "sh run.sh {log} {{tests_for_change}}"
rerun = "sh run.sh {log} rerun {{tests}}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
timeout = "5s"
"#,
        log = log.display()
    )
}

const A: &str = "#[test]\nfn a_one() {}\n#[test]\nfn a_two() {}\n";
const B: &str = "#[test]\nfn b_one() {}\n#[test]\nfn b_two() {}\n";

struct Fx {
    _s: Scratch,
    d: Arc<Daemon>,
    t: TaskId,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

impl Fx {
    fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The tests kept as passed by a testing step's own runs, on any tree.
    fn kept(&self) -> BTreeSet<String> {
        let def = self
            .d
            .current_def(self.d.project_id_by_name("scratch").unwrap());
        let h = family_hash(&def, def.testing.suite("cargo").unwrap());
        self.d
            .store
            .green_trees("scratch", &h, LOCAL_STEP_KIND, 10)
            .unwrap()
            .iter()
            .flat_map(|tree| {
                self.d
                    .store
                    .credited_all("scratch", &h, tree, LOCAL_STEP_KIND)
                    .unwrap()
            })
            .collect()
    }

    fn step_failed(&self) -> String {
        let mut got = None;
        wait_for("the test step to fail", 240, || {
            got = self
                .d
                .store
                .read_since(0, 100_000)
                .unwrap()
                .iter()
                .find_map(|e| match &e.event.kind {
                    EventKind::StepFailed { task, reason, .. } if *task == self.t => {
                        Some(reason.clone())
                    }
                    _ => None,
                });
            got.is_some()
        });
        got.unwrap()
    }
}

fn commit(sh: &str) -> Value {
    json!({"sh": format!(
        "{sh} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"
    )})
}

fn submit() -> Value {
    json!({"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}})
}

fn start(turns: Value) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let s = Scratch::new("false", json!({"steps": {"develop": turns}}));
    let def = definition(&log);
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    s.push_files(
        &[
            (".mason/mason.toml", &def),
            ("run.sh", RUN),
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
            ),
            ("crates/a/Cargo.toml", &manifest("a")),
            ("crates/a/src/lib.rs", A),
            ("crates/b/Cargo.toml", &manifest("b")),
            ("crates/b/src/lib.rs", B),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(&d, "Keep", "Do it.", true, TrustSource::Owner, false);
    Fx {
        _s: s,
        d,
        t,
        log,
        _dir: dir,
    }
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// A change to both crates that also adds `marker`.
fn both(marker: &str) -> Value {
    commit(&format!(
        "echo '// change' >> crates/a/src/lib.rs && echo '// change' >> crates/b/src/lib.rs && \
         touch {marker}"
    ))
}

#[test]
fn a_cut_off_run_keeps_the_tests_that_had_passed_and_a_retry_runs_only_the_rest() {
    let fx = start(json!([[both("hang"), submit()]]));
    let reason = fx.step_failed();
    assert!(reason.contains("no result"), "{reason}");
    // The half line of `b_two` is no pass.
    assert_eq!(
        fx.kept(),
        set(&["a_one", "a_two", "b_one"]),
        "{:?}",
        fx.runs()
    );
    let before = fx.runs().len();
    std::fs::write(fx.log.with_extension("go"), "").unwrap();
    mason_daemon::http::retry_task(
        &fx.d,
        fx.t.0,
        mason_daemon::http::RetryAsk {
            auto: true,
            ..Default::default()
        },
    )
    .unwrap();
    wait_state(&fx.d, fx.t, State::Landed, 240);
    let again = fx.runs()[before].clone();
    // `a` passed whole and is not asked for; of `b` only `b_two` is left.
    assert!(!again.contains("-p a"), "{:?}", fx.runs());
    assert!(again.contains("--skip b_one"), "{:?}", fx.runs());
    assert!(!again.contains("--skip b_two"), "{:?}", fx.runs());
}

#[test]
fn the_next_round_after_a_change_runs_only_what_the_change_can_affect() {
    let fx = start(json!([
        [both("red-b"), submit()],
        [commit("echo '// fixed' >> crates/b/src/lib.rs"), submit()]
    ]));
    wait_state(&fx.d, fx.t, State::Landed, 240);
    let runs = fx.runs();
    let step: Vec<&String> = runs.iter().filter(|r| r.starts_with("-p ")).collect();
    assert!(step[0].contains("-p a"), "{runs:?}");
    let last = step.last().unwrap();
    // `a` passed in the red round and the fix in `b` cannot reach it.
    assert!(!last.contains("-p a"), "{runs:?}");
    assert!(last.contains("-p b"), "{runs:?}");
}
