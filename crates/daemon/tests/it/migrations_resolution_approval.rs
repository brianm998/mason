// SPDX-License-Identifier: GPL-3.0-or-later

//! #3351: a conflict resolution whose only protected change is an append-only merge of
//! `migrations.lock` by the `migrations` resolver is approved without the owner.

use mason_daemon::protect;
use mason_daemon::selfguard::migrations_resolution_approved;
use mason_landing::config::{parse, LandingConfig};
use std::path::Path;
use std::process::Command;

const LOCK: &str = "crates/store/migrations.lock";

fn git(cwd: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn write(cwd: &Path, file: &str, body: &str) {
    let p = cwd.join(file);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn cfg(extra: &str) -> LandingConfig {
    parse(&format!(
        "mode = \"direct\"\nappend_only = [\"{LOCK}\"]\n[resolve]\nmigrations = [\"{LOCK}\"]\n{extra}\n"
    ))
    .unwrap()
}

/// A merge commit at HEAD whose first parent has `base` as the lock and whose lock is `merged`;
/// `other` is also written (changed by the merge) when given.
fn merge(base: &str, merged: &str, other: Option<&str>) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    write(p, LOCK, base);
    write(p, "x.txt", "x\n");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-q", "-m", "base"]);
    git(p, &["checkout", "-q", "-b", "side"]);
    write(p, "y.txt", "y\n");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-q", "-m", "side"]);
    git(p, &["checkout", "-q", "main"]);
    git(p, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
    write(p, LOCK, merged);
    if let Some(o) = other {
        write(p, o, "changed\n");
    }
    git(p, &["add", "-A"]);
    git(p, &["commit", "-q", "-m", "merge"]);
    d
}

fn inspection(files: &[&str]) -> protect::Inspection {
    let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
    protect::inspect(&files, "", &[])
}

const A: &str = "# h\n0000000000000001\n0000000000000002\n";

#[test]
fn an_append_only_migrations_resolution_is_approved_without_the_owner() {
    let d = merge(A, &format!("{A}0000000000000003\n0000000000000004\n"), None);
    let found = inspection(&[LOCK]);
    assert!(!found.protected.is_empty(), "the lock must be protected");
    assert!(migrations_resolution_approved(d.path(), &found, &cfg("")).is_some());
}

#[test]
fn a_resolution_that_also_touches_another_protected_file_waits() {
    let d = merge(
        A,
        &format!("{A}0000000000000003\n"),
        Some(".mason/landing.toml"),
    );
    let found = inspection(&[LOCK, ".mason/landing.toml"]);
    assert!(found.protected.len() >= 2);
    assert!(migrations_resolution_approved(d.path(), &found, &cfg("")).is_none());
}

#[test]
fn a_migrations_resolution_that_rewrites_a_base_line_waits() {
    let d = merge(
        A,
        "# h\n0000000000000009\n0000000000000002\n0000000000000003\n",
        None,
    );
    let found = inspection(&[LOCK]);
    assert!(migrations_resolution_approved(d.path(), &found, &cfg("")).is_none());
}

#[test]
fn the_switch_off_makes_it_wait() {
    let d = merge(A, &format!("{A}0000000000000003\n"), None);
    let found = inspection(&[LOCK]);
    let off = cfg("auto_approve_migrations = false");
    assert!(!off.auto_approve_migrations);
    assert!(migrations_resolution_approved(d.path(), &found, &off).is_none());
}
