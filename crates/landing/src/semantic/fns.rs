// SPDX-License-Identifier: GPL-3.0-or-later

//! Which function a changed parameter list belongs to, and which added calls can be to it
//! (s901876). A function is told from another of the same name by the `mod`, `impl` and
//! `trait` blocks around it. Whatever cannot be told from the text (a generic or `<X as Y>`
//! path, a macro body, a hunk that is not the whole file) matches, as a bare name did.

use super::{blank_strings, code, is_ident, leading_ident, use_paths, Str};
use std::collections::{BTreeMap, BTreeSet};

/// What a function belongs to.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Owner {
    Free,
    /// An `impl` of this type, of the trait if it is a trait impl.
    Type {
        name: String,
        of: Option<String>,
    },
    /// A function declared in a `trait`: any type may implement it.
    Trait,
    /// A macro body, a blanket or unnamed `impl`, or a hunk that is not the whole file.
    Unknown,
}

/// A function whose parameters changed (or that left its block while the name stayed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    pub name: String,
    pub path: String,
    pub owner: Owner,
    /// Takes `self`, so `.name(` can call it.
    pub receiver: bool,
    /// Inside `#[cfg(test)]`, before and after.
    pub cfg_test: bool,
    /// No `pub`, before and after (never set for trait functions).
    pub private: bool,
    /// The file declares the type it belongs to; else that type is declared somewhere else.
    pub declared: bool,
    /// A file under `tests/` that another directory includes with `#[path]`.
    pub shared: bool,
}

impl Changed {
    /// `Type::name`, or `name`.
    pub fn label(&self) -> String {
        match &self.owner {
            Owner::Type { name, .. } => format!("{name}::{}", self.name),
            _ => self.name.clone(),
        }
    }
}

/// How an added call names what it calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Qual {
    /// `name(`
    Bare,
    /// `.name(`
    Method,
    /// `seg::name(`, with the module segment before `seg` if it has one.
    Path { seg: String, module: Option<String> },
    /// `<X as Y>::name(`, `$x::name(`, `T::Item::name(`, a macro.
    Unknown,
}

/// One added call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub path: String,
    pub line: usize,
    pub qual: Qual,
    /// The type of the `impl` around the call (what `Self` is), if known.
    pub within: Option<String>,
}

/// What a file says about the names used in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileFacts {
    pub structs: BTreeSet<String>,
    pub uses: Vec<String>,
    /// Names declared as generic parameters.
    pub generics: BTreeSet<String>,
}

// ---- scopes ----

#[derive(Clone, Debug)]
enum Frame {
    Mod(String),
    Impl { header: String, owner: Owner },
    Trait(String),
    FnBody(String),
    Macro,
    Block,
}

#[derive(Clone, Debug)]
struct Open {
    frame: Frame,
    test: bool,
}

/// The blanked text of one side of a hunk, and the blocks open at each brace in it.
pub(super) struct Scopes {
    text: String,
    starts: Vec<usize>,
    at: Vec<(usize, Vec<Open>)>,
    /// The braces do not balance: no block can be trusted.
    broken: bool,
    file_test: bool,
}

fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Is there a `#[cfg(test)]` or `#[cfg(all(test, ..))]` in `header`?
fn cfg_test(header: &str) -> bool {
    let h: String = header.chars().filter(|c| !c.is_whitespace()).collect();
    h.contains("#[cfg(test)]") || h.contains("#[cfg(all(test,")
}

