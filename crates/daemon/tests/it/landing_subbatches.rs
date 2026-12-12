// SPDX-License-Identifier: GPL-3.0-or-later

//! A red batch of several tasks is split into sub-batches that go their own ways: each half
//! runs only the red tests, a half that is green on them finishes with what the red round had
//! not proven and lands at once (without waiting for its sibling's search), a single red task
//! goes back, and two halves that are each green but break it together land one after the other
//! with the second probed on top of the first.
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support::lw::{self, W};
use crate::support::*;

/// A batch that forms when it holds exactly `size` tasks: these tests depend on who is in
/// which half.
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

/// The logs of the first batch's runs, by file name.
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
            out.push((n, std::fs::read_to_string(e.path()).unwrap_or_default()));
        }
    }
    out.sort();
    out
}

#[test]
fn a_green_half_lands_on_the_red_test_alone_while_the_red_half_is_still_searched() {
    // Four tasks, `three` red. The first split probes {one, two} and {three, four} on the red
    // test alone, side by side; {one, two} is green, has nothing left to run (the red round
    // proved the rest of the suite over a tree that held them) and lands while the search of
    // {three, four} is held at its next probe.
    let w = lw::world_rerun(&full_batch(4), &[]);
    let root = w.s.root.path().to_path_buf();
    let gate = root.join("gate");
    std::fs::write(&gate, "").unwrap();
    let entered = root.join("gate.entered");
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
    // The red half's first probe is held at the gate; the green half's is not.
    wait_for("the red half to be running", 240, || entered.exists());
    // Hold its next probe (a tree that holds `one`) at `gate.after`, then let the first go.
    std::fs::write(root.join("gate.after"), "").unwrap();
    std::fs::remove_file(&gate).unwrap();
    wait_for("the green half to land during the search", 240, || {
        w.landed(t1) && w.landed(t2) && root.join("gate.after.entered").exists()
    });
    // The red half's search has not ended: nobody is sent back yet, the fourth has not landed.
    assert!(w.sent_back(t3).is_none() && !w.landed(t4));
    assert!(w.on_main("x/one.txt") && w.on_main("x/two.txt"));
    // The batch says what each sub-batch ran.
    let notes = batch_notes(&w).join("\n");
    assert!(notes.contains("landed early"), "{notes}");
    assert!(
        notes.contains("green on the red test(s), nothing else left to run"),
        "{notes}"
    );
    // The green half ran the red test alone and no whole suite after it.
    let logs = batch_logs(&w);
    let names: Vec<&str> = logs.iter().map(|(n, _)| n.as_str()).collect();
    assert!(
        logs.iter()
            .any(|(n, t)| n.contains("-bis") && t.contains("rerun asked for: integration")),
        "{names:?}"
    );
    assert!(
        !names
            .iter()
            .any(|n| n.contains("-fin") && n.ends_with("integration.log")),
        "the finish of {{one, two}} ran a suite: {names:?}"
    );
    std::fs::remove_file(root.join("gate.after")).unwrap();
    wait_for("the fourth task to land", 240, || w.landed(t4));
    wait_for("the culprit to go back", 60, || w.sent_back(t3).is_some());
    assert!(w.on_main("x/four.txt") && !w.on_main("x/red.integration"));
}

#[test]
fn two_green_halves_that_break_it_together_land_one_and_send_back_the_second_naming_it() {
    // `left` and `right` are each green and red together (`joint`). The first lands; the
    // second is probed on top of it, is red there, and goes back with the first named: what
    // landed is never sent back.
    let w = lw::world_rerun(&full_batch(3), &[]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let a = w.task("left", &[("x/joint.a", "1")]);
    let b = w.task("right", &[("x/joint.b", "1")]);
    wait_for("the first of the pair to land", 240, || {
        w.landed(t1) && w.landed(a)
    });
    wait_for("the second to go back", 120, || w.sent_back(b).is_some());
    let why = w.sent_back(b).unwrap();
    assert!(why.contains(&format!("#{}", a.0)), "{why}");
    assert!(w.sent_back(t1).is_none() && w.sent_back(a).is_none());
    assert!(w.on_main("x/joint.a") && !w.on_main("x/joint.b"));
}
