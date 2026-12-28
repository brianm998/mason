// SPDX-License-Identifier: GPL-3.0-or-later

//! What of the difference between a batch member's tested tree and the batch's tree cannot
//! change how an existing test behaves (decision 2965). Only [`super::picked_since`] asks: the
//! selection of a task's checks, of its testing step, of landing and of the re-check after a
//! split is untouched.
//!
//! Two things are set aside. A new Rust file, with the `mod` line that declares it, when nothing
//! in it can reach code that did not change. And a `Cargo.lock` difference that is only the
//! version of the workspace's own packages. Whatever cannot be told with certainty is kept, and
//! picks tests as it always did.

use super::*;
use crate::affected::Pkg;
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

/// The part of a difference that selection may pass over.
#[derive(Debug, Default)]
pub struct Inert {
    /// New Rust files that nothing existing can reach into.
    pub new_files: BTreeSet<String>,
    /// Changed files, with the lines that declare a module of `new_files` taken out.
    pub stripped: BTreeMap<String, String>,
}

/// Attributes that add no code outside the item they stand on. `#[path]` is here for `mod`
/// lines.
const ATTRS: &[&str] = &[
    "allow",
    "arg",
    "cfg",
    "clap",
    "command",
    "default",
    "deny",
    "deprecated",
    "derive",
    "doc",
    "error",
    "expect",
    "forbid",
    "from",
    "ignore",
    "inline",
    "must_use",
    "non_exhaustive",
    "path",
    "repr",
    "serde",
    "should_panic",
    "source",
    "test",
    "tokio::test",
    "value",
    "warn",
];

/// Inner attributes (`#![..]`) that stay inside the file.
const INNER_ATTRS: &[&str] = &["allow", "cfg", "deny", "doc", "expect", "forbid", "warn"];

/// The attributes a `mod` line may carry and still be passed over.
const MOD_LINE_ATTRS: &[&str] = &["allow", "cfg", "deny", "doc", "expect", "path", "warn"];

/// Derives whose output is an implementation for the type itself.
const DERIVES: &[&str] = &[
    "Args",
    "Clone",
    "Copy",
    "Debug",
    "Default",
    "Deserialize",
    "Eq",
    "Error",
    "Hash",
    "Ord",
    "Parser",
    "PartialEq",
    "PartialOrd",
    "Serialize",
    "Subcommand",
    "ValueEnum",
];

/// Macros that may stand in an expression of a new file: none of them defines anything.
const MACROS: &[&str] = &[
    "anyhow",
    "assert",
    "assert_eq",
    "assert_ne",
    "bail",
    "cfg",
    "column",
    "concat",
    "debug",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "ensure",
    "env",
    "eprint",
    "eprintln",
    "error",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "info",
    "join",
    "json",
    "line",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "params",
    "pin",
    "print",
    "println",
    "select",
    "stringify",
    "todo",
    "trace",
    "unimplemented",
    "unreachable",
    "vec",
    "warn",
    "write",
    "writeln",
];

/// Words before a `!` that make it a negation, not a macro call.
const NOT_MACROS: &[&str] = &[
    "as", "break", "else", "if", "in", "let", "match", "move", "mut", "ref", "return", "while",
    "yield",
];

/// Why the text of a new file can reach code outside it, or `None` when it cannot. A file that
/// does not parse is one that can.
pub fn reaches_out(text: &str) -> Option<String> {
    let Ok(file) = syn::parse_file(text) else {
        return Some("it does not parse".into());
    };
    let Ok(tokens) = proc_macro2::TokenStream::from_str(text) else {
        return Some("it does not parse".into());
    };
    let mut impls = 0;
    if let Some(why) = scan_tokens(tokens, true, &mut impls) {
        return Some(why);
    }
    match scan_items(&file.items) {
        Err(why) => Some(why),
        Ok(found) if found != impls => Some("an `impl` inside a body".into()),
        Ok(_) => None,
    }
}

