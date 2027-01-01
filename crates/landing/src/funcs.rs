// SPDX-License-Identifier: GPL-3.0-or-later

//! Do two changes of one file touch different functions, or in a shared list different entries?
//! Asked before a task whose file the base has moved in lands without its tests being run again.
//! Every answer but a certain yes is a no: a file that is neither Rust nor a list the project
//! names, a Rust change outside a function (an import, a type, a comment that belongs to none),
//! a file added or removed, or anything that cannot be read.
//!
//! git's diff is not used: its hunk headers name the enclosing `impl` block or nothing, and a
//! hunk can put an added line beside a function it belongs to. The functions are found in the
//! file as it was at the merge base and as each side left it, and their text is compared.

use crate::git;
use crate::jsonunion::glob_match;
use crate::resolve::Resolvers;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// The first and last line of a function (from 1, both in it), with its attributes, doc
/// comments and signature. A function inside another belongs to the outer one.
type Span = (usize, usize);

/// The files, other than Rust, that are lists of entries, as globs: what the project's
/// `.mason/landing.toml` says of them.
#[derive(Clone, Copy, Debug)]
pub struct Lists<'a> {
    /// `[resolve]`: the `sorted_rows`, `token_lines` and `generated` files. An entry is a line.
    pub lines: &'a Resolvers,
    /// `table_lists`: TOML files whose entries are their `[<group>.<name>]` tables.
    pub tables: &'a [String],
}

/// Files that say how a task is tested: never a list, whatever the project names.
const NEVER_LISTS: [&str; 2] = [".mason/mason.toml", ".mason/landing.toml"];

/// May `ours` (the base as it is now) and `theirs` (the task's head) be taken to work together
/// as far as the `shared` files go: the two merge without a conflict, and in each shared file
/// they touch different functions, or entries of a list, of what it was at `merge_base`? `Err`
/// says why not.
pub fn apart(
    repo: &Path,
    merge_base: &str,
    ours: &str,
    theirs: &str,
    shared: &[&str],
    lists: Lists,
) -> Result<(), String> {
    git::run(repo, &["merge-tree", "--write-tree", ours, theirs])
        .map_err(|_| "the two do not merge cleanly".to_string())?;
    for path in shared {
        apart_in(repo, merge_base, ours, theirs, path, lists)
            .map_err(|why| format!("{path}: {why}"))?;
    }
    Ok(())
}

fn apart_in(
    repo: &Path,
    merge_base: &str,
    ours: &str,
    theirs: &str,
    path: &str,
    lists: Lists,
) -> Result<(), String> {
    let kind =
        kind_of(path, lists).ok_or("only Rust files and the project's lists can be told apart")?;
    let read = |rev: &str| -> Result<String, String> {
        let bytes = git::show_raw(repo, rev, path)
            .map_err(|_| "it was added, removed or renamed".to_string())?;
        String::from_utf8(bytes).map_err(|_| "it is not text".to_string())
    };
    let (base, a, b) = (read(merge_base)?, read(ours)?, read(theirs)?);
    match kind {
        Kind::Rust => {
            let read = |text: &str| -> Result<Parts, String> {
                parts(text).ok_or_else(|| "its functions could not be read".to_string())
            };
            let base = read(&base)?;
            let a = touched(&base, &read(&a)?)?;
            let b = touched(&base, &read(&b)?)?;
            if a.is_disjoint(&b) {
                Ok(())
            } else {
                Err("both change the same function".into())
            }
        }
        Kind::Lines(key) => {
            let a = touched_lines(&base, &a, key);
            let b = touched_lines(&base, &b, key);
            none_in_both(&a, &b)
        }
        Kind::Tables => {
            let read = |text: &str| -> Result<Tables, String> {
                tables(text).ok_or_else(|| "its tables could not be read".to_string())
            };
            let base = read(&base)?;
            let a = touched_tables(&base, &read(&a)?)?;
            let b = touched_tables(&base, &read(&b)?)?;
            none_in_both(&a, &b)
        }
    }
}