fn without_attributes(header: &str) -> String {
    let mut out = String::new();
    let mut cs = header.chars().peekable();
    while let Some(c) = cs.next() {
        if c == '#' && matches!(cs.peek(), Some('[' | '!')) {
            let mut depth = 0;
            for c in cs.by_ref() {
                match c {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }
        out.push(c);
    }
    squeeze(&out)
}

/// The length of the `<..>` that `s` starts with (`->` does not close), 0 without one.
fn generics_len(s: &str) -> usize {
    if !s.starts_with('<') {
        return 0;
    }
    let mut depth = 0i32;
    let mut last = ' ';
    for (n, c) in s.char_indices() {
        match c {
            '<' => depth += 1,
            '>' if last != '-' => {
                depth -= 1;
                if depth == 0 {
                    return n + 1;
                }
            }
            _ => {}
        }
        last = c;
    }
    0
}

/// The parameter names of a `<'a, T: X, const N: usize>` list.
fn generic_names(list: &str) -> Vec<String> {
    let inner = list
        .strip_prefix('<')
        .and_then(|l| l.strip_suffix('>'))
        .unwrap_or_default();
    let mut depth = 0i32;
    let mut parts = vec![String::new()];
    let mut last = ' ';
    for c in inner.chars() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if last == '-' => {}
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        last = c;
        if let Some(p) = parts.last_mut() {
            p.push(c);
        }
    }
    parts
        .iter()
        .map(|p| p.trim().trim_start_matches("const ").trim())
        .map(|p| leading_ident(p).to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// The last segment of the path `t` starts with, without references: `&'a a::B<C>` is `B`.
fn path_name(t: &str) -> Option<String> {
    let mut t = t.trim();
    loop {
        if let Some(r) = t.strip_prefix('&') {
            t = r.trim_start();
        } else if let Some(r) = t.strip_prefix('\'') {
            t = r[leading_ident(r).len()..].trim_start();
        } else if let Some(r) = t.strip_prefix("mut ") {
            t = r.trim_start();
        } else {
            break;
        }
    }
    if t.starts_with("dyn ") {
        return None;
    }
    let mut id = leading_ident(t);
    let mut rest = &t[id.len()..];
    while let Some(r) = rest.strip_prefix("::") {
        id = leading_ident(r);
        rest = &r[id.len()..];
    }
    (!id.is_empty()).then(|| id.to_string())
}

/// The owner of the functions of `impl<..> [Trait for] Type [where ..]`.
fn impl_owner(header: &str) -> Owner {
    let rest = header
        .split_once("impl")
        .map_or("", |(_, r)| r)
        .trim_start();
    let n = generics_len(rest);
    let params = generic_names(&rest[..n]);
    let rest = rest[n..].split(" where ").next().unwrap_or_default().trim();
    let mut depth = 0i32;
    let mut split = None;
    let mut last = ' ';
    for (i, c) in rest.char_indices() {
        match c {
            '<' => depth += 1,
            '>' if last != '-' => depth -= 1,
            ' ' if depth == 0 && rest[i..].starts_with(" for ") => {
                split = Some(i);
                break;
            }
            _ => {}
        }
        last = c;
    }
    let (of, ty) = match split {
        Some(i) => (path_name(&rest[..i]), &rest[i + 5..]),
        None => (None, rest),
    };
    match path_name(ty) {
        Some(name) if !params.contains(&name) => Owner::Type { name, of },
        _ => Owner::Unknown,
    }
}

fn classify(header: &str) -> Frame {
    let h = without_attributes(header);
    let mut t = h.as_str();
    loop {
        let next = super::strip_vis(t);
        let next = ["unsafe ", "default ", "auto "]
            .iter()
            .find_map(|p| next.strip_prefix(p))
            .unwrap_or(next);
        if next == t {
            break;
        }
        t = next;
    }
    if t.starts_with("macro_rules!") {
        return Frame::Macro;
    }
    if t.strip_prefix("impl")
        .is_some_and(|r| !r.starts_with(is_ident))
    {
        return Frame::Impl {
            owner: impl_owner(t),
            header: t.to_string(),
        };
    }
    if let Some(r) = t.strip_prefix("trait ") {
        return Frame::Trait(leading_ident(r).to_string());
    }
    if let Some(r) = t.strip_prefix("mod ") {
        return Frame::Mod(leading_ident(r).to_string());
    }
    if let Some(i) = t.find("fn ") {
        if !t[..i].ends_with(is_ident) {
            return Frame::FnBody(leading_ident(t[i + 3..].trim_start()).to_string());
        }
    }
    Frame::Block
}

impl Scopes {
    pub(super) fn new(lines: &[&str]) -> Scopes {
        let mut text = String::new();
        let mut starts = vec![];
        let mut st = Str::Code;
        for l in lines {
            starts.push(text.len());
            let l = blank_strings(l, &mut st)
                .replace("'{'", "' '")
                .replace("'}'", "' '");
            text.push_str(&l);
            text.push('\n');
        }
        let mut stack: Vec<Open> = vec![];
        let mut at = vec![(0, vec![])];
        let mut broken = false;
        let mut file_test = false;
        let mut from = 0;
        let mut brackets = 0i32;
        for (i, b) in text.bytes().enumerate() {
            match b {
                b'(' | b'[' => brackets += 1,
                b')' | b']' => brackets -= 1,
                b'{' => {
                    let header = &text[from..i];
                    stack.push(Open {
                        frame: classify(header),
                        test: cfg_test(header),
                    });
                    at.push((i + 1, stack.clone()));
                    from = i + 1;
                }
                b'}' => {
                    broken |= stack.pop().is_none();
                    at.push((i + 1, stack.clone()));
                    from = i + 1;
                }
                b';' if brackets <= 0 => {
                    let h: String = text[from..i].split_whitespace().collect();
                    file_test |= h.ends_with("#![cfg(test)]");
                    from = i + 1;
                }
                _ => {}
            }
        }
        file_test |= lines.iter().any(|l| code(l).trim() == "#![cfg(test)]");
        broken |= !stack.is_empty();
        Scopes {
            text,
            starts,
            at,
            broken,
            file_test,
        }
    }

    fn open_at(&self, offset: usize) -> &[Open] {
        let i = self.at.partition_point(|(o, _)| *o <= offset);
        &self.at[i.saturating_sub(1)].1
    }

    /// Does the text declare the type `name`?
    fn declares(&self, name: &str) -> bool {
        ["struct ", "enum ", "union ", "type "].iter().any(|k| {
            self.text.match_indices(k).any(|(i, _)| {
                !self.text[..i].ends_with(is_ident)
                    && leading_ident(self.text[i + k.len()..].trim_start()) == name
            })
        })
    }

    /// What `Self` is at column `col` of line `line` (an index into the lines).
    pub(super) fn self_type(&self, line: usize, col: usize) -> Option<String> {
        if self.broken {
            return None;
        }
        let start = *self.starts.get(line)?;
        let end = self
            .starts
            .get(line + 1)
            .copied()
            .unwrap_or(self.text.len());
        let offset = (start + col).min(end.saturating_sub(1));
        for o in self.open_at(offset).iter().rev() {
            match &o.frame {
                Frame::Impl {
                    owner: Owner::Type { name, .. },
                    ..
                } => return Some(name.clone()),
                Frame::Impl { .. } | Frame::Trait(_) | Frame::Macro => return None,
                _ => {}
            }
        }
        None
    }
}

// ---- definitions ----

#[derive(Clone, Debug)]
struct Def {
    params: String,
    owner: Owner,
    cfg_test: bool,
    private: bool,
}

/// `(blocks around it, name)`.
type Key = (String, String);

fn receiver(params: &str) -> bool {
    let first = params.split([',', ':']).next().unwrap_or_default();
    first.ends_with("self")
        && (first == "self" || first.starts_with('&') || first.starts_with("mutself"))
}

fn defs(s: &Scopes, broken: bool) -> BTreeMap<Key, Vec<Def>> {
    let mut out: BTreeMap<Key, Vec<Def>> = BTreeMap::new();
    let text = s.text.as_str();
    let mut from = 0;
    while let Some(p) = text[from..].find("fn ") {
        let at = from + p;
        from = at + 3;
        if text[..at].chars().next_back().is_some_and(is_ident) {
            continue;
        }
        let rest = text[at + 3..].trim_start();
        let name = leading_ident(rest);
        if name.is_empty() {
            continue;
        }
        let rest = rest[name.len()..].trim_start();
        let rest = rest[generics_len(rest)..].trim_start();
        if !rest.starts_with('(') {
            continue;
        }
        let mut params = String::new();
        let mut depth = 0i32;
        let mut done = false;
        for c in rest.chars() {
            match c {
                '(' => {
                    depth += 1;
                    if depth == 1 {
                        continue;
                    }
                }
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        done = true;
                        break;
                    }
                }
                _ => {}
            }
            if !c.is_whitespace() {
                params.push(c);
            }
        }
        if !done {
            continue;
        }
        let params = params.trim_end_matches(',').to_string();

        // The text since the last `{`, `}` or `;`: the visibility and attributes of this `fn`.
        let head = &text[text[..at].rfind(['{', '}', ';']).map_or(0, |i| i + 1)..at];
        let pubbed = without_attributes(head)
            .split(|c: char| !is_ident(c))
            .any(|w| w == "pub");
        let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
        let indented = text[line_start..at].starts_with(char::is_whitespace);
        let mut chain = String::new();
        let mut test = cfg_test(head) || s.file_test;
        let mut owner = None;
        let stack = if broken { &[] } else { s.open_at(at) };
        for o in stack {
            test |= o.test;
            match &o.frame {
                Frame::Mod(m) => chain.push_str(&format!("mod {m};")),
                Frame::Impl { header, .. } => chain.push_str(&format!("{header};")),
                Frame::Trait(t) => chain.push_str(&format!("trait {t};")),
                Frame::FnBody(f) => chain.push_str(&format!("fn {f};")),
                Frame::Macro => chain.push_str("macro;"),
                Frame::Block => {}
            }
        }
        for o in stack.iter().rev() {
            owner = match &o.frame {
                Frame::Impl { owner, .. } => Some(owner.clone()),
                Frame::Trait(_) => Some(Owner::Trait),
                Frame::Mod(_) | Frame::FnBody(_) => Some(Owner::Free),
                _ => None,
            };
            if owner.is_some() {
                break;
            }
        }
        if stack.iter().any(|o| matches!(o.frame, Frame::Macro)) {
            owner = Some(Owner::Unknown);
        }
        let owner = if broken {
            Owner::Unknown
        } else {
            owner.unwrap_or(if indented && stack.is_empty() {
                Owner::Unknown
            } else {
                Owner::Free
            })
        };
        let traits = matches!(owner, Owner::Trait | Owner::Type { of: Some(_), .. });
        out.entry((chain, name.to_string())).or_default().push(Def {
            params,
            cfg_test: test && !broken,
            private: !pubbed && !traits && owner != Owner::Unknown,
            owner,
        });
    }
    out
}

fn params_of<'a>(defs: impl IntoIterator<Item = &'a Def>) -> BTreeSet<&'a str> {
    defs.into_iter().map(|d| d.params.as_str()).collect()
}

