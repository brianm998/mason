// SPDX-License-Identifier: GPL-3.0-or-later

//! The table of static text checks (`docs/exit-scripts/lint.toml`, #2883) and its tests.
//!
//! One test per row (`exit_lint::<id>`), the table read from the base (`MASON_GATES` when set) and
//! the files from the tree. Further tests mutate a copy of the matched files for every row and
//! check that exactly the rows on those files fail.

use mason_daemon::protect::glob;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Contain(String),
    NotContain(String),
    Exists,
}

#[derive(Clone, Debug)]
struct Row {
    id: String,
    glob: String,
    kind: Kind,
    regex: bool,
    mutate: Option<String>,
}

const KEYS: &[&str] = &[
    "id",
    "glob",
    "reason",
    "must_contain",
    "must_not_contain",
    "file_exists",
    "regex",
    "mutate",
];

fn parse(text: &str) -> Result<Vec<Row>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("not TOML: {e}"))?;
    let rows = doc
        .get("row")
        .and_then(|r| r.as_array_of_tables())
        .ok_or("no [[row]] tables")?;
    let mut out: Vec<Row> = Vec::new();
    for t in rows {
        let s = |k: &str| t.get(k).and_then(|v| v.as_str()).map(str::to_string);
        let id = s("id").ok_or("a row has no id")?;
        for (k, _) in t.iter() {
            if !KEYS.contains(&k) {
                return Err(format!("{id}: unknown key {k}"));
            }
        }
        let glob = s("glob").ok_or(format!("{id}: no glob"))?;
        if s("reason").is_none_or(|r| r.trim().is_empty()) {
            return Err(format!("{id}: no reason"));
        }
        let mut kinds = Vec::new();
        if let Some(v) = s("must_contain") {
            kinds.push(Kind::Contain(v));
        }
        if let Some(v) = s("must_not_contain") {
            kinds.push(Kind::NotContain(v));
        }
        if t.get("file_exists").and_then(|v| v.as_bool()) == Some(true) {
            kinds.push(Kind::Exists);
        }
        if kinds.len() != 1 {
            return Err(format!(
                "{id}: needs exactly one of must_contain, must_not_contain, file_exists"
            ));
        }
        if out.iter().any(|r| r.id == id) {
            return Err(format!("{id}: duplicate id"));
        }
        let regex = t.get("regex").and_then(|v| v.as_bool()).unwrap_or(false);
        out.push(Row {
            id,
            glob,
            kind: kinds.remove(0),
            regex,
            mutate: s("mutate"),
        });
    }
    if out.is_empty() {
        return Err("no rows".into());
    }
    Ok(out)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The table: from the base (`gates`, the value of MASON_GATES) when given, else the tree's.
fn load_table(gates: Option<&Path>, tree: &Path) -> Result<Vec<Row>, String> {
    let base = gates.unwrap_or(tree);
    let p = base.join("docs/exit-scripts/lint.toml");
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    parse(&text)
}

fn table() -> Vec<Row> {
    let gates = std::env::var_os("MASON_GATES").map(PathBuf::from);
    load_table(gates.as_deref(), &repo_root()).unwrap()
}

fn walk(dir: &Path, rel: &str, pat: &str, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let p = e.path();
        if p.is_dir() {
            if name != ".git" && name != "target" {
                walk(&p, &r, pat, out);
            }
        } else if glob(pat, &r) {
            out.push(r);
        }
    }
}

/// Repository-relative paths under `root` matching `pat`, sorted.
fn matched(root: &Path, pat: &str) -> Vec<String> {
    let mut prefix = Vec::new();
    for seg in pat.split('/') {
        if seg.contains(['*', '?']) {
            break;
        }
        prefix.push(seg);
    }
    let mut out = Vec::new();
    if prefix.len() == pat.split('/').count() {
        if root.join(pat).is_file() {
            out.push(pat.to_string());
        }
    } else {
        walk(
            &root.join(prefix.join("/")),
            &prefix.join("/"),
            pat,
            &mut out,
        );
    }
    out.sort();
    out
}

fn has(row: &Row, needle: &str, text: &str) -> bool {
    if row.regex {
        regex::Regex::new(needle).unwrap().is_match(text)
    } else {
        text.contains(needle)
    }
}

fn check(row: &Row, root: &Path) -> Result<(), String> {
    let files = matched(root, &row.glob);
    if files.is_empty() {
        return Err(format!("{}: glob {} matches no file", row.id, row.glob));
    }
    let texts: Vec<(String, String)> = files
        .iter()
        .map(|f| {
            let t = std::fs::read_to_string(root.join(f)).unwrap_or_default();
            (f.clone(), t)
        })
        .collect();
    match &row.kind {
        Kind::Exists => Ok(()),
        Kind::Contain(n) => {
            if texts.iter().any(|(_, t)| has(row, n, t)) {
                Ok(())
            } else {
                Err(format!("{}: none of {files:?} contains {n:?}", row.id))
            }
        }
        Kind::NotContain(n) => match texts.iter().find(|(_, t)| has(row, n, t)) {
            Some((f, _)) => Err(format!("{}: {f} contains {n:?}", row.id)),
            None => Ok(()),
        },
    }
}

fn run_row(id: &str) {
    let rows = table();
    let row = rows
        .iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("row {id} is not in the table"));
    if let Err(e) = check(row, &repo_root()) {
        panic!("{e}");
    }
}

