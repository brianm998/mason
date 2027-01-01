// SPDX-License-Identifier: GPL-3.0-or-later

//! A measured coverage map of the exit scripts, and the selection made from it (decisions 1657
//! and 1658).
//!
//! `scripts/select-exit-scripts.sh` used to pick a script when its text held a changed module's
//! name as a word: `daemon.rs` picked 144 of 906 scripts, six of which really run it. This
//! replaces the words with measurements. A job builds the workspace with `-C instrument-coverage`,
//! runs each exit script with its own profile directory, and keeps per script the functions and
//! files it executed, and (on Linux, under `strace`) the repository files it opened. A change
//! then selects the scripts the map says executed a changed function, or any line of a changed
//! file where the hunk is outside the functions the map knows, or read a changed file. What the
//! map does not know runs.
//!
//! This file holds the map, the selection (pure: a map, a diff and texts in, a list out), the
//! job that makes the map and the daemon's background pass that asks for it. The selection is
//! decided here, by the daemon, and handed to the runner as a file (`.mason/exit-selection.txt`
//! in a snapshot, `MASON_EXIT_SELECTION_FILE` for a local run): a remote run cannot read the map.

use crate::affected::fn_spans;
use crate::covmap::{fn_key, hash_text, key_file, key_name};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A map older than this is not used (seconds).
pub const MAX_AGE_SECS: u64 = 7 * 24 * 3600;

/// The selection file a snapshot carries, next to `.mason/changed-files.txt`.
pub const SELECTION_FILE: &str = ".mason/exit-selection.txt";

/// The variable that names the selection file of a local run.
pub const SELECTION_ENV: &str = "MASON_EXIT_SELECTION_FILE";

// ---- the map -------------------------------------------------------------------------------

/// What one exit script was measured to do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    /// [`script_hash`] of the script's text when it was measured.
    pub hash: u64,
    /// The functions it executed, as `path::fn` keys ([`fn_key`]).
    pub fns: BTreeSet<String>,
    /// The repository files holding any function it executed.
    pub files: BTreeSet<String>,
    /// The repository files it opened (traced; empty when the map was made without tracing).
    pub reads: BTreeSet<String>,
    /// The commit the entry is known to describe: where it was measured, moved forward to the
    /// tip of a later rebuild that found nothing it depends on changed. Empty (an older map
    /// file): the map's own commit.
    pub commit: String,
    /// Unix seconds it was measured (not when it was last found unchanged). It is what ages an
    /// entry out ([`MAX_AGE_SECS`]); 0 (an older map file): the map's `made_at`.
    pub at: u64,
    /// Seconds the measured run took (traced, so well over the script's plain weight); 0 unknown.
    pub secs: u64,
}

/// A script a rebuild tried and could not measure (it ran over its limit, or exited red under
/// measurement). It is not in the map, so it runs in every selection; this says why, so it can be
/// listed, and so a rebuild does not spend its runner time on it again at once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Skip {
    /// [`script_hash`] of the text that was tried.
    pub hash: u64,
    /// Unix seconds of the try.
    pub at: u64,
    /// Seconds the try took.
    pub secs: u64,
    /// `over 900 s`, `exited 1: ...`.
    pub why: String,
}

impl Skip {
    /// Does it say the script is too slow to measure (rather than red)?
    pub fn over_limit(&self) -> bool {
        self.why.starts_with("over ")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExitMap {
    /// The commit the map stands at: the tip of the rebuild that made it, or, while a rebuild has
    /// left entries that it could not re-measure after a change, the commit the map stood at
    /// before (so the files that changed since count as moved for every entry; decision 1763).
    pub commit: String,
    /// Unix seconds of the rebuild that made it (the last pass that found it complete or added
    /// to it). Individual entries age by their own [`Entry::at`].
    pub made_at: u64,
    /// Were the files each script opened traced (`strace`, Linux)? When not, a changed file of a
    /// kind that is not Rust source cannot be answered and selects every script.
    pub traced: bool,
    /// Script path (`scripts/exit/s08.sh`) -> what it did.
    pub scripts: BTreeMap<String, Entry>,
    /// Scripts a rebuild could not measure, with the reason (decision 1763).
    pub skipped: BTreeMap<String, Skip>,
}

impl ExitMap {
    pub fn encode(&self) -> String {
        let mut s = format!(
            "commit={}\nmade_at={}\ntraced={}\n",
            self.commit,
            self.made_at,
            u8::from(self.traced)
        );
        for (p, e) in &self.scripts {
            s.push_str(&format!(
                "script {p} {} {} {} {}\n",
                e.hash,
                if e.commit.is_empty() { "-" } else { &e.commit },
                e.at,
                e.secs
            ));
            for (tag, set) in [("fns", &e.fns), ("files", &e.files), ("reads", &e.reads)] {
                if !set.is_empty() {
                    let v: Vec<&str> = set.iter().map(String::as_str).collect();
                    s.push_str(&format!("{tag} {p} {}\n", v.join(" ")));
                }
            }
        }
        for (p, k) in &self.skipped {
            s.push_str(&format!(
                "skipped {p} {} {} {} {}\n",
                k.hash,
                k.at,
                k.secs,
                k.why.replace('\n', " ")
            ));
        }
        s
    }

    pub fn decode(text: &str) -> Option<ExitMap> {
        let mut m = ExitMap::default();
        let mut seen = 0;
        for line in text.lines() {
            if let Some(r) = line.strip_prefix("script ") {
                let mut w = r.split_whitespace();
                let p = w.next()?.to_string();
                let e = m.scripts.entry(p).or_default();
                e.hash = w.next()?.parse().ok()?;
                // The commit, the time and the seconds are absent in a map made before
                // decision 1763: they then are the map's own.
                if let Some(c) = w.next() {
                    e.commit = if c == "-" {
                        String::new()
                    } else {
                        c.to_string()
                    };
                    e.at = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    e.secs = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                }
            } else if let Some(r) = line.strip_prefix("skipped ") {
                let mut w = r.splitn(5, ' ');
                let p = w.next()?.to_string();
                let k = Skip {
                    hash: w.next()?.parse().ok()?,
                    at: w.next()?.parse().ok()?,
                    secs: w.next()?.parse().ok()?,
                    why: w.next().unwrap_or("").to_string(),
                };
                m.skipped.insert(p, k);
            } else if let Some((tag, r)) = ["fns ", "files ", "reads "]
                .iter()
                .find_map(|t| line.strip_prefix(t).map(|r| (*t, r)))
            {
                let mut w = r.split_whitespace();
                let e = m.scripts.get_mut(w.next()?)?;
                let set: BTreeSet<String> = w.map(String::from).collect();
                match tag {
                    "fns " => e.fns = set,
                    "files " => e.files = set,
                    _ => e.reads = set,
                }
            } else if let Some((k, v)) = line.split_once('=') {
                match k {
                    "commit" => m.commit = v.into(),
                    "made_at" => m.made_at = v.parse().ok()?,
                    "traced" => m.traced = v == "1",
                    _ => continue,
                }
                seen += 1;
            }
        }
        if seen < 3 || m.commit.is_empty() {
            return None;
        }
        let (commit, made_at) = (m.commit.clone(), m.made_at);
        for e in m.scripts.values_mut() {
            if e.commit.is_empty() {
                e.commit = commit.clone();
            }
            if e.at == 0 {
                e.at = made_at;
            }
        }
        Some(m)
    }

    /// Unix seconds of the oldest measurement the map still holds (`None`: no entry).
    pub fn oldest_at(&self) -> Option<u64> {
        self.scripts.values().map(|e| e.at).min()
    }

    /// Does any script's function set name `key`?
    pub fn knows_fn(&self, key: &str) -> bool {
        self.scripts.values().any(|e| e.fns.contains(key))
    }

    /// Does any script's set name `file` (a function of it was executed)?
    pub fn knows_file(&self, file: &str) -> bool {
        self.scripts.values().any(|e| e.files.contains(file))
    }
}

/// Where the daemon keeps the map, set once at start. `None`: no map is ever used.
static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

pub fn dir() -> Option<&'static Path> {
    DIR.get().map(PathBuf::as_path)
}

pub fn file_in(dir: &Path) -> PathBuf {
    dir.join("exitcov.kv")
}

/// The map file's usable contents now: present, readable and not older than [`MAX_AGE_SECS`].
pub fn load_fresh(now_secs: u64) -> Option<ExitMap> {
    let text = std::fs::read_to_string(file_in(DIR.get()?)).ok()?;
    fresh(ExitMap::decode(&text)?, now_secs)
}

/// `m` as a selection may use it: `None` when the map as a whole is older than
/// [`MAX_AGE_SECS`]; and without the entries measured longer ago than that (they are carried from
/// rebuild to rebuild while nothing they depend on changes, but a carried entry does not stay
/// good for ever). A script left without an entry is "not in the map", so it runs.
pub fn fresh(mut m: ExitMap, now_secs: u64) -> Option<ExitMap> {
    if now_secs.saturating_sub(m.made_at) > MAX_AGE_SECS {
        return None;
    }
    m.scripts
        .retain(|_, e| now_secs.saturating_sub(e.at) <= MAX_AGE_SECS);
    Some(m)
}

/// The text of a shell script without what cannot change what it does: whole-line comments (the
/// `#!` line stays), blank lines and trailing blanks. A line inside a here-document is text, not a
/// comment, and stays as it is.
pub fn strip_comments(text: &str) -> String {
    let mut out = String::new();
    let mut here: Option<(String, bool)> = None;
    for line in text.lines() {
        if let Some((tag, dash)) = &here {
            let t = if *dash {
                line.trim_start_matches('\t')
            } else {
                line
            };
            let end = t == tag;
            out.push_str(line.trim_end());
            out.push('\n');
            if end {
                here = None;
            }
            continue;
        }
        let t = line.trim();
        if t.is_empty() || (t.starts_with('#') && !t.starts_with("#!")) {
            continue;
        }
        out.push_str(line.trim_end());
        out.push('\n');
        here = heredoc_tag(line);
    }
    out
}

/// The delimiter of a here-document that `line` opens: (word, `<<-`).
fn heredoc_tag(line: &str) -> Option<(String, bool)> {
    let mut rest = line;
    while let Some(i) = rest.find("<<") {
        let after = &rest[i + 2..];
        if let Some(more) = after.strip_prefix('<') {
            // A here-string.
            rest = more;
            continue;
        }
        let (dash, after) = match after.strip_prefix('-') {
            Some(a) => (true, a),
            None => (false, after),
        };
        let after = after.trim_start();
        let after = after.strip_prefix(['\'', '"']).unwrap_or(after);
        let word: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if word
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        {
            return Some((word, dash));
        }
        rest = &rest[i + 2..];
    }
    None
}

/// The hash a script is known by in the map: of its text without comments.
pub fn script_hash(text: &str) -> u64 {
    hash_text(&strip_comments(text))
}

/// Is `p` an exit script the pipeline runs: `scripts/exit/<name>.sh`, not `-real` or `-manual`?
pub fn is_runnable(p: &str) -> bool {
    p.starts_with("scripts/exit/")
        && p.ends_with(".sh")
        && p.matches('/').count() == 2
        && !p.ends_with("-real.sh")
        && !p.ends_with("-manual.sh")
}

// ---- the diff ------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Added,
    Modified,
    Deleted,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    pub removed: Vec<String>,
    pub added: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub status: Status,
    /// Empty for a binary file or a mode change: nothing says what in it changed.
    pub hunks: Vec<Hunk>,
}

fn range(w: &str) -> Option<(u32, u32)> {
    let w = &w[1..];
    let (a, n) = w.split_once(',').unwrap_or((w, "1"));
    Some((a.parse().ok()?, n.parse().ok()?))
}

/// The files of a `git diff -U0 --no-renames` text, with their hunks.
pub fn parse_diff(diff: &str) -> Vec<FileDiff> {
    let mut out: Vec<FileDiff> = vec![];
    for l in diff.lines() {
        if let Some(r) = l.strip_prefix("diff --git a/") {
            // `a/X b/X` (no renames): X is the first half.
            let n = (r.len().saturating_sub(3)) / 2;
            let path = r.get(..n).unwrap_or(r).to_string();
            out.push(FileDiff {
                path,
                status: Status::Modified,
                hunks: vec![],
            });
        } else if let Some(f) = out.last_mut() {
            if l.starts_with("new file mode") {
                f.status = Status::Added;
            } else if l.starts_with("deleted file mode") {
                f.status = Status::Deleted;
            } else if let Some(r) = l.strip_prefix("@@ ") {
                let mut w = r.split_whitespace();
                let (Some(o), Some(n)) = (w.next(), w.next()) else {
                    continue;
                };
                let (Some((old_start, old_len)), Some((new_start, new_len))) = (range(o), range(n))
                else {
                    continue;
                };
                f.hunks.push(Hunk {
                    old_start,
                    old_len,
                    new_start,
                    new_len,
                    ..Hunk::default()
                });
            } else if l.starts_with("--- ") || l.starts_with("+++ ") {
                continue;
            } else if let Some(h) = f.hunks.last_mut() {
                if let Some(t) = l.strip_prefix('+') {
                    h.added.push(t.to_string());
                } else if let Some(t) = l.strip_prefix('-') {
                    h.removed.push(t.to_string());
                }
            }
        }
    }
    out
}

