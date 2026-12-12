// SPDX-License-Identifier: GPL-3.0-or-later

//! Production code starts git only through `mason_landing::git` (`command`, `command_in`, `run`),
//! which carries the hygiene that keeps a repository's hooks and config commands from running
//! (decision 2178). The part of a file after its first `#[cfg(test)]` is test code and exempt.

use std::path::{Path, PathBuf};

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn only_git_rs_spawns_git_directly() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = vec![];
    rs_files(&root.join("daemon/src"), &mut files);
    rs_files(&root.join("landing/src"), &mut files);
    let mut bad = vec![];
    for f in files {
        if f.ends_with("landing/src/git.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        let prod = text.split("#[cfg(test)]").next().unwrap_or("");
        for (n, l) in prod.lines().enumerate() {
            let t = l.trim_start();
            if t.starts_with("//") {
                continue;
            }
            if l.contains("Command::new(\"git\")")
                || l.contains("Command::new(") && l.contains("git::program()")
            {
                bad.push(format!("{}:{}: {}", f.display(), n + 1, l.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "spawn git through git::command_in:\n{}",
        bad.join("\n")
    );
}