/// Attributes and macro calls anywhere in the file, and the `impl`s standing where an item can.
fn scan_tokens(tokens: proc_macro2::TokenStream, block: bool, impls: &mut usize) -> Option<String> {
    use proc_macro2::{Delimiter, TokenTree as T};
    let t: Vec<T> = tokens.into_iter().collect();
    for (i, tree) in t.iter().enumerate() {
        match tree {
            T::Punct(p) if p.as_char() == '#' => {
                let inner = matches!(t.get(i + 1), Some(T::Punct(b)) if b.as_char() == '!');
                let at = i + if inner { 2 } else { 1 };
                if let Some(T::Group(g)) = t.get(at) {
                    if g.delimiter() == Delimiter::Bracket {
                        if let Some(why) = bad_attr(g.stream(), inner) {
                            return Some(why);
                        }
                    }
                }
            }
            T::Ident(id) => {
                let word = id.to_string();
                if word == "macro_rules" {
                    return Some("`macro_rules!`".into());
                }
                if word == "impl" {
                    let item = match i.checked_sub(1).map(|j| &t[j]) {
                        None => block,
                        Some(T::Punct(p)) => p.as_char() == ';',
                        Some(T::Group(g)) => {
                            matches!(g.delimiter(), Delimiter::Brace | Delimiter::Bracket)
                        }
                        Some(T::Ident(b)) => b == "unsafe" || b == "default",
                        Some(T::Literal(_)) => false,
                    };
                    *impls += usize::from(item);
                }
                let call = matches!(t.get(i + 1), Some(T::Punct(p)) if p.as_char() == '!')
                    && matches!(t.get(i + 2), Some(T::Group(_)));
                if call && !NOT_MACROS.contains(&word.as_str()) && !MACROS.contains(&word.as_str())
                {
                    return Some(format!("a call of `{word}!`"));
                }
            }
            T::Group(g) => {
                let block = g.delimiter() == Delimiter::Brace;
                if let Some(why) = scan_tokens(g.stream(), block, impls) {
                    return Some(why);
                }
            }
            _ => {}
        }
    }
    None
}

fn bad_attr(body: proc_macro2::TokenStream, inner: bool) -> Option<String> {
    use proc_macro2::TokenTree as T;
    let mut path = String::new();
    let mut args = None;
    for tree in body {
        match tree {
            T::Ident(id) => path.push_str(&id.to_string()),
            T::Punct(p) if p.as_char() == ':' => path.push(':'),
            T::Group(g) => {
                args = Some(g.stream());
                break;
            }
            _ => break,
        }
    }
    let allowed = if inner { INNER_ATTRS } else { ATTRS };
    if !allowed.contains(&path.as_str()) && !path.starts_with("clippy::") {
        let bang = if inner { "!" } else { "" };
        return Some(format!("`#{bang}[{path}]`"));
    }
    if path == "derive" {
        let mut last = String::new();
        let mut names = vec![];
        for tree in args.into_iter().flatten() {
            match tree {
                T::Ident(id) => last = id.to_string(),
                T::Punct(p) if p.as_char() == ',' => names.push(std::mem::take(&mut last)),
                _ => {}
            }
        }
        names.push(last);
        if let Some(n) = names
            .iter()
            .find(|n| !n.is_empty() && !DERIVES.contains(&n.as_str()))
        {
            return Some(format!("`#[derive({n})]`"));
        }
    }
    None
}