fn is_decl(t: &str) -> bool {
    let t = t.strip_prefix("pub").map_or(t, |r| {
        let r = r.trim_start();
        if r.starts_with('(') {
            r.find(')').map_or(r, |i| r[i + 1..].trim_start())
        } else {
            r
        }
    });
    (t.starts_with("mod ") || t.starts_with("use ")) && t.ends_with(';')
}

fn is_attr(t: &str) -> bool {
    ["#[cfg(", "#[path", "#[allow(", "#[macro_use"]
        .iter()
        .any(|p| t.starts_with(p))
}

/// A hunk of comments and blank lines only: nothing that runs changed.
pub fn trivial_hunk(h: &Hunk) -> bool {
    h.added
        .iter()
        .chain(h.removed.iter())
        .map(|l| l.trim())
        .all(|t| t.is_empty() || t.starts_with("//"))
}

/// A hunk that is not [`trivial_hunk`] only because of `mod`/`use` lines (and the attributes
/// that belong to them): the map cannot follow what an import does (decision 2335).
pub fn decl_hunk(h: &Hunk) -> bool {
    let lines = || h.added.iter().chain(h.removed.iter()).map(|l| l.trim());
    let decl = lines().any(is_decl);
    decl && lines().all(|t| t.is_empty() || t.starts_with("//") || is_decl(t) || is_attr(t))
}

/// Does a hunk add or remove a `mod`/`use` line?
fn has_decl(h: &Hunk) -> bool {
    h.added
        .iter()
        .chain(h.removed.iter())
        .any(|l| is_decl(l.trim()))
}

/// Pick every script whose entry touches or reads a file of the crate `path` is in, or of a crate
/// that depends on it.
fn pick_reaching(map: &ExitMap, c: &Ctx, path: &str, picked: &mut BTreeMap<String, String>) {
    let Some(dir) = crate_dir(path) else {
        return;
    };
    let dirs = reaches(&dir, c.tracked, c.read);
    for (s, e) in &map.scripts {
        let hit = e
            .files
            .iter()
            .chain(e.reads.iter())
            .any(|f| crate_dir(f).is_some_and(|x| dirs.contains(&x)));
        if hit {
            picked
                .entry(s.clone())
                .or_insert_with(|| format!("`{path}` changed"));
        }
    }
}

// ---- the selection -------------------------------------------------------------------------

/// What a selection needs besides the map.
pub struct Ctx<'a> {
    /// `None`: no usable map.
    pub map: Option<&'a ExitMap>,
    /// Every runnable script now -> [`script_hash`] of its text.
    pub scripts: &'a BTreeMap<String, u64>,
    pub diffs: &'a [FileDiff],
    /// Files that changed between the map's commit and the diff's base: their entries in the map
    /// are of an older text, so a hunk in one is answered by the file, not by its functions.
    /// `None` when that is not known: every file is.
    pub moved: Option<&'a BTreeSet<String>>,
    /// Every tracked path (the manifests are read from these).
    pub tracked: &'a [String],
    /// A file's text, on the new side (`true`) or the old.
    pub read: &'a dyn Fn(&str, bool) -> Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// Set: every script runs, and why.
    pub all: Option<String>,
    /// Script -> why it was picked (the first reason found).
    pub picked: BTreeMap<String, String>,
    /// Runnable scripts in the tree.
    pub total: usize,
    /// How many were picked only because the map does not hold them (new, edited or never
    /// measured).
    pub unmeasured: usize,
}

impl Selection {
    /// The scripts that run, sorted.
    pub fn scripts(&self, every: &BTreeSet<String>) -> Vec<String> {
        if self.all.is_some() {
            every.iter().cloned().collect()
        } else {
            self.picked.keys().cloned().collect()
        }
    }

    /// The file handed to the runner: comment lines saying why, then `all`, or one script per line.
    /// The runner keeps this order and a budget cuts the end, so the change's own scripts (new,
    /// edited) come first (#3879).
    pub fn render(&self) -> String {
        let mut s = format!("# {}\n", self.summary());
        match &self.all {
            Some(_) => s.push_str("all\n"),
            None => {
                for (p, why) in &self.picked {
                    s.push_str(&format!("# {p}: {why}\n"));
                }
                let mut order: Vec<(&String, &String)> = self.picked.iter().collect();
                // A stable sort: name order within the own scripts and within the rest.
                order
                    .sort_by_key(|(_, why)| !matches!(why.as_str(), "new" | "edited" | "your own"));
                for (p, _) in order {
                    s.push_str(p);
                    s.push('\n');
                }
            }
        }
        s
    }

    /// One line for logs and the runner's output.
    pub fn summary(&self) -> String {
        match &self.all {
            Some(why) => format!("exit-scripts: {why}; running all {}", self.total),
            None => format!(
                "exit-scripts: {} of {} scripts selected by the coverage map ({} not in the map)",
                self.picked.len(),
                self.total,
                self.unmeasured
            ),
        }
    }
}

fn is_build_input(p: &str) -> bool {
    let file = p.rsplit('/').next().unwrap_or(p);
    file == "Cargo.toml"
        || file == "Cargo.lock"
        || file == "build.rs"
        || (file.starts_with("rust-toolchain") && !p.contains('/'))
        || p.starts_with(".cargo/")
}

/// Does a change to this build input reach everything? The root ones do.
fn is_root_build_input(p: &str) -> bool {
    !p.contains('/') && is_build_input(p) || p.starts_with(".cargo/")
}

/// `crates/<dir>/...` -> `crates/<dir>`.
fn crate_dir(p: &str) -> Option<String> {
    let mut it = p.splitn(3, '/');
    match (it.next(), it.next(), it.next()) {
        (Some("crates"), Some(d), Some(_)) => Some(format!("crates/{d}")),
        _ => None,
    }
}

/// The crate directories a change to crate `dir` reaches: itself and every crate that depends on it,
/// read from the manifests' dependency tables.
pub fn reaches(
    dir: &str,
    tracked: &[String],
    read: &dyn Fn(&str, bool) -> Option<String>,
) -> BTreeSet<String> {
    let mut name_of: BTreeMap<String, String> = BTreeMap::new();
    let mut deps_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in tracked.iter().filter(|t| {
        t.starts_with("crates/") && t.ends_with("/Cargo.toml") && t.matches('/').count() == 2
    }) {
        let d = t.trim_end_matches("/Cargo.toml").to_string();
        let text = read(t, true).unwrap_or_default();
        let mut section = String::new();
        let mut deps = vec![];
        for l in text.lines() {
            let l = l.trim();
            if let Some(s) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = s.to_string();
            } else if section == "package" {
                if let Some(v) = l.strip_prefix("name") {
                    if let Some(n) = v.trim_start().strip_prefix('=') {
                        name_of.insert(d.clone(), n.trim().trim_matches('"').to_string());
                    }
                }
            } else if section.ends_with("dependencies") {
                if let Some(n) = l.split(['=', '.', ' ']).next().filter(|n| !n.is_empty()) {
                    deps.push(n.to_string());
                }
            }
        }
        deps_of.insert(d, deps);
    }
    let by_name: BTreeMap<&str, &str> = name_of
        .iter()
        .map(|(d, n)| (n.as_str(), d.as_str()))
        .collect();
    let mut out: BTreeSet<String> = BTreeSet::from([dir.to_string()]);
    loop {
        let before = out.len();
        for (d, deps) in &deps_of {
            if deps
                .iter()
                .any(|n| by_name.get(n.as_str()).is_some_and(|x| out.contains(*x)))
            {
                out.insert(d.clone());
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

/// The scripts the map says touched a path: ran a function of it, or opened it.
fn touching<'a>(map: &'a ExitMap, path: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    map.scripts
        .iter()
        .filter(move |(_, e)| e.files.contains(path) || e.reads.contains(path))
        .map(|(p, _)| p.as_str())
}

/// The functions holding every line of `lines` in Rust `text` (enclosing ones too); `None` when
/// a line is outside any function or `lines` is empty.
fn fns_holding(text: &str, lines: &BTreeSet<u32>) -> Option<BTreeSet<String>> {
    if lines.is_empty() {
        return None;
    }
    let spans = fn_spans(text);
    let mut names = BTreeSet::new();
    for l in lines {
        let here: Vec<&str> = spans
            .iter()
            .filter(|(_, a, z)| a <= l && l <= z)
            .map(|(n, _, _)| n.as_str())
            .collect();
        if here.is_empty() {
            return None;
        }
        names.extend(here.into_iter().map(String::from));
    }
    Some(names)
}

/// The keys of the functions a non-trivial hunk touches, in the new text and the old: `None` when
/// a changed line is outside any function.
fn hunk_keys(
    path: &str,
    h: &Hunk,
    new_text: Option<&str>,
    old_text: Option<&str>,
) -> Option<BTreeSet<String>> {
    let mut keys = BTreeSet::new();
    let mut side = |text: Option<&str>, start: u32, len: u32| -> Option<()> {
        if len == 0 {
            return Some(());
        }
        let lines: BTreeSet<u32> = (start..start + len).collect();
        for n in fns_holding(text?, &lines)? {
            keys.insert(fn_key(path, &n));
        }
        Some(())
    };
    side(new_text, h.new_start, h.new_len)?;
    side(old_text, h.old_start, h.old_len)?;
    (!keys.is_empty()).then_some(keys)
}

/// Pick the scripts to run (rules of decision 1658). Never guesses from names: a script is picked
/// by the diff's plain facts (new, or its text changed) or by the map, and one the map does not
/// hold runs.
pub fn select(c: &Ctx) -> Selection {
    let mut sel = Selection {
        total: c.scripts.len(),
        ..Selection::default()
    };
    let Some(map) = c.map else {
        sel.all = Some("no coverage map yet".into());
        return sel;
    };
    let mut picked: BTreeMap<String, String> = BTreeMap::new();
    // Rule 1: a script that is new or whose text changed apart from comments; and (rule 6) one the
    // map holds no measurement of this text for.
    for d in c.diffs.iter().filter(|d| is_runnable(&d.path)) {
        if !c.scripts.contains_key(&d.path) {
            continue; // deleted: nothing to run
        }
        let why = match d.status {
            Status::Added => Some("new"),
            Status::Deleted => None,
            Status::Modified => {
                let old = (c.read)(&d.path, false).map(|t| script_hash(&t));
                (old != c.scripts.get(&d.path).copied()).then_some("edited")
            }
        };
        if let Some(why) = why {
            picked.insert(d.path.clone(), why.into());
        }
    }
    for (p, h) in c.scripts {
        let why = match map.scripts.get(p) {
            Some(e) if e.hash == *h => continue,
            Some(_) => "text changed since the map",
            None => "not in the map",
        };
        sel.unmeasured += 1;
        picked.entry(p.clone()).or_insert_with(|| why.into());
    }
    let mut all: Option<String> = None;
    for d in c.diffs {
        if d.path.starts_with("scripts/exit/") && d.path.ends_with(".sh") {
            // The script itself was picked above. Scripts that opened it (a guard reading every
            // exit script) run too; for a new file, those that enumerate its directory.
            if d.status == Status::Added {
                for s in dir_readers(map, &d.path) {
                    picked
                        .entry(s.to_string())
                        .or_insert_with(|| "reads every file in scripts/exit/".to_string());
                }
            } else {
                for s in touching_reads(map, &d.path) {
                    picked
                        .entry(s.to_string())
                        .or_insert_with(|| format!("read {}", d.path));
                }
            }
            continue;
        }
        if is_runnable(&d.path) {
            continue;
        }
        // A file the script opened (measured, not matched against text).
        for s in touching_reads(map, &d.path) {
            picked
                .entry(s.to_string())
                .or_insert_with(|| format!("read {}", d.path));
        }
        if is_root_build_input(&d.path) {
            all = Some(format!("`{}` changed", d.path));
            break;
        }
        if is_build_input(&d.path) {
            pick_reaching(map, c, &d.path, &mut picked);
            continue;
        }
        if !d.path.ends_with(".rs") {
            if !map.traced && !map.scripts.is_empty() {
                all = Some(format!(
                    "`{}` changed and the map did not trace the files scripts open",
                    d.path
                ));
                break;
            }
            continue;
        }
        match d.status {
            // A new source file of a crate: every script that touches that crate or one that
            // depends on it (decision 2335, superseding rule 4).
            Status::Added => pick_reaching(map, c, &d.path, &mut picked),
            Status::Deleted => {
                for s in touching(map, &d.path) {
                    picked
                        .entry(s.to_string())
                        .or_insert_with(|| format!("ran {}, now deleted", d.path));
                }
            }
            Status::Modified => {
                let hunks: Vec<&Hunk> = d
                    .hunks
                    .iter()
                    .filter(|h| !trivial_hunk(h) && !decl_hunk(h))
                    .collect();
                if d.hunks.is_empty() {
                    // No hunks to read (a mode change): nothing in the text changed.
                    continue;
                }
                if d.hunks.iter().any(has_decl) {
                    pick_reaching(map, c, &d.path, &mut picked);
                }
                if hunks.is_empty() {
                    continue;
                }
                let new_text = (c.read)(&d.path, true);
                let old_text = (c.read)(&d.path, false);
                let stale = c.moved.is_none_or(|m| m.contains(&d.path));
                let mut keys: BTreeSet<String> = BTreeSet::new();
                let mut by_file = stale;
                if !by_file {
                    for h in &hunks {
                        match hunk_keys(&d.path, h, new_text.as_deref(), old_text.as_deref()) {
                            Some(k) if k.iter().all(|k| map.knows_fn(k)) => keys.extend(k),
                            _ => by_file = true,
                        }
                    }
                }
                if by_file {
                    // Rule 2: a hunk the map's functions do not answer: every script that
                    // executed any line of the file.
                    for s in touching_files(map, &d.path) {
                        picked
                            .entry(s.to_string())
                            .or_insert_with(|| format!("ran {}", d.path));
                    }
                } else {
                    for (s, e) in &map.scripts {
                        if let Some(k) = keys.iter().find(|k| e.fns.contains(*k)) {
                            picked
                                .entry(s.clone())
                                .or_insert_with(|| format!("ran {k}"));
                        }
                    }
                }
            }
        }
    }
    match all {
        Some(why) => {
            sel.all = Some(why);
            sel.picked = BTreeMap::new();
        }
        None => {
            // A script the map holds that this tree no longer has has nothing to run.
            picked.retain(|p, _| c.scripts.contains_key(p));
            sel.picked = picked;
        }
    }
    sel
}

fn touching_reads<'a>(map: &'a ExitMap, path: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    map.scripts
        .iter()
        .filter(move |(_, e)| e.reads.contains(path))
        .map(|(p, _)| p.as_str())
}

/// The scripts that opened at least two files of `path`'s directory and at least half as many as
/// the map holds scripts: they enumerate the directory, so a new file there is read by them.
fn dir_readers<'a>(map: &'a ExitMap, path: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    let total = map.scripts.len();
    map.scripts
        .iter()
        .filter(move |(_, e)| {
            let n = e
                .reads
                .iter()
                .filter(|r| r.rsplit_once('/').is_some_and(|(d, _)| d == dir))
                .count();
            n >= 2 && n * 2 >= total
        })
        .map(|(p, _)| p.as_str())
}

