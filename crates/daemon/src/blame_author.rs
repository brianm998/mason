// SPDX-License-Identifier: GPL-3.0-or-later

//! The `blame-by-author` rung: a red whose every failing test was added by exactly one member of
//! the batch is that member's, and no run is needed to say so. A test the base has whose lines
//! exactly one member changes makes that member a *suspect*, which one run without the suspects
//! has to prove (`landing`), for another member may have broken what the test checks.
//!
//! A test name from a run (`contract_token::tests::every_production_contract_server_sets_a_token`)
//! is matched to a `fn` of that last name that a member's diff adds to a Rust file whose module
//! path begins the test's, and that the base does not define in any such file. Anything less
//! exact (a file two members touch, a name two members add, a test two members edit, a test
//! whose definition no diff adds or edits) gives no answer, and the ladder goes on to its other
//! rungs.

use std::collections::BTreeMap;

/// What one member's diff against the batch base changes in Rust files.
#[derive(Clone, Debug, Default)]
pub(crate) struct MemberDiff {
    pub id: u64,
    /// Every Rust file the diff touches, each with the lines it adds (without the `+`).
    pub files: BTreeMap<String, Vec<String>>,
    /// Every file (of any kind) the diff creates: absent from the batch base.
    pub added: Vec<String>,
    /// Where the diff changes each Rust file it does not create.
    pub hunks: Vec<FileHunks>,
}

/// The hunks of one file of a `git diff -U0`, by the lines of the old side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileHunks {
    /// The file's path on the old side.
    pub old: String,
    /// (first old line, old line count); a count of 0 inserts after that line.
    pub lines: Vec<(u32, u32)>,
}

/// Whose a red is: the members that added failing tests, which needs no run, and those that
/// edited failing tests the base has, which one run has to prove.
#[derive(Clone, Debug, Default)]
pub(crate) struct Attribution {
    pub authored: BTreeMap<u64, Vec<Authored>>,
    pub suspected: BTreeMap<u64, Vec<Authored>>,
}

/// A failing test and the file of the member's diff that defines it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Authored {
    pub suite: String,
    pub test: String,
    pub file: String,
}

/// The Rust files of a `git diff -U0` and the lines each adds. Files the diff deletes are left
/// out, as is everything that is not a `.rs` file.
pub(crate) fn parse_diff(diff: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if line.starts_with("diff --git") {
            current = None;
        } else if let Some(path) = line.strip_prefix("+++ ") {
            current = path
                .strip_prefix("b/")
                .filter(|p| p.ends_with(".rs"))
                .map(|p| {
                    out.entry(p.to_string()).or_default();
                    p.to_string()
                });
        } else if line.starts_with("--- ") {
        } else if let (Some(file), Some(added)) = (&current, line.strip_prefix('+')) {
            out.entry(file.clone()).or_default().push(added.to_string());
        }
    }
    out
}

/// The paths a `git diff` creates (`--- /dev/null`), of any kind.
pub(crate) fn added_files(diff: &str) -> Vec<String> {
    let mut out = vec![];
    let mut from_null = false;
    for line in diff.lines() {
        if line.starts_with("diff --git") {
            from_null = false;
        } else if let Some(old) = line.strip_prefix("--- ") {
            from_null = old == "/dev/null";
        } else if let (true, Some(path)) = (from_null, line.strip_prefix("+++ b/")) {
            out.push(path.to_string());
            from_null = false;
        }
    }
    out
}

/// The changed old-side lines of each Rust file of a `git diff -U0` that existed before it.
pub(crate) fn parse_hunks(diff: &str) -> Vec<FileHunks> {
    let mut out: Vec<FileHunks> = vec![];
    // Between a file's `diff --git` and its first hunk, `--- ` names the old side; after it,
    // such a line is a removed `-- `.
    let mut in_header = false;
    let mut current = false;
    for line in diff.lines() {
        if line.starts_with("diff --git") {
            in_header = true;
            current = false;
        } else if let (true, Some(old)) = (in_header, line.strip_prefix("--- ")) {
            if let Some(old) = old.strip_prefix("a/").filter(|p| p.ends_with(".rs")) {
                out.push(FileHunks {
                    old: old.to_string(),
                    lines: vec![],
                });
                current = true;
            }
        } else if let Some(range) = line.strip_prefix("@@ -") {
            in_header = false;
            let old = range.split(' ').next().unwrap_or_default();
            let (start, count) = old.split_once(',').unwrap_or((old, "1"));
            if let (true, Some(file), Ok(start), Ok(count)) =
                (current, out.last_mut(), start.parse(), count.parse())
            {
                file.lines.push((start, count));
            }
        }
    }
    out
}

