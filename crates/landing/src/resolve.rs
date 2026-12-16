// SPDX-License-Identifier: GPL-3.0-or-later

//! Known resolvers for files where every task adds a line (task 1674): the store's migration
//! list and its lock, sorted `pub mod` / `mod` blocks, and append-only text lists. A project
//! names the files under `[resolve]` in its landing definition. JSON catalogues keep using
//! [`crate::jsonunion`].
//!
//! The rules are pure ([`append_both`], [`sorted_union`]); [`resolve_known`] reads the three
//! stages of a conflicted merge from git, writes the result and stages it. A result that
//! lost a line either side added is refused ([`keeps_added`]), so the file stays conflicted.
//!
//! Order. A list that grows at the end (migrations, `migrations.lock`, append lists) keeps
//! the base's additions first and the task's after them, whichever way git calls the sides:
//! that is what the store's `migration_lock` test expects. `migrations.lock` holds one
//! hash per step, independent of position, so appending both sides' hashes in the same order
//! as the steps is the regenerated lock; the store test still checks it.

use crate::git;
use crate::jsonunion::glob_match;
use std::path::Path;

/// The files each known resolver may handle, as globs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolvers {
    /// Lists that only grow, at one point: migrations and their lock.
    pub migrations: Vec<String>,
    /// Sorted line lists (`pub mod` blocks, the integration tests' `main.rs`).
    pub sorted_lines: Vec<String>,
    /// Append-only text lists (`scripts/exit/weights.txt`).
    pub append_lines: Vec<String>,
    /// Tab-separated tables with a header line and rows sorted by their first column
    /// (`docs/exit-scripts/census.tsv`).
    pub sorted_rows: Vec<String>,
    /// Module lists that a task may replace with a list generated from the directory
    /// (`crates/daemon/src/lib.rs`): see [`generated_list`].
    pub generated_lists: Vec<String>,
}

impl Resolvers {
    pub fn is_empty(&self) -> bool {
        self.migrations.is_empty()
            && self.sorted_lines.is_empty()
            && self.append_lines.is_empty()
            && self.sorted_rows.is_empty()
            && self.generated_lists.is_empty()
    }
}

/// Which side of the conflicted merge is the base (what the task is being merged into).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaseSide {
    /// Stage 2 ("ours") is the base: a task branch merged into an integration worktree.
    Ours,
    /// Stage 3 ("theirs") is the base: the base folded into a task branch.
    Theirs,
}

fn lines(s: &str) -> Vec<&str> {
    s.split_inclusive('\n').collect()
}

