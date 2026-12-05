// SPDX-License-Identifier: GPL-3.0-or-later

//! What the coverage map and test selection both read out of Rust source text (decision 1655):
//! the text of a function with its comments left out, the text of a file outside its functions
//! with its `mod`/`use` lines left out, and which functions are tests. The job that makes the
//! map hashes these at the commit it measures; selection hashes the same things in the old and
//! the new text of a changed file. Nothing here looks at names or words: two texts differ or
//! they do not.

use crate::affected::fn_spans;
use std::collections::{BTreeMap, BTreeSet};

/// FNV-1a, enough to see a changed text. Trailing whitespace is left out: the daemon reads files
/// through `git show`, whose output `git::run` trims, while the job that makes the map reads them
/// from disk. Hashing both as they came made every map from GitHub "not the one the daemon saw".
pub fn hash_text(t: &str) -> u64 {
    fnv(0xcbf29ce484222325u64, t.trim_end().as_bytes())
}

fn fnv(h: u64, bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(h, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

fn put(lines: &mut Vec<String>, c: char) {
    if c == '\n' {
        lines.push(String::new());
    } else if let Some(l) = lines.last_mut() {
        l.push(c);
    }
}

/// Every line of `text` with its comments taken out and its ends trimmed: an empty string for a
/// blank or comment-only line. Strings (also raw ones) and character literals are kept as they
/// are. The result has one entry per line, so entry `n - 1` is line `n`.
pub fn code_lines(text: &str) -> Vec<String> {
    #[derive(Clone, Copy)]
    enum St {
        Code,
        Str,
        Raw(usize),
        Block(u32),
    }
    let b: Vec<char> = text.chars().collect();
    let mut lines = vec![String::new()];
    let mut st = St::Code;
    let mut i = 0;
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    while i < b.len() {
        let c = b[i];
        match st {
            St::Code => {
                if c == '/' && b.get(i + 1) == Some(&'/') {
                    while i < b.len() && b[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                if c == '/' && b.get(i + 1) == Some(&'*') {
                    st = St::Block(1);
                    put(&mut lines, ' ');
                    i += 2;
                    continue;
                }
                if c == '"' {
                    put(&mut lines, c);
                    st = St::Str;
                } else if c == 'r' && (i == 0 || !ident(b[i - 1])) {
                    let mut j = i + 1;
                    while b.get(j) == Some(&'#') {
                        j += 1;
                    }
                    if b.get(j) == Some(&'"') {
                        for &ch in &b[i..=j] {
                            put(&mut lines, ch);
                        }
                        st = St::Raw(j - i - 1);
                        i = j + 1;
                        continue;
                    }
                    put(&mut lines, c);
                } else if c == '\'' {
                    // A character literal ('x', '\n') or a lifetime ('a).
                    if b.get(i + 1) == Some(&'\\') {
                        let mut j = i + 2;
                        while j < b.len() && b[j] != '\'' {
                            j += 1;
                        }
                        for &ch in &b[i..=j.min(b.len() - 1)] {
                            put(&mut lines, ch);
                        }
                        i = j + 1;
                        continue;
                    } else if b.get(i + 2) == Some(&'\'') {
                        for &ch in &b[i..i + 3] {
                            put(&mut lines, ch);
                        }
                        i += 3;
                        continue;
                    }
                    put(&mut lines, c);
                } else {
                    put(&mut lines, c);
                }
            }
            St::Str => {
                put(&mut lines, c);
                if c == '\\' {
                    if let Some(n) = b.get(i + 1) {
                        put(&mut lines, *n);
                    }
                    i += 2;
                    continue;
                }
                if c == '"' {
                    st = St::Code;
                }
            }
            St::Raw(h) => {
                put(&mut lines, c);
                if c == '"' && (1..=h).all(|k| b.get(i + k) == Some(&'#')) {
                    for _ in 0..h {
                        put(&mut lines, '#');
                    }
                    i += h;
                    st = St::Code;
                }
            }
            St::Block(n) => {
                if c == '/' && b.get(i + 1) == Some(&'*') {
                    st = St::Block(n + 1);
                    i += 2;
                    continue;
                }
                if c == '*' && b.get(i + 1) == Some(&'/') {
                    st = if n == 1 { St::Code } else { St::Block(n - 1) };
                    i += 2;
                    continue;
                }
                if c == '\n' {
                    put(&mut lines, c);
                }
            }
        }
        i += 1;
    }
    for l in &mut lines {
        *l = l.trim().to_string();
    }
    lines
}

/// Is a code line a single-line `mod x;` or `use ...;` declaration (or `extern crate x;`)? Such a
/// line names code without running any (decision 1656, rule 3).
pub fn is_decl(code: &str) -> bool {
    let l = code.trim();
    if !l.ends_with(';') {
        return false;
    }
    let l = l
        .strip_prefix("pub(crate) ")
        .or_else(|| l.strip_prefix("pub(super) "))
        .or_else(|| l.strip_prefix("pub "))
        .unwrap_or(l);
    l.starts_with("mod ") || l.starts_with("use ") || l.starts_with("extern crate ")
}

fn is_attr(code: &str) -> bool {
    code.starts_with("#[") || code.starts_with("#![")
}

/// The functions of `text` with the first line of each counting the attributes that stand right
/// above it (comments and blank lines between do not break the run): (name, first, `fn` line,
/// last), 1-based.
fn spans_with_attrs(text: &str, code: &[String]) -> Vec<(String, u32, u32, u32)> {
    fn_spans(text)
        .into_iter()
        .map(|(n, a, z)| {
            let mut first = a;
            let mut k = a as usize - 1;
            while k > 0 {
                let above = &code[k - 1];
                if above.is_empty() {
                    k -= 1;
                } else if is_attr(above) {
                    first = k as u32;
                    k -= 1;
                } else {
                    break;
                }
            }
            (n, first, a, z)
        })
        .collect()
}

/// The hash of each function's text, by bare name: comments, blank lines and the attributes above
/// it count as the function's own, other whitespace at the ends of lines does not. Functions of
/// one name (methods of several impls) hash together, in the order they stand.
pub fn fn_hashes(text: &str) -> BTreeMap<String, u64> {
    let code = code_lines(text);
    let mut spans = spans_with_attrs(text, &code);
    spans.sort_by_key(|(_, a, _, _)| *a);
    let mut out: BTreeMap<String, u64> = BTreeMap::new();
    for (n, a, _, z) in spans {
        let mut h = out.get(&n).copied().unwrap_or(0xcbf29ce484222325);
        for l in &code[a as usize - 1..(z as usize).min(code.len())] {
            if !l.is_empty() {
                h = fnv(fnv(h, l.as_bytes()), b"\n");
            }
        }
        out.insert(n, h);
    }
    out
}

/// A hash of what a file holds outside its functions: structs, consts, impl headers, macros. The
/// code of functions, comments, blank lines and single-line `mod`/`use` declarations (with the
/// attributes just above them) do not count.
pub fn residue_hash(text: &str) -> u64 {
    let code = code_lines(text);
    let mut inside = vec![false; code.len()];
    for (_, a, _, z) in spans_with_attrs(text, &code) {
        for l in a..=z {
            if let Some(x) = inside.get_mut(l as usize - 1) {
                *x = true;
            }
        }
    }
    let mut h = 0xcbf29ce484222325u64;
    let mut attrs: Vec<&str> = vec![];
    for (i, l) in code.iter().enumerate() {
        if inside[i] || l.is_empty() {
            continue;
        }
        if is_attr(l) {
            attrs.push(l);
        } else if is_decl(l) {
            attrs.clear();
        } else {
            for a in attrs.drain(..).chain(std::iter::once(l.as_str())) {
                h = fnv(fnv(h, a.as_bytes()), b"\n");
            }
        }
    }
    for a in attrs {
        h = fnv(fnv(h, a.as_bytes()), b"\n");
    }
    h
}

/// The names of the functions of `text` that are tests: an attribute above them ends in `test`
/// (`#[test]`, `#[tokio::test]`, `#[tokio::test(flavor = "x")]`).
pub fn test_fns(text: &str) -> BTreeSet<String> {
    let code = code_lines(text);
    let mut out = BTreeSet::new();
    for (n, a, f, _) in spans_with_attrs(text, &code) {
        let is_test = code[a as usize - 1..f as usize - 1]
            .iter()
            .filter(|l| is_attr(l))
            .any(|l| {
                let inner = l.trim_start_matches("#[").trim_start_matches("#![");
                let path = inner.split(['(', ']', '=']).next().unwrap_or("").trim();
                path == "test" || path.ends_with("::test")
            });
        if is_test {
            out.insert(n);
        }
    }
    out
}

/// What changed in one file between its old and new text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// The bare names of the functions that are new, gone or different now.
    pub fns: BTreeSet<String>,
    /// Of those, the ones that are tests in the new text: new tests and tests whose text changed.
    pub tests: BTreeSet<String>,
    /// Something outside the functions changed (not a `mod`/`use` line, a comment or a blank).
    pub residue: bool,
    /// There was no old text: the file is new.
    pub is_new: bool,
    /// There is no new text: the file is gone.
    pub gone: bool,
}

impl Change {
    /// Nothing that runs differs (a comment, a blank, a `mod`/`use` line moved).
    pub fn is_nothing(&self) -> bool {
        self.fns.is_empty() && !self.residue && !self.is_new && !self.gone
    }
}

/// Compare the old and the new text of a Rust file.
pub fn compare(old: Option<&str>, new: Option<&str>) -> Change {
    let mut c = Change {
        is_new: old.is_none(),
        gone: new.is_none(),
        ..Default::default()
    };
    let o = old.map(fn_hashes).unwrap_or_default();
    let n = new.map(fn_hashes).unwrap_or_default();
    for (k, h) in &n {
        if o.get(k) != Some(h) {
            c.fns.insert(k.clone());
        }
    }
    for k in o.keys() {
        if !n.contains_key(k) {
            c.fns.insert(k.clone());
        }
    }
    c.residue = matches!((old, new), (Some(o), Some(n)) if residue_hash(o) != residue_hash(n));
    if let Some(t) = new {
        c.tests = test_fns(t).intersection(&c.fns).cloned().collect();
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_blank_lines_and_trailing_space_are_not_code() {
        let t = "// a\nfn a() { // x\n    let s = \"// not\";  \n    /* b\n c */ 1\n}\n\n/// doc\nstruct S;\n";
        let c = code_lines(t);
        assert_eq!(c[0], "");
        assert_eq!(c[1], "fn a() {");
        assert_eq!(c[2], "let s = \"// not\";");
        assert_eq!(c[3], "");
        assert_eq!(c[4], "1");
        assert_eq!(c[8], "struct S;");
        assert_eq!(c.len(), 10);
    }

    #[test]
    fn a_comment_or_blank_line_added_to_a_function_does_not_change_its_hash() {
        let a = "fn a() {\n    one();\n}\nfn b() {\n    two();\n}\n";
        let b = "fn a() {\n    // why\n\n    one(); // note\n}\nfn b() {\n    two();\n}\n";
        assert_eq!(fn_hashes(a), fn_hashes(b));
        assert!(compare(Some(a), Some(b)).is_nothing());
    }

    #[test]
    fn a_changed_line_changes_only_its_function() {
        let a = "fn a() {\n    one();\n}\nfn b() {\n    two();\n}\n";
        let b = "fn a() {\n    one();\n}\nfn b() {\n    three();\n}\n";
        let c = compare(Some(a), Some(b));
        assert_eq!(c.fns, BTreeSet::from(["b".to_string()]));
        assert!(!c.residue && !c.is_new && !c.gone);
    }

    #[test]
    fn mod_and_use_lines_change_nothing_but_a_struct_or_const_is_residue() {
        let a = "use a::b;\nmod x;\nfn f() {}\n";
        let b = "use a::b;\nuse c::d;\n#[cfg(test)]\nmod x;\npub mod y;\nfn f() {}\n";
        assert!(compare(Some(a), Some(b)).is_nothing());
        let c = "use a::b;\nconst N: u32 = 3;\nfn f() {}\n";
        let ch = compare(Some(a), Some(c));
        assert!(ch.residue && ch.fns.is_empty());
        let d = "struct S {\n    x: u8,\n}\nfn f() {}\n";
        assert!(compare(Some(a), Some(d)).residue);
    }

    #[test]
    fn a_new_function_or_a_deleted_one_is_a_changed_name() {
        let a = "fn f() {}\nfn g() {}\n";
        let b = "fn f() {}\nfn h() {}\n";
        let c = compare(Some(a), Some(b));
        assert_eq!(c.fns, BTreeSet::from(["g".to_string(), "h".to_string()]));
        assert!(!c.residue);
    }

    #[test]
    fn test_functions_are_found_by_their_attribute() {
        let t = "fn helper() {}\n#[test]\nfn one() {}\n/// doc\n#[tokio::test(flavor = \"multi_thread\")]\n#[ignore]\nasync fn two() {}\n#[cfg(test)]\nfn three() {}\n";
        assert_eq!(
            test_fns(t),
            BTreeSet::from(["one".to_string(), "two".to_string()])
        );
    }

    #[test]
    fn a_new_test_added_to_a_file_is_a_changed_test_and_not_a_residue_change() {
        let a = "#[test]\nfn one() {}\n";
        let b = "#[test]\nfn one() {}\n\n#[test]\nfn two() {}\n";
        let c = compare(Some(a), Some(b));
        assert_eq!(c.tests, BTreeSet::from(["two".to_string()]));
        assert!(
            !c.residue,
            "the attribute above a function is the function's"
        );
    }

    #[test]
    fn a_new_file_lists_all_its_tests_and_a_gone_file_is_marked() {
        let t = "#[test]\nfn one() {}\nfn helper() {}\n";
        let c = compare(None, Some(t));
        assert!(c.is_new && !c.gone);
        assert_eq!(c.tests, BTreeSet::from(["one".to_string()]));
        let g = compare(Some(t), None);
        assert!(g.gone && g.fns.contains("one"));
    }

    #[test]
    fn same_named_methods_hash_together() {
        let a =
            "impl A {\n    fn new() -> A { A(1) }\n}\nimpl B {\n    fn new() -> B { B(2) }\n}\n";
        let b =
            "impl A {\n    fn new() -> A { A(1) }\n}\nimpl B {\n    fn new() -> B { B(3) }\n}\n";
        assert_eq!(
            compare(Some(a), Some(b)).fns,
            BTreeSet::from(["new".to_string()])
        );
    }
}