/// The functions of `old` whose parameters are not the same in `new`. One that is only in
/// `new` is not a change. One that is gone from its block counts while the name is still in
/// the file and the file's set of parameter lists for it changed.
pub(super) fn changed(path: &str, old: &Scopes, new: &Scopes) -> Vec<Changed> {
    let broken = old.broken || new.broken;
    let (o, n) = (defs(old, broken), defs(new, broken));
    let mut out = vec![];
    for (key, before) in &o {
        let name = &key.1;
        let all = |m: &BTreeMap<Key, Vec<Def>>| {
            m.iter()
                .filter(|(k, _)| &k.1 == name)
                .flat_map(|(_, d)| d.iter().map(|d| d.params.clone()))
                .collect::<BTreeSet<_>>()
        };
        let after: Vec<&Def> = match n.get(key) {
            Some(after) => {
                if params_of(before) == params_of(after) {
                    continue;
                }
                after.iter().collect()
            }
            None => {
                let now = all(&n);
                // Moved, or its block's header changed, with the same parameters.
                let moved = n.iter().any(|(k, d)| {
                    &k.1 == name
                        && d.iter().any(|d| d.owner == before[0].owner)
                        && params_of(d) == params_of(before)
                });
                if now.is_empty() || now == all(&o) || moved {
                    continue;
                }
                vec![]
            }
        };
        let both = || before.iter().chain(after.iter().copied());
        out.push(Changed {
            name: name.clone(),
            path: path.to_string(),
            owner: before[0].owner.clone(),
            receiver: both().any(|d| receiver(&d.params)),
            cfg_test: both().all(|d| d.cfg_test),
            private: both().all(|d| d.private),
            declared: match &before[0].owner {
                Owner::Type { name, .. } => old.declares(name) || new.declares(name),
                _ => true,
            },
            shared: false,
        });
    }
    out
}