fn touching_files<'a>(map: &'a ExitMap, path: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    map.scripts
        .iter()
        .filter(move |(_, e)| e.files.contains(path))
        .map(|(p, _)| p.as_str())
}

// ---- entries older than the change's base ----------------------------------------------------
//
// An entry lists what its script ran at the commit it stands at. After a change to a function it
// lists, the script may run functions the entry does not list, so [`select`] alone would miss a
// later change to one of those (decision 3471).

/// How a pick made for such an entry starts its reason. The landing tier takes these last.
pub const NEWLY: &str = "may newly call changed code";

/// One change of a Rust file between two commits, as far as calls go: the functions it touches
/// and the added lines outside any function.
struct Touched {
    path: String,
    keys: BTreeSet<String>,
    outside: String,
}

fn touched(d: &FileDiff, new_text: &str, old_text: &str) -> Touched {
    let new = fn_spans(new_text);
    let old = fn_spans(old_text);
    let lines: Vec<&str> = new_text.lines().collect();
    let mut t = Touched {
        path: d.path.clone(),
        keys: BTreeSet::new(),
        outside: String::new(),
    };
    for h in d.hunks.iter().filter(|h| !trivial_hunk(h)) {
        for (spans, start, len) in [
            (&new, h.new_start, h.new_len),
            (&old, h.old_start, h.old_len),
        ] {
            for (n, a, z) in spans.iter() {
                if len > 0 && *a < start + len && start <= *z {
                    t.keys.insert(fn_key(&d.path, n));
                }
            }
        }
        for l in h.new_start..h.new_start + h.new_len {
            if !new.iter().any(|(_, a, z)| *a <= l && l <= *z) {
                if let Some(text) = lines.get((l as usize).saturating_sub(1)) {
                    t.outside.push_str(text);
                    t.outside.push('\n');
                }
            }
        }
    }
    t
}

/// The identifiers and punctuation of Rust source with their lines; comments, strings and char
/// literals are left out. `::` is one token.
fn tokens(text: &str) -> Vec<(String, u32)> {
    let b: Vec<char> = text.chars().collect();
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = vec![];
    let (mut i, mut line) = (0usize, 1u32);
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied();
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c.is_whitespace() {
            i += 1;
        } else if c == '/' && next == Some('/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            i += 2;
            while i < b.len() && !(b[i] == '*' && b.get(i + 1) == Some(&'/')) {
                line += u32::from(b[i] == '\n');
                i += 1;
            }
            i += 2;
        } else if c == 'r' && matches!(next, Some('"' | '#')) {
            let mut j = i + 1;
            while b.get(j) == Some(&'#') {
                j += 1;
            }
            let hashes = j - i - 1;
            if b.get(j) != Some(&'"') {
                // A raw identifier.
                i = j;
                continue;
            }
            j += 1;
            while j < b.len() && !(b[j] == '"' && (1..=hashes).all(|k| b.get(j + k) == Some(&'#')))
            {
                line += u32::from(b[j] == '\n');
                j += 1;
            }
            i = j + 1 + hashes;
        } else if c == '"' {
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' {
                    i += 1;
                }
                line += u32::from(b.get(i) == Some(&'\n'));
                i += 1;
            }
            i += 1;
        } else if c == '\'' && next == Some('\\') {
            i += 3;
            while i < b.len() && b[i] != '\'' {
                i += 1;
            }
            i += 1;
        } else if c == '\'' && b.get(i + 2) == Some(&'\'') {
            i += 3;
        } else if ident(c) {
            let a = i;
            while i < b.len() && ident(b[i]) {
                i += 1;
            }
            out.push((b[a..i].iter().collect(), line));
        } else if c == ':' && next == Some(':') {
            out.push(("::".to_string(), line));
            i += 2;
        } else {
            out.push((c.to_string(), line));
            i += 1;
        }
    }
    out
}

/// The `impl` blocks of a file's tokens: (first line, last line, type, is a trait's).
fn impl_blocks(toks: &[(String, u32)]) -> Vec<(u32, u32, String, bool)> {
    let mut out = vec![];
    for (i, (t, line)) in toks.iter().enumerate() {
        let starts = i == 0
            || matches!(
                toks[i - 1].0.as_str(),
                "}" | ";" | "{" | "]" | "unsafe" | "pub"
            );
        if t != "impl" || !starts {
            continue;
        }
        let (mut j, mut angle, mut name, mut of_trait, mut naming) =
            (i + 1, 0i32, String::new(), false, true);
        while j < toks.len() && !(angle <= 0 && toks[j].0 == "{") {
            match toks[j].0.as_str() {
                "<" => angle += 1,
                ">" if toks[j - 1].0 != "-" => angle -= 1,
                "for" if angle <= 0 => {
                    of_trait = true;
                    name.clear();
                }
                "where" if angle <= 0 => naming = false,
                w if angle <= 0 && naming && w.starts_with(|c: char| c.is_alphabetic()) => {
                    name = w.to_string();
                }
                _ => {}
            }
            j += 1;
        }
        let mut depth = 0i32;
        let mut end = *line;
        for (w, l) in toks.iter().skip(j) {
            end = *l;
            match w.as_str() {
                "{" => depth += 1,
                "}" => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        out.push((*line, end, name, of_trait));
    }
    out
}

/// Every function of the tree's crates, by name and by the `impl` it is in.
#[derive(Default)]
struct Calls {
    by_name: BTreeMap<String, BTreeSet<String>>,
    /// (type, function name) -> keys.
    by_type: BTreeMap<(String, String), BTreeSet<String>>,
    /// Type -> the functions of its trait impls: called through the trait, not by name.
    trait_fns: BTreeMap<String, BTreeSet<String>>,
    types: BTreeSet<String>,
    /// Callee key -> caller keys.
    callers: BTreeMap<String, BTreeSet<String>>,
}

impl Calls {
    fn build(files: &BTreeMap<String, String>) -> Calls {
        let mut c = Calls::default();
        // (key, the file's index, first line, last line, the impl's type).
        let mut defs: Vec<(String, usize, u32, u32, Option<String>)> = vec![];
        let mut all = vec![];
        for (n, (path, text)) in files.iter().enumerate() {
            let toks = tokens(text);
            for w in toks.windows(2) {
                if matches!(w[0].0.as_str(), "struct" | "enum" | "trait" | "union") {
                    c.types.insert(w[1].0.clone());
                }
            }
            let impls = impl_blocks(&toks);
            for (name, a, z) in fn_spans(text) {
                let key = fn_key(path, &name);
                let of = impls
                    .iter()
                    .filter(|(x, y, _, _)| *x <= a && a <= *y)
                    .max_by_key(|(x, _, _, _)| *x);
                c.by_name
                    .entry(name.clone())
                    .or_default()
                    .insert(key.clone());
                if let Some((_, _, ty, of_trait)) = of {
                    c.by_type
                        .entry((ty.clone(), name.clone()))
                        .or_default()
                        .insert(key.clone());
                    if *of_trait {
                        c.trait_fns
                            .entry(ty.clone())
                            .or_default()
                            .insert(key.clone());
                    }
                }
                defs.push((key, n, a, z, of.map(|(_, _, t, _)| t.clone())));
            }
            all.push(toks);
        }
        for (key, n, a, z, me) in &defs {
            let toks = &all[*n];
            let from = toks.partition_point(|t| t.1 < *a);
            let to = toks.partition_point(|t| t.1 <= *z);
            for callee in c.refs(&toks[from..to], me.as_deref()) {
                c.callers.entry(callee).or_default().insert(key.clone());
            }
        }
        c
    }

    /// The functions the code of `toks` may call. Errs on the side of more: names are matched
    /// without types.
    fn refs(&self, toks: &[(String, u32)], me: Option<&str>) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let word = |i: usize| toks.get(i).map_or("", |t| t.0.as_str());
        for i in 0..toks.len() {
            let w = word(i);
            let prev = if i > 0 { word(i - 1) } else { "" };
            if prev == "fn" || !w.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                continue;
            }
            let ty = if w == "Self" { me.unwrap_or(w) } else { w };
            out.extend(self.trait_fns.get(ty).into_iter().flatten().cloned());
            let Some(named) = self.by_name.get(w) else {
                continue;
            };
            let next = word(i + 1);
            let called = next == "(" || (next == "::" && word(i + 2) == "<");
            // A function passed or stored by name.
            let passed = matches!(prev, "(" | "," | ":" | "=" | "[" | "{" | "&")
                && matches!(next, ")" | "{" | "," | ";" | "]" | "}");
            if prev == "." {
                if called {
                    out.extend(named.iter().cloned());
                }
                continue;
            }
            if !(called || passed || prev == "::") {
                continue;
            }
            let q = if prev == "::" && i >= 2 {
                word(i - 2)
            } else {
                ""
            };
            let q = if q == "Self" { me.unwrap_or("") } else { q };
            if q.len() > 1 && q.starts_with(|c: char| c.is_uppercase()) {
                match self.by_type.get(&(q.to_string(), w.to_string())) {
                    Some(k) => out.extend(k.iter().cloned()),
                    // A trait's default method; a type of another crate has none here.
                    None if self.types.contains(q) => out.extend(named.iter().cloned()),
                    None => {}
                }
            } else {
                out.extend(named.iter().cloned());
            }
        }
        out
    }

    /// The targets and everything that may call one, however indirectly.
    fn reaching(&self, targets: &BTreeSet<String>) -> BTreeSet<String> {
        let mut seen = targets.clone();
        let mut todo: Vec<String> = targets.iter().cloned().collect();
        while let Some(k) = todo.pop() {
            for c in self.callers.get(&k).into_iter().flatten() {
                if seen.insert(c.clone()) {
                    todo.push(c.clone());
                }
            }
        }
        seen
    }
}

fn rust_texts(git: Git, rev: &str, tracked: &[String]) -> Option<BTreeMap<String, String>> {
    let paths: Vec<&String> = tracked
        .iter()
        .filter(|p| p.starts_with("crates/") && p.ends_with(".rs"))
        .collect();
    blobs(git, rev, &paths)
}

