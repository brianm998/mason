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

/// The scripts #3786 owns (its table is docs/exit-scripts/slowest-40.tsv).
const OWNED_BY_3786: &[&str] = &[
    "s11", "s99", "s1035", "s223", "s81", "s432", "s64", "s40", "s1719", "s1773", "s1153", "s787",
    "s97", "s23", "s1752", "s3111", "s212", "s782", "s1044", "s42", "s1287", "s475", "s2295",
    "s2288", "s777", "s748", "s665", "s1772", "s706", "s729", "s20", "s1677", "s721", "s1343",
    "s1358", "s3002", "s2952", "s14", "s19", "s18", "s157",
];

/// The `e2e` rows that name a cargo test and are neither in `kept` with a reason nor owned by
/// #3786. Pure.
fn unexplained_cargo_rows(census: &str, kept: &str) -> Vec<String> {
    let explained: Vec<&str> = kept
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .filter(|(_, why)| !why.trim().is_empty())
        .map(|(s, _)| s)
        .collect();
    census
        .lines()
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split('\t');
            let (script, class, cargo) = (f.next()?, f.next()?, f.next()?);
            let id = script.strip_suffix(".sh")?;
            let named = class == "e2e" && cargo != "-";
            (named && !explained.contains(&id) && !OWNED_BY_3786.contains(&id))
                .then(|| id.to_string())
        })
        .collect()
}

/// #3798: the cargo-workspace suite runs the tests, so an end-to-end script repeats one only when
/// docs/exit-scripts/kept-cargo-lines.tsv says why.
#[test]
fn an_end_to_end_script_names_a_cargo_test_only_with_a_reason_to_keep_it() {
    let r = root();
    let read = |p: &str| std::fs::read_to_string(r.join("docs/exit-scripts").join(p)).unwrap();
    assert_eq!(
        unexplained_cargo_rows(&read("census.tsv"), &read("kept-cargo-lines.tsv")),
        Vec::<String>::new(),
        "remove the cargo lines, or list the script with a reason in kept-cargo-lines.tsv"
    );
}

#[test]
fn parse_refuses_a_short_row_and_an_empty_cell() {
    let head = "script\tclass\ta\tb\tc\td\te\tf\n";
    assert!(parse(&format!("{head}s1.sh\tdead\n")).is_err());
    assert!(parse(&format!("{head}s1.sh\tdead\t-\t-\t-\t-\t\t-\n")).is_err());
    assert!(parse(&format!("{head}s1.sh\tdead\t-\t-\t-\t-\t-\t-\n")).is_ok());
}

/// Runs check-exit-census.sh over a scratch tree holding the scripts `(name, class)` and the
/// allowed list; (exit ok, stdout, stderr).
fn check_tree(scripts: &[(&str, &str)], allowed: &str) -> (bool, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let exit = dir.path().join("scripts/exit");
    let docs = dir.path().join("docs/exit-scripts");
    std::fs::create_dir_all(&exit).unwrap();
    std::fs::create_dir_all(&docs).unwrap();
    let mut census = String::from("script\tclass\ta\tb\tc\td\te\tf\n");
    for (name, class) in scripts {
        std::fs::write(exit.join(name), "#!/usr/bin/env bash\n").unwrap();
        census.push_str(&format!("{name}\t{class}\t-\t-\tn\tn\t-\t-\n"));
    }
    std::fs::write(docs.join("census.tsv"), census).unwrap();
    std::fs::write(docs.join("not-e2e-allowed.txt"), allowed).unwrap();
    let out = std::process::Command::new("bash")
        .arg(root().join("scripts/check-exit-census.sh"))
        .env("CENSUS_ROOT", dir.path())
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_new_script_that_is_not_end_to_end_fails_on_its_own_line() {
    for class in ["cargo-manifest", "text-lint"] {
        let (ok, out, err) = check_tree(&[("s1.sh", "e2e"), ("s2.sh", class)], "# comment\n");
        assert!(!ok, "{class}: {out}");
        assert_eq!(
            out,
            "test exit_census_row::s1.sh ... ok\ntest exit_census_row::s2.sh ... FAILED\n"
        );
        assert!(
            err.contains(&format!("s2.sh has class \"{class}\"")),
            "{err}"
        );
        assert!(err.contains("docs/exit-scripts/lint.toml"), "{err}");
    }
}

#[test]
fn end_to_end_listed_real_and_manual_scripts_pass() {
    let (ok, out, err) = check_tree(
        &[
            ("s1.sh", "e2e"),
            ("s2.sh", "text-lint"),
            ("s3-real.sh", "text-lint"),
            ("s4-manual.sh", "cargo+text"),
        ],
        "s2.sh\n",
    );
    assert!(ok, "{out}{err}");
    assert!(!out.contains("FAILED"), "{out}");
}

#[test]
fn a_stale_entry_in_the_allowed_list_fails() {
    // s1.sh became end-to-end; s9.sh is gone.
    let (ok, out, err) = check_tree(&[("s1.sh", "e2e")], "s1.sh\ns9.sh\n");
    assert!(!ok);
    assert_eq!(
        out,
        "test exit_census_row::s1.sh ... FAILED\ntest exit_census_row::s9.sh ... FAILED\n"
    );
    assert!(
        err.contains("s1.sh is listed") && err.contains("s9.sh is listed"),
        "{err}"
    );
}
