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
    scan_lines(text, false)
}

/// [`code_lines`] with the inside of every string and character literal blanked to `_` (the
/// quotes stay), so that counting brackets sees only code.
pub(crate) fn masked_lines(text: &str) -> Vec<String> {
    scan_lines(text, true)
}

fn scan_lines(text: &str, mask: bool) -> Vec<String> {
    let lit = |c: char| if mask && c != '\n' { '_' } else { c };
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
                        let end = j.min(b.len() - 1);
                        for (k, &ch) in b[i..=end].iter().enumerate() {
                            put(
                                &mut lines,
                                if k == 0 || i + k == end { ch } else { lit(ch) },
                            );
                        }
                        i = j + 1;
                        continue;
                    } else if b.get(i + 2) == Some(&'\'') {
                        put(&mut lines, b[i]);
                        put(&mut lines, lit(b[i + 1]));
                        put(&mut lines, b[i + 2]);
                        i += 3;
                        continue;
                    }
                    put(&mut lines, c);
                } else {
                    put(&mut lines, c);
                }
            }
            St::Str => {
                if c == '\\' {
                    put(&mut lines, lit(c));
                    if let Some(n) = b.get(i + 1) {
                        put(&mut lines, lit(*n));
                    }
                    i += 2;
                    continue;
                }
                put(&mut lines, if c == '"' { c } else { lit(c) });
                if c == '"' {
                    st = St::Code;
                }
            }
            St::Raw(h) => {
                let closing = c == '"' && (1..=h).all(|k| b.get(i + k) == Some(&'#'));
                put(&mut lines, if closing { c } else { lit(c) });
                if closing {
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

/// The residue of a file as the lines [`residue_hash`] hashes, each with the number of the
/// top-level item it belongs to. An item runs to the line at which every bracket is closed and
/// the line ends in `;` or `}`; the attributes above it and a header over several lines belong
/// to it.
fn residue_units(text: &str) -> Vec<(String, usize)> {
    let code = code_lines(text);
    let masked = masked_lines(text);
    let mut inside = vec![false; code.len()];
    for (_, a, _, z) in spans_with_attrs(text, &code) {
        for l in a..=z {
            if let Some(x) = inside.get_mut(l as usize - 1) {
                *x = true;
            }
        }
    }
    let mut item_of = vec![0usize; code.len()];
    let (mut item, mut depth, mut closed) = (0usize, 0i32, false);
    for (i, m) in masked.iter().enumerate().take(code.len()) {
        if m.is_empty() {
            item_of[i] = item;
            continue;
        }
        if closed {
            item += 1;
            closed = false;
        }
        item_of[i] = item;
        for ch in m.chars() {
            match ch {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth -= 1,
                _ => {}
            }
        }
        if depth <= 0 && (m.ends_with(';') || m.ends_with('}')) {
            depth = 0;
            closed = true;
        }
    }
    let mut out = vec![];
    let mut attrs: Vec<(&str, usize)> = vec![];
    for (i, l) in code.iter().enumerate() {
        if inside[i] || l.is_empty() {
            continue;
        }
        if is_attr(l) {
            attrs.push((l, item_of[i]));
        } else if is_decl(l) {
            attrs.clear();
        } else {
            for (a, it) in attrs.drain(..) {
                out.push((a.to_string(), it));
            }
            out.push((l.clone(), item_of[i]));
        }
    }
    for (a, it) in attrs {
        out.push((a.to_string(), it));
    }
    out
}

/// The top-level `mod`/`use`/`extern crate` lines of `text`, each with the attributes standing
/// right above it (joined by newlines), in order. Lines inside functions are the function's own.
fn decl_entries(text: &str) -> Vec<String> {
    let code = code_lines(text);
    let mut inside = vec![false; code.len()];
    for (_, a, _, z) in spans_with_attrs(text, &code) {
        for l in a..=z {
            if let Some(x) = inside.get_mut(l as usize - 1) {
                *x = true;
            }
        }
    }
    let mut out = vec![];
    let mut attrs: Vec<&str> = vec![];
    for (i, l) in code.iter().enumerate() {
        if inside[i] || l.is_empty() {
            continue;
        }
        if is_attr(l) {
            attrs.push(l);
        } else if is_decl(l) {
            let mut e = attrs.join("\n");
            if !e.is_empty() {
                e.push('\n');
            }
            e.push_str(l);
            out.push(e);
            attrs.clear();
        } else {
            attrs.clear();
        }
    }
    out
}

/// A plain private `use ...;` entry: no attribute line, no `pub`, no glob, not `as _`.
fn is_plain_use(e: &str) -> bool {
    !e.contains('\n')
        && e.starts_with("use ")
        && !e.contains("::*")
        && !e.contains("*;")
        && !e.contains(" as _")
}

/// Did the declarations differ, is it only whole new plain `mod x;` lines (no attribute), and is
/// every added or removed entry a plain private `use` (decision 2636)?
fn decls_change(old: &str, new: &str) -> (bool, bool, bool) {
    let (o, n) = (decl_entries(old), decl_entries(new));
    if o == n {
        return (false, false, false);
    }
    let mut left = n;
    let mut removed: Vec<&String> = vec![];
    for e in &o {
        match left.iter().position(|x| x == e) {
            Some(i) => {
                left.remove(i);
            }
            None => removed.push(e),
        }
    }
    let uses_only = removed.iter().all(|e| is_plain_use(e)) && left.iter().all(|e| is_plain_use(e));
    if !removed.is_empty() {
        return (true, false, uses_only);
    }
    let plain_mods = left.iter().all(|e| {
        let l = e.strip_prefix("pub ").unwrap_or(e);
        l.starts_with("mod ") && !e.contains('\n')
    });
    (true, plain_mods, uses_only)
}

/// The `macro_rules!` definitions of `text` at the top level, by name, with their lines.
fn macro_items(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut groups: Vec<(usize, Vec<String>)> = vec![];
    for (l, it) in residue_units(text) {
        match groups.last_mut() {
            Some((i, g)) if *i == it => g.push(l),
            _ => groups.push((it, vec![l])),
        }
    }
    let mut out = BTreeMap::new();
    for (_, g) in groups {
        let head = g.iter().find(|l| !is_attr(l));
        if let Some(r) = head.and_then(|h| h.strip_prefix("macro_rules!")) {
            let name = ident_at_start(r.trim_start()).unwrap_or("").to_string();
            out.insert(name, g);
        }
    }
    out
}

/// The `macro_rules!` items that differ between the two texts: code expanded elsewhere, which the
/// coverage map cannot follow.
fn macros_changed(old: &str, new: &str) -> Vec<String> {
    let (o, n) = (macro_items(old), macro_items(new));
    let mut names: BTreeSet<&String> = o.keys().collect();
    names.extend(n.keys());
    names
        .into_iter()
        .filter(|k| o.get(*k) != n.get(*k))
        .map(|k| format!("macro_rules! {k}"))
        .collect()
}

/// The attributes a new item may carry and still be one nothing existing can reach: they add no
/// code to the program beyond the item itself (a derive's methods are the item's own).
const PLAIN_ATTRS: &[&str] = &[
    "derive",
    "doc",
    "allow",
    "warn",
    "cfg",
    "must_use",
    "inline",
    "deprecated",
    "repr",
    "serde",
];

/// Is this item (its residue lines in order) a plain new definition: a struct, enum, union,
/// const, static, type alias, trait or inherent `impl` block? Nothing that already exists can
/// name such an item, so what runs it must be new or changed code. A trait `impl` is not one: it
/// can give existing code a behaviour it did not have (a `Drop`, a `Deref`).
fn plain_new_item(units: &[&str]) -> bool {
    let mut head = None;
    for u in units {
        if let Some(a) = u.strip_prefix("#[") {
            let name = a
                .split(['(', ']', '='])
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches("::");
            if !PLAIN_ATTRS.contains(&name) {
                return false;
            }
        } else {
            head = Some(*u);
            break;
        }
    }
    let Some(h) = head else { return false };
    let mut h = h.trim_start();
    if let Some(r) = h.strip_prefix("pub") {
        h = r.trim_start();
        if h.starts_with('(') {
            h = h.split_once(')').map_or("", |(_, r)| r.trim_start());
        }
    }
    let word = h.split(|c: char| !(c.is_alphanumeric() || c == '_')).next();
    match word {
        Some("struct" | "enum" | "union" | "const" | "static" | "type" | "trait") => true,
        Some("impl") => {
            let header: String = units
                .iter()
                .filter(|u| !u.starts_with("#["))
                .copied()
                .collect::<Vec<_>>()
                .join(" ");
            let header = header.split('{').next().unwrap_or("");
            !header.split_whitespace().any(|w| w == "for")
        }
        _ => false,
    }
}

/// Did `new` differ from `old` outside the functions only by whole new items ([`plain_new_item`]),
/// with every residue line of `old` still there and no item of `old` touched? Such a change
/// selects no test by itself: an item that did not exist cannot be reached by code that did not
/// change. Anything else (a field added to a struct, an element to a list, a line changed) is not.
pub fn residue_only_new_items(old: &str, new: &str) -> bool {
    let (o, n) = (residue_units(old), residue_units(new));
    let mut kept = vec![false; n.len()];
    let mut j = 0;
    for (t, _) in &o {
        loop {
            let Some(u) = n.get(j) else { return false };
            j += 1;
            if u.0 == *t {
                kept[j - 1] = true;
                break;
            }
        }
    }
    let touched: BTreeSet<usize> = n
        .iter()
        .zip(&kept)
        .filter(|(_, k)| **k)
        .map(|(u, _)| u.1)
        .collect();
    let mut added: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
    for ((t, it), k) in n.iter().zip(&kept) {
        if !*k {
            if touched.contains(it) {
                return false;
            }
            added.entry(*it).or_default().push(t);
        }
    }
    !added.is_empty() && added.values().all(|u| plain_new_item(u))
}

/// What a change outside the functions of one file comes to, item by item (decision 2292).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemsChange {
    /// The items whose text differs (or that came or went), as `kind name`: `struct Config`.
    pub items: Vec<String>,
    /// The words code must contain to reach a changed item: its name (old and new), and for a
    /// struct or enum the names of the fields and variants on the lines that differ.
    pub words: BTreeSet<String>,
}

/// The residue change when it can be told per item, else why the whole file counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResidueChange {
    Items(ItemsChange),
    WholeFile(String),
}

