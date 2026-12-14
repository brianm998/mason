// SPDX-License-Identifier: GPL-3.0-or-later

//! A split batch runs its forced `whole_every` whole run once: the first run of the batch that
//! reaches a verdict is whole, and the finish runs of the sub-batches that follow, over the same
//! base, take the normal pick and say so in the batch note. Nothing here asserts a duration.

use crate::support;
use support::lw::*;
use support::*;

/// Four tasks make a batch; `whole_every` is due at once (one landing); lint comes first.
const TIERS: &str = "window = \"60s\"\nmax_size = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\nwhole_every = { landings = 1, max_age = \"24h\" }\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

fn script(log: &std::path::Path) -> String {
    format!(
        "#!/bin/sh\nn=\"$1\"\necho \"$n\" >> {}\necho \"1..1\"\nif [ -f \"x/red.$n\" ]; then\n  echo \"not ok 1 - $n\"; exit 1\nfi\necho \"ok 1 - $n\"\n",
        log.display()
    )
}

#[test]
fn the_forced_whole_run_is_paid_once_by_a_split_batch_not_once_per_sub_batch() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let checks = script(&log);
    let w = world(TIERS, &[("checks.sh", &checks)]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("bad", &[("x/red.lint", "boom")]);
    let t3 = w.task("three", &[("x/three.txt", "3")]);
    let t4 = w.task("four", &[("x/four.txt", "4")]);
    wait_for("the innocent tasks to land", 240, || {
        w.landed(t1) && w.landed(t3) && w.landed(t4)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t2).is_some());
    // Every note of the batch: its own and each sub-batch's.
    let notes =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .map(|b| b.note.clone())
            .collect::<Vec<_>>()
            .join("\n");
    // Two sub-batches finish with the suite; one of them ran it whole, the other did not.
    assert_eq!(notes.matches("forced whole run: ").count(), 1, "{notes}");
    assert_eq!(
        notes
            .matches("covers the forced whole_every run for this batch")
            .count(),
        1,
        "{notes}"
    );
}
