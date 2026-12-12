// SPDX-License-Identifier: GPL-3.0-or-later

//! A key-wise three-way merge of JSON object files (task 1550), for conflicted files a project
//! lists in `json_union` (localisation catalogues: two sides add different keys to one object).
//!
//! The merge resolves only when all three versions are JSON objects and every key was added,
//! changed or removed on one side only, or changed identically on both. Anything else is left
//! conflicted. The text is not re-serialised: member values keep the bytes they had, and the
//! layout (indentation, separators, trailing newline) comes from our side.

use crate::git;
use std::path::Path;

/// A JSON object split into its layout and its members, in file order.
struct Obj {
    /// Everything up to the first key (`{` and its whitespace).
    prefix: String,
    /// The text between one member's value and the next key (`,\n  `).
    sep: Option<String>,
    /// Everything after the last value (whitespace, `}`, trailing newline).
    suffix: String,
    /// Key, raw value text, and the raw `"key": value` text.
    members: Vec<(String, String, String)>,
}

fn ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// The index just past the string that starts at `i` (a `"`).
fn string_end(b: &[u8], mut i: usize) -> Option<usize> {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// The index just past the value that starts at `i`.
fn value_end(b: &[u8], i: usize) -> Option<usize> {
    match *b.get(i)? {
        b'"' => string_end(b, i),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut j = i;
            while j < b.len() {
                match b[j] {
                    b'"' => j = string_end(b, j)? - 1,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(j + 1);
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            None
        }
        _ => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r')
            {
                j += 1;
            }
            (j > i).then_some(j)
        }
    }
}

fn parse(text: &str) -> Option<Obj> {
    // The whole text must be valid JSON, and an object.
    if !serde_json::from_str::<serde_json::Value>(text)
        .ok()?
        .is_object()
    {
        return None;
    }
    let b = text.as_bytes();
    let open = ws(b, 0);
    if b.get(open) != Some(&b'{') {
        return None;
    }
    let mut i = ws(b, open + 1);
    let prefix_end = i;
    let mut members: Vec<(String, String, String)> = vec![];
    let mut sep = None;
    if b.get(i) == Some(&b'}') {
        return Some(Obj {
            prefix: text[..prefix_end].to_string(),
            sep: None,
            suffix: text[prefix_end..].to_string(),
            members,
        });
    }
    let mut last_end;
    loop {
        let kend = string_end(b, i)?;
        let key: String = serde_json::from_str(&text[i..kend]).ok()?;
        if members.iter().any(|(k, _, _)| *k == key) {
            return None; // duplicate keys: no safe meaning
        }
        let colon = ws(b, kend);
        if b.get(colon) != Some(&b':') {
            return None;
        }
        let vstart = ws(b, colon + 1);
        let vend = value_end(b, vstart)?;
        members.push((
            key,
            text[vstart..vend].to_string(),
            text[i..vend].to_string(),
        ));
        last_end = vend;
        let after = ws(b, vend);
        match b.get(after)? {
            b',' => {
                let next = ws(b, after + 1);
                if sep.is_none() {
                    sep = Some(text[vend..next].to_string());
                }
                i = next;
            }
            b'}' => break,
            _ => return None,
        }
    }
    Some(Obj {
        prefix: text[..prefix_end].to_string(),
        sep,
        suffix: text[last_end..].to_string(),
        members,
    })
}

impl Obj {
    fn get(&self, k: &str) -> Option<&str> {
        self.members
            .iter()
            .find(|(m, _, _)| m == k)
            .map(|(_, v, _)| v.as_str())
    }
}

fn same(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            x == y
                || matches!((serde_json::from_str::<serde_json::Value>(x),
                    serde_json::from_str::<serde_json::Value>(y)), (Ok(p), Ok(q)) if p == q)
        }
        _ => false,
    }
}

