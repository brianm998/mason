// SPDX-License-Identifier: GPL-3.0-or-later

//! Semantic overlaps (#2926): two changes that merge without a text conflict and still do not
//! compile (or decode) together. A light parse of a unified diff (read with a lot of context, so
//! a struct or function is whole in its hunk) says which structs gained or lost fields, which
//! functions changed their parameters, which struct literals and calls were added, and which
//! proto field numbers were taken. Then:
//!
//! - (a) a struct's fields change while other code builds or destructures it without `..`
//!   ([`against_sites`] for code already in a tree, [`between`] for another waiting task);
//! - (b) a function's parameters change while another task adds a call that can be to it
//!   (same function: its `impl`, trait or module, not only its name; see `fns`);
//! - (c) two tasks add the same field number to one proto message.
//!
//! The parse is textual: no macros, no `Self { .. }` literals, structs only (not enum variants),
//! and a struct whose header is outside the hunk is not seen. A miss is "no finding", never a
//! wrong one, except that a name shared by two unrelated structs in different modules matches.
//! One such case is told apart: an unqualified literal in a file that declares its own struct of
//! that name builds the local struct (a local item shadows a glob import, and a named import of
//! the same name would not compile), so it is not a site of a struct changed in another file.

mod fns;

pub use fns::{Call, Changed, FileFacts, Owner, Qual};

use crate::git;
use crate::proc;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The fields a struct gained and lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldChange {
    pub added: BTreeSet<String>,
    pub removed: BTreeSet<String>,
    /// The files whose struct of this name changed.
    pub defined_in: BTreeSet<String>,
}

/// A place that builds or destructures a struct with braces: `Name { .. }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub name: String,
    pub path: String,
    pub line: usize,
    /// The body has a `..` (struct update or rest pattern): new fields cannot break it.
    pub rest: bool,
    /// The fields the body names.
    pub fields: BTreeSet<String>,
    /// The line is one the diff added.
    pub added: bool,
    /// Unqualified, in a file that declares its own struct of this name: it builds that one.
    pub local: bool,
    /// The lowercase module segment written right before the name (`run` in `suites::run::Ran {`).
    pub qualifier: Option<String>,
    /// The module segment of each `use` in the file that imports this name.
    pub imports: Vec<String>,
    /// The module segment of each glob `use` in the file.
    pub globs: Vec<String>,
}

/// What a diff changes, in the terms above.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Symbols {
    pub structs: BTreeMap<String, FieldChange>,
    /// The names of the functions whose parameter list changed.
    pub fns: BTreeSet<String>,
    /// Those functions, each with what it belongs to.
    pub changed: Vec<Changed>,
    /// Calls on added lines, by name.
    pub calls: BTreeMap<String, Vec<Call>>,
    /// What each Rust file of the diff declares and imports.
    pub files: BTreeMap<String, FileFacts>,
    /// Other names that types and traits go by (`as`, `type`).
    pub aliases: BTreeSet<(String, String)>,
    /// Struct literals and patterns on added lines.
    pub literals: Vec<Site>,
    /// `(message, field number)` the diff adds.
    pub proto: BTreeSet<(String, u32)>,
}

impl Symbols {
    pub fn is_empty(&self) -> bool {
        self.structs.is_empty()
            && self.fns.is_empty()
            && self.calls.is_empty()
            && self.literals.is_empty()
            && self.proto.is_empty()
    }

    /// The struct names whose fields change.
    pub fn changed_structs(&self) -> BTreeSet<String> {
        self.structs.keys().cloned().collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// (a) a struct's fields change under a literal elsewhere.
    Literal,
    /// (b) a function's parameters change under a new call.
    Params,
    /// (c) the same proto field number.
    ProtoNumber,
}

/// One semantic overlap, with where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub kind: Kind,
    /// What the change does ("adds `approved_text` to `Task`").
    pub summary: String,
    /// The places that break: `path:line` with what is there.
    pub evidence: Vec<String>,
}

impl Finding {
    /// One line for the task and the views.
    pub fn message(&self) -> String {
        if self.evidence.is_empty() {
            self.summary.clone()
        } else {
            format!("{}; {}", self.summary, self.evidence.join("; "))
        }
    }
}

// ---- the diff ----

struct Hunk {
    path: String,
    new_start: usize,
    lines: Vec<(char, String)>,
}

fn hunks(diff: &str) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = vec![];
    let mut path = String::new();
    let mut open = false;
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            path = rest
                .rsplit_once(" b/")
                .map(|(_, p)| p.to_string())
                .unwrap_or_default();
            open = false;
        } else if line.starts_with("@@") {
            let start = line
                .split(" +")
                .nth(1)
                .and_then(|s| s.split([',', ' ']).next())
                .and_then(|n| n.parse().ok())
                .unwrap_or(1);
            out.push(Hunk {
                path: path.clone(),
                new_start: start,
                lines: vec![],
            });
            open = true;
        } else if open {
            if let (Some(c), Some(h)) = (line.chars().next(), out.last_mut()) {
                if matches!(c, ' ' | '+' | '-') {
                    h.lines.push((c, line[1..].to_string()));
                }
            }
        }
    }
    out
}

