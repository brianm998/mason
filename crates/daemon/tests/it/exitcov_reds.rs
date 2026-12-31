// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3745: an exit script that fails in a coverage run is run once more without
//! instrumentation; one that fails there too enters the known-red ledger with one fix task per
//! cause, and does not count toward `known_red_max`. No timing assertions.

use crate::support;
use mason_daemon::exitcov::{script_hash, ExitMap, Skip};
use mason_daemon::exitcov_reds::{confirm_pending, note_wave, records, Verdict, LEDGER_OWNER};
use std::path::PathBuf;
use support::lw::*;
use support::*;

const TOML: &str = "window = \"2s\"\nmax_size = 3\nknown_red_max = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

const DEF: &str = r#"schema = 1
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
command = "sh checks.sh integration"
parser = "tap"
min_tests = 1
level = "unit"

[suite.exit-scripts]
command = "sh run-changed-exit-scripts.sh"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
"#;

pub(crate) struct X {
    pub(crate) w: W,
    /// One line per script run without instrumentation.
    ran: PathBuf,
    _tmp: tempfile::TempDir,
}

fn path(id: &str) -> String {
    format!("scripts/exit/{id}.sh")
}

pub(crate) fn world_of(scripts: &[(&str, &str)]) -> X {
    let tmp = tempfile::tempdir().unwrap();
    let ran = tmp.path().join("ran");
    let runner = format!(
        r#"#!/bin/sh
bad=0
for s in $MASON_EXIT_ONLY; do
  id=$(basename "$s" .sh)
  echo "$id" >> "{}"
  if out=$(sh "$s" 2>&1); then echo "PASS $id"; else
    echo "FAIL $id"; printf '%s\n' "$out" | sed 's/^/    | /'; bad=1
  fi
done
exit $bad
"#,
        ran.display()
    );
    let paths: Vec<(String, &str)> = scripts.iter().map(|(id, t)| (path(id), *t)).collect();
    let mut files: Vec<(&str, &str)> = vec![
        (".mason/mason.toml", DEF),
        ("run-changed-exit-scripts.sh", &runner),
    ];
    files.extend(paths.iter().map(|(p, t)| (p.as_str(), *t)));
    let w = world(TOML, &files);
    X { w, ran, _tmp: tmp }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

impl X {
    fn tip(&self) -> String {
        let base = self.w.d.projects().values().next().unwrap().base_ref();
        sh(&self.w.s.repo, &["rev-parse", &base]).trim().to_string()
    }

    /// The coverage run of `scripts` failed with `why`.
    pub(crate) fn wave_failed(&self, scripts: &[(&str, &str)], why: &str) {
        let mut m = ExitMap {
            commit: self.tip(),
            ..ExitMap::default()
        };
        for (id, text) in scripts {
            m.skipped.insert(
                path(id),
                Skip {
                    hash: script_hash(text),
                    at: now() / 1000,
                    secs: 1,
                    why: why.into(),
                },
            );
        }
        note_wave(&self.w.d, "scratch", &self.tip(), None, &[m]);
    }

    /// Confirm what waits, and wait until nothing does.
    pub(crate) fn confirm(&self) {
        confirm_pending(&self.w.d);
        wait_for("every suspect to have a verdict", 240, || {
            records(&self.w.d).values().all(|r| r.verdict.is_some())
        });
    }

    fn runs(&self, id: &str) -> usize {
        std::fs::read_to_string(&self.ran)
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == id)
            .count()
    }

    fn verdict(&self, id: &str) -> Option<Verdict> {
        records(&self.w.d)
            .get(&("scratch".to_string(), path(id)))
            .and_then(|r| r.verdict)
    }

    pub(crate) fn entries(&self) -> Vec<mason_store::LedgerRow> {
        self.w.d.store.ledger().unwrap()
    }

    fn titles(&self) -> Vec<String> {
        let world = self.w.d.world().unwrap();
        world.tasks.values().map(|t| t.title.clone()).collect()
    }
}

const PASSES: &str = "exit 0\n";
const BROKEN: &str = "echo 'error: no socket'\nexit 1\n";

#[test]
fn a_script_that_fails_under_coverage_is_run_once_without_it() {
    let x = world_of(&[("s1", PASSES)]);
    x.wave_failed(&[("s1", PASSES)], "exited 1: boom");
    assert_eq!(x.verdict("s1"), None);
    assert_eq!(x.runs("s1"), 0);
    x.confirm();
    assert_eq!(x.runs("s1"), 1);
    // The next coverage run fails it again: the text and the code it runs are the same.
    x.wave_failed(&[("s1", PASSES)], "exited 1: boom");
    x.confirm();
    assert_eq!(x.runs("s1"), 1);
}

