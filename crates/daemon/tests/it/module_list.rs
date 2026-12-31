// SPDX-License-Identifier: GPL-3.0-or-later

//! The module lists are generated from the directories (task 2418): a file with no `mod` line
//! used to be compiled by nobody, and its tests never ran.

use std::collections::BTreeSet;
use std::path::Path;

/// Files whose first inner attribute is `#![cfg(target_os = "macos")]`: they compile to nothing
/// elsewhere, so `--list` shows none of their tests off macOS.
const MACOS_ONLY: &[&str] = &["bundle_relaunch", "provider_server"];

fn rs_files(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "rs"))
        .map(|p| p.file_stem().unwrap().to_str().unwrap().to_string())
        .collect()
}

#[test]
fn every_file_in_tests_it_is_a_module_of_the_it_binary() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it");
    let mut files = rs_files(&dir);
    assert!(files.remove("main"));
    assert!(files.contains("module_list"));
    let generated: BTreeSet<String> = mason_it_modules::MODULES
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(generated.len(), mason_it_modules::MODULES.len());
    assert_eq!(
        generated, files,
        "the generated list and the directory differ"
    );
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--list", "--format", "terse"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "listing integration tests failed with {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    let listed: BTreeSet<String> = text
        .lines()
        .filter_map(|l| l.strip_suffix(": test"))
        .map(|n| n.split_once("::").expect("test must belong to a module").0)
        .filter(|m| *m != "support")
        .map(String::from)
        .collect();
    let unexpected: Vec<_> = listed.difference(&files).collect();
    assert!(
        unexpected.is_empty(),
        "unexpected test modules: {unexpected:?}"
    );
    for name in MACOS_ONLY {
        let text = std::fs::read_to_string(dir.join(format!("{name}.rs"))).unwrap();
        assert!(
            text.lines().any(|l| l == "#![cfg(target_os = \"macos\")]"),
            "{name} is listed as macOS-only but has no macOS cfg header"
        );
    }
    // Unix suites are in the inventory on every unix platform; macOS-only suites only on macOS.
    #[cfg(unix)]
    {
        let mut missing: Vec<_> = files.difference(&listed).collect();
        if !cfg!(target_os = "macos") {
            missing.retain(|m| !MACOS_ONLY.contains(&m.as_str()));
        }
        assert!(
            missing.is_empty(),
            "missing compiled test modules: {missing:?}"
        );
    }
}

#[test]
fn every_source_file_of_the_daemon_is_a_module_of_the_library() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = rs_files(&src);
    assert!(files.remove("lib") && files.remove("main"));
    for e in std::fs::read_dir(&src).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() && p.join("mod.rs").is_file() {
            files.insert(p.file_name().unwrap().to_str().unwrap().to_string());
        }
    }
    let generated: BTreeSet<String> = mason_daemon::DAEMON_MODULES
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(generated.len(), mason_daemon::DAEMON_MODULES.len());
    assert_eq!(generated, files, "the generated list and src/ differ");
}
