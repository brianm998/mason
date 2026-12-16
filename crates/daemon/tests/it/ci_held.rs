// SPDX-License-Identifier: GPL-3.0-or-later

//! #2611: a landing's CI wait tells the truth. When every run of the commit is over and the
//! verdict still waits, an alert (`ci-held`, apart from `ci-stuck`) says why; the job counts
//! show the finished run, not the last running job; the stuck watch's re-dispatch note says the
//! runs are finished; a task deferred out of a batch says it waits in the landing queue.
//! The scripted CI is held by a file; nothing here asserts how long anything took.

use crate::support;
use std::path::Path;
use support::lw::*;
use support::*;

const HELD: &str = "echo pending; echo 'held: success 42: the required job CI/test was not found in the runs'; echo 'done: 18'";

/// A `direct-ci` world whose scripted CI writes down every trigger; a `release` file in the
/// directory replaces its answer.
fn world_held(dir: &Path, status: &str, stuck_after: &str) -> W {
    let toml = "mode = \"direct-ci\"\nwindow = \"30s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
    let dir = dir.display().to_string();
    let status = status.to_string();
    let stuck_after = stuck_after.to_string();
    world_with(
        toml,
        &move |_| {
            let trigger = format!("echo $MASON_REF >> '{dir}/triggers'; echo $MASON_SHA");
            let cancel = "echo 1".to_string();
            let status =
                format!("if [ -f '{dir}/release' ]; then cat '{dir}/release'; else {status}; fi");
            format!(
                "[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\ncancel = \"{}\"\npoll_s = 1\ntimeout_s = 120\nstuck_after = \"{stuck_after}\"\n",
                q(&trigger),
                q(&status),
                q(&cancel)
            )
        },
        &[],
    )
}

fn alert(w: &W, key: &str) -> Option<String> {
    mason_daemon::attention::alerts_now(&w.d)
        .into_iter()
        .find(|(k, kind, _)| k.contains(key) && kind == "landing")
        .map(|(_, _, t)| t)
}

#[test]
fn a_finished_run_whose_verdict_waits_raises_its_own_alert_and_shows_finished_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let w = world_held(dir.path(), HELD, "1h");
    let t = w.task("held verdict", &[("x/ok.txt", "1")]);
    let mut text = String::new();
    wait_for("the held alert", 90, || {
        alert(&w, "ci-held").is_some_and(|x| {
            text = x;
            true
        })
    });
    assert!(
        text.contains("finished (success, run 42)")
            && text.contains("the verdict still waits")
            && text.contains("CI/test was not found"),
        "{text}"
    );
    // Its own key: the stuck alerts, which diagnosis readers use, are not raised.
    assert!(alert(&w, "ci-stuck").is_none());
    // The job counts are the finished run's: 18 passed, none running.
    wait_for("the finished counts", 30, || {
        w.d.progress_of_task(t).iter().any(|p| {
            p.subs.iter().any(|s| {
                s.jobs
                    .as_ref()
                    .is_some_and(|j| j.succeeded == 18 && j.running == 0)
            })
        })
    });
    std::fs::write(dir.path().join("release"), "green\n").unwrap();
    wait_for("the task to land", 90, || w.landed(t));
    wait_for("the alert to clear", 90, || alert(&w, "ci-held").is_none());
}

#[test]
fn a_redispatch_for_finished_runs_does_not_claim_the_trigger_was_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let w = world_held(dir.path(), HELD, "1s");
    let t = w.task("held, then dispatched again", &[("x/ok.txt", "1")]);
    wait_for("the second trigger", 90, || {
        std::fs::read_to_string(dir.path().join("triggers"))
            .unwrap_or_default()
            .lines()
            .count()
            >= 2
    });
    std::fs::write(dir.path().join("release"), "green\n").unwrap();
    wait_for("the task to land", 90, || w.landed(t));
    wait_for("the batch to finish", 90, || {
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .iter()
            .any(|b| b.id == 1 && b.finished_at.is_some())
    });
    let note =
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .into_iter()
            .find(|b| b.id == 1)
            .map(|b| b.note)
            .unwrap_or_default();
    assert!(
        note.contains("finished") && !note.contains("dropped the trigger"),
        "{note}"
    );
}

#[test]
fn a_task_deferred_out_of_a_batch_says_it_waits_and_raises_no_quiet_badge() {
    let w = world(
        "window = \"30s\"\nmax_size = 3\n[plan]\npredict_jobs = 0\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[],
    );
    let t3 = w.task("three", &[("shared.txt", "from three\n")]);
    let t4 = w.task("four", &[("shared.txt", "from four\n")]);
    let _t1 = w.task("one", &[("x/one.txt", "1")]);
    let mut said = (t3, String::new());
    wait_for("the deferred message", 90, || {
        for t in [t3, t4] {
            for p in w.d.progress_of_task(t) {
                if p.message.starts_with("deferred from batch #") {
                    said = (t, p.message.clone());
                }
            }
        }
        !said.1.is_empty()
    });
    assert!(
        said.1.contains("conflicts with")
            && said.1.contains("shared.txt")
            && said.1.contains("waiting for the next batch")
            && said.1.contains("in the landing queue"),
        "{}",
        said.1
    );
    // Far past any quiet limit, a task waiting in the landing queue has no quiet badge.
    let world = w.d.world().unwrap();
    let mut ctx = mason_daemon::views::Ctx::new(&w.d, &world);
    ctx.now = mason_daemon::daemon::now_ms() + 3_600_000;
    let row = ctx.row(world.tasks.get(&said.0).unwrap());
    assert!(
        row.badge.as_ref().is_none_or(|b| b.kind != "quiet"),
        "{:?}",
        row.badge
    );
}