/// What a line of a list is known by, beside its whole text.
type Key = fn(&str) -> Option<&str>;

#[derive(Clone, Copy)]
enum Kind {
    Rust,
    Lines(Key),
    Tables,
}

fn kind_of(path: &str, lists: Lists) -> Option<Kind> {
    if path.ends_with(".rs") {
        return Some(Kind::Rust);
    }
    if NEVER_LISTS.contains(&path) {
        return None;
    }
    let named = |globs: &[String]| globs.iter().any(|g| glob_match(g, path));
    if named(lists.tables) {
        Some(Kind::Tables)
    } else if named(&lists.lines.sorted_rows) {
        // A row of a sorted table is named by its first column.
        Some(Kind::Lines(|l| l.split('\t').next()))
    } else if named(&lists.lines.token_lines) {
        // A `<key> -- <names...>` line is named by its key.
        Some(Kind::Lines(|l| {
            Some(l.split_once(" -- ").map_or(l, |(k, _)| k).trim())
        }))
    } else if lists.lines.is_generated_file(path) {
        Some(Kind::Lines(|_| None))
    } else {
        None
    }
}

fn none_in_both(a: &BTreeSet<String>, b: &BTreeSet<String>) -> Result<(), String> {
    match a.intersection(b).next() {
        Some(entry) => Err(format!("both change the entry `{entry}`")),
        None => Ok(()),
    }
}

/// The entries of a list of lines that `new` added, changed or removed: each line it has more or
/// fewer of than `base`, and the key of an added line that `base` had no line of (two sides may
/// add one entry in different words). Blank lines are no entries.
fn touched_lines(base: &str, new: &str, key: Key) -> BTreeSet<String> {
    let mut count: BTreeMap<&str, i64> = BTreeMap::new();
    for (text, by) in [(base, -1), (new, 1)] {
        for l in text.lines().filter(|l| !l.trim().is_empty()) {
            *count.entry(l).or_default() += by;
        }
    }
    let had: BTreeSet<&str> = base.lines().filter_map(key).collect();
    let mut out = BTreeSet::new();
    for (line, n) in count {
        if n == 0 {
            continue;
        }
        match key(line) {
            // A line the base had, or a second one of its key: the line itself is the entry.
            Some(k) if !had.contains(k) => out.insert(k.to_string()),
            _ => out.insert(line.to_string()),
        };
    }
    out
}

/// A TOML list: what stands before its first table, and each table by its header's name.
struct Tables {
    outside: String,
    entries: BTreeMap<String, String>,
}

/// The `[<group>.<name>]` tables of `source`, each with the comment lines right above its header.
/// `None` when the file is not TOML, holds any other kind of table, or cannot be cut at its
/// headers (a value with a line that looks like one).
fn tables(source: &str) -> Option<Tables> {
    source.parse::<toml_edit::DocumentMut>().ok()?;
    let lines: Vec<&str> = source.lines().collect();
    let mut cuts = vec![];
    for (i, l) in lines.iter().enumerate() {
        if !l.starts_with('[') {
            continue;
        }
        let mut first = i;
        while first > 0 && lines[first - 1].starts_with('#') {
            first -= 1;
        }
        cuts.push((first, i));
    }
    let text = |from: usize, to: usize| lines[from..to].join("\n").trim().to_string();
    let outside = text(0, cuts.first().map_or(lines.len(), |c| c.0));
    outside.parse::<toml_edit::DocumentMut>().ok()?;
    let mut entries = BTreeMap::new();
    for (n, &(first, header)) in cuts.iter().enumerate() {
        let next = cuts.get(n + 1).map_or(lines.len(), |c| c.0);
        let entry = text(first, next);
        // Alone it must read as that one table.
        let doc = entry.parse::<toml_edit::DocumentMut>().ok()?;
        let (group, item) = only(doc.as_table())?;
        let (name, item) = only(item.as_table()?)?;
        item.as_table()?;
        lines[header]
            .strip_prefix('[')
            .filter(|h| !h.starts_with('['))?;
        if entries.insert(format!("{group}.{name}"), entry).is_some() {
            return None;
        }
    }
    Some(Tables { outside, entries })
}

