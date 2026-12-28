// SPDX-License-Identifier: GPL-3.0-or-later

//! #3878: every post-land run ends in one recorded outcome on its batches, which closes their
//! `post_land` step. No timing is asserted; every wait is for a state.

use crate::support;
use mason_store::PostlandRun;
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
        // A run with no result leaves its landing owed one.
        runs(w).first().is_some_and(|r| {
            r.outcome == "no_result" || w.d.store.postland_pending().unwrap().is_empty()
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
