// SPDX-License-Identifier: GPL-3.0-or-later

//! Known resolvers against real git merges (task 1674).

use mason_landing::git::{self, CatchUp};
use mason_landing::resolve::{BaseSide, Resolvers};
use std::path::Path;

fn sh(cwd: &Path, args: &[&str]) -> String {
    mason_landing::git::quiet_test_repos();
    git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"))
}

fn write_commit(cwd: &Path, files: &[(&str, &str)], msg: &str) {
    for (n, b) in files {
        std::fs::write(cwd.join(n), b).unwrap();
    }
    sh(cwd, &["add", "-A"]);
    sh(cwd, &["commit", "-q", "-m", msg]);
}

const MIG: &str = "const STEPS: &[&str] = &[\n    \"one\",\n];\n";
const LOCK: &str = "# lock\nh1\n";
const LIB: &str = "pub mod a;\npub mod e;\n";

fn known() -> Resolvers {
    Resolvers {
        migrations: vec!["migrations.rs".into(), "migrations.lock".into()],
        sorted_lines: vec!["lib.rs".into()],
        append_lines: vec![],
        sorted_rows: vec![],
        token_lines: Vec::new(),
        generated: vec![],
        generated_lists: vec![],
    }
}

/// A repository whose `main` and `task` both add a migration, a lock hash and a `pub mod`.
fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("r");
    std::fs::create_dir(&r).unwrap();
    sh(&r, &["init", "-q", "-b", "main"]);
    sh(&r, &["config", "user.email", "t@example.com"]);
    sh(&r, &["config", "user.name", "t"]);
    write_commit(
        &r,
        &[
            ("migrations.rs", MIG),
            ("migrations.lock", LOCK),
            ("lib.rs", LIB),
        ],
        "base",
    );
    sh(&r, &["checkout", "-q", "-b", "task"]);
    write_commit(
        &r,
        &[
            (
                "migrations.rs",
                "const STEPS: &[&str] = &[\n    \"one\",\n    \"task\",\n];\n",
            ),
            ("migrations.lock", "# lock\nh1\nhtask\n"),
            ("lib.rs", "pub mod a;\npub mod c;\npub mod e;\n"),
        ],
        "task",
    );
    sh(&r, &["checkout", "-q", "main"]);
    write_commit(
        &r,
        &[
            (
                "migrations.rs",
                "const STEPS: &[&str] = &[\n    \"one\",\n    \"dev\",\n];\n",
            ),
            ("migrations.lock", "# lock\nh1\nhdev\n"),
            ("lib.rs", "pub mod a;\npub mod b;\npub mod e;\n"),
        ],
        "dev",
    );
    sh(&r, &["checkout", "-q", "task"]);
    (d, r)
}

#[test]
fn the_fold_resolves_migrations_lock_and_mod_lines_keeping_both_sides() {
    let (_d, r) = fixture();
    assert_eq!(
        git::catch_up_with(&r, "main", &[], &known()).unwrap(),
        CatchUp::Merged
    );
    let m = std::fs::read_to_string(r.join("migrations.rs")).unwrap();
    assert_eq!(
        m,
        "const STEPS: &[&str] = &[\n    \"one\",\n    \"dev\",\n    \"task\",\n];\n"
    );
    assert_eq!(
        std::fs::read_to_string(r.join("migrations.lock")).unwrap(),
        "# lock\nh1\nhdev\nhtask\n"
    );
    assert_eq!(
        std::fs::read_to_string(r.join("lib.rs")).unwrap(),
        "pub mod a;\npub mod b;\npub mod c;\npub mod e;\n"
    );
    assert!(sh(&r, &["status", "--porcelain"]).trim().is_empty());
}

#[test]
fn without_resolvers_the_fold_reports_the_conflict() {
    let (_d, r) = fixture();
    match git::catch_up_with(&r, "main", &[], &Resolvers::default()).unwrap() {
        CatchUp::Conflict(f) => assert!(f.contains("migrations.rs")),
        other => panic!("{other:?}"),
    }
    assert!(sh(&r, &["status", "--porcelain"]).trim().is_empty());
}