/// One test per row. `listed_rows_are_the_tables_rows` keeps this list and the table equal.
macro_rules! rows {
    ($($id:ident),* $(,)?) => {
        const LISTED: &[&str] = &[$(stringify!($id)),*];
        $(#[test] fn $id() { run_row(stringify!($id)); })*
    };
}

rows!(
    pages_configure_pages_pinned,
    ios_testflight_no_event_name,
    wait_share_default,
    thermal_default_die_limit,
    thermal_reads_smc,
    landing_fast_tier_not_ignored,
    landing_fast_tier_no_2s_window,
    pay_cancelled_in_suites,
    selfguard_textconv_test,
    landing_window_10m,
    test_step_shards_eight,
    test_step_shard_command,
    test_shard_script_exists,
);

#[test]
fn listed_rows_are_the_tables_rows() {
    let ids: Vec<String> = table().into_iter().map(|r| r.id).collect();
    let mut listed: Vec<String> = LISTED.iter().map(|s| s.to_string()).collect();
    let mut have = ids.clone();
    listed.sort();
    have.sort();
    assert_eq!(
        listed, have,
        "add a row's id to the rows! list (and the reverse)"
    );
}

fn mutate_file(row: &Row, path: &Path) {
    match &row.kind {
        Kind::Exists => std::fs::remove_file(path).unwrap(),
        Kind::Contain(n) => {
            let t = std::fs::read_to_string(path).unwrap();
            let t = if row.regex {
                regex::Regex::new(n)
                    .unwrap()
                    .replace_all(&t, "")
                    .into_owned()
            } else {
                t.replace(n.as_str(), "")
            };
            std::fs::write(path, t).unwrap();
        }
        Kind::NotContain(n) => {
            let mut t = std::fs::read_to_string(path).unwrap();
            t.push('\n');
            t.push_str(row.mutate.as_deref().unwrap_or(n));
            t.push('\n');
            std::fs::write(path, t).unwrap();
        }
    }
}

fn copy_matched(rows: &[Row], from: &Path, to: &Path) {
    for r in rows {
        for f in matched(from, &r.glob) {
            let dst = to.join(&f);
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::copy(from.join(&f), dst).unwrap();
        }
    }
}

#[test]
fn breaking_a_rows_string_fails_that_row_and_only_rows_on_the_same_files() {
    let rows = table();
    let copy = tempfile::tempdir().unwrap();
    copy_matched(&rows, &repo_root(), copy.path());
    for r in &rows {
        check(r, copy.path()).unwrap_or_else(|e| panic!("the copy must pass first: {e}"));
    }
    for row in &rows {
        let files = matched(copy.path(), &row.glob);
        let saved: Vec<(PathBuf, Vec<u8>)> = files
            .iter()
            .map(|f| {
                let p = copy.path().join(f);
                (p.clone(), std::fs::read(&p).unwrap())
            })
            .collect();
        for f in &files {
            mutate_file(row, &copy.path().join(f));
        }
        for other in &rows {
            let res = check(other, copy.path());
            if other.id == row.id {
                assert!(res.is_err(), "breaking {} left it green", row.id);
            } else if res.is_err() {
                assert!(
                    files.iter().any(|f| glob(&other.glob, f)),
                    "breaking {} also failed {}: {res:?}",
                    row.id,
                    other.id
                );
            }
        }
        for (p, bytes) in saved {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
    }
}

#[test]
fn a_row_whose_glob_matches_no_file_fails() {
    let empty = tempfile::tempdir().unwrap();
    for r in table() {
        assert!(
            check(&r, empty.path()).is_err(),
            "{} passed on no files",
            r.id
        );
    }
    let moved = parse(
        "[[row]]\nid = \"x\"\nglob = \"no/such/**\"\nmust_not_contain = \"a\"\nreason = \"r\"\n",
    )
    .unwrap();
    assert!(check(&moved[0], &repo_root())
        .unwrap_err()
        .contains("matches no file"));
}

#[test]
fn a_malformed_table_is_rejected() {
    let ok = "id = \"a\"\nglob = \"g\"\nreason = \"r\"\n";
    let bad = [
        format!("[[row]]\n{ok}"),
        format!("[[row]]\n{ok}must_contain = \"a\"\nmust_not_contain = \"b\"\n"),
        format!("[[row]]\n{ok}must_contain = \"a\"\nfile_exists = true\n"),
        format!("[[row]]\n{ok}must_not_contain = \"a\"\nfile_exists = true\n"),
        "[[row]]\nid = \"a\"\nglob = \"g\"\nmust_contain = \"a\"\n".to_string(),
        format!("[[row]]\n{ok}must_contain = \"a\"\nbogus = 1\n"),
        format!("[[row]]\n{ok}must_contain = \"a\"\n[[row]]\n{ok}must_contain = \"a\"\n"),
    ];
    for b in &bad {
        assert!(parse(b).is_err(), "accepted: {b}");
    }
    assert!(parse(&format!("[[row]]\n{ok}must_contain = \"a\"\n")).is_ok());
    assert!(parse(&format!("[[row]]\n{ok}file_exists = true\n")).is_ok());
}

#[test]
fn the_base_table_decides_when_it_differs_from_the_trees() {
    let tree = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    for (d, id) in [(&tree, "from_tree"), (&base, "from_base")] {
        let p = d.path().join("docs/exit-scripts");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(
            p.join("lint.toml"),
            format!("[[row]]\nid = \"{id}\"\nglob = \"g\"\nfile_exists = true\nreason = \"r\"\n"),
        )
        .unwrap();
    }
    let with = load_table(Some(base.path()), tree.path()).unwrap();
    assert_eq!(with[0].id, "from_base");
    let without = load_table(None, tree.path()).unwrap();
    assert_eq!(without[0].id, "from_tree");
}
