// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! s2281, decision 2056: a landing batch whose union is client files plus the new stage note,
//! decision record and exit script adds no cargo smoke set and runs no cargo suite; any other
//! change keeps today's narrowing. No timing assertions.

use mason_daemon::suites::{narrow_for_batch_plus, BATCH_NOT_RUN};
use mason_definition::Definition;
use mason_testing::{ParserKind, Suite};
use std::path::Path;
use std::process::Command;

fn git(d: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(d)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn put(d: &Path, rel: &str, text: &str) {
    let p = d.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn commit(d: &Path, files: &[(&str, &str)]) {
    for (f, t) in files {
        put(d, f, t);
    }
    git(d, &["add", "-A"]);
    git(d, &["commit", "-q", "-m", "change"]);
}

fn repo() -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    put(
        r,
        "Cargo.toml",
        "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
    );
    for n in ["a", "b"] {
        put(
            r,
            &format!("crates/{n}/Cargo.toml"),
            &format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        );
        put(r, &format!("crates/{n}/src/lib.rs"), "");
    }
    put(r, ".mason/smoke-tests.txt", "-p b --lib\n");
    put(r, "docs/guide.md", "guide\n");
    put(r, "clients/swift/App.swift", "// app\n");
    git(r, &["init", "-q"]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    let base = git(r, &["rev-parse", "HEAD"]);
    (d, base)
}

fn def() -> Definition {
    let mut d = Definition::empty();
    d.testing
        .impact
        .entries
        .push(("clients/swift/**".into(), vec!["swift-clients".into()]));
    d
}

fn suite() -> Suite {
    let mut s = Suite::new("cargo-workspace", "cargo test --workspace", ParserKind::Tap);
    s.dev_command = Some("cargo test {tests_for_change}".into());
    s
}

const OWN: [(&str, &str); 4] = [
    ("clients/swift/App.swift", "// changed\n"),
    ("docs/stages/s1.md", "note\n"),
    ("docs/decisions/1-x.md", "decision\n"),
    ("scripts/exit/s1.sh", "#!/bin/sh\n"),
];

#[test]
fn a_client_only_batch_with_its_own_new_files_does_not_run_the_cargo_suite() {
    let (d, base) = repo();
    commit(d.path(), &OWN);
    let why = narrow_for_batch_plus(&def(), &suite(), d.path(), &base, &[], None).unwrap_err();
    assert!(why.starts_with(BATCH_NOT_RUN), "{why}");
    assert!(
        why.contains("only new stage/exit files and client paths changed"),
        "{why}"
    );
    assert!(why.contains("nightly full test runs it"), "{why}");
}

#[test]
fn an_edit_to_an_existing_doc_still_adds_the_smoke_set() {
    let (d, base) = repo();
    commit(d.path(), &OWN);
    commit(d.path(), &[("docs/guide.md", "edited\n")]);
    let (s, _, _) = narrow_for_batch_plus(&def(), &suite(), d.path(), &base, &[], None)
        .unwrap_or_else(|e| panic!("did not narrow: {e}"));
    assert!(s.command.contains("-p b"), "{}", s.command);
}

#[test]
fn a_batch_touching_crates_is_unchanged() {
    let (d, base) = repo();
    commit(d.path(), &OWN);
    commit(d.path(), &[("crates/a/src/lib.rs", "// changed\n")]);
    let (s, _, _) = narrow_for_batch_plus(&def(), &suite(), d.path(), &base, &[], None).unwrap();
    assert!(s.command.contains("-p a"), "{}", s.command);
    assert!(s.command.contains("-p b"), "{}", s.command);
}