/// Add the scripts whose entry, made before `base`, may by now run a function this change
/// touches: a function the entry lists has changed since and can call it, directly or not. What
/// cannot be told (the entry's commit is gone, the tree cannot be read) picks the script.
fn pick_newly_called(
    git: Git,
    map: &ExitMap,
    base: &str,
    head: &str,
    tracked: &[String],
    diffs: &[FileDiff],
    sel: &mut Selection,
) {
    if sel.all.is_some() {
        return;
    }
    let present: BTreeSet<&str> = tracked.iter().map(String::as_str).collect();
    let show = |rev: &str, p: &str| git(&["show", &format!("{rev}:{p}")], None).unwrap_or_default();
    let mut targets = BTreeSet::new();
    for d in diffs {
        if d.path.ends_with(".rs") && d.status == Status::Modified {
            let t = touched(d, &show(head, &d.path), &show(base, &d.path));
            // A hunk outside every function: any function of the file may be what it changed.
            if !t.outside.is_empty() {
                let text = show(head, &d.path);
                targets.extend(
                    fn_spans(&text)
                        .into_iter()
                        .map(|(n, _, _)| fn_key(&d.path, &n)),
                );
            }
            targets.extend(t.keys);
        }
    }
    if targets.is_empty() {
        return;
    }
    let mut groups: BTreeMap<&str, Vec<(&String, &Entry)>> = BTreeMap::new();
    for (p, e) in &map.scripts {
        let at = if e.commit.is_empty() {
            &map.commit
        } else {
            &e.commit
        };
        if at != base && present.contains(p.as_str()) && !sel.picked.contains_key(p) {
            groups.entry(at.as_str()).or_default().push((p, e));
        }
    }
    let mut index: Option<Option<(Calls, BTreeSet<String>)>> = None;
    for (commit, entries) in groups {
        let unknown = |sel: &mut Selection| {
            for (p, _) in &entries {
                sel.picked.insert(
                    (*p).clone(),
                    format!("{NEWLY}: what changed since its entry cannot be read"),
                );
            }
        };
        let Ok(since) = diff_files(git, commit, base) else {
            unknown(sel);
            continue;
        };
        // Files a listed function may have moved out of.
        let left: BTreeSet<&str> = since
            .iter()
            .filter(|d| d.path.ends_with(".rs") && d.status != Status::Added)
            .map(|d| d.path.as_str())
            .collect();
        let changed: Vec<Touched> = since
            .iter()
            .filter(|d| d.path.ends_with(".rs") && d.status == Status::Modified)
            .map(|d| touched(d, &show(base, &d.path), &show(commit, &d.path)))
            .collect();
        for (p, e) in &entries {
            let seeds: Vec<&String> = changed
                .iter()
                .flat_map(|t| t.keys.iter())
                .filter(|k| e.fns.contains(*k))
                .collect();
            let outside: Vec<&Touched> = changed
                .iter()
                .filter(|t| !t.outside.is_empty() && e.files.contains(&t.path))
                .collect();
            let listed: Vec<&String> = e
                .fns
                .iter()
                .filter(|k| left.contains(key_file(k)))
                .collect();
            if seeds.is_empty() && outside.is_empty() && listed.is_empty() {
                continue;
            }
            let Some((calls, reach)) = index.get_or_insert_with(|| {
                rust_texts(git, head, tracked).map(|t| {
                    let calls = Calls::build(&t);
                    let reach = calls.reaching(&targets);
                    (calls, reach)
                })
            }) else {
                unknown(sel);
                break;
            };
            let why = seeds
                .iter()
                .find(|k| reach.contains(**k))
                .map(|k| (*k).clone())
                .or_else(|| {
                    outside
                        .iter()
                        .find(|t| {
                            calls
                                .refs(&tokens(&t.outside), None)
                                .iter()
                                .any(|k| reach.contains(k))
                        })
                        .map(|t| t.path.clone())
                })
                .or_else(|| {
                    // Moved since: the function of that name elsewhere is what runs now.
                    listed
                        .iter()
                        .find(|k| {
                            calls.by_name.get(key_name(k)).is_some_and(|all| {
                                !all.contains(**k) && all.iter().any(|x| reach.contains(x))
                            })
                        })
                        .map(|k| (*k).clone())
                });
            if let Some(why) = why {
                sel.picked.insert(
                    (*p).clone(),
                    format!("{NEWLY}: `{why}` changed since its entry"),
                );
            }
        }
    }
}

/// What of `diffs` each script of `map` ran or opened: the functions it lists that a hunk touches,
/// the files it ran a line outside every function of, and the files it opened.
pub fn changed_items(
    map: &ExitMap,
    diffs: &[FileDiff],
    read: &dyn Fn(&str, bool) -> String,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for d in diffs.iter().filter(|d| !is_runnable(&d.path)) {
        let t = (d.path.ends_with(".rs") && d.status == Status::Modified)
            .then(|| touched(d, &read(&d.path, true), &read(&d.path, false)));
        for (s, e) in &map.scripts {
            let mut items = vec![];
            if let Some(t) = &t {
                items.extend(t.keys.iter().filter(|k| e.fns.contains(*k)).cloned());
                if !t.outside.is_empty() && e.files.contains(&d.path) {
                    items.push(d.path.clone());
                }
            } else if d.status == Status::Deleted && e.files.contains(&d.path) {
                items.push(d.path.clone());
            }
            if e.reads.contains(&d.path) && !d.path.ends_with(".rs") {
                items.push(d.path.clone());
            }
            if !items.is_empty() {
                out.entry(s.clone()).or_default().extend(items);
            }
        }
    }
    out
}

// ---- what a coverage run says ----------------------------------------------------------------

/// The files (relative to the checkout) whose executed functions the exit map keeps: unlike the
/// daemon's test map it keeps test files too, as a script runs those.
pub(crate) fn in_exit_map(file: &str) -> bool {
    file.ends_with(".rs") && !file.starts_with("target/") && !file.contains(' ')
}

/// The processes whose reads are the build's, not the script's: opening every source file is what
/// a compiler does, and says nothing about what the script depends on.
fn is_toolchain(exe: &str) -> bool {
    let base = exe.rsplit('/').next().unwrap_or(exe);
    [
        "cargo", "rustc", "rustdoc", "cc", "gcc", "clang", "ld", "ld.lld", "rust-lld", "lld",
        "cc1", "collect2", "as", "ar", "rustup", "sccache",
    ]
    .contains(&base)
        || base.starts_with("cargo-")
        || base.starts_with("rustc-")
        || base.starts_with("clang-")
}

/// The tracked repository files a script opened, from `strace -f -y -e trace=openat,open,execve`
/// output. Files opened by the toolchain are left out, and so are build inputs (`Cargo.toml`,
/// `Cargo.lock`, `build.rs`, ...): a change to those is answered by the crate rules, not by every
/// script that ran `cargo`. `tracked` says which paths belong to the repository.
pub fn traced_reads(trace: &str, root: &Path, tracked: &BTreeSet<String>) -> BTreeSet<String> {
    let mut exe: BTreeMap<&str, &str> = BTreeMap::new();
    let mut out = BTreeSet::new();
    let quoted = |s: &str| -> Option<String> {
        let a = s.find('"')? + 1;
        let b = a + s[a..].find('"')?;
        Some(s[a..b].to_string())
    };
    for line in trace.lines() {
        let (pid, call) = match line.split_once(' ') {
            Some((p, c)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                (p, c.trim_start())
            }
            _ => ("0", line),
        };
        if call.contains(") = -") || call.contains("ENOENT") {
            continue;
        }
        if let Some(r) = call.strip_prefix("execve(") {
            if let Some(a) = r.find('"') {
                if let Some(b) = r[a + 1..].find('"') {
                    exe.insert(pid, &r[a + 1..a + 1 + b]);
                }
            }
            continue;
        }
        let Some(args) = call
            .strip_prefix("openat(")
            .or_else(|| call.strip_prefix("open("))
        else {
            continue;
        };
        if exe.get(pid).is_some_and(|e| is_toolchain(e)) {
            continue;
        }
        let Some(path) = quoted(args) else { continue };
        // The directory a relative path is under: the process's cwd (taken as the root) or a
        // directory descriptor shown by `-y` as `3</dir>`.
        let abs = if path.starts_with('/') {
            PathBuf::from(&path)
        } else if args.starts_with("AT_FDCWD") || call.starts_with("open(") {
            root.join(&path)
        } else {
            match (args.find('<'), args.find(">,")) {
                (Some(a), Some(b)) if a < b => Path::new(&args[a + 1..b]).join(&path),
                _ => root.join(&path),
            }
        };
        let Ok(rel) = abs.strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().into_owned();
        if tracked.contains(&rel) && !is_build_input(&rel) && !rel.contains(' ') {
            out.insert(rel);
        }
    }
    out
}

// ---- deciding from a repository ---------------------------------------------------------------

/// Runs `git` with these arguments and stdin in the repository the decision is about.
pub type Git<'a> = &'a dyn Fn(&[&str], Option<&[u8]>) -> Result<String, String>;

/// The texts of `paths` at `rev`, through one `git cat-file --batch`. `None` when the output
/// cannot be read back.
fn blobs(git: Git, rev: &str, paths: &[&String]) -> Option<BTreeMap<String, String>> {
    let input: String = paths.iter().map(|p| format!("{rev}:{p}\n")).collect();
    let out = git(&["cat-file", "--batch"], Some(input.as_bytes())).ok()?;
    let b = out.as_bytes();
    let (mut at, mut res) = (0usize, BTreeMap::new());
    for p in paths {
        let nl = at + b.get(at..)?.iter().position(|c| *c == b'\n')?;
        let head = std::str::from_utf8(&b[at..nl]).ok()?;
        at = nl + 1;
        let mut w = head.split_whitespace();
        let (_oid, kind) = (w.next()?, w.next()?);
        if kind == "missing" {
            continue;
        }
        let size: usize = w.next()?.parse().ok()?;
        // The output was trimmed, so the last text may be a little short.
        let end = (at + size).min(b.len());
        res.insert(
            (*p).clone(),
            String::from_utf8_lossy(&b[at..end]).into_owned(),
        );
        at = (end + 1).min(b.len());
    }
    Some(res)
}

/// Every runnable exit script of `rev` with its [`script_hash`], through one `git cat-file
/// --batch`.
pub fn script_hashes(git: Git, rev: &str) -> Result<BTreeMap<String, u64>, String> {
    let tracked: Vec<String> = git(&["ls-tree", "-r", "--name-only", rev], None)?
        .lines()
        .map(String::from)
        .collect();
    let paths: Vec<&String> = tracked.iter().filter(|p| is_runnable(p)).collect();
    let texts = blobs(git, rev, &paths).ok_or("cannot read the exit scripts")?;
    Ok(texts
        .into_iter()
        .map(|(p, t)| (p, script_hash(&t)))
        .collect())
}

/// Decide which exit scripts a change from `base` to `head` (both tree-ish) runs. `only`: leave
/// out the files of the diff that are not in this list (a change since a green keeps the branch's
/// own files). Gives the selection and every runnable script of `head`. `Err` when git cannot
/// say; the caller then runs everything.
pub fn decide(
    git: Git,
    map: Option<&ExitMap>,
    base: &str,
    head: &str,
    only: Option<&[String]>,
) -> Result<(Selection, BTreeSet<String>), String> {
    let tracked: Vec<String> = git(&["ls-tree", "-r", "--name-only", head], None)?
        .lines()
        .map(String::from)
        .collect();
    let paths: Vec<&String> = tracked.iter().filter(|p| is_runnable(p)).collect();
    let texts = blobs(git, head, &paths).ok_or("cannot read the exit scripts")?;
    let scripts: BTreeMap<String, u64> = texts
        .iter()
        .map(|(p, t)| (p.clone(), script_hash(t)))
        .collect();
    let every: BTreeSet<String> = scripts.keys().cloned().collect();
    let mut diffs = diff_files(git, base, head)?;
    // MASON's own snapshot files in a remote run are not part of the change.
    diffs.retain(|d| {
        !matches!(
            d.path.as_str(),
            ".mason/run.json" | ".mason/changed-files.txt" | ".mason/base-sha" | SELECTION_FILE
        )
    });
    if let Some(only) = only {
        diffs.retain(|d| only.contains(&d.path));
    }
    let moved: Option<BTreeSet<String>> = map.and_then(|m| {
        git(&["diff", "--name-only", &m.commit, base], None)
            .ok()
            .map(|o| o.lines().map(String::from).collect())
    });
    let read = |p: &str, new: bool| {
        git(
            &["show", &format!("{}:{p}", if new { head } else { base })],
            None,
        )
        .ok()
    };
    let mut sel = select(&Ctx {
        map,
        scripts: &scripts,
        diffs: &diffs,
        moved: moved.as_ref(),
        tracked: &tracked,
        read: &read,
    });
    if let Some(m) = map {
        pick_newly_called(git, m, base, head, &tracked, &diffs, &mut sel);
    }
    Ok((sel, every))
}

/// The files that differ from `a` to `b`, with their hunks.
pub fn diff_files(git: Git, a: &str, b: &str) -> Result<Vec<FileDiff>, String> {
    let out = git(
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "-U0",
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            a,
            b,
        ],
        None,
    )?;
    Ok(parse_diff(&out))
}

/// What a develop-step check (an agent's `run_check`) runs of the exit scripts (decision 1709):
/// the scripts its own change adds or edits (`own`) and the ones that were red for the task in its
/// last check or test round (`red`), both as paths under `scripts/exit/`. The coverage map is not
/// read, and no change (a `Cargo.lock` in the diff, no map) widens this to every script. The test
/// step runs the same list (decision 1762); the landing batch runs the union of its members' own
/// lists (decision 2200); base runs use what [`decide`] selects.
pub fn check_selection(own: &[String], red: &[String]) -> Selection {
    let mut sel = Selection::default();
    for p in own {
        sel.picked.insert(p.clone(), "your own".into());
    }
    for p in red {
        sel.picked
            .entry(p.clone())
            .or_insert_with(|| "failed in your last run".into());
    }
    sel.total = sel.picked.len();
    sel
}

/// A script's short name: `scripts/exit/s1719.sh` is `s1719`.
pub fn script_id(p: &str) -> &str {
    let f = p.rsplit('/').next().unwrap_or(p);
    f.strip_suffix(".sh").unwrap_or(f)
}

/// What a check tells the agent about its exit scripts, in plain words.
pub fn check_words(sel: &Selection) -> String {
    let ids = |why: &str| -> Vec<&str> {
        sel.picked
            .iter()
            .filter(|(_, w)| w.as_str() == why)
            .map(|(p, _)| script_id(p))
            .collect()
    };
    let (own, red) = (ids("your own"), ids("failed in your last run"));
    if own.is_empty() && red.is_empty() {
        return "exit-scripts: not run here, your change adds or edits no exit script; the test \
                step runs none either, and the landing batch runs the ones it may affect."
            .into();
    }
    let mut parts: Vec<String> = vec![];
    if !own.is_empty() {
        parts.push(format!("your own ({})", own.join(", ")));
    }
    if !red.is_empty() {
        parts.push(format!("failed in your last run ({})", red.join(", ")));
    }
    format!(
        "exit-scripts: {} script(s): {}. The test step runs the same; the scripts your change may \
         affect run in the landing batch.",
        own.len() + red.len(),
        parts.join(", and ")
    )
}

