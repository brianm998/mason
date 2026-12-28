// SPDX-License-Identifier: GPL-3.0-or-later

//! #3147: a test green on one tree counts as green on the tree after a base fold when nothing
//! between them reaches the suite by the impact map. A real git repository holds the trees; the
//! greens are recorded through the function the daemon uses for a check's run. Nothing is timed.

use mason_daemon::suites::{folded_credit, record_check_evidence};
use mason_definition::Definition;
use mason_store::Store;
use mason_testing::{ImpactMap, ParserKind, Suite};
use std::path::Path;

fn suite() -> Suite {
    let mut s = Suite::new("cargo", "cargo test", ParserKind::Regex);
    s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
    s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
    s
}

fn def() -> Definition {
    let mut d = Definition::empty();
    d.testing.suites = vec![suite()];
    d.testing.impact = ImpactMap {
        entries: vec![
            ("crates/**".into(), vec!["cargo".into()]),
            ("clients/**".into(), vec!["swift".into()]),
        ],
        overrides: vec![],
    };
    d
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = mason_landing::git::command()
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// Commit `file` and return the tree of the new head.
fn commit(dir: &Path, file: &str) -> String {
    let p = dir.join(file);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, file).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", file]);
    git(dir, &["rev-parse", "HEAD^{tree}"])
}

fn record(st: &Store, def: &Definition, tree: &str, names: &[&str]) {
    let log: String = names.iter().map(|n| format!("test {n} ... ok\n")).collect();
    assert!(record_check_evidence(
        st,
        "p",
        def,
        def.testing.suite("cargo").unwrap(),
        1,
        tree,
        "run-1",
        "github",
        true,
        &log,
        &[],
        &[],
        false,
        Path::new("."),
    ));
}

fn world() -> (tempfile::TempDir, Store, Definition, String) {
    // The store lives outside the repository, so its files are in no tree.
    let db = Box::leak(Box::new(tempfile::tempdir().unwrap()));
    let st = Store::open(db.path().join("mason.db")).unwrap();
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q"]);
    let t0 = commit(d.path(), "crates/a/lib.rs");
    let def = def();
    record(&st, &def, &t0, &["a::one", "a::two"]);
    (d, st, def, t0)
}

#[test]
fn a_green_survives_a_base_fold_that_does_not_reach_it() {
    let (d, st, def, t0) = world();
    // The fold brings in a file the impact map sends to another suite.
    let t1 = commit(d.path(), "clients/app.swift");
    let (from, names, _) = folded_credit(
        &st,
        d.path(),
        "p",
        &def,
        def.testing.suite("cargo").unwrap(),
        &t1,
    )
    .expect("the green stands across the fold");
    assert_eq!(from, t0);
    assert_eq!(
        names.into_iter().collect::<Vec<_>>(),
        vec!["a::one", "a::two"]
    );
}

#[test]
fn a_green_is_dropped_when_the_fold_reaches_it() {
    let (d, st, def, _t0) = world();
    let t1 = commit(d.path(), "crates/b/lib.rs");
    assert!(folded_credit(
        &st,
        d.path(),
        "p",
        &def,
        def.testing.suite("cargo").unwrap(),
        &t1
    )
    .is_none());
    // A fold that does not reach it still loses a name seen red on the new tree.
    let (d, st, def, _) = world();
    let t1 = commit(d.path(), "clients/app.swift");
    let h = mason_daemon::suites::family_hash(&def, def.testing.suite("cargo").unwrap());
    st.put_test_reds("p", &h, &t1, &["a::two".to_string()], 2)
        .unwrap();
    let (_, names, _) = folded_credit(
        &st,
        d.path(),
        "p",
        &def,
        def.testing.suite("cargo").unwrap(),
        &t1,
    )
    .unwrap();
    assert_eq!(names.into_iter().collect::<Vec<_>>(), vec!["a::one"]);
}
