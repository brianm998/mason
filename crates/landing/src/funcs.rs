// SPDX-License-Identifier: GPL-3.0-or-later

//! Do two changes of one file touch different functions? Asked before a task whose file the base
//! has moved in lands without its tests being run again. Every answer but a certain yes is a no:
//! a file that is not Rust, a change outside a function (an import, a type, a comment that
//! belongs to none), a file added or removed, or anything that cannot be read.
//!
//! git's diff is not used: its hunk headers name the enclosing `impl` block or nothing, and a
//! hunk can put an added line beside a function it belongs to. The functions are found in the
//! file as it was at the merge base and as each side left it, and their text is compared.

use crate::git;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// The first and last line of a function (from 1, both in it), with its attributes, doc
/// comments and signature. A function inside another belongs to the outer one.
type Span = (usize, usize);

/// May `ours` (the base as it is now) and `theirs` (the task's head) be taken to work together
/// as far as the `shared` files go: the two merge without a conflict, and in each shared file
/// they touch different functions of what it was at `merge_base`? `Err` says why not.
pub fn apart(
    repo: &Path,
    merge_base: &str,
    ours: &str,
    theirs: &str,
    shared: &[&str],
) -> Result<(), String> {
    git::run(repo, &["merge-tree", "--write-tree", ours, theirs])
        .map_err(|_| "the two do not merge cleanly".to_string())?;
    for path in shared {
        apart_in(repo, merge_base, ours, theirs, path).map_err(|why| format!("{path}: {why}"))?;
    }
    Ok(())
}

fn apart_in(
    repo: &Path,
    merge_base: &str,
    ours: &str,
    theirs: &str,
    path: &str,
) -> Result<(), String> {
    if !path.ends_with(".rs") {
        return Err("functions are only told apart in Rust files".into());
    }
    let read = |rev: &str| -> Result<Parts, String> {
        let bytes = git::show_raw(repo, rev, path)
            .map_err(|_| "it was added, removed or renamed".to_string())?;
        let text = String::from_utf8(bytes).map_err(|_| "it is not text".to_string())?;
        parts(&text).ok_or_else(|| "its functions could not be read".to_string())
    };
    let base = read(merge_base)?;
    let a = touched(&base, &read(ours)?)?;
    let b = touched(&base, &read(theirs)?)?;
    if a.is_disjoint(&b) {
        Ok(())
    } else {
        Err("both change the same function".into())
    }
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
            std::fs::write(dir.path().join(name), body).unwrap();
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
            apart(r.path(), "base", "ours", "theirs", &[name])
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
}