/// The `impl` items of a module and of the modules inline in it, each for a type that the same
/// module declares; gives how many there are.
fn scan_items(items: &[syn::Item]) -> Result<usize, String> {
    use syn::Item as I;
    let own: BTreeSet<String> = items
        .iter()
        .filter_map(|i| match i {
            I::Struct(s) => Some(s.ident.to_string()),
            I::Enum(e) => Some(e.ident.to_string()),
            I::Union(u) => Some(u.ident.to_string()),
            _ => None,
        })
        .collect();
    let mut impls = 0;
    for item in items {
        match item {
            I::Impl(i) => {
                impls += 1;
                let name = match &*i.self_ty {
                    syn::Type::Path(p) if p.qself.is_none() && p.path.segments.len() == 1 => {
                        Some(p.path.segments[0].ident.to_string())
                    }
                    _ => None,
                };
                let generic = i.generics.type_params().any(|p| {
                    name.as_deref()
                        .is_some_and(|n| p.ident.to_string().as_str() == n)
                });
                if generic || !name.as_deref().is_some_and(|n| own.contains(n)) {
                    return Err("an `impl` for a type the file does not declare".into());
                }
            }
            I::Mod(m) => {
                if let Some((_, inner)) = &m.content {
                    impls += scan_items(inner)?;
                }
            }
            I::Macro(_) => return Err("a macro call where an item stands".into()),
            I::ForeignMod(_) => return Err("an `extern` block".into()),
            I::ExternCrate(_) => return Err("`extern crate`".into()),
            I::Verbatim(_) => return Err("an item that does not parse".into()),
            _ => {}
        }
    }
    Ok(impls)
}

/// A `mod name;` line at the top level of a file.
#[derive(Debug)]
struct ModLine {
    name: String,
    path: Option<String>,
    /// Every attribute on it is one of [`MOD_LINE_ATTRS`].
    plain: bool,
    /// The line indexes of the declaration and its attributes.
    lines: Vec<usize>,
}

fn mod_lines(text: &str) -> Vec<ModLine> {
    let code = crate::covtext::code_lines(text);
    // Strings are blanked, so that a line of one is never taken for a declaration or a brace.
    let masked = crate::covtext::masked_lines(text);
    let mut out = vec![];
    let mut depth = 0i32;
    // Attribute lines waiting for what they stand on.
    let mut attrs: Vec<(usize, String)> = vec![];
    for (i, line) in masked.iter().enumerate() {
        let mut rest = line.as_str();
        if rest.is_empty() {
            continue;
        }
        if depth == 0 {
            let mut here = attrs.clone();
            while let Some(a) = rest.strip_prefix("#[") {
                let Some(end) = a.find(']') else { break };
                here.push((i, rest[..end + 3].to_string()));
                rest = rest[end + 3..].trim_start();
            }
            if rest.is_empty() {
                attrs = here;
                continue;
            }
            attrs.clear();
            let decl = match rest.strip_prefix("pub") {
                Some(r) if r.starts_with('(') => r.split_once(')').map_or("", |(_, r)| r),
                Some(r) if r.starts_with(char::is_whitespace) => r,
                _ => rest,
            }
            .trim_start();
            let name = decl
                .strip_prefix("mod ")
                .and_then(|r| r.strip_suffix(';'))
                .map(str::trim)
                .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'));
            if let Some(name) = name {
                let attr_name = |a: &str| {
                    a[2..]
                        .split(['(', ']', '=', ' '])
                        .next()
                        .unwrap_or("")
                        .to_string()
                };
                let mut lines: Vec<usize> = here.iter().map(|(l, _)| *l).collect();
                lines.push(i);
                out.push(ModLine {
                    name: name.to_string(),
                    path: here
                        .iter()
                        .find(|(_, a)| attr_name(a) == "path")
                        .and_then(|(l, _)| code[*l].split_once("path")?.1.split('"').nth(1))
                        .map(String::from),
                    plain: here
                        .iter()
                        .all(|(_, a)| MOD_LINE_ATTRS.contains(&attr_name(a).as_str())),
                    lines,
                });
                continue;
            }
        }
        for c in line.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }
    }
    out
}

/// The files a `mod` line of `from` can stand for.
fn declared_by(from: &str, m: &ModLine, roots: &BTreeSet<&str>) -> Vec<String> {
    let (dir, file) = from.rsplit_once('/').unwrap_or(("", from));
    let join = |a: &str, b: &str| {
        if a.is_empty() {
            b.to_string()
        } else {
            format!("{a}/{b}")
        }
    };
    if let Some(p) = &m.path {
        return vec![join(dir, p.trim_start_matches("./"))];
    }
    let base = if matches!(file, "lib.rs" | "main.rs" | "mod.rs") || roots.contains(from) {
        dir.to_string()
    } else {
        join(dir, file.trim_end_matches(".rs"))
    };
    vec![
        join(&base, &format!("{}.rs", m.name)),
        join(&base, &format!("{}/mod.rs", m.name)),
    ]
}

