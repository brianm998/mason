// SPDX-License-Identifier: GPL-3.0-or-later

//! Every file under `crates/daemon/src/suites/` is verdict logic and is protected (s2843), and
//! every one of them is in the module tree, so none can sit there unbuilt.

use std::path::{Path, PathBuf};

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn suites_files() -> (PathBuf, Vec<PathBuf>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/suites");
    let mut files = Vec::new();
    rs_files(&root, &mut files);
    files.sort();
    (root, files)
}

#[test]
fn every_file_under_suites_is_protected() {
    let (_, files) = suites_files();
    assert!(!files.is_empty(), "no files under src/suites");
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for f in files {
        let rel = f
            .strip_prefix(crate_dir)
            .unwrap()
            .to_string_lossy()
            .to_string();
        let path = format!("crates/daemon/{rel}");
        assert!(
            mason_daemon::protect::protected_because(&path, &[]).is_some(),
            "{path} is not protected"
        );
    }
}

#[test]
fn every_file_under_suites_is_in_the_module_tree() {
    let (root, files) = suites_files();
    for f in files {
        if f.file_name().unwrap() == "mod.rs" {
            continue;
        }
        let stem = f.file_stem().unwrap().to_string_lossy().to_string();
        let dir = f.parent().unwrap();
        // The parent module's file: `mod.rs` at the root, else `<dir>.rs` or `<dir>/mod.rs`.
        let parent = if dir == root {
            root.join("mod.rs")
        } else {
            let beside = dir.with_extension("rs");
            if beside.exists() {
                beside
            } else {
                dir.join("mod.rs")
            }
        };
        let text = std::fs::read_to_string(&parent)
            .unwrap_or_else(|e| panic!("{}: {e}", parent.display()));
        let declared = text.lines().any(|l| {
            let l = l.trim();
            l.strip_suffix(';')
                .and_then(|l| l.rsplit_once("mod "))
                .is_some_and(|(pre, name)| {
                    name == stem && (pre.is_empty() || pre.starts_with("pub"))
                })
        });
        assert!(
            declared,
            "{} is not declared as `mod {stem};` in {}",
            f.display(),
            parent.display()
        );
    }
}