/// Attributes a changed type may carry and still be judged by its name: a derive of these adds
/// nothing a function not naming the type could reach.
const QUIET_DERIVES: &[&str] = &["Debug", "Clone", "Copy", "Default", "PartialEq", "Eq"];

const ITEM_KEYWORDS: &[&str] = &["struct", "enum", "union", "const", "static", "type"];

fn ident_at_start(l: &str) -> Option<&str> {
    let end = l
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(l.len());
    (end > 0).then(|| &l[..end])
}

fn strip_vis(l: &str) -> &str {
    let mut h = l.trim_start();
    if let Some(r) = h.strip_prefix("pub") {
        if r.is_empty() || r.starts_with(char::is_whitespace) || r.starts_with('(') {
            h = r.trim_start();
            if h.starts_with('(') {
                h = h.split_once(')').map_or("", |(_, r)| r.trim_start());
            }
        }
    }
    h
}

/// The kind and name of a residue item from its head line: `struct Config`, `const N`. `None` for
/// everything else (`impl`, `trait`, `macro_rules!`, `extern`, a bare macro call, ...).
fn item_name(head: &str) -> Option<(&'static str, String)> {
    let h = strip_vis(head);
    let word = ident_at_start(h)?;
    let kind = ITEM_KEYWORDS.iter().find(|k| **k == word)?;
    let rest = h[word.len()..].trim_start();
    let rest = rest.strip_prefix("mut ").map_or(rest, str::trim_start);
    let name = ident_at_start(rest)?;
    if name == "_" {
        return None;
    }
    Some((kind, name.to_string()))
}