/// Why the new file `path` can change what existing code does, whatever its `mod` line.
fn not_inert(
    path: &str,
    text: &str,
    pkgs: &[Pkg],
    read: &dyn Fn(&str) -> Option<String>,
    existed: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let owner = crate::affected::owner(pkgs, path);
    let rel = owner.map_or(path, |p| &path[p.dir.len() + 1..]);
    let parts: Vec<&str> = rel.split('/').collect();
    if rel == "build.rs" {
        return Some("a build script".into());
    }
    let root = matches!(
        parts.as_slice(),
        ["src", "lib.rs" | "main.rs"]
            | ["src", "bin", _]
            | ["src", "bin", _, "main.rs"]
            | ["tests" | "examples" | "benches", _]
            | ["tests" | "examples" | "benches", _, "main.rs"]
    ) || owner.is_some_and(|p| p.tests.iter().any(|t| t.src == path));
    if root {
        return Some("a crate root".into());
    }
    let manifest = owner.and_then(|p| read(&format!("{}/Cargo.toml", p.dir)));
    let manifest = match (&owner, manifest) {
        (None, _) => None,
        (Some(_), Some(t)) => match t.parse::<toml_edit::DocumentMut>() {
            Ok(d) => Some(d),
            Err(_) => return Some("its Cargo.toml does not parse".into()),
        },
        (Some(_), None) => return Some("its Cargo.toml cannot be read".into()),
    };
    let proc_macro = manifest
        .as_ref()
        .and_then(|d| d.get("lib")?.get("proc-macro")?.as_bool())
        .unwrap_or(false);
    if proc_macro {
        return Some("a file of a proc-macro crate".into());
    }
    let other = match path.strip_suffix("/mod.rs") {
        Some(dir) => format!("{dir}.rs"),
        None => format!("{}/mod.rs", path.trim_end_matches(".rs")),
    };
    if existed(&other) {
        return Some("it takes the place of a module".into());
    }
    // A module named like a crate the package uses takes that name from the code beside it.
    let name = match parts.as_slice() {
        [.., dir, "mod.rs"] => dir,
        [.., file] => file.trim_end_matches(".rs"),
        [] => "",
    };
    let is_crate = ["std", "core", "alloc", "test"].contains(&name)
        || manifest.as_ref().is_some_and(|d| {
            ["dependencies", "dev-dependencies", "build-dependencies"]
                .iter()
                .filter_map(|k| d.get(k)?.as_table_like())
                .any(|t| t.iter().any(|(k, _)| k.replace('-', "_") == name))
        });
    if is_crate {
        return Some("it is named like a crate".into());
    }
    reaches_out(text)
}

