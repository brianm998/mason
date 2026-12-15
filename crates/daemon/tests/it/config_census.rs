// SPDX-License-Identifier: GPL-3.0-or-later

//! #2424: docs/config/census.tsv has one row for every config field and every environment
//! variable name in the tree. The scan is docs/config/config-census.py (one implementation, so
//! Rust and Python cannot disagree). A missing stated reason is counted and printed here, not
//! failed: turning that into a failure is the follow-up check's job (docs/config/plan.md).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const HEADER: &str = "name\tkind\tread at\tset by\tdefault\taffects\tstated reason\tproposal";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The data lines of a census file. Pure.
fn rows(text: &str) -> Vec<Vec<&str>> {
    text.lines()
        .skip(1)
        .filter(|l| !l.is_empty())
        .map(|l| l.split('\t').collect())
        .collect()
}

#[test]
fn a_census_row_is_missing_for_no_name_in_the_tree() {
    let out = Command::new("python3")
        .arg("-I")
        .arg("docs/config/config-census.py")
        .arg("--check")
        .current_dir(root())
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "census is out of date; run `python3 -I docs/config/config-census.py`:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn the_census_has_eight_columns_and_each_name_once() {
    let text = std::fs::read_to_string(root().join("docs/config/census.tsv")).unwrap();
    assert_eq!(text.lines().next(), Some(HEADER));
    let mut seen = BTreeSet::new();
    for r in rows(&text) {
        assert_eq!(r.len(), 8, "row has {} columns: {r:?}", r.len());
        assert!(seen.insert(r[0].to_string()), "duplicate row: {}", r[0]);
    }
    let reasonless = rows(&text).iter().filter(|r| r[6] == "none found").count();
    println!(
        "config census: {} rows, {} without a stated reason",
        seen.len(),
        reasonless
    );
}

#[test]
fn rows_parse_by_tab_and_skip_the_header() {
    let t = format!("{HEADER}\na\tb\tc\td\te\tf\tg\th\n");
    assert_eq!(rows(&t), vec![vec!["a", "b", "c", "d", "e", "f", "g", "h"]]);
}

#[test]
fn read_at_lists_each_file_once_and_never_a_line_number() {
    let text = std::fs::read_to_string(root().join("docs/config/census.tsv")).unwrap();
    for r in rows(&text) {
        let files: Vec<&str> = r[2].split(", ").collect();
        let once: BTreeSet<&str> = files.iter().copied().collect();
        assert_eq!(
            once.len(),
            files.len(),
            "{}: a file is listed twice: {}",
            r[0],
            r[2]
        );
        for f in files {
            let tail = f.rsplit(':').next().unwrap_or("");
            assert!(
                f.contains('/') && !(f.contains(':') && tail.chars().all(|c| c.is_ascii_digit())),
                "{}: `read at` must be a file, not path:line: {f}",
                r[0]
            );
        }
    }
}
