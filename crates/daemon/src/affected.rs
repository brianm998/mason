// SPDX-License-Identifier: GPL-3.0-or-later

//! Which cargo tests a change can affect (#538, decisions 0539, 1656).
//!
//! `scope` picks whole packages. This picks tests inside them, from what was measured: the
//! coverage map (`covmap.rs`) says which functions each test of every test binary executed and
//! which tracked files it opened, and the diff says which functions changed. A changed function
//! selects the tests that executed it; a new test, or a test whose own text changed, runs; a
//! `mod`/`use` line, a comment or a blank selects nothing. Where the map does not know (a binary
//! it does not cover, an existing file it has no record of, no map at all) the binary runs whole.
//! Only a path that can reach every target (the root `Cargo.toml` and `Cargo.lock`, the
//! toolchain file, `.cargo/`, a path the suite's own command names) selects everything, and says
//! which (#652). Nothing is picked by the words in a source file or by a module's name.
//!
//! The landing batch keeps this narrowed selection past a red (`narrow_past_red` in
//! `.mason/landing.toml`), so what it leaves out is run by the nightly full test, which is the
//! backstop.

use crate::covmap::{hash_text, CoverageMap};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::Path;

/// One workspace package, as far as test selection needs it.
#[derive(Clone, Debug, Default)]
pub struct Pkg {
    pub name: String,
    /// Relative to the workspace root, no trailing slash.
    pub dir: String,
    /// Names of the workspace packages it depends on by path.
    pub deps: Vec<String>,
    /// The library target's name as code writes it (`mason_daemon`).
    pub lib: Option<String>,
    pub bins: Vec<String>,
    pub tests: Vec<TestTarget>,
}

/// An integration test target.
#[derive(Clone, Debug)]
pub struct TestTarget {
    pub name: String,
    /// Its root file, relative to the workspace root.
    pub src: String,
}

/// What to run in one package. `whole` runs the package's every target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Group {
    pub lib: bool,
    /// Every binary's unit tests (`--bins`).
    pub bins: bool,
    pub doc: bool,
    /// Integration targets run whole.
    pub tests: BTreeSet<String>,
    pub whole: bool,
    /// Single binaries' unit tests run whole (`--bin name`).
    pub bin_names: BTreeSet<String>,
    /// Test binaries narrowed to some tests: the cargo selector (`--lib`, `--bin name`,
    /// `--test name`) to its libtest filters. A binary also run whole drops its filters.
    pub filters: BTreeMap<String, BTreeSet<String>>,
    /// One line per narrowed binary, how its tests were picked.
    pub notes: Vec<String>,
    /// How each narrowed or whole-run binary was decided, as structure ([`summary`]).
    pub picks: Vec<BinPick>,
    /// Why the package runs whole, when a path of it says so (a manifest, a build script).
    pub whole_why: Option<String>,
    /// Impact picks the budget deferred to the landing batch, as `bin id/test name`.
    pub deferred: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Something that can affect every target changed: run everything. `because` names the path.
    All { because: String },
    /// Per package name.
    Some(BTreeMap<String, Group>),
}