/// The residue split into named items. `Err` says why it cannot be: an item it cannot name keeps
/// its text as an `other` entry, kept in order.
type NamedItems = (BTreeMap<String, Vec<String>>, Vec<Vec<String>>);

fn residue_items(text: &str) -> Result<NamedItems, String> {
    let units = residue_units(text);
    let mut groups: Vec<(usize, Vec<String>)> = vec![];
    for (l, it) in units {
        match groups.last_mut() {
            Some((i, g)) if *i == it => g.push(l),
            _ => groups.push((it, vec![l])),
        }
    }
    let mut named: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut other = vec![];
    for (_, g) in groups {
        let head = g.iter().find(|l| !is_attr(l));
        match head.and_then(|h| item_name(h)) {
            Some((kind, name)) => {
                let key = format!("{kind} {name}");
                if named.insert(key.clone(), g).is_some() {
                    return Err(format!("`{key}` is defined more than once in the file"));
                }
            }
            None => other.push(g),
        }
    }
    Ok((named, other))
}

fn attrs_of(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .map(String::as_str)
        .take_while(|l| is_attr(l))
        .collect()
}

/// Is every attribute of the item one that adds no behaviour beyond the item's own text?
fn quiet_attrs(attrs: &[&str]) -> bool {
    attrs.iter().all(|a| {
        let Some(inner) = a.strip_prefix("#[") else {
            return false;
        };
        let name = inner.split(['(', ']', '=']).next().unwrap_or("").trim();
        match name {
            "derive" => inner
                .split_once('(')
                .map_or("", |(_, r)| r)
                .split(')')
                .next()
                .unwrap_or("")
                .split(',')
                .map(|d| d.trim().rsplit("::").next().unwrap_or("").trim())
                .filter(|d| !d.is_empty())
                .all(|d| QUIET_DERIVES.contains(&d)),
            "doc" | "allow" | "warn" | "must_use" | "deprecated" => true,
            _ => false,
        }
    })
}