/// Runs `git` in `cwd`, no index of its own.
pub fn git_in_dir(cwd: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<String, String> {
    use std::io::Write;
    let mut c = mason_landing::git::command_in(cwd);
    c.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if stdin.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    if let (Some(b), Some(mut si)) = (stdin, child.stdin.take()) {
        si.write_all(b).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("git {} failed", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The selection for a run in `cwd`: this checkout's tree (uncommitted and untracked files
/// included) against its merge base with `base_ref`. The map is read from the daemon's directory.
pub fn decide_local(
    cwd: &Path,
    base_ref: &str,
    map: Option<&ExitMap>,
) -> Result<Selection, String> {
    let git = |args: &[&str], stdin: Option<&[u8]>| git_in_dir(cwd, args, stdin);
    let tree = crate::greenreuse::worktree_tree(cwd).ok_or("cannot read the tree")?;
    let base = git(&["merge-base", base_ref, "HEAD"], None)?;
    decide(&git, map, &base, &tree, None).map(|(s, _)| s)
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Give a local run its selection: when `cmd` is the changed-exit-scripts runner and `env` names
/// no selection yet, decide it in `cwd` and add [`SELECTION_ENV`]. The file goes under the data
/// directory, named by `id`. Any failure leaves `env` as it is, and the runner then runs every
/// script, saying so.
pub fn provide(cmd: &str, cwd: &Path, id: &str, env: &mut Vec<(String, String)>) {
    let Some(dir) = dir() else { return };
    provide_in(dir, load_fresh(now_secs()).as_ref(), cmd, cwd, id, env);
}

/// [`provide`] with the directory and the map given.
pub fn provide_in(
    dir: &Path,
    map: Option<&ExitMap>,
    cmd: &str,
    cwd: &Path,
    id: &str,
    env: &mut Vec<(String, String)>,
) {
    if !cmd.contains("run-changed-exit-scripts") || cmd.contains("MASON_EXIT_ONLY=") {
        return;
    }
    if env.iter().any(|(k, _)| k == SELECTION_ENV) || !cwd.join("scripts/exit").is_dir() {
        return;
    }
    let base = env
        .iter()
        .find(|(k, _)| k == "MASON_BASE")
        .map_or("origin/develop", |(_, v)| v.as_str())
        .to_string();
    let sel = match decide_local(cwd, &base, map) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("exit-scripts: cannot select from the coverage map: {e}");
            return;
        }
    };
    tracing::info!("{}", sel.summary());
    let sdir = dir.join("selections");
    let _ = std::fs::create_dir_all(&sdir);
    // Selections of runs long over are not kept.
    for e in std::fs::read_dir(&sdir).into_iter().flatten().flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > 3 * 24 * 3600);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let name: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let file = sdir.join(format!("{name}.txt"));
    if std::fs::write(&file, sel.render()).is_ok() {
        env.push((SELECTION_ENV.into(), file.to_string_lossy().into_owned()));
    }
}

/// Serial seconds a selection of scripts takes by `weights` (the shard planner's rule: 60 s for
/// a script with no weight). Used to refuse a run that cannot finish in its budget (#2398).
pub fn estimate_serial_s<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    weights: &BTreeMap<String, u64>,
) -> u64 {
    ids.into_iter()
        .map(|i| weights.get(i).copied().unwrap_or(60))
        .sum()
}

/// Does the selection fit `budget_s` seconds when run serially?
pub fn fits<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    weights: &BTreeMap<String, u64>,
    budget_s: u64,
) -> bool {
    estimate_serial_s(ids, weights) <= budget_s
}

// ---- the landing tier's extra picks (decision 2809) ------------------------------------------

/// The landing exit tier's limit, seconds (`timeout` of `exit-scripts-landing`).
pub const LANDING_LIMIT_S: u64 = 1200;

/// What the runner keeps back from its budget before it stops starting scripts
/// (scripts/run-changed-exit-scripts.sh).
pub const LANDING_MARGIN_S: u64 = 120;

/// The seconds of serial script time the landing tier may spend.
pub const LANDING_BUDGET_S: u64 = LANDING_LIMIT_S - LANDING_MARGIN_S;

/// The wall time the landing tier plans the map's picks for, seconds (decision 4757). The run's
/// limit stays [`LANDING_LIMIT_S`]: a plan that ends at the limit is cut off by any script slower
/// than its weight, and then needs a second pass before the batch can land.
pub const LANDING_TARGET_S: u64 = 600;

/// How much of each job after the first the plan counts on, in percent (decision 4757). Scripts of
/// unequal length do not pack perfectly, and a lane may wait for a slot.
pub const LANDING_PACKING_PERCENT: u64 = 75;

/// The seconds of script time that `jobs` side by side are planned to do in `target_s`.
fn target_capacity_s(target_s: u64, jobs: u64) -> u64 {
    let percent = 100 + LANDING_PACKING_PERCENT * jobs.saturating_sub(1);
    target_s.saturating_mul(percent) / 100
}

/// The scripts the map picks for a landing batch, beyond its own.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LandingPicks {
    /// Added to the tier's list, as paths, sorted.
    pub run: Vec<String>,
    /// Picked but over the budget: left to the nightly, as paths, in priority order.
    pub left: Vec<String>,
}

impl LandingPicks {
    /// The batch note for these picks.
    pub fn note(&self) -> String {
        let mut s = format!("map picks: {} script(s) added", self.run.len());
        if !self.left.is_empty() {
            s.push_str(&format!(
                "; left to the nightly: {} scripts ({})",
                self.left.len(),
                self.left
                    .iter()
                    .map(|p| script_id(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        s
    }
}

/// Does the script text carry the `# mason: cargo-only` mark? Cargo credit answers such a script
/// from the cargo suite's run, so the tier does not add it.
pub fn is_cargo_only(text: &str) -> bool {
    text.lines().any(|l| l.trim() == "# mason: cargo-only")
}

/// Per-script failure counts from the lines `sNN count` of `scripts/exit/failures.txt`, when the
/// project keeps that file (none: every count is 0 and the order falls to the weights).
pub fn failure_counts(read: &dyn Fn(&str) -> Option<String>) -> BTreeMap<String, u64> {
    let mut m = BTreeMap::new();
    for l in read("scripts/exit/failures.txt")
        .unwrap_or_default()
        .lines()
    {
        let mut it = l.split_whitespace();
        if let (Some(n), Some(c)) = (it.next(), it.next().and_then(|c| c.parse().ok())) {
            m.insert(n.to_string(), c);
        }
    }
    m
}

/// The scripts of `sel` (a map selection over the batch's changed paths) to add to the tier's
/// `have` list within `budget_s` seconds (the weights estimate of `have` is taken off first).
/// Never picks: a selection that says "every script" (no map), a script picked only because the
/// map does not hold it or it is new or edited (those are the batch's own, or unmeasured), one
/// already in `have`, or one `cargo_only` answers. Highest failure count first, then the cheaper
/// script; the first that does not fit ends the list, the rest are `left`.
pub fn landing_picks(
    sel: &Selection,
    have: &[String],
    cargo_only: &dyn Fn(&str) -> bool,
    weights: &BTreeMap<String, u64>,
    fails: &BTreeMap<String, u64>,
    budget_s: u64,
) -> LandingPicks {
    if sel.all.is_some() {
        return LandingPicks::default();
    }
    let mut cands: Vec<&String> = sel
        .picked
        .iter()
        .filter(|(p, why)| {
            !matches!(
                why.as_str(),
                "new" | "edited" | "not in the map" | "text changed since the map"
            ) && !have.contains(p)
                && !cargo_only(p)
        })
        .map(|(p, _)| p)
        .collect();
    let w = |p: &str| weights.get(script_id(p)).copied().unwrap_or(60);
    let f = |p: &str| fails.get(script_id(p)).copied().unwrap_or(0);
    // Scripts that ran the changed code before those that only may by now.
    let guess = |p: &str| sel.picked.get(p).is_some_and(|w| w.starts_with(NEWLY));
    cands.sort_by(|a, b| {
        guess(a)
            .cmp(&guess(b))
            .then(f(b).cmp(&f(a)))
            .then(w(a).cmp(&w(b)))
            .then(a.cmp(b))
    });
    let mut left_s = budget_s.saturating_sub(estimate_serial_s(
        have.iter().map(|p| script_id(p)),
        weights,
    ));
    let mut out = LandingPicks::default();
    let mut full = false;
    for p in cands {
        let c = w(p);
        if !full && c <= left_s {
            left_s -= c;
            out.run.push(p.clone());
        } else {
            full = true;
            out.left.push(p.clone());
        }
    }
    out.run.sort();
    out
}

// ---- the landing tier's whole list, and what it leaves for after the landing (#3553) ----------

/// What a landing batch's exit tier runs, and what it leaves to the post-land run.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LandingFit {
    /// As paths: the batch's own scripts first, then in the order they should be cut last.
    pub run: Vec<String>,
    /// As paths: selected for the change and not run at landing.
    pub left: Vec<String>,
}

/// The landing exit list, fitted by the weights estimate. `own` (the batch's new or edited
/// scripts) always runs. `red` (scripts that ran and failed for a member) fills what is left of
/// `budget_s`, the hard limit, highest failure count first. The map's picks then fill what own and
/// red leave of `target_s` (never more than `budget_s`). `sel` is the map's
/// selection over the changed paths, `None` with no fresh map; `picks` off (a red-fix batch) adds
/// none of them. `all` is every runnable script: with no map, or a selection of "every script",
/// it is what is left over, never what runs.
#[allow(clippy::too_many_arguments)]
pub fn landing_fit(
    own: &[String],
    red: &[String],
    sel: Option<&Selection>,
    picks: bool,
    all: &[String],
    cargo_only: &dyn Fn(&str) -> bool,
    weights: &BTreeMap<String, u64>,
    fails: &BTreeMap<String, u64>,
    budget_s: u64,
    target_s: u64,
) -> LandingFit {
    let w = |p: &str| weights.get(script_id(p)).copied().unwrap_or(60);
    let f = |p: &str| fails.get(script_id(p)).copied().unwrap_or(0);
    let priority = |v: &mut Vec<String>| {
        v.sort_by(|a, b| f(b).cmp(&f(a)).then(w(a).cmp(&w(b))).then(a.cmp(b)));
        v.dedup();
    };
    let mut run = own.to_vec();
    run.sort();
    run.dedup();
    let mut used = estimate_serial_s(run.iter().map(|p| script_id(p)), weights);
    let mut reds: Vec<String> = red.iter().filter(|p| !run.contains(p)).cloned().collect();
    priority(&mut reds);
    for p in reds {
        if used.saturating_add(w(&p)) <= budget_s {
            used += w(&p);
            run.push(p);
        }
    }
    let map = sel.filter(|s| s.all.is_none());
    if let Some(sel) = map.filter(|_| picks) {
        let target = target_s.min(budget_s);
        let mut more = landing_picks(sel, &run, cargo_only, weights, fails, target).run;
        priority(&mut more);
        run.extend(more);
    }
    let mut left: Vec<String> = match map {
        Some(s) => s.picked.keys().cloned().collect(),
        None => all.to_vec(),
    };
    left.extend(red.iter().cloned());
    left.retain(|p| !run.contains(p));
    priority(&mut left);
    LandingFit { run, left }
}

/// [`landing_fit`] for a tier that runs `jobs` scripts side by side: each of them has `budget_s`
/// seconds, so the hard limit has `jobs` times that. The plan for the map's picks counts only
/// [`LANDING_PACKING_PERCENT`] of each job after the first, of `target_s` each. A script `alone`
/// marks holds every other one up, so its time counts against each of them.
#[allow(clippy::too_many_arguments)]
pub fn landing_fit_jobs(
    own: &[String],
    red: &[String],
    sel: Option<&Selection>,
    picks: bool,
    all: &[String],
    cargo_only: &dyn Fn(&str) -> bool,
    alone: &dyn Fn(&str) -> bool,
    weights: &BTreeMap<String, u64>,
    fails: &BTreeMap<String, u64>,
    budget_s: u64,
    target_s: u64,
    jobs: u32,
) -> LandingFit {
    let jobs = u64::from(jobs.max(1));
    let mut weights = weights.clone();
    if jobs > 1 {
        let picked = sel.into_iter().flat_map(|s| s.picked.keys());
        let listed: BTreeSet<&String> = own.iter().chain(red).chain(picked).collect();
        for p in listed.into_iter().filter(|p| alone(p)) {
            let w = weights.entry(script_id(p).to_string()).or_insert(60);
            *w = w.saturating_mul(jobs);
        }
    }
    let budget = budget_s.saturating_mul(jobs);
    let target = target_capacity_s(target_s, jobs);
    landing_fit(
        own, red, sel, picks, all, cargo_only, &weights, fails, budget, target,
    )
}

/// Does the script text carry the `# mason: alone` mark? The runner starts such a script with
/// nothing beside it (the whole line, as its `grep -x` reads it).
pub fn is_alone(text: &str) -> bool {
    text.lines().any(|l| l == "# mason: alone")
}

/// The batch note of a fitted list: how much of the selection runs at landing, how many scripts
/// at a time, how many of those that run have a measured time, how many are left and the target
/// the map's picks were held to.
pub fn landing_fit_note(fit: &LandingFit, jobs: u32, measured: &dyn Fn(&str) -> bool) -> String {
    format!(
        "exit scripts: {} of {} at landing, {} at a time, {} with measured times; {} owed to \
         the post-land run; map picks planned for {LANDING_TARGET_S} s",
        fit.run.len(),
        fit.run.len() + fit.left.len(),
        jobs.max(1),
        fit.run.iter().filter(|p| measured(script_id(p))).count(),
        fit.left.len()
    )
}

fn times_file(dir: &Path, project: &str) -> std::path::PathBuf {
    dir.join(format!("{project}-exit-times.txt"))
}

static TIMES: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The seconds each script of `project` took in the last finished run of it that
/// [`record_exit_times`] kept.
pub fn exit_times(dir: &Path, project: &str) -> BTreeMap<String, u64> {
    std::fs::read_to_string(times_file(dir, project))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (id, s) = l.split_once(' ')?;
            Some((id.to_string(), s.parse().ok()?))
        })
        .collect()
}

/// Keep the `MASON-EXIT-TIME sNNN <seconds>` lines of an exit run's output, for the scripts that
/// passed or were killed at their own limit: a script that failed early, or was cut because the
/// run had no time left, did not show how long it takes. Kept in the data directory, not in the
/// tree, so no batch conflicts over it.
pub fn record_exit_times(dir: &Path, project: &str, output: &str) {
    let finished: BTreeSet<&str> = output
        .lines()
        .filter_map(|l| {
            if let Some(id) = l.strip_prefix("PASS ") {
                return Some(id.trim_end());
            }
            let (id, why) = l.strip_prefix("FAIL ")?.split_once(' ')?;
            why.starts_with("(over ").then_some(id)
        })
        .collect();
    let new: Vec<(&str, u64)> = output
        .lines()
        .filter_map(|l| {
            let (id, s) = l.strip_prefix("MASON-EXIT-TIME ")?.split_once(' ')?;
            let s: u64 = s.trim().parse().ok()?;
            finished.contains(id).then_some((id, s.max(1)))
        })
        .collect();
    if new.is_empty() {
        return;
    }
    let _g = TIMES.lock().unwrap_or_else(|e| e.into_inner());
    let mut times = exit_times(dir, project);
    times.extend(new.into_iter().map(|(id, s)| (id.to_string(), s)));
    let text: String = times.iter().map(|(id, s)| format!("{id} {s}\n")).collect();
    let file = times_file(dir, project);
    let tmp = file.with_extension("tmp");
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, &file));
    if let Err(e) = written {
        tracing::warn!("cannot keep the exit scripts' times: {e}");
    }
}

