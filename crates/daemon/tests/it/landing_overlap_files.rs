// SPDX-License-Identifier: GPL-3.0-or-later

//! Landing overlap by files and covered tests, not the shared suite name (#3136).

use mason_landing::plan::{Footprint, COVERED_SUITE};

fn rust(files: &[&str], covered: &[&str]) -> Footprint {
    Footprint::new(files.iter().copied(), [COVERED_SUITE]).with_covered(covered.iter().copied())
}

#[test]
fn two_rust_batches_with_disjoint_files_do_not_overlap() {
    let a = rust(&["crates/core/src/a.rs"], &["core/lib/a_test"]);
    let b = rust(&["crates/store/src/b.rs"], &["store/lib/b_test"]);
    assert!(!a.overlaps(&b));
    assert!(!b.overlaps(&a));
}

#[test]
fn batches_sharing_covered_tests_overlap() {
    let a = rust(&["crates/core/src/a.rs"], &["it/shared", "core/lib/a_test"]);
    let b = rust(&["crates/store/src/b.rs"], &["it/shared"]);
    assert!(a.overlaps(&b));
    // A side the map does not know is assumed to hit the whole suite.
    let c = Footprint::new(["crates/x/src/c.rs"], [COVERED_SUITE]);
    assert!(a.overlaps(&c));
}
