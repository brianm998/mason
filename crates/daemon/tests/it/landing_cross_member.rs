// SPDX-License-Identifier: GPL-3.0-or-later

//! #3133: a landing batch reruns only what another change could have touched. Pure: the members'
//! passed test names and what the selection picks for each; nothing is timed.

use mason_daemon::cross_member::{droppable, Member};
use std::collections::BTreeSet;

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn member(passed: &[&str], picked: &[&str]) -> Member {
    Member {
        passed: set(passed),
        picked: Some(set(picked)),
    }
}

/// `twin` is held twice, `gone` not at all.
fn names(members: &[Member]) -> BTreeSet<String> {
    droppable(members, &|n| match n {
        "twin" => 2,
        "gone" => 0,
        _ => 1,
    })
}

#[test]
fn a_batch_skips_a_members_own_greens_no_other_member_reaches() {
    let members = [
        member(&["alpha", "gamma", "gone", "twin"], &["beta"]),
        member(&["beta"], &["alpha"]),
    ];
    // A test the selection cannot place and a name held twice stay in.
    assert_eq!(names(&members), set(&["alpha", "beta", "gamma"]));
}

#[test]
fn a_batch_reruns_a_members_test_another_member_touches() {
    // What differs since the member's tree picks two and three.
    let members = [member(&["one", "two", "three"], &["two", "three"])];
    assert_eq!(names(&members), set(&["one"]));
    // One member's word is enough: another passed `two` on a tree nothing since reaches it.
    let members = [
        member(&["two"], &["two"]),
        member(&["two"], &["something"]),
    ];
    assert_eq!(names(&members), set(&["two"]));
}

#[test]
fn nothing_is_skipped_for_a_member_the_selection_runs_whole() {
    let members = [Member {
        passed: set(&["one"]),
        picked: None,
    }];
    assert!(names(&members).is_empty());
}
