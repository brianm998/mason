// SPDX-License-Identifier: GPL-3.0-or-later

//! What a batch member's tested tree and the batch's tree differ in, asked of real cargo
//! workspaces (decision 2965): a plain new module and a version-only `Cargo.lock` leave the old
//! tests out; a new file that reaches old code, and a changed dependency, do not. No other
//! selection passes over anything. No timing is asserted.
//!
//! This is its own target because it sets the coverage map, which a process has one of.

use mason_daemon::covmap::{self, CoverageMap};
use mason_daemon::scope::{narrow_against, Narrow};
use mason_daemon::suites::{narrow_for_split_delta, picked_since, DeltaPick};
use mason_landing::git;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;

const DEF: &str = r#"schema = 1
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

[suite.cargo]
command = "cargo test --workspace"
dev_command = "cargo test {tests_for_change}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
level = "unit"
timeout = "5s"
"#;

/// `old_runs` calls the trait method `hello`, which a new inherent method would shadow.
const OLD: &str = "pub struct Thing;\n\
    pub trait Hello {\n    fn hello(&self) -> u8 {\n        1\n    }\n}\n\
    impl Hello for Thing {}\n\
    pub fn run() -> u8 {\n    Thing.hello()\n}\n\n\
    #[cfg(test)]\nmod tests {\n    #[test]\n    fn old_runs() {\n        assert_eq!(super::run(), 1);\n    }\n}\n";
const LIB: &str = "pub mod old;\n";
const MAIN: &str = "mod one;\nmod reads;\n";
const ONE: &str = "#[test]\nfn one_runs() {\n    a::old::run();\n}\n";
const READS: &str =
    "#[test]\nfn reads_the_tree() {\n    let _ = env!(\"CARGO_MANIFEST_DIR\");\n}\n";

fn lock(version: &str, dep: &str) -> String {
    format!(
        "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"{version}\"\n\
         dependencies = [\n \"dep\",\n]\n\n[[package]]\nname = \"dep\"\nversion = \"{dep}\"\n\
         source = \"registry+https://github.com/rust-lang/crates.io-index\"\n\
         checksum = \"{dep}\"\n"
    )
}

/// Every old test ran `old::run`, so a change to the code it runs picks them all.
fn map() {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut m = CoverageMap::new("abc", 1);
        let run = "a/src/old.rs::run";
        for (bin, name) in [
            ("a/lib", "old::tests::old_runs"),
            ("a/it", "one::one_runs"),
            ("a/it", "reads::reads_the_tree"),
        ] {
            let fns: BTreeSet<String> = [run.to_string()].into_iter().collect();
            m.insert_test(bin, name, &fns, &BTreeSet::new());
            m.bins.insert(bin.into(), String::new());
        }
        for (file, text) in [
            ("a/src/lib.rs", LIB),
            ("a/src/old.rs", OLD),
            ("a/tests/it/main.rs", MAIN),
            ("a/tests/it/one.rs", ONE),
            ("a/tests/it/reads.rs", READS),
        ] {
            for (name, hash) in mason_daemon::covtext::fn_hashes(text) {
                m.fn_hashes.insert(covmap::fn_key(file, &name), hash);
            }
            m.file_hashes
                .insert(file.into(), mason_daemon::covtext::residue_hash(text));
        }
        std::fs::write(covmap::file_in(dir.path()), m.encode()).unwrap();
        covmap::set_dir(dir.path().to_path_buf());
        dir
    });
}

fn write(wt: &Path, path: &str, text: &str) {
    std::fs::create_dir_all(wt.join(path).parent().unwrap()).unwrap();
    std::fs::write(wt.join(path), text).unwrap();
}

fn commit(wt: &Path) -> String {
    let run = |args: &[&str]| git::run(wt, args).unwrap().trim().to_string();
    run(&["add", "-A"]);
    run(&[
        "-c",
        "user.name=T",
        "-c",
        "user.email=t@fixture",
        "commit",
        "-qm",
        "c",
    ]);
    run(&["rev-parse", "HEAD^{tree}"])
}

/// The workspace with `changes` on top of it: its directory and the tree before them.
fn workspace(changes: &[(&str, &str)]) -> (tempfile::TempDir, String) {
    map();
    let dir = tempfile::tempdir().unwrap();
    let wt = dir.path();
    let lock = lock("0.1.0", "1.0.0");
    for (path, text) in [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"a\"]\n",
        ),
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("Cargo.lock", lock.as_str()),
        ("a/src/lib.rs", LIB),
        ("a/src/old.rs", OLD),
        ("a/tests/it/main.rs", MAIN),
        ("a/tests/it/one.rs", ONE),
        ("a/tests/it/reads.rs", READS),
    ] {
        write(wt, path, text);
    }
    git::run(wt, &["init", "-q"]).unwrap();
    let tested = commit(wt);
    for (path, text) in changes {
        write(wt, path, text);
    }
    commit(wt);
    (dir, tested)
}

fn pick(changes: &[(&str, &str)]) -> Result<BTreeSet<String>, String> {
    let (dir, tested) = workspace(changes);
    let wt = dir.path();
    let def = mason_definition::parse(DEF).unwrap();
    let suite = def.testing.suite("cargo").unwrap();
    let pkgs = mason_daemon::group_run::packages_of(wt).unwrap();
    let known = mason_daemon::filtercheck::universe(wt).tests;
    picked_since(&def, suite, wt, &tested, &pkgs, &known)
}

