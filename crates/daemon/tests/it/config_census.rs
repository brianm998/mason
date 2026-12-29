// SPDX-License-Identifier: GPL-3.0-or-later

//! #2424: docs/config/census.tsv has one row for every config field and every environment
//! variable name in the tree. The scan is docs/config/config-census.py (one implementation, so
//! Rust and Python cannot disagree). A missing stated reason is counted and printed here, not
//! failed here.
//!
//! #2637: a name added after the census (not in docs/config/census-baseline.txt) must state a
//! reason in its row, not `none found`; that is the rule "a new setting needs a reason a typed
//! default cannot cover". The census and the baseline are PROTECTED, so a new row needs the
//! owner's approval. The census has no date column: the baseline file is its date (2026-12-13).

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

/// #4421: a committed row can keep a reason after a reformat moved the comment away from the
/// name; the next rebuild writes `none found`, so the check judges the rebuilt row.
#[test]
fn the_check_names_a_row_whose_reason_the_generator_cannot_find() {
    let dir = tempfile::tempdir().unwrap();
    // Built at run time, so the scan of this repository does not see the name.
    let name = format!("MASON_{}", "SCRATCH");
    let src = dir.path().join("crates/x/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(dir.path().join("docs/config")).unwrap();
    std::fs::write(
        src.join("lib.rs"),
        format!("// Why.\nfn f() {{\n    let _ = std::env::var(\"{name}\");\n}}\n"),
    )
    .unwrap();
    // The committed row still states a reason.
    std::fs::write(
        dir.path().join("docs/config/census.tsv"),
        format!("{HEADER}\n{name}\tenv-read\tx\ty\tz\tpath\tWhy.\tkeep\n"),
    )
    .unwrap();
    let check = || {
        let out = Command::new("python3")
            .arg("-I")
            .arg(root().join("docs/config/config-census.py"))
            .arg("--check")
            .arg("--root")
            .arg(dir.path())
            .output()
            .expect("python3 runs");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let (ok, out) = check();
    assert!(!ok, "{out}");
    assert!(out.contains(&format!("reasonless: {name}\n")), "{out}");
    std::fs::write(
        dir.path().join("docs/config/census-baseline.txt"),
        format!("# c\n{name}\n"),
    )
    .unwrap();
    let (ok, out) = check();
    assert!(ok, "{out}");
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

const NONE_FOUND: &str = "none found";

/// (name, stated reason) of each census row, found by the header's column names. Pure.
fn census_rows(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().ok_or("empty census")?.split('\t').collect();
    let col = |n: &str| {
        header
            .iter()
            .position(|h| *h == n)
            .ok_or(format!("census has no `{n}` column"))
    };
    let (name, reason) = (col("name")?, col("stated reason")?);
    lines
        .filter(|l| !l.is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            match (f.get(name), f.get(reason)) {
                (Some(n), Some(r)) => Ok((n.to_string(), r.trim().to_string())),
                _ => Err(format!("short census row: {l}")),
            }
        })
        .collect()
}

/// The names in `names` that have no row. Pure.
fn unlisted(names: &[String], rows: &[(String, String)]) -> Vec<String> {
    let have: BTreeSet<&str> = rows.iter().map(|(n, _)| n.as_str()).collect();
    names
        .iter()
        .filter(|n| !have.contains(n.as_str()))
        .cloned()
        .collect()
}

/// Rows added after the census (not in `baseline`) whose reason is empty or `none found`. Pure.
fn reasonless_new(rows: &[(String, String)], baseline: &BTreeSet<String>) -> Vec<String> {
    rows.iter()
        .filter(|(n, r)| {
            !baseline.contains(n) && (r.is_empty() || r.to_lowercase().starts_with(NONE_FOUND))
        })
        .map(|(n, _)| n.clone())
        .collect()
}

/// Names of a baseline file: one per line, `#` starts a comment line.
fn baseline(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

fn fixture(extra: &str) -> String {
    format!("{HEADER}\nOldCfg.a\tconfig\tx:1\ty\tz\tdisplay\tnone found\tkeep\n{extra}")
}

#[test]
fn a_name_with_no_row_is_reported() {
    let r = census_rows(&fixture("")).unwrap();
    let names = vec!["OldCfg.a".to_string(), "NewCfg.b".to_string()];
    assert_eq!(unlisted(&names, &r), ["NewCfg.b"]);
    assert!(unlisted(&names[..1], &r).is_empty());
}

#[test]
fn a_new_row_that_says_none_found_fails_and_one_with_a_reason_passes() {
    let base = baseline("# c\nOldCfg.a\n");
    let bad = census_rows(&fixture(
        "NewCfg.b\tconfig\tx:2\ty\tz\tdisplay\tnone found\tkeep\n",
    ))
    .unwrap();
    assert_eq!(reasonless_new(&bad, &base), ["NewCfg.b"]);
    let empty = census_rows(&fixture("NewCfg.b\tconfig\tx:2\ty\tz\tdisplay\t\tkeep\n")).unwrap();
    assert_eq!(reasonless_new(&empty, &base), ["NewCfg.b"]);
    let good = census_rows(&fixture(
        "NewCfg.b\tconfig\tx:2\ty\tz\tdisplay\tneeds a value no typed default can give\tkeep\n",
    ))
    .unwrap();
    assert!(reasonless_new(&good, &base).is_empty());
}

#[test]
fn a_census_without_the_expected_columns_is_an_error() {
    assert!(census_rows("name\tkind\nA\tconfig\n").is_err());
    assert!(census_rows("").is_err());
}

/// Security-relevant variables of P2, P4, R9 and R10 are still being settled (docs/config/plan.md
/// section 3). They have census rows already; this test only names them so a removal shows up.
#[test]
fn gate_affecting_variables_have_rows_pending_p2_p4_r9_r10() {
    let r = root();
    let text = std::fs::read_to_string(r.join("docs/config/census.tsv")).unwrap();
    let r = census_rows(&text).unwrap();
    let pending: Vec<String> = [
        "CPU_FILE",
        "DISK_FILE",
        "DISK_EVERY_MS",
        "HOST_GRACE_MS",
        "LAUNCH_FROZEN_MS",
        "ADHOC_EXIT_START",
        "TEST_MIN_WAIT_S",
        "AS",
        "TASK",
        "GITHUB_TOKEN",
        "TESTS_ALREADY_RAN",
        "STEP",
        "STEP_KIND",
        "BASE",
        "RUN_TOKEN",
    ]
    .iter()
    .map(|s| format!("MASON_{s}"))
    .chain(std::iter::once("RemoteCfg.test_env".to_owned()))
    .collect();
    assert!(
        unlisted(&pending, &r).is_empty(),
        "{:?}",
        unlisted(&pending, &r)
    );
}

#[test]
fn a_name_added_after_the_census_states_a_reason() {
    let r = root();
    let text = std::fs::read_to_string(r.join("docs/config/census.tsv")).unwrap();
    let all = census_rows(&text).unwrap();
    let base =
        baseline(&std::fs::read_to_string(r.join("docs/config/census-baseline.txt")).unwrap());
    let bad = reasonless_new(&all, &base);
    assert!(
        bad.is_empty(),
        "rows added after the census must state why a typed default cannot do (not `none found`): {bad:?}"
    );
}