// ---- calls ----

/// Words that take `(` but are not calls.
const NOT_CALLS: [&str; 12] = [
    "if", "while", "match", "for", "return", "in", "loop", "fn", "Some", "Ok", "Err", "None",
];

/// The turbofish-free path segment that ends `t`, and what precedes it. `None` for
/// `<X as Y>` and anything else that is not a name.
fn last_segment(t: &str) -> Option<(&str, &str)> {
    let mut t = t;
    if t.ends_with('>') {
        let mut depth = 0i32;
        let open = t.char_indices().rev().find(|(_, c)| {
            match c {
                '>' => depth += 1,
                '<' => depth -= 1,
                _ => {}
            }
            depth == 0
        })?;
        // `Type::<X>` or `Type<X>`; a bare `<X as Y>` has no name before it.
        t = t[..open.0].strip_suffix("::").unwrap_or(&t[..open.0]);
    }
    let head = t.trim_end_matches(is_ident);
    let seg = &t[head.len()..];
    (!seg.is_empty() && !head.ends_with('$')).then_some((head, seg))
}

fn qual(before: &str) -> Qual {
    if before.ends_with('$') {
        return Qual::Unknown;
    }
    if let Some(head) = before.strip_suffix("::") {
        let Some((head, seg)) = last_segment(head) else {
            return Qual::Unknown;
        };
        let module = head
            .strip_suffix("::")
            .and_then(last_segment)
            .map(|(_, m)| m.to_string());
        // `T::Item::name`, `Self::Item::name`: an associated type, whatever it is.
        if module
            .as_deref()
            .is_some_and(|m| m.starts_with(|c: char| c.is_ascii_uppercase()))
        {
            return Qual::Unknown;
        }
        return Qual::Path {
            seg: seg.to_string(),
            module,
        };
    }
    let t = before.trim_end();
    if t.ends_with('.') && !t.ends_with("..") {
        return Qual::Method;
    }
    Qual::Bare
}

