// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! s2404, decision 2179: landing promotes the commit it verified, from a clean worktree, and a
//! pull request merges by SHA. A suite that commits or edits a tracked file in the integration
//! worktree stops the batch; a base that moves under a green PR is folded in and tested first.
//! No timing assertions.

use crate::support;
use mason_landing::git;
use support::lw::*;
use support::*;

/// A `checks.sh` that, for the suite `alpha`, runs `$TAMPER` in the working directory once the
/// tree holds a file named `a/tamper`.
fn checks(tamper: &str) -> String {
    format!(
        "#!/bin/sh\nn=\"$1\"\necho 1..1\n\
         if [ \"$n\" = alpha ] && [ -f a/tamper ]; then {tamper}; fi\n\
         echo \"ok 1 - $n\"\n"
    )
}

const TIER: &str =
    "window = \"1s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

fn first_note(w: &W) -> String {
    let find = || {
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .into_iter()
            .find(|b| b.finished_at.is_some() && b.note.contains("nothing landed"))
    };
    wait_for("the batch to stop", 120, || find().is_some());
    find().unwrap().note
}

#[test]
fn a_suite_that_commits_in_the_worktree_does_not_land() {
    let script = checks("git -c user.name=t -c user.email=t@t commit -q --allow-empty -m x");
    let w = world(TIER, &[("checks.sh", &script)]);
    let before = sh(&w.s.origin, &["rev-parse", "main"]);
    let t = w.task("commits", &[("a/tamper", "1")]);
    let note = first_note(&w);
    assert!(note.contains("extra commit"), "{note}");
    assert_eq!(sh(&w.s.origin, &["rev-parse", "main"]), before);
    assert!(!w.landed(t));
    assert!(!w.on_main("a/tamper"));
}

#[test]
fn a_suite_that_writes_a_tracked_file_does_not_land() {
    let script = checks("echo changed >> shared.txt");
    let w = world(TIER, &[("checks.sh", &script)]);
    let before = sh(&w.s.origin, &["rev-parse", "main"]);
    let t = w.task("writes", &[("a/tamper", "1")]);
    let note = first_note(&w);
    assert!(note.contains("shared.txt"), "{note}");
    assert_eq!(sh(&w.s.origin, &["rev-parse", "main"]), before);
    assert!(!w.landed(t));
}

#[test]
fn a_base_that_moves_under_a_green_pull_request_is_folded_in_before_the_merge() {
    let marker = tempfile::tempdir().unwrap();
    let started = marker.path().join("started");
    let hook = format!("touch {}; sleep 2", started.display());
    let w = world_assembled_in(
        "window = \"1s\"\nmode = \"pr-batch\"\nmax_size = 2\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n",
        &|s| {
            format!("{}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"echo green\"\npoll_s = 1\ntimeout_s = 120\n", host_section(s, false, false))
        },
        &hook,
        "true",
    );
    let t = w.task("moves", &[("x/m.txt", "1")]);
    wait_for("the batch to be assembled", 90, || started.exists());
    w.s.push_files(&[("other.txt", "o")], "the base moves");
    wait_for("the batch to land", 120, || w.landed(t));
    assert!(w.on_main("x/m.txt") && w.on_main("other.txt"));
    // The merge commit's second parent is what was tested: it already holds the moved base, and
    // the merge adds nothing to it.
    let line = sh(&w.s.origin, &["rev-list", "--parents", "-n", "1", "main"]);
    let ids: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(ids.len(), 3, "a merge commit: {line}");
    assert!(git::is_ancestor(&w.s.origin, ids[1], ids[2]), "{line}");
    assert_eq!(
        sh(&w.s.origin, &["rev-parse", &format!("{}^{{tree}}", ids[2])]),
        sh(&w.s.origin, &["rev-parse", "main^{tree}"]),
    );
}