/// The owed scripts one post-land run starts (#4462), in the order it starts them: those in
/// `picks` (what the landed range's changed files select) first, then the rest as `owed` lists
/// them, oldest first, each while the weights estimate still fits `budget_s`. A script too long
/// for what is left is passed over, not a wall before the shorter ones. The rest stays owed.
pub fn postland_fit(
    owed: &[String],
    picks: &BTreeSet<String>,
    weights: &BTreeMap<String, u64>,
    budget_s: u64,
) -> Vec<String> {
    let (first, then): (Vec<&String>, Vec<&String>) = owed.iter().partition(|p| picks.contains(*p));
    let mut left_s = budget_s;
    let mut run = vec![];
    for p in first.into_iter().chain(then) {
        let w = weights.get(script_id(p)).copied().unwrap_or(60);
        if w <= left_s {
            left_s -= w;
            run.push(p.clone());
        }
    }
    run
}

/// The names of `failing` (as the exit runner prints them) that name a script which never ran
/// to an end (`not run: out of time`), as script ids.
pub fn not_run_ids(failing: &[String]) -> BTreeSet<String> {
    failing
        .iter()
        .filter(|n| !crate::exhausted::ran(n))
        .filter_map(|n| {
            // `sNN (not run: ...)` or `NOT RUN sNN (...)`.
            let n = n.strip_prefix("NOT RUN ").unwrap_or(n);
            n.split_whitespace().next()
        })
        .map(|n| script_id(n).to_string())
        .collect()
}

/// A landing run's exit suite that is red only because scripts were not run: the paths of
/// `listed` it left, to run after the landing. `None` when a script ran and failed, when one of
/// the batch's `own` did not run (it must, at landing), or when the run names nothing.
pub fn cut_only(failing: &[String], listed: &[String], own: &[String]) -> Option<Vec<String>> {
    if failing.is_empty() || failing.iter().any(|n| crate::exhausted::ran(n)) {
        return None;
    }
    let ids = not_run_ids(failing);
    if own.iter().any(|p| ids.contains(script_id(p))) {
        return None;
    }
    Some(
        listed
            .iter()
            .filter(|p| ids.contains(script_id(p)))
            .cloned()
            .collect(),
    )
}

/// The exit scripts a project owes to its post-land runs, one path a line, oldest first. Kept per
/// project, not as a debt per task.
fn owed_file(dir: &Path, project: &str) -> std::path::PathBuf {
    dir.join(format!("{project}-exit-owed.txt"))
}

static OWED: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn owed_scripts(dir: &Path, project: &str) -> Vec<String> {
    std::fs::read_to_string(owed_file(dir, project))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Add `add` to the owed scripts and take `done` off them.
pub fn update_owed_scripts(dir: &Path, project: &str, add: &[String], done: &[String]) {
    let _g = OWED.lock().unwrap_or_else(|e| e.into_inner());
    let mut owed = owed_scripts(dir, project);
    let had: BTreeSet<String> = owed.iter().cloned().collect();
    owed.extend(add.iter().filter(|p| !had.contains(*p)).cloned());
    let done: BTreeSet<&String> = done.iter().collect();
    owed.retain(|p| !done.contains(p));
    let file = owed_file(dir, project);
    let text: String = owed.iter().map(|p| format!("{p}\n")).collect();
    let tmp = file.with_extension("tmp");
    let wrote = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, &file));
    if let Err(e) = wrote {
        tracing::warn!("cannot keep the owed exit scripts of {project}: {e}");
    }
}

