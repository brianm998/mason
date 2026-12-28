// SPDX-License-Identifier: GPL-3.0-or-later

//! #3231: a stacked batch whose task conflicts with the tree of the batch ahead waits for that
//! batch to land (it rebuilds on develop after). That wait is shown as "waiting for the batch
//! ahead", not as a hung merge. Nothing here asserts a duration: each step waits for the state it
//! names, and the clock for the view is a fixed far-future instant.

use crate::support;
use mason_daemon::batch_progress as bp;
use support::lw::*;
use support::*;

const TOML: &str = "window = \"0s\"\nmax_size = 1\nspeculate = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

#[test]
fn a_stacked_batch_whose_task_conflicts_with_the_tree_ahead_shows_waiting_for_the_batch_ahead() {
    let dir = tempfile::tempdir().unwrap().keep();
    let gate = dir.join("gate");
    std::fs::write(&gate, "").unwrap();
    let checks = CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            "[ \"$n\" = integration ] && while [ -f '{}' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\necho \"1..1\"\n",
            gate.display(), owner = std::process::id()
        ),
        1,
    );
    let w = world(TOML, &[("checks.sh", &checks)]);
    let first = w.task("first", &[("x/shared.txt", "one\n")]);
    wait_for("the first batch to run its suite", 90, || {
        w.d.store
            .batches(Some("scratch"), 5)
            .unwrap()
            .iter()
            .any(|b| b.finished_at.is_none() && b.phase == "verifying")
    });
    let second = w.task("second", &[("x/shared.txt", "two\n")]);
    let waiting = |b: u64| {
        w.d.store
            .batch_steps(b)
            .unwrap()
            .iter()
            .any(|s| s.step == "waiting_ahead" && s.left_at.is_none())
    };
    let mut batch = 0;
    wait_for("the second batch to wait for the batch ahead", 90, || {
        let rows = w.d.store.batches(Some("scratch"), 5).unwrap();
        batch = rows
            .iter()
            .find(|b| b.finished_at.is_none() && b.tasks == second.to_string())
            .map_or(0, |b| b.id);
        batch != 0
            && waiting(batch)
            && bp::note_of(batch).is_some_and(|n| {
                n.step == "waiting_ahead" && n.detail.starts_with("waiting for batch #")
            })
    });
    // Its progress line names the batch ahead.
    let note = bp::note_of(batch).expect("landing wrote a note");
    assert_eq!(note.step, "waiting_ahead");
    assert!(
        note.detail.starts_with("waiting for batch #"),
        "{}",
        note.detail
    );
    // Far past any limit, the view has no stuck line for it.
    let world = w.d.world().unwrap();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 3 * 60 * 60_000;
    let line = mason_daemon::views::Ctx::new(&w.d, &world)
        .at(at)
        .landing("")
        .batches
        .into_iter()
        .find(|l| l.id == batch)
        .expect("the batch is on the landing page");
    assert_ne!(line.severity, "stuck", "{line:?}");
    assert!(line.stuck_step.is_empty(), "{line:?}");
    std::fs::remove_file(&gate).unwrap();
    wait_for("both to land", 120, || w.landed(first));
    let _ = second;
}
