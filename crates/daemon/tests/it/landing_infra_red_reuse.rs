// SPDX-License-Identifier: GPL-3.0-or-later

//! A CI red whose every failed job is infrastructure is not kept for reuse (decision 2595).
//! Nothing here asserts a duration.

use crate::support;
use support::lw::*;
use support::*;

fn notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

/// The test queues one task, so a batch of one is full and forms at once.
fn infra_world() -> W {
    let toml = "mode = \"direct-ci\"\nwindow = \"60s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
    world_with(
        toml,
        &|s| {
            let (trigger, _status, _l) = ci_scripts(s.root.path(), &s.origin);
            let status = "echo red; echo integration; echo 'infra: integration'".to_string();
            format!(
                "[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\npoll_s = 1\ntimeout_s = 120\n",
                q(&trigger),
                q(&status)
            )
        },
        &[],
    )
}

#[test]
fn an_infra_only_red_is_not_kept_and_the_task_is_not_failed() {
    let w = infra_world();
    let a = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the batch to be held", 120, || {
        notes(&w)
            .iter()
            .any(|n| n.contains("CI could not verify it"))
    });
    assert!(
        notes(&w).iter().all(|n| !n.contains("reused")),
        "{:?}",
        notes(&w)
    );
    assert!(!w.landed(a));
    assert!(w.sent_back(a).is_none());
}
