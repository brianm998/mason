// SPDX-License-Identifier: GPL-3.0-or-later

//! #3028: Land now on one member of a running batch of several takes that member out: it lands
//! alone (lint and the build floor still run; its stopped suites are its own debts) while the
//! rest are verified again as a smaller batch. The whole-batch form (`land-now --batch`, or
//! `POST /batches/{id}/land-now`) still skips the suites for every member. Real git, real
//! suites, the real coordinator; nothing here asserts a duration.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"20m\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// The first run holds still (and says so in `first`) until `go` exists, so the test can press
/// Land now while the batch is verifying. A run that completes appends to `done`.
fn checks(gate: &std::path::Path) -> String {
    let g = gate.display();
    format!(
        r#"#!/bin/sh
n="$1"
trap 'echo x > {g}/stopped; exit 143' TERM HUP INT
echo "1..1"
if [ ! -f {g}/go ]; then echo x > {g}/first; while [ ! -f {g}/go ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done; fi
echo "$n" >> {g}/done
echo "ok 1 - $n"
"#,
        owner = std::process::id()
    )
}

fn press(w: &W, path: &str) -> serde_json::Value {
    let owner = w.d.cfg.owner_names[0].clone();
    let (code, body) = crate::newproject::call(&w.d, "POST", &owner, path, serde_json::json!({}));
    assert_eq!(code, 200, "{body}");
    body
}

/// Did the task owe a suite after the merge? Any status: a debt may be paid by the time we look.
fn owed(w: &W, t: TaskId) -> bool {
    w.d.store
        .debts(Some(t.0), false)
        .unwrap()
        .iter()
        .any(|x| x.scope.starts_with("suite:") && x.deferred)
}

fn two_in_a_batch(gate: &std::path::Path) -> (W, TaskId, TaskId) {
    let script = checks(gate);
    let w = world(TOML, &[("checks.sh", &script)]);
    let one = w.task("one", &[("x/one.txt", "1")]);
    let two = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the batch's first run to be under way", 180, || {
        gate.join("first").exists()
    });
    (w, one, two)
}

#[test]
fn land_now_on_one_member_lands_it_alone_and_the_rest_keep_verifying() {
    let gate = tempfile::tempdir().unwrap();
    let (w, one, two) = two_in_a_batch(gate.path());
    let note = press(&w, &format!("/tasks/{}/land-now", one.0))["note"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        note.contains("lands alone") && note.contains("--batch"),
        "{note}"
    );
    std::fs::write(gate.path().join("go"), "").unwrap();
    wait_for("the marked task to land", 180, || w.landed(one));
    // The rest wait for the window as a smaller group: close it, as the owner would.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("the rest to be a group waiting on the window", 180, || {
        w.landed(two) || mason_daemon::landing::close_window(&w.d, pid, "brian").is_ok()
    });
    wait_for("the other member to land", 180, || w.landed(two));
    assert!(w.on_main("x/one.txt") && w.on_main("x/two.txt"));
    // The marked one landed in a batch of its own, with its stopped suites owed.
    let batches = w.d.store.batches(Some("scratch"), 20).unwrap();
    let ids = |t: TaskId| -> Vec<String> {
        batches
            .iter()
            .filter(|b| b.phase == "landed" && b.tasks.split(',').any(|x| x == t.0.to_string()))
            .map(|b| b.tasks.clone())
            .collect()
    };
    assert_eq!(ids(one), vec![one.0.to_string()], "{batches:?}");
    assert_eq!(ids(two), vec![two.0.to_string()], "{batches:?}");
    assert!(owed(&w, one), "its skipped suites are its own debts");
    // The other member was verified: its suite ran to the end, and it owes nothing.
    assert!(
        std::fs::read_to_string(gate.path().join("done"))
            .unwrap_or_default()
            .contains("integration"),
        "the rest ran the suite"
    );
    assert!(
        !owed(&w, two),
        "the member that kept verifying owes nothing"
    );
}

#[test]
fn land_now_batch_still_skips_the_suites_for_every_member() {
    let gate = tempfile::tempdir().unwrap();
    let (w, one, two) = two_in_a_batch(gate.path());
    let id =
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .into_iter()
            .find(|b| b.finished_at.is_none())
            .expect("a running batch")
            .id;
    press(&w, &format!("/batches/{id}/land-now"));
    // The suite must be stopped, not finished: release it only once the stop has reached it.
    wait_for("Land now to stop the held suite", 180, || {
        gate.path().join("stopped").exists()
    });
    std::fs::write(gate.path().join("go"), "").unwrap();
    wait_for("both to land", 180, || w.landed(one) && w.landed(two));
    let landed_together =
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .iter()
            .any(|b| {
                b.phase == "landed"
                    && b.tasks.split(',').any(|x| x == one.0.to_string())
                    && b.tasks.split(',').any(|x| x == two.0.to_string())
            });
    assert!(landed_together, "one batch landed both");
    assert!(
        owed(&w, one) && owed(&w, two),
        "every member owes the stopped suites: {:?} / {:?}",
        w.d.store.debts(Some(one.0), false).unwrap(),
        w.d.store.debts(Some(two.0), false).unwrap()
    );
}