// ---- Rust ----

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn code(line: &str) -> &str {
    line.split_once("//").map_or(line, |(a, _)| a)
}

/// `rest` without a leading visibility (`pub`, `pub(crate)`).
fn strip_vis(rest: &str) -> &str {
    let t = rest.trim_start();
    if let Some(r) = t.strip_prefix("pub") {
        if let Some(r) = r.strip_prefix('(') {
            return r.split_once(')').map_or(t, |(_, a)| a.trim_start());
        }
        if r.starts_with(char::is_whitespace) {
            return r.trim_start();
        }
    }
    t
}

fn leading_ident(s: &str) -> &str {
    let end = s.find(|c: char| !is_ident(c)).unwrap_or(s.len());
    &s[..end]
}

/// The field named by one `name: Type` (or bare name) part of a body or pattern.
fn field_name(part: &str) -> Option<String> {
    let mut p = strip_vis(part.trim());
    loop {
        let q = p
            .strip_prefix("ref ")
            .or_else(|| p.strip_prefix("mut "))
            .map(str::trim_start);
        match q {
            Some(q) => p = q,
            None => break,
        }
    }
    let id = leading_ident(p);
    if id.is_empty() || p[id.len()..].starts_with("::") {
        return None;
    }
    Some(id.to_string())
}

/// Struct name to its field names, for every `struct Name { .. }` whole in `lines`.
fn rust_structs(lines: &[&str]) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    let mut cur: Option<(String, i32, BTreeSet<String>)> = None;
    for raw in lines {
        let l = code(raw);
        if let Some((name, depth, fields)) = cur.as_mut() {
            let t = l.trim();
            if *depth == 1 && !t.starts_with("#[") {
                if let Some((id, after)) = t_field(t) {
                    if after.starts_with(':') && !after.starts_with("::") {
                        fields.insert(id);
                    }
                }
            }
            *depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
            if *depth <= 0 {
                out.insert(name.clone(), std::mem::take(fields));
                cur = None;
            }
            continue;
        }
        let t = strip_vis(l.trim());
        let Some(rest) = t.strip_prefix("struct ") else {
            continue;
        };
        let name = leading_ident(rest.trim_start());
        if name.is_empty() {
            continue;
        }
        let Some((_, after)) = l.split_once('{') else {
            continue;
        };
        if let Some((inner, _)) = after.rsplit_once('}') {
            // One line: `struct A { x: u32, y: u32 }`.
            let fields = inner
                .split(',')
                .filter_map(|p| p.split_once(':').and_then(|(f, _)| field_name(f)))
                .collect();
            out.insert(name.to_string(), fields);
            continue;
        }
        let depth = 1 + after.matches('{').count() as i32 - after.matches('}').count() as i32;
        cur = Some((name.to_string(), depth, BTreeSet::new()));
    }
    out
}

/// The leading identifier of a field line (after visibility) and what follows it.
fn t_field(t: &str) -> Option<(String, &str)> {
    let p = strip_vis(t);
    let id = leading_ident(p);
    if id.is_empty() {
        return None;
    }
    Some((id.to_string(), p[id.len()..].trim_start()))
}

const NOT_A_LITERAL: [&str; 9] = [
    "struct", "enum", "impl", "for", "trait", "union", "mod", "dyn", "where",
];