/// Compare what `old` and `new` hold outside their functions item by item. A struct, enum, union,
/// const, static or type alias that changed, came or went is an item; the words reaching it are
/// its name and the names of the fields or variants that differ. Anything else that changed (an
/// `impl` header, a trait, a `macro_rules!`, an item that cannot be named, a changed attribute
/// other than a quiet derive, a tuple struct) makes the whole file count, with the reason.
pub fn residue_change(old: &str, new: &str) -> ResidueChange {
    let whole = |why: &str| ResidueChange::WholeFile(why.to_string());
    let ((on, oo), (nn, no)) = match (residue_items(old), residue_items(new)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return ResidueChange::WholeFile(e),
    };
    if oo != no {
        return whole("an impl, trait, macro or unnamed item changed");
    }
    let mut out = ItemsChange::default();
    let keys: BTreeSet<&String> = on.keys().chain(nn.keys()).collect();
    for k in keys {
        let (o, n) = (on.get(k), nn.get(k));
        if o == n {
            continue;
        }
        let empty = vec![];
        let (ol, nl) = (o.unwrap_or(&empty), n.unwrap_or(&empty));
        let (oa, na) = (attrs_of(ol), attrs_of(nl));
        if (o.is_some() && !quiet_attrs(&oa)) || (n.is_some() && !quiet_attrs(&na)) {
            return ResidueChange::WholeFile(format!(
                "`{k}` has an attribute that can change behaviour"
            ));
        }
        let (kind, name) = k.split_once(' ').unwrap_or(("", k));
        out.items.push(k.clone());
        out.words.insert(name.to_string());
        if matches!(kind, "struct" | "enum" | "union") {
            let body = |l: &[String]| -> Vec<String> {
                l.iter().filter(|x| !is_attr(x)).cloned().collect()
            };
            let (ob, nb) = (body(ol), body(nl));
            let tuple = |b: &[String]| {
                b.first()
                    .is_some_and(|h| h.split(['{', ';']).next().unwrap_or("").contains('('))
            };
            if tuple(&ob) || tuple(&nb) {
                return ResidueChange::WholeFile(format!("`{k}` is a tuple struct"));
            }
            let (os, ns): (BTreeSet<&String>, BTreeSet<&String>) =
                (ob.iter().collect(), nb.iter().collect());
            for l in os.symmetric_difference(&ns) {
                let l = strip_vis(l);
                if let Some(w) = ident_at_start(l) {
                    if !ITEM_KEYWORDS.contains(&w) {
                        out.words.insert(w.to_string());
                    }
                }
            }
        }
    }
    ResidueChange::Items(out)
}