// ---- tests ---------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_marks_a_thousand_scripts_too_large_and_three_fitting() {
        let mut w = BTreeMap::new();
        w.insert("s1".to_string(), 10);
        w.insert("s2".to_string(), 20);
        let ids: Vec<String> = (0..1000).map(|i| format!("s{i}")).collect();
        assert!(!fits(ids.iter().map(String::as_str), &w, 1800));
        assert_eq!(estimate_serial_s(["s1", "s2", "s9"], &w), 90);
        assert!(fits(["s1", "s2", "s9"], &w, 1800));
    }

    fn entry(h: u64, fns: &[&str], files: &[&str], reads: &[&str]) -> Entry {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect();
        Entry {
            hash: h,
            fns: s(fns),
            files: s(files),
            reads: s(reads),
            ..Entry::default()
        }
    }

    const A: &str = "crates/x/src/a.rs";

    fn map() -> ExitMap {
        let mut m = ExitMap {
            commit: "c1".into(),
            made_at: 10,
            traced: true,
            ..Default::default()
        };
        m.scripts.insert(
            "scripts/exit/s1.sh".into(),
            entry(1, &["crates/x/src/a.rs::foo"], &[A], &["docs/a.md"]),
        );
        m.scripts.insert(
            "scripts/exit/s2.sh".into(),
            entry(
                2,
                &["crates/x/src/a.rs::bar", "crates/y/src/b.rs::baz"],
                &[A, "crates/y/src/b.rs"],
                &[],
            ),
        );
        m.scripts
            .insert("scripts/exit/s3.sh".into(), entry(3, &[], &[], &[]));
        m
    }

    fn scripts() -> BTreeMap<String, u64> {
        (1..=3)
            .map(|i| (format!("scripts/exit/s{i}.sh"), i))
            .collect()
    }

    const A_TEXT: &str = "fn foo() {\n    1;\n}\n\nfn bar() {\n    2;\n}\n\nconst K: u32 = 1;\n";

    fn run(diff: &str, m: Option<&ExitMap>, moved: &BTreeSet<String>) -> Selection {
        let diffs = parse_diff(diff);
        let tracked: Vec<String> = vec![];
        let read = |p: &str, _new: bool| (p == A).then(|| A_TEXT.to_string());
        let sc = scripts();
        select(&Ctx {
            map: m,
            scripts: &sc,
            diffs: &diffs,
            moved: Some(moved),
            tracked: &tracked,
            read: &read,
        })
    }

    fn picked(s: &Selection) -> Vec<&str> {
        s.picked
            .keys()
            .map(|k| k.trim_start_matches("scripts/exit/"))
            .collect()
    }

    fn hunk(file: &str, old: (u32, u32), new: (u32, u32), minus: &str, plus: &str) -> String {
        format!(
            "diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n@@ -{},{} +{},{} @@\n{}{}",
            old.0,
            old.1,
            new.0,
            new.1,
            minus.lines().map(|l| format!("-{l}\n")).collect::<String>(),
            plus.lines().map(|l| format!("+{l}\n")).collect::<String>(),
        )
    }

    #[test]
    fn a_map_round_trips() {
        let mut m = map();
        for (i, e) in m.scripts.values_mut().enumerate() {
            e.commit = format!("c{i}");
            e.at = 5 + i as u64;
            e.secs = 40;
        }
        m.skipped.insert(
            "scripts/exit/s9.sh".into(),
            Skip {
                hash: 9,
                at: 7,
                secs: 900,
                why: "over 900 s".into(),
            },
        );
        assert_eq!(ExitMap::decode(&m.encode()), Some(m));
        assert!(ExitMap::decode("junk").is_none());
    }

    #[test]
    fn a_map_file_from_before_per_entry_commits_reads_with_the_maps_own() {
        let old = "commit=c9\nmade_at=77\ntraced=1\nscript scripts/exit/s1.sh 5\nfns scripts/exit/s1.sh a::b\n";
        let m = ExitMap::decode(old).unwrap();
        let e = &m.scripts["scripts/exit/s1.sh"];
        assert_eq!((e.commit.as_str(), e.at, e.secs, e.hash), ("c9", 77, 0, 5));
        assert!(e.fns.contains("a::b"));
    }

    #[test]
    fn an_entry_older_than_the_limit_is_not_used_though_the_map_is_new() {
        let mut m = map();
        m.made_at = 10 * MAX_AGE_SECS;
        for e in m.scripts.values_mut() {
            e.at = 10 * MAX_AGE_SECS;
        }
        m.scripts.get_mut("scripts/exit/s1.sh").unwrap().at = 1;
        let f = fresh(m.clone(), 10 * MAX_AGE_SECS).unwrap();
        assert!(!f.scripts.contains_key("scripts/exit/s1.sh") && f.scripts.len() == 2);
        // A map nothing has touched for the limit is not used at all.
        assert!(fresh(m, 12 * MAX_AGE_SECS).is_none());
    }

    #[test]
    fn comments_blank_lines_and_trailing_blanks_do_not_change_a_script_but_code_does() {
        let a = "#!/bin/bash\n# SPDX\n# note\necho a  \n\necho b\n";
        let b = "#!/bin/bash\n# SPDX-License-Identifier: X\necho a\necho b\n# covers: foo\n";
        assert_eq!(script_hash(a), script_hash(b));
        assert_ne!(script_hash(a), script_hash("#!/bin/bash\necho a\necho c\n"));
        // A comment-looking line inside a here-document is text.
        let h1 = "cat <<EOF\n# one\nEOF\necho\n";
        let h2 = "cat <<EOF\n# two\nEOF\necho\n";
        assert_ne!(script_hash(h1), script_hash(h2));
        // After the terminator comments are comments again.
        assert_eq!(
            script_hash("cat <<'EOF'\nx\nEOF\n# a\n"),
            script_hash("cat <<'EOF'\nx\nEOF\n# b\n")
        );
        assert_eq!(
            script_hash("x=$((1<<3))\n# a\n"),
            script_hash("x=$((1<<3))\n# b\n")
        );
    }

    #[test]
    fn no_map_runs_every_script_and_says_so() {
        let s = run(
            &hunk(A, (2, 1), (2, 1), "    1;", "    9;"),
            None,
            &BTreeSet::new(),
        );
        assert_eq!(s.all.as_deref(), Some("no coverage map yet"));
        assert_eq!(
            s.summary(),
            "exit-scripts: no coverage map yet; running all 3"
        );
        assert!(s.render().contains("\nall\n"));
    }

    #[test]
    fn a_changed_function_selects_the_scripts_that_executed_it() {
        // Line 2 is in foo: s1 only.
        let s = run(
            &hunk(A, (2, 1), (2, 1), "    1;", "    9;"),
            Some(&map()),
            &BTreeSet::new(),
        );
        assert_eq!(picked(&s), ["s1.sh"]);
        // Line 6 is in bar: s2 only.
        let s = run(
            &hunk(A, (6, 1), (6, 1), "    2;", "    9;"),
            Some(&map()),
            &BTreeSet::new(),
        );
        assert_eq!(picked(&s), ["s2.sh"]);
    }

    #[test]
    fn a_hunk_outside_the_known_functions_selects_every_script_that_ran_the_file() {
        // Line 9 is a const: s1 and s2 ran the file; s3 did not.
        let s = run(
            &hunk(A, (9, 1), (9, 1), "const K: u32 = 0;", "const K: u32 = 1;"),
            Some(&map()),
            &BTreeSet::new(),
        );
        assert_eq!(picked(&s), ["s1.sh", "s2.sh"]);
        // A file changed since the map is answered by the file, not its functions.
        let moved = BTreeSet::from([A.to_string()]);
        let s = run(
            &hunk(A, (2, 1), (2, 1), "    1;", "    9;"),
            Some(&map()),
            &moved,
        );
        assert_eq!(picked(&s), ["s1.sh", "s2.sh"]);
        // `moved` unknown: the same.
        let diffs = parse_diff(&hunk(A, (2, 1), (2, 1), "    1;", "    9;"));
        let sc = scripts();
        let read = |_: &str, _: bool| Some(A_TEXT.to_string());
        let m = map();
        let s = select(&Ctx {
            map: Some(&m),
            scripts: &sc,
            diffs: &diffs,
            moved: None,
            tracked: &[],
            read: &read,
        });
        assert_eq!(picked(&s), ["s1.sh", "s2.sh"]);
    }

    #[test]
    fn comment_and_blank_hunks_select_nothing() {
        for plus in ["// a note", ""] {
            let s = run(
                &hunk(A, (1, 0), (1, 1), "", plus),
                Some(&map()),
                &BTreeSet::new(),
            );
            assert!(s.picked.is_empty(), "{plus:?}: {:?}", s.picked);
        }
    }

    #[test]
    fn a_use_or_mod_hunk_picks_the_scripts_that_touched_the_crate() {
        // s1 and s2 touched crates/x; s3 touched nothing.
        for plus in [
            "mod newmod;",
            "pub(crate) mod newmod;",
            "use std::fmt;",
            "#[cfg(test)]\nmod t;",
        ] {
            let s = run(
                &hunk(A, (1, 0), (1, 1), "", plus),
                Some(&map()),
                &BTreeSet::new(),
            );
            assert_eq!(picked(&s), ["s1.sh", "s2.sh"], "{plus:?}");
        }
        // A new source file of the crate picks the same.
        let d = "diff --git a/crates/x/src/n.rs b/crates/x/src/n.rs\nnew file mode 100644\n--- /dev/null\n+++ b/crates/x/src/n.rs\n@@ -0,0 +1 @@\n+fn n() {}\n";
        let s = run(d, Some(&map()), &BTreeSet::new());
        assert_eq!(picked(&s), ["s1.sh", "s2.sh"]);
    }

    #[test]
    fn an_attribute_hunk_alone_is_code() {
        let s = run(
            &hunk(A, (9, 0), (9, 1), "", "#[cfg(test)]"),
            Some(&map()),
            &BTreeSet::new(),
        );
        assert!(!s.picked.is_empty());
    }

    #[test]
    fn a_new_file_selects_its_crates_scripts_and_a_deleted_one_its_runners() {
        let added = "diff --git a/crates/x/src/new.rs b/crates/x/src/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/crates/x/src/new.rs\n@@ -0,0 +1 @@\n+fn n() {}\n";
        assert_eq!(
            picked(&run(added, Some(&map()), &BTreeSet::new())),
            ["s1.sh", "s2.sh"]
        );
        let deleted = "diff --git a/crates/x/src/a.rs b/crates/x/src/a.rs\ndeleted file mode 100644\n--- a/crates/x/src/a.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-fn foo() {}\n";
        assert_eq!(
            picked(&run(deleted, Some(&map()), &BTreeSet::new())),
            ["s1.sh", "s2.sh"]
        );
    }

    #[test]
    fn exit_script_changes_select_the_scripts_that_read_them() {
        let mut m = map();
        m.scripts.insert(
            "scripts/exit/s1.sh".into(),
            entry(1, &[], &[], &["scripts/exit/s2.sh", "scripts/exit/s3.sh"]),
        );
        let go = |diff: &str| {
            let mut sc = scripts();
            if diff.contains("s9.sh") {
                sc.insert("scripts/exit/s9.sh".into(), 9);
            }
            let diffs = parse_diff(diff);
            let read = |_: &str, _: bool| None;
            let s = select(&Ctx {
                map: Some(&m),
                scripts: &sc,
                diffs: &diffs,
                moved: Some(&BTreeSet::new()),
                tracked: &[],
                read: &read,
            });
            s.picked
                .into_iter()
                .map(|(k, v)| (k.trim_start_matches("scripts/exit/").to_string(), v))
                .collect::<Vec<_>>()
        };
        let edit = "diff --git a/scripts/exit/s2.sh b/scripts/exit/s2.sh\n--- a/scripts/exit/s2.sh\n+++ b/scripts/exit/s2.sh\n@@ -1 +1 @@\n-a\n+b\n";
        let got = go(edit);
        let names: Vec<&str> = got.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["s1.sh", "s2.sh"]);
        assert_eq!(got[0].1, "read scripts/exit/s2.sh");
        let new = "diff --git a/scripts/exit/s9.sh b/scripts/exit/s9.sh\nnew file mode 100755\n--- /dev/null\n+++ b/scripts/exit/s9.sh\n@@ -0,0 +1 @@\n+echo\n";
        let got = go(new);
        let names: Vec<&str> = got.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["s1.sh", "s9.sh"]);
        assert_eq!(got[0].1, "reads every file in scripts/exit/");
        // A new Rust file of a crate no script touched selects nothing.
        let rs = "diff --git a/crates/q/src/new.rs b/crates/q/src/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/crates/q/src/new.rs\n@@ -0,0 +1 @@\n+fn n() {}\n";
        assert!(go(rs).is_empty());
    }

    #[test]
    fn a_file_a_script_opened_selects_it_and_docs_nothing_else_do() {
        let d = "diff --git a/docs/a.md b/docs/a.md\n--- a/docs/a.md\n+++ b/docs/a.md\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(picked(&run(d, Some(&map()), &BTreeSet::new())), ["s1.sh"]);
        let other = d.replace("docs/a.md", "docs/z.md");
        assert!(run(&other, Some(&map()), &BTreeSet::new())
            .picked
            .is_empty());
        // A map made without tracing cannot say what a script opened: a non-Rust file runs all.
        let mut m = map();
        m.traced = false;
        assert!(run(&other, Some(&m), &BTreeSet::new()).all.is_some());
    }

    #[test]
    fn new_and_edited_scripts_run_and_a_comment_only_edit_does_not() {
        let new = "diff --git a/scripts/exit/s9.sh b/scripts/exit/s9.sh\nnew file mode 100755\n--- /dev/null\n+++ b/scripts/exit/s9.sh\n@@ -0,0 +1 @@\n+echo\n";
        let mut sc = scripts();
        sc.insert("scripts/exit/s9.sh".into(), 9);
        let m = map();
        let diffs = parse_diff(new);
        let read = |_: &str, _: bool| None;
        let s = select(&Ctx {
            map: Some(&m),
            scripts: &sc,
            diffs: &diffs,
            moved: Some(&BTreeSet::new()),
            tracked: &[],
            read: &read,
        });
        assert_eq!(picked(&s), ["s9.sh"]);
        assert_eq!(s.unmeasured, 1);
        // s2 edited: its old text hashes differently from its new one.
        let ed = "diff --git a/scripts/exit/s2.sh b/scripts/exit/s2.sh\n--- a/scripts/exit/s2.sh\n+++ b/scripts/exit/s2.sh\n@@ -1 +1 @@\n-echo a\n+echo b\n";
        let mut sc = scripts();
        sc.insert("scripts/exit/s2.sh".into(), 2);
        let diffs = parse_diff(ed);
        let read = |_: &str, _: bool| Some("echo a\n".to_string());
        let s = select(&Ctx {
            map: Some(&m),
            scripts: &sc,
            diffs: &diffs,
            moved: Some(&BTreeSet::new()),
            tracked: &[],
            read: &read,
        });
        assert_eq!(picked(&s), ["s2.sh"]);
        // The same edit with only a comment changed: the old text hashes as the new one.
        let t = "echo a\n# header\n";
        sc.insert("scripts/exit/s2.sh".into(), script_hash(t));
        let mut m2 = map();
        m2.scripts.get_mut("scripts/exit/s2.sh").unwrap().hash = script_hash(t);
        let read = |_: &str, new: bool| Some(if new { t } else { "echo a\n" }.to_string());
        let s = select(&Ctx {
            map: Some(&m2),
            scripts: &sc,
            diffs: &diffs,
            moved: Some(&BTreeSet::new()),
            tracked: &[],
            read: &read,
        });
        assert!(s.picked.is_empty(), "{:?}", s.picked);
    }

    #[test]
    fn a_script_the_tree_no_longer_has_is_never_picked() {
        let mut m = map();
        m.scripts.insert(
            "scripts/exit/s9.sh".into(),
            entry(9, &[], &[A], &["docs/a.md"]),
        );
        let d = "diff --git a/docs/a.md b/docs/a.md\n--- a/docs/a.md\n+++ b/docs/a.md\n@@ -1 +1 @@\n-a\n+b\n";
        let diffs = parse_diff(d);
        let sc = scripts();
        let s = select(&Ctx {
            map: Some(&m),
            scripts: &sc,
            diffs: &diffs,
            moved: Some(&BTreeSet::new()),
            tracked: &[],
            read: &|_, _| None,
        });
        assert_eq!(picked(&s), ["s1.sh"]);
    }

    #[test]
    fn a_script_whose_text_differs_from_the_maps_runs() {
        let mut sc = scripts();
        sc.insert("scripts/exit/s3.sh".into(), 33);
        let m = map();
        let s = select(&Ctx {
            map: Some(&m),
            scripts: &sc,
            diffs: &[],
            moved: Some(&BTreeSet::new()),
            tracked: &[],
            read: &|_, _| None,
        });
        assert_eq!(picked(&s), ["s3.sh"]);
        assert_eq!(s.unmeasured, 1);
    }

    #[test]
    fn build_inputs_select_what_their_crate_reaches_and_the_root_ones_everything() {
        let tracked: Vec<String> = [
            "crates/x/Cargo.toml",
            "crates/y/Cargo.toml",
            "crates/z/Cargo.toml",
        ]
        .map(String::from)
        .to_vec();
        let read = |p: &str, _: bool| match p {
            "crates/x/Cargo.toml" => {
                Some("[package]\nname = \"mx\"\n[dependencies]\nserde = \"1\"\n".to_string())
            }
            "crates/y/Cargo.toml" => Some(
                "[package]\nname = \"my\"\n[dependencies]\nmx = { path = \"../x\" }\n".to_string(),
            ),
            "crates/z/Cargo.toml" => Some("[package]\nname = \"mz\"\n".to_string()),
            _ => None,
        };
        let r = reaches("crates/x", &tracked, &read);
        assert_eq!(
            r,
            BTreeSet::from(["crates/x".to_string(), "crates/y".to_string()])
        );
        let d = "diff --git a/crates/x/Cargo.toml b/crates/x/Cargo.toml\n--- a/crates/x/Cargo.toml\n+++ b/crates/x/Cargo.toml\n@@ -1 +1 @@\n-a\n+b\n";
        let m = map();
        let sc = scripts();
        let diffs = parse_diff(d);
        let s = select(&Ctx {
            map: Some(&m),
            scripts: &sc,
            diffs: &diffs,
            moved: Some(&BTreeSet::new()),
            tracked: &tracked,
            read: &read,
        });
        // s1 and s2 ran files of x, s2 also of y; s3 ran nothing.
        assert_eq!(picked(&s), ["s1.sh", "s2.sh"]);
        for root in [
            "Cargo.lock",
            "Cargo.toml",
            "rust-toolchain.toml",
            ".cargo/config.toml",
        ] {
            let d = d.replace("crates/x/Cargo.toml", root);
            let diffs = parse_diff(&d);
            let s = select(&Ctx {
                map: Some(&m),
                scripts: &sc,
                diffs: &diffs,
                moved: Some(&BTreeSet::new()),
                tracked: &tracked,
                read: &read,
            });
            assert!(s.all.is_some(), "{root}");
        }
    }

    #[test]
    fn a_trace_gives_the_tracked_files_a_script_opened_and_not_the_toolchains() {
        let root = Path::new("/w/repo");
        let tracked: BTreeSet<String> = [
            "docs/a.md",
            "scripts/x.sh",
            "crates/q/src/lib.rs",
            "Cargo.toml",
        ]
        .map(String::from)
        .into();
        let trace = "\
10 execve(\"/usr/bin/bash\", [\"bash\", \"s.sh\"], 0x0) = 0
10 openat(AT_FDCWD, \"scripts/x.sh\", O_RDONLY) = 3
11 execve(\"/home/u/.cargo/bin/cargo\", [\"cargo\"], 0x0) = 0
11 openat(AT_FDCWD, \"/w/repo/crates/q/src/lib.rs\", O_RDONLY) = 4
10 openat(AT_FDCWD, \"/w/repo/docs/a.md\", O_RDONLY) = 5
10 openat(AT_FDCWD, \"/w/repo/docs/missing.md\", O_RDONLY) = -1 ENOENT (No such file or directory)
10 openat(7</w/repo/docs>, \"a.md\", O_RDONLY) = 6
10 openat(AT_FDCWD, \"/w/repo/Cargo.toml\", O_RDONLY) = 6
10 openat(AT_FDCWD, \"/etc/passwd\", O_RDONLY) = 7
";
        let r = traced_reads(trace, root, &tracked);
        assert_eq!(
            r,
            BTreeSet::from(["docs/a.md".to_string(), "scripts/x.sh".to_string()])
        );
    }

    #[test]
    fn a_coverage_export_gives_executed_functions_and_files() {
        let json = r#"{"data":[{"functions":[
          {"name":"_ZN2mx1a3foo17h0123456789abcdefE","count":3,"filenames":["/r/crates/x/src/a.rs"]},
          {"name":"_ZN2mx1a3bar17h0123456789abcdefE","count":0,"filenames":["/r/crates/x/src/a.rs"]},
          {"name":"_ZN2mx1b3baz17h0123456789abcdefE","count":1,"filenames":["/r/crates/x/tests/t.rs"]},
          {"name":"_ZN3std2io3foo17h0123456789abcdefE","count":1,"filenames":["/rustc/abc/library/std/src/io.rs"]}]}]}"#;
        let (f, files) =
            crate::covmap::read_export(json.as_bytes(), Path::new("/r"), in_exit_map).unwrap();
        assert_eq!(
            f,
            BTreeSet::from([
                "crates/x/src/a.rs::foo".to_string(),
                "crates/x/tests/t.rs::baz".to_string()
            ])
        );
        assert_eq!(files.len(), 2);
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        let mut all = vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        all.extend_from_slice(args);
        git_in_dir(dir, &all, None).unwrap()
    }

    #[test]
    fn a_local_run_is_given_a_selection_file_only_for_the_changed_exit_scripts_runner() {
        let d = tempfile::tempdir().unwrap();
        let w = d.path().join("w");
        std::fs::create_dir_all(w.join("scripts/exit")).unwrap();
        sh(&w, &["init", "-q", "-b", "main"]);
        std::fs::write(w.join("scripts/exit/s1.sh"), "echo 1\n").unwrap();
        sh(&w, &["add", "-A"]);
        sh(&w, &["commit", "-q", "-m", "base"]);
        let data = d.path().join("data");
        let mut env = vec![("MASON_BASE".to_string(), "HEAD".to_string())];
        // Another command gets nothing; so does a check that names its scripts.
        provide_in(&data, None, "cargo test", &w, "a", &mut env);
        let only = "MASON_EXIT_ONLY='x' bash scripts/run-changed-exit-scripts.sh";
        provide_in(&data, None, only, &w, "a", &mut env);
        assert_eq!(env.len(), 1);
        // The runner, with no map yet: a file that says every script runs.
        let runner = "bash scripts/run-changed-exit-scripts.sh";
        provide_in(&data, None, runner, &w, "run/1", &mut env);
        let file = env
            .iter()
            .find(|(k, _)| k == SELECTION_ENV)
            .unwrap()
            .1
            .clone();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("no coverage map yet; running all 1"),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "all"));
        // Asked again, it keeps the file it has.
        let n = env.len();
        provide_in(&data, None, runner, &w, "run/1", &mut env);
        assert_eq!(env.len(), n);
        // The runner named through the gate directory is still the runner (#2380).
        let gated = "bash \"${MASON_GATES:-.}/scripts/run-changed-exit-scripts.sh\"";
        let mut env2 = vec![("MASON_BASE".to_string(), "HEAD".to_string())];
        provide_in(&data, None, gated, &w, "run/2", &mut env2);
        assert!(env2.iter().any(|(k, _)| k == SELECTION_ENV));
    }

    #[test]
    fn a_decision_reads_the_diff_and_the_scripts_from_a_repository() {
        let d = tempfile::tempdir().unwrap();
        let w = d.path();
        sh(w, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(w.join("scripts/exit")).unwrap();
        std::fs::create_dir_all(w.join("crates/x/src")).unwrap();
        std::fs::write(w.join("crates/x/src/a.rs"), A_TEXT).unwrap();
        for i in 1..=3 {
            std::fs::write(
                w.join(format!("scripts/exit/s{i}.sh")),
                format!("#!/bin/bash\n# c\necho {i}\n"),
            )
            .unwrap();
        }
        std::fs::write(w.join("scripts/exit/s4-real.sh"), "echo real\n").unwrap();
        sh(w, &["add", "-A"]);
        sh(w, &["commit", "-q", "-m", "base"]);
        let base = sh(w, &["rev-parse", "HEAD"]);
        let mut m = map();
        for i in 1..=3u64 {
            let t = format!("#!/bin/bash\n# c\necho {i}\n");
            m.scripts
                .get_mut(&format!("scripts/exit/s{i}.sh"))
                .unwrap()
                .hash = script_hash(&t);
        }
        m.commit = base.clone();
        // A body edit in foo (s1's function), a new script, and a comment-only edit of s3.
        std::fs::write(
            w.join("crates/x/src/a.rs"),
            A_TEXT.replace("    1;", "    9;"),
        )
        .unwrap();
        std::fs::write(w.join("scripts/exit/s5.sh"), "echo new\n").unwrap();
        std::fs::write(
            w.join("scripts/exit/s3.sh"),
            "#!/bin/bash\n# other comment\n\necho 3\n",
        )
        .unwrap();
        sh(w, &["add", "-A"]);
        sh(w, &["commit", "-q", "-m", "change"]);
        let head = sh(w, &["rev-parse", "HEAD"]);
        let run = |a: &[&str], i: Option<&[u8]>| git_in_dir(w, a, i);
        let (sel, every) = decide(&run, Some(&m), &base, &head, None).unwrap();
        assert_eq!(
            every.len(),
            4,
            "the -real script is not runnable: {every:?}"
        );
        assert_eq!(picked(&sel), ["s1.sh", "s5.sh"], "{:?}", sel.picked);
        assert_eq!(sel.total, 4);
        // Without a map every script runs, and the file says so.
        let (none, _) = decide(&run, None, &base, &head, None).unwrap();
        assert!(none.all.is_some());
        // `only` leaves out files of the diff that are not the branch's.
        let only_new = ["scripts/exit/s5.sh".to_string()];
        let (only, _) = decide(&run, Some(&m), &base, &head, Some(&only_new)).unwrap();
        assert_eq!(picked(&only), ["s5.sh"]);
    }
    fn paths(v: &[&str]) -> Vec<String> {
        v.iter().map(|p| format!("scripts/exit/{p}.sh")).collect()
    }

    #[test]
    fn a_check_runs_only_the_scripts_its_change_adds_or_edits() {
        let sel = check_selection(&paths(&["s1719", "s1650"]), &[]);
        assert!(sel.all.is_none());
        assert_eq!(picked(&sel), ["s1650.sh", "s1719.sh"]);
        assert_eq!(
            check_words(&sel),
            "exit-scripts: 2 script(s): your own (s1650, s1719). The test step runs the same; the \
             scripts your change may affect run in the landing batch."
        );
        let none = check_selection(&[], &[]);
        assert!(none.picked.is_empty() && none.all.is_none());
        assert_eq!(
            check_words(&none),
            "exit-scripts: not run here, your change adds or edits no exit script; the test step \
             runs none either, and the landing batch runs the ones it may affect."
        );
    }

    #[test]
    fn the_selection_file_names_the_changes_own_scripts_first() {
        let sel = check_selection(&paths(&["s9"]), &paths(&["s2", "s5"]));
        let listed: Vec<String> = sel
            .render()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(String::from)
            .collect();
        assert_eq!(listed, paths(&["s9", "s2", "s5"]));
    }

    #[test]
    fn a_check_adds_the_scripts_that_were_red_for_the_task() {
        let sel = check_selection(&paths(&["s5"]), &paths(&["s2", "s5"]));
        assert_eq!(picked(&sel), ["s2.sh", "s5.sh"]);
        assert_eq!(sel.picked["scripts/exit/s5.sh"], "your own");
        assert!(check_words(&sel).contains("your own (s5), and failed in your last run (s2)"));
        let only_red = check_selection(&[], &paths(&["s3"]));
        assert!(
            check_words(&only_red).starts_with("exit-scripts: 1 script(s): failed in your last")
        );
    }

    #[test]
    fn cargo_lock_in_the_diff_widens_the_test_step_and_not_the_check() {
        // The test step's selection of this diff is what it was: every script.
        let m = map();
        let sc = scripts();
        let d = "diff --git a/Cargo.lock b/Cargo.lock\n--- a/Cargo.lock\n+++ b/Cargo.lock\n@@ -1 +1 @@\n-a\n+b\n";
        let diffs = parse_diff(d);
        let step = select(&Ctx {
            map: Some(&m),
            scripts: &sc,
            diffs: &diffs,
            moved: Some(&BTreeSet::new()),
            tracked: &[],
            read: &|_: &str, _: bool| None,
        });
        assert!(step.all.is_some());
        assert_eq!(step.scripts(&sc.keys().cloned().collect()).len(), 3);
        // The check for the same change has no script of its own: nothing runs there, and no map
        // or run-everything fallback applies to it.
        let check = check_selection(&[], &[]);
        assert!(check.all.is_none() && check.picked.is_empty());
        assert!(check.scripts(&sc.keys().cloned().collect()).is_empty());
        // And the test step of a change with no map is still every script.
        let no_map = select(&Ctx {
            map: None,
            scripts: &sc,
            diffs: &diffs,
            moved: None,
            tracked: &[],
            read: &|_: &str, _: bool| None,
        });
        assert!(no_map.all.is_some());
    }

    fn fit_jobs(own: &[&str], picks: &[&str], alone: &str, target_s: u64, jobs: u32) -> LandingFit {
        let mut sel = Selection::default();
        for p in paths(picks) {
            sel.picked.insert(p, "executed".into());
        }
        let weights = own
            .iter()
            .chain(picks)
            .map(|i| (i.to_string(), 100))
            .collect();
        landing_fit_jobs(
            &paths(own),
            &[],
            Some(&sel),
            true,
            &[],
            &|_| false,
            &|p| script_id(p) == alone,
            &weights,
            &BTreeMap::new(),
            200,
            target_s,
            jobs,
        )
    }

    #[test]
    fn landing_fit_counts_the_limit_for_each_of_the_jobs() {
        let ids = ["s1", "s2", "s3", "s4", "s5"];
        assert_eq!(fit_jobs(&[], &ids, "", 200, 1).run, paths(&["s1", "s2"]));
        // A second job counts for three quarters of its 200 s: 350 s in all.
        let two = fit_jobs(&[], &ids, "", 200, 2);
        assert_eq!(two.run, paths(&["s1", "s2", "s3"]));
        assert_eq!(two.left, paths(&["s4", "s5"]));
    }

    #[test]
    fn landing_fit_counts_an_alone_script_against_every_job() {
        let picks = ["s2", "s3", "s4", "s5", "s6"];
        // Three lanes planned for 240 s are 600 s of script time: the batch's own s1 alone takes
        // 3 x 100 of them, so three others fit beside it; unmarked it takes 100 and all five do.
        let got = fit_jobs(&["s1"], &picks, "s1", 240, 3);
        assert_eq!(got.run, paths(&["s1", "s2", "s3", "s4"]));
        assert_eq!(got.left, paths(&["s5", "s6"]));
        assert!(fit_jobs(&["s1"], &picks, "", 240, 3).left.is_empty());
        // With one job the mark costs nothing extra.
        assert_eq!(
            fit_jobs(&["s1"], &picks, "s1", 240, 1).run,
            paths(&["s1", "s2"])
        );
    }

    /// The tier as landing calls it: four jobs, the real limit and target, every script 100 s.
    fn fit_landing(own: &[String], red: &[String], picks: &[String]) -> LandingFit {
        let mut sel = Selection::default();
        for p in picks {
            sel.picked.insert(p.clone(), "executed".into());
        }
        let weights = own
            .iter()
            .chain(red)
            .chain(picks)
            .map(|p| (script_id(p).to_string(), 100))
            .collect();
        landing_fit_jobs(
            own,
            red,
            Some(&sel),
            true,
            &[],
            &|_| false,
            &|_| false,
            &weights,
            &BTreeMap::new(),
            LANDING_BUDGET_S,
            LANDING_TARGET_S,
            4,
        )
    }

    fn numbered(ids: std::ops::Range<u32>) -> Vec<String> {
        ids.map(|i| format!("scripts/exit/s{i}.sh")).collect()
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[test]
    fn landing_fit_holds_the_maps_picks_to_the_target() {
        let picks = numbered(100..200);
        let got = fit_landing(&[], &[], &picks);
        // 600 s x (1 + 3 x 0.75) = 1950 s of script time: 19 scripts, not the 43 of the limit.
        assert_eq!(got.run.len(), 19);
        assert!(got.run.len() as u64 * 100 / 4 < LANDING_TARGET_S);
        assert_eq!(sorted([got.run, got.left].concat()), picks);
    }

    #[test]
    fn landing_fit_runs_own_and_red_scripts_beyond_the_target() {
        // The batch's own alone are over the target: all run, and no pick joins them.
        let own = numbered(100..125);
        let picks = numbered(200..203);
        let got = fit_landing(&own, &[], &picks);
        assert_eq!(sorted(got.run), own);
        assert_eq!(sorted(got.left), picks);
        // Reds run beyond the target, up to the limit (4 x 1080 s: 43 scripts).
        let red = numbered(300..350);
        let got = fit_landing(&[], &red, &picks);
        assert_eq!(got.run.len(), 43);
        assert!(got.run.iter().all(|p| red.contains(p)));
        assert_eq!(
            sorted([got.run, got.left].concat()),
            sorted([picks, red].concat())
        );
    }

    #[test]
    fn landing_fit_note_counts_jobs_and_measured() {
        let fit = LandingFit {
            run: paths(&["s1", "s2", "s3"]),
            left: paths(&["s4", "s5"]),
        };
        assert_eq!(
            landing_fit_note(&fit, 4, &|id| id == "s1" || id == "s3" || id == "s4"),
            "exit scripts: 3 of 5 at landing, 4 at a time, 2 with measured times; 2 owed to the \
             post-land run; map picks planned for 600 s"
        );
    }
}
