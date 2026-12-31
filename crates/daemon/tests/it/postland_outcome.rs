// SPDX-License-Identifier: GPL-3.0-or-later

//! #3878: every post-land run ends in one recorded outcome on its batches, which closes their
//! `post_land` step. No timing is asserted; every wait is for a state.
//!
//! #4462: a run of the owed exit scripts starts only what fits its time and ends with a verdict.

use crate::support;
use mason_daemon::exitcov;
use mason_store::PostlandRun;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use support::lw::*;
use support::*;

const TOML: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

/// `integration` in a post-land run (a checkout on no `mason/` branch) cannot reach the
/// network while `netdown.integration` is in the tree.
fn checks() -> String {
    CHECKS.replacen(
        "echo \"1..1\"\n",
        r#"case "$(git rev-parse --abbrev-ref HEAD 2>/dev/null)" in mason/*) ;; *)
  if [ "$n" = integration ] && [ -n "$(find . -name netdown.integration -not -path "./.git/*")" ]; then
    echo 'fatal: Could not resolve host: example.invalid'; exit 1
  fi
;; esac
echo "1..1"
"#,
        1,
    )
}

fn world() -> W {
    let c = checks();
    world_built(TOML, &[("checks.sh", c.as_str())])
}

/// Land one task and wait for its post-land run to be recorded and over.
fn land(w: &W, files: &[(&str, &str)]) -> PostlandRun {
    let t = w.task("one", files);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the post-land run to be recorded", 300, || {
        // A run with no result leaves its landing owed one. The row is written before the
        // batch's note and the end of its step, which comes last.
        runs(w).first().is_some_and(|r| {
            (r.outcome == "no_result" || w.d.store.postland_pending().unwrap().is_empty())
                && batch_of(w, r).2.iter().all(Option::is_some)
        })
    });
    let mut all = runs(w);
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

fn runs(w: &W) -> Vec<PostlandRun> {
    w.d.store
        .postland_runs(Some("scratch"), 0, u64::MAX)
        .unwrap()
}

/// The batch of a recorded run: its id, its note and the outcomes of its `post_land` entries,
/// `None` for one still open.
fn batch_of(w: &W, run: &PostlandRun) -> (u64, String, Vec<Option<String>>) {
    let id: u64 = run.batches.parse().expect("one batch");
    let note = w.d.store.batch(id).unwrap().unwrap().note;
    let steps =
        w.d.store
            .batch_steps(id)
            .unwrap()
            .into_iter()
            .filter(|s| s.step == "post_land")
            .map(|s| s.left_at.map(|_| s.outcome))
            .collect();
    (id, note, steps)
}

#[test]
fn a_green_run_closes_the_step_as_green() {
    let w = world();
    let run = land(&w, &[("x/one.txt", "1")]);
    assert_eq!(run.outcome, "green", "{run:?}");
    let (_, note, steps) = batch_of(&w, &run);
    assert_eq!(steps, [Some("green".to_string())]);
    assert!(note.contains("post-land run: green"), "{note}");
}

#[test]
fn a_red_run_is_recorded_with_what_it_led_to() {
    let w = world();
    let run = land(&w, &[("stale.a", "1"), ("stale.b", "1")]);
    assert_eq!(run.outcome, "red", "{run:?}");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let fix = w.d.landing().post_land_hold(pid).unwrap().fix.unwrap();
    assert!(run.detail.contains(&format!("fix task #{fix}")), "{run:?}");
    let (_, note, steps) = batch_of(&w, &run);
    assert_eq!(steps, [Some("red".to_string())]);
    assert!(note.contains("post-land run: red"), "{note}");
}

/// Start the daemon again, with the waits between network reruns cut short.
fn restart(w: &mut W) {
    w.d.shut_down();
    w.d = w.s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.debt_interval = Duration::ZERO;
        c.network_rerun = Duration::from_millis(20);
        c.network_backoff = vec![Duration::from_millis(20); 3];
        c.network_probe = Duration::from_millis(200);
        c.outage_step = Duration::from_millis(20);
        c.network_suite_hold = Duration::from_millis(200);
    });
}

#[test]
fn a_run_with_no_result_says_why() {
    let mut w = world();
    restart(&mut w);
    let run = land(&w, &[("netdown.integration", "1")]);
    assert_eq!(run.outcome, "no_result", "{run:?}");
    assert!(run.detail.contains("network"), "{run:?}");
    let (_, note, steps) = batch_of(&w, &run);
    assert_eq!(steps, [Some("no_result".to_string())]);
    assert!(note.contains("post-land run: no_result"), "{note}");
}

#[test]
fn a_run_with_no_result_is_made_again_up_to_three_times() {
    let mut w = world();
    restart(&mut w);
    let first = land(&w, &[("netdown.integration", "1")]);
    let (id, _, _) = batch_of(&w, &first);
    // Each start makes the run owed to the landing again.
    for made in 2..=4 {
        assert_eq!(w.d.store.postland_pending().unwrap().len(), 1, "still owed");
        assert!(w.d.store.debts(None, true).unwrap().is_empty());
        restart(&mut w);
        wait_for("the run to be made again", 300, || runs(&w).len() == made);
    }
    wait_for("the landing to be given up", 60, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    assert!(runs(&w).iter().all(|r| r.outcome == "no_result"));
    let (_, note, _) = batch_of(&w, &first);
    assert!(note.contains("post-land run lost"), "{note}");
    let landed = w.d.store.batch(id).unwrap().unwrap().landed;
    let owed = w.d.store.debts(None, true).unwrap();
    assert!(
        owed.iter()
            .any(|x| x.scope == "suite:integration" && x.task.to_string() == landed),
        "{owed:?}"
    );
}

#[test]
fn a_stale_open_step_is_closed_at_start() {
    let mut w = world();
    let run = land(&w, &[("x/one.txt", "1")]);
    let (id, _, _) = batch_of(&w, &run);
    wait_for("the batch to have ended", 120, || {
        w.d.store
            .batch_steps(id)
            .unwrap()
            .iter()
            .any(|s| s.step == "ended" && s.left_at.is_some())
    });
    // As a restart inside the run leaves it, with no run owed any more.
    w.d.store.add_batch_step(id, "post_land", 1, 1).unwrap();
    w.d.shut_down();
    w.d = w.s.start();
    wait_for("the step to be closed", 120, || {
        !w.d.store.batches_with_open_step().unwrap().contains(&id)
    });
    let (_, note, steps) = batch_of(&w, &run);
    assert_eq!(
        steps,
        [Some("green".to_string()), Some("no_result".to_string())]
    );
    assert!(note.contains("restarted"), "{note}");
}

/// The exit runner of the scratch project: it writes each script it is given in a post-land
/// checkout (on no branch) to the file named in `ran.path`, and passes it; with `cut` in the
/// tree it says there that the run's time budget cut it.
const RUNNER: &str = r#"#!/bin/sh
post=
[ "$(git rev-parse --abbrev-ref HEAD)" = HEAD ] && post=1
for s in ${MASON_EXIT_ONLY:-scripts/exit/*.sh}; do
  [ -e "$s" ] || continue
  id="$(basename "$s" .sh)"
  [ -n "$post" ] && echo "$id" >> "$(cat ran.path)"
  if [ -n "$post" ] && [ -e cut ]; then
    echo "FAIL $id (not run: out of time; cut at the run's time budget after 9 s)"
    exit 1
  fi
  echo "PASS $id"
done
"#;

const EXIT_TOML: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 1\n\
    [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
    [[tier]]\nname = \"exit\"\nsuites = [\"exit-scripts-landing\"]\n\
    [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

/// Land a task that adds a script into a base with `s1` and `s2`, of 100 s each, under a suite
/// limit of 5 minutes (180 s of scripts): the post-land run, what it ran and what is still owed.
fn owed_run(files: &[(&str, &str)]) -> (PostlandRun, Vec<String>, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let ran = dir.path().join("ran");
    let ran_path = format!("{}\n", ran.display());
    let mut base = vec![
        ("run-changed-exit-scripts.sh", RUNNER),
        ("ran.path", ran_path.as_str()),
        ("scripts/exit/s1.sh", "#!/bin/sh\n"),
        ("scripts/exit/s2.sh", "#!/bin/sh\n"),
        ("scripts/exit/weights.txt", "s1 100\ns2 100\n"),
    ];
    base.extend_from_slice(files);
    let w = world_built_tweaked(EXIT_TOML, "", &base, false, &|d| {
        d + "\n[suite.exit-scripts-landing]\ncommand = \"sh run-changed-exit-scripts.sh\"\n\
             parser = \"regex\"\npass_regex = '^PASS (.+)$'\nfail_regex = '^FAIL (.+)$'\n\
             min_tests = 1\nlevel = \"landing\"\ntimeout = \"5m\"\n"
    });
    let run = land(&w, &[("scripts/exit/s9001.sh", "#!/bin/sh\n")]);
    let ran = std::fs::read_to_string(&ran).unwrap_or_default();
    let owed = exitcov::owed_scripts(&w.d.cfg.landing_dir(), "scratch");
    (run, ran.lines().map(String::from).collect(), owed)
}

#[test]
fn an_owed_run_starts_only_the_scripts_that_fit_its_limit() {
    let (_, ran, owed) = owed_run(&[]);
    assert_eq!(ran, ["s1"]);
    assert_eq!(owed, ["scripts/exit/s2.sh"]);
    // What the range picks goes first, then the oldest owed; a script too long is passed over.
    let owed: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
    let weights: BTreeMap<String, u64> = [("a", 60), ("b", 500), ("c", 60), ("d", 30)]
        .map(|(k, v)| (k.to_string(), v))
        .into();
    let picks = BTreeSet::from(["c".to_string()]);
    assert_eq!(
        exitcov::postland_fit(&owed, &picks, &weights, 150),
        ["c", "a", "d"]
    );
}

#[test]
fn an_owed_run_whose_started_scripts_all_pass_is_green_and_names_what_is_still_owed() {
    let (run, _, _) = owed_run(&[]);
    assert_eq!(run.outcome, "green", "{run:?}");
    assert!(run.detail.contains("1 passed, 1 still owed"), "{run:?}");
}

#[test]
fn an_owed_run_with_a_cut_script_is_unfinished() {
    let (run, ran, owed) = owed_run(&[("cut", "")]);
    assert_eq!(run.outcome, "unfinished", "{run:?}");
    // The suite reruns a red once; `s2` is never started.
    assert!(!ran.is_empty() && ran.iter().all(|s| s == "s1"), "{ran:?}");
    assert_eq!(owed, ["scripts/exit/s1.sh", "scripts/exit/s2.sh"]);
}