/// The identifiers each function of `text` names, by bare name (functions of one name pool
/// theirs), with those of the headers of the blocks around it (an `impl Config {` names `Config`
/// for the methods in it). Comments do not count; string contents do (a word in a string widens a
/// pick, never narrows it).
pub fn fn_mentions(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let code = code_lines(text);
    let masked = masked_lines(text);
    let idents = |l: &str, into: &mut BTreeSet<String>| {
        let mut cur = String::new();
        for c in l.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                cur.push(c);
            } else if !cur.is_empty() {
                into.insert(std::mem::take(&mut cur));
            }
        }
    };
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, a, _, z) in spans_with_attrs(text, &code) {
        let set = out.entry(name).or_default();
        for l in &code[a as usize - 1..(z as usize).min(code.len())] {
            idents(l, set);
        }
        // The blocks around it: walk up, matching braces, to each line that opens one.
        let mut bal = 0i32;
        let mut i = a as usize - 1;
        while i > 0 {
            i -= 1;
            let m = &masked[i];
            for ch in m.chars().rev() {
                match ch {
                    '}' => bal += 1,
                    '{' if bal > 0 => bal -= 1,
                    '{' => {
                        let mut h = i;
                        idents(&code[h], set);
                        while h > 0 {
                            let p = &masked[h - 1];
                            if p.is_empty() || p.ends_with([';', '{', '}']) || is_attr(p) {
                                break;
                            }
                            h -= 1;
                            idents(&code[h], set);
                        }
                        bal = 0;
                    }
                    _ => {}
                }
            }
        }
    }
    out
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
    /// The residue differs only by whole new plain items ([`residue_only_new_items`]).
    pub residue_new_items: bool,
    /// For a residue change: what it comes to item by item, or why the whole file counts
    /// ([`residue_change`]).
    pub residue_items: Option<ResidueChange>,
    /// A `mod`/`use`/`pub use`/`extern crate` line, or an attribute right above one, was added,
    /// removed or changed: the coverage map cannot follow what an import or a module line does.
    pub decls: bool,
    /// Of `decls`: the only difference is whole new `mod x;` lines without attributes.
    pub mods_added_only: bool,
    /// Of `decls`: every added, removed or changed entry is a plain private `use` (no `pub`, no
    /// attribute, no glob, not `as _`), so the file's own tests are the pick (decision 2636).
    pub uses_only: bool,
    /// Changed items the coverage map cannot follow (a `macro_rules!`), as `macro_rules! name`.
    pub unmodelled: Vec<String>,
    /// There was no old text: the file is new.
    pub is_new: bool,
    /// There is no new text: the file is gone.
    pub gone: bool,
}