/// The one item of a table that holds exactly one.
fn only(table: &toml_edit::Table) -> Option<(&str, &toml_edit::Item)> {
    let mut items = table.iter();
    let one = items.next()?;
    items.next().is_none().then_some(one)
}

/// The entries `new` added, changed or removed. `Err` when what stands outside them differs.
fn touched_tables(base: &Tables, new: &Tables) -> Result<BTreeSet<String>, String> {
    if base.outside != new.outside {
        return Err("a change outside any entry".into());
    }
    Ok(base
        .entries
        .keys()
        .chain(new.entries.keys())
        .filter(|k| base.entries.get(*k) != new.entries.get(*k))
        .cloned()
        .collect())
}

/// A source file as its functions and everything else.
struct Parts {
    /// The lines that are in no function, blank ones left out.
    outside: Vec<String>,
    /// Each function: how many of those lines come before it, and its text.
    functions: Vec<(usize, String)>,
}

fn parts(source: &str) -> Option<Parts> {
    let spans = spans(source)?;
    let lines: Vec<&str> = source.lines().collect();
    let mut outside = vec![];
    let mut functions = vec![];
    let mut next = 0;
    for (first, last) in spans {
        outside.extend(
            lines[next..(first - 1).max(next)]
                .iter()
                .filter(|l| !l.trim().is_empty())
                .map(|l| l.to_string()),
        );
        functions.push((outside.len(), lines[first - 1..last].join("\n")));
        next = last;
    }
    outside.extend(
        lines[next..]
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.to_string()),
    );
    Some(Parts { outside, functions })
}

/// The base file's functions (their places in it) that `new` no longer has as they were, where
/// they were: changed, moved or gone. Functions only `new` has are its own. `Err` when anything
/// outside a function differs.
fn touched(base: &Parts, new: &Parts) -> Result<BTreeSet<usize>, String> {
    if base.outside != new.outside {
        return Err("a change outside any function".into());
    }
    let mut left: HashMap<&(usize, String), usize> = HashMap::new();
    for f in &new.functions {
        *left.entry(f).or_default() += 1;
    }
    let mut was: HashMap<&(usize, String), usize> = HashMap::new();
    for f in &base.functions {
        *was.entry(f).or_default() += 1;
    }
    // Of two that read alike in the same place, which one changed cannot be told: both count.
    Ok(base
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| left.get(f).copied().unwrap_or(0) < was[f])
        .map(|(i, _)| i)
        .collect())
}

/// The functions of a Rust source, outermost only, in order. `None` when its braces do not
/// pair up, so nothing about it can be told.
fn spans(source: &str) -> Option<Vec<Span>> {
    let text: Vec<char> = source.chars().collect();
    let code = code_only(&text);
    let mut depth = 0i64;
    for c in &code {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
    }
    if depth != 0 {
        return None;
    }
    let line_of: Vec<usize> = text
        .iter()
        .scan(1, |line, c| {
            let at = *line;
            *line += usize::from(*c == '\n');
            Some(at)
        })
        .collect();
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut out: Vec<Span> = vec![];
    let mut i = 0;
    while i + 2 < code.len() {
        let word = code[i] == 'f'
            && code[i + 1] == 'n'
            && code[i + 2].is_whitespace()
            && (i == 0 || !ident(code[i - 1]));
        let named = word
            && code[i + 2..]
                .iter()
                .find(|c| !c.is_whitespace())
                .is_some_and(|c| c.is_alphabetic() || *c == '_');
        if !named {
            i += 1;
            continue;
        }
        let Some(end) = body_end(&code, i) else {
            // A signature with no body (in a trait or an extern block).
            i += 2;
            continue;
        };
        let start = item_start(&text, &code, i);
        out.push((line_of[start], line_of[end]));
        i = end + 1;
    }
    Some(out)
}