#[test]
fn a_confirmed_failure_enters_the_ledger_with_a_fix_task() {
    let x = world_of(&[("s1", BROKEN)]);
    x.wave_failed(&[("s1", BROKEN)], "exited 1: error: no socket");
    x.confirm();
    assert_eq!(x.verdict("s1"), Some(Verdict::Red));
    let rows = x.entries();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let r = &rows[0];
    assert_eq!(
        (r.suite.as_str(), r.test.as_str(), r.source.as_str()),
        ("exit-scripts", "s1", "base")
    );
    assert_eq!(r.owner, LEDGER_OWNER);
    assert_eq!(r.first_base, x.tip());
    let fix = r.fix_task.expect("a fix task");
    let titles = x.titles();
    assert_eq!(titles.len(), 1, "{titles:?}");
    assert!(titles[0].starts_with("s1 fails on "), "{titles:?}");
    let world = x.w.d.world().unwrap();
    let body = &world.tasks[&mason_core::TaskId(fix)].body;
    assert!(body.contains("error: no socket"), "{body}");
    // The entry and its task cover the script: nothing is run or filed again.
    let before = x.runs("s1");
    x.wave_failed(&[("s1", BROKEN)], "exited 1: error: no socket");
    x.confirm();
    assert_eq!(x.runs("s1"), before);
    assert_eq!(x.titles().len(), 1);
    // It passes in a later coverage run: the entry goes.
    let mut m = ExitMap {
        commit: x.tip(),
        ..ExitMap::default()
    };
    m.scripts.insert(path("s1"), Default::default());
    note_wave(&x.w.d, "scratch", &x.tip(), None, &[m]);
    assert!(x.entries().is_empty(), "{:?}", x.entries());
}

#[test]
fn a_script_that_fails_only_under_coverage_files_nothing() {
    let x = world_of(&[("s1", PASSES)]);
    x.wave_failed(&[("s1", PASSES)], "exited 1: boom");
    x.confirm();
    assert_eq!(x.verdict("s1"), Some(Verdict::CoverageOnly));
    assert!(x.entries().is_empty());
    assert!(x.titles().is_empty(), "{:?}", x.titles());
}

#[test]
fn scripts_with_the_same_failure_share_one_fix_task() {
    let one = "echo 'error: port 5001 taken'\nexit 1\n";
    let two = "echo 'error: port 6002 taken'\nexit 1\n";
    let scripts = [("s1", one), ("s2", two), ("s3", BROKEN)];
    let x = world_of(&scripts);
    x.wave_failed(&scripts, "exited 1: boom");
    x.confirm();
    let fix = |id: &str| {
        x.entries()
            .into_iter()
            .find(|r| r.test == id)
            .and_then(|r| r.fix_task)
            .unwrap_or_else(|| panic!("no fix task for {id}"))
    };
    assert_eq!(fix("s1"), fix("s2"));
    assert_ne!(fix("s1"), fix("s3"));
    assert_eq!(x.titles().len(), 2, "{:?}", x.titles());
    let world = x.w.d.world().unwrap();
    let body = &world.tasks[&mason_core::TaskId(fix("s1"))].body;
    assert!(
        body.contains("\n- `s1`\n") && body.contains("\n- `s2`\n"),
        "{body}"
    );
}

#[test]
fn a_script_over_the_time_limit_is_not_a_red() {
    let x = world_of(&[("s1", BROKEN)]);
    x.wave_failed(&[("s1", BROKEN)], "over 900 s");
    assert!(records(&x.w.d).is_empty());
    x.confirm();
    assert_eq!(x.runs("s1"), 0);
    assert!(x.entries().is_empty() && x.titles().is_empty());
}

#[test]
fn coverage_reds_do_not_count_toward_the_known_red_ceiling() {
    let a = "echo 'error: no socket'\nexit 1\n";
    let b = "echo 'error: no database'\nexit 1\n";
    let c = "echo 'error: no network'\nexit 1\n";
    let scripts = [("s1", a), ("s2", b), ("s3", c)];
    let x = world_of(&scripts);
    x.wave_failed(&scripts, "exited 1: boom");
    x.confirm();
    // Three causes are shown, above the ceiling of one.
    assert_eq!(x.entries().len(), 3);
    assert_eq!(x.titles().len(), 3);
    let world = x.w.d.world().unwrap();
    let counted = mason_daemon::attention::known_red_counts(&x.w.d, &world, now());
    assert_eq!(counted.get("scratch"), None, "{counted:?}");
    mason_daemon::attention::known_red_ceiling_pass(&x.w.d, now());
    assert!(x.w.d.store.freezes().unwrap().is_empty());
}