/// The packages of `cargo metadata --no-deps` output (`root` is the canonical workspace root).
pub fn packages(meta: &Value, root: &Path) -> Option<Vec<Pkg>> {
    let members: BTreeSet<&str> = meta["workspace_members"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let rel = |p: &str| -> Option<String> {
        Some(
            Path::new(p)
                .strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .to_string(),
        )
    };
    let mut out = vec![];
    for p in meta["packages"].as_array()? {
        if !members.is_empty() && !members.contains(p["id"].as_str().unwrap_or_default()) {
            continue;
        }
        let manifest = rel(p["manifest_path"].as_str()?)?;
        let dir = manifest
            .rsplit_once('/')
            .map_or("", |(d, _)| d)
            .trim_matches('/')
            .to_string();
        let mut pkg = Pkg {
            name: p["name"].as_str()?.to_string(),
            dir,
            deps: p["dependencies"]
                .as_array()
                .map(|d| {
                    d.iter()
                        .filter(|d| d["path"].is_string())
                        .filter_map(|d| d["name"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            ..Default::default()
        };
        for t in p["targets"].as_array().into_iter().flatten() {
            let kinds: Vec<&str> = t["kind"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let name = t["name"].as_str().unwrap_or_default().to_string();
            if kinds
                .iter()
                .any(|k| k.ends_with("lib") || *k == "proc-macro")
            {
                pkg.lib = Some(name.replace('-', "_"));
            } else if kinds.contains(&"bin") {
                pkg.bins.push(name);
            } else if kinds.contains(&"test") {
                if let Some(src) = t["src_path"].as_str().and_then(rel) {
                    pkg.tests.push(TestTarget { name, src });
                }
            }
        }
        out.push(pkg);
    }
    Some(out)
}

/// Paths that no cargo test of ours reads as input: docs, markdown, and the exit scripts (the
/// `exit-scripts` suite runs those). Decision 0173 kept the cargo suite for docs-only changes;
/// decision 0539 replaces that with the smoke set here and the whole run at the batch.
pub(crate) fn ignorable(path: &str) -> bool {
    path.starts_with("docs/")
        || path.ends_with(".md")
        || path.starts_with("scripts/exit/")
        // The client sources are built by the swift and compose suites; no cargo test reads
        // them (`tokens.toml`, `mascot.toml` and `features.toml` sit directly in `clients/`).
        || path.starts_with("clients/swift/")
        || path.starts_with("clients/compose/")
        || path == crate::scope::SMOKE_FILE
        || path == crate::scope::REGRESSION_FILE
}

/// Does the map record a test reading `path`, or a binary whose build included it? A path that
/// [`ignorable`] says no test reads is still selected for when it does.
pub(crate) fn map_knows(cov: Option<&CoverageMap>, path: &str) -> bool {
    let Some(c) = cov else {
        return false;
    };
    c.inputs.values().any(|i| i.contains(path))
        || (c.reads_measured && c.bins.keys().any(|b| !c.tests_reading(b, path).is_empty()))
}

/// Does a change touch only paths no cargo test of ours reads ([`ignorable`])? Empty: no.
pub fn reads_none(paths: &[String]) -> bool {
    !paths.is_empty() && paths.iter().all(|p| ignorable(p))
}

pub(crate) fn owner<'a>(pkgs: &'a [Pkg], path: &str) -> Option<&'a Pkg> {
    pkgs.iter()
        .filter(|p| !p.dir.is_empty())
        .filter(|p| {
            path.strip_prefix(&p.dir)
                .is_some_and(|r| r.starts_with('/'))
        })
        .max_by_key(|p| p.dir.len())
}

fn target_owns(t: &TestTarget, path: &str) -> bool {
    if t.src == path {
        return true;
    }
    match t.src.strip_suffix("/main.rs") {
        Some(dir) => path.strip_prefix(dir).is_some_and(|r| r.starts_with('/')),
        None => false,
    }
}

/// A `tests/<dir>/main.rs` target seen as its `mod <name>;` modules (#655).
struct DirTarget {
    dir: String,
    /// Module name and the text of its file(s), the module's own subtree only.
    mods: Vec<(String, String)>,
}

impl DirTarget {
    /// The module a changed path belongs to, if any: `dir/name.rs` or anything under `dir/name/`.
    fn module_of(&self, path: &str) -> Option<&str> {
        let rest = path.strip_prefix(&self.dir)?.strip_prefix('/')?;
        self.mods
            .iter()
            .map(|(n, _)| n.as_str())
            .find(|n| rest == format!("{n}.rs") || rest.starts_with(&format!("{n}/")))
    }

    /// The modules that use one of `edited`, directly or through another, without `edited`.
    fn users_of(&self, edited: &BTreeSet<String>) -> BTreeSet<String> {
        let refs: Vec<(&str, BTreeSet<&str>)> = self
            .mods
            .iter()
            .map(|(n, text)| (n.as_str(), sibling_refs(text)))
            .collect();
        let mut found: BTreeSet<&str> = edited.iter().map(String::as_str).collect();
        loop {
            let more: Vec<&str> = refs
                .iter()
                .filter(|(n, r)| !found.contains(n) && !r.is_disjoint(&found))
                .map(|(n, _)| *n)
                .collect();
            if more.is_empty() {
                break;
            }
            found.extend(more);
        }
        found
            .into_iter()
            .filter(|n| !edited.contains(*n))
            .map(String::from)
            .collect()
    }
}

/// The names `text` reaches as `crate::name` or `super::name`, also inside a `crate::{a, b::c}`
/// group. A word scan: a comment or a string counts too, which only runs more.
fn sibling_refs(text: &str) -> BTreeSet<&str> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let leading = |s: &'_ str| s.find(|c| !ident(c)).unwrap_or(s.len());
    let mut out = BTreeSet::new();
    for root in ["crate::", "super::"] {
        for (at, _) in text.match_indices(root) {
            let rest = &text[at + root.len()..];
            let Some(group) = rest.strip_prefix('{') else {
                out.insert(&rest[..leading(rest)]);
                continue;
            };
            // The first name of each entry at the group's own depth.
            let mut depth = 0;
            let mut first = true;
            for (i, c) in group.char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' if depth == 0 => break,
                    '}' => depth -= 1,
                    ',' if depth == 0 => first = true,
                    c if depth == 0 && first && ident(c) => {
                        first = false;
                        out.insert(&group[i..i + leading(&group[i..])]);
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

/// The modules of a directory target. When its `main.rs` has a generated module list
/// ([`mason_modlist::GENERATED_MARKER`]) they are the `.rs` files of its directory, by the rule the
/// generator uses; otherwise they are the `mod name;` lines of its `main.rs` that have a file
/// beside it and carry no `#[path]` (an included shared harness is not a module). `None` for a
/// single-file target or one with no such module.
fn dir_target(
    t: &TestTarget,
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
) -> Option<DirTarget> {
    let dir = t.src.strip_suffix("/main.rs")?;
    let main = read(&t.src)?;
    let mut names: Vec<String> = vec![];
    if main
        .lines()
        .any(|line| line.trim() == mason_modlist::GENERATED_MARKER)
    {
        let prefix = format!("{dir}/");
        names =
            mason_modlist::test_modules_of(files.iter().filter_map(|f| f.strip_prefix(&prefix)));
    } else {
        let mut prev_path = false;
        for line in main.lines() {
            let l = line.trim();
            let has_path = l.contains("#[path");
            let decl = l
                .strip_prefix("pub(crate) ")
                .or_else(|| l.strip_prefix("pub "))
                .unwrap_or(l);
            let decl = decl.rsplit("] ").next().unwrap_or(decl);
            if let Some(name) = decl
                .strip_prefix("mod ")
                .and_then(|r| r.strip_suffix(';'))
                .map(str::trim)
            {
                if !has_path && !prev_path {
                    names.push(name.to_string());
                }
            }
            prev_path = l.starts_with("#[path") && !l.contains(';');
        }
    }
    let mut mods = vec![];
    for name in names {
        let own = format!("{dir}/{name}.rs");
        let sub = format!("{dir}/{name}/");
        let mine: Vec<&String> = files
            .iter()
            .filter(|f| **f == own || (f.starts_with(&sub) && f.ends_with(".rs")))
            .collect();
        if !mine.is_empty() {
            let text = mine
                .iter()
                .map(|f| read(f).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n");
            mods.push((name, text));
        }
    }
    (!mods.is_empty()).then(|| DirTarget {
        dir: dir.to_string(),
        mods,
    })
}

/// The modules of a directory target with their text, as selection reads them: what the
/// coverage map hashes to see which modules changed since it was made.
pub fn module_texts(
    t: &TestTarget,
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    dir_target(t, files, read).map_or_else(Vec::new, |d| d.mods)
}

/// The packages that depend on `name` through any chain of path dependencies, and `name`.
pub(crate) fn family<'a>(pkgs: &'a [Pkg], name: &'a str) -> BTreeSet<&'a str> {
    let mut family: BTreeSet<&str> = BTreeSet::from([name]);
    loop {
        let more: Vec<&str> = pkgs
            .iter()
            .filter(|q| !family.contains(q.name.as_str()))
            .filter(|q| q.deps.iter().any(|d| family.contains(d.as_str())))
            .map(|q| q.name.as_str())
            .collect();
        if more.is_empty() {
            return family;
        }
        family.extend(more);
    }
}

/// Can this path reach every target? `named` is the suite's command text.
pub(crate) fn reaches_all(path: &str, named: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    path == "Cargo.toml"
        || path == "Cargo.lock"
        || file.starts_with("rust-toolchain") && !path.contains('/')
        || path.starts_with(".cargo/")
        || (!path.is_empty() && named.contains(path))
}

/// The functions of Rust source `text` as (name, first line, last line), 1-based, innermost
/// last. A light scanner: it skips comments, strings and char literals, and takes a body from
/// the first `{` after `fn name` outside parentheses; a declaration ending in `;` has none.
pub fn fn_spans(text: &str) -> Vec<(String, u32, u32)> {
    let b: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut line = 1u32;
    let mut depth = 0i32;
    // (name, line of `fn`, nesting of ()[] since the name)
    let mut pending: Option<(String, u32, i32)> = None;
    let mut stack: Vec<(i32, String, u32)> = vec![];
    let mut i = 0;
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    while i < b.len() {
        let c = b[i];
        match c {
            '\n' => line += 1,
            '/' if b.get(i + 1) == Some(&'/') => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '/' if b.get(i + 1) == Some(&'*') => {
                let mut n = 0;
                while i < b.len() {
                    if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                        n += 1;
                        i += 2;
                    } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                        n -= 1;
                        i += 2;
                        if n == 0 {
                            break;
                        }
                    } else {
                        if b[i] == '\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                }
                continue;
            }
            'r' if i == 0 || !ident(b[i - 1]) => {
                // A raw string r#"..."#, or an identifier starting with r.
                let mut j = i + 1;
                while b.get(j) == Some(&'#') {
                    j += 1;
                }
                if b.get(j) == Some(&'"') && (j > i + 1 || b.get(i + 1) == Some(&'"')) {
                    let hashes = j - i - 1;
                    j += 1;
                    while j < b.len() {
                        if b[j] == '"' && (1..=hashes).all(|k| b.get(j + k) == Some(&'#')) {
                            j += hashes;
                            break;
                        }
                        if b[j] == '\n' {
                            line += 1;
                        }
                        j += 1;
                    }
                    i = j + 1;
                    continue;
                }
            }
            '"' => {
                i += 1;
                while i < b.len() && b[i] != '"' {
                    if b[i] == '\\' {
                        i += 1;
                    }
                    if b.get(i) == Some(&'\n') {
                        line += 1;
                    }
                    i += 1;
                }
                i += 1;
                continue;
            }
            '\'' => {
                // A char literal ('x', '\n') or a lifetime ('a).
                if b.get(i + 1) == Some(&'\\') {
                    i += 2;
                    while i < b.len() && b[i] != '\'' {
                        i += 1;
                    }
                    i += 1;
                    continue;
                } else if b.get(i + 2) == Some(&'\'') {
                    i += 3;
                    continue;
                }
            }
            '(' | '[' => {
                if let Some(p) = pending.as_mut() {
                    p.2 += 1;
                }
            }
            ')' | ']' => {
                if let Some(p) = pending.as_mut() {
                    p.2 -= 1;
                }
            }
            ';' => {
                if pending.as_ref().is_some_and(|p| p.2 <= 0) {
                    pending = None;
                }
            }
            '{' => {
                if let Some((n, l, nest)) = pending.take() {
                    if nest <= 0 {
                        stack.push((depth, n, l));
                    } else {
                        pending = Some((n, l, nest));
                    }
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if stack.last().is_some_and(|(d, _, _)| *d == depth) {
                    if let Some((_, n, l)) = stack.pop() {
                        out.push((n, l, line));
                    }
                }
            }
            'f' if (i == 0 || !ident(b[i - 1]))
                && b.get(i + 1) == Some(&'n')
                && b.get(i + 2).is_some_and(|c| c.is_whitespace()) =>
            {
                let mut j = i + 2;
                while b.get(j).is_some_and(|c| c.is_whitespace()) {
                    j += 1;
                }
                let st = j;
                while b.get(j).is_some_and(|c| ident(*c)) {
                    j += 1;
                }
                if j > st {
                    pending = Some((b[st..j].iter().collect(), line, 0));
                    i = j;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// What the diff base had for a path: its text, nothing (the change adds the file) or it could
/// not be read (then nothing is known of what changed in it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Old {
    Text(String),
    Absent,
    Unknown,
}

/// The test binaries of a package: each one's map id and its cargo selector.
fn binaries(p: &Pkg) -> Vec<(String, String)> {
    let mut v = vec![];
    if p.lib.is_some() {
        v.push((
            crate::covmap::bin_id(&p.name, "lib", ""),
            "--lib".to_string(),
        ));
    }
    for b in &p.bins {
        v.push((
            crate::covmap::bin_id(&p.name, "bin", b),
            format!("--bin {b}"),
        ));
    }
    for t in &p.tests {
        v.push((
            crate::covmap::bin_id(&p.name, "test", &t.name),
            format!("--test {}", t.name),
        ));
    }
    v
}

/// What is to run in one test binary.
#[derive(Default)]
struct Acc {
    whole: bool,
    /// Why it runs whole: the first reason found.
    whole_why: Option<String>,
    /// What drove the picks: cause to the filters (as in `names`) it added.
    why: BTreeMap<String, BTreeSet<String>>,
    /// Libtest filters (substrings of a test's full name): full names from the map, `module::`
    /// prefixes, and the bare names of tests the diff adds or changes.
    names: BTreeSet<String>,
    /// With a budget: the map's impact picks, by exact test name to how close the map puts it
    /// (0 a function-level hit, 1 file-level), ranked and cut by [`Budget`] (decision 1667).
    extras: BTreeMap<String, u8>,
    /// Source files whose reads were ignored as ambient (shared setup opens them).
    ambient: BTreeSet<String>,
}

impl Acc {
    /// Run the whole binary, for `why` (the first reason is kept).
    fn run_whole(&mut self, why: impl Into<String>) {
        self.whole = true;
        self.whole_why.get_or_insert_with(|| why.into());
    }

    /// Note that `cause` added these filters.
    fn because<I: IntoIterator<Item = S>, S: Into<String>>(&mut self, cause: &str, filters: I) {
        self.why
            .entry(cause.to_string())
            .or_default()
            .extend(filters.into_iter().map(Into::into));
    }
}

/// The libtest filters the picked groups name, for [`mason_testing::Suite::selected_tests`]: empty
/// when any group runs a whole target or package (what runs is then not named), or none names a
/// filter. Called before the smoke set is added, so smoke tests never count as selected.
pub fn selected_filters(groups: &BTreeMap<String, Group>) -> Vec<String> {
    let whole = groups.values().any(|g| {
        g.whole || g.lib || g.bins || g.doc || !g.tests.is_empty() || !g.bin_names.is_empty()
    });
    if whole {
        return vec![];
    }
    let mut v: Vec<String> = groups
        .values()
        .flat_map(|g| g.filters.values().flatten().cloned())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// How the run of one test binary was decided, for the notes of a check (what made it big).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BinPick {
    pub id: String,
    /// Tests the map holds for it (0 when it does not cover the binary).
    pub total: usize,
    /// Tests the pick names (all of them when it runs whole and the map knows them).
    pub picked: usize,
    /// Set when the binary runs whole: why.
    pub whole: Option<String>,
    /// Tests by cause; a test can have several.
    pub causes: Vec<(String, usize)>,
    /// Each picked test with the causes that picked it (empty when the binary runs whole or the
    /// map does not list its tests): what `mason check --explain` and the replay report.
    pub tests: Vec<(String, Vec<String>)>,
    /// Set when the filter list is too long for one run and is split: the number of runs.
    pub split: Option<usize>,
    /// Set when the list was folded to module prefixes that match tests the pick does not name:
    /// (prefixes used, tests run that were not picked).
    pub folded: Option<(usize, usize)>,
    /// Source files that most of the binary's tests open: their reads pick nothing.
    pub ambient: Vec<String>,
}

impl BinPick {
    /// The one-line account of the pick.
    pub fn line(&self, commit: &str) -> String {
        let mut line = self.line_core(commit);
        if !self.ambient.is_empty() {
            line.push_str(&format!(
                "; ambient reads ignored: {}",
                self.ambient.join(", ")
            ));
        }
        line
    }

    fn line_core(&self, commit: &str) -> String {
        let id = &self.id;
        match &self.whole {
            Some(w) if self.total > 0 => format!("{id}: run whole ({} tests), {w}", self.total),
            Some(w) => format!("{id}: run whole, {w}"),
            None => {
                let causes: Vec<String> = self
                    .causes
                    .iter()
                    .map(|(c, n)| format!("{n} from {c}"))
                    .collect();
                format!(
                    "{id}: {} of {} tests, by the coverage map of {commit}{}{}",
                    self.picked,
                    self.total,
                    if causes.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", causes.join("; "))
                    },
                    match self.split {
                        Some(n) => format!(", split into {n} runs"),
                        None => String::new(),
                    } + &match self.folded {
                        Some((p, x)) => format!(", folded to {p} prefixes, +{x} tests not picked"),
                        None => String::new(),
                    }
                )
            }
        }
    }
}

/// The tests of `bins` in one line: how many binaries run whole and why, how many tests the
/// narrowed ones pick, and what drove those picks most.
pub fn summary(bins: &[BinPick]) -> String {
    let whole: Vec<&BinPick> = bins.iter().filter(|b| b.whole.is_some()).collect();
    let narrowed: Vec<&BinPick> = bins.iter().filter(|b| b.whole.is_none()).collect();
    let (picked, total): (usize, usize) = narrowed
        .iter()
        .fold((0, 0), |(p, t), b| (p + b.picked, t + b.total));
    let mut parts = vec![format!(
        "{} test binaries narrowed to {picked} of {total} tests",
        narrowed.len()
    )];
    let mut by_cause: BTreeMap<&str, usize> = BTreeMap::new();
    for b in &narrowed {
        for (c, n) in &b.causes {
            *by_cause.entry(c.as_str()).or_default() += n;
        }
    }
    let mut causes: Vec<(&str, usize)> = by_cause.into_iter().collect();
    causes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    if !causes.is_empty() {
        let top: Vec<String> = causes
            .iter()
            .take(4)
            .map(|(c, n)| format!("{n} from {c}"))
            .collect();
        parts.push(format!("picked by: {}", top.join(", ")));
    }
    if !whole.is_empty() {
        let mut why: BTreeMap<&str, usize> = BTreeMap::new();
        for b in &whole {
            *why.entry(b.whole.as_deref().unwrap_or("")).or_default() += 1;
        }
        let why: Vec<String> = why.iter().map(|(w, n)| format!("{n}: {w}")).collect();
        parts.push(format!(
            "{} test binaries run whole ({})",
            whole.len(),
            why.join("; ")
        ));
    }
    parts.join("; ")
}

/// A time budget on the extra tests a selection adds (decision 1667). Tests in files the change
/// edits, the unit tests of the changed files and the smoke set always run; the map's impact
/// picks run in rank order while their recorded time fits `limit_ms`; the rest are deferred to
/// the landing batch, which runs the whole workspace.
#[derive(Clone, Debug, Default)]
pub struct Budget {
    pub limit_ms: u64,
    /// Recorded time of a test by name (the store's `test_times` medians).
    pub times: BTreeMap<String, u64>,
    /// Tests that failed in their last recorded run.
    pub failed: BTreeSet<String>,
}

/// A test placed by the budget: its bin id and name.
pub type Placed = (String, String);

impl Budget {
    fn median(&self) -> u64 {
        let mut v: Vec<u64> = self.times.values().copied().collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied().unwrap_or(0)
    }

    fn cost(&self, test: &str, median: u64) -> u64 {
        self.times.get(test).copied().unwrap_or(median)
    }

    /// Split `extras` (bin id, test name, closeness) into the ones that run and the ones that
    /// wait: failed-last-run first, then closeness, then cheapest, then name; added until the
    /// next one would pass the limit.
    pub fn split(&self, extras: Vec<(String, String, u8)>) -> (Vec<Placed>, Vec<Placed>) {
        // A limit of 0 is "none of them": a pick the map never timed costs 0 and would fit.
        if self.limit_ms == 0 {
            return (vec![], extras.into_iter().map(|(i, n, _)| (i, n)).collect());
        }
        let median = self.median();
        let mut ranked = extras;
        ranked.sort_by(|a, b| {
            let key = |x: &(String, String, u8)| {
                (
                    !self.failed.contains(&x.1),
                    x.2,
                    self.cost(&x.1, median),
                    x.0.clone(),
                    x.1.clone(),
                )
            };
            key(a).cmp(&key(b))
        });
        let (mut run, mut wait) = (vec![], vec![]);
        let mut used = 0u64;
        let mut full = false;
        for (id, name, _) in ranked {
            let c = self.cost(&name, median);
            if !full && used.saturating_add(c) <= self.limit_ms {
                used += c;
                run.push((id, name));
            } else {
                full = true;
                wait.push((id, name));
            }
        }
        (run, wait)
    }
}

/// The highest tier (C0 over C1 over C2 over C3) among `paths` by the manifest `tiers`. `None`
/// when nothing can be placed: no manifest, or no paths. A path no rule names is C2 (the
/// manifest's own default).
pub fn change_tier(
    tiers: &mason_definition::code_tiers::Tiers,
    paths: &[String],
) -> Option<mason_definition::code_tiers::Tier> {
    if tiers.rules.is_empty() {
        return None;
    }
    paths.iter().map(|p| tiers.tier_of(p, None).0).min()
}

/// The budget limit for a change of tier `change` (decision 2806, amending 1667). The scalar
/// `impact_budget = "20m"` is every tier, as before. The table form budgets only a change whose
/// highest tier is C2 or C3, by that tier's key; a C0 or C1 change, an unplaced one, or a tier the
/// table does not name, is never budgeted.
pub fn budget_limit(
    scalar: Option<std::time::Duration>,
    per_tier: &BTreeMap<String, std::time::Duration>,
    change: Option<mason_definition::code_tiers::Tier>,
) -> Option<std::time::Duration> {
    use mason_definition::code_tiers::Tier;
    if per_tier.is_empty() {
        return scalar;
    }
    match change? {
        Tier::C2 => per_tier.get("c2").copied(),
        Tier::C3 => per_tier.get("c3").copied(),
        Tier::C0 | Tier::C1 => None,
    }
}

/// Shorten a long list of filters: every module whose tests the list picks entirely becomes one
/// `module::` prefix.
fn compress(names: &BTreeSet<String>, all: &BTreeSet<&str>) -> BTreeSet<String> {
    let mut by_mod: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for t in all {
        if let Some((m, _)) = t.split_once("::") {
            by_mod.entry(m).or_default().1 += 1;
        }
    }
    for t in all {
        if let Some((m, _)) = t.split_once("::") {
            if picked_by(names, t) {
                by_mod.entry(m).or_default().0 += 1;
            }
        }
    }
    // A prefix is a substring filter: it must not match a test the list does not name exactly.
    let unpicked: Vec<&str> = all
        .iter()
        .copied()
        .filter(|t| !names.contains(*t))
        .collect();
    let whole: BTreeSet<&str> = by_mod
        .iter()
        .filter(|(m, (picked, total))| {
            let prefix = format!("{m}::");
            *total > 1 && picked == total && !unpicked.iter().any(|t| t.contains(&prefix))
        })
        .map(|(m, _)| *m)
        .collect();
    names
        .iter()
        .filter(|n| {
            !all.contains(n.as_str()) || n.split_once("::").is_none_or(|(m, _)| !whole.contains(m))
        })
        .cloned()
        .chain(whole.iter().map(|m| format!("{m}::")))
        .collect()
}

fn filter_chars(names: &BTreeSet<String>) -> usize {
    names.iter().map(|n| n.len() + 1).sum()
}

/// Fold a list that is still too long: replace the filters under a module path (`a::b::`, then
/// `a::`) by that prefix, taking first the prefixes that add the fewest unpicked tests, until
/// the list fits `max`. `picked` are the original filters. Returns the list and the number of
/// prefixes used, or None when even the folds do not fit (the binary then runs whole).
#[cfg(test)]
fn fold(
    names: &BTreeSet<String>,
    picked: &BTreeSet<String>,
    all: &BTreeSet<&str>,
    max: usize,
) -> Option<(BTreeSet<String>, usize)> {
    fold_inexact(names, picked, all, max, 0).map(|(f, n, _)| (f, n))
}

/// `fold`, but a prefix may also match unpicked tests while the prefixes in use together add at
/// most `max_extra` of them (cheapest first). Returns the list, the prefixes used and the
/// unpicked tests the list now runs.
#[cfg(test)]
fn fold_inexact(
    names: &BTreeSet<String>,
    picked: &BTreeSet<String>,
    all: &BTreeSet<&str>,
    max: usize,
    max_extra: usize,
) -> Option<(BTreeSet<String>, usize, usize)> {
    fold_with(names, &fold_candidates(picked, all), max, max_extra)
}

/// The module prefixes a fold may use, cheapest first: (the unpicked tests it runs, its length,
/// the prefix). Among equals the shorter (higher-level) prefix saves more.
fn fold_candidates(picked: &BTreeSet<String>, all: &BTreeSet<&str>) -> Vec<(usize, usize, String)> {
    let (hit, rest): (Vec<&str>, Vec<&str>) =
        all.iter().copied().partition(|t| picked_by(picked, t));
    let mut cands: BTreeSet<String> = BTreeSet::new();
    for t in &hit {
        let parts: Vec<&str> = t.split("::").collect();
        for i in 1..parts.len() {
            cands.insert(format!("{}::", parts[..i].join("::")));
        }
    }
    let mut ranked: Vec<(usize, usize, String)> = cands
        .into_iter()
        .map(|c| {
            let extra = rest.iter().filter(|t| picks(&c, t)).count();
            (extra, c.len(), c)
        })
        .collect();
    ranked.sort();
    ranked
}

/// The strings of `set` that start with `prefix`: they sit together in its order.
fn starting_with<'a>(
    set: &'a BTreeSet<String>,
    prefix: &'a str,
) -> impl Iterator<Item = &'a String> {
    let from = (Bound::Included(prefix), Bound::Unbounded);
    set.range::<str, _>(from)
        .take_while(move |n| n.starts_with(prefix))
}

/// [`fold_inexact`] over candidates already ranked, so that one ranking serves every budget.
fn fold_with(
    names: &BTreeSet<String>,
    ranked: &[(usize, usize, String)],
    max: usize,
    max_extra: usize,
) -> Option<(BTreeSet<String>, usize, usize)> {
    let mut cur = names.clone();
    let mut chars = filter_chars(&cur);
    // The prefixes in use, and the unpicked tests each runs.
    let mut used: BTreeMap<&str, usize> = BTreeMap::new();
    let mut extra_total = 0usize;
    // A prefix that runs more than `max_extra` unpicked tests is never used.
    for (extra, _, c) in ranked.iter().take_while(|r| r.0 <= max_extra) {
        if chars <= max {
            break;
        }
        // Already under a prefix in use.
        if (0..=c.len()).any(|i| c.get(..i).is_some_and(|u| used.contains_key(u))) {
            continue;
        }
        let covered: Vec<String> = starting_with(&cur, c).cloned().collect();
        let saved: usize = covered.iter().map(|n| n.len() + 1).sum();
        if saved <= c.len() + 1 {
            continue;
        }
        let nested: Vec<(&str, usize)> = used
            .range::<str, _>((Bound::Included(c.as_str()), Bound::Unbounded))
            .take_while(|(u, _)| u.starts_with(c.as_str()))
            .map(|(u, e)| (*u, *e))
            .collect();
        let new_total = extra_total - nested.iter().map(|n| n.1).sum::<usize>() + extra;
        if new_total > max_extra {
            continue;
        }
        extra_total = new_total;
        for n in covered {
            cur.remove(&n);
        }
        cur.insert(c.clone());
        chars = chars - saved + c.len() + 1;
        for (u, _) in nested {
            used.remove(u);
        }
        used.insert(c, *extra);
    }
    (chars <= max).then_some((cur, used.len(), extra_total))
}

/// Fold a list that is too long for one run so that it splits into at most `MAX_FILTER_RUNS`
/// runs: first with exact prefixes only, then letting prefixes add unpicked tests (at most
/// `spare`, what running the binary whole would add). The budget is shrunk a little at a time
/// because the split packs runs unevenly.
fn fold_to_runs(
    names: &BTreeSet<String>,
    picked: &BTreeSet<String>,
    all: &BTreeSet<&str>,
    spare: usize,
) -> Option<(BTreeSet<String>, usize, usize)> {
    let ranked = fold_candidates(picked, all);
    for max_extra in [0, spare] {
        let mut budget = MAX_FILTER_CHARS * MAX_FILTER_RUNS;
        for _ in 0..8 {
            if let Some(r) = fold_with(names, &ranked, budget, max_extra) {
                if split_filters(&r.0).len() <= MAX_FILTER_RUNS {
                    return Some(r);
                }
            }
            budget = budget * 9 / 10;
        }
        if spare == 0 {
            break;
        }
    }
    None
}

/// The most characters of test filters one command carries; a longer list is split into several
/// commands (decision 1656: the command also travels in a run's description, which has a size
/// limit).
pub const MAX_FILTER_CHARS: usize = 12_000;

/// The most commands one binary's filters are split into; a longer list runs the binary whole.
pub const MAX_FILTER_RUNS: usize = 8;

/// The filters in sorted order, cut into runs of at most `MAX_FILTER_CHARS` characters (a name
/// longer than that gets a run of its own); each name is in exactly one run.
fn split_filters(names: &BTreeSet<String>) -> Vec<Vec<&str>> {
    let mut runs: Vec<Vec<&str>> = vec![];
    let mut used = 0usize;
    for n in names {
        let w = n.len() + 1;
        match runs.last_mut() {
            Some(r) if used + w <= MAX_FILTER_CHARS => {
                r.push(n);
                used += w;
            }
            _ => {
                runs.push(vec![n]);
                used = w;
            }
        }
    }
    runs
}

/// Does libtest's filter `f` pick test `t`? A filter is a substring of the full name.
fn picks(f: &str, t: &str) -> bool {
    t.contains(f)
}

/// Does any of `filters` pick test `t`? Most filters are whole test names, so `t` is looked up
/// before the list is walked: thousands of tests against thousands of filters are asked.
fn picked_by(filters: &BTreeSet<String>, t: &str) -> bool {
    filters.contains(t) || filters.iter().any(|f| picks(f, t))
}

/// The affected test targets for `changed` paths, by the coverage map `cov` where it knows and
/// by the plain facts of the diff otherwise (decision 1656):
///
/// 1. A new test, or a test whose own text changed, runs.
/// 2. A changed function selects the tests the map says ran it; a change outside any function
///    (a struct, a const), the tests that ran any function of the file; a path a test opened
///    (the map records the tracked files each test opens), the tests that opened it.
/// 3. A comment or a blank selects nothing by itself. A plain private `use` line (no `pub`, no
///    attribute, no glob, not `as _`) picks the tests that ran any function of its file
///    (decision 2636). A `mod`/`pub use`/`extern crate` line, a
///    `macro_rules!` or a new source file under `src/` runs its package whole with its
///    dependents' test targets (a test target's own file: that target whole), for the map cannot
///    follow imports or expansions (decision 2335, superseding 1656 rule 3, and 2636 for plain `use`).
/// 4. A new file in a test target runs as its module (or its own tests) and the tests that
///    listed its directory.
/// 5. A package's `Cargo.toml` or `build.rs` runs that package whole with its dependents'
///    integration targets; the root `Cargo.toml` and `Cargo.lock`, the toolchain file, `.cargo/`
///    and any path the suite's own command names select everything (`named` is the text of the
///    suite's commands).
/// 6. A binary the map does not cover, no map, or a change the map cannot place (an existing file
///    it has no record of, a base text that could not be read) runs whole.
///
/// `files` is every tracked path, `read` gives a file's text by its workspace-relative path and
/// `old` the text it had at the diff base. Nothing here looks at names or words in any source:
/// the landing batch keeps this selection past a red (`narrow_past_red`), so what it leaves
/// out is run by the nightly full test, the backstop.
pub fn select(
    pkgs: &[Pkg],
    changed: &[String],
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    old: &dyn Fn(&str) -> Old,
    named: &str,
    cov: Option<&CoverageMap>,
) -> Pick {
    select_budgeted(pkgs, changed, files, read, old, named, cov, None)
}

/// [`select`] with a time budget on the map's impact picks (decision 1667). With a budget a
/// target is never run whole just because most of its tests were picked.
#[allow(clippy::too_many_arguments)]
pub fn select_budgeted(
    pkgs: &[Pkg],
    changed: &[String],
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    old: &dyn Fn(&str) -> Old,
    named: &str,
    cov: Option<&CoverageMap>,
    budget: Option<&Budget>,
) -> Pick {
    select_with(pkgs, changed, files, read, old, named, cov, budget, false)
}

/// [`select_budgeted`] for a task's checks and test step (`fine`): a change outside the functions
/// of a file that only adds whole new plain items (a struct, a const, an inherent `impl`, see
/// [`crate::covtext::residue_only_new_items`]) selects no test by itself, where otherwise it
/// selects every test that ran any function of the file. And a directory target reached only by
/// edits of its own existing modules runs those modules and the ones that use them, without its
/// pending, stale and never-measured tests (decision 3675). Elsewhere a stale test, one that ran
/// code changed since the map was made, is judged by the coverage last measured for it: it runs
/// only when the change reaches that (decision 3675, amended). The landing batch asks without it.
#[allow(clippy::too_many_arguments)]
pub fn select_with(
    pkgs: &[Pkg],
    changed: &[String],
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    old: &dyn Fn(&str) -> Old,
    named: &str,
    cov: Option<&CoverageMap>,
    budget: Option<&Budget>,
    fine: bool,
) -> Pick {
    select_inner(
        pkgs,
        changed,
        files,
        read,
        old,
        named,
        cov,
        budget,
        fine,
        fine && by_item_enabled(),
    )
}

/// Does selection judge a change outside the functions item by item (decision 2292)? Off unless
/// `MASON_NARROW_BY_ITEM=1`: it goes on once `mason narrowing replay` over a week of landed
/// tasks shows no test missed that the file-wide pick caught. Only task checks (`fine`) use it.
pub fn by_item_enabled() -> bool {
    std::env::var("MASON_NARROW_BY_ITEM").is_ok_and(|v| v == "1")
}

/// The keys of the functions of the map whose text (or enclosing block headers) names any of
/// `words`. A function whose file cannot be read, or that the file no longer has, counts.
fn mentioning_keys(
    c: &CoverageMap,
    read: &dyn Fn(&str) -> Option<String>,
    cache: &mut BTreeMap<String, Option<BTreeMap<String, BTreeSet<String>>>>,
    words: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for k in c.fn_keys() {
        let (file, name) = (crate::covmap::key_file(k), crate::covmap::key_name(k));
        let m = cache
            .entry(file.to_string())
            .or_insert_with(|| read(file).map(|t| crate::covtext::fn_mentions(&t)));
        let hit = match m.as_ref().and_then(|m| m.get(name)) {
            Some(set) => words.iter().any(|w| set.contains(w)),
            None => true,
        };
        if hit {
            out.insert(k.to_string());
        }
    }
    out
}

/// [`select_with`], with the by-item switch given.
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_inner(
    pkgs: &[Pkg],
    changed: &[String],
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    old: &dyn Fn(&str) -> Old,
    named: &str,
    cov: Option<&CoverageMap>,
    budget: Option<&Budget>,
    fine: bool,
    by_item: bool,
) -> Pick {
    select_since(
        pkgs, changed, files, read, old, named, cov, budget, fine, by_item, None,
    )
}

/// [`select_inner`], passing over the part of the difference that `inert` names: only the pick of
/// what differs from a batch member's tested tree gives one ([`crate::suites::picked_since`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_since(
    pkgs: &[Pkg],
    changed: &[String],
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    old: &dyn Fn(&str) -> Old,
    named: &str,
    cov: Option<&CoverageMap>,
    budget: Option<&Budget>,
    fine: bool,
    by_item: bool,
    inert: Option<&crate::suites::since::Inert>,
) -> Pick {
    let mut mention_cache = BTreeMap::new();
    let all_bins: Vec<(&Pkg, String, String)> = pkgs
        .iter()
        .flat_map(|p| binaries(p).into_iter().map(move |(id, sel)| (p, id, sel)))
        .collect();
    let mut acc: BTreeMap<String, Acc> = BTreeMap::new();
    // Packages run whole, with the integration targets of their dependents (rule 5).
    let mut whole_pkgs: BTreeSet<&str> = BTreeSet::new();
    let mut whole_why: BTreeMap<&str, String> = BTreeMap::new();
    let mut doc_pkgs: BTreeSet<&str> = BTreeSet::new();
    let dirs: BTreeMap<String, DirTarget> = pkgs
        .iter()
        .flat_map(|p| &p.tests)
        .filter_map(|t| Some((t.src.clone(), dir_target(t, files, read)?)))
        .collect();
    // Per binary, the edited modules of its directory target, and the binaries something else
    // reaches too (decision 3675).
    let mut edited: BTreeMap<String, (&DirTarget, BTreeSet<String>)> = BTreeMap::new();
    let mut reached: BTreeSet<String> = BTreeSet::new();
    // Per binary, the bare names of the tests those edits added or changed: as substring
    // filters they would match other modules' tests too, and the module filter holds them.
    let mut own_tests: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    // Binaries that a changed function without any recorded coverage can reach: which tests run
    // it is not known, so their stale tests run (see the stale rule below).
    let mut unrecorded: BTreeSet<String> = BTreeSet::new();
    for path in changed {
        if ignorable(path) && !map_knows(cov, path) {
            continue;
        }
        if reaches_all(path, named) {
            return Pick::All {
                because: format!("`{path}` changed"),
            };
        }
        let owner_pkg = owner(pkgs, path);
        let rel = owner_pkg.map(|p| path[p.dir.len() + 1..].to_string());
        if let (Some(p), Some(r)) = (owner_pkg, &rel) {
            if r == "Cargo.toml" || r == "build.rs" {
                whole_pkgs.insert(p.name.as_str());
                whole_why
                    .entry(p.name.as_str())
                    .or_insert_with(|| format!("`{path}` changed"));
                continue;
            }
        }
        let is_rs = path.ends_with(".rs");
        let before = old(path);
        let after = read(path);
        // Without the lines that only declare a new module nothing can reach into.
        let stripped = inert.and_then(|i| i.stripped.get(path.as_str()));
        let after = stripped.cloned().or(after);
        let new_inert = inert.is_some_and(|i| i.new_files.contains(path.as_str()));
        let change = match (&before, is_rs) {
            (_, false) | (Old::Unknown, _) => None,
            (Old::Absent, true) => Some(crate::covtext::compare(None, after.as_deref())),
            (Old::Text(t), true) => Some(crate::covtext::compare(Some(t), after.as_deref())),
        };
        // What a binary's compilation read (`include_str!`) reaches all of it, whichever crate
        // it is in.
        for (p, id, _) in cov.iter().flat_map(|_| &all_bins) {
            if cov
                .and_then(|c| c.inputs.get(id.as_str()))
                .is_some_and(|i| i.contains(path))
            {
                acc.entry(id.clone())
                    .or_default()
                    .run_whole(format!("`{path}` is read when it is built"));
                whole_pkgs.insert(p.name.as_str());
            }
        }
        if change.as_ref().is_some_and(|c| c.is_nothing()) {
            continue;
        }
        let is_new = before == Old::Absent;
        let gone = after.is_none();
        let parent = path
            .rsplit_once('/')
            .map_or(String::new(), |(d, _)| format!("{d}/"));
        // The binaries this file can reach: a test target's own file, only that target; any
        // other file of a package, the package's binaries and its dependents'.
        let owning = owner_pkg.and_then(|p| {
            p.tests
                .iter()
                .find(|t| target_owns(t, path))
                .map(|t| (p, t))
        });
        // An edit of an existing module of a directory target reaches that target alone.
        let own_module = owning
            .filter(|_| change.is_some() && !is_new && !gone)
            .and_then(|(p, t)| {
                let d = dirs.get(&t.src)?;
                let m = d.module_of(path)?;
                Some((crate::covmap::bin_id(&p.name, "test", &t.name), d, m))
            });
        // What the coverage map cannot follow runs whole (decision 2335): an import or a `mod`
        // line, a `macro_rules!`, a new source file. A test target's own file runs that target
        // whole; any other source file of a package runs the package whole with its dependents'
        // test targets. A new module line in a directory target's `main.rs` is left to the new
        // module's own pick.
        if let (Some(ch), true) = (&change, is_rs) {
            let in_src = rel.as_deref().is_some_and(|r| r.starts_with("src/"));
            let decl = ch.decls && !ch.uses_only && !(owning.is_some() && ch.mods_added_only);
            let new_src = ch.is_new && owning.is_none() && in_src && !new_inert;
            let why = if decl {
                Some(format!(
                    "`{path}`: a `mod`, `use` or `extern crate` line changed; the coverage map cannot follow imports"
                ))
            } else if let Some(m) = ch.unmodelled.first() {
                Some(format!(
                    "`{path}`: `{m}` changed; the coverage map cannot follow macro expansions"
                ))
            } else if new_src {
                Some(format!("`{path}` is a new source file"))
            } else {
                None
            };
            if let (Some(why), false) = (why, ch.gone) {
                match (&owning, owner_pkg) {
                    (Some((p, t)), _) => {
                        let id = crate::covmap::bin_id(&p.name, "test", &t.name);
                        acc.entry(id).or_default().run_whole(why);
                        continue;
                    }
                    (None, Some(p)) if in_src => {
                        whole_pkgs.insert(p.name.as_str());
                        whole_why.entry(p.name.as_str()).or_insert(why);
                        continue;
                    }
                    _ => {}
                }
            }
        }
        let candidates: Vec<&(&Pkg, String, String)> = match (&owning, owner_pkg) {
            (Some((p, t)), _) => {
                let id = crate::covmap::bin_id(&p.name, "test", &t.name);
                all_bins.iter().filter(|b| b.1 == id).collect()
            }
            (None, Some(p)) => {
                let fam = family(pkgs, &p.name);
                all_bins
                    .iter()
                    .filter(|b| fam.contains(b.0.name.as_str()))
                    .collect()
            }
            (None, None) => all_bins.iter().collect(),
        };
        match &own_module {
            Some((id, d, m)) => {
                edited
                    .entry(id.clone())
                    .or_insert_with(|| (d, BTreeSet::new()))
                    .1
                    .insert(m.to_string());
                own_tests
                    .entry(id.clone())
                    .or_default()
                    .extend(change.iter().flat_map(|c| c.tests.iter().cloned()));
            }
            // A file no cargo test reads by its kind (docs) reaches only the binaries whose
            // tests opened it.
            None => reached.extend(
                candidates
                    .iter()
                    .filter(|b| {
                        !ignorable(path)
                            || cov.is_some_and(|c| {
                                c.reads_measured && !c.tests_reading(&b.1, path).is_empty()
                            })
                    })
                    .map(|b| b.1.clone()),
            ),
        }
        if let (Some(p), Some(r)) = (owner_pkg, &rel) {
            if p.lib.is_some()
                && r.starts_with("src/")
                && after.as_deref().is_some_and(|t| t.contains("```"))
            {
                doc_pkgs.insert(p.name.as_str());
            }
        }
        // Without a map every binary this can reach runs whole (rule 6).
        let Some(c) = cov else {
            for b in candidates {
                acc.entry(b.1.clone())
                    .or_default()
                    .run_whole("there is no coverage map");
            }
            continue;
        };
        // A Rust file whose base text could not be read, or an existing one the map has no
        // record of, cannot be placed: its target (or its package) runs whole.
        let unplaced = is_rs && (change.is_none() || (!is_new && !c.knows(path)));
        if unplaced {
            let why = if change.is_none() {
                format!("`{path}`: its text at the diff base could not be read")
            } else {
                format!("`{path}` is not in the coverage map")
            };
            // An existing module of a directory target (`tests/it/x.rs`) the map has not
            // measured yet runs as its module; `main.rs` and the module list run whole.
            let module = if change.is_some() && !is_new {
                owning
                    .and_then(|(_, t)| dirs.get(&t.src))
                    .and_then(|d| d.module_of(path))
            } else {
                None
            };
            match (&owning, owner_pkg) {
                (Some((p, t)), _) => {
                    let id = crate::covmap::bin_id(&p.name, "test", &t.name);
                    let a = acc.entry(id).or_default();
                    match module {
                        Some(m) => {
                            let f = format!("{m}::");
                            a.names.insert(f.clone());
                            a.because("module not in the coverage map yet", [f]);
                        }
                        None => a.run_whole(why),
                    }
                }
                (None, Some(p)) => {
                    whole_pkgs.insert(p.name.as_str());
                    whole_why.entry(p.name.as_str()).or_insert(why);
                }
                (None, None) => {
                    for b in &all_bins {
                        acc.entry(b.1.clone()).or_default().run_whole(why.clone());
                    }
                }
            }
            continue;
        }
        let keys: BTreeSet<String> = change
            .as_ref()
            .map(|ch| {
                ch.fns
                    .iter()
                    .map(|n| crate::covmap::fn_key(path, n))
                    .collect()
            })
            .unwrap_or_default();
        // A function the base already had and the map does not know was added since the map, or
        // no test ran it then. (A test function runs by its own name.)
        if let (Some(ch), Old::Text(t)) = (&change, &before) {
            let had = crate::covtext::fn_hashes(t);
            if ch.fns.iter().any(|n| {
                had.contains_key(n)
                    && !ch.tests.contains(n)
                    && !c.fn_hashes.contains_key(&crate::covmap::fn_key(path, n))
            }) {
                unrecorded.extend(candidates.iter().map(|b| b.1.clone()));
            }
        }
        // A change outside the functions that comes to named items picks the tests that ran code
        // naming them, where it would pick every test that ran any function of the file.
        let mut item_keys: Option<(BTreeSet<String>, String)> = None;
        let mut file_wide_why = String::new();
        if let Some(ch) = change.as_ref().filter(|ch| ch.residue && !ch.gone) {
            match &ch.residue_items {
                Some(crate::covtext::ResidueChange::Items(ic)) if by_item => {
                    let keys = mentioning_keys(c, read, &mut mention_cache, &ic.words);
                    item_keys = Some((keys, ic.items.join(", ")));
                }
                Some(crate::covtext::ResidueChange::WholeFile(why)) if by_item => {
                    file_wide_why = why.clone();
                }
                _ => {}
            }
        }
        for (p, id, _) in candidates {
            if !c.covers(id) {
                acc.entry(id.clone())
                    .or_default()
                    .run_whole("the coverage map does not cover it");
                continue;
            }
            let a = acc.entry(id.clone()).or_default();
            let mut picked: BTreeSet<&str> = BTreeSet::new();
            let mut near: BTreeSet<&str> = BTreeSet::new();
            if !keys.is_empty() {
                near.extend(c.tests_running(id, &keys));
            }
            // The unit tests of a source file live in its package's own library and binaries.
            let hosts = owning.is_some()
                || owner_pkg.is_some_and(|p| {
                    binaries(p)
                        .iter()
                        .any(|(i, sel)| i == id && !sel.starts_with("--test "))
                });
            if let (Some(ch), true) = (&change, hosts) {
                // Rule 1: tests the diff adds or changes run by their own name; a new module
                // file of a directory target runs as a module.
                if is_new {
                    let module = owning
                        .and_then(|(_, t)| dirs.get(&t.src))
                        .and_then(|d| d.module_of(path));
                    match module {
                        Some(m) => {
                            a.names.insert(format!("{m}::"));
                            a.because("new or edited tests", [format!("{m}::")]);
                        }
                        None => {
                            a.names.extend(ch.tests.iter().cloned());
                            a.because("new or edited tests", ch.tests.iter().cloned());
                        }
                    }
                } else {
                    a.names.extend(ch.tests.iter().cloned());
                    a.because("new or edited tests", ch.tests.iter().cloned());
                }
            }
            // A file that only gained whole new plain items has nothing old that reaches them
            // (`fine` only: the landing batch keeps the file-level pick).
            let new_items_only = fine
                && change
                    .as_ref()
                    .is_some_and(|ch| ch.residue_new_items && !ch.gone);
            // A plain private `use` line picks the tests that ran any function of its file
            // (decision 2636).
            let use_line = change
                .as_ref()
                .is_some_and(|ch| ch.decls && ch.uses_only && !ch.gone && !ch.is_new);
            let outside = use_line
                || change
                    .as_ref()
                    .is_some_and(|ch| (ch.residue && !new_items_only) || ch.gone);
            let mut in_file: BTreeSet<&str> = BTreeSet::new();
            let mut why_file = String::new();
            if outside {
                match item_keys.as_ref() {
                    Some((keys, _)) => in_file = c.tests_running(id, keys),
                    None => {
                        in_file = c.tests_in_files(id, &BTreeSet::from([path.clone()]));
                        why_file = if use_line && file_wide_why.is_empty() {
                            "a `use` line changed".to_string()
                        } else {
                            file_wide_why.clone()
                        };
                    }
                }
                picked.extend(in_file.iter().copied());
            }
            let mut opened: BTreeSet<&str> = BTreeSet::new();
            // Tests that opened the path; for a file that came or went, tests that listed its
            // directory. Without read data of the map's commit, an existing file that is not Rust
            // has no answer for the landing batch; a task's checks (`fine`) go by the last known
            // reads and add every test that has no read record (#4259).
            let answerless = !is_rs && !is_new && !ignorable(path);
            let last_known = !c.reads_measured && fine && answerless && c.reads_base().is_some();
            if last_known {
                let unread = unread_tests(c, id, p, files, read, &dirs);
                let fresh: Vec<String> = unread
                    .into_iter()
                    .filter(|t| !picked_by(&a.names, t))
                    .collect();
                a.names.extend(fresh.iter().cloned());
                a.because("tests with no read record", fresh);
            }
            if c.reads_measured || last_known {
                // A source file that shared setup opens for most tests is ambient: its reads
                // pick nothing; its changed functions and residue pick as for any source file.
                let ambient =
                    is_rs && !is_new && !gone && c.ambient_reads(id).contains(path.as_str());
                if ambient {
                    a.ambient.insert(path.clone());
                } else if !is_new {
                    opened.extend(c.tests_reading(id, path));
                }
                if is_new || gone {
                    opened.extend(c.tests_reading(id, &parent));
                }
                picked.extend(opened.iter().copied());
            } else if answerless {
                a.run_whole(format!(
                    "`{path}` is not Rust and the map has no record of which files tests open"
                ));
            }
            if !near.is_empty() {
                a.because("changed functions", near.iter().map(|t| t.to_string()));
            }
            if !in_file.is_empty() {
                let cause = if gone && change.as_ref().is_some_and(|ch| !ch.residue) {
                    format!("`{path}` gone")
                } else if let Some((_, label)) = &item_keys {
                    format!(
                        "`{label}` changed in `{path}` ({} tests reach code naming it)",
                        in_file.len()
                    )
                } else if use_line && !change.as_ref().is_some_and(|ch| ch.residue) {
                    format!(
                        "`{path}`: a `use` line changed ({} tests reach the file)",
                        in_file.len()
                    )
                } else if !why_file.is_empty() {
                    format!("`{path}` changed outside its functions ({why_file})")
                } else {
                    format!("`{path}` changed outside its functions")
                };
                a.because(&cause, in_file.iter().map(|t| t.to_string()));
            }
            if !opened.is_empty() {
                a.because(
                    &format!("files they open (`{path}`)"),
                    opened.iter().map(|t| t.to_string()),
                );
            }
            if budget.is_some() {
                for t in near {
                    a.extras.insert(t.to_string(), 0);
                }
                for t in picked {
                    a.extras.entry(t.to_string()).or_insert(1);
                }
            } else {
                a.names.extend(near.into_iter().map(String::from));
                a.names.extend(picked.into_iter().map(String::from));
            }
        }
        // A changed source file of package P picks the tests that started a binary of P or of
        // a package that depends on P (`exec:Q/bin` reads), in any binary of the workspace.
        if let (true, Some(p), Some(r)) = (c.reads_measured, owner_pkg, &rel) {
            if r.starts_with("src/") || r == "build.rs" {
                let fam = family(pkgs, &p.name);
                for (_, id, _) in &all_bins {
                    if !c.covers(id) {
                        continue;
                    }
                    let execd = c.tests_executing(id, &fam);
                    if execd.is_empty() {
                        continue;
                    }
                    reached.insert(id.clone());
                    let a = acc.entry(id.clone()).or_default();
                    a.because(
                        &format!("changed binary of `{}` (`{path}`)", p.name),
                        execd.iter().map(|t| t.to_string()),
                    );
                    if budget.is_some() {
                        for t in execd {
                            a.extras.entry(t.to_string()).or_insert(1);
                        }
                    } else {
                        a.names.extend(execd.into_iter().map(String::from));
                    }
                }
            }
        }
    }
    // A binary only its own modules' edits reach runs those modules and their users, and none
    // of what the map cannot vouch for: no other module's test changed (decision 3675). The
    // landing batch (not `fine`) keeps the rule below.
    edited.retain(|id, _| fine && !reached.contains(id));
    for (id, (d, mods)) in &edited {
        let a = acc.entry(id.clone()).or_default();
        let users = d.users_of(mods);
        // What a module filter below already runs is not listed again.
        let prefixes: Vec<String> = mods
            .iter()
            .chain(&users)
            .map(|m| format!("{m}::"))
            .collect();
        let held = |n: &String| {
            own_tests.get(id).is_some_and(|t| t.contains(n))
                || prefixes.iter().any(|p| n.starts_with(p))
        };
        a.names.retain(|n| !held(n));
        for filters in a.why.values_mut() {
            filters.retain(|n| !held(n));
        }
        for (cause, mods) in [
            ("edited test modules", mods),
            ("modules that use an edited one", &users),
        ] {
            let filters: Vec<String> = mods.iter().map(|m| format!("{m}::")).collect();
            a.names.extend(filters.iter().cloned());
            a.because(cause, filters);
        }
    }
    // What the map cannot vouch for runs along with whatever it picks in a binary: tests it
    // listed but did not finish measuring, and tests that ran code changed since. A task's own
    // checks (`fine`) judge the latter by their last known coverage, which the picks above used:
    // on a busy base nearly every test is stale within one landing. The landing batch runs them.
    if let Some(c) = cov {
        let cur = crate::covmap::Current::new(read);
        for (_, id, _) in &all_bins {
            let Some(a) = acc.get_mut(id) else { continue };
            if a.whole || (a.names.is_empty() && a.extras.is_empty()) || !c.covers(id) {
                continue;
            }
            if edited.contains_key(id) {
                continue;
            }
            let prefix = format!("{id}/");
            let pending: Vec<String> = c
                .pending
                .iter()
                .filter_map(|k| k.strip_prefix(&prefix))
                .map(String::from)
                .collect();
            // A test counts for the first cause that picked it: these two only for what the
            // diff's own picks did not already name.
            let named_already = |a: &Acc, t: &str| picked_by(&a.names, t);
            let fresh: Vec<String> = pending
                .iter()
                .filter(|t| !named_already(a, t))
                .cloned()
                .collect();
            a.names.extend(pending);
            a.because("tests the map did not finish measuring", fresh);
            let mut stale: Vec<String> = vec![];
            if fine && !c.legacy() && !unrecorded.contains(id) {
                // Last known coverage stands.
            } else if c.legacy() {
                stale.extend(legacy_stale(c, id, pkgs, &dirs));
            } else {
                for name in c.tests_of_bin(id) {
                    let key = crate::covmap::test_key(id, name);
                    if !crate::covmap::entry_holds(c, &key, &cur) {
                        stale.push(name.to_string());
                    }
                }
            }
            let fresh: Vec<String> = stale
                .iter()
                .filter(|t| !named_already(a, t))
                .cloned()
                .collect();
            a.names.extend(stale);
            a.because("code changed since the map was made", fresh);
        }
    }
    // Tests the checkout holds that the map has never measured run along with the pick of their
    // binary (decision 2627). They go in the filter itself, so a budget never drops them.
    if let Some(c) = cov {
        for (p, id, _) in &all_bins {
            let Some(a) = acc.get_mut(id) else { continue };
            if a.whole || (a.names.is_empty() && a.extras.is_empty()) || !c.covers(id) {
                continue;
            }
            if edited.contains_key(id) {
                continue;
            }
            let unmeasured = unmeasured_tests(c, id, p, files, read, &dirs);
            let fresh: Vec<String> = unmeasured
                .into_iter()
                .filter(|t| !picked_by(&a.names, t))
                .collect();
            a.names.extend(fresh.iter().cloned());
            a.because(NEVER_MEASURED, fresh);
        }
    }
    // The budget: rank the map's impact picks and keep what fits.
    let mut deferred: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(b) = budget {
        let mut all: Vec<(String, String, u8)> = vec![];
        for (id, a) in &acc {
            if a.whole {
                continue;
            }
            for (t, r) in &a.extras {
                if !picked_by(&a.names, t) {
                    all.push((id.clone(), t.clone(), *r));
                }
            }
        }
        let (run, wait) = b.split(all);
        for (id, t) in run {
            if let Some(a) = acc.get_mut(&id) {
                a.names.insert(t);
            }
        }
        for (id, t) in wait {
            deferred.entry(id).or_default().push(t);
        }
    }
    // Into groups.
    let mut out: BTreeMap<String, Group> = BTreeMap::new();
    for (p, id, _) in &all_bins {
        if let Some(d) = deferred.get(id) {
            out.entry(p.name.clone())
                .or_default()
                .deferred
                .extend(d.iter().map(|t| format!("{id}/{t}")));
        }
    }
    for name in &whole_pkgs {
        let g = out.entry(name.to_string()).or_default();
        g.whole = true;
        g.whole_why = whole_why.get(name).cloned();
        if let Some(w) = &g.whole_why {
            g.notes.push(format!("{name}: run whole, {w}"));
        }
        for q in pkgs
            .iter()
            .filter(|q| family(pkgs, name).contains(q.name.as_str()))
        {
            if q.name != *name {
                let g = out.entry(q.name.clone()).or_default();
                g.tests.extend(q.tests.iter().map(|t| t.name.clone()));
            }
        }
    }
    for p in pkgs.iter().filter(|p| doc_pkgs.contains(p.name.as_str())) {
        out.entry(p.name.clone()).or_default().doc = true;
    }
    let commit: String = cov.map_or(String::new(), |c| c.commit.chars().take(7).collect());
    for (p, id, sel) in &all_bins {
        let Some(a) = acc.get(id) else { continue };
        if !a.whole && a.names.is_empty() {
            continue;
        }
        let g = out.entry(p.name.clone()).or_default();
        let all_tests: BTreeSet<&str> =
            cov.map_or_else(BTreeSet::new, |c| c.tests_of_bin(id).collect());
        let n_picked = all_tests.iter().filter(|t| picked_by(&a.names, t)).count();
        let mut causes: Vec<(String, usize)> = a
            .why
            .iter()
            .map(|(cause, filters)| {
                // Tests the map has never measured are not among its tests: count the filters.
                let n = if cause == NEVER_MEASURED {
                    filters.len()
                } else {
                    all_tests.iter().filter(|t| picked_by(filters, t)).count()
                };
                (cause.clone(), n)
            })
            .filter(|(_, n)| *n > 0)
            .collect();
        causes.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
        let mut pick = BinPick {
            id: id.clone(),
            total: all_tests.len(),
            picked: n_picked,
            whole: None,
            causes,
            tests: all_tests
                .iter()
                .filter(|t| picked_by(&a.names, t))
                .map(|t| {
                    let mut why: Vec<String> = a
                        .why
                        .iter()
                        .filter(|(_, fs)| picked_by(fs, t))
                        .map(|(c, _)| c.clone())
                        .collect();
                    if why.is_empty() {
                        why.push("the map's impact picks".to_string());
                    }
                    (t.to_string(), why)
                })
                .collect(),
            split: None,
            folded: None,
            ambient: a.ambient.iter().cloned().collect(),
        };
        let mut names = if filter_chars(&a.names) > MAX_FILTER_CHARS {
            compress(&a.names, &all_tests)
        } else {
            a.names.clone()
        };
        if filter_chars(&names) > MAX_FILTER_CHARS && !a.whole {
            let spare = all_tests.len().saturating_sub(n_picked);
            if let Some((f, prefixes, extra)) = fold_to_runs(&names, &a.names, &all_tests, spare) {
                names = f;
                if extra > 0 {
                    pick.folded = Some((prefixes, extra));
                }
            }
        }
        let runs = split_filters(&names).len();
        let too_long = runs > MAX_FILTER_RUNS;
        if runs > 1 && !too_long {
            pick.split = Some(runs);
        }
        let every_one = budget.is_none() && !all_tests.is_empty() && n_picked == all_tests.len();
        if a.whole || too_long || every_one {
            match sel.strip_prefix("--bin ") {
                Some(b) => {
                    g.bin_names.insert(b.to_string());
                }
                None if sel == "--lib" => g.lib = true,
                None => {
                    if let Some(t) = sel.strip_prefix("--test ") {
                        g.tests.insert(t.to_string());
                    }
                }
            }
            pick.tests.clear();
            pick.whole = Some(match (&a.whole_why, a.whole) {
                (Some(w), true) => w.clone(),
                _ if too_long => "too many of its tests are picked to list".to_string(),
                _ => "all of its tests are picked".to_string(),
            });
        } else {
            g.filters.entry(sel.clone()).or_default().extend(names);
        }
        g.notes.push(pick.line(&commit));
        g.picks.push(pick);
    }
    for p in pkgs {
        if let Some(g) = out.get_mut(&p.name) {
            if !p.bins.is_empty() && p.bins.iter().all(|b| g.bin_names.contains(b)) {
                g.bins = true;
                g.bin_names.clear();
            }
        }
    }
    Pick::Some(out)
}

/// What `run_check unit` runs for a change: the library unit tests of the `lib_pkgs` (the changed
/// crates and their dependents, named by the caller), and the integration-test targets the change
/// itself edits. A file under a directory target (`tests/it/foo.rs`) runs that target's module
/// (`-- foo::`), not the whole binary, so the daemon's `it` binary runs only for a change under
/// `crates/daemon/tests/it/`, and then only the edited modules. An edit to such a target's own
/// `main.rs` (the `mod` list) selects nothing by itself, so adding a module does not run the
/// binary whole; the `tests` check and the test step do. Nothing here runs a target the
/// change did not edit: the dependents' integration tests belong to the `tests` check.
pub fn own_unit_groups(pkgs: &[Pkg], lib_pkgs: &[String], paths: &[String]) -> Vec<String> {
    let mut libs: BTreeSet<&str> = lib_pkgs
        .iter()
        .filter(|n| pkgs.iter().any(|p| &p.name == *n && p.lib.is_some()))
        .map(String::as_str)
        .collect();
    // Packages with no library target but a binary run their unit tests as `--bins`.
    let bins: BTreeSet<&str> = lib_pkgs
        .iter()
        .filter(|n| {
            pkgs.iter()
                .any(|p| &p.name == *n && p.lib.is_none() && !p.bins.is_empty())
        })
        .map(String::as_str)
        .collect();
    let mut whole: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut modules: BTreeMap<(&str, &str), BTreeSet<String>> = BTreeMap::new();
    for path in paths {
        let Some(p) = owner(pkgs, path) else { continue };
        let Some(t) = p.tests.iter().find(|t| target_owns(t, path)) else {
            continue;
        };
        match t.src.strip_suffix("/main.rs") {
            // The file that only lists a directory target's modules (`tests/it/main.rs`): a task
            // that adds a module edits it too, and the module's own file names what to run.
            Some(dir) if t.src == *path && dir.ends_with(&format!("/{}", t.name)) => {}
            Some(dir) if t.src != *path => {
                let rel = path
                    .strip_prefix(dir)
                    .unwrap_or_default()
                    .trim_start_matches('/');
                let module = modules_of(rel);
                match module {
                    Some(m) => {
                        modules
                            .entry((p.name.as_str(), t.name.as_str()))
                            .or_default()
                            .insert(m);
                    }
                    None => {
                        whole.entry(p.name.as_str()).or_default().insert(&t.name);
                    }
                }
            }
            _ => {
                whole.entry(p.name.as_str()).or_default().insert(&t.name);
            }
        }
    }
    let mut out = vec![];
    for name in pkgs.iter().map(|p| p.name.as_str()) {
        let mut s = format!("-p {name}");
        let mut any = false;
        if libs.remove(name) {
            s.push_str(" --lib");
            any = true;
        }
        if bins.contains(name) {
            s.push_str(" --bins");
            any = true;
        }
        if let Some(ts) = whole.get(name) {
            for t in ts {
                s.push_str(&format!(" --test {t}"));
            }
            any = true;
        }
        if any {
            out.push(s);
        }
    }
    for ((name, target), mods) in &modules {
        if whole.get(name).is_some_and(|w| w.contains(target)) {
            continue;
        }
        let f: Vec<&str> = mods.iter().map(String::as_str).collect();
        out.push(format!("-p {name} --test {target} -- {}", f.join(" ")));
    }
    out
}

/// The libtest filter of a file in a directory target (`foo.rs` is `foo::`, `a/mod.rs` and
/// `a/b.rs` are `a::` and `a::b::`); `None` for `main.rs` and `support`-style shared files.
fn modules_of(rel: &str) -> Option<String> {
    let stem = rel.strip_suffix(".rs")?;
    let stem = stem.strip_suffix("/mod").unwrap_or(stem);
    if stem == "main" || stem.is_empty() {
        return None;
    }
    Some(format!("{}::", stem.replace('/', "::")))
}

/// Modules of a version 1 map's `it` target whose text is not what the map hashed, or that it
/// does not list: a `module::` filter for each (rule 1: a new or changed module runs).
fn legacy_stale(
    c: &CoverageMap,
    id: &str,
    pkgs: &[Pkg],
    dirs: &BTreeMap<String, DirTarget>,
) -> Vec<String> {
    let Some(root) = c.bins.get(id) else {
        return vec![];
    };
    let Some(d) = pkgs
        .iter()
        .flat_map(|p| &p.tests)
        .find(|t| &t.src == root)
        .and_then(|t| dirs.get(&t.src))
    else {
        return vec![];
    };
    d.mods
        .iter()
        .filter(|(m, text)| c.mod_hashes.get(m) != Some(&hash_text(text)))
        .map(|(m, _)| format!("{m}::"))
        .collect()
}

const NEVER_MEASURED: &str = "tests the map has never measured";

/// The tests of binary `id` that have no read record: the ones the map lists or marks pending
/// without one, and the ones it has never measured.
fn unread_tests(
    c: &CoverageMap,
    id: &str,
    p: &Pkg,
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    dirs: &BTreeMap<String, DirTarget>,
) -> BTreeSet<String> {
    let prefix = format!("{id}/");
    let pending = c.pending.iter().filter_map(|k| k.strip_prefix(&prefix));
    c.tests_of_bin(id)
        .chain(pending)
        .filter(|n| !c.has_reads(&crate::covmap::test_key(id, n)))
        .map(String::from)
        .chain(unmeasured_tests(c, id, p, files, read, dirs))
        .collect()
}

/// The tests a binary's sources hold that the map neither lists nor marks pending, as libtest
/// names (or `module::` for a module of a directory target the map has no test of). Only what
/// the light scanner names exactly: a library's `src/**/*.rs` and an integration target's files;
/// binaries, `#[cfg]`-gated modules and files with `macro_rules!` are left to the next map
/// refresh.
fn unmeasured_tests(
    c: &CoverageMap,
    id: &str,
    p: &Pkg,
    files: &[String],
    read: &dyn Fn(&str) -> Option<String>,
    dirs: &BTreeMap<String, DirTarget>,
) -> Vec<String> {
    // (file, module path of the file as a prefix with a trailing `::`, or empty)
    let mut sources: Vec<(String, String)> = vec![];
    let mut whole_modules: Vec<(String, String)> = vec![];
    if id == crate::covmap::bin_id(&p.name, "lib", "") {
        let src = format!("{}/src/", p.dir);
        for f in files {
            let Some(rel) = f.strip_prefix(&src).and_then(|r| r.strip_suffix(".rs")) else {
                continue;
            };
            if rel == "main" || rel.starts_with("bin/") {
                continue;
            }
            let rel = rel.strip_suffix("/mod").unwrap_or(rel);
            let m = if rel == "lib" {
                String::new()
            } else {
                format!("{}::", rel.replace('/', "::"))
            };
            sources.push((f.clone(), m));
        }
    } else if let Some(t) = p
        .tests
        .iter()
        .find(|t| crate::covmap::bin_id(&p.name, "test", &t.name) == id)
    {
        match dirs.get(&t.src) {
            Some(d) => {
                sources.push((t.src.clone(), String::new()));
                for f in files {
                    if f.ends_with(".rs") && d.module_of(f).is_some() {
                        let rel = f[d.dir.len() + 1..].trim_end_matches(".rs");
                        let rel = rel.strip_suffix("/mod").unwrap_or(rel);
                        sources.push((f.clone(), format!("{}::", rel.replace('/', "::"))));
                    }
                }
                // A module the map holds no test of runs as a module.
                for (m, _) in &d.mods {
                    let pre = format!("{m}::");
                    if !c.tests_of_bin(id).any(|n| n.starts_with(&pre)) {
                        whole_modules.push((m.clone(), pre));
                    }
                }
            }
            None => sources.push((t.src.clone(), String::new())),
        }
    } else {
        return vec![];
    }
    let first_seg = |prefix: &str| {
        prefix
            .split_inclusive("::")
            .next()
            .unwrap_or("")
            .to_string()
    };
    let empty: BTreeSet<&str> = whole_modules.iter().map(|(_, p)| p.as_str()).collect();
    let mut out: BTreeSet<String> = BTreeSet::new();
    for (f, prefix) in &sources {
        let module = first_seg(prefix);
        let Some(names) = read(f).and_then(|t| scannable_tests(&t)) else {
            continue;
        };
        if empty.contains(module.as_str()) {
            if !names.is_empty() {
                out.insert(module);
            }
            continue;
        }
        for n in names {
            let name = format!("{prefix}{n}");
            let key = crate::covmap::test_key(id, &name);
            if !c.has_test(&key) && !c.pending.contains(&key) {
                out.insert(name);
            }
        }
    }
    out.into_iter().collect()
}

/// The tests of one file by name inside the file (`tests::name` for a test in an inline
/// `mod tests`). `None` when the file cannot be scanned exactly: `macro_rules!`, or a `mod`
/// carrying a `#[cfg]` other than `cfg(test)`.
fn scannable_tests(text: &str) -> Option<Vec<String>> {
    if text.contains("macro_rules!") {
        return None;
    }
    let code = crate::covtext::code_lines(text);
    let unstr = |l: &str| -> String {
        let mut out = String::new();
        let mut in_s = false;
        let mut esc = false;
        for ch in l.chars() {
            if in_s {
                if esc {
                    esc = false;
                } else if ch == '\\' {
                    esc = true;
                } else if ch == '"' {
                    in_s = false;
                }
            } else if ch == '"' {
                in_s = true;
            } else {
                out.push(ch);
            }
        }
        out
    };
    // The inline modules around each line: (name, brace depth outside it).
    let mut stack: Vec<(String, i32)> = vec![];
    let mut depth = 0i32;
    let mut enclosing: Vec<String> = vec![];
    for (i, l) in code.iter().enumerate() {
        enclosing.push(stack.iter().map(|(n, _)| format!("{n}::")).collect());
        let t = l.trim();
        let decl = t
            .strip_prefix("pub(crate) ")
            .or_else(|| t.strip_prefix("pub "))
            .unwrap_or(t);
        if let Some(name) = decl
            .strip_prefix("mod ")
            .and_then(|r| r.strip_suffix('{'))
            .map(str::trim)
        {
            let mut k = i;
            while k > 0 && code[k - 1].trim().starts_with("#[") {
                let a = code[k - 1].trim();
                if a.starts_with("#[cfg(") && a != "#[cfg(test)]" {
                    return None;
                }
                k -= 1;
            }
            stack.push((name.to_string(), depth));
        }
        for ch in unstr(l).chars() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    while stack.last().is_some_and(|(_, d)| *d >= depth) {
                        stack.pop();
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = vec![];
    for (name, line, _) in fn_spans(text) {
        let line = line as usize;
        let mut k = line - 1;
        let mut is_test = false;
        while k > 0 {
            let above = code[k - 1].trim();
            if above.starts_with("#[") {
                let inner = above.trim_start_matches("#[");
                let path = inner.split(['(', ']', '=']).next().unwrap_or("").trim();
                is_test |= path == "test" || path.ends_with("::test");
            } else if !above.is_empty() {
                break;
            }
            k -= 1;
        }
        if is_test {
            let m = enclosing.get(line - 1).cloned().unwrap_or_default();
            out.push(format!("{m}{name}"));
        }
    }
    Some(out)
}

/// `-p pkg --lib --bins --test a --test b` for each package, in name order. Doc tests go in a
/// group of their own (`-p pkg --doc`): cargo refuses "--doc" next to any other target selector
/// ("can't mix --doc with other target selecting options").
pub fn render(groups: &BTreeMap<String, Group>) -> Vec<String> {
    let mut out = vec![];
    for (name, g) in groups {
        let mut s = format!("-p {name}");
        if g.whole {
            out.push(s);
            continue;
        }
        if g.lib || g.bins || !g.bin_names.is_empty() || !g.tests.is_empty() {
            if g.lib {
                s.push_str(" --lib");
            }
            if g.bins {
                s.push_str(" --bins");
            } else {
                for b in &g.bin_names {
                    s.push_str(&format!(" --bin {b}"));
                }
            }
            for t in &g.tests {
                s.push_str(&format!(" --test {t}"));
            }
            out.push(s);
        }
        if g.doc {
            out.push(format!("-p {name} --doc"));
        }
    }
    // A filtered binary is a group of its own, as cargo applies a filter to every target of a
    // command; one run whole (here or by the package) drops its filter.
    for (name, g) in groups {
        for (sel, filters) in &g.filters {
            let whole = g.whole
                || match sel.as_str() {
                    "--lib" => g.lib,
                    s => match s.strip_prefix("--bin ") {
                        Some(b) => g.bins || g.bin_names.contains(b),
                        None => s
                            .strip_prefix("--test ")
                            .is_some_and(|t| g.tests.contains(t)),
                    },
                };
            if !whole && !filters.is_empty() {
                for chunk in split_filters(filters) {
                    out.push(format!("-p {name} {sel} -- {}", chunk.join(" ")));
                }
            }
        }
    }
    out
}

/// Add the lines of a smoke file (`-p pkg --test name`, `#` comments) to `groups`. A line this
/// cannot read is returned as written, to be run as a group of its own. A line with a test
/// filter (`-p pkg --test it -- module::`) cannot merge into a group, since cargo applies a
/// filter to every target of its command: it is returned as a command group of its own, unless
/// the groups already run its targets whole.
pub fn add_smoke(groups: &mut BTreeMap<String, Group>, text: &str) -> Vec<String> {
    let mut raw = vec![];
    let mut filtered: Vec<(String, Group, Vec<String>)> = vec![];
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut pkg: Option<String> = None;
        let mut g = Group::default();
        let mut ok = true;
        let mut filters: Vec<String> = vec![];
        let mut it = line.split_whitespace();
        while let Some(w) = it.next() {
            match w {
                "--" => {
                    filters = it.by_ref().map(String::from).collect();
                    ok &= !filters.is_empty();
                }
                "-p" => pkg = it.next().map(String::from),
                "--lib" => g.lib = true,
                "--bins" => g.bins = true,
                "--doc" => g.doc = true,
                "--test" => match it.next() {
                    Some(t) => {
                        g.tests.insert(t.to_string());
                    }
                    None => ok = false,
                },
                _ => ok = false,
            }
        }
        match (pkg, ok) {
            (Some(p), true) if !filters.is_empty() => {
                // A filter on the doc tests, or on no target at all, is not a smoke group.
                if g.doc || !(g.lib || g.bins || !g.tests.is_empty()) {
                    raw.push(line.to_string());
                } else {
                    filtered.push((p, g, filters));
                }
            }
            (Some(p), true) => {
                let e = groups.entry(p).or_default();
                e.lib |= g.lib;
                e.bins |= g.bins;
                e.doc |= g.doc;
                e.tests.extend(g.tests);
            }
            _ => raw.push(line.to_string()),
        }
    }
    for (p, g, filters) in filtered {
        let covered = groups.get(&p).is_some_and(|e| {
            e.whole || ((!g.lib || e.lib) && (!g.bins || e.bins) && g.tests.is_subset(&e.tests))
        });
        if covered {
            continue;
        }
        // Two filtered selections of one target merge their filters.
        if !g.lib && !g.bins && g.tests.len() == 1 {
            let t = g.tests.iter().next().cloned().unwrap_or_default();
            if let Some(m) = groups
                .get_mut(&p)
                .and_then(|e| e.filters.get_mut(&format!("--test {t}")))
            {
                m.extend(filters);
                continue;
            }
        }
        let mut s = format!("-p {p}");
        if g.lib {
            s.push_str(" --lib");
        }
        if g.bins {
            s.push_str(" --bins");
        }
        for t in &g.tests {
            s.push_str(&format!(" --test {t}"));
        }
        s.push_str(" -- ");
        s.push_str(&filters.join(" "));
        if !raw.contains(&s) {
            raw.push(s);
        }
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::covtext::{fn_hashes, residue_hash};
    use std::path::PathBuf;

    const COMMIT: &str = "abcdef0123456";

    fn pkg(name: &str, dir: &str, deps: &[&str], tests: &[&str]) -> Pkg {
        Pkg {
            name: name.into(),
            dir: dir.into(),
            deps: deps.iter().map(|s| s.to_string()).collect(),
            lib: Some(name.replace('-', "_")),
            bins: vec![],
            tests: tests
                .iter()
                .map(|t| TestTarget {
                    name: t.to_string(),
                    src: format!("{dir}/tests/{t}.rs"),
                })
                .collect(),
        }
    }

    /// A workspace of two packages and the files of its base state. `edit` changes a file after
    /// the coverage map was made of the base.
    struct Fx {
        pkgs: Vec<Pkg>,
        base: BTreeMap<String, String>,
        files: BTreeMap<String, String>,
    }

    impl Fx {
        /// `leaf` has tests `own` and `other`; `top` depends on it and has `uses` and `plain`.
        fn new() -> Fx {
            let pkgs = vec![
                pkg("leaf", "crates/leaf", &[], &["own", "other"]),
                pkg("top", "crates/top", &["leaf"], &["uses", "plain"]),
            ];
            let mut files = BTreeMap::new();
            let mut put = |p: &str, t: &str| {
                files.insert(p.to_string(), t.to_string());
            };
            put(
                "crates/leaf/src/lib.rs",
                "pub mod shapes;\npub mod other_mod;\n",
            );
            put(
                "crates/leaf/src/shapes.rs",
                "pub const SIDES: u32 = 4;\npub fn area() -> u32 {\n    1\n}\nfn helper() {\n    2;\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn area_works() {\n        assert_eq!(super::area(), 1);\n    }\n}\n",
            );
            put(
                "crates/leaf/src/other_mod.rs",
                "pub fn zzz() {\n    3;\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn zzz_works() {\n        super::zzz();\n    }\n}\n",
            );
            put(
                "crates/leaf/tests/own.rs",
                "#[test]\nfn t_own() {\n    leaf::shapes::area();\n}\n",
            );
            put("crates/leaf/tests/other.rs", "#[test]\nfn t_other() {}\n");
            put(
                "crates/top/src/lib.rs",
                "pub fn go() {\n    leaf::shapes::area();\n}\n",
            );
            put(
                "crates/top/tests/uses.rs",
                "#[test]\nfn t_uses() {\n    top::go();\n}\n",
            );
            put("crates/top/tests/plain.rs", "#[test]\nfn t_plain() {}\n");
            Fx {
                pkgs,
                base: files.clone(),
                files,
            }
        }

        fn edit(&mut self, path: &str, text: &str) -> &mut Fx {
            self.files.insert(path.into(), text.into());
            self
        }

        /// A map of the base state: every test of every binary, with what it ran.
        fn map(&self) -> CoverageMap {
            let rows: &[(&str, &str, &[&str])] = &[
                (
                    "leaf/lib",
                    "shapes::tests::area_works",
                    &[
                        "crates/leaf/src/shapes.rs::area",
                        "crates/leaf/src/shapes.rs::area_works",
                    ],
                ),
                (
                    "leaf/lib",
                    "other_mod::tests::zzz_works",
                    &[
                        "crates/leaf/src/other_mod.rs::zzz",
                        "crates/leaf/src/other_mod.rs::zzz_works",
                    ],
                ),
                (
                    "leaf/own",
                    "t_own",
                    &[
                        "crates/leaf/tests/own.rs::t_own",
                        "crates/leaf/src/shapes.rs::area",
                    ],
                ),
                (
                    "leaf/other",
                    "t_other",
                    &["crates/leaf/tests/other.rs::t_other"],
                ),
                (
                    "top/uses",
                    "t_uses",
                    &[
                        "crates/top/tests/uses.rs::t_uses",
                        "crates/top/src/lib.rs::go",
                        "crates/leaf/src/shapes.rs::area",
                    ],
                ),
                (
                    "top/plain",
                    "t_plain",
                    &["crates/top/tests/plain.rs::t_plain"],
                ),
            ];
            let mut m = CoverageMap::new(COMMIT, 1);
            for b in [
                "leaf/lib",
                "leaf/own",
                "leaf/other",
                "top/lib",
                "top/uses",
                "top/plain",
            ] {
                m.bins.insert(b.into(), String::new());
            }
            for (bin, name, fns) in rows {
                let fns: BTreeSet<String> = fns.iter().map(|s| s.to_string()).collect();
                for k in &fns {
                    let (file, f) = k.rsplit_once("::").unwrap();
                    m.fn_hashes
                        .insert(k.clone(), fn_hashes(&self.base[file])[f]);
                }
                m.insert_test(bin, name, &fns, &BTreeSet::new());
            }
            for (f, t) in self.base.iter().filter(|(f, _)| f.ends_with(".rs")) {
                m.file_hashes.insert(f.clone(), residue_hash(t));
            }
            m
        }

        fn pick_with(&self, changed: &[&str], named: &str, cov: Option<&CoverageMap>) -> Pick {
            let changed: Vec<String> = changed.iter().map(|s| s.to_string()).collect();
            let files: Vec<String> = self.files.keys().cloned().collect();
            let old = |p: &str| match self.base.get(p) {
                Some(t) => Old::Text(t.clone()),
                None => Old::Absent,
            };
            select(
                &self.pkgs,
                &changed,
                &files,
                &|p| self.files.get(p).cloned(),
                &old,
                named,
                cov,
            )
        }

        /// The pick of a task's checks (`fine`) or of the landing batch (not).
        fn pick_fine(&self, changed: &[&str], cov: Option<&CoverageMap>, fine: bool) -> Pick {
            let changed: Vec<String> = changed.iter().map(|s| s.to_string()).collect();
            let files: Vec<String> = self.files.keys().cloned().collect();
            let old = |p: &str| match self.base.get(p) {
                Some(t) => Old::Text(t.clone()),
                None => Old::Absent,
            };
            select_with(
                &self.pkgs,
                &changed,
                &files,
                &|p| self.files.get(p).cloned(),
                &old,
                "cargo test",
                cov,
                None,
                fine,
            )
        }

        fn lines_fine(
            &self,
            changed: &[&str],
            cov: Option<&CoverageMap>,
            fine: bool,
        ) -> Vec<String> {
            match self.pick_fine(changed, cov, fine) {
                Pick::Some(g) => render(&g),
                Pick::All { because } => vec![format!("ALL {because}")],
            }
        }

        fn lines(&self, changed: &[&str], cov: Option<&CoverageMap>) -> Vec<String> {
            match self.pick_with(changed, "cargo test", cov) {
                Pick::Some(g) => render(&g),
                Pick::All { because } => vec![format!("ALL {because}")],
            }
        }
    }

    fn all(p: &Pick) -> &str {
        match p {
            Pick::All { because } => because,
            Pick::Some(g) => panic!("expected All, got {g:?}"),
        }
    }

    const SHAPES_AREA_5: &str = "pub const SIDES: u32 = 4;\npub fn area() -> u32 {\n    5\n}\nfn helper() {\n    2;\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn area_works() {\n        assert_eq!(super::area(), 1);\n    }\n}\n";

    #[test]
    fn a_change_inside_one_function_selects_exactly_the_tests_the_map_says_ran_it() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_AREA_5);
        assert_eq!(
            fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map)),
            vec![
                "-p leaf --test own",
                "-p top --test uses",
                "-p leaf --lib -- shapes::tests::area_works",
            ]
        );
        // The note says how: tests of the map, and its commit.
        let Pick::Some(g) = fx.pick_with(&["crates/leaf/src/shapes.rs"], "x", Some(&map)) else {
            panic!()
        };
        assert!(
            g["leaf"].notes.contains(
                &"leaf/lib: 1 of 2 tests, by the coverage map of abcdef0 (1 from changed functions)"
                    .to_string()
            ),
            "{:?}",
            g["leaf"].notes
        );
        // Changing `helper`, which no test ran, selects nothing.
        fx.edit(
            "crates/leaf/src/shapes.rs",
            &fx.base["crates/leaf/src/shapes.rs"].replace("    2;", "    22;"),
        );
        assert!(fx
            .lines(&["crates/leaf/src/shapes.rs"], Some(&map))
            .is_empty());
    }

    /// `shapes.rs` with `area` calling a function the change adds, and a struct and an inherent
    /// impl it adds beside it.
    const SHAPES_NEW_FN: &str = "pub const SIDES: u32 = 4;\npub fn area() -> u32 {\n    fresh()\n}\nfn fresh() -> u32 {\n    7\n}\nfn helper() {\n    2;\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn area_works() {\n        assert_eq!(super::area(), 1);\n    }\n}\n";

    #[test]
    fn a_new_function_with_its_changed_caller_selects_the_callers_tests_and_not_the_binary() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_NEW_FN);
        // `fresh` is in no test's record; `area`, its only caller, is, and it changed.
        let want = vec![
            "-p leaf --test own",
            "-p top --test uses",
            "-p leaf --lib -- shapes::tests::area_works",
        ];
        assert_eq!(fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map)), want);
        assert_eq!(
            fx.lines_fine(&["crates/leaf/src/shapes.rs"], Some(&map), true),
            want
        );
        // A new function nothing calls selects nothing.
        let alone = fx.base["crates/leaf/src/shapes.rs"].replace(
            "fn helper() {",
            "fn fresh() -> u32 {\n    7\n}\nfn helper() {",
        );
        fx.edit("crates/leaf/src/shapes.rs", &alone);
        assert!(fx
            .lines(&["crates/leaf/src/shapes.rs"], Some(&map))
            .is_empty());
    }

    #[test]
    fn whole_new_items_select_nothing_for_a_task_but_the_landing_batch_keeps_the_file_level_pick() {
        let mut fx = Fx::new();
        let map = fx.map();
        let with_items = fx.base["crates/leaf/src/shapes.rs"].replace(
            "fn helper() {",
            "#[derive(Clone, Debug, Default)]\npub struct Fresh {\n    a: u8,\n}\nimpl Fresh {\n    pub fn a(&self) -> u8 {\n        self.a\n    }\n}\npub const MORE: u32 = 9;\nfn helper() {",
        );
        fx.edit("crates/leaf/src/shapes.rs", &with_items);
        // The batch: every test that ran any function of the file.
        assert_eq!(
            fx.lines_fine(&["crates/leaf/src/shapes.rs"], Some(&map), false),
            vec![
                "-p leaf --test own",
                "-p top --test uses",
                "-p leaf --lib -- shapes::tests::area_works",
            ]
        );
        // A task's check: no old code reaches a new item, so no test is picked by it.
        assert!(fx
            .lines_fine(&["crates/leaf/src/shapes.rs"], Some(&map), true)
            .is_empty());
        // A change to an existing item (the const) still picks by file, for both.
        let changed_const =
            with_items.replace("pub const SIDES: u32 = 4;", "pub const SIDES: u32 = 5;");
        fx.edit("crates/leaf/src/shapes.rs", &changed_const);
        for fine in [false, true] {
            assert_eq!(
                fx.lines_fine(&["crates/leaf/src/shapes.rs"], Some(&map), fine),
                vec![
                    "-p leaf --test own",
                    "-p top --test uses",
                    "-p leaf --lib -- shapes::tests::area_works",
                ],
                "fine={fine}"
            );
        }
    }

    #[test]
    fn a_stale_test_runs_for_a_task_only_when_its_last_coverage_reaches_the_change() {
        const SHAPES: &str = "crates/leaf/src/shapes.rs";
        let mut fx = Fx::new();
        let map = fx.map();
        // Since the map, the base changed `zzz` (so its test is stale) and gained `later`.
        let other = "crates/leaf/src/other_mod.rs";
        let landed = fx.base[other].replacen("fn zzz() {", "fn zzz() {\n    let _ = 3;", 1);
        assert_ne!(landed, fx.base[other]);
        let shapes = format!("{}fn later() {{\n    1;\n}}\n", fx.base[SHAPES]);
        for (p, t) in [(other, &landed), (SHAPES, &shapes)] {
            fx.base.insert(p.into(), t.clone());
            fx.files.insert(p.into(), t.clone());
        }
        let area = "-p leaf --lib -- shapes::tests::area_works";
        let lib = |fx: &Fx, fine: bool| -> Vec<String> {
            let mut l = fx.lines_fine(&[SHAPES], Some(&map), fine);
            l.retain(|l| l.contains("-p leaf --lib") || l == "-p leaf");
            l
        };
        // The task changes `area`: its checks leave the stale test out, the landing batch does not.
        fx.edit(SHAPES, &shapes.replace("    1\n", "    5\n"));
        assert_eq!(lib(&fx, true), [area]);
        let strict = lib(&fx, false);
        assert_ne!(strict, [area], "landing also runs the stale test");
        // The task also changes `later`, whose coverage nobody measured: the checks are strict too.
        fx.edit(
            SHAPES,
            &shapes
                .replace("    1\n", "    5\n")
                .replace("    1;", "    11;"),
        );
        assert_eq!(lib(&fx, true), strict);
        // The task changes `zzz` itself: its stale test runs by the coverage last measured.
        fx.edit(other, &landed.replace("let _ = 3", "let _ = 4"));
        let own = fx.lines_fine(&[other], Some(&map), true);
        assert!(own.iter().any(|l| l.contains("zzz_works")), "{own:?}");
    }

    /// A round cut before it reached a stale test leaves the map in use as it was, so the test is
    /// picked as before: by last known coverage in a task's checks, strictly at landing.
    #[test]
    fn a_stale_test_a_cut_round_did_not_reach_is_picked_as_before() {
        const SHAPES: &str = "crates/leaf/src/shapes.rs";
        let mut fx = Fx::new();
        let map = fx.map();
        let dir = tempfile::tempdir().unwrap();
        crate::covmap::store(dir.path(), &map, COMMIT);
        // The base changed `zzz`, and a round of a new map stopped before its test.
        let other = "crates/leaf/src/other_mod.rs";
        let landed = fx.base[other].replacen("fn zzz() {", "fn zzz() {\n    let _ = 3;", 1);
        fx.base.insert(other.into(), landed.clone());
        fx.files.insert(other.into(), landed);
        let mut round = map.clone();
        round.commit = "newer".into();
        round
            .pending
            .insert("leaf/lib/other_mod::tests::zzz_works".into());
        crate::covmap::keep_round(dir.path(), &round, true);
        let used = std::fs::read_to_string(crate::covmap::file_in(dir.path())).unwrap();
        let used = CoverageMap::decode(&used).unwrap();
        fx.edit(SHAPES, &fx.base[SHAPES].replace("    1\n", "    5\n"));
        for fine in [true, false] {
            assert_eq!(
                fx.lines_fine(&[SHAPES], Some(&used), fine),
                fx.lines_fine(&[SHAPES], Some(&map), fine),
                "fine: {fine}"
            );
        }
        // By its name, or with the whole binary: a line without a filter runs all of it.
        let runs_stale = |lines: &[String]| {
            lines
                .iter()
                .any(|l| l.contains("--lib") && (!l.contains(" -- ") || l.contains("zzz_works")))
        };
        let checks = fx.lines_fine(&[SHAPES], Some(&used), true);
        assert!(!runs_stale(&checks), "{checks:?}");
        let strict = fx.lines_fine(&[SHAPES], Some(&used), false);
        assert!(runs_stale(&strict), "{strict:?}");
    }

    #[test]
    fn a_new_trait_impl_in_a_task_still_picks_by_file() {
        let mut fx = Fx::new();
        let map = fx.map();
        let with_impl = format!(
            "{}struct D;\nimpl Drop for D {{\n    fn drop(&mut self) {{}}\n}}\n",
            fx.base["crates/leaf/src/shapes.rs"]
        );
        fx.edit("crates/leaf/src/shapes.rs", &with_impl);
        assert_eq!(
            fx.lines_fine(&["crates/leaf/src/shapes.rs"], Some(&map), true),
            vec![
                "-p leaf --test own",
                "-p top --test uses",
                "-p leaf --lib -- shapes::tests::area_works",
            ]
        );
    }

    #[test]
    fn the_notes_say_what_drove_the_pick_and_why_a_binary_runs_whole() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        // `leaf/other` is not in the map's binaries.
        map.bins.remove("leaf/other");
        fx.edit(
            "crates/leaf/src/shapes.rs",
            &fx.base["crates/leaf/src/shapes.rs"].replace("SIDES: u32 = 4", "SIDES: u32 = 5"),
        );
        let Pick::Some(g) = fx.pick_fine(&["crates/leaf/src/shapes.rs"], Some(&map), true) else {
            panic!()
        };
        let notes: Vec<String> = g.values().flat_map(|g| g.notes.clone()).collect();
        assert!(
            notes.contains(
                &"leaf/lib: 1 of 2 tests, by the coverage map of abcdef0 (1 from `crates/leaf/src/shapes.rs` changed outside its functions)"
                    .to_string()
            ),
            "{notes:?}"
        );
        assert!(
            notes.contains(
                &"leaf/other: run whole (1 tests), the coverage map does not cover it".to_string()
            ),
            "{notes:?}"
        );
        let picks: Vec<BinPick> = g.values().flat_map(|g| g.picks.clone()).collect();
        let line = summary(&picks);
        assert!(line.contains("narrowed to 1 of 2 tests"), "{line}");
        assert!(
            line.contains("1: the coverage map does not cover it"),
            "{line}"
        );
        // No map at all: every binary says so.
        let Pick::Some(none) = fx.pick_fine(&["crates/leaf/src/shapes.rs"], None, true) else {
            panic!()
        };
        let line = summary(
            &none
                .values()
                .flat_map(|g| g.picks.clone())
                .collect::<Vec<_>>(),
        );
        assert!(line.contains("there is no coverage map"), "{line}");
    }

    const LEAF_WHOLE: [&str; 2] = ["-p leaf", "-p top --test plain --test uses"];

    #[test]
    fn a_mod_line_in_lib_rs_runs_the_package_whole_with_its_dependents() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.edit(
            "crates/leaf/src/lib.rs",
            "pub mod shapes;\npub mod other_mod;\npub mod fresh;\n",
        );
        assert_eq!(
            fx.lines(&["crates/leaf/src/lib.rs"], Some(&map)),
            LEAF_WHOLE
        );
        // The new module's own file adds nothing beyond the package.
        fx.edit(
            "crates/leaf/src/fresh.rs",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn fresh_works() {}\n}\n",
        );
        assert_eq!(
            fx.lines(
                &["crates/leaf/src/lib.rs", "crates/leaf/src/fresh.rs"],
                Some(&map)
            ),
            LEAF_WHOLE
        );
        // A `#[cfg]` changed on a `mod` line does the same.
        let mut fx = Fx::new();
        fx.edit(
            "crates/leaf/src/lib.rs",
            "#[cfg(test)]\npub mod shapes;\npub mod other_mod;\n",
        );
        assert_eq!(
            fx.lines(&["crates/leaf/src/lib.rs"], Some(&map)),
            LEAF_WHOLE
        );
    }

    #[test]
    fn a_pub_use_swap_runs_the_package_whole_with_its_dependents() {
        let mut fx = Fx::new();
        fx.base
            .insert("crates/leaf/src/lib.rs".into(), "pub use a::X;\n".into());
        fx.files
            .insert("crates/leaf/src/lib.rs".into(), "pub use b::X;\n".into());
        let map = fx.map();
        let r = fx.lines(&["crates/leaf/src/lib.rs"], Some(&map));
        assert_eq!(r, LEAF_WHOLE);
        let Pick::Some(g) = fx.pick_with(&["crates/leaf/src/lib.rs"], "x", Some(&map)) else {
            panic!()
        };
        let why = g["leaf"].whole_why.clone().unwrap();
        assert!(why.contains("cannot follow imports"), "{why}");
    }

    #[test]
    fn a_changed_plain_use_line_picks_the_tests_of_its_file() {
        let mut fx = Fx::new();
        let shapes = fx.base["crates/leaf/src/shapes.rs"].clone();
        fx.base.insert(
            "crates/leaf/src/shapes.rs".into(),
            format!("use a::X;\n{shapes}"),
        );
        fx.files.insert(
            "crates/leaf/src/shapes.rs".into(),
            format!("use b::X;\n{shapes}"),
        );
        let map = fx.map();
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        assert_ne!(r, LEAF_WHOLE);
        let joined = r.join("\n");
        assert!(joined.contains("area_works"), "{joined}");
        assert!(
            joined.contains("t_own") || joined.contains("--test own"),
            "{joined}"
        );
        assert!(!joined.contains("zzz_works"), "{joined}");
    }

    #[test]
    fn pub_use_glob_and_as_underscore_still_run_the_package_whole() {
        for (a, b) in [
            ("pub use a::X;\n", "pub use b::X;\n"),
            ("use a::X;\n", "use a::*;\n"),
            ("use a::X;\n", "use a::X as _;\n"),
            ("use a::X;\n", "#[cfg(x)]\nuse a::X;\n"),
        ] {
            let mut fx = Fx::new();
            fx.base.insert("crates/leaf/src/lib.rs".into(), a.into());
            fx.files.insert("crates/leaf/src/lib.rs".into(), b.into());
            let map = fx.map();
            let r = fx.lines(&["crates/leaf/src/lib.rs"], Some(&map));
            assert_eq!(r, LEAF_WHOLE, "{a:?} -> {b:?}");
        }
    }

    #[test]
    fn a_use_change_in_a_file_the_map_does_not_know_runs_whole() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.base
            .insert("crates/leaf/src/ghost.rs".into(), "use a::X;\n".into());
        fx.files
            .insert("crates/leaf/src/ghost.rs".into(), "use b::X;\n".into());
        assert_eq!(
            fx.lines(&["crates/leaf/src/ghost.rs"], Some(&map)),
            LEAF_WHOLE
        );
    }

    #[test]
    fn a_new_source_file_runs_its_package_whole() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.edit(
            "crates/leaf/src/extra.rs",
            "pub fn extra() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn extra_works() {}\n}\n",
        );
        assert_eq!(
            fx.lines(&["crates/leaf/src/extra.rs"], Some(&map)),
            LEAF_WHOLE
        );
    }

    #[test]
    fn a_changed_macro_runs_the_package_whole() {
        let mut fx = Fx::new();
        let m0 = "macro_rules! m {\n    () => { 1 };\n}\n";
        fx.base.insert("crates/leaf/src/mac.rs".into(), m0.into());
        fx.files.insert(
            "crates/leaf/src/mac.rs".into(),
            "macro_rules! m {\n    () => { 2 };\n}\n".into(),
        );
        let map = fx.map();
        assert_eq!(
            fx.lines(&["crates/leaf/src/mac.rs"], Some(&map)),
            LEAF_WHOLE
        );
    }

    #[test]
    fn a_changed_impl_header_keeps_the_file_wide_pick() {
        let mut fx = Fx::new();
        let shapes = fx.base["crates/leaf/src/shapes.rs"].clone();
        let with =
            |tr: &str| format!("{shapes}struct T;\nimpl {tr} for T {{\n    fn f(&self) {{}}\n}}\n");
        fx.base
            .insert("crates/leaf/src/shapes.rs".into(), with("A"));
        fx.files
            .insert("crates/leaf/src/shapes.rs".into(), with("B"));
        let map = fx.map();
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        assert!(
            !r.is_empty() && !r.contains(&"-p leaf".to_string()),
            "{r:?}"
        );
    }

    #[test]
    fn comments_and_blank_lines_select_nothing() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.edit(
            "crates/leaf/src/shapes.rs",
            &format!("// a note\n\n{}", fx.base["crates/leaf/src/shapes.rs"]),
        );
        assert_eq!(
            fx.pick_with(&["crates/leaf/src/shapes.rs"], "x", Some(&map)),
            Pick::Some(BTreeMap::new())
        );
        // Not even with no map: there is nothing to run.
        assert_eq!(
            fx.pick_with(&["crates/leaf/src/shapes.rs"], "x", None),
            Pick::Some(BTreeMap::new())
        );
    }

    #[test]
    fn a_change_outside_any_function_selects_the_tests_that_ran_any_function_of_the_file() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.edit(
            "crates/leaf/src/shapes.rs",
            &fx.base["crates/leaf/src/shapes.rs"].replace("SIDES: u32 = 4", "SIDES: u32 = 5"),
        );
        assert_eq!(
            fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map)),
            vec![
                "-p leaf --test own",
                "-p top --test uses",
                "-p leaf --lib -- shapes::tests::area_works",
            ]
        );
    }

    #[test]
    fn no_map_runs_every_binary_the_change_can_reach_whole() {
        let mut fx = Fx::new();
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_AREA_5);
        assert_eq!(
            fx.lines(&["crates/leaf/src/shapes.rs"], None),
            vec![
                "-p leaf --lib --test other --test own",
                "-p top --lib --test plain --test uses"
            ]
        );
        // A package nothing depends on stops at itself.
        fx.edit("crates/top/src/lib.rs", "pub fn go() {\n    2;\n}\n");
        assert_eq!(
            fx.lines(&["crates/top/src/lib.rs"], None),
            vec!["-p top --lib --test plain --test uses"]
        );
    }

    #[test]
    fn a_binary_the_map_does_not_cover_runs_whole() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        map.bins.remove("top/plain");
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_AREA_5);
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        // `plain` runs whole because the map does not cover it; `uses` has the one test that ran.
        assert!(
            r.contains(&"-p top --test plain --test uses".to_string()),
            "{r:?}"
        );
    }

    #[test]
    fn a_test_whose_own_text_changed_runs_by_name() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.edit(
            "crates/leaf/tests/other.rs",
            "#[test]\nfn t_other() {\n    1;\n}\n#[test]\nfn t_added() {}\n",
        );
        // `other` has one test in the map: the pick is the whole target.
        assert_eq!(
            fx.lines(&["crates/leaf/tests/other.rs"], Some(&map)),
            vec!["-p leaf --test other"]
        );
        // In a target with two tests only the changed one runs.
        let mut fx = Fx::new();
        let mut map = fx.map();
        let key = "crates/leaf/tests/own.rs::t_own2";
        let k2: BTreeSet<String> = BTreeSet::from([key.to_string()]);
        map.insert_test("leaf/own", "t_own2", &k2, &BTreeSet::new());
        let own = "#[test]\nfn t_own() {\n    leaf::shapes::area();\n}\n#[test]\nfn t_own2() {}\n";
        fx.base
            .insert("crates/leaf/tests/own.rs".into(), own.into());
        fx.files
            .insert("crates/leaf/tests/own.rs".into(), own.into());
        map.fn_hashes.insert(key.into(), fn_hashes(own)["t_own2"]);
        map.fn_hashes.insert(
            "crates/leaf/tests/own.rs::t_own".into(),
            fn_hashes(own)["t_own"],
        );
        map.file_hashes
            .insert("crates/leaf/tests/own.rs".into(), residue_hash(own));
        fx.edit(
            "crates/leaf/tests/own.rs",
            &own.replace(
                "fn t_own2() {}",
                "fn t_own2() {\n    1;\n}\n#[test]\nfn t_added() {}",
            ),
        );
        assert_eq!(
            fx.lines(&["crates/leaf/tests/own.rs"], Some(&map)),
            vec!["-p leaf --test own -- t_added t_own2"]
        );
    }

    #[test]
    fn a_new_test_file_runs_whole_and_a_gone_one_selects_what_ran_in_it() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.pkgs[0].tests.push(TestTarget {
            name: "fresh".into(),
            src: "crates/leaf/tests/fresh.rs".into(),
        });
        fx.edit(
            "crates/leaf/tests/fresh.rs",
            "#[test]\nfn f1() {}\n#[test]\nfn f2() {}\n",
        );
        // The map has never seen the target: it runs whole.
        assert_eq!(
            fx.lines(&["crates/leaf/tests/fresh.rs"], Some(&map)),
            vec!["-p leaf --test fresh"]
        );
        // A deleted test file: the tests that ran its functions.
        let mut gone = Fx::new();
        gone.files.remove("crates/leaf/tests/other.rs");
        assert_eq!(
            gone.lines(&["crates/leaf/tests/other.rs"], Some(&map)),
            vec!["-p leaf --test other"]
        );
    }

    #[test]
    fn an_existing_file_the_map_has_no_record_of_runs_its_package_whole() {
        let mut fx = Fx::new();
        let text = "pub fn e() {\n    1;\n}\n";
        fx.base
            .insert("crates/leaf/src/extra.rs".into(), text.into());
        fx.files
            .insert("crates/leaf/src/extra.rs".into(), text.into());
        let mut map = fx.map();
        map.file_hashes.remove("crates/leaf/src/extra.rs");
        fx.edit("crates/leaf/src/extra.rs", "pub fn e() {\n    2;\n}\n");
        assert_eq!(
            fx.lines(&["crates/leaf/src/extra.rs"], Some(&map)),
            vec!["-p leaf", "-p top --test plain --test uses"]
        );
        // A base text that could not be read is the same: nothing can be compared.
        let fx2 = Fx::new();
        let changed = vec!["crates/leaf/src/shapes.rs".to_string()];
        let files: Vec<String> = fx2.files.keys().cloned().collect();
        let p = select(
            &fx2.pkgs,
            &changed,
            &files,
            &|p| fx2.files.get(p).cloned(),
            &|_| Old::Unknown,
            "x",
            Some(&fx2.map()),
        );
        let Pick::Some(g) = &p else { panic!() };
        assert_eq!(
            render(g),
            vec!["-p leaf", "-p top --test plain --test uses"]
        );
    }

    #[test]
    fn a_data_file_selects_the_tests_that_opened_it_when_the_map_measured_reads() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        let data = "crates/leaf/tests/data/x.json";
        fx.base.insert(data.into(), "1".into());
        fx.files.insert(data.into(), "2".into());
        // Without read data the map cannot say who read it: everything it can reach runs.
        let r = fx.lines(&[data], Some(&map));
        assert_eq!(
            r,
            vec![
                "-p leaf --lib --test other --test own",
                "-p top --lib --test plain --test uses"
            ]
        );
        // With it: the tests that opened it, in any binary.
        map.reads_measured = true;
        for (bin, name) in [("leaf/own", "t_own"), ("top/uses", "t_uses")] {
            let key = crate::covmap::test_key(bin, name);
            let fns: BTreeSet<String> = map.fns_of(&key).map(String::from).collect();
            map.insert_test(bin, name, &fns, &BTreeSet::from([data.to_string()]));
        }
        assert_eq!(
            fx.lines(&[data], Some(&map)),
            vec!["-p leaf --test own", "-p top --test uses"]
        );
    }

    /// A map made without `strace` that carries reads measured earlier: `readers` opened `data`,
    /// every other test of the map opened nothing, `unread` have no record.
    fn last_known_reads(fx: &Fx, data: &str, readers: &[&str], unread: &[&str]) -> CoverageMap {
        let mut map = fx.map();
        map.reads_measured = true;
        let keys: Vec<String> = map.test_keys().map(String::from).collect();
        let mut out = CoverageMap::new(COMMIT, 1);
        out.bins = map.bins.clone();
        for key in keys {
            let (bin, name) = crate::covmap::split_key(&key).unwrap();
            if unread.contains(&name) {
                out.insert_test(bin, name, &BTreeSet::new(), &BTreeSet::new());
                continue;
            }
            let reads = BTreeSet::from([data.to_string()]);
            let none = BTreeSet::new();
            let fns: BTreeSet<String> = map.fns_of(&key).map(String::from).collect();
            out.reads_measured = true;
            let r = if readers.contains(&name) {
                &reads
            } else {
                &none
            };
            out.insert_test(bin, name, &fns, r);
            out.reads_measured = false;
        }
        map.reads_measured = false;
        out.reads_commit = COMMIT.into();
        out.reads_at = 1;
        out
    }

    #[test]
    fn a_data_file_uses_the_last_known_reads_in_a_check_and_runs_whole_at_landing() {
        let mut fx = Fx::new();
        let data = "crates/leaf/tests/data/x.json";
        fx.base.insert(data.into(), "1".into());
        fx.files.insert(data.into(), "2".into());
        let map = last_known_reads(&fx, data, &["t_own", "t_uses"], &[]);
        assert_eq!(
            fx.lines_fine(&[data], Some(&map), true),
            vec!["-p leaf --test own", "-p top --test uses"]
        );
        assert_eq!(
            fx.lines_fine(&[data], Some(&map), false),
            vec![
                "-p leaf --lib --test other --test own",
                "-p top --lib --test plain --test uses"
            ]
        );
    }

    #[test]
    fn a_test_with_no_read_record_is_still_picked_for_a_data_file() {
        let mut fx = Fx::new();
        let data = "crates/leaf/tests/data/x.json";
        fx.base.insert(data.into(), "1".into());
        fx.files.insert(data.into(), "2".into());
        let map = last_known_reads(&fx, data, &["t_own"], &["t_plain"]);
        assert_eq!(
            fx.lines_fine(&[data], Some(&map), true),
            vec!["-p leaf --test own", "-p top --test plain"]
        );
    }

    #[test]
    fn changed_binary_of_package_picks_readers() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        map.reads_measured = true;
        let key = crate::covmap::test_key("top/plain", "t_plain");
        let fns: BTreeSet<String> = map.fns_of(&key).map(String::from).collect();
        // `t_plain` started the binary of `leaf`; `t_uses` started nothing.
        map.insert_test(
            "top/plain",
            "t_plain",
            &fns,
            &BTreeSet::from(["exec:leaf/leafbin".to_string()]),
        );
        // A function nothing ran: only the started binary picks.
        let src = "crates/leaf/src/shapes.rs";
        fx.edit(src, &fx.base[src].replace("    2;", "    9;"));
        let out = fx.lines(&[src], Some(&map)).join("\n");
        assert!(out.contains("-p top --test plain"), "{out}");
        assert!(!out.contains("uses"), "{out}");
        // A change in a package no started binary belongs to or depends on picks nothing.
        let mut fx = Fx::new();
        let src = "crates/top/src/lib.rs";
        fx.edit(src, "pub fn go() {\n    leaf::shapes::area();\n    1;\n}\n");
        let out = fx.lines(&[src], Some(&map)).join("\n");
        assert!(!out.contains("plain"), "{out}");
    }

    #[test]
    fn a_source_file_that_shared_setup_opens_for_most_tests_picks_none_of_them() {
        let src = "crates/leaf/src/shapes.rs";
        let run = |extras: usize| {
            let mut fx = Fx::new();
            let mut map = fx.map();
            map.reads_measured = true;
            for i in 0..extras {
                map.insert_test(
                    "leaf/lib",
                    &format!("amb::t{i}"),
                    &BTreeSet::new(),
                    &BTreeSet::from([src.to_string()]),
                );
            }
            fx.edit(
                src,
                &fx.base[src].replace("SIDES: u32 = 4", "SIDES: u32 = 5"),
            );
            let Pick::Some(g) = fx.pick_fine(&[src], Some(&map), true) else {
                panic!()
            };
            g.values().flat_map(|g| g.notes.clone()).collect::<Vec<_>>()
        };
        // Few tests: the reads are real and pick them.
        let few = run(3).join("\n");
        assert!(few.contains("files they open"), "{few}");
        // Most of a big binary's tests open it: ambient, ignored, and said so.
        let many = run(crate::covmap::AMBIENT_MIN_TESTS + 2).join("\n");
        assert!(!many.contains("files they open"), "{many}");
        assert!(
            many.contains("ambient reads ignored: crates/leaf/src/shapes.rs"),
            "{many}"
        );
    }

    #[test]
    fn a_new_file_selects_nothing_by_itself_except_the_tests_that_listed_its_directory() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        map.reads_measured = true;
        let fresh = "crates/leaf/tests/data/new.json";
        fx.files.insert(fresh.into(), "1".into());
        assert!(fx.lines(&[fresh], Some(&map)).is_empty());
        let fns: BTreeSet<String> = map
            .fns_of(&crate::covmap::test_key("leaf/own", "t_own"))
            .map(String::from)
            .collect();
        map.insert_test(
            "leaf/own",
            "t_own",
            &fns,
            &BTreeSet::from(["crates/leaf/tests/data/".to_string()]),
        );
        assert_eq!(fx.lines(&[fresh], Some(&map)), vec!["-p leaf --test own"]);
    }

    #[test]
    fn tests_the_map_never_finished_and_tests_with_a_changed_own_text_run_with_the_pick() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        map.pending.insert("leaf/lib/pending::tests::p".into());
        map.pending.insert("top/uses/other_pending".into());
        // `area_works` was measured on other text than the file has now.
        let k = "crates/leaf/src/shapes.rs::area_works";
        map.fn_hashes.insert(k.into(), map.fn_hashes[k] ^ 1);
        // Two more tests in the library keep the pick from being all of it.
        for n in ["a::t1", "a::t2"] {
            map.insert_test("leaf/lib", n, &BTreeSet::new(), &BTreeSet::new());
        }
        fx.edit(
            "crates/leaf/src/other_mod.rs",
            &fx.base["crates/leaf/src/other_mod.rs"].replace("3;", "33;"),
        );
        assert_eq!(
            fx.lines(&["crates/leaf/src/other_mod.rs"], Some(&map)),
            vec![
                "-p leaf --lib -- other_mod::tests::zzz_works pending::tests::p shapes::tests::area_works"
            ]
        );
    }

    const FRESH_RS: &str =
        "pub fn f() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn added_later() {}\n}\n";

    /// The checkout holds `fresh.rs` with a test the map never measured.
    fn with_fresh() -> (Fx, CoverageMap) {
        let mut fx = Fx::new();
        let map = fx.map();
        for m in [&mut fx.base, &mut fx.files] {
            m.insert("crates/leaf/src/fresh.rs".into(), FRESH_RS.into());
        }
        fx.edit(
            "crates/leaf/src/other_mod.rs",
            &fx.base["crates/leaf/src/other_mod.rs"].replace("3;", "33;"),
        );
        (fx, map)
    }

    fn select_opts(
        fx: &Fx,
        changed: &[&str],
        map: &CoverageMap,
        budget: Option<&Budget>,
        by_item: bool,
    ) -> Pick {
        let changed: Vec<String> = changed.iter().map(|s| s.to_string()).collect();
        let files: Vec<String> = fx.files.keys().cloned().collect();
        let old = |p: &str| match fx.base.get(p) {
            Some(t) => Old::Text(t.clone()),
            None => Old::Absent,
        };
        select_inner(
            &fx.pkgs,
            &changed,
            &files,
            &|p| fx.files.get(p).cloned(),
            &old,
            "cargo test",
            Some(map),
            budget,
            true,
            by_item,
        )
    }

    fn notes_text(g: &BTreeMap<String, Group>) -> String {
        g.values()
            .flat_map(|g| g.picks.iter().map(|p| p.line("c")))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_test_the_map_never_measured_runs_with_the_pick_of_its_binary() {
        let (fx, map) = with_fresh();
        assert_eq!(
            fx.lines(&["crates/leaf/src/other_mod.rs"], Some(&map)),
            vec!["-p leaf --lib -- fresh::tests::added_later other_mod::tests::zzz_works"]
        );
        let Pick::Some(g) = select_opts(&fx, &["crates/leaf/src/other_mod.rs"], &map, None, false)
        else {
            panic!("expected a selection");
        };
        let why = notes_text(&g);
        assert!(why.contains("tests the map has never measured"), "{why}");
    }

    #[test]
    fn a_binary_the_change_does_not_reach_does_not_run_its_unmeasured_tests() {
        let (mut fx, map) = with_fresh();
        for m in [&mut fx.base, &mut fx.files] {
            m.insert(
                "crates/top/tests/plain.rs".into(),
                "#[test]\nfn t_plain() {}\n#[test]\nfn t_new() {}\n".into(),
            );
        }
        let r = fx.lines(&["crates/leaf/src/other_mod.rs"], Some(&map));
        assert!(
            !r.iter().any(|l| l.contains("t_new") || l.contains("top")),
            "{r:?}"
        );
    }

    #[test]
    fn measured_and_pending_tests_are_not_named_twice() {
        let (fx, mut map) = with_fresh();
        map.pending
            .insert("leaf/lib/fresh::tests::added_later".into());
        assert_eq!(
            fx.lines(&["crates/leaf/src/other_mod.rs"], Some(&map)),
            vec!["-p leaf --lib -- fresh::tests::added_later other_mod::tests::zzz_works"]
        );
        let Pick::Some(g) = select_opts(&fx, &["crates/leaf/src/other_mod.rs"], &map, None, false)
        else {
            panic!("expected a selection");
        };
        assert!(!notes_text(&g).contains("never measured"));
        map.pending.clear();
        map.insert_test(
            "leaf/lib",
            "fresh::tests::added_later",
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        assert_eq!(
            fx.lines(&["crates/leaf/src/other_mod.rs"], Some(&map)),
            vec!["-p leaf --lib -- other_mod::tests::zzz_works"]
        );
    }

    #[test]
    fn unmeasured_tests_of_a_directory_target_carry_their_module() {
        let mut fx = with_dir();
        let map = with_dir_map(&fx);
        for (p, t) in [
            ("crates/top/tests/it/main.rs", "mod a;\nmod b;\nmod c;\n"),
            (
                "crates/top/tests/it/a.rs",
                "#[test]\nfn one() {\n    leaf::shapes::area();\n}\n#[test]\nfn three() {}\n",
            ),
            ("crates/top/tests/it/c.rs", "#[test]\nfn four() {}\n"),
        ] {
            fx.base.insert(p.into(), t.into());
            fx.files.insert(p.into(), t.into());
        }
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_AREA_5);
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        let it = r.iter().find(|l| l.contains("--test it -- ")).expect("it");
        assert!(it.ends_with("a::one a::three c::"), "{it}");
    }

    /// `with_dir` with a pending test of `b`, and a module `c` the map has never measured.
    fn with_dir_unmeasured() -> (Fx, CoverageMap) {
        let mut fx = with_dir();
        let support = "crates/top/tests/support/mod.rs";
        fx.base
            .insert(support.into(), "pub fn h() {\n    1;\n}\n".into());
        fx.files.insert(support.into(), fx.base[support].clone());
        let mut map = with_dir_map(&fx);
        map.pending.insert("top/it/b::pending".into());
        for (p, t) in [
            ("crates/top/tests/it/main.rs", "mod a;\nmod b;\nmod c;\n"),
            ("crates/top/tests/it/c.rs", "#[test]\nfn four() {}\n"),
        ] {
            fx.base.insert(p.into(), t.into());
            fx.files.insert(p.into(), t.into());
        }
        (fx, map)
    }

    const A_EDITED: &str = "#[test]\nfn one() {\n    leaf::shapes::area();\n    let _x = 1;\n}\n";

    fn it_line(fx: &Fx, changed: &[&str], map: &CoverageMap) -> String {
        let Pick::Some(g) = select_opts(fx, changed, map, None, false) else {
            panic!("expected a selection");
        };
        let r = render(&g);
        r.into_iter().find(|l| l.contains("--test it")).expect("it")
    }

    #[test]
    fn an_edited_module_of_a_directory_target_picks_only_its_own_tests() {
        let (mut fx, map) = with_dir_unmeasured();
        fx.edit("crates/top/tests/it/a.rs", A_EDITED);
        assert_eq!(
            it_line(&fx, &["crates/top/tests/it/a.rs"], &map),
            "-p top --test it -- a::"
        );
        // The landing pick keeps the pending and never-measured tests.
        let landing = fx
            .lines(&["crates/top/tests/it/a.rs"], Some(&map))
            .join("\n");
        assert!(landing.contains("b::pending c::"), "{landing}");
    }

    #[test]
    fn a_module_that_uses_the_edited_one_runs_with_it() {
        let (mut fx, map) = with_dir_unmeasured();
        for (p, t) in [
            (
                "crates/top/tests/it/main.rs",
                "mod a;\nmod ab;\nmod b;\nmod c;\nmod d;\n",
            ),
            // `ab` is only a longer name; `b` uses `a`, `d` uses `b`.
            ("crates/top/tests/it/ab.rs", "#[test]\nfn five() {}\n"),
            (
                "crates/top/tests/it/b.rs",
                "use crate::{a, support};\n#[test]\nfn two() {}\n",
            ),
            (
                "crates/top/tests/it/c.rs",
                "use crate::ab::x;\n#[test]\nfn four() {}\n",
            ),
            (
                "crates/top/tests/it/d.rs",
                "#[test]\nfn six() {\n    crate::b::go();\n}\n",
            ),
        ] {
            fx.base.insert(p.into(), t.into());
            fx.files.insert(p.into(), t.into());
        }
        // A measured test none of them holds, so the pick is not the whole binary.
        let mut map = map;
        map.insert_test("top/it", "c::four", &BTreeSet::new(), &BTreeSet::new());
        fx.edit("crates/top/tests/it/a.rs", A_EDITED);
        assert_eq!(
            it_line(&fx, &["crates/top/tests/it/a.rs"], &map),
            "-p top --test it -- a:: b:: d::"
        );
    }

    #[test]
    fn a_changed_support_module_or_product_file_still_brings_the_unmeasured_tests() {
        let support = "crates/top/tests/support/mod.rs";
        for (other, text) in [
            (support, "pub fn h() {\n    2;\n}\n"),
            ("crates/leaf/src/shapes.rs", SHAPES_AREA_5),
        ] {
            let (mut fx, map) = with_dir_unmeasured();
            fx.edit("crates/top/tests/it/a.rs", A_EDITED);
            fx.edit(other, text);
            let it = it_line(&fx, &["crates/top/tests/it/a.rs", other], &map);
            assert!(it.contains("b::pending c::"), "{other}: {it}");
        }
    }

    #[test]
    fn unmeasured_tests_stay_in_the_filter_whatever_the_budget() {
        let (fx, map) = with_fresh();
        let b = budget(0, &[], &[]);
        let Pick::Some(g) = select_opts(
            &fx,
            &["crates/leaf/src/other_mod.rs"],
            &map,
            Some(&b),
            false,
        ) else {
            panic!("expected a selection");
        };
        let r = render(&g);
        assert!(
            r.iter().any(|l| l.contains("fresh::tests::added_later")),
            "{r:?}"
        );
    }

    #[test]
    fn by_item_off_and_on_name_the_same_unmeasured_tests() {
        let (fx, map) = with_fresh();
        let mut seen = vec![];
        for by_item in [false, true] {
            let Pick::Some(g) =
                select_opts(&fx, &["crates/leaf/src/other_mod.rs"], &map, None, by_item)
            else {
                panic!("expected a selection");
            };
            seen.push(render(&g));
        }
        assert_eq!(seen[0], seen[1]);
        assert!(seen[0][0].contains("fresh::tests::added_later"), "{seen:?}");
    }

    #[test]
    fn long_filter_lists_become_module_prefixes() {
        let all_names: Vec<String> = (0..6)
            .map(|i| format!("mod_a::t{i}"))
            .chain(["b::x".into(), "b::y".into()])
            .collect();
        let all: BTreeSet<&str> = all_names.iter().map(String::as_str).collect();
        let picked: BTreeSet<String> = (0..6)
            .map(|i| format!("mod_a::t{i}"))
            .chain(["b::x".to_string()])
            .collect();
        let c = compress(&picked, &all);
        assert_eq!(
            c,
            BTreeSet::from(["b::x".to_string(), "mod_a::".to_string()])
        );
    }

    #[test]
    fn a_list_too_long_to_carry_is_split_into_runs() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        // 400 modules of 3 tests each, all of which ran `area`; the one that did not keeps the
        // pick from being "all of it".
        let area: BTreeSet<String> =
            BTreeSet::from(["crates/leaf/src/shapes.rs::area".to_string()]);
        for m in 0..400 {
            for t in 0..3 {
                map.insert_test(
                    "leaf/lib",
                    &format!("module_with_a_long_name_{m:04}::tests::case_{t}"),
                    &area,
                    &BTreeSet::new(),
                );
            }
        }
        map.insert_test("leaf/lib", "lonely::x", &BTreeSet::new(), &BTreeSet::new());
        map.fn_hashes.insert(
            "crates/leaf/src/shapes.rs::area".into(),
            fn_hashes(&fx.base["crates/leaf/src/shapes.rs"])["area"],
        );
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_AREA_5);
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        // 400 module prefixes (about 13 kB): over the limit, so two runs, none whole.
        let l: Vec<&String> = r
            .iter()
            .filter(|l| l.starts_with("-p leaf --lib -- "))
            .collect();
        assert_eq!(l.len(), 2, "{r:?}");
        assert!(l.iter().all(|l| l.len() <= MAX_FILTER_CHARS + 20), "{r:?}");
        assert!(!r.contains(&"-p leaf --lib".to_string()), "{r:?}");
    }

    #[test]
    fn a_list_needing_more_than_the_most_runs_runs_the_binary_whole() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        let area: BTreeSet<String> =
            BTreeSet::from(["crates/leaf/src/shapes.rs::area".to_string()]);
        for m in 0..3500 {
            for t in 0..3 {
                map.insert_test(
                    "leaf/lib",
                    &format!("module_with_a_long_name_{m:04}::tests::case_{t}"),
                    &area,
                    &BTreeSet::new(),
                );
            }
        }
        map.insert_test("leaf/lib", "lonely::x", &BTreeSet::new(), &BTreeSet::new());
        map.fn_hashes.insert(
            "crates/leaf/src/shapes.rs::area".into(),
            fn_hashes(&fx.base["crates/leaf/src/shapes.rs"])["area"],
        );
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_AREA_5);
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        assert!(r.contains(&"-p leaf --lib --test own".to_string()), "{r:?}");
        assert!(
            !r.iter().any(|l| l.starts_with("-p leaf --lib -- ")),
            "{r:?}"
        );
    }

    #[test]
    fn a_prefix_that_another_module_contains_is_not_used() {
        let all: BTreeSet<&str> = ["crash::a", "crash::b", "landing_crash::a"]
            .into_iter()
            .collect();
        let picked: BTreeSet<String> =
            BTreeSet::from(["crash::a".to_string(), "crash::b".to_string()]);
        assert_eq!(compress(&picked, &all), picked);
        let tests: Vec<String> = (0..40)
            .map(|i| format!("crash::sub::long_test_name_number_{i:03}"))
            .chain(["landing_crash::sub::x".to_string()])
            .collect();
        let all: BTreeSet<&str> = tests.iter().map(String::as_str).collect();
        let picked: BTreeSet<String> = tests[..40].iter().cloned().collect();
        // No prefix is free of the unpicked test, so folding cannot fit and nothing is emitted.
        assert!(fold(&picked, &picked, &all, 100).is_none());
    }

    #[test]
    fn a_prefix_nothing_else_contains_is_still_used() {
        let tests: Vec<String> = (0..10)
            .map(|i| format!("only_mod::t{i}"))
            .chain(["other::x".to_string()])
            .collect();
        let all: BTreeSet<&str> = tests.iter().map(String::as_str).collect();
        let picked: BTreeSet<String> = tests[..10].iter().cloned().collect();
        assert_eq!(
            compress(&picked, &all),
            BTreeSet::from(["only_mod::".to_string()])
        );
    }

    fn filter_group(n: usize) -> BTreeMap<String, Group> {
        let mut g = Group::default();
        g.filters.insert(
            "--lib".into(),
            (0..n)
                .map(|i| format!("m::{}{i:05}", "x".repeat(92)))
                .collect(),
        );
        BTreeMap::from([("p".to_string(), g)])
    }

    #[test]
    fn thirty_thousand_characters_render_as_three_lines_with_each_name_once() {
        let g = filter_group(300); // 300 names of 100 characters, 101 with the separator
        let r = render(&g);
        assert_eq!(r.len(), 3, "{r:?}");
        let mut seen = BTreeSet::new();
        for l in &r {
            let body = l.strip_prefix("-p p --lib -- ").unwrap();
            assert!(body.len() <= MAX_FILTER_CHARS, "{}", body.len());
            for n in body.split(' ') {
                assert!(seen.insert(n.to_string()), "{n} twice");
            }
        }
        assert_eq!(seen.len(), 300);
        assert_eq!(selected_filters(&g).len(), 300);
    }

    #[test]
    fn render_orders_a_split_binary_and_a_whole_one_as_before() {
        let mut g = filter_group(300);
        g.insert(
            "a".to_string(),
            Group {
                lib: true,
                ..Default::default()
            },
        );
        let r = render(&g);
        assert_eq!(r.len(), 4, "{r:?}");
        assert_eq!(r[0], "-p a --lib");
        assert!(r[1..].iter().all(|l| l.starts_with("-p p --lib -- ")));
    }

    #[test]
    fn root_cargo_files_the_toolchain_and_named_scripts_select_everything_and_docs_nothing() {
        let fx = Fx::new();
        for p in [
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
        ] {
            assert!(
                all(&fx.pick_with(&[p], "cargo test", None)).contains(p),
                "{p}"
            );
        }
        let named = fx.pick_with(
            &["scripts/boot.sh"],
            "sh scripts/boot.sh && cargo test",
            None,
        );
        assert!(all(&named).contains("scripts/boot.sh"));
        assert_eq!(
            fx.pick_with(
                &[
                    "docs/stages/s1.md",
                    "scripts/exit/s1.sh",
                    "README.md",
                    ".mason/smoke-tests.txt"
                ],
                "x",
                None
            ),
            Pick::Some(BTreeMap::new())
        );
        assert!(reads_none(&[".mason/smoke-tests.txt".to_string()]));
        // The regression set is read like the smoke set: by `narrow_for`, never by a cargo test.
        assert!(ignorable(".mason/regression-tests.txt"));
        assert!(reads_none(&[".mason/regression-tests.txt".to_string()]));
    }

    #[test]
    fn a_package_manifest_or_build_script_runs_it_whole_with_its_dependents_targets() {
        let fx = Fx::new();
        for p in ["crates/leaf/Cargo.toml", "crates/leaf/build.rs"] {
            assert_eq!(
                fx.lines(&[p], Some(&fx.map())),
                vec!["-p leaf", "-p top --test plain --test uses"],
                "{p}"
            );
        }
    }

    #[test]
    fn a_compile_time_input_runs_the_binary_that_read_it_whole() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        map.reads_measured = true;
        let data = "crates/leaf/src/table.txt";
        fx.base.insert(data.into(), "a".into());
        fx.files.insert(data.into(), "b".into());
        map.inputs
            .insert("leaf/lib".into(), BTreeSet::from([data.to_string()]));
        let r = fx.lines(&[data], Some(&map));
        assert!(r.contains(&"-p leaf".to_string()), "{r:?}");
    }

    #[test]
    fn an_included_toml_listed_in_inputs_runs_that_binary_whole() {
        let fx = Fx::new();
        let mut map = fx.map();
        map.reads_measured = true;
        let p = ".mason/rules/a.toml";
        map.inputs
            .insert("leaf/lib".into(), BTreeSet::from([p.to_string()]));
        let r = fx.lines(&[p], Some(&map));
        assert!(r.contains(&"-p leaf".to_string()), "{r:?}");
        let mut none = fx.map();
        none.reads_measured = true;
        assert!(fx.lines(&[p], Some(&none)).is_empty());
    }

    #[test]
    fn a_changed_rs_in_another_binarys_inputs_runs_it_whole() {
        let mut fx = Fx::new();
        let mut map = fx.map();
        map.reads_measured = true;
        let inc = "crates/top/src/lib.rs";
        map.inputs
            .insert("leaf/lib".into(), BTreeSet::from([inc.to_string()]));
        let before = fx.lines(&[inc], Some(&map));
        let edited = format!("{}\n// x\n", fx.base[inc]);
        fx.edit(inc, &edited);
        let r = fx.lines(&[inc], Some(&map));
        assert!(
            r.contains(&"-p leaf".to_string()),
            "{r:?} (before: {before:?})"
        );
    }

    #[test]
    fn a_doc_or_exit_script_that_a_test_reads_picks_it_and_others_pick_nothing() {
        let mut fx = Fx::new();
        for p in [
            "docs/guide.md",
            "docs/other.md",
            "scripts/exit/s1.sh",
            "scripts/exit/s2.sh",
        ] {
            fx.base.insert(p.into(), "a".into());
            fx.files.insert(p.into(), "b".into());
        }
        let mut map = fx.map();
        map.reads_measured = true;
        let reads = BTreeSet::from([
            "docs/guide.md".to_string(),
            "scripts/exit/s1.sh".to_string(),
        ]);
        map.insert_test(
            "leaf/other",
            "t_other",
            &BTreeSet::from(["crates/leaf/tests/other.rs::t_other".to_string()]),
            &reads,
        );
        for p in ["docs/guide.md", "scripts/exit/s1.sh"] {
            let r = fx.lines(&[p], Some(&map));
            assert!(r.iter().any(|l| l.contains("leaf")), "{p}: {r:?}");
        }
        for p in ["docs/other.md", "scripts/exit/s2.sh"] {
            assert!(fx.lines(&[p], Some(&map)).is_empty(), "{p}");
        }
    }

    #[test]
    fn without_a_map_docs_are_still_read_by_no_test() {
        assert!(reads_none(&["docs/x.md".to_string()]));
        assert!(!map_knows(None, "docs/x.md"));
    }

    #[test]
    fn a_doc_test_fence_in_a_changed_source_file_runs_the_packages_doc_tests() {
        let mut fx = Fx::new();
        let map = fx.map();
        fx.edit(
            "crates/leaf/src/other_mod.rs",
            &format!(
                "/// ```\n/// zzz();\n/// ```\n{}",
                fx.base["crates/leaf/src/other_mod.rs"].replace("3;", "4;")
            ),
        );
        let r = fx.lines(&["crates/leaf/src/other_mod.rs"], Some(&map));
        assert!(r.contains(&"-p leaf --doc".to_string()), "{r:?}");
    }

    /// `top` gains a directory target `it` with modules `a` and `b`.
    fn with_dir() -> Fx {
        let mut fx = Fx::new();
        fx.pkgs[1].tests.push(TestTarget {
            name: "it".into(),
            src: "crates/top/tests/it/main.rs".into(),
        });
        for (p, t) in [
            ("crates/top/tests/it/main.rs", "mod a;\nmod b;\n"),
            (
                "crates/top/tests/it/a.rs",
                "#[test]\nfn one() {\n    leaf::shapes::area();\n}\n",
            ),
            ("crates/top/tests/it/b.rs", "#[test]\nfn two() {}\n"),
        ] {
            fx.base.insert(p.into(), t.into());
            fx.files.insert(p.into(), t.into());
        }
        fx
    }

    fn with_dir_map(fx: &Fx) -> CoverageMap {
        let mut m = fx.map();
        m.bins
            .insert("top/it".into(), "crates/top/tests/it/main.rs".into());
        for (name, fns) in [
            (
                "a::one",
                &[
                    "crates/top/tests/it/a.rs::one",
                    "crates/leaf/src/shapes.rs::area",
                ][..],
            ),
            ("b::two", &["crates/top/tests/it/b.rs::two"][..]),
        ] {
            let fns: BTreeSet<String> = fns.iter().map(|s| s.to_string()).collect();
            for k in &fns {
                let (file, f) = k.rsplit_once("::").unwrap();
                m.fn_hashes.insert(k.clone(), fn_hashes(&fx.base[file])[f]);
            }
            m.insert_test("top/it", name, &fns, &BTreeSet::new());
        }
        for (f, t) in fx.base.iter().filter(|(f, _)| f.ends_with(".rs")) {
            m.file_hashes.insert(f.clone(), residue_hash(t));
        }
        m
    }

    #[test]
    fn an_unmapped_it_module_runs_its_module_and_an_unmapped_main_runs_whole() {
        let mut fx = with_dir();
        let map = with_dir_map(&fx);
        // `d` landed after the map was made: base and tree have it, the map does not.
        for (p, t) in [
            ("crates/top/tests/it/main.rs", "mod a;\nmod b;\nmod d;\n"),
            ("crates/top/tests/it/d.rs", "#[test]\nfn four() {}\n"),
        ] {
            fx.base.insert(p.into(), t.into());
            fx.files.insert(p.into(), t.into());
        }
        fx.edit(
            "crates/top/tests/it/d.rs",
            "#[test]\nfn four() { let _x = 1; }\n",
        );
        assert_eq!(
            fx.lines(&["crates/top/tests/it/d.rs"], Some(&map)),
            vec!["-p top --test it -- d::"]
        );
        // An unknown `main.rs` is not a module: the binary runs whole.
        let mut fx = with_dir();
        let mut map = with_dir_map(&fx);
        map.file_hashes.remove("crates/top/tests/it/main.rs");
        fx.edit(
            "crates/top/tests/it/main.rs",
            "mod a;\nmod b;\n\nfn helper() {}\n",
        );
        let r = fx.lines(&["crates/top/tests/it/main.rs"], Some(&map));
        assert_eq!(r, vec!["-p top --test it"], "{r:?}");
    }

    #[test]
    fn a_new_mod_line_in_a_directory_targets_main_rs_selects_nothing_and_a_new_module_runs_as_a_module(
    ) {
        let mut fx = with_dir();
        let map = with_dir_map(&fx);
        fx.edit("crates/top/tests/it/main.rs", "mod a;\nmod b;\nmod c;\n");
        // A new plain `mod c;` line alone does not run the target.
        assert!(fx
            .lines(&["crates/top/tests/it/main.rs"], Some(&map))
            .is_empty());
        // A `#[cfg]` on a `mod` line does: the target runs whole.
        let mut cfg = with_dir();
        cfg.edit(
            "crates/top/tests/it/main.rs",
            "#[cfg(unix)]\nmod a;\nmod b;\n",
        );
        assert_eq!(
            cfg.lines(&["crates/top/tests/it/main.rs"], Some(&map)),
            vec!["-p top --test it"]
        );
        fx.edit("crates/top/tests/it/c.rs", "#[test]\nfn three() {}\n");
        assert_eq!(
            fx.lines(
                &["crates/top/tests/it/main.rs", "crates/top/tests/it/c.rs"],
                Some(&map)
            ),
            vec!["-p top --test it -- c::"]
        );
        // A change in `area`: module a's test, not b's.
        let mut fx = with_dir();
        let map = with_dir_map(&fx);
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_AREA_5);
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        assert!(
            r.contains(&"-p top --test it -- a::one".to_string()),
            "{r:?}"
        );
        assert!(!r.iter().any(|l| l.contains("b::two")), "{r:?}");
    }

    #[test]
    fn a_generated_module_list_maps_each_file_of_the_directory_to_its_module() {
        let mut fx = with_dir();
        let main = "crates/top/tests/it/main.rs";
        let gen = "//! Tests.\n\nmason_it_modules::it_modules!();\n";
        fx.base.insert(main.into(), gen.into());
        fx.files.insert(main.into(), gen.into());
        let t = fx.pkgs[1].tests.last().unwrap().clone();
        let files: Vec<String> = fx.files.keys().cloned().collect();
        let read = |p: &str| fx.files.get(p).cloned();
        let names: Vec<String> = module_texts(&t, &files, &read)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        // No `mod` line anywhere in `main.rs`: the modules are the files beside it.
        assert_eq!(names, ["a", "b"]);
        // A new file is a module with no other edit.
        let map = with_dir_map(&fx);
        let new = "crates/top/tests/it/c.rs";
        fx.edit(new, "#[test]\nfn three() {}\n");
        let files: Vec<String> = fx.files.keys().cloned().collect();
        let read = |p: &str| fx.files.get(p).cloned();
        let names: Vec<String> = module_texts(&t, &files, &read)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert_eq!(fx.lines(&[new], Some(&map)), ["-p top --test it -- c::"]);
        // A changed `a.rs` selects module `a` only, not the binary whole.
        fx.edit(
            "crates/top/tests/it/a.rs",
            "#[test]\nfn one() {\n    leaf::shapes::area();\n    let _x = 1;\n}\n",
        );
        let r = fx.lines(&["crates/top/tests/it/a.rs"], Some(&map));
        assert!(r.iter().all(|l| !l.ends_with("--test it")), "{r:?}");
        assert!(r.iter().all(|l| !l.contains("b::")), "{r:?}");
        assert!(r.iter().any(|l| l.contains("a::")), "{r:?}");
    }

    /// The version 1 file: the `it` target only, per module.
    fn v1_text(fx: &Fx) -> String {
        format!(
            "commit={COMMIT}\nmade_at=1\ntarget=crates/top/tests/it/main.rs\nmain_hash=9\n\
             mod a crates/leaf/src/shapes.rs crates/top/tests/it/a.rs\n\
             mod b crates/top/tests/it/b.rs\n\
             hash a {}\nhash b {}\n\
             test a::one crates/top/tests/it/a.rs::one crates/leaf/src/shapes.rs::area\n\
             test a::two crates/top/tests/it/a.rs::one\n\
             test b::two crates/top/tests/it/b.rs::two\n",
            hash_text(&fx.base["crates/top/tests/it/a.rs"]),
            hash_text(&fx.base["crates/top/tests/it/b.rs"])
        )
    }

    #[test]
    fn a_version_1_map_covers_the_it_target_only_and_narrows_nothing_else() {
        let mut fx = with_dir();
        let v1 = CoverageMap::decode(&v1_text(&fx)).unwrap();
        assert!(v1.legacy() && v1.covers("mason-daemon/it"));
        assert_eq!(v1.test_count(), 3);
        assert!(v1.knows("crates/leaf/src/shapes.rs"));
        assert!(!v1.covers("leaf/lib") && !v1.reads_measured);
        // The fixture's own target stands in for the daemon's: the same map under its name.
        let mut map = CoverageMap::new(&v1.commit, 1);
        map.version = 1;
        map.mod_hashes = v1.mod_hashes.clone();
        map.file_hashes = v1.file_hashes.clone();
        map.bins
            .insert("top/it".into(), "crates/top/tests/it/main.rs".into());
        for k in v1.test_keys() {
            let name = crate::covmap::split_key(k).unwrap().1;
            let fns: BTreeSet<String> = v1.fns_of(k).map(String::from).collect();
            map.insert_test("top/it", name, &fns, &BTreeSet::new());
        }
        fx.edit("crates/leaf/src/shapes.rs", SHAPES_AREA_5);
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        // `it` is narrowed by function; every other binary the file reaches runs whole.
        assert!(
            r.contains(&"-p top --test it -- a::one".to_string()),
            "{r:?}"
        );
        assert!(
            r.contains(&"-p leaf --lib --test other --test own".to_string()),
            "{r:?}"
        );
        // A module whose text changed since the version 1 map runs whole with the pick.
        fx.edit(
            "crates/top/tests/it/b.rs",
            "#[test]\nfn two() {\n    1;\n}\n",
        );
        let r = fx.lines(&["crates/leaf/src/shapes.rs"], Some(&map));
        assert!(
            r.contains(&"-p top --test it -- a::one b::".to_string()),
            "{r:?}"
        );
    }

    #[test]
    fn smoke_lines_merge_into_the_groups() {
        let mut g = BTreeMap::new();
        let raw = add_smoke(
            &mut g,
            "# the fast end-to-end targets\n-p leaf --test own  # one\n-p top --lib\n--workspace\n",
        );
        assert_eq!(render(&g), vec!["-p leaf --test own", "-p top --lib"]);
        assert_eq!(raw, vec!["--workspace"]);
    }

    #[test]
    fn a_filtered_smoke_line_is_its_own_group_unless_the_target_runs_whole() {
        let mut g = BTreeMap::new();
        let raw = add_smoke(&mut g, "-p top --test it -- landing_floor:: e2e::smoke\n");
        assert!(render(&g).is_empty());
        assert_eq!(raw, vec!["-p top --test it -- landing_floor:: e2e::smoke"]);
        let mut sel = BTreeMap::new();
        sel.entry("top".to_string())
            .or_insert_with(Group::default)
            .tests
            .insert("it".into());
        assert!(add_smoke(&mut sel, "-p top --test it -- a::\n").is_empty());
        let mut whole = BTreeMap::new();
        whole
            .entry("top".to_string())
            .or_insert_with(Group::default)
            .whole = true;
        assert!(add_smoke(&mut whole, "-p top --test it -- a::\n").is_empty());
        // Two filtered selections of one target merge their filters.
        let mut merged = BTreeMap::new();
        merged
            .entry("top".to_string())
            .or_insert_with(Group::default)
            .filters
            .insert("--test it".into(), BTreeSet::from(["x::".to_string()]));
        assert!(add_smoke(&mut merged, "-p top --test it -- a::\n").is_empty());
        assert_eq!(render(&merged), vec!["-p top --test it -- a:: x::"]);
        // Unreadable: a bare `--` is run raw.
        let mut bad = BTreeMap::new();
        assert_eq!(
            add_smoke(&mut bad, "-p top --test it --\n"),
            vec!["-p top --test it --"]
        );
    }

    #[test]
    fn doc_tests_render_in_their_own_group_and_a_filtered_binary_in_one_of_its_own() {
        let mut g = BTreeMap::new();
        let raw = add_smoke(&mut g, "-p top --test x --doc\n-p leaf --lib --doc\n");
        assert!(raw.is_empty());
        assert_eq!(
            render(&g),
            vec![
                "-p leaf --lib",
                "-p leaf --doc",
                "-p top --test x",
                "-p top --doc"
            ]
        );
        let mut f = BTreeMap::new();
        let e = f.entry("a".to_string()).or_insert_with(Group::default);
        e.filters
            .insert("--bin x".into(), BTreeSet::from(["m::t".to_string()]));
        e.filters
            .insert("--lib".into(), BTreeSet::from(["n::".to_string()]));
        assert_eq!(
            render(&f),
            vec!["-p a --bin x -- m::t", "-p a --lib -- n::"]
        );
        // One run whole drops its filter.
        f.get_mut("a").unwrap().lib = true;
        assert_eq!(render(&f), vec!["-p a --lib", "-p a --bin x -- m::t"]);
    }

    #[test]
    fn packages_read_cargo_metadata() {
        let meta = serde_json::json!({
            "workspace_members": ["a 0.1.0 (path+file:///w/a)"],
            "packages": [{
                "id": "a 0.1.0 (path+file:///w/a)", "name": "a-b",
                "manifest_path": "/w/crates/a/Cargo.toml",
                "dependencies": [{"name": "c", "path": "/w/crates/c"}, {"name": "serde"}],
                "targets": [
                    {"kind": ["lib"], "name": "a-b", "src_path": "/w/crates/a/src/lib.rs"},
                    {"kind": ["bin"], "name": "abd", "src_path": "/w/crates/a/src/main.rs"},
                    {"kind": ["test"], "name": "t1", "src_path": "/w/crates/a/tests/t1.rs"}
                ]
            }]
        });
        let pk = packages(&meta, &PathBuf::from("/w")).unwrap();
        assert_eq!(pk.len(), 1);
        assert_eq!(pk[0].dir, "crates/a");
        assert_eq!(pk[0].deps, vec!["c"]);
        assert_eq!(pk[0].lib.as_deref(), Some("a_b"));
        assert_eq!(pk[0].bins, vec!["abd"]);
        assert_eq!(pk[0].tests[0].src, "crates/a/tests/t1.rs");
        assert_eq!(
            binaries(&pk[0]),
            vec![
                ("a-b/lib".to_string(), "--lib".to_string()),
                ("a-b/bin:abd".to_string(), "--bin abd".to_string()),
                ("a-b/t1".to_string(), "--test t1".to_string()),
            ]
        );
    }

    fn ex(names: &[(&str, u8)]) -> Vec<(String, String, u8)> {
        names
            .iter()
            .map(|(n, r)| ("p/test/it".to_string(), n.to_string(), *r))
            .collect()
    }

    fn budget(limit_ms: u64, times: &[(&str, u64)], failed: &[&str]) -> Budget {
        Budget {
            limit_ms,
            times: times.iter().map(|(n, t)| (n.to_string(), *t)).collect(),
            failed: failed.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn names(v: &[(String, String)]) -> Vec<&str> {
        v.iter().map(|(_, n)| n.as_str()).collect()
    }

    #[test]
    fn budget_extras_stop_at_the_limit_cheapest_first() {
        let b = budget(100, &[("a", 60), ("b", 30), ("c", 50)], &[]);
        let (run, wait) = b.split(ex(&[("a", 1), ("b", 1), ("c", 1)]));
        assert_eq!(names(&run), ["b", "c"]);
        assert_eq!(names(&wait), ["a"]);
    }

    #[test]
    fn budget_a_last_run_failure_jumps_the_queue() {
        let b = budget(100, &[("far", 90), ("near", 10)], &["far"]);
        let (run, wait) = b.split(ex(&[("near", 0), ("far", 1)]));
        assert_eq!(names(&run), ["far", "near"]);
        assert!(wait.is_empty());
        let b = budget(95, &[("far", 90), ("near", 10), ("x", 1)], &["far"]);
        let (run, wait) = b.split(ex(&[("near", 0), ("far", 1), ("x", 1)]));
        // Extras stop at the first that does not fit (decision 1667).
        assert_eq!(names(&run), ["far"]);
        assert_eq!(names(&wait), ["near", "x"]);
    }

    #[test]
    fn budget_function_level_hits_come_before_file_level() {
        let b = budget(10, &[("fn", 10), ("file", 1)], &[]);
        let (run, wait) = b.split(ex(&[("file", 1), ("fn", 0)]));
        assert_eq!(names(&run), ["fn"]);
        assert_eq!(names(&wait), ["file"]);
    }

    #[test]
    fn budget_a_test_without_a_time_counts_as_the_median() {
        let b = budget(25, &[("a", 10), ("b", 20), ("c", 30)], &[]);
        assert_eq!(b.median(), 20);
        let (run, wait) = b.split(ex(&[("new1", 1), ("new2", 1)]));
        assert_eq!(names(&run), ["new1"]);
        assert_eq!(names(&wait), ["new2"]);
        let (run, _) = budget(100, &[], &[]).split(ex(&[("x", 1)]));
        assert_eq!(names(&run), ["x"]);
    }

    fn tier_manifest() -> mason_definition::code_tiers::Tiers {
        mason_definition::code_tiers::Tiers::parse(
            "[[rule]]\ntier = \"C0\"\npaths = [\"core/**\"]\nreason = \"x\"\n\
             [[rule]]\ntier = \"C1\"\npaths = [\"mid/**\"]\nreason = \"x\"\n\
             [[rule]]\ntier = \"C3\"\npaths = [\"docs/**\", \"leaf/**\"]\nreason = \"x\"\n",
        )
        .unwrap()
    }

    fn per_tier() -> BTreeMap<String, std::time::Duration> {
        [("c2", 300u64), ("c3", 120)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), std::time::Duration::from_secs(v)))
            .collect()
    }

    #[test]
    fn the_change_tier_is_the_highest_of_its_paths_and_unplaced_without_a_manifest() {
        use mason_definition::code_tiers::Tier;
        let t = tier_manifest();
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(change_tier(&t, &p(&["leaf/a.rs"])), Some(Tier::C3));
        assert_eq!(
            change_tier(&t, &p(&["leaf/a.rs", "other/b.rs"])),
            Some(Tier::C2)
        );
        assert_eq!(
            change_tier(&t, &p(&["leaf/a.rs", "mid/b.rs"])),
            Some(Tier::C1)
        );
        assert_eq!(
            change_tier(&t, &p(&["leaf/a.rs", "core/x.rs"])),
            Some(Tier::C0)
        );
        assert_eq!(change_tier(&Default::default(), &p(&["leaf/a.rs"])), None);
        assert_eq!(change_tier(&t, &[]), None);
    }

    #[test]
    fn a_tier_budget_applies_to_a_c2_or_c3_change_only() {
        use mason_definition::code_tiers::Tier;
        let m = std::time::Duration::from_secs;
        let tiers = per_tier();
        assert_eq!(budget_limit(None, &tiers, Some(Tier::C3)), Some(m(120)));
        assert_eq!(budget_limit(None, &tiers, Some(Tier::C2)), Some(m(300)));
        // A C0 or C1 change, and one the manifest cannot place, is never split.
        assert_eq!(budget_limit(None, &tiers, Some(Tier::C0)), None);
        assert_eq!(budget_limit(None, &tiers, Some(Tier::C1)), None);
        assert_eq!(budget_limit(None, &tiers, None), None);
        // The scalar form keeps its meaning: every tier, placed or not.
        let none = BTreeMap::new();
        assert_eq!(
            budget_limit(Some(m(60)), &none, Some(Tier::C0)),
            Some(m(60))
        );
        assert_eq!(budget_limit(Some(m(60)), &none, None), Some(m(60)));
        assert_eq!(budget_limit(None, &none, Some(Tier::C3)), None);
    }

    #[test]
    fn a_c3_change_defers_the_picks_past_two_minutes_in_rank_order() {
        use mason_definition::code_tiers::Tier;
        let limit = budget_limit(None, &per_tier(), Some(Tier::C3)).unwrap();
        // Each measured at 50 s: two fit in 2 m, the third waits, then everything after it.
        let b = budget(
            limit.as_millis() as u64,
            &[("a", 50_000), ("b", 50_000), ("c", 50_000), ("d", 1_000)],
            &[],
        );
        let (run, wait) = b.split(ex(&[("c", 1), ("a", 0), ("b", 1), ("d", 1)]));
        assert_eq!(names(&run), ["a", "d", "b"]);
        assert_eq!(names(&wait), ["c"]);
    }

    #[test]
    fn unit_picks_libs_and_only_the_targets_the_change_edits() {
        let mut daemon = pkg("daemon", "crates/daemon", &["core"], &[]);
        daemon.tests = vec![
            TestTarget {
                name: "it".into(),
                src: "crates/daemon/tests/it/main.rs".into(),
            },
            TestTarget {
                name: "nodes".into(),
                src: "crates/daemon/tests/nodes.rs".into(),
            },
        ];
        let pkgs = vec![pkg("core", "crates/core", &[], &["own"]), daemon];
        let libs: Vec<String> = vec!["core".into(), "daemon".into()];
        let paths = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // A source change: libs only, no integration target of any crate.
        assert_eq!(
            own_unit_groups(&pkgs, &libs, &paths(&["crates/core/src/a.rs"])),
            vec!["-p core --lib", "-p daemon --lib"]
        );
        // An edited `it` module runs that module, not the binary whole.
        let out = own_unit_groups(
            &pkgs,
            &["daemon".into()],
            &paths(&["crates/daemon/tests/it/foo.rs"]),
        );
        assert_eq!(out, vec!["-p daemon --lib", "-p daemon --test it -- foo::"]);
        // An edited flat target runs itself.
        let out = own_unit_groups(
            &pkgs,
            &["daemon".into()],
            &paths(&["crates/daemon/tests/nodes.rs"]),
        );
        assert_eq!(out, vec!["-p daemon --lib --test nodes"]);
        // A new module and its line in the target's `main.rs`: the module, not the binary whole.
        let out = own_unit_groups(
            &pkgs,
            &["daemon".into()],
            &paths(&[
                "crates/daemon/tests/it/main.rs",
                "crates/daemon/tests/it/foo.rs",
            ]),
        );
        assert_eq!(out, vec!["-p daemon --lib", "-p daemon --test it -- foo::"]);
        // The `mod` list alone selects no integration target.
        let out = own_unit_groups(
            &pkgs,
            &["daemon".into()],
            &paths(&["crates/daemon/tests/it/main.rs"]),
        );
        assert_eq!(out, vec!["-p daemon --lib"]);
    }

    fn synthetic(n_mods: usize, subs: usize, per: usize) -> Vec<String> {
        let mut v = vec![];
        for m in 0..n_mods {
            for s in 0..subs {
                for t in 0..per {
                    v.push(format!(
                        "module_number_{m:02}::submodule_number_{s}::a_rather_long_test_name_for_filters_{t:03}"
                    ));
                }
            }
        }
        v
    }

    #[test]
    fn a_long_pick_folds_to_exact_prefixes_and_still_lists_every_picked_test() {
        let tests = synthetic(30, 4, 17);
        let all: BTreeSet<&str> = tests.iter().map(String::as_str).collect();
        // Every test of the first two submodules of each module.
        let picked: BTreeSet<String> = tests
            .iter()
            .filter(|t| {
                t.contains("::submodule_number_0::") || t.contains("::submodule_number_1::")
            })
            .cloned()
            .collect();
        assert!(picked.len() >= 400);
        assert!(filter_chars(&picked) > MAX_FILTER_CHARS);
        let squeezed = compress(&picked, &all);
        let (folded, n) = fold(&squeezed, &picked, &all, MAX_FILTER_CHARS).expect("fits");
        assert!(filter_chars(&folded) <= MAX_FILTER_CHARS);
        assert!(n > 0 && n < picked.len());
        for t in &picked {
            assert!(folded.iter().any(|f| picks(f, t)), "{t} lost");
        }
        for t in &all {
            if folded.iter().any(|f| picks(f, t)) {
                assert!(picked.contains(*t), "{t} over-matched");
            }
        }
    }

    #[test]
    fn a_pick_of_nearly_everything_does_not_fit_even_folded() {
        let tests = synthetic(30, 4, 17);
        let all: BTreeSet<&str> = tests.iter().map(String::as_str).collect();
        let picked: BTreeSet<String> = tests
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 17 != 0)
            .map(|(_, t)| t.clone())
            .collect();
        let squeezed = compress(&picked, &all);
        assert!(fold(&squeezed, &picked, &all, 100).is_none());
    }

    /// Unpicked tests that the filters in `f` match.
    fn extra_run(f: &BTreeSet<String>, all: &BTreeSet<&str>, picked: &BTreeSet<String>) -> usize {
        all.iter()
            .filter(|t| !picked.contains(**t) && f.iter().any(|x| picks(x, t)))
            .count()
    }

    #[test]
    fn a_pick_too_long_for_one_run_keeps_its_partial_folds_within_eight_runs() {
        // 600 modules of three tests each, every one picked: the module prefixes are exact but
        // together longer than one run.
        let tests: Vec<String> = (0..600)
            .flat_map(|m| {
                (0..3).map(move |t| format!("a_module_with_a_long_name_{m:04}::test_{t}"))
            })
            .collect();
        let all: BTreeSet<&str> = tests.iter().map(String::as_str).collect();
        let picked: BTreeSet<String> = tests.iter().cloned().collect();
        let squeezed = compress(&picked, &all);
        assert!(filter_chars(&squeezed) > MAX_FILTER_CHARS);
        assert!(fold(&squeezed, &picked, &all, MAX_FILTER_CHARS).is_none());
        let (f, _, extra) = fold_to_runs(&squeezed, &picked, &all, 0).expect("fits in runs");
        assert_eq!(extra, 0);
        let runs = split_filters(&f).len();
        assert!(runs > 1 && runs <= MAX_FILTER_RUNS, "{runs}");
        for t in &picked {
            assert!(f.iter().any(|x| picks(x, t)), "{t} lost");
        }
    }

    /// 40 modules of 4 submodules of 20 long-named tests; all but the first of each submodule
    /// are picked, so no exact prefix exists.
    fn nearly_full() -> (Vec<String>, BTreeSet<String>) {
        let tests = synthetic(40, 4, 20);
        let picked = tests
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 20 != 0)
            .map(|(_, t)| t.clone())
            .collect();
        (tests, picked)
    }

    #[test]
    fn a_pick_too_long_for_exact_folds_uses_the_cheapest_inexact_prefixes_and_names_the_extra_tests(
    ) {
        let (tests, picked) = nearly_full();
        let all: BTreeSet<&str> = tests.iter().map(String::as_str).collect();
        let squeezed = compress(&picked, &all);
        assert!(fold_to_runs(&squeezed, &picked, &all, 0).is_none());
        let spare = all.len() - picked.len();
        let (f, n, extra) = fold_to_runs(&squeezed, &picked, &all, spare).expect("inexact fits");
        assert!(split_filters(&f).len() <= MAX_FILTER_RUNS);
        assert!(n > 0 && extra > 0);
        assert_eq!(extra, extra_run(&f, &all, &picked));
        for t in &picked {
            assert!(f.iter().any(|x| picks(x, t)), "{t} lost");
        }
        // The cheapest prefixes are the submodules, one unpicked test each: none is a module.
        assert!(f
            .iter()
            .all(|x| x.matches("::").count() >= 2 || !x.ends_with("::")));
        let bp = BinPick {
            id: "x".into(),
            total: all.len(),
            picked: picked.len(),
            folded: Some((n, extra)),
            ..Default::default()
        };
        assert!(bp.line("c").contains(&format!(
            "folded to {n} prefixes, +{extra} tests not picked"
        )));
    }

    #[test]
    fn inexact_folds_never_add_more_tests_than_running_whole_would() {
        let (tests, picked) = nearly_full();
        let all: BTreeSet<&str> = tests.iter().map(String::as_str).collect();
        let squeezed = compress(&picked, &all);
        let spare = all.len() - picked.len();
        for cap in [1, 5, 50, spare] {
            if let Some((f, _, extra)) = fold_inexact(
                &squeezed,
                &picked,
                &all,
                MAX_FILTER_CHARS * MAX_FILTER_RUNS,
                cap,
            ) {
                assert!(extra <= cap);
                assert_eq!(extra, extra_run(&f, &all, &picked));
                assert!(extra <= spare);
            }
        }
        // A cap of one test cannot fold 160 submodules: the list does not fit.
        assert!(fold_inexact(
            &squeezed,
            &picked,
            &all,
            MAX_FILTER_CHARS * MAX_FILTER_RUNS,
            1
        )
        .is_none());
    }

    /// [`fold_inexact`] written the plain way, as it was before it was made fast: every name
    /// against every filter, and the list measured again at every step.
    fn plain_fold(
        names: &BTreeSet<String>,
        picked: &BTreeSet<String>,
        all: &BTreeSet<&str>,
        max: usize,
        max_extra: usize,
    ) -> Option<(BTreeSet<String>, usize, usize)> {
        let hit: BTreeSet<&str> = all
            .iter()
            .copied()
            .filter(|t| picked.iter().any(|n| picks(n, t)))
            .collect();
        let mut ranked: Vec<(usize, usize, String)> = hit
            .iter()
            .flat_map(|t| t.match_indices("::").map(|(i, _)| t[..i + 2].to_string()))
            .collect::<BTreeSet<String>>()
            .into_iter()
            .map(|c| {
                let extra = all
                    .iter()
                    .filter(|t| picks(&c, t) && !hit.contains(**t))
                    .count();
                (extra, c.len(), c)
            })
            .filter(|r| r.0 <= max_extra)
            .collect();
        ranked.sort();
        let mut cur = names.clone();
        let mut used: BTreeMap<String, usize> = BTreeMap::new();
        for (extra, _, c) in ranked {
            if filter_chars(&cur) <= max {
                break;
            }
            let covered: Vec<String> = cur.iter().filter(|n| n.starts_with(&c)).cloned().collect();
            let saved: usize = covered.iter().map(|n| n.len() + 1).sum();
            let others: usize = used
                .iter()
                .filter(|(u, _)| !u.starts_with(&c))
                .map(|(_, e)| *e)
                .sum();
            if used.keys().any(|u| c.starts_with(u.as_str()))
                || saved <= c.len() + 1
                || others + extra > max_extra
            {
                continue;
            }
            for n in covered {
                cur.remove(&n);
            }
            cur.insert(c.clone());
            used.retain(|u, _| !u.starts_with(&c));
            used.insert(c, extra);
        }
        let total = used.values().sum();
        (filter_chars(&cur) <= max).then_some((cur, used.len(), total))
    }

    #[test]
    fn a_fold_gives_what_the_plain_fold_gives() {
        // Nested modules of several sizes, names that are substrings of other names, and picks
        // that are whole names, module prefixes and bare parts of names.
        let mut tests = synthetic(12, 3, 9);
        tests.extend(synthetic(3, 2, 4).iter().map(|t| format!("outer::{t}")));
        tests.extend(["top_level".to_string(), "outer::lonely".to_string()]);
        let all: BTreeSet<&str> = tests.iter().map(String::as_str).collect();
        let picks_of: [BTreeSet<String>; 3] = [
            tests.iter().cloned().collect(),
            tests
                .iter()
                .enumerate()
                .filter(|(i, _)| i % 7 != 0)
                .map(|(_, t)| t.clone())
                .collect(),
            tests
                .iter()
                .enumerate()
                .filter(|(i, _)| i % 3 == 0)
                .map(|(_, t)| t.clone())
                .chain(["outer::".to_string(), "lonely".to_string()])
                .collect(),
        ];
        let (mut folded, mut refused) = (0, 0);
        for picked in &picks_of {
            for names in [picked.clone(), compress(picked, &all)] {
                let full = filter_chars(&names);
                for max in [20, full / 20, full / 5, full / 2, full - 1, full] {
                    for extra in [0, 1, 7, 40, tests.len()] {
                        let want = plain_fold(&names, picked, &all, max, extra);
                        assert_eq!(
                            fold_inexact(&names, picked, &all, max, extra),
                            want,
                            "max {max}, extra {extra}"
                        );
                        match want {
                            Some((_, n, _)) if n > 0 => folded += 1,
                            None => refused += 1,
                            _ => {}
                        }
                    }
                }
            }
        }
        // The inputs reach both ends: folds that succeed and lists that cannot fit.
        assert!(folded > 20 && refused > 20, "{folded} {refused}");
    }

    /// `shapes.rs` of the by-item tests: a struct `Cfg`, `area` naming it, and `helper` that does
    /// not.
    const SHAPES_CFG: &str = "pub struct Cfg {\n    pub a: u32,\n}\npub fn area() -> u32 {\n    let c = Cfg { a: 1 };\n    c.a\n}\nfn helper() {\n    2;\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn area_works() {\n        assert_eq!(super::area(), 1);\n    }\n}\n";

    /// A fixture whose base has `SHAPES_CFG`, and a map that adds a test running only `helper`.
    fn cfg_fixture() -> (Fx, CoverageMap) {
        let mut fx = Fx::new();
        fx.base
            .insert("crates/leaf/src/shapes.rs".into(), SHAPES_CFG.into());
        fx.files
            .insert("crates/leaf/src/shapes.rs".into(), SHAPES_CFG.into());
        let mut map = fx.map();
        let key = "crates/leaf/src/shapes.rs::helper".to_string();
        map.fn_hashes
            .insert(key.clone(), fn_hashes(SHAPES_CFG)["helper"]);
        map.insert_test(
            "leaf/other",
            "t_helper",
            &BTreeSet::from([key]),
            &BTreeSet::new(),
        );
        (fx, map)
    }

    fn pick_by_item(fx: &Fx, map: &CoverageMap, by_item: bool) -> Vec<String> {
        let changed = vec!["crates/leaf/src/shapes.rs".to_string()];
        let files: Vec<String> = fx.files.keys().cloned().collect();
        let old = |p: &str| match fx.base.get(p) {
            Some(t) => Old::Text(t.clone()),
            None => Old::Absent,
        };
        let p = select_inner(
            &fx.pkgs,
            &changed,
            &files,
            &|p| fx.files.get(p).cloned(),
            &old,
            "cargo test",
            Some(map),
            None,
            true,
            by_item,
        );
        match p {
            Pick::Some(g) => render(&g),
            Pick::All { because } => vec![format!("ALL {because}")],
        }
    }

    #[test]
    fn a_changed_struct_field_picks_only_tests_that_ran_code_naming_the_struct() {
        let (mut fx, map) = cfg_fixture();
        let edited = SHAPES_CFG.replace("pub a: u32,", "pub a: u32,\n    pub b: u32,");
        fx.edit("crates/leaf/src/shapes.rs", &edited);
        let wide = pick_by_item(&fx, &map, false);
        assert!(
            wide.contains(&"-p leaf --test other -- t_helper".to_string()),
            "{wide:?}"
        );
        let narrow = pick_by_item(&fx, &map, true);
        assert!(!narrow.iter().any(|l| l.contains("t_helper")), "{narrow:?}");
        // Zero misses: everything that ran `area` (which names `Cfg`) is still picked.
        for want in [
            "-p leaf --test own",
            "-p top --test uses",
            "-p leaf --lib -- shapes::tests::area_works",
        ] {
            assert!(narrow.contains(&want.to_string()), "{want}: {narrow:?}");
        }
        // The reason names the item.
        let Pick::Some(g) = ({
            let changed = vec!["crates/leaf/src/shapes.rs".to_string()];
            let files: Vec<String> = fx.files.keys().cloned().collect();
            let old = |p: &str| Old::Text(fx.base[p].clone());
            select_inner(
                &fx.pkgs,
                &changed,
                &files,
                &|p| fx.files.get(p).cloned(),
                &old,
                "cargo test",
                Some(&map),
                None,
                true,
                true,
            )
        }) else {
            panic!("expected a pick")
        };
        let text = format!("{g:?}");
        assert!(
            text.contains("struct Cfg") && text.contains("reach code naming it"),
            "{text}"
        );
    }

    #[test]
    fn a_changed_trait_impl_header_keeps_the_file_wide_pick() {
        let base = format!("{SHAPES_CFG}impl Default for Cfg {{\n    fn default() -> Cfg {{\n        Cfg {{ a: 0 }}\n    }}\n}}\n");
        let (mut fx, _) = cfg_fixture();
        fx.base
            .insert("crates/leaf/src/shapes.rs".into(), base.clone());
        let map = {
            let mut m = fx.map();
            let key = "crates/leaf/src/shapes.rs::helper".to_string();
            m.fn_hashes.insert(key.clone(), fn_hashes(&base)["helper"]);
            m.insert_test(
                "leaf/other",
                "t_helper",
                &BTreeSet::from([key]),
                &BTreeSet::new(),
            );
            m
        };
        fx.edit(
            "crates/leaf/src/shapes.rs",
            &base.replace("impl Default for Cfg", "// why\nimpl Default for Cfg"),
        );
        // A comment only: nothing changed.
        assert!(pick_by_item(&fx, &map, true).is_empty());
        fx.edit(
            "crates/leaf/src/shapes.rs",
            &base.replace("impl Default for Cfg", "impl Clone for Cfg"),
        );
        assert_eq!(
            pick_by_item(&fx, &map, true),
            pick_by_item(&fx, &map, false)
        );
        assert!(pick_by_item(&fx, &map, true)
            .iter()
            .any(|l| l.contains("t_helper")));
    }

    #[test]
    fn a_renamed_const_picks_tests_naming_the_old_or_the_new_name() {
        let base = SHAPES_CFG.replace("fn helper() {\n    2;", "fn helper() {\n    LIMIT;");
        let (mut fx, _) = cfg_fixture();
        let base = format!("pub const LIMIT: u32 = 1;\n{base}");
        fx.base
            .insert("crates/leaf/src/shapes.rs".into(), base.clone());
        let map = {
            let mut m = fx.map();
            let key = "crates/leaf/src/shapes.rs::helper".to_string();
            m.fn_hashes.insert(key.clone(), fn_hashes(&base)["helper"]);
            m.insert_test(
                "leaf/other",
                "t_helper",
                &BTreeSet::from([key]),
                &BTreeSet::new(),
            );
            m
        };
        // `helper` names LIMIT, `area` does not: only t_helper reaches the const.
        let new = base.replace("pub const LIMIT: u32 = 1;", "pub const CAP: u32 = 1;");
        fx.edit("crates/leaf/src/shapes.rs", &new);
        let narrow = pick_by_item(&fx, &map, true);
        assert!(narrow.iter().any(|l| l.contains("t_helper")), "{narrow:?}");
        assert!(!narrow.iter().any(|l| l.contains("t_own")), "{narrow:?}");
    }
}
