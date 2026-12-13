// SPDX-License-Identifier: GPL-3.0-or-later

//! #2419: docs/exit-scripts/census.tsv has one row per `scripts/exit/s*.sh` on the tree, each with
//! a valid class and every column filled, and docs/exit-scripts/plan.md names a follow-up for each
//! class that has a row. Reads files only; it does not run the Python classifier.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const CLASSES: [&str; 6] = [
    "text-lint",
    "cargo-manifest",
    "cargo+text",
    "e2e",
    "wrapper",
    "dead",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The scripts on the tree that the census must list: `s<digits>...sh` directly in scripts/exit.
fn tree_scripts(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| {
            n.ends_with(".sh")
                && n.starts_with('s')
                && n[1..].starts_with(|c: char| c.is_ascii_digit())
        })
        .collect();
    v.sort();
    v
}

/// Rows of the census as (script, class); an error text for a row with a wrong column count or an
/// empty cell. Pure.
fn parse(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut lines = text.lines();
    let head = lines.next().ok_or("empty census")?;
    let cols = head.split('\t').count();
    if cols != 8 || !head.starts_with("script\tclass\t") {
        return Err(format!("unexpected header: {head}"));
    }
    let mut rows = Vec::new();
    for l in lines.filter(|l| !l.is_empty()) {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() != cols {
            return Err(format!("{} columns in: {l}", f.len()));
        }
        if f.iter().any(|c| c.trim().is_empty()) {
            return Err(format!("empty column in: {l}"));
        }
        rows.push((f[0].to_string(), f[1].to_string()));
    }
    Ok(rows)
}

/// The classes with a row that the plan's follow-up section does not name. Pure.
fn unnamed_classes(plan: &str, counts: &BTreeMap<String, usize>) -> Vec<String> {
    let section = plan.split("## Follow-ups").nth(1).unwrap_or("");
    counts
        .keys()
        .filter(|c| {
            !section
                .lines()
                .any(|l| l.starts_with(&format!("- `{c}`")) && l.contains("follow-up"))
        })
        .cloned()
        .collect()
}

#[test]
fn the_census_lists_every_script_once_with_a_valid_class() {
    let r = root();
    let text = std::fs::read_to_string(r.join("docs/exit-scripts/census.tsv")).unwrap();
    let rows = parse(&text).unwrap();
    let listed: Vec<String> = rows.iter().map(|(s, _)| s.clone()).collect();
    let mut sorted = listed.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), listed.len(), "a script is listed twice");
    assert_eq!(
        sorted,
        tree_scripts(&r.join("scripts/exit")),
        "the census and scripts/exit differ; rerun: python3 -I docs/exit-scripts/exit-census.py --out docs/exit-scripts/census.tsv"
    );
    for (s, c) in &rows {
        assert!(CLASSES.contains(&c.as_str()), "{s} has class {c}");
    }
}

#[test]
fn the_plan_names_a_follow_up_for_each_class_with_a_row() {
    let r = root();
    let text = std::fs::read_to_string(r.join("docs/exit-scripts/census.tsv")).unwrap();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, c) in parse(&text).unwrap() {
        *counts.entry(c).or_default() += 1;
    }
    let plan = std::fs::read_to_string(r.join("docs/exit-scripts/plan.md")).unwrap();
    assert_eq!(unnamed_classes(&plan, &counts), Vec::<String>::new());
}

#[test]
fn parse_refuses_a_short_row_and_an_empty_cell() {
    let head = "script\tclass\ta\tb\tc\td\te\tf\n";
    assert!(parse(&format!("{head}s1.sh\tdead\n")).is_err());
    assert!(parse(&format!("{head}s1.sh\tdead\t-\t-\t-\t-\t\t-\n")).is_err());
    assert!(parse(&format!("{head}s1.sh\tdead\t-\t-\t-\t-\t-\t-\n")).is_ok());
}