/// The key-wise union of `ours` and `theirs` against `base`, or `None` when it needs judgement.
pub fn merge(base: &str, ours: &str, theirs: &str) -> Option<String> {
    let (o, t) = (parse(ours)?, parse(theirs)?);
    // An add/add conflict has no base: treat it as an empty object.
    let b = if base.trim().is_empty() {
        Obj {
            prefix: String::new(),
            sep: None,
            suffix: String::new(),
            members: vec![],
        }
    } else {
        parse(base)?
    };
    let mut keys: Vec<(String, Option<String>)> = vec![];
    // Ours' order first (resolved value, or dropped).
    let resolve = |k: &str| -> Option<Option<String>> {
        let (bv, ov, tv) = (b.get(k), o.get(k), t.get(k));
        if same(ov, tv) {
            Some(ov.map(String::from))
        } else if same(ov, bv) {
            Some(tv.map(String::from))
        } else if same(tv, bv) {
            Some(ov.map(String::from))
        } else {
            None
        }
    };
    for (k, _, _) in &o.members {
        keys.push((k.clone(), resolve(k)?));
    }
    // Their keys ours lacks, at the end, in their own order.
    for (k, _, _) in &t.members {
        if o.get(k).is_none() {
            let v = resolve(k)?;
            keys.push((k.clone(), v));
        }
    }
    // The raw `"key": value` text of a kept member, from the side its value came from.
    let entry = |k: &str, v: &str| -> String {
        [&o, &t]
            .iter()
            .find_map(|side| {
                side.members
                    .iter()
                    .find(|(m, mv, _)| m == k && mv == v)
                    .map(|(_, _, e)| e.clone())
            })
            .unwrap_or_else(|| format!("{}: {v}", serde_json::to_string(k).unwrap_or_default()))
    };
    let kept: Vec<String> = keys
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| entry(&k, &v)))
        .collect();
    // Layout from ours, or theirs when ours has too little to show it.
    let lay = if o.sep.is_some() || t.sep.is_none() {
        &o
    } else {
        &t
    };
    let sep = lay.sep.clone().unwrap_or_else(|| {
        let lead = lay.prefix.trim_start().strip_prefix('{').unwrap_or("");
        format!(",{lead}")
    });
    let mut out = String::new();
    if kept.is_empty() {
        out.push_str(&o.prefix);
        out.push_str(&o.suffix);
        return Some(out);
    }
    out.push_str(if o.members.is_empty() {
        &lay.prefix
    } else {
        &o.prefix
    });
    for (n, e) in kept.iter().enumerate() {
        if n > 0 {
            out.push_str(&sep);
        }
        out.push_str(e);
    }
    out.push_str(if o.members.is_empty() {
        &lay.suffix
    } else {
        &o.suffix
    });
    // The result must be valid JSON.
    serde_json::from_str::<serde_json::Value>(&out).ok()?;
    Some(out)
}

/// `*` and `?` stay inside a path segment; `**` crosses `/`.
pub fn glob_match(pat: &str, path: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(b'*') if p.get(1) == Some(&b'*') => {
                let rest = &p[2..];
                let rest = rest.strip_prefix(b"/").unwrap_or(rest);
                (0..=s.len()).any(|i| go(rest, &s[i..]))
            }
            Some(b'*') => (0..=s.len())
                .take_while(|&i| i == 0 || s[i - 1] != b'/')
                .any(|i| go(&p[1..], &s[i..])),
            Some(b'?') => s.first().is_some_and(|c| *c != b'/') && go(&p[1..], &s[1..]),
            Some(c) => s.first() == Some(c) && go(&p[1..], &s[1..]),
        }
    }
    go(pat.as_bytes(), path.as_bytes())
}

/// A staged version of a file during a conflicted merge, byte for byte (`None` if absent).
fn stage(wt: &Path, n: u8, path: &str) -> Option<String> {
    let mut cmd = git::command_in(wt);
    cmd.args(["show", &format!(":{n}:{path}")]).current_dir(wt);
    let o = crate::proc::output(&mut cmd, git::default_deadline()).ok()?;
    if !o.status.success() {
        return None;
    }
    String::from_utf8(o.stdout).ok()
}

/// Resolve the conflicted `files` (newline-separated) that match a `globs` pattern and merge
/// key-wise: the result is written and staged. Returns the files that are still conflicted.
pub fn resolve_files(wt: &Path, globs: &[String], files: &str) -> Vec<String> {
    let mut left = vec![];
    for f in files.lines().map(str::trim).filter(|f| !f.is_empty()) {
        let done = globs.iter().any(|g| glob_match(g, f)) && try_file(wt, f);
        if !done {
            left.push(f.to_string());
        }
    }
    left
}