/// Where the body of the function whose `fn` is at `at` closes.
fn body_end(code: &[char], at: usize) -> Option<usize> {
    let mut nested = 0i64;
    let mut i = at;
    loop {
        match code.get(i)? {
            '(' | '[' => nested += 1,
            ')' | ']' => nested -= 1,
            ';' | '}' if nested == 0 => return None,
            '{' if nested == 0 => break,
            _ => {}
        }
        i += 1;
    }
    let mut depth = 0i64;
    loop {
        match code.get(i)? {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Where the item holding the `fn` at `at` begins: the first text after whatever ended the item
/// before it, so its attributes and comments are its own. The file's own `//!` header is not.
fn item_start(text: &[char], code: &[char], at: usize) -> usize {
    let mut nested = 0i64;
    let mut i = at;
    while i > 0 {
        match code[i - 1] {
            ')' | ']' => nested += 1,
            '(' | '[' => nested -= 1,
            ';' | '{' | '}' if nested == 0 => break,
            _ => {}
        }
        i -= 1;
    }
    loop {
        while i < at && text[i].is_whitespace() {
            i += 1;
        }
        let header = text[i..].starts_with(&['/', '/', '!']);
        // A comment on the line that ended the item before belongs to that line.
        let trailing = text[i..].starts_with(&['/', '/'])
            && text[..i]
                .iter()
                .rev()
                .take_while(|c| **c != '\n')
                .any(|c| !c.is_whitespace());
        if !header && !trailing {
            return i;
        }
        while i < at && text[i] != '\n' {
            i += 1;
        }
    }
}

/// `text` with comments, strings and character literals blanked, so that only the braces and
/// words of the code are left. Line breaks stay.
fn code_only(text: &[char]) -> Vec<char> {
    let mut out = text.to_vec();
    let at = |i: usize| text.get(i).copied().unwrap_or('\0');
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut i = 0;
    while i < text.len() {
        let start = i;
        match at(i) {
            '/' if at(i + 1) == '/' => {
                while i < text.len() && at(i) != '\n' {
                    i += 1;
                }
            }
            '/' if at(i + 1) == '*' => {
                let mut depth = 1;
                i += 2;
                while i < text.len() && depth > 0 {
                    if at(i) == '/' && at(i + 1) == '*' {
                        depth += 1;
                        i += 2;
                    } else if at(i) == '*' && at(i + 1) == '/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            'r' if (i == 0
                || !ident(text[i - 1])
                || (matches!(text[i - 1], 'b' | 'c') && (i == 1 || !ident(text[i - 2]))))
                && matches!(at(i + 1), '"' | '#') =>
            {
                let mut hashes = 0;
                while at(i + 1 + hashes) == '#' {
                    hashes += 1;
                }
                if at(i + 1 + hashes) != '"' {
                    // A raw identifier (`r#type`).
                    i += 1;
                    continue;
                }
                i += 2 + hashes;
                while i < text.len() && !(at(i) == '"' && (1..=hashes).all(|n| at(i + n) == '#')) {
                    i += 1;
                }
                i += 1 + hashes;
            }
            '"' => {
                i += 1;
                while i < text.len() && at(i) != '"' {
                    i += if at(i) == '\\' { 2 } else { 1 };
                }
                i += 1;
            }
            '\'' if at(i + 1) == '\\' => {
                i += 3;
                while i < text.len() && at(i) != '\'' {
                    i += 1;
                }
                i += 1;
            }
            '\'' if at(i + 2) == '\'' => i += 3,
            _ => {
                i += 1;
                continue;
            }
        }
        for c in out.iter_mut().take(i.min(text.len())).skip(start) {
            if *c != '\n' {
                *c = ' ';
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r##"//! A file.

use std::fmt;

/// A type.
pub struct S {
    n: u32,
}

impl S {
    /// The first.
    pub fn first(&self) -> u32 {
        let brace = "} fn fake() {";
        let c = '{';
        brace.len() as u32 + u32::from(c) + self.n
    }

    pub(crate) async fn second<'a>(
        &'a self,
        x: [u8; 3],
    ) -> Option<&'a u32>
    where
        Self: Sized,
    {
        // } not a brace
        let raw = r#"} " {"#;
        fn inner() {}
        inner();
        let _ = (x, raw);
        Some(&self.n)
    }
}

trait T {
    fn declared(&self) -> fn(u8) -> u8;
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_test() {
        assert!(true);
    }
}
"##;

    fn line(text: &str, has: &str) -> usize {
        1 + text.lines().position(|l| l.contains(has)).unwrap()
    }

    #[test]
    fn functions_are_found_with_their_attributes_past_strings_and_comments() {
        let got = spans(BASE).unwrap();
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0].0, line(BASE, "/// The first."));
        assert_eq!(got[0].1, got[1].0 - 2);
        assert_eq!(got[1].0, line(BASE, "async fn second"));
        assert_eq!(got[2].0, line(BASE, "#[test]"));
        assert_eq!(spans("fn a() {"), None);
    }

    /// The functions of `BASE` that `new` touches.
    fn touched_in(new: &str) -> Result<Vec<usize>, String> {
        touched(&parts(BASE).unwrap(), &parts(new).unwrap()).map(|s| s.into_iter().collect())
    }

    fn after(has: &str, add: &str) -> String {
        BASE.replacen(has, &format!("{has}{add}"), 1)
    }

    #[test]
    fn a_change_is_laid_to_the_function_it_is_in() {
        assert_eq!(touched_in(&BASE.replace("+ self.n", "+ 1")), Ok(vec![0]));
        assert_eq!(touched_in(&BASE.replace("inner();", "")), Ok(vec![1]));
        assert_eq!(touched_in(&BASE.replace("assert!(true)", "")), Ok(vec![2]));
        assert_eq!(
            touched_in(&after("inner();\n", "        more();\n")),
            Ok(vec![1])
        );
    }

    #[test]
    fn a_whole_new_function_touches_none_that_was_there() {
        let new = after(
            "Some(&self.n)\n    }\n",
            "\n    /// A third.\n    fn third() {}\n",
        );
        assert_eq!(touched_in(&new), Ok(vec![]));
        let test = after(
            "assert!(true);\n    }\n",
            "\n    #[test]\n    fn another() {\n        assert!(true);\n    }\n",
        );
        assert_eq!(touched_in(&test), Ok(vec![]));
    }

    #[test]
    fn a_change_that_cannot_be_laid_to_a_function_is_refused() {
        for new in [
            BASE.replace("use std::fmt;", "use std::fmt::Debug;"),
            after("use std::fmt;\n", "use std::io;\n"),
            after("n: u32,\n", "    m: u32,\n"),
            BASE.replace("impl S {", "impl S where u8: Copy {"),
            BASE.replace("fn declared(&self)", "fn declared(&mut self)"),
            after("impl S {\n", "    const K: u8 = 0;\n\n"),
        ] {
            assert!(touched_in(&new).is_err(), "{new}");
        }
        // An attribute put on a function is a change of it.
        let new = BASE.replace(
            "    pub(crate) async",
            "    #[inline]\n    pub(crate) async",
        );
        assert_eq!(touched_in(&new), Ok(vec![1]));
        // Also where it takes the place of the blank line above the function.
        let new = BASE.replace(
            "    }\n\n    pub(crate)",
            "    }\n    #[inline]\n    pub(crate)",
        );
        assert_eq!(touched_in(&new), Ok(vec![1]));
        // A function moved out of its block is changed, though its text is the same.
        let test = "    #[test]\n    fn a_test() {\n        assert!(true);\n    }\n";
        let new = BASE.replace(test, "") + test;
        assert_eq!(touched_in(&new), Ok(vec![2]));
    }

    /// A repository with a branch `base`, and `ours` and `theirs` cut from it, each with the
    /// one file `name` as given.
    fn repo_with(name: &str, base: &str, ours: &str, theirs: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
            all.extend_from_slice(args);
            git::run(dir.path(), &all).unwrap()
        };
        let put = |body: &str| {
            let file = dir.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, body).unwrap();
            run(&["add", "-A"]);
            run(&["commit", "-qm", "x", "--allow-empty"]);
        };
        run(&["init", "-q"]);
        put(base);
        run(&["branch", "base"]);
        put(ours);
        run(&["branch", "ours"]);
        run(&["checkout", "-q", "base"]);
        run(&["checkout", "-q", "-b", "theirs"]);
        put(theirs);
        dir
    }

    #[test]
    fn two_sides_are_apart_only_in_different_functions_of_a_clean_merge() {
        let file = |a: &str, b: &str| {
            let gap = "    //\n".repeat(8);
            format!("fn a() {{\n    {a}();\n{gap}}}\n\nfn b() {{\n    {b}();\n{gap}}}\n")
        };
        let base = file("x", "y");
        let check = |name: &str, ours: &str, theirs: &str| {
            let r = repo_with(name, &base, ours, theirs);
            let none = Resolvers::default();
            let lists = Lists {
                lines: &none,
                tables: &[],
            };
            apart(r.path(), "base", "ours", "theirs", &[name], lists)
        };
        assert_eq!(
            check("f.rs", &file("ours", "y"), &file("x", "theirs")),
            Ok(())
        );
        let same = base.replacen("    //\n}", "    end();\n}", 1);
        let why = check("f.rs", &file("ours", "y"), &same).unwrap_err();
        assert!(why.contains("same function"), "{why}");
        let why = check("f.rs", &file("ours", "y"), &file("theirs", "y")).unwrap_err();
        assert!(why.contains("merge cleanly"), "{why}");
        let why = check("f.txt", &file("ours", "y"), &file("x", "theirs")).unwrap_err();
        assert!(why.contains("Rust"), "{why}");
    }

    /// `apart` on the one file `name`, in a project whose lists are `rows.tsv`, `names.txt`,
    /// `census.tsv`, `features.toml` and, wrongly, `.mason/landing.toml`.
    fn listed(name: &str, base: &str, ours: &str, theirs: &str) -> Result<(), String> {
        let lines = Resolvers {
            sorted_rows: vec!["rows.tsv".into(), ".mason/landing.toml".into()],
            token_lines: vec!["names.txt".into()],
            generated: vec![crate::resolve::Generated {
                file: "census.tsv".into(),
                command: "true".into(),
            }],
            ..Default::default()
        };
        let tables = ["features.toml".to_string()];
        let lists = Lists {
            lines: &lines,
            tables: &tables,
        };
        let r = repo_with(name, base, ours, theirs);
        apart(r.path(), "base", "ours", "theirs", &[name], lists)
    }

    #[test]
    fn two_sides_of_a_list_of_lines_are_apart_in_different_entries() {
        // Eight lines that stay between the places two sides change, so that git merges them.
        let gap = |n: u8| (0..8).map(|i| format!("g{n}{i}\t-\n")).collect::<String>();
        let base = format!("k\tv\nb\t1\n{}m\t1\n{}z\t1\n", gap(1), gap(2));
        let add = |at: &str, line: &str| base.replacen(at, &format!("{line}\n{at}"), 1);
        for name in ["rows.tsv", "names.txt", "census.tsv"] {
            assert_eq!(
                listed(name, &base, &add("b\t1", "a\t2"), &add("z\t1", "y\t2")),
                Ok(()),
                "{name}"
            );
        }
        // A removed entry beside a changed one.
        let removed = base.replace("b\t1\n", "");
        let changed = base.replace("z\t1", "z\t2");
        assert_eq!(listed("rows.tsv", &base, &removed, &changed), Ok(()));
        // The same entry added by both: in the same words, and in others.
        for (other, entry) in [("a\t2", "`a`"), ("a\t3", "`a`")] {
            let why =
                listed("rows.tsv", &base, &add("b\t1", "a\t2"), &add("z\t1", other)).unwrap_err();
            assert!(why.starts_with("rows.tsv: both change the entry"), "{why}");
            assert!(why.contains(entry), "{why}");
        }
        // Both removed it.
        let moved = add("z\t1", "y\t2").replace("b\t1\n", "");
        let why = listed("rows.tsv", &base, &removed, &moved).unwrap_err();
        assert!(why.contains("the entry `b\t1`"), "{why}");
        let why = listed("rows.tsv", &base, &changed, &base.replace("z\t1", "z\t3")).unwrap_err();
        assert!(why.contains("merge cleanly"), "{why}");
        // A name appended to one key's line by one side, and a line of that key by the other.
        let tokens = format!("-p a -- one\n{}", gap(1));
        let why = listed(
            "names.txt",
            &tokens,
            &format!("-p b -- x\n{tokens}"),
            &format!("{tokens}-p b -- y\n"),
        )
        .unwrap_err();
        assert!(why.contains("the entry `-p b`"), "{why}");
        // A file no rule names, and one that says how a task is tested though a rule does.
        let why = listed(
            "other.tsv",
            &base,
            &add("b\t1", "a\t2"),
            &add("z\t1", "y\t2"),
        )
        .unwrap_err();
        assert!(why.contains("lists"), "{why}");
        let none = Resolvers {
            sorted_rows: vec![".mason/*.toml".into()],
            ..Default::default()
        };
        for name in NEVER_LISTS {
            let lists = Lists {
                lines: &none,
                tables: &[name.to_string()],
            };
            assert!(kind_of(name, lists).is_none(), "{name}");
        }
    }

    #[test]
    fn two_sides_of_a_list_of_tables_are_apart_in_different_entries() {
        let table = |n: &str, v: &str| {
            let gap = "#\n".repeat(8);
            format!("[feature.{n}]\nx = \"{v}\"\n{gap}y = 1\n")
        };
        let file = |t: &[(&str, &str)]| {
            let tables: Vec<String> = t.iter().map(|(n, v)| table(n, v)).collect();
            format!("# A list.\n\n{}", tables.join("\n"))
        };
        let base = file(&[("a", "1"), ("b", "1"), ("c", "1")]);
        let check = |ours: &str, theirs: &str| listed("features.toml", &base, ours, theirs);
        // Different entries: one changed, one added after a comment of its own.
        let changed = file(&[("a", "2"), ("b", "1"), ("c", "1")]);
        let added = format!("{base}\n# About d.\n{}", table("d", "1"));
        assert_eq!(check(&changed, &added), Ok(()));
        // A removed entry beside a changed one.
        let removed = file(&[("b", "1"), ("c", "1")]);
        let last = file(&[("a", "1"), ("b", "1"), ("c", "2")]);
        assert_eq!(check(&removed, &last), Ok(()));
        // The same entry, in two places that merge.
        let also = base.replacen("y = 1", "y = 2", 1);
        let why = check(&changed, &also).unwrap_err();
        assert_eq!(why, "features.toml: both change the entry `feature.a`");
        // Removed by both.
        let why = check(&removed, &file(&[("b", "1"), ("c", "2")])).unwrap_err();
        assert!(why.contains("`feature.a`"), "{why}");
        let why = check(&changed, &file(&[("a", "3"), ("b", "1"), ("c", "1")])).unwrap_err();
        assert!(why.contains("merge cleanly"), "{why}");
        let why = check(&base.replace("# A list.", "# The list."), &last).unwrap_err();
        assert!(why.contains("outside any entry"), "{why}");
        let why = check(&base.replacen("y = 1", "y = ", 1), &last).unwrap_err();
        assert!(why.contains("could not be read"), "{why}");
        assert!(tables("[a]\nx = 1\n").is_none());
        assert!(tables("[[a.b]]\nx = 1\n").is_none());
        assert!(tables("[a.b]\nx = \"\"\"\n[c.d]\n\"\"\"\n").is_none());
    }
}