/// The inert part of a difference. `added` are the files the tested tree lacks, `changed` the
/// ones both trees hold; `read` gives a file of the worktree, `old` one of the tested tree, and
/// `existed` says whether the tested tree has a path.
pub fn inert(
    pkgs: &[Pkg],
    added: &[String],
    changed: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    old: &dyn Fn(&str) -> Option<String>,
    existed: &dyn Fn(&str) -> bool,
) -> Inert {
    let roots: BTreeSet<&str> = pkgs
        .iter()
        .flat_map(|p| p.tests.iter().map(|t| t.src.as_str()))
        .collect();
    let rust = |p: &&String| p.ends_with(".rs");
    let mut new_files: BTreeSet<String> = added
        .iter()
        .filter(rust)
        .filter(|p| read(p).is_some_and(|t| not_inert(p, &t, pkgs, read, existed).is_none()))
        .cloned()
        .collect();
    // A new module declared with an attribute that can do more than place it is not passed over.
    for from in added.iter().chain(changed).filter(rust) {
        let Some(text) = read(from) else { continue };
        for m in mod_lines(&text).iter().filter(|m| !m.plain) {
            for target in declared_by(from, m, &roots) {
                new_files.remove(&target);
            }
        }
    }
    let mut stripped = BTreeMap::new();
    for from in changed.iter().filter(rust) {
        let (Some(new), Some(before)) = (read(from), old(from)) else {
            continue;
        };
        if syn::parse_file(&new).is_err() || syn::parse_file(&before).is_err() {
            continue;
        }
        let had: BTreeSet<String> = mod_lines(&before).into_iter().map(|m| m.name).collect();
        let drop: BTreeSet<usize> = mod_lines(&new)
            .iter()
            .filter(|m| {
                !had.contains(&m.name)
                    && declared_by(from, m, &roots)
                        .iter()
                        .any(|t| new_files.contains(t))
            })
            .flat_map(|m| m.lines.iter().copied())
            .collect();
        if drop.is_empty() {
            continue;
        }
        let kept: Vec<&str> = new
            .lines()
            .enumerate()
            .map(|(i, l)| if drop.contains(&i) { "" } else { l })
            .collect();
        stripped.insert(from.clone(), kept.join("\n"));
    }
    Inert {
        new_files,
        stripped,
    }
}

/// A `Cargo.lock` with the versions of the workspace's own packages taken out, in a form two
/// files can be compared in; `None` when it does not parse.
fn without_own_versions(text: &str) -> Option<String> {
    let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    let packages = doc.get("package")?.as_array_of_tables()?;
    // The workspace's own packages are the ones with no source.
    let own: BTreeMap<String, String> = packages
        .iter()
        .filter(|p| p.get("source").is_none())
        .filter_map(|p| {
            let s = |k: &str| p.get(k)?.as_str().map(String::from);
            Some((s("name")?, s("version")?))
        })
        .collect();
    let mut out = String::new();
    for (key, item) in doc.iter().filter(|(k, _)| *k != "package") {
        out.push_str(&format!("{key}={}\n", item.to_string().trim()));
    }
    for p in packages.iter() {
        let member = p.get("source").is_none();
        out.push_str("[[package]]\n");
        let mut keys: Vec<&str> = p.iter().map(|(k, _)| k).collect();
        keys.sort_unstable();
        for key in keys {
            let value = p.get(key)?;
            if key == "version" && member {
                continue;
            }
            if key == "dependencies" {
                for d in value.as_array()?.iter() {
                    let d = d.as_str()?;
                    // `name version`, with no source, is how a member of two versions is named.
                    let d = match d.split_once(' ') {
                        Some((n, v)) if own.get(n).is_some_and(|o| o == v) => n,
                        _ => d,
                    };
                    out.push_str(&format!("dependency={d}\n"));
                }
                continue;
            }
            out.push_str(&format!("{key}={}\n", value.to_string().trim()));
        }
    }
    Some(out)
}

/// Do two `Cargo.lock`s differ only in the versions of the workspace's own packages?
pub fn lock_differs_only_in_own_versions(old: &str, new: &str) -> bool {
    matches!(
        (without_own_versions(old), without_own_versions(new)),
        (Some(a), Some(b)) if a == b
    )
}

/// Text by which a test file shows that it reads the source tree: what a new file or a lock
/// changes under it, whatever selection sees.
const TREE_MARKS: &[&str] = &[
    "CARGO_MANIFEST_DIR",
    "DAEMON_MODULES",
    "mason_it_modules::MODULES",
    "ls-files",
];