impl Change {
    /// Nothing that runs differs (a comment or a blank line).
    pub fn is_nothing(&self) -> bool {
        self.fns.is_empty()
            && !self.residue
            && !self.decls
            && self.unmodelled.is_empty()
            && !self.is_new
            && !self.gone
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
    c.residue_new_items =
        c.residue && matches!((old, new), (Some(o), Some(n)) if residue_only_new_items(o, n));
    if let (true, Some(o), Some(n)) = (c.residue, old, new) {
        c.residue_items = Some(residue_change(o, n));
    }
    if let (Some(o), Some(n)) = (old, new) {
        (c.decls, c.mods_added_only, c.uses_only) = decls_change(o, n);
        c.unmodelled = macros_changed(o, n);
    }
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
    fn mod_and_use_lines_are_declaration_changes_and_a_const_is_residue() {
        let a = "use a::b;\nmod x;\nfn f() {}\n";
        let b = "use a::b;\nuse c::d;\n#[cfg(test)]\nmod x;\npub mod y;\nfn f() {}\n";
        let ch = compare(Some(a), Some(b));
        assert!(ch.decls && !ch.is_nothing() && !ch.residue);
        let c = "use a::b;\nconst N: u32 = 3;\nfn f() {}\n";
        let ch = compare(Some(a), Some(c));
        assert!(ch.residue && ch.fns.is_empty() && ch.decls);
        let d = "struct S {\n    x: u8,\n}\nfn f() {}\n";
        assert!(compare(Some(a), Some(d)).residue);
        // A comment or blank line is still nothing.
        let e = "// x\n\nuse a::b;\nmod x;\nfn f() {}\n";
        assert!(compare(Some(a), Some(e)).is_nothing());
    }

    #[test]
    fn only_plain_private_use_changes_are_uses_only() {
        let u = |a: &str, b: &str| compare(Some(a), Some(b));
        let c = u("use a::X;\n", "use b::X;\n");
        assert!(c.decls && c.uses_only);
        for (a, b) in [
            ("pub use a::X;\n", "pub use b::X;\n"),
            ("use a::X;\n", "use a::*;\n"),
            ("use a::X;\n", "use a::X as _;\n"),
            ("use a::X;\n", "#[cfg(x)]\nuse a::X;\n"),
            ("mod x;\n", "mod x;\nmod y;\n"),
            ("use a::X;\n", "pub(crate) use a::X;\n"),
        ] {
            let c = u(a, b);
            assert!(c.decls && !c.uses_only, "{a:?} -> {b:?}");
        }
        let c = u("use a::X;\n", "use b::X;\nmod y;\n");
        assert!(c.decls && !c.uses_only);
    }

    #[test]
    fn a_pub_use_swap_and_a_changed_cfg_on_a_mod_line_set_decls() {
        let c = compare(Some("pub use a::X;\n"), Some("pub use b::X;\n"));
        assert!(c.decls && !c.mods_added_only && !c.is_nothing());
        let c = compare(
            Some("#[cfg(test)]\nmod x;\n"),
            Some("#[cfg(feature = \"y\")]\nmod x;\n"),
        );
        assert!(c.decls && !c.is_nothing());
        let c = compare(Some("mod a;\n"), Some("mod a;\nmod b;\n"));
        assert!(c.decls && c.mods_added_only);
    }

    #[test]
    fn a_changed_macro_is_unmodelled() {
        let a = "macro_rules! m {\n    () => { 1 };\n}\nfn f() {}\n";
        let b = "macro_rules! m {\n    () => { 2 };\n}\nfn f() {}\n";
        let c = compare(Some(a), Some(b));
        assert_eq!(c.unmodelled, vec!["macro_rules! m".to_string()]);
        assert!(!c.is_nothing());
        assert!(compare(Some(a), Some(a)).unmodelled.is_empty());
    }

    #[test]
    fn whole_new_plain_items_are_residue_but_only_new_items() {
        let a = "use a::b;\n#[derive(Clone)]\npub struct Old {\n    x: u8,\n}\nconst N: u32 = 1;\nfn f() {}\n";
        // A new struct, a new const and a new inherent impl with a method.
        let b = "use a::b;\n#[derive(Clone)]\npub struct Old {\n    x: u8,\n}\nconst N: u32 = 1;\n/// New.\n#[derive(Clone, Debug, Default)]\npub struct Fresh {\n    y: u8,\n}\nimpl Fresh {\n    pub fn get(&self) -> u8 {\n        self.y\n    }\n}\npub const M: &str = \"a { b\";\nfn f() {}\n";
        let c = compare(Some(a), Some(b));
        assert!(c.residue && c.residue_new_items, "{c:?}");
        // A field added to an existing struct touches an old item.
        let field = "use a::b;\n#[derive(Clone)]\npub struct Old {\n    x: u8,\n    z: u8,\n}\nconst N: u32 = 1;\nfn f() {}\n";
        let c = compare(Some(a), Some(field));
        assert!(c.residue && !c.residue_new_items);
        // A line of an old item changed or gone.
        let changed = "use a::b;\n#[derive(Clone)]\npub struct Old {\n    x: u8,\n}\nconst N: u32 = 2;\nfn f() {}\n";
        assert!(!compare(Some(a), Some(changed)).residue_new_items);
        let derive = "use a::b;\n#[derive(Clone, Debug)]\npub struct Old {\n    x: u8,\n}\nconst N: u32 = 1;\nfn f() {}\n";
        assert!(!compare(Some(a), Some(derive)).residue_new_items);
        let gone = "use a::b;\nconst N: u32 = 1;\nfn f() {}\n";
        assert!(!compare(Some(a), Some(gone)).residue_new_items);
        // A new item and a change to an old one together are not new items only.
        let both = "use a::b;\n#[derive(Clone)]\npub struct Old {\n    x: u8,\n    z: u8,\n}\nconst N: u32 = 1;\nconst K: u32 = 2;\nfn f() {}\n";
        assert!(!compare(Some(a), Some(both)).residue_new_items);
    }

    #[test]
    fn a_trait_impl_a_macro_or_an_odd_attribute_is_not_a_plain_new_item() {
        let a = "const N: u32 = 1;\nfn f() {}\n";
        for add in [
            "struct D;\nimpl Drop for D {\n    fn drop(&mut self) {}\n}\n",
            "inventory::submit! {\n    Thing(1)\n}\n",
            "macro_rules! m {\n    () => {};\n}\n",
            "#[used]\nstatic S: u8 = 1;\n",
            "mod inner {\n    pub const A: u8 = 1;\n}\n",
        ] {
            let b = format!("{a}{add}");
            let c = compare(Some(a), Some(&b));
            assert!(c.residue && !c.residue_new_items, "{add}");
        }
        // Brackets inside strings and characters do not end or open an item.
        let b = format!(
            "{a}pub const Q: &str = \"}}\";\nconst C: char = '{{';\nstatic L: [u8; 1] = [1];\n"
        );
        assert!(compare(Some(a), Some(&b)).residue_new_items);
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

    fn items(old: &str, new: &str) -> ItemsChange {
        match residue_change(old, new) {
            ResidueChange::Items(i) => i,
            ResidueChange::WholeFile(w) => panic!("whole file: {w}"),
        }
    }

    fn whole(old: &str, new: &str) -> String {
        match residue_change(old, new) {
            ResidueChange::WholeFile(w) => w,
            ResidueChange::Items(i) => panic!("items: {i:?}"),
        }
    }

    const CFG: &str = "pub struct Config {\n    pub a: u32,\n}\npub const N: u32 = 1;\nfn f() {}\n";

    #[test]
    fn a_changed_struct_field_is_one_item_named_with_its_field() {
        let new = CFG.replace("pub a: u32,", "pub a: u32,\n    pub extra: bool,");
        let i = items(CFG, &new);
        assert_eq!(i.items, vec!["struct Config".to_string()]);
        assert_eq!(
            i.words,
            BTreeSet::from(["Config".to_string(), "extra".to_string()])
        );
    }

    #[test]
    fn a_renamed_const_names_the_old_and_the_new() {
        let new = CFG.replace("pub const N:", "pub const M:");
        let i = items(CFG, &new);
        assert_eq!(i.items, vec!["const M".to_string(), "const N".to_string()]);
        assert_eq!(i.words, BTreeSet::from(["M".to_string(), "N".to_string()]));
    }

    #[test]
    fn impl_headers_traits_macros_and_risky_attributes_make_the_file_count() {
        let a = "struct X;\nimpl Tr for X {\n    fn f(&self) {}\n}\n";
        let b = a.replace("impl Tr for X", "impl Other for X");
        assert!(whole(a, &b).contains("impl"));
        let t = "trait T {\n    fn a();\n}\n";
        assert!(whole(t, &t.replace("fn a();", "fn a(); fn b();")).contains("trait"));
        let m = "macro_rules! m {\n    () => { 1 };\n}\n";
        assert!(whole(m, &m.replace('1', "2")).contains("macro"));
        let d = "#[derive(Debug)]\nstruct S {\n    a: u32,\n}\n";
        let e = "#[derive(Debug, Serialize)]\nstruct S {\n    a: u32,\n}\n";
        assert!(whole(d, e).contains("attribute"));
        let q = "struct P(u32);\n";
        assert!(whole(q, "struct P(u64);\n").contains("tuple"));
    }

    #[test]
    fn compare_carries_the_item_change() {
        let new = CFG.replace("pub a: u32,", "pub a: u64,");
        let c = compare(Some(CFG), Some(&new));
        assert!(c.residue);
        assert!(matches!(c.residue_items, Some(ResidueChange::Items(_))));
        assert!(compare(Some(CFG), Some(CFG)).residue_items.is_none());
    }

    #[test]
    fn mentions_include_the_block_headers_around_a_method() {
        let t = "struct Config {\n    a: u32,\n}\nimpl Config {\n    fn get(&self) -> u32 {\n        self.a\n    }\n}\nfn free() {\n    other();\n}\n";
        let m = fn_mentions(t);
        assert!(m["get"].contains("Config") && m["get"].contains("a"));
        assert!(m["free"].contains("other") && !m["free"].contains("Config"));
    }
}