fn try_file(wt: &Path, f: &str) -> bool {
    let (Some(ours), Some(theirs)) = (stage(wt, 2, f), stage(wt, 3, f)) else {
        return false;
    };
    let base = stage(wt, 1, f).unwrap_or_default();
    let Some(merged) = merge(&base, &ours, &theirs) else {
        return false;
    };
    std::fs::write(wt.join(f), merged).is_ok() && git::run(wt, &["add", "--", f]).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "{\n  \"a\": \"1\",\n  \"c\": \"3\"\n}\n";

    #[test]
    fn disjoint_additions_merge_and_keep_layout() {
        let ours = "{\n  \"a\": \"1\",\n  \"b\": \"2\",\n  \"c\": \"3\"\n}\n";
        let theirs = "{\n  \"a\": \"1\",\n  \"c\": \"3\",\n  \"d\": \"4\"\n}\n";
        let m = merge(BASE, ours, theirs).unwrap();
        assert_eq!(
            m,
            "{\n  \"a\": \"1\",\n  \"b\": \"2\",\n  \"c\": \"3\",\n  \"d\": \"4\"\n}\n"
        );
    }

    #[test]
    fn their_new_keys_keep_their_relative_order() {
        let ours = "{\n  \"a\": \"1\",\n  \"c\": \"3\",\n  \"z\": \"9\"\n}\n";
        let theirs = "{\n  \"a\": \"1\",\n  \"x\": \"7\",\n  \"y\": \"8\",\n  \"c\": \"3\"\n}\n";
        let m = merge(BASE, ours, theirs).unwrap();
        let v: Vec<&str> = m.lines().filter_map(|l| l.split('"').nth(1)).collect();
        assert_eq!(v, ["a", "c", "z", "x", "y"]);
    }

    #[test]
    fn the_same_key_with_different_values_stays_conflicted() {
        let ours = "{\n  \"a\": \"1\",\n  \"c\": \"X\"\n}\n";
        let theirs = "{\n  \"a\": \"1\",\n  \"c\": \"Y\"\n}\n";
        assert!(merge(BASE, ours, theirs).is_none());
    }

    #[test]
    fn the_same_key_with_the_same_value_merges() {
        let ours = "{\n  \"a\": \"1\",\n  \"c\": \"3\",\n  \"n\": \"N\"\n}\n";
        let theirs = "{\n  \"a\": \"1\",\n  \"c\": \"3\",\n  \"n\": \"N\",\n  \"m\": \"M\"\n}\n";
        let m = merge(BASE, ours, theirs).unwrap();
        assert!(m.contains("\"n\": \"N\"") && m.contains("\"m\": \"M\""));
    }

    #[test]
    fn a_change_on_one_side_wins_and_a_removal_holds() {
        let ours = "{\n  \"a\": \"A\",\n  \"c\": \"3\"\n}\n";
        let theirs = "{\n  \"a\": \"1\"\n}\n";
        assert_eq!(merge(BASE, ours, theirs).unwrap(), "{\n  \"a\": \"A\"\n}\n");
    }

    #[test]
    fn non_objects_and_invalid_files_stay_conflicted() {
        assert!(merge("[1]", "[1,2]", "[1,3]").is_none());
        assert!(merge(BASE, "{\"a\": ", BASE).is_none());
        assert!(merge(BASE, BASE, "<<<<<<< ours\n{}").is_none());
        assert!(merge(BASE, "{\"a\":1,\"a\":2}", BASE).is_none());
    }

    #[test]
    fn nested_values_and_missing_trailing_newline_survive() {
        let base = "{\"a\": {\"x\": [1, \"}\"]}}";
        let ours = "{\"a\": {\"x\": [1, \"}\"]}, \"b\": 1}";
        let theirs = "{\"a\": {\"x\": [1, \"}\"]}, \"c\": 2}";
        assert_eq!(
            merge(base, ours, theirs).unwrap(),
            "{\"a\": {\"x\": [1, \"}\"]}, \"b\": 1, \"c\": 2}"
        );
    }

    #[test]
    fn add_add_without_a_base_merges() {
        let m = merge("", "{\n  \"a\": 1\n}\n", "{\n  \"b\": 2\n}\n").unwrap();
        assert_eq!(m, "{\n  \"a\": 1,\n  \"b\": 2\n}\n");
    }

    #[test]
    fn globs() {
        let g = "S/Resources/Localizations/*.json";
        assert!(glob_match(g, "S/Resources/Localizations/ar.json"));
        assert!(!glob_match(g, "S/Resources/Localizations/x/ar.json"));
        assert!(!glob_match(g, "S/Resources/Other/ar.json"));
        assert!(glob_match("**/*.json", "a/b/c.json"));
    }
}
