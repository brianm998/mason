// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 0387: a red batch that blame cannot pin on one task is split, and only the
//! task (or the tasks together) that reproduce the red go back; the rest land.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

#[test]
fn only_the_task_that_breaks_a_suite_goes_back_and_the_other_two_land() {
    let w = world(TOML, &[]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/red.integration", "boom")]);
    let t3 = w.task("three", &[("x/three.txt", "3")]);
    wait_for("the innocent two to land", 120, || {
        w.landed(t1) && w.landed(t3)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t2).is_some());
    let why = w.sent_back(t2).unwrap();
    assert!(why.contains("integration"), "{why}");
    assert!(w.sent_back(t1).is_none() && w.sent_back(t3).is_none());
    assert!(w.on_main("x/one.txt") && w.on_main("x/three.txt"));
    assert!(!w.on_main("x/red.integration"));
    // The closing note shows the bisection.
    wait_for("the note", 30, || {
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .any(|b| b.note.contains("split to find it") && b.note.contains(&format!("#{}", t2.0)))
    });
}

#[test]
fn two_tasks_that_break_it_only_together_the_first_lands_and_the_second_goes_back_naming_it() {
    // Each of the pair is green alone: they are sub-batches that land one after the other, and
    // the second, probed on top of the first, is red there. What landed is never sent back.
    let w = world(&full_batch(3), &[]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let a = w.task("left", &[("x/joint.a", "1")]);
    let b = w.task("right", &[("x/joint.b", "1")]);
    wait_for(
        "the innocent one and the first of the pair to land",
        120,
        || w.landed(t1) && w.landed(a),
    );
    wait_for("the second to go back", 60, || w.sent_back(b).is_some());
    let why = w.sent_back(b).unwrap();
    assert!(why.contains(&format!("#{}", a.0)), "{why}");
    assert!(w.sent_back(t1).is_none() && w.sent_back(a).is_none());
    assert!(w.on_main("x/joint.a") && !w.on_main("x/joint.b"));
}

#[test]
fn a_batch_tier_red_the_base_shows_too_blames_no_task() {
    // Decision 0539: the whole suite runs at the batch, so a red the base already has must not
    // send anyone back. `integration` is red at the base (`x/red.integration` is in it) and
    // red the same way in the batch: it is excused as also failing at the merge base.
    let w = world(TOML, &[("x/red.integration", "the base is red")]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land", 120, || w.landed(t1) && w.landed(t2));
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    assert!(w.on_main("x/one.txt") && w.on_main("x/two.txt"));
}

#[test]
fn two_tasks_each_red_alone_over_a_green_base_both_go_back() {
    // On 2026-11-18 batch #372 held two tasks forever: one failed `cargo fmt`, the other
    // clippy, each alone, and "every task reproduces the red alone" was taken as the base's
    // red without running the base. The base here is green, so each task goes back.
    let w = world(TOML, &[]);
    let a = w.task("left", &[("x/left/red.integration", "left's own red")]);
    let b = w.task("right", &[("x/right/red.integration", "right's own red")]);
    wait_for("both to go back", 180, || {
        w.sent_back(a).is_some() && w.sent_back(b).is_some()
    });
    for t in [a, b] {
        let why = w.sent_back(t).unwrap();
        assert!(why.contains("integration"), "{why}");
    }
    assert!(!w.on_main("x/left/red.integration") && !w.on_main("x/right/red.integration"));
}

/// The logs of a batch's runs, by file name (#682).
fn batch_logs(w: &W) -> Vec<(String, String)> {
    let b = w.d.store.batches(Some("scratch"), 10).unwrap();
    let id = b.iter().map(|b| b.id).min().unwrap();
    let dir =
        w.d.cfg
            .task_dir(0)
            .parent()
            .unwrap()
            .join("batches")
            .join(id.to_string());
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.ends_with(".log") {
            let t = std::fs::read_to_string(e.path()).unwrap_or_default();
            out.push((n, t));
        }
    }
    out.sort();
    out
}

#[test]
fn a_red_batch_reruns_and_bisects_on_the_failing_tests_and_runs_the_whole_suite_once() {
    // #682: the red run names its failing test; the rerun and every bisect run only that test.
    let w = world_rerun(TOML, &[]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/red.integration", "boom")]);
    let t3 = w.task("three", &[("x/three.txt", "3")]);
    let t4 = w.task("four", &[("x/four.txt", "4")]);
    wait_for("the innocent three to land", 180, || {
        w.landed(t1) && w.landed(t3) && w.landed(t4)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t2).is_some());
    assert!(!w.on_main("x/red.integration"));
    let logs = batch_logs(&w);
    let names: Vec<&str> = logs.iter().map(|(n, _)| n.as_str()).collect();
    // A whole-suite run is one that was not asked for named tests.
    let whole: Vec<&str> = logs
        .iter()
        .filter(|(n, t)| {
            n.ends_with("-integration.log") && t.contains("1..1") && !t.contains("rerun asked for")
        })
        .map(|(n, _)| n.as_str())
        .collect();
    // Only the red round: the halves that pass land on the failing test alone, with nothing
    // else left to run, instead of the survivors' whole run in a second round.
    assert_eq!(whole.len(), 1, "whole-suite logs: {whole:?} of {names:?}");
    let bis: Vec<&(String, String)> = logs
        .iter()
        .filter(|(n, _)| n.contains("-bis") && n.contains("-n-"))
        .collect();
    assert!(!bis.is_empty(), "{names:?}");
    // A half that runs here is built first, as a step of its own.
    assert!(
        names
            .iter()
            .any(|n| n.contains("-bis") && n.ends_with("-b0-integration.log")),
        "{names:?}"
    );
    for (n, t) in bis {
        assert!(t.contains("rerun asked for: integration"), "{n}: {t}");
    }
    wait_for("the note", 30, || {
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .any(|b| b.note.contains("bisected on 1 failing test"))
    });
    // A half that is green on the failing tests alone lands early.
    assert!(batch_notes(&w).iter().any(|n| n.contains("landed early")));
}

/// A batch that forms when it holds exactly `size` tasks: these tests depend on who is in
/// which half, so a slow machine must not cut the batch short at the window.
fn full_batch(size: usize) -> String {
    format!(
        "window = \"60s\"\nmax_size = {size}\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n"
    )
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

#[test]
fn the_half_that_passed_lands_early_and_the_last_task_lands_after_its_own_verification() {
    // #1396: of four, one is red. The half {one, two} passes the full checks beside the red
    // half {three, four}: it lands while that half is still searched; the culprit goes back and
    // four lands after being verified on the new base.
    let (w, [t1, t2, t3, t4]) = while_the_red_half_runs(|w, _| {
        // Hold the search again at its first run over the base with the passing half in it.
        std::fs::write(w.s.root.path().join("gate.after"), "").unwrap();
    });
    let after = w.s.root.path().join("gate.after");
    wait_for("the passing half to land during the search", 180, || {
        w.landed(t1) && w.landed(t2) && w.s.root.path().join("gate.after.entered").exists()
    });
    assert!(w.on_main("x/one.txt") && w.on_main("x/two.txt"));
    assert!(w.sent_back(t3).is_none() && !w.landed(t4));
    assert!(batch_notes(&w).iter().any(|n| {
        n.contains("landed early")
            && n.contains(&format!("#{}", t1.0))
            && n.contains(&format!("#{}", t2.0))
    }));
    std::fs::remove_file(after).unwrap();
    wait_for("the fourth task to land", 180, || w.landed(t4));
    wait_for("the culprit to go back", 60, || w.sent_back(t3).is_some());
    assert!(w.on_main("x/four.txt") && !w.on_main("x/red.integration"));
}

/// A red batch of four held while the red half {three, four} is running, the half {one, two}
/// not yet landed: `act` runs there, then the red half goes on.
fn while_the_red_half_runs(act: impl FnOnce(&W, [TaskId; 4])) -> (W, [TaskId; 4]) {
    let w = world(&full_batch(4), &[]);
    let gate = w.s.root.path().join("gate");
    std::fs::write(&gate, "").unwrap();
    let entered = w.s.root.path().join("gate.entered");
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    let t3 = w.task(
        "three",
        &[
            ("x/red.integration", "boom"),
            ("x/gate.integration", gate.to_str().unwrap()),
        ],
    );
    let t4 = w.task("four", &[("x/four.txt", "4")]);
    let ids = [t1, t2, t3, t4];
    wait_for("the red half to be running", 180, || entered.exists());
    act(&w, ids);
    std::fs::remove_file(&gate).unwrap();
    (w, ids)
}

#[test]
fn a_member_canceled_during_the_search_is_not_landed() {
    let (w, [t1, t2, t3, t4]) = while_the_red_half_runs(|w, [t1, ..]| {
        w.d.emit(EventKind::Canceled {
            task: t1,
            delete_branch: false,
        })
        .unwrap();
    });
    wait_for("the other two innocent tasks to land", 180, || {
        w.landed(t2) && w.landed(t4)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t3).is_some());
    assert!(!w.landed(t1) && !w.on_main("x/one.txt"));
}

#[test]
fn a_half_whose_base_moved_is_verified_again_before_it_lands_early() {
    let (w, [t1, t2, t3, t4]) = while_the_red_half_runs(|w, _| {
        w.s.push_files(&[("moved.txt", "moved\n")], "someone else lands");
    });
    wait_for("all three innocent tasks to land", 180, || {
        w.landed(t1) && w.landed(t2) && w.landed(t4)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t3).is_some());
    assert!(w.on_main("moved.txt") && w.on_main("x/one.txt") && w.on_main("x/two.txt"));
    assert!(!w.on_main("x/red.integration"));
    // The base moved after the red test ran: it runs again on top of it before the half lands.
    assert!(
        batch_notes(&w)
            .iter()
            .any(|n| n.contains("the base moved since its probe")),
        "{:?}",
        batch_notes(&w)
    );
}

#[test]
fn a_red_that_needs_tasks_from_both_halves_lands_the_first_early() {
    let w = world(&full_batch(2), &[]);
    let a = w.task("left", &[("x/joint.a", "1")]);
    let b = w.task("right", &[("x/joint.b", "1")]);
    wait_for("the first to land and the second to go back", 120, || {
        w.landed(a) && w.sent_back(b).is_some()
    });
    assert!(batch_notes(&w).iter().any(|n| n.contains("landed early")));
    assert!(w.on_main("x/joint.a") && !w.on_main("x/joint.b"));
}

#[test]
fn a_joint_red_from_before_an_early_landing_is_blamed_only_if_it_still_shows() {
    // #1396: both halves are red. In the first, `one` passes and lands early; the second half
    // was red together on the old base, which `one` cures. Its two tasks pass alone on the new
    // base, and so does the pair: nobody there is blamed.
    let w = world(&full_batch(4), &[]);
    let t1 = w.task("one", &[("x/cure.txt", "1")]);
    let t2 = w.task("two", &[("x/red.integration", "boom")]);
    let a = w.task("left", &[("x/stale.a", "1")]);
    let b = w.task("right", &[("x/stale.b", "1")]);
    wait_for("the three innocent tasks to land", 180, || {
        w.landed(t1) && w.landed(a) && w.landed(b)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t2).is_some());
    assert!(w.sent_back(a).is_none() && w.sent_back(b).is_none());
    assert!(w.on_main("x/stale.a") && w.on_main("x/stale.b"));
    assert!(!w.on_main("x/red.integration"));
}
