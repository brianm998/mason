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
//!
//! A Swift (XCTest) or Kotlin (JUnit) name (`Suite.testX`, `Target.Suite/testX`, `-[Suite testX]`,
//! `Class > name()`) is matched only to a test that a member *adds*: its `func`/`fun` line is in
//! one member's diff, inside the class `Suite` of a file nobody else touches, and the base has no
//! such method in that class. A test the base has gives no answer: nothing here can tell where a
//! Swift or Kotlin body ends well enough to say who edited it.

use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};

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
    added_lines(diff, &[".rs"])
}

/// [`parse_diff`] for the Swift and Kotlin files.
pub(crate) fn parse_foreign(diff: &str) -> BTreeMap<String, Vec<String>> {
    added_lines(diff, &[".swift", ".kt"])
}

fn added_lines(diff: &str, kinds: &[&str]) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if line.starts_with("diff --git") {
            current = None;
        } else if let Some(path) = line.strip_prefix("+++ ") {
            current = path
                .strip_prefix("b/")
                .filter(|p| kinds.iter().any(|k| p.ends_with(k)))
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

/// The class and method of a Swift or Kotlin test name; `None` for any other name, a Rust or
/// pytest path (`a::b`) among them.
fn foreign_name(test: &str) -> Option<(&str, &str)> {
    if test.contains("::") {
        return None;
    }
    let ident = |s: &str| {
        !s.is_empty()
            && !s.starts_with(|c: char| c.is_ascii_digit())
            && s.chars().all(|c| c.is_alphanumeric() || c == '_')
    };
    let (class, method) = if let Some(objc) = test.strip_prefix("-[") {
        objc.strip_suffix(']')?.split_once(' ')?
    } else if let Some((class, method)) = test.split_once(" > ") {
        (class, method)
    } else if let Some((class, method)) = test.split_once('/') {
        (class, method)
    } else {
        // A Kotlin name in backticks may hold spaces and dots: the method starts after the
        // last dot before the first space.
        let words = test.find(' ').unwrap_or(test.len());
        let dot = test[..words].rfind('.')?;
        (&test[..dot], &test[dot + 1..])
    };
    let class = class.rsplit('.').next()?;
    let method = method.strip_suffix("()").unwrap_or(method);
    let plain = !method.is_empty()
        && !method.contains(['(', ')', '[', ']', '`', '/', '>'])
        && method.trim() == method;
    (ident(class) && plain).then_some((class, method))
}

/// The failing tests split into the Swift and Kotlin ones and the rest.
pub(crate) fn split_foreign(
    failing: &BTreeMap<String, Vec<String>>,
) -> (BTreeMap<String, Vec<String>>, BTreeMap<String, Vec<String>>) {
    let mut foreign: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut rest: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (suite, tests) in failing {
        for test in tests {
            let into = if foreign_name(test).is_some() {
                &mut foreign
            } else {
                &mut rest
            };
            into.entry(suite.clone()).or_default().push(test.clone());
        }
        if tests.is_empty() {
            rest.entry(suite.clone()).or_default();
        }
    }
    (foreign, rest)
}

/// Does `line` declare the Swift `func` or Kotlin `fun` called `method`?
fn declares_method(line: &str, method: &str) -> bool {
    let line = line.trim_start();
    if line.starts_with("//") || line.starts_with('*') || line.starts_with("/*") {
        return false;
    }
    ["func ", "fun "].iter().any(|key| {
        line.match_indices(key).any(|(at, _)| {
            let own_word = !line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            let rest = line[at + key.len()..].trim_start();
            let after = match rest.strip_prefix('`') {
                Some(r) => r.strip_prefix(method).and_then(|r| r.strip_prefix('`')),
                None => rest.strip_prefix(method),
            };
            own_word && after.is_some_and(|r| r.trim_start().starts_with(['(', '<']))
        })
    })
}

/// The name of the type a line declares or extends.
fn type_name(line: &str) -> Option<&str> {
    const KEYS: [&str; 7] = [
        "class",
        "extension",
        "struct",
        "enum",
        "actor",
        "object",
        "interface",
    ];
    let line = line.trim_start();
    if line.starts_with("//") || line.starts_with('*') || line.starts_with("/*") {
        return None;
    }
    let mut words = line
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty());
    words.find(|w| KEYS.contains(w))?;
    // `class func`, `class var`: a member of a type, not a type.
    words
        .next()
        .filter(|n| !["func", "fun", "var", "let", "val", "class"].contains(n))
}