/// `(name, how it is named, column)` of every call on `line`.
pub(super) fn calls_in(line: &str) -> Vec<(String, Qual, usize)> {
    let l = code(line);
    let b = l.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if !((b[i] as char).is_ascii_alphabetic() || b[i] == b'_')
            || (i > 0 && is_ident(b[i - 1] as char))
        {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < b.len() && is_ident(b[j] as char) {
            j += 1;
        }
        let name = &l[i..j];
        let is_call = b.get(j) == Some(&b'(');
        let is_def = l[..i].trim_end().ends_with("fn");
        if is_call && !is_def && !NOT_CALLS.contains(&name) {
            out.push((name.to_string(), qual(&l[..i]), i));
        }
        i = j;
    }
    out
}

/// What `lines` (a file) declare and import.
pub(super) fn file_facts(lines: &[(usize, bool, &str)], s: &Scopes) -> FileFacts {
    let mut generics = BTreeSet::new();
    for key in ["fn ", "impl", "struct ", "enum ", "trait ", "type "] {
        for (i, _) in s.text.match_indices(key) {
            if s.text[..i].chars().next_back().is_some_and(is_ident) {
                continue;
            }
            let rest = s.text[i + key.len()..].trim_start();
            let rest = rest[leading_ident(rest).len()..].trim_start();
            generics.extend(generic_names(&rest[..generics_len(rest)]));
        }
    }
    FileFacts {
        structs: super::declared_structs(lines),
        uses: use_paths(&s.text),
        generics,
    }
}

/// The `(name, other name)` pairs that `lines` make: `Name as Other` in an import and
/// `type Other = Name<..>;`.
pub(super) fn aliases(lines: &[&str]) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let mut in_use = false;
    for l in lines {
        let t = code(l).trim();
        let bare = super::strip_vis(t);
        in_use |= bare.starts_with("use ");
        // A line of a multi-line import seen on its own: `Name as Other,`.
        if in_use || t.ends_with(',') {
            for (i, _) in t.match_indices(" as ") {
                let head = t[..i].trim_end_matches(is_ident);
                let from = &t[head.len()..i];
                let to = leading_ident(t[i + 4..].trim_start());
                if !from.is_empty() && !to.is_empty() {
                    out.insert((from.to_string(), to.to_string()));
                }
            }
        }
        if t.contains(';') {
            in_use = false;
        }
        if let Some(r) = bare.strip_prefix("type ") {
            let other = leading_ident(r.trim_start());
            if let Some((_, value)) = r.split_once('=') {
                if let Some(name) = path_name(value) {
                    out.insert((name, other.to_string()));
                }
            }
        }
    }
    out
}

