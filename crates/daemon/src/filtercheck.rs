// SPDX-License-Identifier: GPL-3.0-or-later
//! `run_check` name filters, resolved before the check queues (#2357).
//!
//! A `tests` filter that names no test used to queue for a compile slot, build, lint and only then
//! answer "NOT GREEN: the scope matched no test". The filters are now looked up in the worktree's
//! own source first: every `#[test]` fn there (which holds the coverage map's names, the tests a
//! change adds or renames, and the `it` modules) and the exit script ids. The lookup is lenient on
//! purpose (substring, module paths loose): a filter wrongly dropped would be worse than one that
//! still queues.
//!
//! A suite's `rerun` has `--exact`, which only a full test path matches, so [`for_exact`] keeps it
//! only when every filter is one (#3846).

use std::path::Path;

/// One test the worktree holds: the module path (file path pieces) and the fn name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    pub path: Vec<String>,
    pub name: String,
    /// The name libtest gives the test, read from the file path and the inline `mod`s. A best
    /// guess: `#[path]` and macros are not followed.
    pub full: String,
}

/// What the worktree can name.
#[derive(Clone, Debug, Default)]
pub struct Universe {
    pub tests: Vec<Known>,
    /// Exit script ids (`s2278`).
    pub scripts: Vec<String>,
}

/// How the filters of one call split.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    /// Filters that match a test (or are flags); they go to the cargo suites.
    pub cargo: Vec<String>,
    /// Exit script ids: never cargo filters.
    pub exits: Vec<String>,
    /// Filters that match nothing, with the nearest known names.
    pub unknown: Vec<(String, Vec<String>)>,
}

impl Resolved {
    /// Nothing is left to run.
    pub fn nothing_to_run(&self) -> bool {
        self.cargo.is_empty()
    }

