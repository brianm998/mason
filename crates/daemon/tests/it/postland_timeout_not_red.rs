// SPDX-License-Identifier: GPL-3.0-or-later

//! #3388: a post-land run whose suites only ran out of time is "not run", not red: it puts up no
//! hold and files no task. A real red still holds, with a `[base-red ...]` trailer the base-red
//! lift can read, and the owner can lift the hold by hand. No timing is asserted; every wait is
//! for a state.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use serde_json::json;

fn toml() -> String {
    "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

/// `integration` says an exit script never started when `notrun.integration` is in the tree and
/// the checkout is not one of a task's or a batch's own branches (that is, in a post-land run).
fn checks() -> String {
    CHECKS.replacen(
        "echo \"1..1\"\n",
        "echo \"1..1\"\ncase \"$(git rev-parse --abbrev-ref HEAD 2>/dev/null)\" in mason/*) ;; *) if [ -n \"$(find . -name notrun.integration -not -path \"./.git/*\")\" ]; \
         then echo \"not ok 1 - s1 (not run: out of time; run the check again to continue)\"; exit 1; fi;; esac\n",
        1,
    )
}

fn pid(d: &mason_daemon::Daemon) -> ProjectId {
    d.project_id_by_name("scratch").unwrap()
}

fn fix_tasks(w: &W) -> Vec<(String, Priority)> {
    w.d.world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.starts_with("Fix or revert"))
        .map(|t| (t.title.clone(), t.priority))
        .collect()
}

fn run_over(w: &W) {
    wait_for("the post-land run to be over", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
}

#[test]
fn a_post_land_run_that_only_ran_out_of_time_holds_nothing() {
    let c = checks();
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    let t = w.task("exit scripts out of time", &[("notrun.integration", "1")]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(240);
    while !w.landed(t) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(
        w.landed(t),
        "state {:?}; batches {:?}; flag {:?}",
        state_of(&w.d, t),
        w.d.store.batches(Some("scratch"), 10).unwrap(),
        w.d.store.landing_flag(t.0)
    );
    run_over(&w);
    assert!(w.d.landing().post_land_hold(pid(&w.d)).is_none());
    assert!(w.d.store.postland_holds().unwrap().is_empty());
    assert!(fix_tasks(&w).is_empty(), "no Fix or revert task");
    // The next task is admitted and lands.
    let next = w.task("next", &[("x/next.txt", "1")]);
    wait_for("the next task to land", 300, || w.landed(next));
    let task = w.d.world().unwrap().tasks.get(&next).cloned().unwrap();
    assert!(w.d.post_land_admission_hold(&task).is_none());
}

fn land_a_red(w: &W) {
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the hold", 300, || {
        w.d.landing().post_land_hold(pid(&w.d)).is_some()
    });
    run_over(w);
}

#[test]
fn a_real_red_holds_files_one_urgent_task_and_carries_the_base_red_trailer() {
    let c = checks();
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    land_a_red(&w);
    let fixes = fix_tasks(&w);
    assert_eq!(fixes.len(), 1, "{fixes:?}");
    assert_eq!(fixes[0].1, Priority::Urgent);
    assert!(fixes[0].0.contains("integration"), "{}", fixes[0].0);
    assert!(!fixes[0].0.contains("lint"), "{}", fixes[0].0);
    let hold = w.d.landing().post_land_hold(pid(&w.d)).unwrap();
    let at = hold.reason.rfind("[base-red ").expect("a base-red trailer");
    let trailer = &hold.reason[at..];
    assert!(
        trailer.ends_with(']') && trailer.contains(" ci="),
        "{trailer}"
    );
    assert!(trailer.contains("suites=integration"), "{trailer}");
}

#[test]
fn the_owner_lift_clears_the_hold_and_admits_the_next_task() {
    let c = checks();
    let w = world_built(&toml(), &[("checks.sh", c.as_str())]);
    land_a_red(&w);
    assert_eq!(lift(&w, json!({})), 400, "a reason is required");
    assert!(w.d.landing().post_land_hold(pid(&w.d)).is_some());
    assert_eq!(
        lift(&w, json!({"reason": "the exit scripts ran out of time"})),
        200
    );
    assert!(w.d.landing().post_land_hold(pid(&w.d)).is_none());
    assert!(w.d.store.postland_holds().unwrap().is_empty());
    assert_eq!(
        lift(&w, json!({"reason": "again"})),
        409,
        "nothing left to lift"
    );
    let next = w.task("next", &[("x/next.txt", "1")]);
    wait_for("the next task to land", 300, || w.landed(next));
    let task = w.d.world().unwrap().tasks.get(&next).cloned().unwrap();
    assert!(w.d.post_land_admission_hold(&task).is_none());
}

fn lift(w: &W, body: serde_json::Value) -> u16 {
    let d = w.d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri("/projects/scratch/landing/lift-post-land")
                .header("content-type", "application/json")
                .header("x-mason-as", "owner")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap()
                .status()
                .as_u16()
        })
}
