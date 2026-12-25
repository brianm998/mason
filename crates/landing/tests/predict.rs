// SPDX-License-Identifier: GPL-3.0-or-later

//! Conflict prediction against real git merges (#2822).

use mason_landing::git;
use mason_landing::predict::{self, Cache, AGAINST_BASE};
use mason_landing::resolve::Resolvers;
use std::path::{Path, PathBuf};

fn sh(cwd: &Path, args: &[&str]) -> String {
    mason_landing::git::quiet_test_repos();
    git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"))
}

fn commit(cwd: &Path, files: &[(&str, &str)]) -> String {
    for (n, b) in files {
        std::fs::write(cwd.join(n), b).unwrap();
    }
    sh(cwd, &["add", "-A"]);
    sh(cwd, &["commit", "-q", "-m", "c"]);
    sh(cwd, &["rev-parse", "HEAD"])
}

const MIG: &str = "const STEPS: &[&str] = &[\n    \"one\",\n];\n";
const LIB: &str = "pub mod a;\npub mod e;\n";
const CODE: &str = "fn f() {\n    1\n}\n";

fn known() -> Resolvers {
    Resolvers {
        migrations: vec!["migrations.rs".into()],
        sorted_lines: vec!["lib.rs".into()],
        append_lines: vec![],
        sorted_rows: vec![],
        token_lines: Vec::new(),
        generated: vec![],
        generated_lists: vec![],
    }
}

struct Fx {
    _d: tempfile::TempDir,
    r: PathBuf,
    base: String,
}

fn fixture() -> Fx {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("r");
    std::fs::create_dir(&r).unwrap();
    sh(&r, &["init", "-q", "-b", "main"]);
    sh(&r, &["config", "user.email", "t@example.com"]);
    sh(&r, &["config", "user.name", "t"]);
    let base = commit(
        &r,
        &[("migrations.rs", MIG), ("lib.rs", LIB), ("code.rs", CODE)],
    );
    Fx { _d: d, r, base }
}

/// A branch off the base with these files, back on `main` afterwards.
fn task(fx: &Fx, name: &str, files: &[(&str, &str)]) -> String {
    sh(&fx.r, &["checkout", "-q", "-b", name, &fx.base]);
    let h = commit(&fx.r, files);
    sh(&fx.r, &["checkout", "-q", "main"]);
    h
}

fn mig(with: &str) -> String {
    format!("const STEPS: &[&str] = &[\n    \"one\",\n    \"{with}\",\n];\n")
}

#[test]
fn two_tasks_editing_the_same_lines_conflict() {
    let fx = fixture();
    let a = task(&fx, "a", &[("code.rs", "fn f() {\n    2\n}\n")]);
    let b = task(&fx, "b", &[("code.rs", "fn f() {\n    3\n}\n")]);
    let got = predict::predict(&fx.r, &a, &b, &known(), &[]).unwrap();
    assert_eq!(got, vec!["code.rs".to_string()]);
}

#[test]
fn two_tasks_appending_to_resolver_files_do_not_conflict() {
    let fx = fixture();
    let a = task(
        &fx,
        "a",
        &[
            ("migrations.rs", &mig("a")),
            ("lib.rs", "pub mod a;\npub mod c;\npub mod e;\n"),
        ],
    );
    let b = task(
        &fx,
        "b",
        &[
            ("migrations.rs", &mig("b")),
            ("lib.rs", "pub mod a;\npub mod d;\npub mod e;\n"),
        ],
    );
    // Git alone sees conflicts; the known resolvers handle them, so none is predicted.
    let raw = predict::trial_merge(&fx.r, &a, &b).unwrap();
    assert!(raw.contains(&"migrations.rs".to_string()), "{raw:?}");
    assert!(predict::predict(&fx.r, &a, &b, &known(), &[])
        .unwrap()
        .is_empty());
}

#[test]
fn a_task_conflicting_with_a_moved_base_is_reported_against_the_base() {
    let fx = fixture();
    let t = task(&fx, "t", &[("code.rs", "fn f() {\n    2\n}\n")]);
    let moved = commit(&fx.r, &[("code.rs", "fn f() {\n    9\n}\n")]);
    // Against the old base it is clean; against the moved tip it conflicts.
    assert!(predict::predict(&fx.r, &t, &fx.base, &known(), &[])
        .unwrap()
        .is_empty());
    let pairs = vec![(t.clone(), AGAINST_BASE.to_string())];
    let got = predict::run_pairs(&fx.r, &moved, &pairs, &known(), &[], 2);
    assert_eq!(
        got,
        vec![(t, AGAINST_BASE.to_string(), vec!["code.rs".to_string()])]
    );
}

#[test]
fn the_cache_is_reused_for_unchanged_heads_and_redone_when_one_moves() {
    let fx = fixture();
    let a = task(&fx, "a", &[("code.rs", "fn f() {\n    2\n}\n")]);
    let b = task(&fx, "b", &[("other.rs", "x\n")]);
    let heads = vec![a.clone(), b.clone()];
    let mut cache = Cache::default();
    let todo = predict::missing(&cache, &heads, &fx.base);
    assert_eq!(todo.len(), 3);
    for (x, y, f) in predict::run_pairs(&fx.r, &fx.base, &todo, &known(), &[], 4) {
        cache.put(&x, &y, &fx.base, f);
    }
    assert!(predict::missing(&cache, &heads, &fx.base).is_empty());
    assert_eq!(cache.get(&b, &a, &fx.base), Some(&vec![]));

    // `b` moves: only the pairs naming its new head are tried.
    sh(&fx.r, &["checkout", "-q", "b"]);
    let b2 = commit(&fx.r, &[("code.rs", "fn f() {\n    3\n}\n")]);
    sh(&fx.r, &["checkout", "-q", "main"]);
    let heads = vec![a.clone(), b2.clone()];
    let todo = predict::missing(&cache, &heads, &fx.base);
    assert_eq!(
        todo,
        vec![
            (a.clone(), b2.clone()),
            (b2.clone(), AGAINST_BASE.to_string())
        ]
    );
    for (x, y, f) in predict::run_pairs(&fx.r, &fx.base, &todo, &known(), &[], 4) {
        cache.put(&x, &y, &fx.base, f);
    }
    assert_eq!(
        cache.get(&a, &b2, &fx.base),
        Some(&vec!["code.rs".to_string()])
    );
}