#[test]
fn an_unnamed_conflicting_file_stays_a_conflict_and_the_merge_is_aborted() {
    let (_d, r) = fixture();
    let only_lib = Resolvers {
        sorted_lines: vec!["lib.rs".into()],
        ..Default::default()
    };
    match git::catch_up_with(&r, "main", &[], &only_lib).unwrap() {
        CatchUp::Conflict(f) => {
            assert!(f.contains("migrations.rs") && !f.contains("lib.rs"));
        }
        other => panic!("{other:?}"),
    }
    assert!(sh(&r, &["status", "--porcelain"]).trim().is_empty());
}

#[test]
fn the_landing_file_names_the_resolvers() {
    let c = mason_landing::config::parse(
        "[resolve]\nmigrations = [\"a.rs\"]\nsorted_lines = [\"b.rs\"]\nappend_lines = [\"c\"]\ntoken_lines = [\"d\"]\njson_union = [\"*.json\"]\n",
    )
    .unwrap();
    assert_eq!(c.resolve.migrations, ["a.rs"]);
    assert_eq!(c.resolve.sorted_lines, ["b.rs"]);
    assert_eq!(c.resolve.append_lines, ["c"]);
    assert_eq!(c.resolve.token_lines, ["d"]);
    assert_eq!(c.json_union, ["*.json"]);
    assert!(mason_landing::config::parse("[resolve]\nbogus = [\"x\"]\n").is_err());
}

#[test]
fn resolve_known_takes_the_generated_list_when_the_added_module_exists() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("r");
    std::fs::create_dir(&r).unwrap();
    sh(&r, &["init", "-q", "-b", "main"]);
    sh(&r, &["config", "user.email", "t@example.com"]);
    sh(&r, &["config", "user.name", "t"]);
    write_commit(
        &r,
        &[("lib.rs", "pub mod x;\n\nfn f() {}\n"), ("x.rs", "")],
        "base",
    );
    sh(&r, &["checkout", "-q", "-b", "task"]);
    write_commit(
        &r,
        &[
            ("lib.rs", "pub mod a;\npub mod x;\n\nfn f() {}\n"),
            ("a.rs", ""),
        ],
        "task",
    );
    sh(&r, &["checkout", "-q", "main"]);
    let generated = "include!(concat!(env!(\"OUT_DIR\"), \"/m.rs\"));\nm!();\n\nfn f() {}\n";
    write_commit(&r, &[("lib.rs", generated)], "develop");
    let merge = std::process::Command::new("git")
        .current_dir(&r)
        .args(["merge", "--no-commit", "task"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let res = Resolvers {
        generated_lists: vec!["lib.rs".into()],
        ..Default::default()
    };
    let left = mason_landing::resolve::resolve_known(&r, &res, "lib.rs\n", BaseSide::Ours);
    assert!(left.is_empty(), "{left:?}");
    let text = std::fs::read_to_string(r.join("lib.rs")).unwrap();
    assert_eq!(text, generated);
    assert!(!text.contains("<<<<<<<"));
    assert!(sh(&r, &["diff", "--name-only", "--diff-filter=U"])
        .trim()
        .is_empty());
}

#[test]
fn resolve_known_merges_regression_token_lines() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("r");
    std::fs::create_dir(&r).unwrap();
    sh(&r, &["init", "-q", "-b", "main"]);
    sh(&r, &["config", "user.email", "t@example.com"]);
    sh(&r, &["config", "user.name", "t"]);
    write_commit(&r, &[("reg.txt", "# c\n-p a --test it -- t1\n")], "base");
    sh(&r, &["checkout", "-q", "-b", "task"]);
    write_commit(&r, &[("reg.txt", "# c\n-p a --test it -- t1 t2\n")], "task");
    sh(&r, &["checkout", "-q", "main"]);
    write_commit(
        &r,
        &[("reg.txt", "# c\n-p a --test it -- t1 t3\n")],
        "develop",
    );
    let merge = std::process::Command::new("git")
        .current_dir(&r)
        .args(["merge", "--no-commit", "task"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let res = Resolvers {
        token_lines: vec!["reg.txt".into()],
        ..Default::default()
    };
    let left = mason_landing::resolve::resolve_known(&r, &res, "reg.txt\n", BaseSide::Ours);
    assert!(left.is_empty(), "{left:?}");
    let text = std::fs::read_to_string(r.join("reg.txt")).unwrap();
    assert_eq!(text, "# c\n-p a --test it -- t1 t3 t2\n");
    assert!(!text.contains("<<<<<<<"));
}