/// Does `source` hold a method `method` directly inside the type `class` (the nearest
/// declaration above it that is indented less)?
pub(crate) fn declares(source: &str, class: &str, method: &str) -> bool {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let lines: Vec<&str> = source.lines().collect();
    lines.iter().enumerate().any(|(i, line)| {
        declares_method(line, method)
            && lines[..i]
                .iter()
                .rev()
                .filter(|l| indent(l) < indent(line))
                .find_map(|l| type_name(l))
                == Some(class)
    })
}

/// The members that added every Swift or Kotlin test of `failing`. `members` is each one's
/// Swift and Kotlin diff ([`parse_foreign`]); `at_base` says whether the base has the method in
/// the class (`None`: it could not be read); `head_source` is a file at a member's head.
pub(crate) fn attribute_foreign(
    failing: &BTreeMap<String, Vec<String>>,
    members: &[(u64, BTreeMap<String, Vec<String>>)],
    at_base: &dyn Fn(&str, &str) -> Option<bool>,
    head_source: &dyn Fn(u64, &str) -> Option<String>,
) -> Option<Attribution> {
    let mut out = Attribution::default();
    let mut any = false;
    for (suite, tests) in failing {
        for test in tests {
            any = true;
            let (class, method) = foreign_name(test)?;
            if at_base(class, method)? {
                return None;
            }
            let mut authors: Vec<(u64, &str)> = vec![];
            for (id, files) in members {
                for (file, added) in files {
                    if added.iter().any(|l| declares_method(l, method))
                        && head_source(*id, file).is_some_and(|s| declares(&s, class, method))
                    {
                        authors.push((*id, file));
                    }
                }
            }
            let [(id, file)] = authors.as_slice() else {
                return None;
            };
            if members
                .iter()
                .any(|(other, files)| other != id && files.contains_key(*file))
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

/// A CI log without the runner's time stamps and `##[error]` marks.
fn unmarked(log: &str) -> String {
    let mut text = String::new();
    for line in log.lines() {
        let line = line.trim_start_matches('\u{feff}');
        let line = match line.split_once(' ') {
            Some((stamp, rest))
                if stamp.ends_with('Z') && stamp.starts_with(|c: char| c.is_ascii_digit()) =>
            {
                rest
            }
            _ => line,
        };
        text.push_str(line.strip_prefix("##[error]").unwrap_or(line));
        text.push('\n');
    }
    text
}

/// A source line a failure's text points at: the file as it is printed (a whole path or only a
/// name) and the line number.
pub(crate) type Place = (String, u32);

/// The places the failures of `text` point at: the `file:line` of a panic or compiler error
/// line, and of the indented lines under a `... FAILED` line (Gradle's trace). Warnings and
/// the rest of a log name files too and are not read.
pub(crate) fn failure_places(text: &str) -> BTreeSet<Place> {
    let Ok(place) = Regex::new(
        r"([\w./\\-]+\.(?:rs|kts|kt|java|scala|swift|py|tsx|ts|jsx|js|go|cpp|cc|c|hpp|h|mm|m)):(\d+)",
    ) else {
        return BTreeSet::new();
    };
    let mut out = BTreeSet::new();
    let mut under_failed = false;
    for line in unmarked(text).lines() {
        let indented = line.starts_with([' ', '\t']);
        under_failed = line.trim_end().ends_with(" FAILED") || (under_failed && indented);
        let error = line.contains("panicked at ")
            || line.contains(": error:")
            || line.trim_start().starts_with("e: ");
        if !(error || under_failed) {
            continue;
        }
        for c in place.captures_iter(line) {
            if let Ok(n) = c[2].parse() {
                out.insert((c[1].replace('\\', "/"), n));
            }
        }
    }
    out
}

/// A source line a CI warning gate rejected, and what it says of it.
pub(crate) type Warned = (Place, String);

/// The lines a CI job's warning gate lists under `N new compiler warning(s) ... Fix them:`,
/// each indented as `path:line: message`. `None` when there is no such list, when it does not
/// hold the `N` warnings it counts, or when the log also shows a failed test, a compile error
/// or a panic: then the warnings are not all that is wrong with the job.
pub(crate) fn warned_lines(log: &str) -> Option<BTreeSet<Warned>> {
    let text = unmarked(log);
    let failed = text.lines().any(|l| {
        l.contains("panicked at ")
            || l.contains(": error:")
            || l.starts_with("error[")
            || l.contains("could not compile")
            || l.starts_with("e: ")
            || l.trim_end().ends_with(" FAILED")
            || l.contains("test result: FAILED")
    });
    if failed || !ci_names(log).is_empty() {
        return None;
    }
    let item = Regex::new(r"^\s+([^:]+\.[A-Za-z]+):(\d+):(?:\d+:)?\s+(.+)$").ok()?;
    let mut out = BTreeSet::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some((before, _)) = line.split_once(" new compiler warning") else {
            continue;
        };
        if !line.trim_end().ends_with("Fix them:") {
            continue;
        }
        let count: usize = before.split_whitespace().last()?.parse().ok()?;
        let listed: Vec<Warned> = lines
            .by_ref()
            .map_while(|l| {
                let c = item.captures(l)?;
                let place = (c[1].replace('\\', "/"), c[2].parse().ok()?);
                Some((place, c[3].trim_end().to_string()))
            })
            .collect();
        if listed.len() != count {
            return None;
        }
        out.extend(listed);
    }
    (!out.is_empty()).then_some(out)
}

/// Whether the tree's file `long` is the one a log names as `short`, or the other way round.
fn ends(long: &str, short: &str) -> bool {
    long.strip_suffix(short)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
}

/// Who wrote each warned line: the member, and its lines as `path:line: message`. `None`
/// unless every line is in exactly one file of `tree` and one member's (`line_owner`), for a
/// warning nobody here wrote is nobody's to fix.
pub(crate) fn warned_owners(
    warned: &BTreeSet<Warned>,
    tree: &[String],
    line_owner: &dyn Fn(&str, u32) -> Option<u64>,
) -> Option<BTreeMap<u64, Vec<String>>> {
    let mut out: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for ((named, line), message) in warned {
        let named = named.trim_start_matches("./");
        let mut files = tree.iter().filter(|f| ends(f, named) || ends(named, f));
        let (Some(file), None) = (files.next(), files.next()) else {
            return None;
        };
        let id = line_owner(file, *line)?;
        out.entry(id)
            .or_default()
            .push(format!("{file}:{line}: {message}"));
    }
    (!out.is_empty()).then_some(out)
}

/// The one member a red's places point at.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Pointed {
    pub id: u64,
    /// What points at it, for the batch's note and the member's feedback.
    pub why: String,
}

/// The one member whose diff added or changed a line the failure points at (`line_owner`), else,
/// where no line says, the only member that touches any file it names. `None` when two members
/// are pointed at. This only picks whom to test first: it proves nothing.
///
/// `tree` lists the files of the tree that failed, `members` the files each member touches.
pub(crate) fn suspect_by_place(
    places: &BTreeSet<Place>,
    tree: &[String],
    members: &[(u64, BTreeSet<String>)],
    line_owner: &dyn Fn(&str, u32) -> Option<u64>,
) -> Option<Pointed> {
    let mut by_line: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    let mut by_file: BTreeMap<u64, BTreeSet<&str>> = BTreeMap::new();
    for (named, line) in places {
        let named = named.trim_start_matches("./").trim_start_matches('/');
        if named.is_empty() {
            continue;
        }
        let files: Vec<&String> = tree
            .iter()
            .filter(|f| ends(f, named) || ends(named, f))
            .collect();
        for file in &files {
            let touch: Vec<u64> = members
                .iter()
                .filter(|(_, changed)| changed.contains(*file))
                .map(|(id, _)| *id)
                .collect();
            if touch.is_empty() {
                continue;
            }
            if let Some(id) = line_owner(file, *line) {
                by_line
                    .entry(id)
                    .or_default()
                    .insert(format!("{file}:{line}"));
            }
            // A name that fits several files says nothing about which one is meant.
            if files.len() == 1 {
                for id in touch {
                    by_file.entry(id).or_default().insert(file.as_str());
                }
            }
        }
    }
    let join = |v: Vec<&str>| v.join(", ");
    if !by_line.is_empty() {
        let [(id, at)] = by_line.iter().collect::<Vec<_>>()[..] else {
            return None;
        };
        return Some(Pointed {
            id: *id,
            why: format!(
                "the failure points at {}, which its diff added or changed",
                join(at.iter().map(String::as_str).collect())
            ),
        });
    }
    let [(id, files)] = by_file.iter().collect::<Vec<_>>()[..] else {
        return None;
    };
    Some(Pointed {
        id: *id,
        why: format!(
            "the failure names {}, which only its diff touches",
            join(files.iter().copied().collect())
        ),
    })
}

/// The failing tests a CI job's log names: the lines [`crate::rerun::failing_names`] reads and
/// Gradle's `Class > name FAILED`, after the runner's time stamp and `##[error]` mark. A name
/// the log also shows passing was run again and is left out.
pub(crate) fn ci_names(log: &str) -> Vec<String> {
    let text = unmarked(log);
    let mut names: std::collections::BTreeSet<String> =
        crate::rerun::failing_names(&text).into_iter().collect();
    let suite =
        mason_testing::model::Suite::new("ci", "", mason_testing::model::ParserKind::Gradle);
    if let Ok(r) = mason_testing::parse::parse(suite.parser, &text, &suite) {
        names.extend(r.failed_names());
    }
    names.retain(|n| {
        let passed = [
            format!("test {n} ... ok"),
            format!("Test Case '{n}' passed"),
            format!("{n} PASSED"),
        ];
        !passed.iter().any(|p| text.contains(p.as_str()))
    });
    names.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWIFT: &str = "crates/x/Tests/StarTests/GroundAlignmentTests.swift";
    const METHOD: &str = "testDarkFramesAreRefitted";

    fn swift_member(id: u64, file: &str, added: &[&str]) -> (u64, BTreeMap<String, Vec<String>>) {
        let body: String = added.iter().map(|l| format!("+{l}\n")).collect();
        let text = format!(
            "diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n@@ -0,0 +1 @@\n{body}"
        );
        (id, parse_foreign(&text))
    }

    fn head(_: u64, _: &str) -> Option<String> {
        Some(format!(
            "final class GroundAlignmentTests: XCTestCase {{\n    func {METHOD}() throws {{\n    }}\n}}\n"
        ))
    }

    fn absent(_: &str, _: &str) -> Option<bool> {
        Some(false)
    }

    fn swift_red(name: &str) -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([("Linux".to_string(), vec![name.to_string()])])
    }

    const WARNED: &str = "2027-01-01T10:00:00.0Z building Other.swift:3: fine\n\
        2027-01-01T10:00:01.0Z 2 new compiler warning(s) in star's code. Fix them:\n\
        2027-01-01T10:00:01.1Z   Core/Sources/Read.swift:61: no 'async' operations occur\n\
        2027-01-01T10:00:01.2Z   Core/Sources/Write.swift:7: variable was never used\n\
        2027-01-01T10:00:01.3Z ##[error]Process completed with exit code 1.\n";

    #[test]
    fn a_warning_gate_lists_only_the_lines_under_its_header() {
        let warned = warned_lines(WARNED).unwrap();
        let places: Vec<Place> = warned.iter().map(|(p, _)| p.clone()).collect();
        assert_eq!(
            places,
            [
                ("Core/Sources/Read.swift".to_string(), 61),
                ("Core/Sources/Write.swift".to_string(), 7)
            ]
        );
        assert_eq!(warned_lines("Other.swift:3: no header"), None);
        // Fewer lines than it counts: a list cut short proves nothing of the rest.
        assert_eq!(warned_lines(&WARNED.replace("2 new", "3 new")), None);
    }

    #[test]
    fn a_job_that_failed_another_way_has_no_warned_lines() {
        for more in [
            "thread 'x' panicked at src/a.rs:1:1:",
            "a.swift:1:2: error: cannot find 'x' in scope",
            "error[E0425]: cannot find value",
            "error: could not compile `x`",
            "test tests::one ... FAILED",
            "PrivateFilesTest > opens() FAILED",
        ] {
            assert_eq!(warned_lines(&format!("{WARNED}{more}\n")), None, "{more}");
        }
    }

    #[test]
    fn a_warning_is_blamed_only_when_every_line_has_one_owner() {
        let warned = warned_lines(WARNED).unwrap();
        let tree = ["Core/Sources/Read.swift", "Core/Sources/Write.swift"].map(String::from);
        let all = warned_owners(&warned, &tree, &|_, _| Some(4)).unwrap();
        assert_eq!(all.keys().copied().collect::<Vec<_>>(), [4]);
        assert_eq!(
            all[&4][0],
            "Core/Sources/Read.swift:61: no 'async' operations occur"
        );
        // One line nobody wrote, or a file the tree does not have.
        let some = |file: &str, _: u32| file.ends_with("Read.swift").then_some(4);
        assert_eq!(warned_owners(&warned, &tree, &some), None);
        assert_eq!(warned_owners(&warned, &tree[..1], &|_, _| Some(4)), None);
    }

    #[test]
    fn a_swift_test_one_member_adds_is_theirs_in_every_name_form() {
        let added = format!("    func {METHOD}() throws {{");
        let members = [
            swift_member(4549, SWIFT, &[&added]),
            swift_member(7, "Sources/Other.swift", &["    func other() {}"]),
        ];
        for name in [
            format!("GroundAlignmentTests.{METHOD}"),
            format!("GroundAlignmentTests.{METHOD}()"),
            format!("StarTests.GroundAlignmentTests.{METHOD}"),
            format!("StarTests.GroundAlignmentTests/{METHOD}"),
            format!("-[StarTests.GroundAlignmentTests {METHOD}]"),
        ] {
            let got = attribute_foreign(&swift_red(&name), &members, &absent, &head);
            let got = got.unwrap_or_else(|| panic!("{name}: no answer"));
            assert_eq!(got.authored.keys().copied().collect::<Vec<_>>(), [4549]);
            assert!(got.suspected.is_empty());
        }
    }

    #[test]
    fn a_swift_test_with_no_single_author_gives_no_answer() {
        let added = format!("    func {METHOD}() throws {{");
        let red = swift_red(&format!("GroundAlignmentTests.{METHOD}"));
        let one = swift_member(1, SWIFT, &[&added]);
        let ask = |members: &[(u64, BTreeMap<String, Vec<String>>)],
                   at_base: &dyn Fn(&str, &str) -> Option<bool>| {
            attribute_foreign(&red, members, at_base, &head).map(|a| a.authored.len())
        };
        assert_eq!(ask(std::slice::from_ref(&one), &absent), Some(1));
        // The base has it, or could not be read.
        assert_eq!(ask(std::slice::from_ref(&one), &|_, _| Some(true)), None);
        assert_eq!(ask(std::slice::from_ref(&one), &|_, _| None), None);
        // Two add it; another touches the file; nobody adds it.
        let two = [one.clone(), swift_member(2, "B.swift", &[&added])];
        assert_eq!(ask(&two, &absent), None);
        let shared = [one.clone(), swift_member(2, SWIFT, &["// note"])];
        assert_eq!(ask(&shared, &absent), None);
        assert_eq!(ask(&[swift_member(3, SWIFT, &["// note"])], &absent), None);
        // The method stands in another class of the file.
        let other = swift_red(&format!("OtherTests.{METHOD}"));
        assert!(attribute_foreign(&other, &[one], &absent, &head).is_none());
    }

    #[test]
    fn kotlin_names_find_their_method_and_rust_names_are_not_taken() {
        let kt =
            "class DialogHotkeysTest {\n    @Test\n    fun `every dialog is known`() {\n    }\n}\n";
        assert!(declares(kt, "DialogHotkeysTest", "every dialog is known"));
        assert!(!declares(kt, "Other", "every dialog is known"));
        for name in [
            "com.star.ui.DialogHotkeysTest.every dialog is known()",
            "DialogHotkeysTest > every dialog is known()",
            "com.star.ui.DialogHotkeysTest > every dialog is known",
        ] {
            assert_eq!(
                foreign_name(name),
                Some(("DialogHotkeysTest", "every dialog is known")),
                "{name}"
            );
        }
        for name in [
            "a::tests::old_one",
            "tests/x.py::test_y",
            "s2817",
            "s2817 (over 900 s)",
            "testX()",
            "build",
            "crates/a/src/lib.rs - f (line 3)",
        ] {
            assert_eq!(foreign_name(name), None, "{name}");
        }
    }

    #[test]
    fn a_ci_log_names_its_failing_tests_under_the_runner_marks() {
        let log = "2026-12-30T12:06:45.8171478Z Test Case 'GroundAlignmentTests.testX' failed (3.1 seconds)\n\
             2026-12-30T12:07:01.8503647Z ##[error]Test Case 'GroundAlignmentTests.testX' failed (3.1 seconds)\n\
             2026-12-30T12:07:02.0000000Z DialogTest > every dialog() FAILED\n\
             2026-12-30T12:07:03.0000000Z Executed 425 tests, with 1 failures\n";
        assert_eq!(
            ci_names(log),
            ["DialogTest > every dialog()", "GroundAlignmentTests.testX"]
        );
        let again = "test a::flaky ... FAILED\ntest a::flaky ... ok\n";
        assert!(ci_names(again).is_empty());
    }

    /// A Gradle red as GitHub serves it (keylapse, 2027-01-01), a warning beside it.
    const GRADLE: &str =
        "2027-01-01T20:36:00.1Z w: file:///D:/a/k/render/Proxy.kt:164:63 'val id' is deprecated.\n\
        2027-01-01T20:36:57.0Z PrivateFilesTest > macOpens() FAILED\n\
        2027-01-01T20:36:57.1Z     java.nio.file.InvalidPathException at PlatformTest.kt:329\n\
        2027-01-01T20:36:57.2Z \n\
        2027-01-01T20:36:57.3Z PrivateFilesTest > a private temp file(Path) FAILED\n\
        2027-01-01T20:36:57.4Z     java.nio.file.InvalidPathException at PlatformTest.kt:329\n\
        2027-01-01T20:37:15.0Z 50 tests completed, 2 failed in Other.kt:1\n";

    #[test]
    fn a_failure_points_at_its_trace_lines_and_not_at_a_warning() {
        assert_eq!(
            failure_places(GRADLE),
            BTreeSet::from([("PlatformTest.kt".to_string(), 329)])
        );
        assert_eq!(
            failure_places("thread 'a' panicked at crates/x/src/a.rs:12:5:\n"),
            BTreeSet::from([("crates/x/src/a.rs".to_string(), 12)])
        );
        assert_eq!(
            failure_places("e: file:///D:/a/k/k/src/B.kt:7:1 unresolved\n"),
            BTreeSet::from([("/a/k/k/src/B.kt".to_string(), 7)])
        );
    }

    #[test]
    fn a_place_points_at_one_member_by_its_line_then_by_its_file() {
        const FILE: &str = "process/src/test/kotlin/PlatformTest.kt";
        let tree = vec![FILE.to_string(), "app/Other.kt".to_string()];
        let touching = |ids: &[u64]| -> Vec<(u64, BTreeSet<String>)> {
            ids.iter()
                .map(|id| (*id, BTreeSet::from([FILE.to_string()])))
                .collect()
        };
        let places = failure_places(GRADLE);
        let ask = |members: &[(u64, BTreeSet<String>)], owner: Option<u64>| {
            suspect_by_place(&places, &tree, members, &|_, _| owner).map(|p| (p.id, p.why))
        };
        // The line is one member's, though two touch the file.
        let (id, why) = ask(&touching(&[4951, 5006]), Some(4951)).expect("the line says");
        assert_eq!(id, 4951);
        assert!(why.contains(&format!("{FILE}:329")), "{why}");
        // No member's line: the only member that touches the file, and with two, nobody.
        assert_eq!(ask(&touching(&[4951]), None).map(|p| p.0), Some(4951));
        assert_eq!(ask(&touching(&[4951, 5006]), None), None);
        assert_eq!(ask(&touching(&[]), Some(1)), None);
        // A bare name that two files have: only a line says.
        let two = vec![FILE.to_string(), "app/PlatformTest.kt".to_string()];
        let one = touching(&[4951]);
        assert!(suspect_by_place(&places, &two, &one, &|_, _| None).is_none());
        assert!(suspect_by_place(&places, &two, &one, &|_, _| Some(4951)).is_some());
    }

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
