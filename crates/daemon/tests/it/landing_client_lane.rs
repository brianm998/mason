// SPDX-License-Identifier: GPL-3.0-or-later

//! #2736: a client-only task (Swift plus its own new stage and exit files) and a Rust task that
//! wait together land in two batches, one lane each, and the client batch runs no
//! `cargo-workspace`. Real git, real suites, the real coordinator; no timing is asserted.

use crate::support;
use support::lw::*;
use support::wait_for;

const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[impact]
"crates/**" = ["cargo-workspace"]
"scripts/exit/**" = ["cargo-workspace"]
"docs/**" = ["cargo-workspace"]
"clients/swift/**" = ["swift-clients"]

[suite.cargo-workspace]
command = "sh checks.sh cargo-workspace"
parser = "tap"
min_tests = 1
level = "unit"

[suite.swift-clients]
command = "sh checks.sh swift-clients"
parser = "tap"
min_tests = 1
level = "unit"
"#;

#[test]
fn a_swift_only_task_and_a_rust_task_land_in_two_batches() {
    let toml = "mode = \"direct\"\nwindow = \"2s\"\nmax_size = 5\n\
                [[tier]]\nname = \"batch\"\nsuites = [\"cargo-workspace\", \"swift-clients\"]\n";
    let w = world(toml, &[(".mason/mason.toml", DEFINITION)]);
    let swift = w.task(
        "swift",
        &[
            ("clients/swift/App.swift", "// app\n"),
            ("docs/stages/s9001.md", "stage\n"),
            ("scripts/exit/s9001.sh", "true\n"),
        ],
    );
    let rust = w.task("rust", &[("crates/x/src/lib.rs", "// x\n")]);
    wait_for("both to land", 300, || w.landed(swift) && w.landed(rust));
    let rows = w.d.store.batches(Some("scratch"), 10).unwrap();
    let with = |t: mason_core::TaskId| {
        rows.iter()
            .find(|b| b.tasks.split(',').any(|x| x.trim() == t.0.to_string()))
            .unwrap_or_else(|| panic!("no batch holds #{}: {rows:?}", t.0))
    };
    let (bs, br) = (with(swift), with(rust));
    assert_ne!(bs.id, br.id, "one batch each: {rows:?}");
    assert_eq!(bs.tasks.split(',').count(), 1, "{rows:?}");
    assert!(!bs.note.contains("cargo-workspace"), "{}", bs.note);
}