/// The single insertion `side` made into `base`: (index in `base`, inserted lines).
/// `None` when the side changed or removed anything.
fn insertion<'a>(base: &[&'a str], side: &[&'a str]) -> Option<(usize, Vec<&'a str>)> {
    if side.len() < base.len() {
        return None;
    }
    let pre = base.iter().zip(side).take_while(|(a, b)| a == b).count();
    let suf = base[pre..]
        .iter()
        .rev()
        .zip(side[pre..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (pre + suf == base.len()).then(|| (pre, side[pre..side.len() - suf].to_vec()))
}

/// Both sides inserted lines at the same point of `base`: the result has `first`'s lines,
/// then `second`'s. `None` when either side did more than insert, or the points differ.
pub fn append_both(base: &str, first: &str, second: &str) -> Option<String> {
    let b = lines(base);
    let (p1, a) = insertion(&b, &lines(first))?;
    let (p2, c) = insertion(&b, &lines(second))?;
    if p1 != p2 {
        return None;
    }
    let mut r: String = b[..p1].concat();
    for (i, s) in a.iter().chain(c.iter()).enumerate() {
        r.push_str(s);
        // An inserted block that ended the file without a newline needs one before more follows.
        if i + 1 < a.len() + c.len() && !s.ends_with('\n') {
            r.push('\n');
        }
    }
    for l in &b[p1..] {
        r.push_str(l);
    }
    Some(r)
}

/// The kind of a list line: its words but the last, like `pub mod` for `pub mod x;`.
fn kind(line: &str) -> Option<String> {
    let t = line.trim();
    let mut w: Vec<&str> = t.split_whitespace().collect();
    if w.len() < 2 || t.starts_with("//") {
        return None;
    }
    w.pop();
    Some(format!(
        "{}{}",
        &line[..line.len() - line.trim_start().len()],
        w.join(" ")
    ))
}

/// Is this line an attribute (`#[path = ...]`, `#[cfg(...)]`)? It belongs to the line after it.
fn is_attr(line: &str) -> bool {
    line.trim_start().starts_with("#[")
}

/// Merge two sides that each added or removed lines of a sorted list. `ours` is kept as is;
/// each line `theirs` added goes into the run of lines of the same kind, before the first
/// line that sorts after it; each line `theirs` removed (and `ours` left alone) is dropped.
/// A line under an attribute is not part of a run, so nothing is put between an attribute and
/// its item (`#[path = "../support/mod.rs"] mod support;` above the integration tests' list).
/// `None` when a line has no run to go in, or `theirs` removed a line `ours` changed.
pub fn sorted_union(base: &str, ours: &str, theirs: &str) -> Option<String> {
    let (b, o, t) = (lines(base), lines(ours), lines(theirs));
    let added: Vec<&str> = t.iter().filter(|l| !b.contains(l)).copied().collect();
    let removed: Vec<&str> = b.iter().filter(|l| !t.contains(l)).copied().collect();
    let mut out: Vec<String> = o.iter().map(|s| s.to_string()).collect();
    let ours_added = o.iter().any(|l| !b.contains(l));
    for r in removed {
        if !o.contains(&r) {
            if ours_added {
                return None; // ours may have changed it
            }
            continue; // both sides removed it
        }
        let i = out.iter().position(|l| l == r)?;
        out.remove(i);
    }
    for a in added {
        if out.iter().any(|l| l == a) {
            continue;
        }
        let k = kind(a)?;
        let listed = |out: &[String], i: usize| {
            kind(&out[i]).as_deref() == Some(&k) && (i == 0 || !is_attr(&out[i - 1]))
        };
        let first = (0..out.len()).find(|&i| listed(&out, i))?;
        let mut end = first;
        while end < out.len() && listed(&out, end) {
            end += 1;
        }
        let at = (first..end).find(|&i| out[i].as_str() > a).unwrap_or(end);
        let line = if a.ends_with('\n') {
            a.to_string()
        } else {
            format!("{a}\n")
        };
        out.insert(at, line);
    }
    Some(out.concat())
}

/// Merge a table with a header line and rows keyed by their first tab-separated column. The
/// header must be the same on all three sides (else `None`). Rows either side added, changed
/// or removed since `base` are applied; when both changed the same key differently the
/// task's row wins (`task_ours`: stage 2 is the task), which is a regenerated row anyway.
/// The rows come out sorted by key.
pub fn sorted_rows(base: &str, ours: &str, theirs: &str, task_ours: bool) -> Option<String> {
    use std::collections::BTreeMap;
    let split = |s: &'_ str| -> Option<(String, BTreeMap<String, String>)> {
        let mut it = s.lines();
        let head = it.next()?.to_string();
        let mut m = BTreeMap::new();
        for l in it.filter(|l| !l.trim().is_empty()) {
            m.insert(l.split('\t').next()?.to_string(), l.to_string());
        }
        Some((head, m))
    };
    let (hb, b) = if base.is_empty() {
        split(ours).map(|(h, _)| (h, BTreeMap::new()))?
    } else {
        split(base)?
    };
    let (ho, o) = split(ours)?;
    let (ht, t) = split(theirs)?;
    if ho != hb || ht != hb {
        return None;
    }
    let (first, second) = if task_ours { (&t, &o) } else { (&o, &t) };
    let mut out = b.clone();
    for side in [first, second] {
        for (k, v) in side {
            if b.get(k) != Some(v) {
                out.insert(k.clone(), v.clone());
            }
        }
        for k in b.keys().filter(|k| !side.contains_key(*k)) {
            out.remove(k);
        }
    }
    let mut text = format!("{hb}\n");
    for v in out.values() {
        text.push_str(v);
        text.push('\n');
    }
    Some(text)
}

/// Every non-blank line either side added to `base` is in `merged` (the resolver's own
/// dropped-lines check; the pipeline's audit still runs after it).
pub fn keeps_added(base: &str, ours: &str, theirs: &str, merged: &str) -> bool {
    let have: std::collections::HashSet<&str> = merged.lines().collect();
    let was: std::collections::HashSet<&str> = base.lines().collect();
    ours.lines()
        .chain(theirs.lines())
        .filter(|l| !l.trim().is_empty() && !was.contains(l))
        .all(|l| have.contains(l))
}

/// The module name of a `mod x;` / `pub mod x;` line (not a comment), if it is one.
fn mod_name(line: &str) -> Option<&str> {
    let t = line.trim();
    if t.starts_with("//") {
        return None;
    }
    let t = t.strip_prefix("pub ").unwrap_or(t);
    let t = t.strip_prefix("pub(crate) ").unwrap_or(t);
    let n = t.strip_prefix("mod ")?.strip_suffix(';')?.trim();
    (!n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(n)
}

/// A list built from the directory: no module line of its own, and an `include!(` or a
/// `name!();` call in its place.
fn is_generated(text: &str) -> bool {
    !text.lines().any(|l| mod_name(l).is_some())
        && text.lines().any(|l| {
            let t = l.trim();
            !t.starts_with("//") && (t.contains("include!(") || t.ends_with("!();"))
        })
}

/// Merge a hand-kept module list with a generated one: of `ours` and `theirs` exactly one is
/// generated (see [`is_generated`]); the result is its text, provided the other side's changes
/// since `base` are only added or removed `mod` lines (no attribute above one), every added
/// module's file (`x.rs` or `x/mod.rs`, found by `exists`) is there, and every removed one's is
/// not. `None` otherwise, and when both or neither side is generated.
pub fn generated_list(
    base: &str,
    ours: &str,
    theirs: &str,
    exists: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let (generated, list) = match (is_generated(ours), is_generated(theirs)) {
        (true, false) => (ours, theirs),
        (false, true) => (theirs, ours),
        _ => return None,
    };
    let (b, l) = (lines(base), lines(list));
    let has = |n: &str| exists(&format!("{n}.rs")) || exists(&format!("{n}/mod.rs"));
    for (i, line) in l.iter().enumerate() {
        if !b.contains(line) {
            let n = mod_name(line)?;
            if i > 0 && is_attr(l[i - 1]) || !has(n) {
                return None;
            }
        }
    }
    for (i, line) in b.iter().enumerate() {
        if !l.contains(line) {
            let n = mod_name(line)?;
            if i > 0 && is_attr(b[i - 1]) || has(n) {
                return None;
            }
        }
    }
    Some(generated.to_string())
}

/// Is this file a generated module root: it includes a file generated at build time
/// (`include!(concat!(env!("OUT_DIR"), ...))`) or calls a macro named `*mods` / `*modules`
/// (`daemon_mods!();`) instead of listing `mod x;` lines?
pub fn generated_root(text: &str) -> bool {
    text.lines().map(str::trim).any(|l| {
        if l.starts_with("include!(concat!(env!(\"OUT_DIR\")") {
            return true;
        }
        l.strip_suffix("!();").is_some_and(|name| {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && (name.ends_with("mods") || name.ends_with("modules"))
        })
    })
}

/// The name in a `mod x;` or `pub mod x;` line.
pub fn module_name(line: &str) -> Option<&str> {
    let t = line.trim();
    let t = t.strip_prefix("pub ").unwrap_or(t).trim_start();
    let n = t.strip_prefix("mod ")?.strip_suffix(';')?.trim();
    (!n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then_some(n)
}

/// Has module `name` its file: `name.rs` or `name/mod.rs`? `has` answers for a path relative
/// to the root's directory.
pub fn module_file(name: &str, has: &dyn Fn(&str) -> bool) -> bool {
    has(&format!("{name}.rs")) || has(&format!("{name}/mod.rs"))
}

/// A task replaced a sorted list with a generated root while the other side only added
/// `mod x;` lines: the generated side wins when each added module has its file (`has`). `None`
/// unless exactly one side is generated and every line the other side added is such a line.
pub fn generated_side(
    base: &str,
    ours: &str,
    theirs: &str,
    has: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let (generated, other) = match (generated_root(ours), generated_root(theirs)) {
        (true, false) => (ours, theirs),
        (false, true) => (theirs, ours),
        _ => return None,
    };
    let was: std::collections::HashSet<&str> = base.lines().collect();
    other
        .lines()
        .filter(|l| !l.trim().is_empty() && !was.contains(l))
        .all(|l| module_name(l).is_some_and(|n| module_file(n, has)))
        .then(|| generated.to_string())
}

fn stage(wt: &Path, n: u8, path: &str) -> Option<String> {
    let mut cmd = git::command_in(wt);
    cmd.args(["show", &format!(":{n}:{path}")]).current_dir(wt);
    let o = crate::proc::output(&mut cmd, git::default_deadline()).ok()?;
    if !o.status.success() {
        return None;
    }
    String::from_utf8(o.stdout).ok()
}

fn matches(globs: &[String], f: &str) -> bool {
    globs.iter().any(|g| glob_match(g, f))
}

/// The module name of a `mod x;` or `pub mod x;` line.
fn mod_name(line: &str) -> Option<&str> {
    let t = line.trim();
    let t = t.strip_prefix("pub ").unwrap_or(t).trim_start();
    let n = t.strip_prefix("mod ")?.strip_suffix(';')?.trim();
    (!n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(n)
}

fn has_include(s: &str) -> bool {
    s.lines().any(|l| l.trim().ends_with("!();"))
}

/// A module root one side turned into a generated include (`daemon_mods!();`) while the other
/// side only added `mod`/`pub mod` lines: the include loads every module file on disk, so the
/// generated side is the merge when each added line names an existing `<dir>/<name>.rs` or
/// `<dir>/<name>/mod.rs` (`exists` takes a path relative to the repository root). `None` for
/// any other change, or a file not named in `sorted_lines`.
pub fn generated_root_side(
    r: &Resolvers,
    path: &str,
    base: &str,
    ours: &str,
    theirs: &str,
    exists: &dyn Fn(&str) -> bool,
) -> Option<String> {
    if !matches(&r.sorted_lines, path) {
        return None;
    }
    let (generated, other) = match (has_include(ours), has_include(theirs)) {
        (true, false) => (ours, theirs),
        (false, true) => (theirs, ours),
        _ => return None,
    };
    let b = lines(base);
    let o = lines(other);
    if !b.iter().all(|l| o.contains(l)) {
        return None;
    }
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    let at = |n: &str| {
        if dir.is_empty() {
            n.to_string()
        } else {
            format!("{dir}/{n}")
        }
    };
    for l in o.iter().filter(|l| !b.contains(l)) {
        let n = mod_name(l)?;
        if !(exists(&at(&format!("{n}.rs"))) || exists(&at(&format!("{n}/mod.rs")))) {
            return None;
        }
    }
    Some(generated.to_string())
}

/// The merged text of one conflicted file, by the resolver that names it.
pub fn merge_file(
    r: &Resolvers,
    path: &str,
    base: &str,
    ours: &str,
    theirs: &str,
    side: BaseSide,
    exists: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let (b_first, b_second) = match side {
        BaseSide::Ours => (ours, theirs),
        BaseSide::Theirs => (theirs, ours),
    };
    if matches(&r.sorted_rows, path) {
        // A row both sides changed keeps the task's: the other is regenerated, not lost.
        return sorted_rows(base, ours, theirs, side == BaseSide::Theirs);
    }
    if matches(&r.generated_lists, path) && (is_generated(ours) || is_generated(theirs)) {
        // The existence check replaces `keeps_added`: the task's `mod` line is dropped on purpose.
        return generated_list(base, ours, theirs, exists);
    }
    let merged = if matches(&r.migrations, path) || matches(&r.append_lines, path) {
        append_both(base, b_first, b_second)?
    } else if matches(&r.sorted_lines, path) {
        sorted_union(base, ours, theirs)?
    } else {
        return None;
    };
    keeps_added(base, ours, theirs, &merged).then_some(merged)
}

/// Resolve the conflicted `files` (newline-separated) a known resolver names: the result is
/// written and staged. Returns the files still conflicted.
pub fn resolve_known(wt: &Path, r: &Resolvers, files: &str, side: BaseSide) -> Vec<String> {
    let mut left = vec![];
    for f in files.lines().map(str::trim).filter(|f| !f.is_empty()) {
        let done = (|| {
            let (ours, theirs) = (stage(wt, 2, f)?, stage(wt, 3, f)?);
            let base = stage(wt, 1, f).unwrap_or_default();
            let dir = wt.join(Path::new(f).parent().unwrap_or_else(|| Path::new("")));
            let exists = |p: &str| dir.join(p).exists();
            let m = merge_file(r, f, &base, &ours, &theirs, side, &exists)?;
            std::fs::write(wt.join(f), m).ok()?;
            git::run(wt, &["add", "--", f]).ok()
        })();
        if done.is_none() {
            left.push(f.to_string());
        }
    }
    left
}

/// The prompt for a merge session: the conflicted hunks of each file and what the base
/// changed in it since the merge base. (The agent step itself runs in the daemon.)
pub fn session_prompt(wt: &Path, merge_base: &str, base_ref: &str, files: &[String]) -> String {
    let mut p = String::from(
        "Resolve the merge conflicts below. Resolve only: keep every line the base added, \
         build what you touched, and commit. Do nothing else.\n",
    );
    for f in files {
        p.push_str(&format!("\n== {f}\n"));
        let log = git::run(
            wt,
            &[
                "log",
                "--oneline",
                "-10",
                &format!("{merge_base}..{base_ref}"),
                "--",
                f,
            ],
        )
        .unwrap_or_default();
        p.push_str(&format!("base changes:\n{log}\nconflicted hunks:\n"));
        let text = std::fs::read_to_string(wt.join(f)).unwrap_or_default();
        let mut inside = false;
        for l in text.lines() {
            if l.starts_with("<<<<<<<") {
                inside = true;
            }
            if inside {
                p.push_str(l);
                p.push('\n');
            }
            if l.starts_with(">>>>>>>") {
                inside = false;
            }
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "script\tclass\n";

    fn sl() -> Resolvers {
        Resolvers {
            sorted_lines: vec!["crates/daemon/src/lib.rs".into()],
            ..Default::default()
        }
    }
    const LIB: &str = "crates/daemon/src/lib.rs";
    const BASE: &str = "mod a;\nmod b;\n";
    const GEN: &str = "daemon_mods!();\n";

    #[test]
    fn generated_root_takes_the_include_side() {
        let other = "mod a;\nmod b;\nmod fixagent;\npub mod d;\n";
        let ex =
            |p: &str| p == "crates/daemon/src/fixagent.rs" || p == "crates/daemon/src/d/mod.rs";
        assert_eq!(
            generated_root_side(&sl(), LIB, BASE, GEN, other, &ex),
            Some(GEN.into())
        );
        assert_eq!(
            generated_root_side(&sl(), LIB, BASE, other, GEN, &ex),
            Some(GEN.into())
        );
    }

    #[test]
    fn generated_root_refuses_a_mod_without_a_file() {
        let other = "mod a;\nmod b;\nmod missing;\n";
        assert_eq!(
            generated_root_side(&sl(), LIB, BASE, GEN, other, &|_| false),
            None
        );
    }

    #[test]
    fn generated_root_refuses_other_edits() {
        let all = |_: &str| true;
        let extra = "mod a;\nmod b;\nfn x() {}\n";
        assert_eq!(generated_root_side(&sl(), LIB, BASE, GEN, extra, &all), None);
        let removed = "mod a;\nmod c;\n";
        assert_eq!(generated_root_side(&sl(), LIB, BASE, GEN, removed, &all), None);
    }

    #[test]
    fn generated_root_only_for_sorted_lines() {
        let other = "mod a;\nmod b;\nmod c;\n";
        assert_eq!(
            generated_root(&Resolvers::default(), LIB, BASE, GEN, other, &|_| true),
            None
        );
    }

    #[test]
    fn generated_root_is_recognised() {
        assert!(generated_root(
            "include!(concat!(env!(\"OUT_DIR\"), \"/mods.rs\"));\n"
        ));
        assert!(generated_root("pub fn x() {}\ndaemon_mods!();\n"));
        assert!(generated_root("it_modules!();\n"));
        assert!(!generated_root("mod a;\nmod b;\n"));
        assert!(!generated_root("println!();\n"));
    }

    #[test]
    fn a_generated_root_takes_the_generated_side() {
        let base = "mod a;\nmod b;\n";
        let gen = "daemon_mods!();\n";
        let added = "mod a;\nmod b;\nmod c;\n";
        let has = |p: &str| p == "c.rs" || p == "d/mod.rs";
        assert_eq!(generated_side(base, gen, added, &has).as_deref(), Some(gen));
        assert_eq!(generated_side(base, added, gen, &has).as_deref(), Some(gen));
        let dir = "mod a;\nmod b;\nmod d;\n";
        assert_eq!(generated_side(base, gen, dir, &has).as_deref(), Some(gen));
        // A module without a file, or any other added line, is refused.
        let missing = "mod a;\nmod b;\nmod e;\n";
        assert_eq!(generated_side(base, gen, missing, &has), None);
        let other = "mod a;\nmod b;\nfn x() {}\n";
        assert_eq!(generated_side(base, gen, other, &has), None);
        // Neither or both generated: left to the resolvers.
        assert_eq!(generated_side(base, added, base, &has), None);
        assert_eq!(generated_side(base, gen, gen, &has), None);
    }

    #[test]
    fn census_rows_from_two_branches_merge_under_one_header() {
        let base = format!("{H}s1.sh\ta\ns9.sh\ta\n");
        let task = format!("{H}s1.sh\ta\ns5.sh\tb\ns9.sh\ta\n");
        let dev = format!("{H}s1.sh\ta\ns3.sh\tc\ns9.sh\ta\n");
        let want = format!("{H}s1.sh\ta\ns3.sh\tc\ns5.sh\tb\ns9.sh\ta\n");
        assert_eq!(sorted_rows(&base, &task, &dev, true), Some(want.clone()));
        assert_eq!(sorted_rows(&base, &dev, &task, false), Some(want));
    }

    #[test]
    fn the_same_census_key_keeps_one_row_the_tasks() {
        let base = H.to_string();
        let task = format!("{H}s5.sh\tmine\n");
        let dev = format!("{H}s5.sh\ttheirs\n");
        assert_eq!(
            sorted_rows(&base, &task, &dev, true),
            Some(format!("{H}s5.sh\tmine\n"))
        );
        assert_eq!(
            sorted_rows(&base, &dev, &task, false),
            Some(format!("{H}s5.sh\tmine\n"))
        );
    }

    #[test]
    fn a_changed_census_header_is_not_resolved() {
        let base = format!("{H}s1.sh\ta\n");
        let task = "script\tclass\textra\ns1.sh\ta\n".to_string();
        assert_eq!(sorted_rows(&base, &task, &base, true), None);
    }

    #[test]
    fn migrations_keep_the_base_first_and_the_branch_after() {
        let base = "const S: &[&str] = &[\n    \"a\",\n];\nfn x() {}\n";
        let branch = "const S: &[&str] = &[\n    \"a\",\n    \"mine\",\n];\nfn x() {}\n";
        let develop = "const S: &[&str] = &[\n    \"a\",\n    \"dev\",\n];\nfn x() {}\n";
        let want =
            "const S: &[&str] = &[\n    \"a\",\n    \"dev\",\n    \"mine\",\n];\nfn x() {}\n";
        let r = Resolvers {
            migrations: vec!["m.rs".into()],
            ..Default::default()
        };
        // Folding the base into the branch: stage 2 is the branch, stage 3 the base.
        assert_eq!(
            merge_file(&r, "m.rs", base, branch, develop, BaseSide::Theirs, &|_| {
                false
            })
            .as_deref(),
            Some(want)
        );
        // Merging the branch into the base: the other way round, the same result.
        assert_eq!(
            merge_file(&r, "m.rs", base, develop, branch, BaseSide::Ours, &|_| {
                false
            })
            .as_deref(),
            Some(want)
        );
    }

    #[test]
    fn lock_hashes_append_in_the_same_order() {
        let base = "# head\nh1\nh2\n";
        let r = Resolvers {
            migrations: vec!["*.lock".into()],
            ..Default::default()
        };
        let m = merge_file(
            &r,
            "x.lock",
            base,
            "# head\nh1\nh2\nmine\n",
            "# head\nh1\nh2\ndev\n",
            BaseSide::Theirs,
            &|_| false,
        );
        assert_eq!(m.as_deref(), Some("# head\nh1\nh2\ndev\nmine\n"));
    }

    #[test]
    fn a_changed_existing_line_is_not_an_append() {
        assert_eq!(append_both("a\nb\n", "a\nB\n", "a\nb\nc\n"), None);
        assert_eq!(append_both("a\nb\n", "a\n", "a\nb\nc\n"), None);
    }

    #[test]
    fn insertions_at_different_points_are_left_to_git() {
        assert_eq!(append_both("a\nb\n", "x\na\nb\n", "a\nb\ny\n"), None);
    }

    #[test]
    fn a_missing_final_newline_does_not_join_lines() {
        assert_eq!(
            append_both("a\n", "a\nx", "a\ny\n").as_deref(),
            Some("a\nx\ny\n")
        );
    }

    #[test]
    fn sorted_mod_lines_land_in_order() {
        let base = "pub mod a;\npub mod d;\n\nfn f() {}\n";
        let ours = "pub mod a;\npub mod b;\npub mod d;\n\nfn f() {}\n";
        let theirs = "pub mod a;\npub mod c;\npub mod d;\npub mod e;\n\nfn f() {}\n";
        assert_eq!(
            sorted_union(base, ours, theirs).as_deref(),
            Some("pub mod a;\npub mod b;\npub mod c;\npub mod d;\npub mod e;\n\nfn f() {}\n")
        );
    }

    #[test]
    fn a_new_mod_line_never_goes_between_an_attribute_and_its_item() {
        // The integration tests' main.rs: batch #1514 put `mod landing_owner_stop;` under the
        // `#[path]`, so `mod support;` lost it and `cargo fmt` looked for tests/it/support.rs.
        let head = "#[path = \"../support/mod.rs\"]\nmod support;\n\n";
        let base = format!("{head}mod abandoned_run;\nmod zeta;\n");
        let ours = format!("{head}mod abandoned_run;\nmod landing_node_rank;\nmod zeta;\n");
        let theirs = format!("{head}mod abandoned_run;\nmod landing_owner_stop;\nmod zeta;\n");
        assert_eq!(
            sorted_union(&base, &ours, &theirs),
            Some(format!(
                "{head}mod abandoned_run;\nmod landing_node_rank;\nmod landing_owner_stop;\nmod zeta;\n"
            ))
        );
        // And the other way round: a name that sorts before `support`.
        let theirs = format!("{head}mod aaa;\nmod abandoned_run;\nmod zeta;\n");
        assert_eq!(
            sorted_union(&base, &ours, &theirs),
            Some(format!(
                "{head}mod aaa;\nmod abandoned_run;\nmod landing_node_rank;\nmod zeta;\n"
            ))
        );
    }

    #[test]
    fn sorted_union_applies_a_removal_and_refuses_other_edits() {
        let base = "mod a;\nmod b;\n";
        assert_eq!(
            sorted_union(base, "mod a;\nmod b;\nmod c;\n", "mod a;\n").as_deref(),
            Some("mod a;\nmod c;\n")
        );
        // A new line that is not a list line has no run to go in.
        assert_eq!(
            sorted_union(
                base,
                "mod a;\nmod b;\nmod c;\n",
                "mod a;\nmod b;\nfn x() {}\n"
            ),
            None
        );
        // Theirs removed a line ours changed.
        assert_eq!(sorted_union(base, "mod a;\nmod bb;\n", "mod a;\n"), None);
    }

    #[test]
    fn a_resolution_that_drops_an_added_line_is_refused() {
        assert!(keeps_added("a\n", "a\nx\n", "a\ny\n", "a\nx\ny\n"));
        assert!(!keeps_added("a\n", "a\nx\n", "a\ny\n", "a\nx\n"));
    }

    fn files(set: &'static [&'static str]) -> impl Fn(&str) -> bool {
        move |p| set.contains(&p)
    }

    const BASE: &str = "mod a;\nmod d;\n\nfn f() {}\n";
    const GEN: &str = "include!(concat!(env!(\"OUT_DIR\"), \"/m.rs\"));\nm!();\n\nfn f() {}\n";

    #[test]
    fn a_generated_list_replaces_a_task_added_mod_line() {
        let task = "mod a;\nmod d;\nmod landing_fix_rung;\n\nfn f() {}\n";
        let ex = files(&["landing_fix_rung.rs"]);
        assert_eq!(generated_list(BASE, task, GEN, &ex).as_deref(), Some(GEN));
        assert_eq!(generated_list(BASE, GEN, task, &ex).as_deref(), Some(GEN));
        let pubb = "pub mod a;\npub mod d;\npub mod z;\n\nfn f() {}\n";
        let pbase = "pub mod a;\npub mod d;\n\nfn f() {}\n";
        assert_eq!(
            generated_list(pbase, pubb, GEN, &files(&["z.rs"])).as_deref(),
            Some(GEN)
        );
        assert_eq!(generated_list(BASE, task, GEN, &files(&[])), None);
        assert_eq!(
            generated_list(BASE, task, GEN, &files(&["landing_fix_rung/mod.rs"])).as_deref(),
            Some(GEN)
        );
    }

    #[test]
    fn a_generated_list_checks_removed_modules_and_other_edits() {
        let task = "mod a;\n\nfn f() {}\n";
        assert_eq!(
            generated_list(BASE, task, GEN, &files(&["a.rs"])).as_deref(),
            Some(GEN)
        );
        assert_eq!(
            generated_list(BASE, task, GEN, &files(&["a.rs", "d.rs"])),
            None
        );
        let cfg = "mod a;\nmod d;\n#[cfg(unix)]\nmod x;\n\nfn f() {}\n";
        assert_eq!(generated_list(BASE, cfg, GEN, &files(&["x.rs"])), None);
        let other = "mod a;\nmod d;\n\nfn g() {}\n";
        assert_eq!(generated_list(BASE, other, GEN, &files(&[])), None);
        let gen2 = "m2!();\n";
        assert_eq!(generated_list(BASE, GEN, gen2, &files(&[])), None);
    }

    #[test]
    fn neither_side_generated_falls_back_to_the_sorted_lines() {
        let r = Resolvers {
            sorted_lines: vec!["lib.rs".into()],
            generated_lists: vec!["lib.rs".into()],
            ..Default::default()
        };
        let (b, o, t) = (
            "mod a;\nmod d;\n",
            "mod a;\nmod b;\nmod d;\n",
            "mod a;\nmod c;\nmod d;\n",
        );
        assert_eq!(
            merge_file(&r, "lib.rs", b, o, t, BaseSide::Ours, &|_| false),
            Some("mod a;\nmod b;\nmod c;\nmod d;\n".into())
        );
        assert_eq!(
            merge_file(
                &r,
                "lib.rs",
                BASE,
                GEN,
                "mod a;\nmod q;\n\nfn f() {}\n",
                BaseSide::Ours,
                &|_| false
            ),
            None
        );
    }

    #[test]
    fn unnamed_files_are_not_resolved() {
        let r = Resolvers::default();
        assert_eq!(
            merge_file(&r, "f", "a\n", "a\nx\n", "a\ny\n", BaseSide::Ours, &|_| {
                false
            }),
            None
        );
    }
}