    /// Filters the call drops, in words.
    pub fn dropped_text(&self) -> String {
        let mut v: Vec<String> = vec![];
        for e in &self.exits {
            v.push(format!(
                "`{e}` is an exit script id, not a test filter: a check runs the exit scripts your \
                 change adds or edits by itself, and `scripts/exit/{e}.sh` is run by the test step"
            ));
        }
        for (f, near) in &self.unknown {
            if near.is_empty() {
                v.push(format!("`{f}` matches no test"));
            } else {
                v.push(format!(
                    "`{f}` matches no test; nearest: {}",
                    near.iter()
                        .map(|n| format!("`{n}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        v.join("\n")
    }
}

fn is_script_id(f: &str) -> bool {
    f.len() > 1 && f.starts_with('s') && f[1..].chars().all(|c| c.is_ascii_digit())
}

fn skip_dir(name: &str) -> bool {
    matches!(
        name,
        "target" | ".git" | "node_modules" | ".build" | ".claude" | "worktrees"
    )
}

fn walk(dir: &Path, root: &Path, out: &mut Universe, depth: usize) {
    if depth > 12 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let fname = e.file_name().to_string_lossy().to_string();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if !skip_dir(&fname) {
                walk(&p, root, out, depth + 1);
            }
        } else if fname.ends_with(".rs") {
            if let Ok(text) = std::fs::read_to_string(&p) {
                let rel = p.strip_prefix(root).unwrap_or(&p);
                scan_file(&rel.to_string_lossy(), &text, &mut out.tests);
            }
        }
    }
}

/// The module path a source file gives its tests: `crates/daemon/tests/it/foo.rs` is
/// `crates, daemon, tests, it, foo`; `lib.rs`, `main.rs` and `mod.rs` add nothing.
fn path_of(rel: &str) -> Vec<String> {
    let mut v: Vec<String> = rel
        .trim_end_matches(".rs")
        .split('/')
        .map(str::to_string)
        .collect();
    if matches!(v.last().map(String::as_str), Some("lib" | "main" | "mod")) {
        v.pop();
    }
    v
}

/// The module path a file's tests have inside their test binary: what follows `src/` (less `bin/`),
/// or what follows the target's own name under `tests/`.
fn modules_of(path: &[String]) -> Vec<String> {
    let Some(at) = path.iter().rposition(|p| p == "src" || p == "tests") else {
        return path.to_vec();
    };
    let skip = match (path[at].as_str(), path.get(at + 1).map(String::as_str)) {
        ("tests", _) => 1,
        (_, Some("bin")) => 2,
        _ => 0,
    };
    path.iter().skip(at + 1 + skip).cloned().collect()
}

/// The name of the inline module a line opens (`mod tests {`).
fn opens_mod(t: &str) -> Option<&str> {
    let t = t.strip_suffix('{')?.trim_end();
    let (vis, name) = t.rsplit_once("mod ")?;
    let vis = vis.trim();
    let is_vis = vis.is_empty() || vis == "pub" || (vis.starts_with("pub(") && vis.ends_with(')'));
    let ident = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    (is_vis && ident).then_some(name)
}

/// The `#[test]` fns of one file.
pub fn scan_file(rel: &str, text: &str, out: &mut Vec<Known>) {
    let path = path_of(rel);
    let outer = modules_of(&path);
    // The open inline modules, each with its indent: rustfmt closes one at the same indent.
    let mut mods: Vec<(usize, String)> = vec![];
    let mut pending = false;
    for line in text.lines() {
        let t = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some(m) = opens_mod(t) {
            mods.retain(|(i, _)| *i < indent);
            mods.push((indent, m.to_string()));
        } else if t == "}" && mods.last().is_some_and(|(i, _)| *i == indent) {
            mods.pop();
        }
        let is_attr = t.starts_with("#[test") || t.starts_with("#[tokio::test");
        if is_attr {
            pending = true;
        }
        if pending {
            if let Some(at) = t.find("fn ") {
                let name: String = t[at + 3..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    let full = outer
                        .iter()
                        .chain(mods.iter().map(|(_, m)| m))
                        .chain([&name])
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join("::");
                    out.push(Known {
                        path: path.clone(),
                        name,
                        full,
                    });
                    pending = false;
                    continue;
                }
            }
            if !(is_attr || t.starts_with("#[") || t.starts_with("//") || t.is_empty()) {
                pending = false;
            }
        }
    }
}

/// Everything the worktree at `root` can name.
pub fn universe(root: &Path) -> Universe {
    let mut u = Universe::default();
    walk(root, root, &mut u, 0);
    if let Ok(rd) = std::fs::read_dir(root.join("scripts/exit")) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if let Some(id) = n.strip_suffix(".sh") {
                if is_script_id(id.split('-').next().unwrap_or(id)) {
                    u.scripts.push(id.to_string());
                }
            }
        }
    }
    u
}

/// Does `filter` (a cargo name filter) match some known test? Loose: a plain word matches a test
/// name or any module of its path; a `a::b` path matches when its last part is in the fn name and
/// each earlier part is in a module of the path (or is `tests`).
fn matches_known(filter: &str, k: &Known) -> bool {
    if k.full.contains(filter) {
        return true;
    }
    let module_only = filter.ends_with("::");
    let f = filter.trim_end_matches("::");
    if f.is_empty() {
        return true;
    }
    let parts: Vec<&str> = f.split("::").collect();
    let in_path = |p: &str| p == "tests" || k.path.iter().any(|m| m.contains(p));
    if module_only {
        return parts.iter().all(|p| in_path(p));
    }
    let (last, before) = parts.split_last().unwrap_or((&f, &[]));
    if before.is_empty() {
        return k.name.contains(last) || in_path(last);
    }
    k.name.contains(last) && before.iter().all(|p| in_path(p))
}

fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let c = (prev[j] + usize::from(ca != cb))
                .min(prev[j + 1] + 1)
                .min(cur[j] + 1);
            cur.push(c);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Up to three known test names nearest to `filter`.
pub fn nearest(filter: &str, u: &Universe) -> Vec<String> {
    let word = filter.trim_end_matches("::");
    let word = word.rsplit("::").next().unwrap_or(word);
    if word.is_empty() {
        return vec![];
    }
    let limit = (word.chars().count() / 2).max(3);
    let mut scored: Vec<(usize, String)> = vec![];
    for k in &u.tests {
        let d = if k.name.contains(word) || word.contains(&k.name) {
            0
        } else {
            distance(word, &k.name)
        };
        if d <= limit {
            scored.push((d, k.name.clone()));
        }
    }
    scored.sort();
    scored.dedup_by(|a, b| a.1 == b.1);
    scored.into_iter().take(3).map(|(_, n)| n).collect()
}

/// A filter that is in no full name is also run as the tests it loosely matches, up to this many.
const MAX_EXPANDED: usize = 100;

/// What to pass a `rerun` command that has `--exact`: whether to keep the flag, and the filters.
/// It stays only when every filter is a full test path, so an exact request does not widen.
/// Without it libtest matches by substring; a filter that is a substring of no full name
/// (`jobs::foo` for `jobs::tests::foo`) also gets the full names it matches. The filter itself is
/// always passed, so a full name guessed wrongly loses nothing.
pub fn for_exact(filters: &[String], u: &Universe) -> (bool, Vec<String>) {
    let exact = filters
        .iter()
        .filter(|f| !f.starts_with('-'))
        .all(|f| u.tests.iter().any(|k| k.full == *f));
    if exact {
        return (true, filters.to_vec());
    }
    let mut out = filters.to_vec();
    for f in filters.iter().filter(|f| !f.starts_with('-')) {
        if u.tests.iter().any(|k| k.full.contains(f.as_str())) {
            continue;
        }
        let mut names: Vec<String> = u
            .tests
            .iter()
            .filter(|k| matches_known(f, k))
            .map(|k| k.full.clone())
            .collect();
        names.sort();
        names.dedup();
        if names.len() <= MAX_EXPANDED {
            out.extend(names);
        }
    }
    (false, out)
}

/// Split `filters` by what they name. A flag (`--exact`) passes through to cargo.
pub fn resolve(filters: &[String], u: &Universe) -> Resolved {
    let mut r = Resolved::default();
    for f in filters {
        if f.starts_with('-') {
            r.cargo.push(f.clone());
        } else if is_script_id(f) {
            r.exits.push(f.clone());
        } else if u.tests.iter().any(|k| matches_known(f, k)) {
            r.cargo.push(f.clone());
        } else {
            r.unknown.push((f.clone(), nearest(f, u)));
        }
    }
    r
}

/// How many known tests the filters match, for the reply ("your filters match 3 known tests").
pub fn count_matching(filters: &[String], u: &Universe) -> usize {
    u.tests
        .iter()
        .filter(|k| {
            filters
                .iter()
                .any(|f| !f.starts_with('-') && matches_known(f, k))
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> Universe {
        let mut u = Universe::default();
        scan_file(
            "crates/daemon/src/jobs.rs",
            "#[cfg(test)]\nmod t {\n    #[test]\n    fn foo_bar() {}\n\n    #[test]\n    #[inline]\n    fn other_one() {}\n}\n",
            &mut u.tests,
        );
        scan_file(
            "crates/daemon/tests/it/narrow.rs",
            "#[test]\nfn it_narrows() {}\n",
            &mut u.tests,
        );
        u
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_known_name_goes_to_cargo() {
        let r = resolve(&s(&["foo_bar"]), &world());
        assert_eq!(r.cargo, s(&["foo_bar"]));
        assert!(r.unknown.is_empty() && r.exits.is_empty());
    }

    #[test]
    fn a_test_added_in_the_diff_is_known_because_the_worktree_holds_it() {
        let mut u = world();
        scan_file(
            "crates/daemon/src/new.rs",
            "#[test]\nfn brand_new_case() {}\n",
            &mut u.tests,
        );
        assert_eq!(resolve(&s(&["brand_new"]), &u).cargo, s(&["brand_new"]));
    }

    #[test]
    fn an_exit_script_id_is_never_a_cargo_filter() {
        let r = resolve(&s(&["s2278"]), &world());
        assert!(r.cargo.is_empty());
        assert_eq!(r.exits, s(&["s2278"]));
        assert!(r.nothing_to_run());
    }

    #[test]
    fn a_typo_is_unknown_with_the_nearest_name() {
        let r = resolve(&s(&["foo_baz"]), &world());
        assert!(r.cargo.is_empty());
        assert_eq!(r.unknown.len(), 1);
        assert_eq!(r.unknown[0].1, s(&["foo_bar"]));
        assert!(r
            .dropped_text()
            .contains("matches no test; nearest: `foo_bar`"));
    }

    #[test]
    fn module_paths_and_it_modules_match() {
        let u = world();
        assert_eq!(resolve(&s(&["narrow::"]), &u).cargo.len(), 1);
        assert_eq!(resolve(&s(&["jobs::foo_bar"]), &u).cargo.len(), 1);
        assert_eq!(resolve(&s(&["nosuchmod::"]), &u).unknown.len(), 1);
    }

    #[test]
    fn exact_stays_only_for_full_paths() {
        let u = world();
        for full in ["jobs::t::foo_bar", "narrow::it_narrows"] {
            assert_eq!(for_exact(&s(&[full]), &u), (true, s(&[full])));
        }
        for part in ["foo_bar", "jobs::", "t::foo_bar"] {
            assert_eq!(for_exact(&s(&[part]), &u), (false, s(&[part])));
        }
        assert_eq!(
            for_exact(&s(&["jobs::foo_bar"]), &u),
            (false, s(&["jobs::foo_bar", "jobs::t::foo_bar"]))
        );
    }

    #[test]
    fn mixed_filters_keep_what_matches_and_name_the_rest() {
        let r = resolve(&s(&["foo_bar", "s0001", "no_such_test"]), &world());
        assert_eq!(r.cargo, s(&["foo_bar"]));
        assert_eq!(r.exits, s(&["s0001"]));
        assert_eq!(r.unknown.len(), 1);
        assert!(!r.nothing_to_run());
        assert_eq!(count_matching(&r.cargo, &world()), 1);
    }
}
