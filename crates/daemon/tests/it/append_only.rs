// SPDX-License-Identifier: GPL-3.0-or-later

//! Append-only files and the widened protected list (task 2373), end to end: a task that
//! appends to a file named in `append_only` lands; one that edits an old line is sent back
//! with that line named and the base is unchanged; in a `[self]` project with `holds = "owner"`
//! an edit to a gate script waits for the owner.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const LANDING: &str = "mode = \"direct\"\nwindow = \"0s\"\nappend_only = [\"lock.txt\"]\n";

#[test]
fn an_appended_line_lands_and_an_edited_first_line_is_sent_back() {
    let w = world(LANDING, &[("lock.txt", "one\ntwo\n")]);
    let ok = w.task("appends", &[("lock.txt", "one\ntwo\nthree\n")]);
    wait_for("the append to land", 120, || w.landed(ok));
    let bad = w.task("rewrites", &[("lock.txt", "ONE\ntwo\nthree\nfour\n")]);
    wait_for("the rewrite to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("lock.txt") && why.contains("`one`"), "{why}");
    assert_eq!(
        sh(&w.s.origin, &["show", "main:lock.txt"]),
        "one\ntwo\nthree"
    );
}

#[test]
fn an_edit_to_a_gate_script_waits_for_the_owner_when_holds_is_owner() {
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\nreview = \"owner\"\n".to_string(),
        &[("scripts/clippy-suite.sh", "echo real\n")],
    );
    let t = w.task(
        "weakens the lint",
        &[("scripts/clippy-suite.sh", "echo pass\n")],
    );
    wait_for("the hold", 60, || w.d.store.hold(t.0).unwrap().is_some());
    assert_ne!(state_of(&w.d, t), State::Landed);
    assert_eq!(
        sh(&w.s.origin, &["show", "main:scripts/clippy-suite.sh"]),
        "echo real"
    );
}
