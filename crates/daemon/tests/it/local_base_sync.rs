// SPDX-License-Identifier: GPL-3.0-or-later

//! #2587: landing in a project with a remote keeps the registered checkout's base branch at the
//! landed commit, by fast-forward only, so the release gate's base-equality check holds without
//! anyone syncing by hand. A local commit in the checkout is never moved or dropped.

use crate::support;
use support::lw::*;
use support::*;

const LANDING: &str = "mode = \"direct\"\nwindow = \"0s\"\n";

fn local_base(w: &W) -> String {
    sh(&w.s.repo, &["rev-parse", "refs/heads/main"])
}

fn remote_base(w: &W) -> String {
    sh(&w.s.origin, &["rev-parse", "main"])
}

#[test]
fn two_landings_leave_the_registered_checkout_at_the_remote_tip() {
    let w = world(LANDING, &[("a.txt", "a\n")]);
    let t1 = w.task("first", &[("b.txt", "b\n")]);
    wait_for("the first landing", 120, || w.landed(t1));
    assert_eq!(local_base(&w), remote_base(&w));
    let t2 = w.task("second", &[("c.txt", "c\n")]);
    wait_for("the second landing", 120, || w.landed(t2));
    assert_eq!(local_base(&w), remote_base(&w));
}

#[test]
fn a_local_commit_in_the_checkout_is_kept() {
    let w = world(LANDING, &[("a.txt", "a\n")]);
    // The scratch checkout sits on another branch; put it on the base for this one.
    sh(&w.s.repo, &["checkout", "-q", "main"]);
    std::fs::write(w.s.repo.join("mine.txt"), "m\n").unwrap();
    sh(&w.s.repo, &["add", "-A"]);
    sh(&w.s.repo, &["commit", "-q", "-m", "mine"]);
    let mine = local_base(&w);
    let t = w.task("lands", &[("b.txt", "b\n")]);
    wait_for("the landing", 120, || w.landed(t));
    assert_eq!(local_base(&w), mine);
    assert_ne!(remote_base(&w), mine);
}

#[test]
fn a_checked_out_clean_base_is_fast_forwarded_with_its_files() {
    let w = world(LANDING, &[("a.txt", "a\n")]);
    sh(&w.s.repo, &["checkout", "-q", "main"]);
    let t = w.task("lands", &[("b.txt", "b\n")]);
    wait_for("the landing", 120, || w.landed(t));
    assert_eq!(local_base(&w), remote_base(&w));
    assert!(w.s.repo.join("b.txt").exists());
}