/// `before` without a trailing path (`a::b::`, `a::Map<K, V>::`), so what precedes the path shows.
fn strip_path(before: &str) -> &str {
    let mut t = before;
    while let Some(r) = t.strip_suffix("::") {
        let r = r.trim_end();
        let r = if r.ends_with('>') {
            let mut depth = 0i32;
            let mut cut = None;
            for (n, c) in r.char_indices().rev() {
                match c {
                    '>' => depth += 1,
                    '<' => {
                        depth -= 1;
                        if depth == 0 {
                            cut = Some(n);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            match cut {
                Some(n) => &r[..n],
                None => return t,
            }
        } else {
            r
        };
        t = r.trim_end_matches(is_ident).trim_end();
    }
    t
}

/// Where the scan is in a string literal, carried from line to line.
#[derive(Clone, Copy)]
enum Str {
    Code,
    /// A `/* */` comment.
    Comment,
    Plain,
    /// A raw string with this many `#`.
    Raw(usize),
}

/// `line` with the inside of string literals replaced by spaces (quotes kept), so a name and a
/// brace in a message are not read as a literal. Char literals such as `'"'` are left alone.
fn blank_strings(line: &str, st: &mut Str) -> String {
    let cs: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        match *st {
            Str::Comment => {
                if c == '*' && cs.get(i + 1) == Some(&'/') {
                    *st = Str::Code;
                    out.push_str("  ");
                    i += 1;
                } else {
                    out.push(' ');
                }
            }
            Str::Code => {
                if c == '/' && cs.get(i + 1) == Some(&'/') {
                    break;
                } else if c == '/' && cs.get(i + 1) == Some(&'*') {
                    *st = Str::Comment;
                    out.push_str("  ");
                    i += 1;
                } else if c == '"' {
                    // A raw string starts with `r`, `br` and `#`s before the quote.
                    let mut h = 0;
                    let mut j = out.chars().count();
                    let oc: Vec<char> = out.chars().collect();
                    while j > 0 && oc[j - 1] == '#' {
                        h += 1;
                        j -= 1;
                    }
                    let raw = j > 0
                        && oc[j - 1] == 'r'
                        && (j == 1
                            || !is_ident(oc[j - 2])
                            || oc[j - 2] == 'b' && (j == 2 || !is_ident(oc[j - 3])));
                    *st = if raw { Str::Raw(h) } else { Str::Plain };
                    out.push('"');
                } else if c == '\'' {
                    // `'x'`, `'\n'`, `'"'` are chars; `'a` is a lifetime.
                    let close = if cs.get(i + 1) == Some(&'\\') {
                        cs[i + 2..]
                            .iter()
                            .position(|&x| x == '\'')
                            .map(|p| i + 2 + p)
                    } else if cs.get(i + 2) == Some(&'\'') {
                        Some(i + 2)
                    } else {
                        None
                    };
                    match close {
                        Some(e) => {
                            out.extend(&cs[i..=e]);
                            i = e;
                        }
                        None => out.push(c),
                    }
                } else {
                    out.push(c);
                }
            }
            Str::Plain => {
                if c == '\\' {
                    out.push(' ');
                    if i + 1 < cs.len() {
                        out.push(' ');
                        i += 1;
                    }
                } else if c == '"' {
                    *st = Str::Code;
                    out.push('"');
                } else {
                    out.push(' ');
                }
            }
            Str::Raw(h) => {
                if c == '"'
                    && cs[i + 1..].iter().take(h).filter(|&&x| x == '#').count() == h
                    && i + h < cs.len()
                {
                    *st = Str::Code;
                    out.push('"');
                    for _ in 0..h {
                        out.push('#');
                    }
                    i += h;
                } else {
                    out.push(' ');
                }
            }
        }
        i += 1;
    }
    out
}

/// Whether the last base-conflict verdict for a task (`prev`: head and findings) is the same one
/// again: the same head with the same findings, so a develop round changed nothing.
pub fn unchanged_repeat(prev: Option<(&str, &[String])>, head: &str, now: &[String]) -> bool {
    !now.is_empty() && prev.is_some_and(|(h, f)| h == head && f == now)
}

/// The names of the structs `lines` declare (`struct Name`, any visibility or shape).
fn declared_structs(lines: &[(usize, bool, &str)]) -> BTreeSet<String> {
    lines
        .iter()
        .filter_map(|(_, _, l)| strip_vis(code(l).trim()).strip_prefix("struct "))
        .map(|rest| leading_ident(rest.trim_start()).to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

/// Every `Name { .. }` in `lines` (`(line number, added, text)`), for the names in `only` (every
/// capitalized name when `None`). Definitions, impl headers and return types are not sites.
pub fn scan_literals(
    path: &str,
    lines: &[(usize, bool, &str)],
    only: Option<&BTreeSet<String>>,
) -> Vec<Site> {
    let mut text = String::new();
    let mut starts = vec![];
    let mut st = Str::Code;
    for (_, _, l) in lines {
        starts.push(text.len());
        text.push_str(&blank_strings(code(l), &mut st));
        text.push('\n');
    }
    let declared = declared_structs(lines);
    let uses = use_paths(&text);
    let b = text.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        let word_start = c.is_ascii_uppercase() && (i == 0 || !is_ident(b[i - 1] as char));
        if !word_start {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < b.len() && is_ident(b[j] as char) {
            j += 1;
        }
        let name = &text[i..j];
        let mut k = j;
        while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
            k += 1;
        }
        let wanted = only.is_none_or(|s| s.contains(name));
        if !wanted || k >= b.len() || b[k] != b'{' {
            i = j;
            continue;
        }
        let before = text[..i].trim_end();
        let head = strip_path(before);
        let prev_word = head
            .rsplit(|c: char| !is_ident(c))
            .next()
            .unwrap_or_default();
        if NOT_A_LITERAL.contains(&prev_word)
            || head.ends_with("->")
            || head.ends_with('>')
            || returns_a_reference(before)
            || returns_a_reference(head)
        {
            i = j;
            continue;
        }
        let mut qualifier = None;
        if let Some(head) = before.strip_suffix("::") {
            let seg = head
                .rsplit(|c: char| !is_ident(c))
                .next()
                .unwrap_or_default();
            // `End::Ran {` and `Self::Ran {` are enum variants or associated items, not structs.
            if seg.starts_with(|c: char| c.is_ascii_uppercase()) {
                i = j;
                continue;
            }
            if !seg.is_empty() {
                qualifier = Some(seg.to_string());
            }
        }
        let Some(close) = matching(&text, k) else {
            i = j;
            continue;
        };
        let body = &text[k + 1..close];
        let idx = starts.partition_point(|s| *s <= i).saturating_sub(1);
        let (line, added, _) = lines[idx];
        out.push(Site {
            name: name.to_string(),
            path: path.to_string(),
            line,
            rest: has_rest(body),
            fields: body_fields(body),
            added,
            local: declared.contains(name) && !before.ends_with("::"),
            qualifier,
            imports: module_of_uses(&uses, name),
            globs: module_of_uses(&uses, "*"),
        });
        i = j;
    }
    out
}

/// `-> &Node {`, `-> &mut Node {`, `-> &'a Node {`: a return type, not a literal.
fn returns_a_reference(before: &str) -> bool {
    let mut t = before;
    if let Some(w) = t.rsplit(|c: char| !is_ident(c)).next() {
        let head = &t[..t.len() - w.len()];
        if w == "mut" || head.ends_with('\'') {
            t = head.trim_end().trim_end_matches('\'');
        }
    }
    t.trim_end()
        .strip_suffix('&')
        .is_some_and(|r| r.trim_end().ends_with("->"))
}

/// The full path of every item the `use` statements in `text` import.
fn use_paths(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut stmt = String::new();
    for line in text.lines() {
        let t = line.trim();
        if stmt.is_empty() {
            let t = t
                .strip_prefix("pub ")
                .or_else(|| t.strip_prefix("pub(crate) "))
                .unwrap_or(t);
            match t.strip_prefix("use ") {
                Some(r) => stmt.push_str(r),
                None => continue,
            }
        } else {
            stmt.push_str(t);
        }
        if stmt.contains(';') {
            let body = stmt.split(';').next().unwrap_or_default().to_string();
            flatten_use("", &body, &mut out);
            stmt.clear();
        }
    }
    out
}

fn flatten_use(prefix: &str, tree: &str, out: &mut Vec<String>) {
    let tree = tree.trim();
    if let Some(open) = tree.find('{') {
        let head = format!("{prefix}{}", &tree[..open]);
        let close = tree.rfind('}').unwrap_or(tree.len());
        for part in top_level_parts(&tree[open + 1..close]) {
            if !part.trim().is_empty() {
                flatten_use(&head, part, out);
            }
        }
    } else {
        let path = tree.split(" as ").next().unwrap_or(tree).trim();
        out.push(format!("{prefix}{path}"));
    }
}

/// The module segment of each import whose last segment is `name` (`*` for globs).
fn module_of_uses(uses: &[String], name: &str) -> Vec<String> {
    uses.iter()
        .filter_map(|p| {
            let mut segs: Vec<&str> = p.split("::").map(str::trim).collect();
            if segs.last() == Some(&"self") {
                segs.pop();
                return None;
            }
            if segs.pop()? != name {
                return None;
            }
            Some(segs.pop().unwrap_or_default().to_string())
        })
        .collect()
}

/// The index of the `}` closing the `{` at `open`.
fn matching(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (n, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + n);
                }
            }
            _ => {}
        }
    }
    None
}

