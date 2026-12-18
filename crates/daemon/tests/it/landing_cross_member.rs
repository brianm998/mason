// SPDX-License-Identifier: GPL-3.0-or-later

//! #3133: a landing batch reruns only what crosses between its members. Pure: a coverage map, the
//! members' changed files and green test names; nothing is timed.

use mason_daemon::covmap::CoverageMap;
use mason_daemon::cross_member::{trim_pick, Member};
use std::collections::BTreeSet;

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn map() -> CoverageMap {
    let mut m = CoverageMap::new("abc", 1);
    m.insert_test("p/it", "alpha::one", &set(&["src/a.rs::f"]), &set(&[]));
    m.insert_test("p/it", "beta::two", &set(&["src/b.rs::g"]), &set(&[]));
    m.insert_test("p/it", "beta::three", &set(&["src/a.rs::f", "src/b.rs::g"]), &set(&[]));
    m.insert_test("p/it", "gamma::four", &set(&["src/c.rs::h"]), &set(&[]));
    m
}

fn member(files: &[&str], greens: &[&str]) -> Member {
    Member {
        files: set(files),
        greens: set(greens),
        drift: BTreeSet::new(),
    }
}

fn pick() -> Vec<String> {
    vec!["-p p --test it -- alpha:: beta::two gamma::".to_string()]
}

#[test]
fn a_batch_skips_a_members_own_greens_no_other_member_reaches() {
    let cov = map();
    // Member 1 changes a.rs and ran alpha and gamma green; member 2 changes b.rs only.
    let members = [
        member(&["src/a.rs"], &["alpha::one", "gamma::four"]),
        member(&["src/b.rs"], &["beta::two"]),
    ];
    let t = trim_pick(&cov, &members, &pick());
    // alpha:: reaches a.rs only (member 1's own), gamma:: reaches c.rs (nobody's): both ran green
    // for member 1. beta::two reaches b.rs, member 2's own, and ran green for member 2.
    assert_eq!(t.skipped, 3);
    assert!(t.kept.is_empty());
}

#[test]
fn a_batch_reruns_a_members_test_another_member_touches() {
    let cov = map();
    let members = [
        member(&["src/a.rs"], &["alpha::one", "beta::two", "beta::three"]),
        member(&["src/b.rs"], &[]),
    ];
    let t = trim_pick(
        &cov,
        &members,
        &["-p p --test it -- alpha:: beta::two beta::three".to_string()],
    );
    // beta::two and beta::three read b.rs, which member 2 changes: member 1's green does not stand.
    assert_eq!(t.kept, vec!["-p p --test it -- beta::two beta::three".to_string()]);
    assert_eq!(t.skipped, 1);
    // A file the map has never seen, changed by another member, may reach anything.
    let members = [
        member(&["src/a.rs"], &["alpha::one"]),
        member(&["build.rs"], &[]),
    ];
    let t = trim_pick(&cov, &members, &["-p p --test it -- alpha::".to_string()]);
    assert_eq!(t.skipped, 0);
    assert_eq!(t.kept.len(), 1);
    // Drift on the member's own base counts against its green.
    let mut m = member(&["src/a.rs"], &["alpha::one"]);
    m.drift = set(&["src/a.rs"]);
    let t = trim_pick(&cov, &[m], &["-p p --test it -- alpha::".to_string()]);
    assert_eq!(t.skipped, 0);
}
