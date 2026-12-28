// SPDX-License-Identifier: GPL-3.0-or-later

//! The one green store every test runner reads (#3124, decision 2920).
//!
//! A test that passed on a tree is recorded once, whichever host ran it (GitHub, a node, this
//! Mac) and whichever suite of a family ran it (`cargo-unit` and `cargo-workspace` run the same
//! tests): the key is the project, the family's definition hash and the tree. The complete
//! listing of a whole run stays under the suite's own hash, because a `cargo-unit` build holds
//! no integration target and so proves nothing of a workspace build.

use super::*;

/// The host kind of the rows a local `run_check` leaves: its passes, read only by the testing
/// step of a project with test groups, for the tests of a `develop` group.
pub const DEVELOP_KIND: &str = "develop";

/// The host kind of the rows a testing step's own run on this Mac leaves: its passes, on a
/// worktree that held exactly the committed tree, read only by landing for what a batch member
/// already passed. The store's readers of green rows leave it out, as they do [`DEVELOP_KIND`].
pub const LOCAL_STEP_KIND: &str = "local-step";

/// The host kind of every row of `test_greens` and `test_green_runs` the daemon writes.
pub const GREEN_KIND: &str = "tree";

/// Suites that run the same tests under different commands, and share their per-test rows.
const CARGO_FAMILY: &[&str] = &["cargo-workspace", "cargo-unit"];

/// The hash that keys the per-test greens and reds of `suite`: that of the family's lead suite
/// (`cargo-workspace`) when `suite` is a member and the definition has the lead, else the
/// suite's own [`evidence_hash_of`].
pub fn family_hash(def: &Definition, suite: &Suite) -> String {
    if CARGO_FAMILY.contains(&suite.name.as_str()) {
        if let Some(lead) = def.testing.suite(CARGO_FAMILY[0]) {
            return suite_def_hash(def, lead);
        }
    }
    evidence_hash_of(def, suite)
}

/// Whether a whole run of `suite` on `tree` has finished green, so the tree was built whole and
/// every test of the suite ran: the run that proved it. The build floor skips building a tree
/// the test step already built (#3124).
pub fn built_on_tree(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    suite: &Suite,
    tree: &str,
) -> Option<String> {
    if tree.is_empty() {
        return None;
    }
    store
        .test_green_run(project, &evidence_hash_of(def, suite), tree, GREEN_KIND)
        .ok()
        .flatten()
        .map(|(_, run)| run)
}

/// The run that proved every one of `suites` whole on `tree`, as the post-land whole test does
/// (the first run named), or `None` when one suite has no complete listing there. The nightly
/// skips a tip this proves (#3124).
pub fn proved_whole(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    suites: &[String],
    tree: &str,
) -> Option<String> {
    let mut first = None;
    for n in suites {
        let s = def.testing.suite(n)?;
        let run = built_on_tree(store, project, def, s, tree)?;
        first.get_or_insert(run);
    }
    first
}

/// Environment names the `lint` suite's command reads (decision 2967): a non-empty value leaves
/// that check out of the run.
pub const LINT_SKIP_FMT: &str = "MASON_LINT_SKIP_FMT";
pub const LINT_SKIP_CLIPPY: &str = "MASON_LINT_SKIP_CLIPPY";
pub const LINT_SKIP_CONFORMANCE: &str = "MASON_LINT_SKIP_CONFORMANCE";

/// What the landing lint tier leaves out of its run, and why.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LintCredit {
    /// The `LINT_SKIP_*` variables to set.
    pub env: Vec<(String, String)>,
    /// One note per check left out.
    pub notes: Vec<String>,
}

/// Whether a changed path can change what cargo's fmt or clippy sees: Rust sources, anything under
/// `crates/`, a manifest, lockfile, toolchain or tool config, `build.rs`, or the definition (which
/// holds the lint command itself).
pub fn touches_rust(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.ends_with(".rs")
        || path.starts_with("crates/")
        || path.starts_with(".cargo/")
        || path.starts_with(".mason/")
        || matches!(
            name,
            "Cargo.toml"
                | "Cargo.lock"
                | "rust-toolchain"
                | "rust-toolchain.toml"
                | "clippy.toml"
                | ".clippy.toml"
                | "rustfmt.toml"
                | ".rustfmt.toml"
        )
}

/// The lint tier's plan for a batch whose tree is `tree` and whose changed files are `files`:
/// a batch with no Rust runs no cargo check (fmt, clippy; the conformance run too unless a
/// `clients/` file changed), and fmt or clippy whose whole run the test step (or any runner)
/// already proved green on this exact tree is not run again (decision 2967, item T3). No files
/// known means nothing is assumed about Rust. The shell guards always run.
pub fn lint_credit(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    tree: &str,
    files: &[String],
) -> LintCredit {
    let mut out = LintCredit::default();
    let mut skip = |var: &str, note: String| {
        out.env.push((var.to_string(), "1".to_string()));
        out.notes.push(note);
    };
    if !files.is_empty() && !files.iter().any(|f| touches_rust(f)) {
        let why = "no Rust in this batch, no cargo lint run";
        skip(LINT_SKIP_FMT, format!("fmt: {why}"));
        skip(LINT_SKIP_CLIPPY, format!("clippy: {why}"));
        if !files.iter().any(|f| f.starts_with("clients/")) {
            skip(LINT_SKIP_CONFORMANCE, format!("conformance: {why}"));
        }
        return out;
    }
    for (name, var) in [("fmt", LINT_SKIP_FMT), ("clippy", LINT_SKIP_CLIPPY)] {
        let Some(suite) = def.testing.suite(name) else {
            continue;
        };
        if let Some(run) = built_on_tree(store, project, def, suite, tree) {
            skip(
                var,
                format!("{name}: already green on this tree by a whole run ({run}), not run again"),
            );
        }
    }
    out
}