/// The body's parts split at top-level commas.
fn top_level_parts(body: &str) -> Vec<&str> {
    let mut parts = vec![];
    let mut depth = 0i32;
    let mut from = 0;
    for (n, c) in body.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&body[from..n]);
                from = n + 1;
            }
            _ => {}
        }
    }
    parts.push(&body[from..]);
    parts
}

/// A part that starts with `..` (not `..=`): struct update syntax or a rest pattern.
fn has_rest(body: &str) -> bool {
    top_level_parts(body).iter().any(|p| {
        let t = p.trim();
        t.starts_with("..") && !t.starts_with("..=")
    })
}

fn body_fields(body: &str) -> BTreeSet<String> {
    top_level_parts(body)
        .iter()
        .filter(|p| !p.trim().starts_with(".."))
        .filter_map(|p| field_name(p))
        .collect()
}

/// Does the site break when the struct changes this way?
fn breaks(site: &Site, change: &FieldChange) -> bool {
    !site.rest
        && (change.added.iter().any(|f| !site.fields.contains(f))
            || change.removed.iter().any(|f| site.fields.contains(f)))
}

fn describe(name: &str, change: &FieldChange) -> String {
    let list = |s: &BTreeSet<String>| {
        s.iter()
            .map(|f| format!("`{f}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match (change.added.is_empty(), change.removed.is_empty()) {
        (false, true) => format!("adds {} to `{name}`", list(&change.added)),
        (true, false) => format!("removes {} from `{name}`", list(&change.removed)),
        _ => format!(
            "adds {} to and removes {} from `{name}`",
            list(&change.added),
            list(&change.removed)
        ),
    }
}

// ---- proto ----

/// Message name to its field numbers, for the messages in `lines`. A `oneof` counts for its
/// message; an `enum` has no field numbers.
fn proto_numbers(lines: &[&str]) -> BTreeMap<String, BTreeSet<u32>> {
    let mut out: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let mut stack: Vec<Option<String>> = vec![];
    for raw in lines {
        let t = code(raw).trim();
        let first = leading_ident(t);
        if t.starts_with('}') {
            stack.pop();
            continue;
        }
        if matches!(
            first,
            "message" | "enum" | "oneof" | "service" | "extend" | "rpc"
        ) && t.contains('{')
        {
            let name = t[first.len()..].trim_start();
            let name = leading_ident(name).to_string();
            let scope = match first {
                "message" => Some(name),
                "oneof" => stack.last().cloned().flatten(),
                _ => None,
            };
            if !t.contains('}') {
                stack.push(scope);
            }
            continue;
        }
        let Some(Some(msg)) = stack.last() else {
            continue;
        };
        if matches!(first, "reserved" | "option" | "extensions" | "") {
            continue;
        }
        if let Some((_, after)) = t.split_once('=') {
            let n: String = after
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(n) = n.parse() {
                out.entry(msg.clone()).or_default().insert(n);
            }
        }
    }
    out
}

impl Symbols {
    /// What a unified diff (of `.rs` and `.proto` files; others are ignored) changes.
    pub fn from_diff(diff: &str) -> Symbols {
        let mut s = Symbols::default();
        for h in hunks(diff) {
            let old: Vec<&str> = h
                .lines
                .iter()
                .filter(|(c, _)| *c != '+')
                .map(|(_, l)| l.as_str())
                .collect();
            let mut new: Vec<(usize, bool, &str)> = vec![];
            let mut n = h.new_start;
            for (c, l) in &h.lines {
                if *c != '-' {
                    new.push((n, *c == '+', l.as_str()));
                    n += 1;
                }
            }
            let new_text: Vec<&str> = new.iter().map(|(_, _, l)| *l).collect();
            if h.path.ends_with(".rs") {
                s.rust_hunk(&h.path, &old, &new, &new_text);
            } else if h.path.ends_with(".proto") {
                let (o, nw) = (proto_numbers(&old), proto_numbers(&new_text));
                for (msg, nums) in nw {
                    let before = o.get(&msg);
                    for num in nums {
                        if before.is_some_and(|b| !b.contains(&num)) {
                            s.proto.insert((msg.clone(), num));
                        }
                    }
                }
            }
        }
        s
    }

    fn rust_hunk(
        &mut self,
        path: &str,
        old: &[&str],
        new: &[(usize, bool, &str)],
        new_text: &[&str],
    ) {
        let (os, ns) = (rust_structs(old), rust_structs(new_text));
        for (name, nf) in &ns {
            let Some(of) = os.get(name) else { continue };
            if nf == of {
                continue;
            }
            let e = self.structs.entry(name.clone()).or_default();
            e.defined_in.insert(path.to_string());
            e.added.extend(nf.difference(of).cloned());
            e.removed.extend(of.difference(nf).cloned());
        }
        self.structs
            .retain(|_, c| !c.added.is_empty() || !c.removed.is_empty());
        let (before, after) = (fns::Scopes::new(old), fns::Scopes::new(new_text));
        for f in fns::changed(path, &before, &after) {
            self.fns.insert(f.name.clone());
            self.changed.push(f);
        }
        let facts = fns::file_facts(new, &after);
        let have = self.files.entry(path.to_string()).or_default();
        have.structs.extend(facts.structs);
        have.uses.extend(facts.uses);
        have.generics.extend(facts.generics);
        self.aliases.extend(fns::aliases(new_text));
        for (i, (line, added, l)) in new.iter().enumerate() {
            if !added {
                continue;
            }
            for (name, qual, col) in fns::calls_in(l) {
                self.calls.entry(name).or_default().push(Call {
                    path: path.to_string(),
                    line: *line,
                    qual,
                    within: after.self_type(i, col),
                });
            }
        }
        self.literals.extend(
            scan_literals(path, new, None)
                .into_iter()
                .filter(|s| s.added),
        );
    }
}

// ---- overlaps ----

/// (a) against code already in a tree: the `sites` that break under the struct changes in `sym`.
pub fn against_sites(sym: &Symbols, sites: &[Site]) -> Vec<Finding> {
    against_sites_warned(sym, sites).0
}

/// [`against_sites`], where a crate-root glob (`use mason_core::*;`) also matches the modules in
/// `reexports` (the stems the crate root re-exports with `pub use <stem>::*;`).
pub fn against_sites_in(
    sym: &Symbols,
    sites: &[Site],
    reexports: &BTreeSet<String>,
) -> Vec<Finding> {
    warned_in(sym, sites, reexports).0
}

/// [`against_sites`], and the `path:line` of each site that matches by name, would break, and
/// cannot be told from another struct of that name (a glob import of some other module).
pub fn against_sites_warned(sym: &Symbols, sites: &[Site]) -> (Vec<Finding>, Vec<String>) {
    warned_in(sym, sites, &BTreeSet::new())
}

fn warned_in(
    sym: &Symbols,
    sites: &[Site],
    reexports: &BTreeSet<String>,
) -> (Vec<Finding>, Vec<String>) {
    let mut out = vec![];
    let mut warnings = vec![];
    for (name, change) in &sym.structs {
        let mut hits = vec![];
        for s in sites
            .iter()
            .filter(|s| &s.name == name && breaks(s, change))
        {
            match resolve(s, change, reexports) {
                Some(true) => hits.push(format!(
                    "`{}:{}` builds or destructures `{name}` exhaustively",
                    s.path, s.line
                )),
                Some(false) => {}
                None => warnings.push(format!("{}:{}", s.path, s.line)),
            }
        }
        if !hits.is_empty() {
            out.push(Finding {
                kind: Kind::Literal,
                summary: describe(name, change),
                evidence: hits,
            });
        }
    }
    (out, warnings)
}

/// Where a changed struct is declared: the module its file is, the crate names that reach the
/// crate root, and whether the file is that root (`lib.rs`, `main.rs`).
struct Home {
    module: Option<String>,
    crates: Vec<String>,
    root: bool,
}

/// How a path segment of a site relates to a [`Home`].
#[derive(PartialEq)]
enum Reach {
    /// It names the defining module (or the crate, for a struct declared in the crate root).
    Yes,
    /// It names the defining crate, but the struct is in a submodule: a glob does not reach it,
    /// a named path may (a re-export).
    CrateOnly,
    No,
}

fn home_of(path: &str) -> Home {
    let parts: Vec<&str> = path.split('/').collect();
    let mut module = None;
    let mut root = false;
    if let Some(file) = parts.last() {
        let stem = file.strip_suffix(".rs").unwrap_or(file);
        match stem {
            "lib" | "main" => root = true,
            "mod" => module = parts.len().checked_sub(2).map(|i| parts[i].to_string()),
            _ => module = Some(stem.to_string()),
        }
    }
    let mut crates = vec![];
    if let Some(i) = parts.iter().position(|p| *p == "crates") {
        if let Some(c) = parts.get(i + 1) {
            let c = c.replace('-', "_");
            crates.push(format!("mason_{c}"));
            crates.push(c);
        }
    }
    Home {
        module,
        crates,
        root,
    }
}

fn reach(homes: &[Home], m: &str) -> Reach {
    let mut out = Reach::No;
    for h in homes {
        if h.module.as_deref() == Some(m) {
            return Reach::Yes;
        }
        if h.crates.iter().any(|c| c == m) {
            if h.root {
                return Reach::Yes;
            }
            out = Reach::CrateOnly;
        }
    }
    out
}

/// The module stem of a file (its directory for `mod.rs`), if it is not a crate root.
fn module_stem(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let file = parts.last().copied()?;
    let stem = file.strip_suffix(".rs").unwrap_or(file);
    match stem {
        "lib" | "main" => None,
        "mod" => parts.len().checked_sub(2).map(|i| parts[i].to_string()),
        _ => Some(stem.to_string()),
    }
}

/// Is the site a use of the changed struct? `Some(true)` yes, `Some(false)` another struct of
/// the same name, `None` cannot tell. A struct re-exported under its name elsewhere is not followed,
/// except that a crate-root glob reaches a module the root re-exports (`pub use <stem>::*;`);
/// a glob of the defining crate reaches only a struct declared in the crate root;
/// a named import or qualifier through the crate is taken as a re-export.
fn resolve(site: &Site, change: &FieldChange, reexports: &BTreeSet<String>) -> Option<bool> {
    if change.defined_in.is_empty() || change.defined_in.contains(&site.path) {
        return Some(true);
    }
    let homes: Vec<Home> = change.defined_in.iter().map(|p| home_of(p)).collect();
    let relative = |m: &str| matches!(m, "crate" | "super" | "self" | "Self" | "");
    if let Some(q) = &site.qualifier {
        return if relative(q) {
            None
        } else {
            // A named path through the crate is taken as a re-export of the struct.
            Some(reach(&homes, q) != Reach::No)
        };
    }
    if site.local {
        return Some(false);
    }
    if !site.imports.is_empty() {
        if site.imports.iter().any(|m| reach(&homes, m) != Reach::No) {
            return Some(true);
        }
        return if site.imports.iter().any(|m| relative(m)) {
            None
        } else {
            Some(false)
        };
    }
    if !site.globs.is_empty() {
        let reexported = |m: &str| {
            change.defined_in.iter().any(|p| {
                home_of(p).crates.iter().any(|c| c == m)
                    && module_stem(p).is_some_and(|s| reexports.contains(&s))
            })
        };
        let reaches = site
            .globs
            .iter()
            .any(|m| reach(&homes, m) == Reach::Yes || reexported(m));
        // Another module's glob may supply a struct of this name; a glob of the defining crate's
        // root cannot, for a struct in a submodule.
        let unknown = site
            .globs
            .iter()
            .any(|m| relative(m) || (reach(&homes, m) == Reach::No && !reexported(m)));
        return match (reaches, unknown) {
            (true, false) => Some(true),
            (false, false) => Some(false),
            _ => None,
        };
    }
    Some(true)
}

/// (b): the calls `y` adds that can be to a function whose parameters `x` changes.
fn against_calls(x: &Symbols, y: &Symbols) -> Vec<Finding> {
    let aliases: BTreeSet<(String, String)> = x.aliases.union(&y.aliases).cloned().collect();
    let none = FileFacts::default();
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in &x.changed {
        for c in y.calls.get(&f.name).into_iter().flatten() {
            let facts = y.files.get(&c.path).unwrap_or(&none);
            if !fns::reaches(f, c, facts, &aliases) {
                continue;
            }
            let at = found.entry(f.label()).or_default();
            let line = format!("`{}:{}` adds a call to it", c.path, c.line);
            if at.len() < 3 && !at.contains(&line) {
                at.push(line);
            }
        }
    }
    found
        .into_iter()
        .map(|(f, evidence)| Finding {
            kind: Kind::Params,
            summary: format!("changes the parameters of `{f}`"),
            evidence,
        })
        .collect()
}

/// Semantic overlaps of two waiting tasks, either way round.
pub fn between(a: &Symbols, b: &Symbols) -> Vec<Finding> {
    let mut out = vec![];
    for (x, y) in [(a, b), (b, a)] {
        out.extend(against_sites(x, &y.literals));
        out.extend(against_calls(x, y));
    }
    for (msg, n) in a.proto.intersection(&b.proto) {
        out.push(Finding {
            kind: Kind::ProtoNumber,
            summary: format!("both add field number {n} to message `{msg}`"),
            evidence: vec![],
        });
    }
    out
}

/// The tree of a trial merge of `a` and `b` (`git merge-tree --write-tree`), also when it has
/// conflicts. `None` when git cannot say.
pub fn merged_tree(repo: &Path, a: &str, b: &str) -> Option<String> {
    let mut cmd = git::command_in(repo);
    cmd.args(["merge-tree", "--write-tree", "--no-messages", a, b])
        .current_dir(repo);
    let o = proc::output(&mut cmd, git::default_deadline()).ok()?;
    if !matches!(o.status.code(), Some(0 | 1)) {
        return None;
    }
    let out = String::from_utf8_lossy(&o.stdout);
    let id = out.lines().next()?.trim();
    (!id.is_empty()).then(|| id.to_string())
}

/// Every site of the `names` structs in the Rust files of `tree`.
pub fn sites_in_tree(repo: &Path, tree: &str, names: &BTreeSet<String>) -> Vec<Site> {
    if names.is_empty() {
        return vec![];
    }
    let pat = format!(
        "({})[[:space:]]*\\{{",
        names.iter().cloned().collect::<Vec<_>>().join("|")
    );
    let Ok(files) = git::run(repo, &["grep", "-l", "-E", &pat, tree, "--", "*.rs"]) else {
        return vec![];
    };
    let prefix = format!("{tree}:");
    let mut out = vec![];
    for f in files.lines() {
        let path = f.strip_prefix(&prefix).unwrap_or(f);
        let Ok(body) = git::run(repo, &["show", &format!("{tree}:{path}")]) else {
            continue;
        };
        let lines: Vec<(usize, bool, &str)> = body
            .lines()
            .enumerate()
            .map(|(i, l)| (i + 1, false, l))
            .collect();
        out.extend(scan_literals(path, &lines, Some(names)));
    }
    out
}

/// The symbols `head` changes against `tip` (the diff from their merge base).
pub fn symbols_of(repo: &Path, tip: &str, head: &str) -> Option<Symbols> {
    let range = format!("{tip}...{head}");
    let out = git::run(
        repo,
        &[
            "diff",
            "--no-renames",
            "-U100000",
            &range,
            "--",
            "*.rs",
            "*.proto",
        ],
    )
    .ok()?;
    let mut sym = Symbols::from_diff(&out);
    other_names(repo, head, &mut sym);
    shared_test_files(repo, head, &mut sym);
    Some(sym)
}

/// Other names, anywhere in `head`'s tree, of the types and traits whose functions changed.
fn other_names(repo: &Path, head: &str, sym: &mut Symbols) {
    let mut names = BTreeSet::new();
    for f in &sym.changed {
        if let Owner::Type { name, of } = &f.owner {
            names.insert(name.clone());
            names.extend(of.clone());
        }
    }
    if names.is_empty() {
        return;
    }
    let any = names.into_iter().collect::<Vec<_>>().join("|");
    let as_ = format!("({any})[[:space:]]+as[[:space:]]");
    let ty = format!("type[[:space:]].*=.*({any})");
    let args = [
        "grep", "-h", "-E", "-e", &as_, "-e", &ty, head, "--", "*.rs",
    ];
    // No match is an error to `git grep`.
    if let Ok(found) = git::run(repo, &args) {
        sym.aliases
            .extend(fns::aliases(&found.lines().collect::<Vec<_>>()));
    }
}

/// Marks the changed functions of a `tests/` file that a file outside that directory
/// includes with `#[path]`.
fn shared_test_files(repo: &Path, head: &str, sym: &mut Symbols) {
    for f in &mut sym.changed {
        let Some(i) = f.path.find("/tests/") else {
            continue;
        };
        let name = f.path.rsplit('/').next().unwrap_or(&f.path);
        let pattern = format!("#\\[path[[:space:]]*=[[:space:]]*\"[^\"]*{name}\"");
        let Ok(found) = git::run(repo, &["grep", "-E", &pattern, head, "--", "*.rs"]) else {
            continue;
        };
        let (prefix, tree) = (format!("{head}:"), &f.path[..i + 7]);
        f.shared = found.lines().any(|l| {
            let l = l.strip_prefix(&prefix).unwrap_or(l);
            let Some((from, rest)) = l.split_once(':') else {
                return false;
            };
            let to = rest.split('"').nth(1).unwrap_or_default();
            !from.starts_with(tree) && joined(from, to) == f.path
        });
    }
}

/// `to`, relative to the directory of the file `from`.
fn joined(from: &str, to: &str) -> String {
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for p in to.split('/') {
        match p {
            "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// The semantic overlaps of `head`'s change with the code of `tip` (a trial merge of the two):
/// struct literals the merge leaves broken.
pub fn against_base(repo: &Path, tip: &str, head: &str, sym: &Symbols) -> Vec<Finding> {
    let names = sym.changed_structs();
    if names.is_empty() {
        return vec![];
    }
    let Some(tree) = merged_tree(repo, head, tip) else {
        return vec![];
    };
    let mut reexports = BTreeSet::new();
    for p in sym.structs.values().flat_map(|c| c.defined_in.iter()) {
        let Some(dir) = p.rsplit_once('/').map(|x| x.0) else {
            continue;
        };
        let root = dir.split("/src").next().unwrap_or(dir);
        for f in ["lib.rs", "main.rs"] {
            if let Ok(body) = git::run(repo, &["show", &format!("{tree}:{root}/src/{f}")]) {
                reexports.extend(reexported_stems(&body));
            }
        }
    }
    against_sites_in(sym, &sites_in_tree(repo, &tree, &names), &reexports)
}

/// The `X` of each `pub use X::*;` line (the glob re-exports of a crate root).
fn reexported_stems(body: &str) -> Vec<String> {
    body.lines()
        .filter_map(|l| {
            let l = l.trim().strip_prefix("pub use ")?;
            let m = l.strip_suffix("::*;")?;
            (!m.contains("::") && !m.contains('{')).then(|| m.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFINING: &str = "crates/core/src/project_health.rs";
    const SITE: &str = "crates/daemon/src/introspect.rs";

    fn change() -> FieldChange {
        FieldChange {
            added: ["base_ref".to_string()].into(),
            removed: BTreeSet::new(),
            defined_in: [DEFINING.to_string()].into(),
        }
    }

    fn site(imports: &[&str], globs: &[&str]) -> Site {
        Site {
            name: "Facts".into(),
            path: SITE.into(),
            line: 955,
            rest: false,
            fields: ["landing_ready".to_string()].into(),
            added: false,
            local: false,
            qualifier: None,
            imports: imports.iter().map(|s| s.to_string()).collect(),
            globs: globs.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn a_glob_of_the_defining_crate_does_not_reach_a_struct_in_a_submodule() {
        let s = site(&[], &["mason_core"]);
        assert_eq!(resolve(&s, &change(), &BTreeSet::new()), Some(false));
        // ... but it does reach one declared in the crate root.
        let root = FieldChange {
            defined_in: ["crates/core/src/lib.rs".to_string()].into(),
            ..change()
        };
        assert_eq!(resolve(&s, &root, &BTreeSet::new()), Some(true));
    }

    #[test]
    fn two_structs_named_facts_in_different_modules_are_told_apart_by_the_site_imports() {
        let other = site(&["introspect"], &[]);
        assert_eq!(resolve(&other, &change(), &BTreeSet::new()), Some(false));
        let ours = site(&["project_health"], &[]);
        assert_eq!(resolve(&ours, &change(), &BTreeSet::new()), Some(true));
    }

    #[test]
    fn an_ambiguous_site_is_a_warning_not_a_finding() {
        let s = site(&[], &["project_health", "introspect"]);
        assert_eq!(resolve(&s, &change(), &BTreeSet::new()), None);
        let mut sym = Symbols::default();
        sym.structs.insert("Facts".into(), change());
        let (found, warned) = against_sites_warned(&sym, &[s]);
        assert!(found.is_empty());
        assert_eq!(warned, [format!("{SITE}:955")]);
        // The real site: two globs, neither of them the defining module.
        let real = site(&[], &["introspect", "mason_core"]);
        assert_ne!(resolve(&real, &change(), &BTreeSet::new()), Some(true));
    }
}
