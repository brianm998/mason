// SPDX-License-Identifier: GPL-3.0-or-later

//! The version-file writers: a pattern edit, a read-back check, and the lockfile.

use mason_releases::write::*;
use mason_releases::FileRule;
use std::collections::BTreeMap;

const TOML: &str = "[workspace.package]\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const LOCK: &str = "version = 4\n\n[[package]]\nname = \"mason-cli\"\nversion = \"0.1.0\"\ndependencies = [\"serde\"]\n\n[[package]]\nname = \"serde\"\nversion = \"0.1.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"abc\"\n\n[[package]]\nname = \"mason-core\"\nversion = \"0.1.0\"\n";

fn rule(path: &str, pattern: &str) -> FileRule {
    FileRule {
        path: path.into(),
        pattern: pattern.into(),
    }
}

fn files() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("Cargo.toml".to_string(), TOML.to_string()),
        ("Cargo.lock".to_string(), LOCK.to_string()),
        ("VERSION".to_string(), "1.2.3\n".to_string()),
    ])
}

#[test]
fn a_capture_is_edited_and_read_back() {
    let out = write_capture(TOML, r#"^version = "(\d+\.\d+\.\d+)""#, "0.2.0").unwrap();
    assert!(out.contains("version = \"0.2.0\"") && out.contains("edition"));
    assert_eq!(
        read_capture(&out, r#"^version = "(.*)""#).unwrap(),
        vec!["0.2.0"]
    );
    assert!(write_capture(TOML, r"^nothing (\d+)$", "1").is_err());
}

#[test]
fn a_value_the_pattern_cannot_read_back_is_an_error() {
    // The pattern reads digits only, so it cannot read back `rc`.
    let e = write_capture("build 4\n", r"build (\d+)", "rc").unwrap_err();
    assert!(e.contains("reads"), "{e}");
}

#[test]
fn a_cargo_toml_write_updates_the_lockfile_entries() {
    let out = apply(
        &files(),
        &[rule("Cargo.toml", r#"^version = "(\d+\.\d+\.\d+)""#)],
        "0.2.0",
    )
    .unwrap();
    let lock = &out["Cargo.lock"];
    assert_eq!(lock.matches("version = \"0.2.0\"").count(), 2, "{lock}");
    // The registry crate at the same number is not ours.
    assert!(
        lock.contains("name = \"serde\"\nversion = \"0.1.0\""),
        "{lock}"
    );
    assert!(!out.contains_key("VERSION"));
}

#[test]
fn a_mismatch_writes_nothing() {
    let rules = [
        rule("VERSION", r"^(\d+\.\d+\.\d+)$"),
        rule("Cargo.toml", r#"^nope = "(\d+)""#),
    ];
    assert!(apply(&files(), &rules, "2.0.0").is_err());
    let e = apply(&files(), &[rule("missing.txt", r"(\d+)")], "1").unwrap_err();
    assert!(e.contains("missing.txt"));
    // A lockfile with no workspace entry at the old version is an error too.
    let mut f = files();
    f.insert("Cargo.lock".into(), "version = 4\n".into());
    let e = apply(&f, &[rule("Cargo.toml", r#"^version = "(.*)""#)], "0.2.0").unwrap_err();
    assert!(e.contains("Cargo.lock"), "{e}");
}