// ---- which call can be to which function ----

/// `name` and every other name it goes by.
pub(super) fn names_of(name: &str, aliases: &BTreeSet<(String, String)>) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = [name.to_string()].into();
    loop {
        let more: Vec<String> = aliases
            .iter()
            .filter(|(f, t)| out.contains(f) && !out.contains(t))
            .map(|(_, t)| t.clone())
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// The files that can use a test-only item of `def.path`.
fn visible(def: &Changed, caller: &str) -> bool {
    let tests = def.path.find("/tests/").map(|i| &def.path[..i + 7]);
    if (tests.is_none() && !def.cfg_test) || def.shared || caller == def.path {
        return true;
    }
    // The child modules of this file.
    let (dir, file) = def.path.rsplit_once('/').unwrap_or(("", &def.path));
    let children = match file {
        "mod.rs" | "lib.rs" | "main.rs" => format!("{dir}/"),
        _ => format!("{}/", def.path.trim_end_matches(".rs")),
    };
    if caller.starts_with(&children) {
        return true;
    }
    if def.private {
        return false;
    }
    match tests {
        Some(t) => caller.starts_with(t),
        // `#[cfg(test)]` items are built only into their own crate's tests of `src/`.
        None => def
            .path
            .find("/src/")
            .is_none_or(|i| caller.starts_with(&def.path[..i + 5])),
    }
}

/// Can `ty` in the calling file be the changed function's type, which has that name? Only what
/// the text proves says no: a named import from the standard library, or a type of the file's own
/// when the changed one is declared beside its function. A module says nothing: it may re-export
/// the type, and the `impl` need not be in the file that declares it.
fn same_type(def: &Changed, ty: &str, path: bool, call: &Call, facts: &FileFacts) -> bool {
    if path || call.path == def.path {
        return true;
    }
    let mut imports = facts
        .uses
        .iter()
        .filter(|u| u.rsplit("::").next().map(str::trim) == Some(ty))
        .peekable();
    if imports.peek().is_some() {
        return imports.any(|u| {
            let root = u.trim_start_matches("::").split("::").next();
            !matches!(root.map(str::trim), Some("std" | "core" | "alloc"))
        });
    }
    !(def.declared && facts.structs.contains(ty))
}

/// Can the call be to the changed function?
pub(super) fn reaches(
    def: &Changed,
    call: &Call,
    facts: &FileFacts,
    aliases: &BTreeSet<(String, String)>,
) -> bool {
    if !visible(def, &call.path) {
        return false;
    }
    let generic = |s: &str| {
        facts.generics.contains(s) || (s.len() <= 2 && s.starts_with(|c: char| c.is_uppercase()))
    };
    match (&def.owner, &call.qual) {
        (Owner::Unknown, _) | (_, Qual::Unknown) | (Owner::Free, Qual::Method | Qual::Bare) => true,
        (Owner::Free, Qual::Path { seg, .. }) => {
            !seg.starts_with(|c: char| c.is_ascii_uppercase()) || (seg != "Self" && generic(seg))
        }
        (_, Qual::Method) => def.receiver,
        (_, Qual::Bare) => false,
        (Owner::Trait, Qual::Path { .. }) => true,
        (Owner::Type { name, of }, Qual::Path { seg, module }) => {
            let names = names_of(name, aliases);
            let of_trait = |s: &str| {
                of.as_deref()
                    .is_some_and(|t| names_of(t, aliases).contains(s))
            };
            if seg == "Self" {
                call.within
                    .as_deref()
                    .is_none_or(|w| names.contains(w) || of_trait(w))
            } else if seg == name {
                same_type(def, name, module.is_some(), call, facts)
            } else {
                names.contains(seg) || of_trait(seg) || generic(seg)
            }
        }
    }
}