/// The tests of `known` whose own file reads the source tree. One that reads it only through a
/// helper in another file is not seen.
pub fn tree_readers(wt: &Path, known: &[crate::filtercheck::Known]) -> BTreeSet<String> {
    let mut reads: BTreeMap<String, bool> = BTreeMap::new();
    known
        .iter()
        .filter(|k| {
            *reads.entry(k.path.join("/")).or_insert_with_key(|module| {
                // The module path leaves out `lib`, `main` and `mod`: every file it can be.
                let files = [".rs", "/mod.rs", "/lib.rs", "/main.rs"];
                files.iter().any(|end| {
                    std::fs::read_to_string(wt.join(format!("{module}{end}")))
                        .is_ok_and(|t| TREE_MARKS.iter().any(|m| t.contains(m)))
                })
            })
        })
        .map(|k| k.full.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_new_file_may_hold() {
        for ok in [
            "//! A module.\n#![allow(dead_code)]\npub struct S;\nimpl S { pub fn f(&self) -> u8 { 1 } }\n",
            "pub enum E { A }\nimpl std::fmt::Display for E {\n    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, \"a\") }\n}\n",
            "#[derive(Debug, Clone, serde::Serialize)]\n#[serde(default)]\npub struct S { #[serde(skip)] a: u8 }\n",
            "pub fn f(x: impl Fn() -> u8) -> impl Iterator<Item = u8> { std::iter::once(if !(x() == 0) { 1 } else { 2 }) }\n",
            "#[cfg(test)]\nmod tests {\n    struct T;\n    impl T {}\n    #[test]\n    fn t() { assert_eq!(1, 1); let _ = vec![format!(\"{}\", 1)]; }\n}\n",
            "pub fn f() -> &'static str { \"macro_rules! impl #[no_mangle]\" }\n",
        ] {
            assert_eq!(reaches_out(ok), None, "{ok}");
        }
    }

    #[test]
    fn what_lets_a_new_file_reach_old_code() {
        let foreign = "an `impl` for a type the file does not declare";
        for (text, why) in [
            ("macro_rules! m { () => {} }", "`macro_rules!`"),
            ("#[macro_use]\nmod m;", "`#[macro_use]`"),
            ("#[macro_export]\nfn f() {}", "`#[macro_export]`"),
            ("#[no_mangle]\npub fn f() {}", "`#[no_mangle]`"),
            ("#[unsafe(no_mangle)]\npub fn f() {}", "`#[unsafe]`"),
            ("#[export_name = \"f\"]\npub fn g() {}", "`#[export_name]`"),
            (
                "#[link_section = \".x\"]\nstatic S: u8 = 0;",
                "`#[link_section]`",
            ),
            ("#[ctor::ctor]\nfn f() {}", "`#[ctor::ctor]`"),
            (
                "#[linkme::distributed_slice(ALL)]\nstatic S: u8 = 0;",
                "`#[linkme::distributed_slice]`",
            ),
            (
                "#[global_allocator]\nstatic A: u8 = 0;",
                "`#[global_allocator]`",
            ),
            ("#[panic_handler]\nfn p() {}", "`#[panic_handler]`"),
            ("#![no_std]\n", "`#![no_std]`"),
            ("#![must_use]\n", "`#![must_use]`"),
            ("#![recursion_limit = \"9\"]\n", "`#![recursion_limit]`"),
            ("#[cfg_attr(unix, no_mangle)]\nfn f() {}", "`#[cfg_attr]`"),
            (
                "#[derive(Registered)]\nstruct S;",
                "`#[derive(Registered)]`",
            ),
            ("inventory::submit! { 1 }", "a call of `submit!`"),
            ("fn f() { include!(\"x.rs\"); }", "a call of `include!`"),
            (
                "impl Drop for super::old::Thing { fn drop(&mut self) {} }",
                foreign,
            ),
            (
                "use crate::Thing;\nimpl Default for Thing { fn default() -> Self { Thing } }",
                foreign,
            ),
            (
                "use crate::Thing;\nimpl Thing { pub fn hello(&self) {} }",
                foreign,
            ),
            ("type A = crate::Thing;\nimpl A {}", foreign),
            ("trait T {}\nimpl<X> T for X {}", foreign),
            ("struct X;\ntrait T {}\nimpl<X> T for X {}", foreign),
            ("mod m { struct S; }\nimpl S {}", foreign),
            (
                "fn f() { impl Drop for crate::Thing { fn drop(&mut self) {} } }",
                "an `impl` inside a body",
            ),
            (
                "const _: () = { impl crate::T for u8 {} };",
                "an `impl` inside a body",
            ),
            ("extern crate a;", "`extern crate`"),
            ("extern \"C\" { fn f(); }", "an `extern` block"),
            ("fn f( {", "it does not parse"),
        ] {
            assert_eq!(reaches_out(text).as_deref(), Some(why), "{text}");
        }
    }

    fn pkgs() -> Vec<Pkg> {
        let meta = serde_json::json!({
            "workspace_members": ["a"],
            "packages": [{"id": "a", "name": "a", "manifest_path": "/w/a/Cargo.toml",
                "dependencies": [],
                "targets": [
                    {"kind": ["lib"], "name": "a", "src_path": "/w/a/src/lib.rs"},
                    {"kind": ["test"], "name": "named", "src_path": "/w/a/tests/named.rs"}
                ]}]
        });
        crate::affected::packages(&meta, Path::new("/w")).unwrap()
    }

    /// Whether `path`, new with `text`, is set aside when `from` changes from `before` to `now`.
    fn passed_over(
        manifest: &str,
        path: &str,
        text: &str,
        from: (&str, &str, &str),
        had: &[&str],
    ) -> Inert {
        let (from, before, now) = from;
        let read = |p: &str| match p {
            "a/Cargo.toml" => (manifest != UNREADABLE).then(|| manifest.to_string()),
            p if p == path => Some(text.to_string()),
            p if p == from => Some(now.to_string()),
            _ => None,
        };
        let old = |p: &str| (p == from).then(|| before.to_string());
        let existed = |p: &str| had.contains(&p);
        let changed = [from.to_string()];
        inert(
            &pkgs(),
            &[path.to_string()],
            &changed,
            &read,
            &old,
            &existed,
        )
    }

    const UNREADABLE: &str = "unreadable";
    const PLAIN: &str = "[package]\nname = \"a\"\n";
    const LIB: (&str, &str, &str) = (
        "a/src/lib.rs",
        "pub mod old;\n",
        "pub mod old;\n/// New.\n#[cfg(unix)]\npub(crate) mod fresh;\n",
    );

    #[test]
    fn a_plain_new_module_and_its_line_are_set_aside() {
        let i = passed_over(PLAIN, "a/src/fresh.rs", "pub fn f() {}", LIB, &[]);
        assert!(i.new_files.contains("a/src/fresh.rs"), "{i:?}");
        assert_eq!(
            i.stripped["a/src/lib.rs"].trim_end(),
            "pub mod old;\n/// New."
        );
        let at_path = (
            LIB.0,
            LIB.1,
            "pub mod old;\n#[path = \"other/fresh.rs\"]\nmod renamed;\n",
        );
        let i = passed_over(PLAIN, "a/src/other/fresh.rs", "fn f() {}", at_path, &[]);
        assert_eq!(i.stripped["a/src/lib.rs"].trim_end(), "pub mod old;");
        // Lines that are not the declaration stay, so they are judged as they always were.
        let more = (LIB.0, LIB.1, "use x::y;\nmod fresh;\nfn g() {}\n");
        let i = passed_over(PLAIN, "a/src/fresh.rs", "fn f() {}", more, &[]);
        assert_eq!(i.stripped["a/src/lib.rs"], "use x::y;\n\nfn g() {}");
        // A line of a string is not a declaration.
        let text = (
            LIB.0,
            "const S: &str = \"\";\n",
            "const S: &str = \"\nmod fresh;\n\";\n",
        );
        let i = passed_over(PLAIN, "a/src/fresh.rs", "fn f() {}", text, &[]);
        assert!(i.stripped.is_empty(), "{i:?}");
    }

    #[test]
    fn a_new_file_that_is_more_than_a_module_is_kept() {
        let body = "fn f() {}";
        let whole = |manifest: &str, path: &str, had: &[&str]| {
            let i = passed_over(manifest, path, body, LIB, had);
            assert!(i.new_files.is_empty(), "{path}: {i:?}");
            assert!(i.stripped.is_empty(), "{path}: {i:?}");
        };
        whole(PLAIN, "a/build.rs", &[]);
        for root in [
            "a/src/main.rs",
            "a/src/bin/tool.rs",
            "a/tests/fresh.rs",
            "a/tests/fresh/main.rs",
            "a/tests/named.rs",
            "a/benches/fresh.rs",
        ] {
            whole(PLAIN, root, &[]);
        }
        let proc = "[package]\nname = \"a\"\n[lib]\nproc-macro = true\n";
        whole(proc, "a/src/fresh.rs", &[]);
        whole("[package", "a/src/fresh.rs", &[]);
        whole(UNREADABLE, "a/src/fresh.rs", &[]);
        whole(PLAIN, "a/src/fresh.rs", &["a/src/fresh/mod.rs"]);
        whole(PLAIN, "a/src/fresh/mod.rs", &["a/src/fresh.rs"]);
        let dep = "[package]\nname = \"a\"\n[dependencies]\nfresh = \"1\"\n";
        whole(dep, "a/src/fresh.rs", &[]);
        whole(PLAIN, "a/src/core.rs", &[]);
    }

    #[test]
    fn a_module_line_that_does_more_than_declare_is_kept() {
        for line in [
            "#[macro_use]\nmod fresh;\n",
            "#[macro_use] mod fresh;\n",
            "#[cfg_attr(unix, macro_use)]\nmod fresh;\n",
        ] {
            let i = passed_over(PLAIN, "a/src/fresh.rs", "fn f() {}", (LIB.0, "", line), &[]);
            assert!(
                i.new_files.is_empty() && i.stripped.is_empty(),
                "{line}: {i:?}"
            );
        }
        // A module the file already declared is not a new one.
        let moved = (LIB.0, "mod fresh;\n", "#[cfg(unix)]\nmod fresh;\n");
        let i = passed_over(PLAIN, "a/src/fresh.rs", "fn f() {}", moved, &[]);
        assert!(i.stripped.is_empty(), "{i:?}");
    }

    #[test]
    fn a_lock_that_only_took_the_new_version() {
        let lock = |version: &str, dep: &str, extra: &str| {
            format!(
                "# x\nversion = 4\n\n[[package]]\nname = \"a\"\nversion = \"{version}\"\n\n\
                 [[package]]\nname = \"b\"\nversion = \"{version}\"\n\
                 dependencies = [\n \"a {version}\",\n \"dep\",\n]\n\n\
                 [[package]]\nname = \"dep\"\nversion = \"{dep}\"\n\
                 source = \"registry+x\"\nchecksum = \"c{dep}\"\n{extra}"
            )
        };
        let same = |a: String, b: String| lock_differs_only_in_own_versions(&a, &b);
        let base = lock("0.1.0", "1.0.0", "");
        assert!(same(base.clone(), lock("0.1.1", "1.0.0", "")));
        assert!(!same(base.clone(), lock("0.1.1", "1.0.1", "")));
        // Only the number of a dependency, with all else as it was.
        let number = base.replace("version = \"1.0.0\"", "version = \"1.0.1\"");
        assert!(!same(base.clone(), number));
        // A dependency named with its version keeps it.
        let named = |v: &str| base.replace(" \"dep\",\n", &format!(" \"dep {v}\",\n"));
        assert!(!same(named("1.0.0"), named("2.0.0")));
        let added = "\n[[package]]\nname = \"c\"\nversion = \"0.1.0\"\n";
        assert!(!same(base.clone(), lock("0.1.0", "1.0.0", added)));
        assert!(!same(base.clone(), base.replace("c1.0.0", "other")));
        assert!(!same(base.clone(), base.replace("registry+x", "git+y")));
        assert!(!same(base.clone(), base.replace(" \"dep\",\n", "")));
        assert!(!same(
            base.clone(),
            base.replace("version = 4", "version = 3")
        ));
        assert!(!same(base.clone(), "[[package".into()));
        assert!(!same("[[package".into(), "[[package".into()));
    }
}
