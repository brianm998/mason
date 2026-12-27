// SPDX-License-Identifier: GPL-3.0-or-later

//! #3552: a post-land run in which nothing ran and failed is unfinished, not red; and a hold
//! whose CI jobs are skipped on the base branch, or whose fix task is canceled, lifts by a run
//! of its suites. No timing is asserted; every wait is for a state.

use crate::support::lw::*;
use crate::support::*;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::*;
use mason_daemon::base_red_lift::{lift_base_red_with, parse_trailer_suites, SuiteProbe};
use mason_daemon::ci_watch::Source;
use std::cell::RefCell;

fn toml() -> String {
    "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

/// `integration` in a post-land or lift run (a checkout on no `mason/` branch):
/// `notrun.integration` in the tree says a script never started; `nameless.integration` holds a
/// path, gets a line there per run, and is red naming no test; `broken.integration` holds a
/// path and is red, naming the test, while that path exists.
fn checks() -> String {
    CHECKS.replacen(
        "echo \"1..1\"\n",
        r#"has() { find . -name "$1.$n" -not -path "./.git/*" | head -1; }
case "$(git rev-parse --abbrev-ref HEAD 2>/dev/null)" in mason/*) ;; *)
  if [ -n "$(has notrun)" ]; then echo "1..1"; echo "not ok 1 - s1 (not run: out of time; run the check again to continue)"; exit 1; fi
  f="$(has nameless)"
  if [ -n "$f" ]; then echo run >> "$(cat "$f")"; echo "1..1"; echo "ok 1 - $n"; exit 1; fi
  f="$(has broken)"
  if [ -n "$f" ] && [ -f "$(cat "$f")" ]; then echo "1..1"; echo "not ok 1 - $n"; exit 1; fi
;; esac
echo "1..1"
"#,
        1,
    )
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn land(w: &W, title: &str, files: &[(&str, &str)]) {
    let t = w.task(title, files);
    wait_for("it to land", 300, || w.landed(t));
}

/// A landed task does not mean its post-land run has been registered yet, so "nothing owed" alone
/// is also true before the run starts: wait for the run's record too.
fn run_over(w: &W) {
    wait_for("the post-land run to be over", 300, || {
        !w.d.store
            .postland_runs(Some("scratch"), 0, u64::MAX)
            .unwrap()
            .is_empty()
            && w.d.store.postland_pending().unwrap().is_empty()
    });
}

fn held(w: &W) -> bool {
    w.d.landing().post_land_hold(pid(w)).is_some()
}

fn wait_for_hold(w: &W) {
    wait_for("the hold", 300, || held(w));
    run_over(w);
}

fn outside(name: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("{name}-{}-{nanos}", std::process::id()))
}

fn assert_no_hold_and_no_fix(w: &W) {
    assert!(!held(w));
    assert!(w.d.store.postland_holds().unwrap().is_empty());
    assert!(!w
        .d
        .world()
        .unwrap()
        .tasks
        .values()
        .any(|t| t.title.starts_with("Fix or revert")));
}

#[test]
fn a_post_land_run_with_only_not_run_scripts_does_not_hold_admissions() {
    let c = checks();
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    land(&w, "scripts out of time", &[("notrun.integration", "1")]);
    run_over(&w);
    assert_no_hold_and_no_fix(&w);

    // A red naming no test, not cut at its limit, is run again and holds nothing either.
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    let count = outside("nameless");
    land(
        &w,
        "red naming nothing",
        &[("nameless.integration", count.to_str().unwrap())],
    );
    run_over(&w);
    let runs = std::fs::read_to_string(&count).unwrap().lines().count();
    let _ = std::fs::remove_file(&count);
    assert!(runs >= 2, "run again once, ran {runs} time(s)");
    assert_no_hold_and_no_fix(&w);
    assert!(
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .any(|b| b.note.contains("post-land unfinished: integration")),
        "recorded as unfinished"
    );
}

#[test]
fn a_post_land_run_naming_a_failed_test_still_holds() {
    let c = checks();
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    land(&w, "breaks it", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for_hold(&w);
    let hold = w.d.landing().post_land_hold(pid(&w)).unwrap();
    assert!(hold.fix.is_some(), "{}", hold.reason);
    assert!(hold.reason.contains("integration"), "{}", hold.reason);
}

struct Probe {
    green: bool,
    asked: RefCell<Vec<Vec<String>>>,
}

impl SuiteProbe for Probe {
    fn run(&self, suites: &[String], _: &str) -> Result<String, String> {
        self.asked.borrow_mut().push(suites.to_vec());
        if self.green {
            Ok("green in the lift run".into())
        } else {
            Err("red".into())
        }
    }
}

/// One finished run at `sha`: `lint` green and `test` as given.
struct Ci {
    test: &'static str,
    sha: String,
}

impl Source for Ci {
    fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(vec![ActionsRun {
            id: 9,
            workflow: "CI".into(),
            sha: self.sha.clone(),
            url: "https://github.com/o/r/actions/runs/9".into(),
            created_ms: 9000,
            conclusion: Some("success".into()),
            event: "push".into(),
        }])
    }
    fn jobs(&self, _: u64) -> Result<Vec<ActionsJob>, String> {
        let job = |id, name: &str, c: &str| ActionsJob {
            id,
            name: name.into(),
            conclusion: Some(c.into()),
            status: "completed".into(),
        };
        // A skipped matrix job keeps its bare id.
        Ok(vec![job(90, "lint", "success"), job(91, "test", self.test)])
    }
    fn log_tail(&self, _: u64) -> Option<String> {
        None
    }
}

#[test]
fn a_hold_whose_ci_jobs_are_skipped_on_the_base_lifts_by_a_suite_run() {
    let c = checks();
    let w = world_built_tweaked(&toml(), "", &[("checks.sh", c.as_str())], false, &|d| {
        d.replacen(
            "command = \"sh checks.sh integration\"",
            "command = \"sh checks.sh integration\"\nci_jobs = [\"test (ubuntu-latest, *)\"]",
            1,
        )
    });
    land(&w, "breaks it", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for_hold(&w);
    let reason = w.d.landing().post_land_hold(pid(&w)).unwrap().reason;
    let (_, globs, ci_less) = parse_trailer_suites(&reason).unwrap();
    assert_eq!(globs, ["test (ubuntu-latest, *)"], "{reason}");
    assert!(ci_less.is_empty(), "{reason}");
    // A base commit made on the one that was red.
    let new = sh(
        &w.s.repo,
        &["commit-tree", "origin/main^{tree}", "-p", "origin/main", "-m", "moved"],
    );
    let new = new.trim();
    let ci = |test| Ci {
        test,
        sha: new.into(),
    };
    let probe = |green| Probe {
        green,
        asked: RefCell::new(vec![]),
    };

    // A job that ran and failed is CI's answer: nothing is run.
    let p = probe(true);
    assert!(lift_base_red_with(&w.d, pid(&w), &ci("failure"), new, &p).is_none());
    assert!(p.asked.borrow().is_empty());
    let p = probe(false);
    assert!(lift_base_red_with(&w.d, pid(&w), &ci("skipped"), new, &p).is_none());
    assert_eq!(p.asked.borrow().as_slice(), [vec!["integration".to_string()]]);
    assert!(held(&w), "red in the run: still held");
    let p = probe(true);
    let note = lift_base_red_with(&w.d, pid(&w), &ci("skipped"), new, &p).expect("lifted");
    assert!(note.contains(new), "{note}");
    assert!(!held(&w));
    assert!(w.d.store.postland_holds().unwrap().is_empty());
}

#[test]
fn a_canceled_fix_task_runs_the_lift_check_at_once() {
    let c = checks();
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    let broken = outside("broken");
    std::fs::write(&broken, "x").unwrap();
    land(
        &w,
        "breaks it for now",
        &[("broken.integration", broken.to_str().unwrap())],
    );
    wait_for_hold(&w);
    let fix = w.d.landing().post_land_hold(pid(&w)).unwrap().fix.unwrap();
    // The cause goes away with the base where it was: only the check for the gone fix sees it.
    std::fs::remove_file(&broken).unwrap();
    assert!(held(&w));
    w.d.emit(EventKind::Canceled {
        task: TaskId(fix),
        delete_branch: false,
    })
    .unwrap();
    wait_for("the hold to lift", 300, || !held(&w));
    assert!(w.d.store.postland_holds().unwrap().is_empty());
}