fn since(changes: &[(&str, &str)]) -> BTreeSet<String> {
    pick(changes).unwrap()
}

const OLD_TESTS: [&str; 2] = ["old::tests::old_runs", "one::one_runs"];

fn old_tests_left_out(picked: &BTreeSet<String>) {
    for t in OLD_TESTS {
        assert!(!picked.contains(t), "{t} in {picked:?}");
    }
}

fn old_test_runs(picked: &BTreeSet<String>) {
    assert!(picked.contains("old::tests::old_runs"), "{picked:?}");
}

const WITH_FRESH: (&str, &str) = ("a/src/lib.rs", "pub mod old;\npub mod fresh;\n");
const FRESH: &str = "pub struct New;\nimpl New {\n    pub fn hello(&self) -> u8 {\n        2\n    }\n}\n\n\
    #[cfg(test)]\nmod tests {\n    #[test]\n    fn fresh_runs() {\n        assert_eq!(super::New.hello(), 2);\n    }\n}\n";

#[test]
fn a_plain_new_module_leaves_the_old_tests_out() {
    let picked = since(&[WITH_FRESH, ("a/src/fresh.rs", FRESH)]);
    old_tests_left_out(&picked);
    assert!(picked.contains("fresh::tests::fresh_runs"), "{picked:?}");
    // It may be read by what reads the tree.
    assert!(picked.contains("reads::reads_the_tree"), "{picked:?}");
}

#[test]
fn a_new_module_of_a_test_target_leaves_its_old_tests_out() {
    let picked = since(&[
        ("a/tests/it/main.rs", "mod one;\nmod reads;\nmod two;\n"),
        ("a/tests/it/two.rs", "#[test]\nfn two_runs() {}\n"),
    ]);
    old_tests_left_out(&picked);
    assert!(picked.contains("two::two_runs"), "{picked:?}");
}

#[test]
fn a_new_drop_for_an_old_type_runs_the_old_test() {
    old_test_runs(&since(&[
        WITH_FRESH,
        (
            "a/src/fresh.rs",
            "impl Drop for crate::old::Thing {\n    fn drop(&mut self) {\n        panic!(\"dropped\");\n    }\n}\n",
        ),
    ]));
}

#[test]
fn a_new_inherent_method_that_shadows_a_trait_method_runs_the_old_test() {
    old_test_runs(&since(&[
        WITH_FRESH,
        (
            "a/src/fresh.rs",
            "use crate::old::Thing;\nimpl Thing {\n    pub fn hello(&self) -> u8 {\n        2\n    }\n}\n",
        ),
    ]));
}

/// Only the line that declares the module is passed over, not what else changed beside it.
#[test]
fn another_change_in_the_declaring_file_counts_as_before() {
    old_test_runs(&since(&[
        (
            "a/src/lib.rs",
            "pub mod old;\npub mod fresh;\npub use fresh::New;\n",
        ),
        ("a/src/fresh.rs", FRESH),
    ]));
}

#[test]
fn a_lock_that_only_took_the_new_version_leaves_the_old_tests_out() {
    let picked = since(&[("Cargo.lock", &lock("0.1.1", "1.0.0"))]);
    old_tests_left_out(&picked);
    assert!(picked.contains("reads::reads_the_tree"), "{picked:?}");
}

/// Everything runs, as before, so the member's passes are not used.
#[test]
fn a_lock_with_a_changed_dependency_leaves_nothing_out() {
    let why = pick(&[("Cargo.lock", &lock("0.1.1", "1.0.1"))]).unwrap_err();
    assert!(why.contains("Cargo.lock"), "{why}");
}

/// Landing's selection and the re-check after a split compare the same two trees and pass over
/// nothing: a new module, and a version in the lock, pick what they picked before.
#[test]
fn no_other_selection_passes_over_anything() {
    let changes: [&[(&str, &str)]; 2] = [
        &[WITH_FRESH, ("a/src/fresh.rs", FRESH)],
        &[("Cargo.lock", &lock("0.1.1", "1.0.0"))],
    ];
    let def = mason_definition::parse(DEF).unwrap();
    let suite = def.testing.suite("cargo").unwrap();
    for change in changes {
        let (dir, tested) = workspace(change);
        let wt = dir.path();
        let paths: Vec<String> = change.iter().map(|(p, _)| p.to_string()).collect();
        let landing = narrow_against(wt, &paths, true, false, &suite.command, &tested);
        match landing {
            Ok((Narrow::Packages(lines) | Narrow::Targets(lines), _)) => {
                assert!(lines.iter().any(|l| l.trim() == "-p a"), "{lines:?}");
            }
            Err(why) => assert!(why.contains("Cargo.lock"), "{why}"),
        }
        let pick = narrow_for_split_delta(&def, suite, wt, &tested, None);
        match pick {
            Ok(DeltaPick::Run(run, ..)) => {
                assert!(run.command.contains("-p a"), "{}", run.command)
            }
            Ok(_) => panic!("the re-check picked nothing"),
            Err(why) => assert!(why.contains("Cargo.lock"), "{why}"),
        }
    }
}
