// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2967 (T5): `windows-check` is landing's alone, and the landing lint tier leaves out
//! what is already proved on its tree. Nothing is timed; runs are recorded through the function
//! the daemon uses for a check's run, and the definition is the real one.

use mason_daemon::suites::{
    lint_credit, record_check_evidence, LINT_SKIP_CLIPPY, LINT_SKIP_CONFORMANCE, LINT_SKIP_FMT,
};
use mason_definition::{parse, Definition};
use mason_store::Store;
use mason_testing::{ParserKind, Suite, When};
use std::path::Path;

fn root(rel: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    std::fs::read_to_string(p).unwrap()
}

fn suite(name: &str, command: &str) -> Suite {
    let mut s = Suite::new(name, command, ParserKind::Regex);
    s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
    s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
    s
}

fn def() -> Definition {
    let mut d = Definition::empty();
    d.testing.suites = vec![
        suite("fmt", "cargo fmt --all -- --check"),
        suite("clippy", "cargo clippy"),
    ];
    d
}

fn record(st: &Store, def: &Definition, name: &str, tree: &str, line: &str, whole: bool) {
    assert!(record_check_evidence(
        st,
        "p",
        def,
        def.testing.suite(name).unwrap(),
        1,
        tree,
        "run-7",
        "github",
        true,
        &format!("test {line} ... ok\n"),
        &[],
        &[],
        whole,
        Path::new("."),
    ));
}

fn names(c: &mason_daemon::suites::LintCredit) -> Vec<&str> {
    c.env.iter().map(|(k, _)| k.as_str()).collect()
}

fn rust() -> Vec<String> {
    vec!["crates/core/src/lib.rs".to_string()]
}

#[test]
fn the_test_step_does_not_run_windows_check() {
    let d = parse(&root(".mason/mason.toml")).unwrap();
    let step = d.step("test").unwrap();
    assert!(!step.suites.iter().any(|s| s == "windows-check"));
    assert!(!d
        .testing
        .bound(When::TestStep)
        .iter()
        .any(|s| s.name == "windows-check"));
    assert!(d.testing.suite("windows-check").is_some());
    // Landing's clients tier still runs it, once per batch.
    let l = root(".mason/landing.toml");
    let clients = l
        .split("[[tier]]")
        .find(|t| t.contains("name   = \"clients\""))
        .unwrap();
    assert!(clients.contains("\"windows-check\""));
    // The lint command honours the skip variables the daemon sets.
    let lint = d.testing.suite("lint").unwrap();
    for v in [LINT_SKIP_FMT, LINT_SKIP_CLIPPY, LINT_SKIP_CONFORMANCE] {
        assert!(lint.command.contains(v), "{v}");
    }
}

#[test]
fn a_lone_landing_on_the_test_step_tree_reruns_no_fmt() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(dir.path().join("mason.db")).unwrap();
    let def = def();
    // The test step's whole fmt run, and a narrowed clippy run (no complete listing).
    record(&st, &def, "fmt", "T", "fmt_clean", true);
    record(&st, &def, "clippy", "T", "clippy_clean", false);
    let c = lint_credit(&st, "p", &def, "T", &rust());
    assert_eq!(names(&c), [LINT_SKIP_FMT]);
    assert!(c.notes[0].contains("run-7"), "{:?}", c.notes);
    // A whole clippy run is credited too.
    record(&st, &def, "clippy", "T", "clippy_clean", true);
    let c = lint_credit(&st, "p", &def, "T", &rust());
    assert_eq!(names(&c), [LINT_SKIP_FMT, LINT_SKIP_CLIPPY]);
    // A tree the test step did not see reruns everything.
    assert!(lint_credit(&st, "p", &def, "U", &rust()).env.is_empty());
}

#[test]
fn a_batch_with_no_rust_runs_no_cargo_lint() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(dir.path().join("mason.db")).unwrap();
    let def = def();
    let docs = vec![
        "docs/stages/s1.md".to_string(),
        "scripts/exit/s1.sh".to_string(),
    ];
    let c = lint_credit(&st, "p", &def, "T", &docs);
    assert_eq!(
        names(&c),
        [LINT_SKIP_FMT, LINT_SKIP_CLIPPY, LINT_SKIP_CONFORMANCE]
    );
    // A client file keeps the conformance run, a manifest keeps all of them.
    let clients = vec!["clients/features.toml".to_string()];
    assert_eq!(
        names(&lint_credit(&st, "p", &def, "T", &clients)),
        [LINT_SKIP_FMT, LINT_SKIP_CLIPPY]
    );
    let manifest = vec!["Cargo.lock".to_string()];
    assert!(lint_credit(&st, "p", &def, "T", &manifest).env.is_empty());
    // No known files: nothing is assumed.
    assert!(lint_credit(&st, "p", &def, "T", &[]).env.is_empty());
}