/// Do `hunks` change or remove lines of a function `name` of `source`, its attributes included,
/// or insert lines inside it?
pub(crate) fn edits(source: &str, name: &str, hunks: &[(u32, u32)]) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    crate::affected::fn_spans(source)
        .into_iter()
        .filter(|(n, _, _)| n == name)
        .any(|(_, mut first, last)| {
            while first > 1
                && lines
                    .get(first as usize - 2)
                    .is_some_and(|l| l.trim_start().starts_with("#["))
            {
                first -= 1;
            }
            hunks.iter().any(|&(at, count)| match count {
                0 => first <= at && at < last,
                _ => at <= last && at + count > first,
            })
        })
}

/// Does `line` define a function called `name` (`fn name(`, `async fn name<T>(`)?
pub(crate) fn defines(line: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let needle = format!("fn {name}");
    let mut from = 0;
    while let Some(i) = line[from..].find(&needle) {
        let at = from + i;
        let before_ok = line[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let rest = &line[at + needle.len()..];
        let after_ok =
            rest.starts_with([' ', '\t', '(', '<']) && rest.trim_start().starts_with(['(', '<']);
        if before_ok && after_ok {
            return true;
        }
        from = at + needle.len();
    }
    false
}

/// The module path a Rust file gives its tests, from where cargo builds it: `src/a/b.rs` is
/// `a::b`, `src/a/mod.rs` is `a`, `src/lib.rs` is the crate root, `tests/it/a.rs` (a module of
/// the `it` binary) is `a`, and `tests/x.rs` (a binary of its own) is the root. `None` for a
/// file this cannot place.
pub(crate) fn module_path(file: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = file.split('/').collect();
    let stem = |p: &[&str]| -> Option<Vec<String>> {
        let (last, dirs) = p.split_last()?;
        let last = last.strip_suffix(".rs")?;
        let mut out: Vec<String> = dirs.iter().map(|s| s.to_string()).collect();
        if !matches!(last, "lib" | "main" | "mod") {
            out.push(last.to_string());
        }
        Some(out)
    };
    if let Some(i) = parts.iter().rposition(|p| *p == "tests") {
        let rest = &parts[i + 1..];
        return match rest {
            // `tests/x.rs`: a binary named x, whose tests have no module prefix.
            [one] if one.ends_with(".rs") => Some(vec![]),
            // `tests/x/…`: the binary x, then its modules.
            [_, tail @ ..] if !tail.is_empty() => stem(tail),
            _ => None,
        };
    }
    let i = parts.iter().rposition(|p| *p == "src")?;
    match &parts[i + 1..] {
        // `src/bin/x.rs` and `src/bin/x/…`: a binary of its own.
        ["bin", one] if one.ends_with(".rs") => Some(vec![]),
        ["bin", _, tail @ ..] if !tail.is_empty() => stem(tail),
        [] => None,
        rest => stem(rest),
    }
}

/// Does a test with module path `path` (every `::` segment but the function's own) live in
/// `file`: does the file's module path begin it?
fn lives_in(file: &str, path: &[&str]) -> bool {
    module_path(file)
        .is_some_and(|m| path.len() >= m.len() && m.iter().zip(path).all(|(a, b)| a == b))
}

/// The members that a red whose failing tests are `failing` (suite, test names) belongs to, with
/// the tests of each; `None` unless every test has exactly one author or one suspect.
/// `base_defs(name)` lists the Rust files that define a function `name` at the batch base, and
/// `old_source(member, path)` is a file as it was where that member's diff starts.
pub(crate) fn attribute(
    failing: &BTreeMap<String, Vec<String>>,
    diffs: &[MemberDiff],
    base_defs: &dyn Fn(&str) -> Vec<String>,
    old_source: &dyn Fn(u64, &str) -> Option<String>,
) -> Option<Attribution> {
    let mut out = Attribution::default();
    let mut any = false;
    for (suite, tests) in failing {
        if tests.is_empty() {
            return None;
        }
        for test in tests {
            any = true;
            // A new exit script (`s2817`, or `s2817 (over 900 s)`): its author is the one member
            // whose diff creates `scripts/exit/<id>.sh`. The base has no such file, so no run at
            // the base can say anything about it. Two members creating it: nobody is singled out.
            let id = crate::suites::exit_id(test);
            if crate::suites::is_script_id(id) {
                let path = format!("scripts/exit/{id}.sh");
                let authors: Vec<u64> = diffs
                    .iter()
                    .filter(|m| m.added.contains(&path))
                    .map(|m| m.id)
                    .collect();
                let [author] = authors.as_slice() else {
                    return None;
                };
                out.authored.entry(*author).or_default().push(Authored {
                    suite: suite.clone(),
                    test: test.clone(),
                    file: path,
                });
                continue;
            }
            let segments: Vec<&str> = test.split("::").collect();
            let (name, path) = segments.split_last()?;
            // A name that is not a plain identifier is no libtest function (a doc test, a
            // script id, a name with spaces).
            if name.is_empty()
                || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
                || path.iter().any(|s| s.is_empty())
            {
                return None;
            }
            let in_base: Vec<String> = base_defs(name)
                .into_iter()
                .filter(|f| lives_in(f, path))
                .collect();
            if !in_base.is_empty() {
                // The members whose hunks fall on the test, with the file.
                let mut editors: Vec<(u64, &str)> = vec![];
                for m in diffs {
                    let file = m.hunks.iter().find(|h| {
                        in_base.contains(&h.old)
                            && old_source(m.id, &h.old).is_some_and(|s| edits(&s, name, &h.lines))
                    });
                    editors.extend(file.map(|h| (m.id, h.old.as_str())));
                }
                let [(id, file)] = editors.as_slice() else {
                    return None;
                };
                out.suspected.entry(*id).or_default().push(Authored {
                    suite: suite.clone(),
                    test: test.clone(),
                    file: (*file).to_string(),
                });
                continue;
            }
            // The members whose diff adds the function to a file the test lives in.
            let mut authors: Vec<(u64, &str)> = vec![];
            for m in diffs {
                for (file, added) in &m.files {
                    if lives_in(file, path) && added.iter().any(|l| defines(l, name)) {
                        authors.push((m.id, file));
                    }
                }
            }
            let [(id, file)] = authors.as_slice() else {
                return None;
            };
            // Another member that changes the same file shares the test: nobody is singled out.
            if diffs
                .iter()
                .any(|m| m.id != *id && m.files.contains_key(*file))
            {
                return None;
            }
            out.authored.entry(*id).or_default().push(Authored {
                suite: suite.clone(),
                test: test.clone(),
                file: (*file).to_string(),
            });
        }
    }
    any.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(file: &str, added: &[&str]) -> BTreeMap<String, Vec<String>> {
        let text = format!(
            "diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n@@ -0,0 +1 @@\n{}\n",
            added
                .iter()
                .map(|l| format!("+{l}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        parse_diff(&text)
    }

    fn member(id: u64, file: &str, added: &[&str]) -> MemberDiff {
        MemberDiff {
            id,
            files: diff(file, added),
            ..Default::default()
        }
    }

    fn red(tests: &[&str]) -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([(
            "cargo-workspace".to_string(),
            tests.iter().map(|t| t.to_string()).collect(),
        )])
    }

    fn none(_: &str) -> Vec<String> {
        vec![]
    }

    fn unread(_: u64, _: &str) -> Option<String> {
        None
    }

    const OLD: &str = "a::tests::old_one";
    const OLD_FILE: &str = "crates/daemon/src/a.rs";
    /// `old_one` is lines 3 to 6, its attribute included.
    const OLD_SOURCE: &str =
        "mod tests {\n\n    #[test]\n    fn old_one() {\n        assert!(true);\n    }\n\n    fn other() {}\n}\n";

    fn editor(id: u64, hunk: &str) -> MemberDiff {
        let text = format!(
            "diff --git a/{OLD_FILE} b/{OLD_FILE}\n--- a/{OLD_FILE}\n+++ b/{OLD_FILE}\n{hunk}\n"
        );
        MemberDiff {
            id,
            files: parse_diff(&text),
            hunks: parse_hunks(&text),
            ..Default::default()
        }
    }

    fn on_old(diffs: &[MemberDiff]) -> Option<Attribution> {
        attribute(
            &red(&[OLD]),
            diffs,
            &|_| vec![OLD_FILE.to_string()],
            &|_, _| Some(OLD_SOURCE.to_string()),
        )
    }

    #[test]
    fn a_member_that_edits_an_existing_test_is_its_suspect() {
        // A changed line, a removed one, an insertion inside, and a changed attribute.
        for hunk in [
            "@@ -5 +5 @@\n-        assert!(true);\n+        assert!(false);",
            "@@ -5 +4,0 @@\n-        assert!(true);",
            "@@ -4,0 +5 @@\n+        let x = 1;",
            "@@ -3 +3 @@\n-    #[test]\n+    #[ignore]",
        ] {
            let got = on_old(&[editor(7, hunk), editor(8, "@@ -8 +8 @@\n+fn other() {}")])
                .unwrap_or_else(|| panic!("{hunk}"));
            assert!(got.authored.is_empty(), "{hunk}");
            assert_eq!(got.suspected.keys().copied().collect::<Vec<_>>(), [7]);
            assert_eq!(got.suspected[&7][0].file, OLD_FILE);
        }
    }

    #[test]
    fn an_edit_elsewhere_in_the_file_names_nobody() {
        for hunk in [
            "@@ -1 +1 @@\n-mod tests {\n+mod tests { // x",
            "@@ -2,0 +3 @@\n+    // before",
            "@@ -6,0 +7,2 @@\n+    #[test]\n+    fn new_one() {}",
            "@@ -8 +8 @@\n-    fn other() {}\n+    fn other() { }",
        ] {
            assert!(on_old(&[editor(7, hunk)]).is_none(), "{hunk}");
        }
    }

    #[test]
    fn two_members_editing_one_test_name_nobody() {
        let hunk = "@@ -5 +5 @@\n+        assert!(false);";
        assert!(on_old(&[editor(7, hunk)]).is_some());
        assert!(on_old(&[editor(7, hunk), editor(8, hunk)]).is_none());
    }

    const NEW: &str = "contract_token::tests::every_production_contract_server_sets_a_token";
    const NEW_FN: &str = "fn every_production_contract_server_sets_a_token() {";
    const FILE: &str = "crates/daemon/src/contract_token.rs";

    #[test]
    fn a_function_is_defined_by_its_whole_name() {
        assert!(defines("    fn every_one() {", "every_one"));
        assert!(defines("pub async fn every_one<T>(x: T) {", "every_one"));
        assert!(!defines("fn every_one_of() {", "every_one"));
        assert!(!defines("fn not_every_one() {", "every_one"));
        assert!(!defines("let every_one = 1; // fn every_one", "every_one"));
        assert!(!defines("fn every_one;", "every_one"));
    }

    #[test]
    fn a_diff_is_read_per_rust_file() {
        let d = parse_diff(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1,2 @@\n+fn x() {}\n-old\n+// c\n\
diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n+fn y() {}\n\
diff --git a/c.rs b/c.rs\n--- a/c.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n",
        );
        assert_eq!(d.len(), 1);
        assert_eq!(d["a.rs"], ["fn x() {}", "// c"]);
    }

    #[test]
    fn module_paths_follow_cargos_layout() {
        let p = |f: &str| module_path(f).map(|m| m.join("::"));
        assert_eq!(p(FILE).as_deref(), Some("contract_token"));
        assert_eq!(p("crates/d/src/a/b.rs").as_deref(), Some("a::b"));
        assert_eq!(p("crates/d/src/a/mod.rs").as_deref(), Some("a"));
        assert_eq!(p("crates/d/src/lib.rs").as_deref(), Some(""));
        assert_eq!(
            p("crates/d/tests/it/landing_x.rs").as_deref(),
            Some("landing_x")
        );
        assert_eq!(p("crates/d/tests/it/main.rs").as_deref(), Some(""));
        assert_eq!(p("crates/d/tests/holds.rs").as_deref(), Some(""));
        assert_eq!(p("crates/d/src/bin/tool.rs").as_deref(), Some(""));
        assert_eq!(p("build.rs"), None);
        assert_eq!(p("README.md"), None);
    }

    #[test]
    fn a_test_one_member_adds_is_that_members() {
        let diffs = [
            member(2379, FILE, &[NEW_FN]),
            member(2380, "crates/daemon/src/other.rs", &["fn unrelated() {}"]),
        ];
        let got = attribute(&red(&[NEW]), &diffs, &none, &unread).unwrap();
        assert_eq!(got.authored.len(), 1);
        assert_eq!(got.authored[&2379][0].file, FILE);
        assert_eq!(got.authored[&2379][0].test, NEW);
    }

    #[test]
    fn a_test_the_base_already_has_is_nobodys() {
        let diffs = [member(1, FILE, &[NEW_FN])];
        let base = |n: &str| {
            if n == "every_production_contract_server_sets_a_token" {
                vec![FILE.to_string()]
            } else {
                vec![]
            }
        };
        assert!(attribute(&red(&[NEW]), &diffs, &base, &unread).is_none());
        // The same name in an unrelated module of the base says nothing about this one.
        let elsewhere = |_: &str| vec!["crates/daemon/src/other.rs".to_string()];
        assert!(attribute(&red(&[NEW]), &diffs, &elsewhere, &unread).is_some());
    }

    #[test]
    fn two_members_on_one_test_are_nobodys() {
        // Both add it.
        let both = [
            member(1, FILE, &[NEW_FN]),
            member(2, "crates/daemon/src/contract_token/mod.rs", &[NEW_FN]),
        ];
        assert!(attribute(&red(&[NEW]), &both, &none, &unread).is_none());
        // One adds it, the other changes the same file.
        let touch = [
            member(1, FILE, &[NEW_FN]),
            member(2, FILE, &["const X: u8 = 1;"]),
        ];
        assert!(attribute(&red(&[NEW]), &touch, &none, &unread).is_none());
    }

    #[test]
    fn every_failing_test_needs_an_author() {
        let diffs = [member(1, FILE, &["fn a_new_one() {"])];
        let both = red(&[
            "contract_token::tests::a_new_one",
            "contract_token::tests::an_old_one",
        ]);
        assert!(attribute(&both, &diffs, &none, &unread).is_none());
        // A module the file does not give, a doc test, a script id and nothing at all.
        for t in [
            "other::tests::a_new_one",
            "src/a.rs - a (line 3)",
            "s2802",
            "",
        ] {
            assert!(
                attribute(&red(&[t]), &diffs, &none, &unread).is_none(),
                "{t:?}"
            );
        }
        assert!(attribute(&BTreeMap::new(), &diffs, &none, &unread).is_none());
        assert!(attribute(
            &BTreeMap::from([("s".to_string(), vec![])]),
            &diffs,
            &none,
            &unread
        )
        .is_none());
    }

    fn adds_script(id: u64, script: &str) -> MemberDiff {
        let text = format!(
            "diff --git a/scripts/exit/{script}.sh b/scripts/exit/{script}.sh\nnew file mode 100755\n--- /dev/null\n+++ b/scripts/exit/{script}.sh\n@@ -0,0 +1 @@\n+echo hi\n"
        );
        MemberDiff {
            id,
            added: added_files(&text),
            ..Default::default()
        }
    }

    fn script_red(names: &[&str]) -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([(
            "exit-scripts-landing".to_string(),
            names.iter().map(|t| t.to_string()).collect(),
        )])
    }

    #[test]
    fn a_new_exit_script_is_the_members_who_creates_it() {
        let diffs = [
            adds_script(2420, "s2817"),
            member(2881, FILE, &["fn x() {"]),
        ];
        let got = attribute(&script_red(&["s2817"]), &diffs, &none, &unread).unwrap();
        assert_eq!(got.authored.keys().copied().collect::<Vec<_>>(), [2420]);
        assert_eq!(got.authored[&2420][0].file, "scripts/exit/s2817.sh");
        // The runner's longer name for the same script.
        assert!(attribute(&script_red(&["s2817 (over 900 s)"]), &diffs, &none, &unread).is_some());
    }

    #[test]
    fn an_exit_script_nobody_or_two_members_create_is_nobodys() {
        let diffs = [adds_script(1, "s2817")];
        assert!(attribute(&script_red(&["s2818"]), &diffs, &none, &unread).is_none());
        let two = [adds_script(1, "s2817"), adds_script(2, "s2817")];
        assert!(attribute(&script_red(&["s2817"]), &two, &none, &unread).is_none());
    }

    #[test]
    fn only_created_files_count_as_added() {
        let d = "diff --git a/a.sh b/a.sh\n--- a/a.sh\n+++ b/a.sh\n@@ -1 +1 @@\n+x\n\
diff --git a/b.sh b/b.sh\nnew file mode 100644\n--- /dev/null\n+++ b/b.sh\n@@ -0,0 +1 @@\n+y\n\
diff --git a/c.sh b/c.sh\n--- a/c.sh\n+++ /dev/null\n@@ -1 +0,0 @@\n-z\n";
        assert_eq!(added_files(d), vec!["b.sh".to_string()]);
    }

    #[test]
    fn tests_of_two_members_go_to_each() {
        let diffs = [
            member(1, "crates/daemon/src/a.rs", &["fn one() {"]),
            member(2, "crates/daemon/src/b.rs", &["fn two() {"]),
        ];
        let got = attribute(&red(&["a::tests::one", "b::two"]), &diffs, &none, &unread).unwrap();
        assert_eq!(got.authored.keys().copied().collect::<Vec<_>>(), [1, 2]);
    }
}
