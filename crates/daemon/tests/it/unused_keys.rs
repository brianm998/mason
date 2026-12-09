// SPDX-License-Identifier: GPL-3.0-or-later

//! #2155: every suite key and landing key the parsers accept is used by some `.mason/*.toml` of
//! this repository or is listed, with the reason, in docs/unused-keys.txt. A key added for a
//! protected-file edit that "the owner makes later" then cannot be forgotten: it is reported
//! here until a file sets it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The keys in `parsed` that `used` lacks and `allow` does not list. Pure.
fn unreported(parsed: &[&str], used: &BTreeSet<String>, allow: &BTreeSet<String>) -> Vec<String> {
    parsed
        .iter()
        .filter(|k| !used.contains(**k) && !allow.contains(**k))
        .map(|k| k.to_string())
        .collect()
}

/// The keys of `docs/unused-keys.txt`: lines `key: why`; `#` starts a comment line.
fn allowlist(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once(':'))
        .map(|(k, _)| k.trim().to_string())
        .collect()
}

fn table_keys(t: &toml_edit::Table, out: &mut BTreeSet<String>) {
    out.extend(t.iter().map(|(k, _)| k.to_string()));
}

#[test]
fn a_key_used_by_no_file_and_not_allowlisted_is_reported() {
    let used: BTreeSet<String> = ["command".to_string()].into();
    let allow = allowlist("# c\nwhole_later: used by star only\n");
    assert_eq!(
        unreported(&["command", "whole_later", "fast_command"], &used, &allow),
        ["fast_command"]
    );
    assert!(unreported(&["command", "whole_later"], &used, &allow).is_empty());
}

#[test]
fn every_parsed_suite_and_landing_key_is_used_or_allowlisted() {
    let r = root();
    let allow = allowlist(&std::fs::read_to_string(r.join("docs/unused-keys.txt")).unwrap());

    let mut suite_used = BTreeSet::new();
    let mut landing_used = BTreeSet::new();
    for e in std::fs::read_dir(r.join(".mason")).unwrap().flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "toml") {
            continue;
        }
        let doc: toml_edit::DocumentMut = std::fs::read_to_string(&p).unwrap().parse().unwrap();
        if let Some(suites) = doc.get("suite").and_then(|s| s.as_table()) {
            for (_, s) in suites.iter() {
                if let Some(t) = s.as_table() {
                    table_keys(t, &mut suite_used);
                }
            }
        }
        if p.file_name().is_some_and(|n| n == "landing.toml") {
            table_keys(doc.as_table(), &mut landing_used);
            for sub in ["on_red", "ci"] {
                if let Some(t) = doc.get(sub).and_then(|s| s.as_table()) {
                    table_keys(t, &mut landing_used);
                }
            }
        }
    }

    let mut missing = unreported(mason_definition::SUITE_KEYS, &suite_used, &allow)
        .into_iter()
        .map(|k| format!("suite key `{k}`"))
        .collect::<Vec<_>>();
    missing.extend(
        unreported(mason_landing::config::TOP, &landing_used, &allow)
            .into_iter()
            .map(|k| format!("landing key `{k}`")),
    );
    assert!(
        missing.is_empty(),
        "parsed but set by no .mason/*.toml and not in docs/unused-keys.txt: {}. Set it (file \
         the protected-file edit as a task) or list it with the reason.",
        missing.join(", ")
    );
}
