// SPDX-License-Identifier: GPL-3.0-or-later

//! `.mason/tiers.toml` against the real tree, and the tier line of a landing suite report
//! (decision 2695). Reporting only: nothing here is read by a verdict.

use crate::support::sh;
use mason_daemon::{batch_suite, protect};
use mason_definition::code_tiers::{Tier, Tiers};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tracked() -> Option<Vec<String>> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root())
        .arg("ls-files")
        .output()
        .ok()?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(String::from)
            .collect()
    })
}

fn real() -> Tiers {
    let text = std::fs::read_to_string(root().join(".mason/tiers.toml")).unwrap();
    Tiers::parse(&text).unwrap()
}

#[test]
fn every_path_of_the_tiers_file_names_something_tracked() {
    let Some(files) = tracked() else { return };
    let mut bad = vec![];
    for (i, r) in real().rules.iter().enumerate() {
        for p in &r.paths {
            let (file, func) = match p.split_once("::") {
                Some((f, n)) => (f, Some(n)),
                None => (p.as_str(), None),
            };
            let hits: Vec<&String> = files
                .iter()
                .filter(|f| mason_definition::code_tiers::glob(file, f))
                .collect();
            if hits.is_empty() {
                bad.push(format!("rule {}: `{p}` matches no tracked file", i + 1));
            } else if let Some(n) = func {
                let defined = hits.iter().any(|f| {
                    std::fs::read_to_string(root().join(f)).is_ok_and(|t| {
                        t.lines().any(|l| {
                            l.split_once("fn ").is_some_and(|(_, rest)| {
                                let name: String = rest
                                    .chars()
                                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                                    .collect();
                                !name.is_empty() && mason_definition::code_tiers::glob(n, &name)
                            })
                        })
                    })
                });
                if !defined {
                    bad.push(format!("rule {}: `{p}` names no function", i + 1));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn every_protected_path_is_c0() {
    let Some(files) = tracked() else { return };
    let tiers = real();
    let mut bad = vec![];
    for f in &files {
        if protect::protected_because(f, &[]).is_some() && tiers.tier_of(f, None).0 != Tier::C0 {
            bad.push(f.clone());
        }
    }
    assert!(bad.is_empty(), "protected but below C0: {bad:#?}");
}

#[test]
fn every_tier_has_rust_files() {
    let Some(files) = tracked() else { return };
    let tiers = real();
    let mut counts = [0usize; 4];
    for f in files
        .iter()
        .filter(|f| f.starts_with("crates/") && f.ends_with(".rs"))
    {
        counts[tiers.tier_of(f, None).0 as usize] += 1;
    }
    assert!(counts.iter().all(|n| *n > 0), "{counts:?}");
}

#[test]
fn the_report_counts_picked_tests_by_tier() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    std::fs::create_dir_all(repo.join(".mason")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join(".mason/tiers.toml"),
        "[[rule]]\ntier = \"C0\"\npaths = [\"src/store.rs\"]\nreason = \"log\"\n\n\
         [[rule]]\ntier = \"C3\"\npaths = [\"src/view.rs\"]\nreason = \"text\"\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("src/store.rs"),
        "#[test]\nfn writes_the_log() {}\n#[test]\nfn reads_the_log() {}\n",
    )
    .unwrap();
    std::fs::write(repo.join("src/view.rs"), "#[test]\nfn draws_a_row() {}\n").unwrap();
    sh(repo, &["init", "-q"]);
    sh(repo, &["add", "."]);
    let line = batch_suite::tier_line(
        repo,
        &[
            "store::tests::writes_the_log",
            "store::tests::reads_the_log",
            "view::tests::draws_a_row",
            "gone::tests::not_anywhere",
        ],
    )
    .unwrap();
    assert_eq!(
        line,
        "picked tests by tier: C0 2, C1 0, C2 0, C3 1, unknown 1"
    );

    // Onto a fake batch's report, after its scope line.
    let d = mason_store::Store::open(dir.path().join("store.db")).unwrap();
    batch_suite::segment(&d, "b9-r", "cargo", "run", 1, None);
    batch_suite::picked_tiers(&d, "b9-r", "cargo", line.clone());
    let rows = batch_suite::read(&d, 9);
    assert_eq!(rows[0].scope, line);
}
