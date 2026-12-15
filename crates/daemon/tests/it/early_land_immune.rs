// SPDX-License-Identifier: GPL-3.0-or-later

//! A green half of a red batch lands early (#1396) when every task of the batch is immune to
//! testing (the owner's fast track): lint and the build floor are all such a batch is verified
//! by, so the half loses nothing by landing ahead. A batch where only some tasks are immune
//! still lands its halves only at the ordinary landing.

use crate::support;
use mason_core::TaskId;
use support::lw::*;
use support::*;

fn tiers() -> String {
    "window = \"60s\"\nmax_size = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

/// Appends each suite's name to `log`; `lint` is red while `x/red.lint` is in the tree.
fn script(log: &std::path::Path) -> String {
    format!(
        "#!/bin/sh\nn=\"$1\"\necho \"$n\" >> {}\necho \"1..1\"\nif [ -f \"x/red.$n\" ]; then\n  echo \"not ok 1 - $n\"; exit 1\nfi\necho \"ok 1 - $n\"\n",
        log.display()
    )
}

fn notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

fn fast_track(w: &W, t: TaskId) {
    w.d.store
        .add_debt(
            t.0,
            "scratch",
            mason_daemon::suites::ALL_TESTS,
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
}

fn four(w: &W, immune: [bool; 4]) -> [TaskId; 4] {
    let mk = |i: usize, title: &str, files: &[(&str, &str)]| {
        w.task_with(title, files, |w, t| {
            if immune[i] {
                fast_track(w, t)
            }
        })
    };
    [
        mk(0, "one", &[("x/one.txt", "1")]),
        mk(1, "bad", &[("x/red.lint", "boom")]),
        mk(2, "three", &[("x/three.txt", "3")]),
        mk(3, "four", &[("x/four.txt", "4")]),
    ]
}

#[test]
fn an_all_immune_batch_red_in_lint_lands_its_green_half_early() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let checks = script(&log);
    let w = world(&tiers(), &[("checks.sh", &checks)]);
    let t = four(&w, [true; 4]);
    wait_for("the innocent tasks to land", 240, || {
        w.landed(t[0]) && w.landed(t[2]) && w.landed(t[3])
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t[1]).is_some());
    assert!(!w.on_main("x/red.lint"));
    assert!(
        notes(&w).iter().any(|n| n.contains("landed early")),
        "{:?}",
        notes(&w)
    );
}

#[test]
fn a_batch_with_only_some_tasks_immune_does_not_land_early() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let checks = script(&log);
    let w = world(&tiers(), &[("checks.sh", &checks)]);
    // Every half of the split holds an immune task, and the culprit is not immune.
    let t = four(&w, [true, false, true, false]);
    wait_for("the innocent tasks to land", 240, || {
        w.landed(t[0]) && w.landed(t[2]) && w.landed(t[3])
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t[1]).is_some());
    assert!(
        !notes(&w).iter().any(|n| n.contains("landed early")),
        "{:?}",
        notes(&w)
    );
}
