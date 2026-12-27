// SPDX-License-Identifier: GPL-3.0-or-later

//! #3133: a landing batch reruns only what another change could have touched. Pure: a coverage
//! map, the changed files and the members' passed test names; nothing is timed.

use mason_daemon::covmap::CoverageMap;
use mason_daemon::cross_member::{droppable, Member};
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
    // The same name in two binaries.
    m.insert_test("p/it", "twin", &set(&["src/c.rs::h"]), &set(&[]));
    m.insert_test("p/lib", "twin", &set(&["src/c.rs::h"]), &set(&[]));
    m
}

fn member(files: &[&str], greens: &[&str]) -> Member {
    Member {
        files: set(files),
        greens: set(greens),
        drift: BTreeSet::new(),
    }
}

fn names(members: &[Member], extra: &[&str]) -> BTreeSet<String> {
    droppable(&map(), members, &set(extra)).names
}

#[test]
fn a_batch_skips_a_members_own_greens_no_other_member_reaches() {
    // Member 1 changes a.rs and ran alpha and gamma green; member 2 changes b.rs only.
    let members = [
        member(&["src/a.rs"], &["alpha::one", "gamma::four", "new::test", "twin"]),
        member(&["src/b.rs"], &["beta::two"]),
    ];
    // A test the map does not know and a name it holds twice stay in.
    assert_eq!(names(&members, &[]), set(&["alpha::one", "beta::two", "gamma::four"]));
}

#[test]
fn a_batch_reruns_a_members_test_another_member_touches() {
    let members = [
        member(&["src/a.rs"], &["alpha::one", "beta::two", "beta::three"]),
        member(&["src/b.rs"], &[]),
    ];
    // beta::two and beta::three read b.rs, which member 2 changes: member 1's pass is not enough.
    assert_eq!(names(&members, &[]), set(&["alpha::one"]));
    // A file the map has never seen, changed by another member, may reach anything.
    let members = [
        member(&["src/a.rs"], &["alpha::one"]),
        member(&["build.rs"], &[]),
    ];
    let t = droppable(&map(), &members, &set(&[]));
    assert!(t.names.is_empty());
    assert_eq!(t.unknown, set(&["build.rs"]));
    // A doc it has never seen does not.
    let members = [
        member(&["src/a.rs"], &["alpha::one"]),
        member(&["docs/x.md"], &[]),
    ];
    assert_eq!(names(&members, &[]), set(&["alpha::one"]));
    // Drift on the member's own base counts against its pass.
    let mut m = member(&["src/a.rs"], &["alpha::one"]);
    m.drift = set(&["src/a.rs"]);
    assert!(names(&[m], &[]).is_empty());
}

#[test]
fn what_no_member_passed_its_tests_with_counts_against_every_member() {
    let members = [member(&["src/a.rs"], &["alpha::one", "gamma::four"])];
    assert_eq!(names(&members, &[]), set(&["alpha::one", "gamma::four"]));
    // A fix in c.rs reaches gamma only.
    assert_eq!(names(&members, &["src/c.rs"]), set(&["alpha::one"]));
    // A fix in a file the map has never seen reaches everything.
    assert!(names(&members, &["gen.rs"]).is_empty());
}
