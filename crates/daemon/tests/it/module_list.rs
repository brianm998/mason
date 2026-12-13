// SPDX-License-Identifier: GPL-3.0-or-later

//! The module lists are generated from the directories (task 2418): a file with no `mod` line
//! used to be compiled by nobody, and its tests never ran.

use std::collections::BTreeSet;
use std::path::Path;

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
    assert_eq!(generated, files, "the generated list and the directory differ");
    // The compiled binary: the module of every test it lists is a file, and `main.rs` is no module.
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--list", "--format", "terse"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let listed: BTreeSet<String> = text
        .lines()
        .filter_map(|l| l.strip_suffix(": test"))
        .filter_map(|n| n.split("::").next())
        .map(String::from)
        .collect();
    assert!(listed.contains("module_list"), "{text}");
    for m in &listed {
        // `support` is the shared harness, which holds no tests of its own to run here.
        assert!(
            files.contains(m) || m == "support",
            "module `{m}` is compiled but is no file of tests/it"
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
    assert_eq!(generated, files, "the generated list and src/ differ");
}
