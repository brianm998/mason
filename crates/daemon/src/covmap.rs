// SPDX-License-Identifier: GPL-3.0-or-later

//! A run-time coverage map of every cargo test of the workspace (#656, decisions 0721, 1655).
//!
//! Which tests a change can affect is not something a word scan can say: every integration test
//! of the daemon boots a daemon. So a job builds the workspace with `-C instrument-coverage`,
//! runs each test of every test binary (each library's and binary's unit tests and each
//! integration target) on its own with its own profile directory, and keeps per test the
//! functions it executed (`path::fn` keys) and, where `strace` is there, the tracked files it
//! opened. Per function and per file outside functions it also keeps a hash of the text it saw,
//! so a later map can carry over every entry whose functions did not change (decision 1655), and
//! so selection can see a test whose own text differs now. Selection (`affected.rs`) uses the map
//! where it knows and runs the test, or the whole binary, where it does not.

use crate::affected::Pkg;
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserializer;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub use crate::covtext::hash_text;

/// The file format this code writes. A file with no `version=` line is the `it`-only format of
/// before decision 1655 (version 1): it decodes as a map that covers `mason-daemon/it` and
/// nothing else.
pub const FORMAT: u32 = 2;

/// The binary the version 1 format was about.
const LEGACY_BIN: &str = "mason-daemon/it";

/// Where the daemon keeps the map file, set once at start. `None`: no map is ever used.
static DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

pub fn file_in(dir: &Path) -> PathBuf {
    dir.join("covmap.kv")
}

/// The map file's usable contents now: present and readable, whatever its age. Staleness is
/// judged per test (function and file hashes), so age adds only a cliff; an old map raises
/// [`stale_alert`] instead (decision 2618, which amends the 7-day age).
pub fn load_fresh(now_secs: u64) -> Option<CoverageMap> {
    load_from(DIR.get()?, now_secs)
}

fn load_from(dir: &Path, _now_secs: u64) -> Option<CoverageMap> {
    let text = std::fs::read_to_string(file_in(dir)).ok()?;
    CoverageMap::decode(&text)
}

/// The id of a test binary: `pkg/lib` (unit tests of the library), `pkg/bin:name` (of a binary),
/// `pkg/target` (an integration test target).
pub fn bin_id(pkg: &str, kind: &str, name: &str) -> String {
    match kind {
        "lib" | "rlib" | "proc-macro" | "dylib" | "cdylib" | "staticlib" => format!("{pkg}/lib"),
        "bin" => format!("{pkg}/bin:{name}"),
        _ => format!("{pkg}/{name}"),
    }
}

/// The key of a test in the map: its binary, a slash, its full libtest name.
pub fn test_key(bin: &str, name: &str) -> String {
    format!("{bin}/{name}")
}

/// A test key split into its binary and its name. The binary is the package and the target, and
/// neither holds a `/`.
pub fn split_key(key: &str) -> Option<(&str, &str)> {
    let first = key.find('/')?;
    let second = first + 1 + key[first + 1..].find('/')?;
    Some((&key[..second], &key[second + 1..]))
}

/// What a test did, as ids into the map's symbol table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Entry {
    /// The functions it executed, sorted.
    fns: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverageMap {
    /// The commit the map was made on.
    pub commit: String,
    /// Unix seconds.
    pub made_at: u64,
    /// [`FORMAT`], or 1 for a map decoded from the old `it`-only format.
    pub version: u32,
    /// The binaries the map covers (see [`bin_id`]) and each one's root source file.
    pub bins: BTreeMap<String, String>,
    /// Whether the read records are of this map's own commit: the job could record which files
    /// the tests opened (`strace` was there). Without it the landing batch takes no answer about
    /// a changed file that is not Rust.
    pub reads_measured: bool,
    /// The commit and time (unix seconds) the read records were last measured at, when that was
    /// not this map's own run; empty and 0 otherwise (see [`CoverageMap::reads_base`]).
    pub reads_commit: String,
    pub reads_at: u64,
    /// Per binary, the non-Rust files its compilation read (`include_str!` and the like), from
    /// the compiler's dependency file. A change to one reaches the whole binary.
    pub inputs: BTreeMap<String, BTreeSet<String>>,
    /// Function key -> hash of the function's text when the map was made ([`crate::covtext`]).
    pub fn_hashes: BTreeMap<String, u64>,
    /// Rust file -> hash of what it holds outside its functions, for every Rust file of the
    /// workspace at the map's commit. A file in it is one the map knows.
    pub file_hashes: BTreeMap<String, u64>,
    /// Version 1 only: module of the `it` target -> hash of the module's text.
    pub mod_hashes: BTreeMap<String, u64>,
    /// Tests the job listed but did not finish measuring, as test keys, or `bin/module::` for a
    /// whole module of a version 1 map. Selection always runs them: nothing is known of them.
    pub pending: BTreeSet<String>,
    /// The pending tests that are pending on purpose (over [`TEST_LIMIT_SECS`], or one the job
    /// does not measure): selection runs them like the rest, but they are no work left.
    pub never: BTreeSet<String>,
    /// Per pending test, when (unix seconds) it first went without a measurement: the next run
    /// starts with the oldest.
    pub waiting: BTreeMap<String, u64>,
    /// Per test, the seconds measuring it took the last time it was measured.
    pub took: BTreeMap<String, u32>,
    syms: Vec<String>,
    sym_ix: BTreeMap<String, u32>,
    tests: BTreeMap<String, Entry>,
    /// The read records, kept apart from the function records (#4259): per test key, the tracked
    /// paths it opened (a directory ends in `/`), sorted. A test without one was never measured
    /// for reads; an empty one opened nothing.
    read_sets: BTreeMap<String, Vec<u32>>,
}

fn enc_ids(ids: &[u32]) -> String {
    let mut prev = 0u32;
    let mut out = vec![];
    for id in ids {
        out.push(radix36(id - prev));
        prev = *id;
    }
    out.join(" ")
}

fn radix36(mut n: u32) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut d = vec![];
    while n > 0 {
        d.push(std::char::from_digit(n % 36, 36).unwrap_or('0'));
        n /= 36;
    }
    d.iter().rev().collect()
}

fn dec_ids<'a>(words: impl Iterator<Item = &'a str>) -> Option<Vec<u32>> {
    let mut prev = 0u32;
    let mut out = vec![];
    for w in words {
        prev = prev.checked_add(u32::from_str_radix(w, 36).ok()?)?;
        out.push(prev);
    }
    Some(out)
}

impl CoverageMap {
    /// An empty map of the current format, made at `commit` at `made_at` (unix seconds).
    pub fn new(commit: &str, made_at: u64) -> CoverageMap {
        CoverageMap {
            commit: commit.into(),
            made_at,
            version: FORMAT,
            ..Default::default()
        }
    }

    fn intern(&mut self, s: &str) -> u32 {
        if let Some(i) = self.sym_ix.get(s) {
            return *i;
        }
        let i = self.syms.len() as u32;
        self.syms.push(s.to_string());
        self.sym_ix.insert(s.to_string(), i);
        i
    }

    /// Record a measured test of `bin`: `name` is its full libtest name, `fns` the functions it
    /// executed ([`fn_key`]), `reads` the tracked paths it opened.
    pub fn insert_test(
        &mut self,
        bin: &str,
        name: &str,
        fns: &BTreeSet<String>,
        reads: &BTreeSet<String>,
    ) {
        let mut f: Vec<u32> = fns.iter().map(|k| self.intern(k)).collect();
        f.sort_unstable();
        let key = test_key(bin, name);
        // Without `strace` nothing was measured: no record, not an empty one.
        if self.reads_measured || !reads.is_empty() {
            self.set_reads(&key, reads.iter().map(String::as_str));
        }
        self.tests.insert(key, Entry { fns: f });
    }

    fn set_reads<'a>(&mut self, key: &str, reads: impl Iterator<Item = &'a str>) {
        let mut r: Vec<u32> = reads.map(|k| self.intern(k)).collect();
        r.sort_unstable();
        self.read_sets.insert(key.to_string(), r);
    }

    /// Does test `key` have a read record?
    pub fn has_reads(&self, key: &str) -> bool {
        self.read_sets.contains_key(key)
    }

    /// The commit and time the read records were measured at; `None` when none ever were.
    pub fn reads_base(&self) -> Option<(&str, u64)> {
        if self.reads_at > 0 {
            Some((&self.reads_commit, self.reads_at))
        } else {
            self.reads_measured
                .then_some((self.commit.as_str(), self.made_at))
        }
    }

    /// A map made without `strace` keeps the last measured reads of `prior`, with their commit
    /// and time. Nothing to do for a map that measured its own.
    pub fn keep_reads(&mut self, prior: &CoverageMap) {
        if self.reads_measured {
            return;
        }
        let Some((commit, at)) = prior.reads_base() else {
            return;
        };
        self.reads_commit = commit.to_string();
        self.reads_at = at;
        for key in prior.read_sets.keys() {
            self.set_reads(key, prior.reads_of(key));
        }
    }

    /// Take the reads, and nothing else, of a run made to measure them (`from`): each test it
    /// measured gets its new record, the others keep theirs. `false`: the run had no `strace`.
    pub fn take_reads(&mut self, from: &CoverageMap) -> bool {
        if !from.reads_measured {
            return false;
        }
        for key in from.read_sets.keys() {
            self.set_reads(key, from.reads_of(key));
        }
        // Records of another commit than the map's are no answer for the landing batch.
        self.reads_measured &= self.commit == from.commit;
        self.reads_commit = from.commit.clone();
        self.reads_at = from.made_at;
        true
    }

    /// Carry a test over from `from` as it stands there.
    pub fn copy_test(&mut self, from: &CoverageMap, key: &str) {
        if !from.tests.contains_key(key) {
            return;
        }
        let fns: BTreeSet<String> = from.fns_of(key).map(String::from).collect();
        let (bin, name) = split_key(key).unwrap_or((key, ""));
        for k in &fns {
            if let Some(h) = from.fn_hashes.get(k) {
                self.fn_hashes.insert(k.clone(), *h);
            }
        }
        self.insert_test(bin, name, &fns, &BTreeSet::new());
        if from.has_reads(key) {
            self.set_reads(key, from.reads_of(key));
        }
        if let Some(t) = from.took.get(key) {
            self.took.insert(key.to_string(), *t);
        }
    }

    fn sym(&self, i: u32) -> &str {
        self.syms.get(i as usize).map_or("", String::as_str)
    }

    /// The full keys of the tests the map holds.
    pub fn test_keys(&self) -> impl Iterator<Item = &str> {
        self.tests.keys().map(String::as_str)
    }

    pub fn has_test(&self, key: &str) -> bool {
        self.tests.contains_key(key)
    }

    /// How many tests the map holds in all, and for `bin`.
    pub fn test_count(&self) -> usize {
        self.tests.len()
    }

    pub fn tests_of_bin<'a>(&'a self, bin: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        let prefix = format!("{bin}/");
        self.tests
            .keys()
            .filter(move |k| k.starts_with(&prefix))
            .map(move |k| &k[bin.len() + 1..])
    }

    /// The functions test `key` executed.
    pub fn fns_of<'a>(&'a self, key: &str) -> impl Iterator<Item = &'a str> + 'a {
        self.tests
            .get(key)
            .into_iter()
            .flat_map(|e| e.fns.iter())
            .map(|i| self.sym(*i))
    }

    /// The keys of every function some test of the map ran (`file::name`).
    pub fn fn_keys(&self) -> impl Iterator<Item = &str> {
        self.syms
            .iter()
            .map(String::as_str)
            .filter(|s| s.contains("::"))
    }

    /// The paths test `key` opened.
    pub fn reads_of<'a>(&'a self, key: &str) -> impl Iterator<Item = &'a str> + 'a {
        self.read_sets
            .get(key)
            .into_iter()
            .flatten()
            .map(|i| self.sym(*i))
    }

    /// Does the map cover binary `bin`: did the job list and measure its tests?
    pub fn covers(&self, bin: &str) -> bool {
        self.bins.contains_key(bin)
    }

    /// The tests of `bin` that executed any function of `keys`, by name.
    pub fn tests_running<'a>(&'a self, bin: &'a str, keys: &BTreeSet<String>) -> BTreeSet<&'a str> {
        let ids: BTreeSet<u32> = keys
            .iter()
            .filter_map(|k| self.sym_ix.get(k.as_str()).copied())
            .collect();
        self.tests_where(bin, |e| e.fns.iter().any(|i| ids.contains(i)))
    }

    /// The tests of `bin` that executed any function of any of `files`.
    pub fn tests_in_files<'a>(
        &'a self,
        bin: &'a str,
        files: &BTreeSet<String>,
    ) -> BTreeSet<&'a str> {
        let prefixes: Vec<String> = files.iter().map(|f| format!("{f}::")).collect();
        let ids: BTreeSet<u32> = self
            .syms
            .iter()
            .enumerate()
            .filter(|(_, s)| prefixes.iter().any(|p| s.starts_with(p.as_str())))
            .map(|(i, _)| i as u32)
            .collect();
        self.tests_where(bin, |e| e.fns.iter().any(|i| ids.contains(i)))
    }

    /// The tests of `bin` that opened `path` (a directory with a trailing slash).
    pub fn tests_reading<'a>(&'a self, bin: &'a str, path: &str) -> BTreeSet<&'a str> {
        let Some(id) = self.sym_ix.get(path).copied() else {
            return BTreeSet::new();
        };
        self.tests_that_read(bin, |r| r.binary_search(&id).is_ok())
    }

    /// The tests of `bin` that started a binary of any package in `pkgs` (`exec:<pkg>/<bin>`
    /// reads).
    pub fn tests_executing<'a>(&'a self, bin: &'a str, pkgs: &BTreeSet<&str>) -> BTreeSet<&'a str> {
        let ids: BTreeSet<u32> = self
            .syms
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.strip_prefix("exec:")
                    .and_then(|r| r.split_once('/'))
                    .is_some_and(|(p, _)| pkgs.contains(p))
            })
            .map(|(i, _)| i as u32)
            .collect();
        if ids.is_empty() {
            return BTreeSet::new();
        }
        self.tests_that_read(bin, |e| e.iter().any(|r| ids.contains(r)))
    }

    /// Rust source files that most of `bin`'s tests open: shared setup (a harness, a spawned
    /// daemon, a fixture copy) reads them, not the tests' own bodies. More than half of at least
    /// [`AMBIENT_MIN_TESTS`] tests. A change to one is judged by its changed functions and
    /// residue like any source file, so such reads pick nothing.
    pub fn ambient_reads(&self, bin: &str) -> BTreeSet<&str> {
        let prefix = format!("{bin}/");
        let mut n = 0usize;
        let mut count: BTreeMap<u32, usize> = BTreeMap::new();
        for (_, e) in self
            .read_sets
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
        {
            n += 1;
            for r in e {
                *count.entry(*r).or_default() += 1;
            }
        }
        if n < AMBIENT_MIN_TESTS {
            return BTreeSet::new();
        }
        count
            .into_iter()
            .filter(|(_, c)| *c * 2 > n)
            .map(|(i, _)| self.syms[i as usize].as_str())
            .filter(|p| p.ends_with(".rs"))
            .collect()
    }

    fn tests_where<'a>(&'a self, bin: &'a str, f: impl Fn(&Entry) -> bool) -> BTreeSet<&'a str> {
        let prefix = format!("{bin}/");
        self.tests
            .iter()
            .filter(|(k, e)| k.starts_with(&prefix) && f(e))
            .map(|(k, _)| &k[prefix.len()..])
            .collect()
    }

    fn tests_that_read<'a>(
        &'a self,
        bin: &'a str,
        f: impl Fn(&[u32]) -> bool,
    ) -> BTreeSet<&'a str> {
        let prefix = format!("{bin}/");
        self.read_sets
            .iter()
            .filter(|(k, r)| k.starts_with(&prefix) && f(r))
            .map(|(k, _)| &k[prefix.len()..])
            .collect()
    }

    /// Does the map know `file`: has it a hash for it or a test that ran a function in it?
    pub fn knows(&self, file: &str) -> bool {
        self.file_hashes.contains_key(file) || {
            let p = format!("{file}::");
            self.syms.iter().any(|s| s.starts_with(&p))
        }
    }

    /// The pending tests a refresh still has to measure: all but the ones in `never`.
    pub fn work_left(&self) -> usize {
        self.pending
            .iter()
            .filter(|k| !self.never.contains(*k))
            .count()
    }

    /// The pending tests that are not measurable.
    pub fn not_measurable(&self) -> usize {
        self.pending.len() - self.work_left()
    }

    /// Date and mark this map's pending tests from the map it followed: a test already pending
    /// there keeps its place in line (and its mark), a newly pending one waits from `made_at`,
    /// and the seconds a measurement took are kept.
    pub fn date_pending(&mut self, prior: Option<&CoverageMap>) {
        for k in &self.pending {
            let since = match prior {
                Some(p) if p.pending.contains(k) => *p.waiting.get(k).unwrap_or(&p.made_at),
                _ => *self.waiting.get(k).unwrap_or(&self.made_at),
            };
            self.waiting.insert(k.clone(), since);
            if let Some(p) = prior {
                if p.never.contains(k) {
                    self.never.insert(k.clone());
                }
                if let Some(t) = p.took.get(k) {
                    self.took.entry(k.clone()).or_insert(*t);
                }
            }
        }
    }

    /// Did a run stop before every test was measured?
    pub fn partial(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The old `it`-only format (no function hashes: a test's own text is judged by its module's).
    pub fn legacy(&self) -> bool {
        self.version < 2
    }

    pub fn encode(&self) -> String {
        let mut s = format!(
            "version={FORMAT}\ncommit={}\nmade_at={}\nreads={}\n",
            self.commit,
            self.made_at,
            u8::from(self.reads_measured)
        );
        if self.reads_at > 0 {
            s.push_str(&format!(
                "reads_commit={}\nreads_at={}\n",
                self.reads_commit, self.reads_at
            ));
        }
        for (b, root) in &self.bins {
            s.push_str(&format!("bin {b} {root}\n"));
        }
        for (b, files) in &self.inputs {
            let f: Vec<&str> = files.iter().map(String::as_str).collect();
            s.push_str(&format!("input {b} {}\n", f.join(" ")));
        }
        for (f, h) in &self.file_hashes {
            s.push_str(&format!("file {f} {h}\n"));
        }
        for (i, sym) in self.syms.iter().enumerate() {
            let _ = i;
            match self.fn_hashes.get(sym) {
                Some(h) => s.push_str(&format!("f {h} {sym}\n")),
                None if sym.contains("::") => s.push_str(&format!("f 0 {sym}\n")),
                None => s.push_str(&format!("p {sym}\n")),
            }
        }
        for (k, e) in &self.tests {
            s.push_str(&format!("test {k} {}\n", enc_ids(&e.fns)));
        }
        for (k, r) in &self.read_sets {
            s.push_str(&format!("read {k} {}\n", enc_ids(r)));
        }
        for k in &self.pending {
            s.push_str(&format!("pending {k}\n"));
        }
        for k in &self.never {
            s.push_str(&format!("never {k}\n"));
        }
        for (k, at) in &self.waiting {
            s.push_str(&format!("wait {at} {k}\n"));
        }
        for (k, secs) in &self.took {
            s.push_str(&format!("secs {secs} {k}\n"));
        }
        s
    }

    pub fn decode(text: &str) -> Option<CoverageMap> {
        if text.lines().any(|l| l.starts_with("version=")) {
            Self::decode_v2(text)
        } else {
            Self::decode_v1(text)
        }
    }

    fn decode_v2(text: &str) -> Option<CoverageMap> {
        let mut m = CoverageMap::default();
        let mut seen = 0;
        for line in text.lines() {
            if let Some(r) = line.strip_prefix("bin ") {
                let mut w = r.split_whitespace();
                let b = w.next()?.to_string();
                m.bins.insert(b, w.next().unwrap_or("").to_string());
            } else if let Some(r) = line.strip_prefix("input ") {
                let mut w = r.split_whitespace();
                let b = w.next()?.to_string();
                m.inputs.insert(b, w.map(String::from).collect());
            } else if let Some(r) = line.strip_prefix("file ") {
                let mut w = r.split_whitespace();
                let f = w.next()?.to_string();
                m.file_hashes.insert(f, w.next()?.parse().ok()?);
            } else if let Some(r) = line.strip_prefix("f ") {
                let (h, k) = r.split_once(' ')?;
                let h: u64 = h.parse().ok()?;
                let k = k.trim();
                let i = m.intern(k);
                if h != 0 {
                    m.fn_hashes.insert(m.sym(i).to_string(), h);
                }
            } else if let Some(r) = line.strip_prefix("p ") {
                m.intern(r.trim());
            } else if let Some(r) = line.strip_prefix("test ") {
                let (k, ids) = r.split_once(' ')?;
                let (f, rd) = ids.split_once('|').unwrap_or((ids, ""));
                let fns = dec_ids(f.split_whitespace())?;
                // Reads on the test line: the format before #4259.
                let reads = dec_ids(rd.split_whitespace())?;
                let max = m.syms.len() as u32;
                if fns.iter().chain(&reads).any(|i| *i >= max) {
                    return None;
                }
                if !reads.is_empty() || (m.reads_measured && ids.contains('|')) {
                    m.read_sets.insert(k.to_string(), reads);
                }
                m.tests.insert(k.to_string(), Entry { fns });
            } else if let Some(r) = line.strip_prefix("read ") {
                let (k, ids) = r.split_once(' ').unwrap_or((r, ""));
                let reads = dec_ids(ids.split_whitespace())?;
                if reads.iter().any(|i| *i >= m.syms.len() as u32) {
                    return None;
                }
                m.read_sets.insert(k.to_string(), reads);
            } else if let Some(r) = line.strip_prefix("pending ") {
                m.pending.insert(r.trim().to_string());
            } else if let Some(r) = line.strip_prefix("never ") {
                m.never.insert(r.trim().to_string());
            } else if let Some(r) = line.strip_prefix("wait ") {
                let (at, k) = r.split_once(' ')?;
                m.waiting.insert(k.trim().to_string(), at.parse().ok()?);
            } else if let Some(r) = line.strip_prefix("secs ") {
                let (secs, k) = r.split_once(' ')?;
                m.took.insert(k.trim().to_string(), secs.parse().ok()?);
            } else if let Some((k, v)) = line.split_once('=') {
                match k {
                    "version" => {
                        m.version = v.parse().ok()?;
                        if m.version != FORMAT {
                            return None;
                        }
                    }
                    "commit" => m.commit = v.into(),
                    "made_at" => m.made_at = v.parse().ok()?,
                    "reads" => m.reads_measured = v == "1",
                    "reads_commit" => m.reads_commit = v.into(),
                    "reads_at" => m.reads_at = v.parse().ok()?,
                    _ => continue,
                }
                seen += 1;
            }
        }
        (seen >= 3 && !m.commit.is_empty()).then_some(m)
    }

    /// The format before decision 1655: one `it` target, `mod`/`hash`/`test`/`pending` lines.
    fn decode_v1(text: &str) -> Option<CoverageMap> {
        let mut m = CoverageMap {
            version: 1,
            ..Default::default()
        };
        let mut target = String::new();
        let mut seen = 0;
        for line in text.lines() {
            if let Some(r) = line.strip_prefix("mod ") {
                // The files a module had a covered line in: the map knows them (hash 0).
                for f in r.split_whitespace().skip(1) {
                    m.file_hashes.entry(f.to_string()).or_insert(0);
                }
            } else if let Some(r) = line.strip_prefix("hash ") {
                let mut w = r.split_whitespace();
                let name = w.next()?.to_string();
                m.mod_hashes.insert(name, w.next()?.parse().ok()?);
            } else if let Some(r) = line.strip_prefix("pending ") {
                let name = r.split_whitespace().next()?;
                m.pending.insert(format!("{LEGACY_BIN}/{name}::"));
            } else if let Some(r) = line.strip_prefix("test ") {
                let mut w = r.split_whitespace();
                let name = w.next()?.to_string();
                let fns: BTreeSet<String> = w.map(String::from).collect();
                m.insert_test(LEGACY_BIN, &name, &fns, &BTreeSet::new());
            } else if let Some((k, v)) = line.split_once('=') {
                match k {
                    "commit" => m.commit = v.into(),
                    "made_at" => m.made_at = v.parse().ok()?,
                    "target" => target = v.into(),
                    "main_hash" => {}
                    _ => continue,
                }
                seen += 1;
            }
        }
        m.bins.insert(LEGACY_BIN.to_string(), target);
        (seen >= 4 && !m.commit.is_empty()).then_some(m)
    }

    /// Put in `other`'s tests, hashes and the rest (shards of one map, or an older map's entries).
    pub fn absorb(&mut self, other: &CoverageMap) {
        self.reads_measured |= other.reads_measured;
        if other.reads_at > self.reads_at {
            self.reads_at = other.reads_at;
            self.reads_commit = other.reads_commit.clone();
        }
        for (b, r) in &other.bins {
            self.bins.entry(b.clone()).or_insert_with(|| r.clone());
        }
        for (b, f) in &other.inputs {
            self.inputs
                .entry(b.clone())
                .or_default()
                .extend(f.iter().cloned());
        }
        for (f, h) in &other.file_hashes {
            self.file_hashes.entry(f.clone()).or_insert(*h);
        }
        for (k, h) in &other.fn_hashes {
            self.fn_hashes.entry(k.clone()).or_insert(*h);
        }
        self.pending.extend(other.pending.iter().cloned());
        self.never.extend(other.never.iter().cloned());
        for (k, at) in &other.waiting {
            let e = self.waiting.entry(k.clone()).or_insert(*at);
            *e = (*e).min(*at);
        }
        for (k, secs) in &other.took {
            self.took.entry(k.clone()).or_insert(*secs);
        }
        let keys: Vec<String> = other.tests.keys().cloned().collect();
        for k in keys {
            if !self.tests.contains_key(&k) {
                self.copy_test(other, &k);
            }
        }
        for k in other.read_sets.keys() {
            if !self.read_sets.contains_key(k) {
                self.set_reads(k, other.reads_of(k));
            }
        }
        // A test one shard measured is not pending in another.
        let held: Vec<String> = self.tests.keys().cloned().collect();
        for k in held {
            self.pending.remove(&k);
            self.never.remove(&k);
            self.waiting.remove(&k);
        }
    }
}

/// The key a function has in the map: its file and its bare name. Two functions of a file with
/// one name share a key, which only widens a selection.
pub fn fn_key(file: &str, name: &str) -> String {
    format!("{file}::{name}")
}

/// The file of a function key.
pub fn key_file(key: &str) -> &str {
    key.rsplit_once("::").map_or(key, |(f, _)| f)
}

/// The bare name of a function key.
pub fn key_name(key: &str) -> &str {
    key.rsplit_once("::").map_or(key, |(_, n)| n)
}

/// The bare function name in a mangled symbol. A legacy `_ZN..E` symbol gives its last
/// length-prefixed identifier that is not the hash or a closure marker (`None` if there is none).
/// A v0 `_R..` symbol is read by its grammar and gives the name that follows `fn` in the source
/// (see `v0_fn_name`); one that cannot be read gives the whole symbol, which no source function
/// has as a name, so the tests that ran it stay stale instead of losing the link. Anything else
/// gives `None`.
pub fn bare_fn_name(sym: &str) -> Option<String> {
    if sym.starts_with("_R") {
        return Some(v0_fn_name(sym).unwrap_or_else(|| sym.to_string()));
    }
    let b = sym.as_bytes();
    let mut idents: Vec<String> = vec![];
    let mut i;
    if sym.starts_with("_ZN") {
        i = 3;
        while i < b.len() && b[i].is_ascii_digit() {
            let mut n = 0usize;
            while i < b.len() && b[i].is_ascii_digit() {
                n = n * 10 + (b[i] - b'0') as usize;
                i += 1;
            }
            idents.push(sym.get(i..i + n)?.to_string());
            i += n;
        }
    } else {
        return None;
    }
    idents.into_iter().rfind(|id| {
        let hash =
            id.len() == 17 && id.starts_with('h') && id[1..].bytes().all(|c| c.is_ascii_hexdigit());
        !hash && !id.contains('$') && !id.contains("closure") && !id.is_empty()
    })
}

/// The most nested paths, types and backrefs `V0` follows, and the most steps it takes: a
/// backref may only point back, but a chain of them can still multiply the work.
const V0_MAX_DEPTH: usize = 128;
const V0_MAX_STEPS: usize = 20_000;

/// The byte range of a name in a symbol.
type Span = (usize, usize);

/// A reader of the v0 symbol grammar (`_R<path>`), only far enough to find the function.
struct V0<'a> {
    b: &'a [u8],
    i: usize,
    steps: usize,
}

impl V0<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        if hit {
            self.i += 1;
        }
        hit
    }

    /// One more nested item: `None` past the depth or step limit.
    fn enter(&mut self, depth: usize) -> Option<()> {
        self.steps += 1;
        (depth < V0_MAX_DEPTH && self.steps < V0_MAX_STEPS).then_some(())
    }

    /// `<decimal-number>`: `0`, or a digit 1-9 and more digits.
    fn decimal(&mut self) -> Option<usize> {
        let first = self.next()?;
        if !first.is_ascii_digit() {
            return None;
        }
        let mut n = usize::from(first - b'0');
        if first != b'0' {
            while let Some(c) = self.peek().filter(u8::is_ascii_digit) {
                n = n.checked_mul(10)?.checked_add(usize::from(c - b'0'))?;
                self.i += 1;
            }
        }
        Some(n)
    }

    /// `<base-62-number>`: `_` is 0, otherwise the value plus 1.
    fn base62(&mut self) -> Option<usize> {
        let mut n = 0usize;
        if self.eat(b'_') {
            return Some(0);
        }
        loop {
            let c = self.next()?;
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'z' => c - b'a' + 10,
                b'A'..=b'Z' => c - b'A' + 36,
                b'_' => return n.checked_add(1),
                _ => return None,
            };
            n = n.checked_mul(62)?.checked_add(usize::from(d))?;
        }
    }

    /// `<undisambiguated-identifier>`: its bytes (a punycode one raw).
    fn bare_ident(&mut self) -> Option<Span> {
        self.eat(b'u');
        let n = self.decimal()?;
        self.eat(b'_');
        let start = self.i;
        let end = start.checked_add(n).filter(|e| *e <= self.b.len())?;
        self.i = end;
        Some((start, end))
    }

    /// `<identifier>`: an optional `s<base-62>_` disambiguator, then the name.
    fn ident(&mut self) -> Option<Span> {
        if self.eat(b's') {
            self.base62()?;
        }
        self.bare_ident()
    }

    /// `<impl-path>`: an optional disambiguator, then a path.
    fn impl_path(&mut self, depth: usize) -> Option<()> {
        if self.eat(b's') {
            self.base62()?;
        }
        self.path(depth).map(drop)
    }

    /// A `B<base-62>_` backref: `f` reads what it points at. It must point before the `B`.
    fn backref<T>(
        &mut self,
        at: usize,
        depth: usize,
        f: fn(&mut Self, usize) -> Option<T>,
    ) -> Option<T> {
        let target = self.base62()?.checked_add(2)?;
        if target >= at {
            return None;
        }
        let back = std::mem::replace(&mut self.i, target);
        let r = f(self, depth + 1);
        self.i = back;
        r
    }

    /// `<path>`: the name of the function it ends in, if it ends in one. `Some(None)` is a
    /// path that reads fine but names no function (a crate, a type, an impl).
    fn path(&mut self, depth: usize) -> Option<Option<Span>> {
        self.enter(depth)?;
        let at = self.i;
        match self.next()? {
            b'C' => {
                self.ident()?;
                Some(None)
            }
            b'M' => {
                self.impl_path(depth + 1)?;
                self.ty(depth + 1)?;
                Some(None)
            }
            b'X' => {
                self.impl_path(depth + 1)?;
                self.ty(depth + 1)?;
                self.path(depth + 1)?;
                Some(None)
            }
            b'Y' => {
                self.ty(depth + 1)?;
                self.path(depth + 1)?;
                Some(None)
            }
            b'N' => {
                let ns = self.next().filter(u8::is_ascii_alphabetic)?;
                let parent = self.path(depth + 1)?;
                let id = self.ident()?;
                Some(match ns {
                    // A fn or method, or a static.
                    b'v' => Some(id).filter(|(s, e)| s < e),
                    // A closure, shim or the like belongs to the function around it.
                    b'A'..=b'Z' => parent,
                    _ => None,
                })
            }
            b'I' => {
                let name = self.path(depth + 1)?;
                while self.peek()? != b'E' {
                    self.generic_arg(depth + 1)?;
                }
                self.i += 1;
                Some(name)
            }
            b'B' => self.backref(at, depth, Self::path),
            _ => None,
        }
    }

    fn generic_arg(&mut self, depth: usize) -> Option<()> {
        self.enter(depth)?;
        match self.peek()? {
            b'L' => {
                self.i += 1;
                self.base62().map(drop)
            }
            b'K' => {
                self.i += 1;
                self.constant(depth + 1)
            }
            _ => self.ty(depth + 1),
        }
    }

    /// `<const>`: a typed value, `p`, or a backref.
    fn constant(&mut self, depth: usize) -> Option<()> {
        self.enter(depth)?;
        let at = self.i;
        match self.peek()? {
            b'p' => {
                self.i += 1;
                Some(())
            }
            b'B' => {
                self.i += 1;
                self.backref(at, depth, Self::constant)
            }
            _ => {
                self.ty(depth + 1)?;
                self.eat(b'n');
                while self.peek()?.is_ascii_digit() || matches!(self.peek()?, b'a'..=b'f') {
                    self.i += 1;
                }
                self.eat(b'_').then_some(())
            }
        }
    }

    fn lifetime(&mut self) -> Option<()> {
        self.eat(b'L').then_some(())?;
        self.base62().map(drop)
    }

    fn types_until_e(&mut self, depth: usize) -> Option<()> {
        while self.peek()? != b'E' {
            self.ty(depth)?;
        }
        self.i += 1;
        Some(())
    }

    /// `<type>`.
    fn ty(&mut self, depth: usize) -> Option<()> {
        self.enter(depth)?;
        let at = self.i;
        let d = depth + 1;
        match self.peek()? {
            // Basic types; `s` is `i16` here, not a disambiguator.
            b'a'..=b'f' | b'h' | b'i' | b'j' | b'l'..=b'p' | b's'..=b'v' | b'x'..=b'z' => {
                self.i += 1;
                Some(())
            }
            b'C' | b'M' | b'X' | b'Y' | b'N' | b'I' => self.path(d).map(drop),
            b'B' => {
                self.i += 1;
                self.backref(at, depth, Self::ty)
            }
            b'A' => {
                self.i += 1;
                self.ty(d)?;
                self.constant(d)
            }
            b'S' | b'P' | b'O' => {
                self.i += 1;
                self.ty(d)
            }
            b'T' => {
                self.i += 1;
                self.types_until_e(d)
            }
            b'R' | b'Q' => {
                self.i += 1;
                if self.peek()? == b'L' {
                    self.lifetime()?;
                }
                self.ty(d)
            }
            b'F' => {
                self.i += 1;
                if self.eat(b'G') {
                    self.base62()?;
                }
                self.eat(b'U');
                if self.eat(b'K') && !self.eat(b'C') {
                    self.bare_ident()?;
                }
                self.types_until_e(d)?;
                self.ty(d)
            }
            b'D' => {
                self.i += 1;
                if self.eat(b'G') {
                    self.base62()?;
                }
                while self.peek()? != b'E' {
                    self.path(d)?;
                    while self.eat(b'p') {
                        self.bare_ident()?;
                        self.ty(d)?;
                    }
                }
                self.i += 1;
                self.lifetime()
            }
            _ => None,
        }
    }
}

/// The function a v0 symbol (`_R` and a path) is for, as the source names it after `fn`:
/// the identifier of a `Nv` path, or for a closure, shim or generic instantiation the function
/// it belongs to. `None` if the symbol cannot be read by the grammar, or names no function.
fn v0_fn_name(sym: &str) -> Option<String> {
    let mut p = V0 {
        b: sym.as_bytes(),
        i: 2,
        steps: 0,
    };
    // An encoding version, if any, comes before the path; a path never starts with a digit.
    if p.peek()?.is_ascii_digit() {
        p.decimal()?;
    }
    let (s, e) = p.path(0)??;
    sym.get(s..e).map(str::to_string)
}

/// What one `llvm-cov export` (JSON) says a run executed: the `path::fn` keys of every function
/// with a nonzero count in a Rust file under `root` (not under `target/`), and those files. An
/// export that does not parse, or lacks its `data` or a `functions` list, is an error and never an
/// empty answer: that would record a test as reaching nothing, and selection would leave it out.
pub fn covered_functions(
    json: &str,
    root: &Path,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    read_export(json.as_bytes(), root, in_test_map)
}

/// The files (relative to the checkout) the test map keeps.
fn in_test_map(file: &str) -> bool {
    file.ends_with(".rs") && !file.starts_with("target/")
}

/// The functions with a nonzero count in the files of `root` that `keep` takes, as `path::fn`
/// keys, and those files, from an `llvm-cov export` read as a stream. An export is mostly regions
/// nobody reads here, so it is never held whole, as text or as a tree (masond's footprint reached
/// 39.6 GB during a map run, 2026-12-29). One function is held at a time and the rest is skipped.
/// An error on anything that is not a whole export with its `data` and `functions` lists.
pub(crate) fn read_export(
    json: impl std::io::Read,
    root: &Path,
    keep: fn(&str) -> bool,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let mut out = Executed {
        root,
        keep,
        fns: BTreeSet::new(),
        files: BTreeSet::new(),
    };
    let mut de = serde_json::Deserializer::from_reader(json);
    Member {
        name: "data",
        of: Level::Export,
        out: &mut out,
    }
    .deserialize(&mut de)
    .and_then(|()| de.end())
    .map_err(|e| format!("cannot read the llvm-cov export: {e}"))?;
    Ok((out.fns, out.files))
}

struct Executed<'a> {
    root: &'a Path,
    keep: fn(&str) -> bool,
    fns: BTreeSet<String>,
    files: BTreeSet<String>,
}

/// The members of a function that are read; its regions and branches are skipped.
#[derive(serde::Deserialize)]
struct ExportFn {
    #[serde(default)]
    name: serde_json::Value,
    #[serde(default)]
    count: serde_json::Value,
    #[serde(default)]
    filenames: serde_json::Value,
}

impl Executed<'_> {
    fn take(&mut self, f: &ExportFn) {
        if f.count.as_u64().unwrap_or(0) == 0 {
            return;
        }
        let Some(file) = f.filenames[0]
            .as_str()
            .and_then(|p| Path::new(p).strip_prefix(self.root).ok())
            .map(|r| r.to_string_lossy().into_owned())
            .filter(|r| (self.keep)(r))
        else {
            return;
        };
        if let Some(n) = f.name.as_str().and_then(bare_fn_name) {
            self.fns.insert(fn_key(&file, &n));
        }
        self.files.insert(file);
    }
}

/// Where in an export a value is.
#[derive(Clone, Copy)]
enum Level {
    /// The whole export, an object with `data`.
    Export,
    /// One entry of `data`, an object with `functions`.
    Entry,
}

/// An object whose member `name` (an array) is read and whose other members are skipped.
struct Member<'a, 'r> {
    name: &'static str,
    of: Level,
    out: &'a mut Executed<'r>,
}

impl<'de> DeserializeSeed<'de> for Member<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Member<'_, '_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "an object with `{}`", self.name)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            if key == self.name {
                found = true;
                map.next_value_seed(List {
                    of: self.of,
                    out: self.out,
                })?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        if found {
            Ok(())
        } else {
            Err(serde::de::Error::custom(format!("no `{}`", self.name)))
        }
    }
}

/// The array under `data` (of the export) or under `functions` (of an entry).
struct List<'a, 'r> {
    of: Level,
    out: &'a mut Executed<'r>,
}

impl<'de> DeserializeSeed<'de> for List<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for List<'_, '_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a list")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        match self.of {
            Level::Export => {
                while seq
                    .next_element_seed(Member {
                        name: "functions",
                        of: Level::Entry,
                        out: self.out,
                    })?
                    .is_some()
                {}
            }
            Level::Entry => {
                while let Some(f) = seq.next_element::<ExportFn>()? {
                    self.out.take(&f);
                }
            }
        }
        Ok(())
    }
}

/// Run an `llvm-cov export` and read what it prints as it prints it ([`read_export`]). A child
/// that fails is an error whatever it printed. It has ended and been reaped on every return.
pub(crate) fn run_export(
    cmd: &mut Command,
    root: &Path,
    keep: fn(&str) -> bool,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("llvm-cov: {e}"))?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (read, said) = std::thread::scope(|s| {
        // Drained beside the export, so that a child with much to say is never stuck.
        let said = s.spawn(move || stderr.map_or_else(String::new, last_said));
        let read = match stdout {
            Some(o) => {
                let mut o = std::io::BufReader::with_capacity(1 << 16, o);
                let read = read_export(&mut o, root, keep);
                // After an early error the rest is taken too, so that the child can end.
                let _ = std::io::copy(&mut o, &mut std::io::sink());
                read
            }
            None => Err("llvm-cov: no output pipe".into()),
        };
        (read, said.join().unwrap_or_default())
    });
    let status = child.wait().map_err(|e| format!("llvm-cov: {e}"))?;
    if !status.success() {
        return Err(format!(
            "llvm-cov export failed ({status}){}",
            log_tail(&said, 3)
        ));
    }
    read
}

/// The end of what `from` says, at most a few KiB of it.
fn last_said(mut from: impl std::io::Read) -> String {
    const KEEP: usize = 4096;
    let (mut kept, mut buf) = (Vec::new(), [0u8; KEEP]);
    loop {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                kept.extend_from_slice(&buf[..n]);
                kept.drain(..kept.len().saturating_sub(KEEP));
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Full test names from `<test exe> --list` output (`mod::test_name: test`).
pub fn tests_listed(list: &str) -> Vec<String> {
    list.lines()
        .filter_map(|l| l.strip_suffix(": test"))
        .map(String::from)
        .collect()
}

/// A test executable the build made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exe {
    /// The directory of the package's `Cargo.toml`, as cargo said it (absolute).
    pub manifest_dir: String,
    /// The target's name and its first kind (`lib`, `bin`, `test`, ...).
    pub name: String,
    pub kind: String,
    pub path: String,
    /// Built to run tests (`profile.test`).
    pub is_test: bool,
}

/// The executables in `cargo ... --message-format=json` output.
pub fn executables(json_lines: &str) -> Vec<Exe> {
    json_lines
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["reason"] == "compiler-artifact")
        .filter_map(|v| {
            let path = v["executable"].as_str()?.to_string();
            let manifest = v["manifest_path"].as_str()?;
            Some(Exe {
                manifest_dir: Path::new(manifest).parent()?.to_string_lossy().into_owned(),
                name: v["target"]["name"].as_str()?.to_string(),
                kind: v["target"]["kind"][0].as_str()?.to_string(),
                path,
                is_test: v["profile"]["test"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// The pid prefix of a strace line (`1234 call(` or `[pid 1234] call(`) and the rest of the line.
fn strace_pid(line: &str) -> (Option<u32>, &str) {
    let t = line.trim_start();
    if let Some(r) = t.strip_prefix("[pid") {
        if let Some((n, rest)) = r.split_once(']') {
            if let Ok(p) = n.trim().parse() {
                return (Some(p), rest.trim_start());
            }
        }
    }
    if let Some((n, rest)) = t.split_once(' ') {
        if let Ok(p) = n.parse() {
            return (Some(p), rest);
        }
    }
    (None, t)
}

/// The pids of build tools (`cargo`, `rustc`, `rustdoc`, `cc`, `ld`, `rust-lld`, `clang`) a test
/// started, with all their descendants, from `strace -f -e trace=file,process` output. Their
/// reads are the build's, not the test's. `git` is not listed: a test that runs it in the
/// checkout reads tracked files through it.
pub fn ignored_pids(out: &str) -> BTreeSet<u32> {
    let mut roots = BTreeSet::new();
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for line in out.lines() {
        let (Some(pid), rest) = strace_pid(line) else {
            continue;
        };
        if let Some(args) = rest.strip_prefix("execve(\"") {
            let Some(end) = args.find('"') else { continue };
            let name = args[..end].rsplit('/').next().unwrap_or("");
            if matches!(
                name,
                "cargo" | "rustc" | "rustdoc" | "cc" | "ld" | "rust-lld" | "clang"
            ) {
                roots.insert(pid);
            }
        } else if rest.contains("clone") || rest.contains("fork") {
            let Some(at) = rest.rfind(") = ") else {
                continue;
            };
            let num: String = rest[at + 4..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(child) = num.parse::<u32>() {
                if child > 0 {
                    children.entry(pid).or_default().push(child);
                }
            }
        }
    }
    let mut all = roots.clone();
    let mut todo: Vec<u32> = roots.into_iter().collect();
    while let Some(p) = todo.pop() {
        for c in children.get(&p).into_iter().flatten() {
            if all.insert(*c) {
                todo.push(*c);
            }
        }
    }
    all
}

/// The tracked paths a test opened, from `strace -f -e trace=file` output. A path under `root`
/// (or relative, taken from `cwd`) that is tracked is kept as it is; a directory that holds
/// tracked files, with a trailing slash. Calls that failed count: a test that looks for a file
/// depends on it being absent.
pub fn reads_from_strace(
    out: &str,
    root: &Path,
    cwd: &Path,
    tracked: &BTreeSet<String>,
    dirs: &BTreeSet<String>,
    ignored: &BTreeSet<u32>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in out.lines() {
        if let Some(pid) = strace_pid(line).0 {
            if ignored.contains(&pid) {
                continue;
            }
        }
        let Some(open) = line.find('(') else { continue };
        let head = line[..open].trim();
        let call = head.rsplit(' ').next().unwrap_or(head);
        if !matches!(
            call,
            "open"
                | "openat"
                | "openat2"
                | "execve"
                | "stat"
                | "lstat"
                | "newfstatat"
                | "fstatat64"
                | "statx"
                | "access"
                | "faccessat"
                | "faccessat2"
                | "readlink"
                | "readlinkat"
        ) {
            continue;
        }
        let args = &line[open + 1..];
        let Some(q1) = args.find('"') else { continue };
        let Some(q2) = args[q1 + 1..].find('"') else {
            continue;
        };
        let path = &args[q1 + 1..q1 + 1 + q2];
        // `openat(3, "x")` is relative to a descriptor we cannot see.
        let before = &args[..q1];
        if !path.starts_with('/') && before.contains(',') && !before.contains("AT_FDCWD") {
            continue;
        }
        let abs = if path.starts_with('/') {
            PathBuf::from(path)
        } else {
            cwd.join(path)
        };
        let mut parts: Vec<std::ffi::OsString> = vec![];
        for c in abs.components() {
            match c {
                std::path::Component::ParentDir => {
                    parts.pop();
                }
                std::path::Component::CurDir | std::path::Component::RootDir => {}
                other => parts.push(other.as_os_str().to_os_string()),
            }
        }
        let norm = PathBuf::from("/").join(parts.iter().collect::<PathBuf>());
        let Ok(rel) = norm.strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().into_owned();
        if tracked.contains(&rel) {
            found.insert(rel);
        } else if dirs.contains(&rel) {
            found.insert(format!("{rel}/"));
        }
    }
    found
}

/// The workspace binaries a test started, from `strace -f -e trace=file` output: an `execve`
/// of a path in `exes` (canonical executable path to `package/bin`) is kept as
/// `exec:<package>/<bin>`. A failed call counts, as it does for opens.
pub fn execs_from_strace(out: &str, exes: &BTreeMap<String, String>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in out.lines() {
        let Some(open) = line.find("execve(") else {
            continue;
        };
        if line[..open].contains('"') {
            continue;
        }
        let args = &line[open + "execve(".len()..];
        let Some(rest) = args.strip_prefix('"') else {
            continue;
        };
        let Some(end) = rest.find('"') else { continue };
        let path = &rest[..end];
        let key = std::fs::canonicalize(path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string());
        if let Some(name) = exes.get(&key).or_else(|| exes.get(path)) {
            found.insert(format!("exec:{name}"));
        }
    }
    found
}

/// A dependency-file path as a repository-relative path: relative names are taken from `cwd`,
/// `.` and `..` are resolved lexically, and the repository root is stripped. `None` for a path
/// outside the repository.
pub fn normalise_dep_path(root: &Path, cwd: &Path, raw: &str) -> Option<String> {
    let p = Path::new(raw);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    let rel = out.strip_prefix(root).ok()?;
    Some(rel.to_string_lossy().into_owned())
}

/// The files a Makefile-style dependency file (`.d`, what `rustc --emit=dep-info` writes) lists
/// after the first colon, with `\ ` for a space in a name.
pub fn dep_info_files(text: &str) -> Vec<String> {
    let joined = text.replace("\\\n", " ");
    let Some((_, deps)) = joined.split_once(": ") else {
        return vec![];
    };
    let mut out = vec![];
    let mut cur = String::new();
    let mut chars = deps.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&' ') => {
                cur.push(' ');
                chars.next();
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    // Later rules (`file:` with no inputs) only name files again.
    out.retain(|f| !f.ends_with(':'));
    out
}

/// `llvm-profdata` and `llvm-cov` from the `llvm-tools` rustup component, if installed.
pub fn llvm_tools() -> Option<(PathBuf, PathBuf)> {
    let out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    let sysroot = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    for e in std::fs::read_dir(sysroot.join("lib/rustlib"))
        .ok()?
        .flatten()
    {
        let bin = e.path().join("bin");
        let (p, c) = (bin.join("llvm-profdata"), bin.join("llvm-cov"));
        if p.is_file() && c.is_file() {
            return Some((p, c));
        }
    }
    None
}

/// What the job needs to know about the checkout it measures.
pub struct Job<'a> {
    /// The checkout (a worktree at `commit`).
    pub wt: &'a Path,
    pub commit: &'a str,
    /// Its own `CARGO_TARGET_DIR`; never the pipeline's.
    pub target_dir: &'a Path,
    /// Where each test's profiles go.
    pub work_dir: &'a Path,
    pub now_secs: u64,
    /// `false` ends the job between tests; what finished is kept (a partial map).
    pub go_on: &'a (dyn Fn() -> bool + Sync),
    /// Tests run at once, each with its own profile directory (0: one per core).
    pub workers: usize,
    /// An older map and the files changed since its commit: a test it measured whose functions
    /// and files are unchanged is carried over, not run again.
    pub prior: Option<&'a CoverageMap>,
    /// `prior` is this run's own progress at `commit`: every entry of it stands.
    pub resume: bool,
    pub changed: &'a BTreeSet<String>,
    /// This run's share: (shard 1-based, shards). The tests to run are dealt out by their order;
    /// shard 1 also carries the prior map's entries over.
    pub shard: (u32, u32),
    /// Progress lines ("120/950 tests, 300 s").
    pub say: &'a (dyn Fn(&str) + Sync),
    /// The run is on this machine, so a hung test holds what the pipeline's own tests wait for:
    /// it is stopped sooner ([`test_limit_secs`]).
    pub local: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum JobError {
    /// The `llvm-tools` component is missing: selection stays whole-binary where it has no map.
    NoLlvmTools,
    Failed(String),
}

fn sh(c: &mut Command, what: &str) -> Result<std::process::Output, JobError> {
    c.output()
        .map_err(|e| JobError::Failed(format!("{what}: {e}")))
}

/// `: <the first error line of a failed build>`, or its last line when none says error.
fn build_error(stderr: &str) -> String {
    let lines = || stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    lines()
        .find(|l| l.starts_with("error"))
        .or_else(|| lines().next_back())
        .map_or_else(String::new, |l| {
            format!(": {}", l.chars().take(300).collect::<String>())
        })
}

/// What one test ran: the functions, the `src` files holding them, the paths it opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ran {
    pub fns: BTreeSet<String>,
    pub files: BTreeSet<String>,
    pub reads: BTreeSet<String>,
}

/// Below this much available memory or free disk (MiB) the job says so at once.
const LOW_ROOM_MB: u64 = 3 * 1024;

/// What is left must get this far above [`LOW_ROOM_MB`] before a new fall is news, so a value
/// that wavers around the mark does not fill the log.
const ROOM_BACK_MB: u64 = LOW_ROOM_MB + 512;

/// `MemAvailable` in the text of `/proc/meminfo`, in MiB.
fn mem_available_mb(meminfo: &str) -> Option<u64> {
    let rest = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
    Some(kb / 1024)
}

/// The command name and resident memory (MiB) in the text of `/proc/<pid>/status`; `None` for a
/// process without any (a kernel thread, a zombie).
fn status_rss(status: &str) -> Option<(String, u64)> {
    let field = |k: &str| status.lines().find_map(|l| l.strip_prefix(k));
    let name = field("Name:")?.trim().to_string();
    let kb: u64 = field("VmRSS:")?.split_whitespace().next()?.parse().ok()?;
    Some((name, kb / 1024))
}

/// Warn now, with `left` MiB left and `last` what was left at the last warning (`None`: none since
/// there was room)? Gives the answer and the `last` to keep. It warns on falling under
/// [`LOW_ROOM_MB`], then each time what is left has halved.
fn low_room(left: u64, last: Option<u64>) -> (bool, Option<u64>) {
    match last {
        _ if left >= ROOM_BACK_MB => (false, None),
        None if left < LOW_ROOM_MB => (true, Some(left)),
        Some(l) if left < l && left <= l / 2 => (true, Some(left)),
        _ => (false, last),
    }
}

/// Available memory, where `/proc` says.
fn mem_left_mb() -> Option<u64> {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| mem_available_mb(&t))
}

/// Free disk where the job runs (its checkout and target directory).
fn disk_left_mb() -> Option<u64> {
    mason_platform::disk::available_bytes(Path::new(".")).map(|b| (b / (1024 * 1024)) as u64)
}

/// What this machine has left, in words. What cannot be read is left out.
fn room_note(mem: Option<u64>, disk: Option<u64>) -> String {
    let mem = mem.map(|m| format!(", {m} MiB memory available"));
    let disk = disk.map(|d| format!(", {d} MiB disk free"));
    mem.into_iter().chain(disk).collect()
}

/// The `n` processes with the most resident memory, as "pid name MiB". None where there is no
/// `/proc`.
fn largest_processes(n: usize) -> Vec<String> {
    let mut all: Vec<(u64, u32, String)> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let status = std::fs::read_to_string(e.path().join("status")).ok()?;
            let (name, mb) = status_rss(&status)?;
            Some((mb, pid, name))
        })
        .collect();
    all.sort_by(|a, b| b.cmp(a));
    all.into_iter()
        .take(n)
        .map(|(mb, pid, name)| format!("{pid} {name} {mb} MiB"))
        .collect()
}

/// Look about once a second, until every sender of `done` is gone, whether memory or disk is
/// running out, and say at once what is left, which tests are running and what holds the memory:
/// a runner that is killed for it says nothing more.
fn watch_room(
    done: &std::sync::mpsc::Receiver<()>,
    running: &std::sync::Mutex<BTreeSet<String>>,
    say: &(dyn Fn(&str) + Sync),
) {
    use std::sync::mpsc::RecvTimeoutError;
    let (mut mem_said, mut disk_said) = (None, None);
    loop {
        let (mem, disk) = (mem_left_mb(), disk_left_mb());
        let mut low = false;
        for (left, said) in [(mem, &mut mem_said), (disk, &mut disk_said)] {
            if let Some(left) = left {
                let (warn, keep) = low_room(left, *said);
                *said = keep;
                low |= warn;
            }
        }
        if low {
            let tests = running
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            let largest = largest_processes(5).join(", ");
            say(&format!(
                "running low{}; running: {tests}; largest: {largest}",
                room_note(mem, disk)
            ));
        }
        // Ends at once when the last worker does.
        if done.recv_timeout(std::time::Duration::from_secs(1)) != Err(RecvTimeoutError::Timeout) {
            return;
        }
    }
}

/// Run `one` for every test on `workers` threads, until all are done, `go_on` says stop, or all
/// that remain fail. A test whose `one` fails is left out (it stays pending) and the first reason
/// is kept. `say` gets a progress line every few tests and at the end.
pub fn collect(
    tests: &[String],
    workers: usize,
    go_on: &(dyn Fn() -> bool + Sync),
    say: &(dyn Fn(&str) + Sync),
    one: &(dyn Fn(usize, &str) -> Result<Ran, String> + Sync),
) -> (BTreeMap<String, Ran>, Option<String>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let finished = AtomicUsize::new(0);
    let out = std::sync::Mutex::new((BTreeMap::new(), None::<String>));
    let started = std::time::Instant::now();
    let workers = if workers == 0 {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        workers
    }
    .min(tests.len().max(1));
    let running = std::sync::Mutex::new(BTreeSet::new());
    // Each worker holds a sender: the watcher ends when the last of them does.
    let (alive, gone) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|sc| {
        let running = &running;
        sc.spawn(move || watch_room(&gone, running, say));
        for _ in 0..workers {
            let alive = alive.clone();
            let (next, finished, out) = (&next, &finished, &out);
            sc.spawn(move || loop {
                let _alive = &alive;
                if !go_on() {
                    return;
                }
                let n = next.fetch_add(1, Ordering::SeqCst);
                let Some(t) = tests.get(n) else { return };
                let locked = || running.lock().unwrap_or_else(|e| e.into_inner());
                locked().insert(t.clone());
                let r = one(n, t);
                locked().remove(t);
                let done = finished.fetch_add(1, Ordering::SeqCst) + 1;
                {
                    let mut g = out.lock().unwrap_or_else(|e| e.into_inner());
                    match r {
                        Ok(ran) => {
                            g.0.insert(t.clone(), ran);
                        }
                        Err(e) => {
                            g.1.get_or_insert(format!("{t}: {e}"));
                        }
                    }
                }
                if done.is_multiple_of(25) {
                    say(&format!(
                        "{done}/{} tests, {} s{}",
                        tests.len(),
                        started.elapsed().as_secs(),
                        room_note(mem_left_mb(), disk_left_mb())
                    ));
                }
            });
        }
        drop(alive);
    });
    let (done, err) = out.into_inner().unwrap_or_else(|e| e.into_inner());
    say(&format!(
        "{}/{} tests measured, {} s{}",
        done.len(),
        tests.len(),
        started.elapsed().as_secs(),
        err.as_ref()
            .map_or(String::new(), |e| format!("; first failure {e}"))
    ));
    (done, err)
}

/// A file's function hashes and its residue hash.
type FileFacts = (BTreeMap<String, u64>, u64);

/// The current hashes of the functions and the residue of the Rust files a map names, read from
/// the checkout on demand.
pub struct Current<'a> {
    read: &'a dyn Fn(&str) -> Option<String>,
    files: std::cell::RefCell<BTreeMap<String, Option<FileFacts>>>,
}

impl<'a> Current<'a> {
    pub fn new(read: &'a dyn Fn(&str) -> Option<String>) -> Current<'a> {
        Current {
            read,
            files: Default::default(),
        }
    }

    fn with<R>(&self, file: &str, f: impl FnOnce(Option<&(BTreeMap<String, u64>, u64)>) -> R) -> R {
        let mut g = self.files.borrow_mut();
        let e = g.entry(file.to_string()).or_insert_with(|| {
            (self.read)(file).map(|t| {
                (
                    crate::covtext::fn_hashes(&t),
                    crate::covtext::residue_hash(&t),
                )
            })
        });
        f(e.as_ref())
    }

    /// The hash of function `key` now; `None` when its file or the function is gone.
    pub fn fn_hash(&self, key: &str) -> Option<u64> {
        self.with(key_file(key), |e| {
            e.and_then(|(f, _)| f.get(key_name(key)).copied())
        })
    }

    /// The residue hash of `file` now.
    pub fn residue(&self, file: &str) -> Option<u64> {
        self.with(file, |e| e.map(|(_, r)| *r))
    }
}

/// Does test `key` of `map` hold up against the checkout `cur` reads: is every function it ran
/// the same as when it was measured, and every Rust file it ran code in the same outside its
/// functions? A version 1 map has no hashes and nothing holds up.
pub fn entry_holds(map: &CoverageMap, key: &str, cur: &Current) -> bool {
    if map.legacy() {
        return false;
    }
    let mut files: BTreeSet<&str> = BTreeSet::new();
    for k in map.fns_of(key) {
        match (map.fn_hashes.get(k), cur.fn_hash(k)) {
            (Some(a), Some(b)) if *a == b => {}
            _ => return false,
        }
        files.insert(key_file(k));
    }
    files.into_iter().all(|f| {
        map.file_hashes.contains_key(f) && map.file_hashes.get(f).copied() == cur.residue(f)
    })
}

/// Does what test `key` read hold: none of the paths it opened changed, and no file came or went
/// in a directory it listed (`changed` is every path that differs from the map's commit)? Records
/// that are not of the map's commit say nothing about what changed since it.
pub fn reads_hold(map: &CoverageMap, key: &str, changed: &BTreeSet<String>) -> bool {
    !map.reads_measured
        || map.reads_of(key).all(|p| match p.strip_suffix('/') {
            Some(dir) => !changed
                .iter()
                .any(|c| c.rsplit_once('/').map_or("", |(d, _)| d) == dir),
            None => !changed.contains(p),
        })
}

/// Carry over every test of `prior` named in `listed` that still holds ([`entry_holds`],
/// [`reads_hold`], and its binary's compile-time inputs unchanged) into `map`. Gives the keys
/// carried.
pub fn carry(
    map: &mut CoverageMap,
    prior: &CoverageMap,
    listed: &BTreeSet<String>,
    changed: &BTreeSet<String>,
    cur: &Current,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if prior.legacy() {
        return out;
    }
    for key in listed {
        let Some((bin, _)) = split_key(key) else {
            continue;
        };
        let inputs_same = prior
            .inputs
            .get(bin)
            .is_none_or(|i| !i.iter().any(|f| changed.contains(f)));
        if prior.has_test(key)
            && inputs_same
            // A run that measures reads carries only what has them.
            && (!map.reads_measured || prior.reads_measured)
            && reads_hold(prior, key, changed)
            && entry_holds(prior, key, cur)
        {
            map.copy_test(prior, key);
            if let Some(i) = prior.inputs.get(bin) {
                map.inputs
                    .entry(bin.to_string())
                    .or_default()
                    .extend(i.iter().cloned());
            }
            out.insert(key.clone());
        }
    }
    for f in prior.file_hashes.keys() {
        if let Some(h) = cur.residue(f) {
            map.file_hashes.entry(f.clone()).or_insert(h);
        }
    }
    out
}

/// Put the measured tests into `map` with the hashes of what they ran, as `cur` sees the
/// checkout; a test of `to_run` with no result is pending.
pub fn assemble(
    map: &mut CoverageMap,
    to_run: &[String],
    done: &BTreeMap<String, Ran>,
    cur: &Current,
) {
    for key in to_run {
        let (Some(r), Some((bin, name))) = (done.get(key), split_key(key)) else {
            map.pending.insert(key.clone());
            continue;
        };
        map.insert_test(bin, name, &r.fns, &r.reads);
        for k in &r.fns {
            if let Some(h) = cur.fn_hash(k) {
                map.fn_hashes.insert(k.clone(), h);
            }
        }
        for f in &r.files {
            if let Some(h) = cur.residue(f) {
                map.file_hashes.insert(f.clone(), h);
            }
        }
    }
}

/// The part of `to_run` (sorted) that shard `i` of `n` runs: every n-th test, so each shard gets
/// a mix of binaries.
pub fn shard_of(to_run: &[String], shard: (u32, u32)) -> Vec<String> {
    let (i, n) = (shard.0.max(1), shard.1.max(1));
    to_run
        .iter()
        .enumerate()
        .filter(|(k, _)| (*k as u32) % n == i - 1)
        .map(|(_, t)| t.clone())
        .collect()
}

/// Order what a refresh has to measure: the tests that have waited longest first (the pending
/// ones of `prior` by since when, oldest first), then the newly stale and new ones, and the ones
/// known not to be measurable last, so they only get what budget is left.
pub fn refresh_order(prior: Option<&CoverageMap>, to_run: &mut [String]) {
    let rank = |k: &String| match prior {
        Some(p) if p.never.contains(k) => (2, 0),
        Some(p) if p.pending.contains(k) => (0, *p.waiting.get(k).unwrap_or(&p.made_at)),
        _ => (1, 0),
    };
    to_run.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
}

/// The start of the reason a test that ran over its limit is left out with: it is marked not
/// measurable.
pub const OVER_LIMIT: &str = "over the per-test limit";

/// One run's share of measuring a map: what there is, what it may reuse, how long it may take.
pub struct Refresh<'a> {
    /// Every test the binaries list.
    pub listed: &'a BTreeSet<String>,
    pub prior: Option<&'a CoverageMap>,
    /// [`Job::resume`].
    pub resume: bool,
    /// The paths changed since the prior map's commit (see [`with_changed_execs`]).
    pub changed: &'a BTreeSet<String>,
    pub cur: &'a Current<'a>,
    /// (shard 1-based, shards): shard 1 carries the prior map's entries over.
    pub shard: (u32, u32),
    pub workers: usize,
    pub go_on: &'a (dyn Fn() -> bool + Sync),
    pub say: &'a (dyn Fn(&str) + Sync),
}

/// Fill `map` (its commit, time and binaries set) with this shard's part of the refresh: carry
/// what still holds, measure the rest with `one`, longest waiting first, and leave what was not
/// reached pending.
pub fn measure(
    mut map: CoverageMap,
    r: &Refresh,
    one: &(dyn Fn(usize, &str) -> Result<Ran, String> + Sync),
) -> Result<CoverageMap, JobError> {
    let carried = match r.prior {
        // An earlier round measured them at this commit: none is judged, or run, again.
        Some(p) if r.resume => {
            let done: BTreeSet<String> =
                r.listed.iter().filter(|k| p.has_test(k)).cloned().collect();
            for key in &done {
                map.copy_test(p, key);
            }
            map.inputs.extend(p.inputs.clone());
            done
        }
        Some(p) if r.shard.0 <= 1 => carry(&mut map, p, r.listed, r.changed, r.cur),
        Some(p) => {
            let mut scratch = CoverageMap {
                reads_measured: map.reads_measured,
                ..Default::default()
            };
            carry(&mut scratch, p, r.listed, r.changed, r.cur)
        }
        None => BTreeSet::new(),
    };
    let mut to_run_all: Vec<String> = r
        .listed
        .iter()
        .filter(|k| !carried.contains(*k))
        .cloned()
        .collect();
    refresh_order(r.prior, &mut to_run_all);
    let (tests, unmeasured): (Vec<String>, Vec<String>) = shard_of(&to_run_all, r.shard)
        .into_iter()
        .partition(|k| !not_measured(k));
    (r.say)(&format!(
        "shard {}/{}: {} tests to run of {}, {} carried over",
        r.shard.0,
        r.shard.1,
        tests.len(),
        to_run_all.len(),
        carried.len()
    ));
    let over = std::sync::Mutex::new(BTreeSet::new());
    let took = std::sync::Mutex::new(BTreeMap::new());
    let timed = |n: usize, key: &str| {
        let began = std::time::Instant::now();
        let ran = one(n, key);
        match &ran {
            Ok(_) => {
                let secs = began.elapsed().as_secs().clamp(1, u32::MAX.into()) as u32;
                took.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.to_string(), secs);
            }
            Err(e) if e.starts_with(OVER_LIMIT) => {
                (r.say)(&format!("stopped {key}: {e}"));
                over.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.to_string());
            }
            Err(_) => {}
        }
        ran
    };
    let (done, err) = collect(&tests, r.workers, r.go_on, r.say, &timed);
    let over = over.into_inner().unwrap_or_else(|e| e.into_inner());
    if done.is_empty() && !tests.is_empty() && over.is_empty() {
        return Err(JobError::Failed(
            err.unwrap_or_else(|| "stopped before any test finished".into()),
        ));
    }
    if !over.is_empty() {
        (r.say)(&format!(
            "{} tests stopped at the per-test limit: {}",
            over.len(),
            over.iter().cloned().collect::<Vec<_>>().join(" ")
        ));
    }
    assemble(&mut map, &tests, &done, r.cur);
    map.took
        .extend(took.into_inner().unwrap_or_else(|e| e.into_inner()));
    // A test that was stopped, failed or not reached keeps the time it last took: the limit of a
    // run on this machine follows it.
    if let Some(p) = r.prior {
        for k in &tests {
            if let Some(t) = p.took.get(k) {
                map.took.entry(k.clone()).or_insert(*t);
            }
        }
    }
    // Left pending on purpose: selection always runs them.
    map.pending.extend(unmeasured.iter().cloned());
    map.never.extend(unmeasured);
    map.never.extend(over);
    map.date_pending(r.prior);
    Ok(map)
}

/// A shard of a refresh left no result: keep every entry of `prior` that still holds and is not
/// in `new`, and leave the rest of `prior`'s tests pending (in their place in line), so a cut-off
/// run loses no ground. `changed` is every path that differs from `prior`'s commit. An entry that
/// started a binary is dropped when any source file changed: which binary is not known here.
pub fn keep_prior(
    new: &mut CoverageMap,
    prior: &CoverageMap,
    changed: &BTreeSet<String>,
    read: &dyn Fn(&str) -> Option<String>,
) {
    let mut changed = changed.clone();
    if changed
        .iter()
        .any(|c| c.starts_with("src/") || c.contains("/src/") || c.ends_with("build.rs"))
    {
        let execs: Vec<String> = prior
            .syms
            .iter()
            .filter(|s| s.starts_with("exec:"))
            .cloned()
            .collect();
        changed.extend(execs);
    }
    let absent = |new: &CoverageMap, k: &str| !new.has_test(k) && !new.pending.contains(k);
    let measured: BTreeSet<String> = prior
        .test_keys()
        .filter(|k| absent(new, k))
        .map(String::from)
        .collect();
    let cur = Current::new(read);
    let carried = carry(new, prior, &measured, &changed, &cur);
    let left: Vec<String> = measured
        .difference(&carried)
        .cloned()
        .chain(prior.pending.iter().filter(|k| absent(new, k)).cloned())
        .collect();
    for k in &left {
        if let Some(t) = prior.took.get(k) {
            new.took.insert(k.clone(), *t);
        }
    }
    new.pending.extend(left);
    new.date_pending(Some(prior));
}

/// The test binaries of the workspace, as the job runs them.
struct Built {
    bin: String,
    exe: String,
    cwd: PathBuf,
    root_file: String,
}

/// Build with coverage and run every test of every binary, several at once and each alone; merge
/// each test's profiles and read the functions it ran. Stops early (`go_on`) with a partial map.
/// `changed` with an `exec:<pkg>/<bin>` token for every binary of a package that is, or depends
/// on, a package with a changed source file: a test that started it does not carry over.
pub fn with_changed_execs(changed: &BTreeSet<String>, pkgs: &[Pkg]) -> BTreeSet<String> {
    let mut out = changed.clone();
    for path in changed {
        let Some(p) = crate::affected::owner(pkgs, path) else {
            continue;
        };
        let rel = &path[p.dir.len() + 1..];
        if !(rel.starts_with("src/") || rel == "build.rs") {
            continue;
        }
        let fam = crate::affected::family(pkgs, &p.name);
        for q in pkgs.iter().filter(|q| fam.contains(q.name.as_str())) {
            for b in &q.bins {
                out.insert(format!("exec:{}/{b}", q.name));
            }
        }
    }
    out
}

/// Build the test binaries into `target`, which is first prepared as every build directory is
/// (pruned, or over the limit renamed aside): nothing of an earlier round is run from it before
/// this build. `size` reads the `deps` size.
fn build_tests(
    root: &Path,
    target: &Path,
    flags: &str,
    size: &dyn Fn(&Path) -> Option<u64>,
    say: &dyn Fn(&str),
) -> Result<std::process::Output, JobError> {
    if let Some(crate::taskcache::Prepared::RenamedAside { size, aside }) =
        crate::taskcache::prepare_own_build_dir(target, size)
    {
        say(&format!(
            "the build directory had a deps listing of {} MB; renamed to {}: this build is cold",
            size / (1024 * 1024),
            aside.display()
        ));
    }
    sh(
        Command::new("cargo")
            .args(["test", "--workspace", "--no-run"])
            .arg("--message-format=json")
            .current_dir(root)
            .env("CARGO_TARGET_DIR", target)
            .env("RUSTFLAGS", flags),
        "cargo build",
    )
}

pub fn run_job(j: &Job) -> Result<CoverageMap, JobError> {
    let (profdata, cov) = llvm_tools().ok_or(JobError::NoLlvmTools)?;
    // The profiles carry the paths the compiler saw: use the canonical root throughout.
    let root = std::fs::canonicalize(j.wt).map_err(|e| JobError::Failed(e.to_string()))?;
    let flags = "-C instrument-coverage";
    let meta = sh(
        Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .current_dir(&root),
        "cargo metadata",
    )?;
    let meta: serde_json::Value = serde_json::from_slice(&meta.stdout)
        .map_err(|e| JobError::Failed(format!("cargo metadata: {e}")))?;
    let pkgs: Vec<Pkg> = crate::affected::packages(&meta, &root)
        .ok_or_else(|| JobError::Failed("cargo metadata gave no packages".into()))?;
    let built = build_tests(
        &root,
        j.target_dir,
        flags,
        &crate::taskcache::deps_size,
        j.say,
    )?;
    if !built.status.success() {
        let why = build_error(&String::from_utf8_lossy(&built.stderr));
        return Err(JobError::Failed(format!("the coverage build failed{why}")));
    }
    let exes = executables(&String::from_utf8_lossy(&built.stdout));
    // The binaries a test may start: their counters go into the profile the test leaves.
    let spawned: Vec<&Exe> = exes
        .iter()
        .filter(|e| !e.is_test && e.kind == "bin")
        .collect();
    // Executable path to `package/bin`, for the `exec:` reads, and the directory they sit in.
    let mut exec_names: BTreeMap<String, String> = BTreeMap::new();
    for e in &spawned {
        let dir = Path::new(&e.manifest_dir)
            .strip_prefix(&root)
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(p) = pkgs.iter().find(|p| p.dir == dir) {
            let canon = std::fs::canonicalize(&e.path)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| e.path.clone());
            exec_names.insert(canon, format!("{}/{}", p.name, e.name));
        }
    }
    let bins_dir = spawned
        .first()
        .and_then(|e| Path::new(&e.path).parent())
        .map(|d| d.to_string_lossy().into_owned());
    let mut bins: Vec<Built> = vec![];
    for e in exes.iter().filter(|e| {
        e.is_test
            && matches!(
                e.kind.as_str(),
                "lib" | "rlib" | "proc-macro" | "dylib" | "cdylib" | "staticlib" | "bin" | "test"
            )
    }) {
        let dir = Path::new(&e.manifest_dir)
            .strip_prefix(&root)
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(p) = pkgs.iter().find(|p| p.dir == dir) else {
            continue;
        };
        let root_file = match e.kind.as_str() {
            "test" => p
                .tests
                .iter()
                .find(|t| t.name == e.name)
                .map(|t| t.src.clone()),
            _ => None,
        }
        .unwrap_or_default();
        bins.push(Built {
            bin: bin_id(&p.name, &e.kind, &e.name),
            exe: e.path.clone(),
            cwd: root.join(&dir),
            root_file,
        });
    }
    let tracked_list: Vec<String> = sh(
        mason_landing::git::command_in(&root).args(["ls-files"]),
        "git ls-files",
    )
    .map(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(String::from)
            .collect()
    })
    .unwrap_or_default();
    let tracked: BTreeSet<String> = tracked_list.iter().cloned().collect();
    let dirs: BTreeSet<String> = tracked_list
        .iter()
        .flat_map(|f| {
            let mut v = vec![];
            let mut s = f.as_str();
            while let Some((d, _)) = s.rsplit_once('/') {
                v.push(d.to_string());
                s = d;
            }
            v
        })
        .collect();
    let mut map = CoverageMap {
        commit: j.commit.to_string(),
        made_at: j.now_secs,
        version: FORMAT,
        ..Default::default()
    };
    let strace = Command::new("strace")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success());
    map.reads_measured = strace;
    let mut all: Vec<String> = vec![];
    let mut cwd_of: BTreeMap<String, (String, PathBuf)> = BTreeMap::new();
    for b in &bins {
        let listed = sh(
            Command::new(&b.exe).arg("--list").current_dir(&b.cwd),
            "list",
        )?;
        map.bins.insert(b.bin.clone(), b.root_file.clone());
        // What the binary's compilation read besides Rust: a change there reaches all of it.
        if let Ok(dep) = std::fs::read_to_string(format!("{}.d", b.exe)) {
            let inputs: BTreeSet<String> = dep_info_files(&dep)
                .into_iter()
                .filter_map(|f| {
                    let rel = normalise_dep_path(&root, &b.cwd, &f)?;
                    let own = b.cwd.strip_prefix(&root).ok().and_then(|d| d.to_str());
                    // Rust of the binary's own package is followed by function; another
                    // crate's `.rs` (an `include_str!` across crates) only by this input.
                    let own_rs = rel.ends_with(".rs")
                        && own.is_some_and(|d| {
                            d.is_empty() || rel.strip_prefix(d).is_some_and(|r| r.starts_with('/'))
                        });
                    (tracked.contains(&rel) && !own_rs).then_some(rel)
                })
                .collect();
            if !inputs.is_empty() {
                map.inputs.insert(b.bin.clone(), inputs);
            }
        }
        for t in tests_listed(&String::from_utf8_lossy(&listed.stdout)) {
            let key = test_key(&b.bin, &t);
            cwd_of.insert(key.clone(), (b.exe.clone(), b.cwd.clone()));
            all.push(key);
        }
    }
    all.sort();
    all.dedup();
    let read = |p: &str| std::fs::read_to_string(root.join(p)).ok();
    let cur = Current::new(&read);
    // Entries the prior map still answers for are not run again (only shard 1 writes them).
    let listed: BTreeSet<String> = all.iter().cloned().collect();
    let changed_x = with_changed_execs(j.changed, &pkgs);
    let objects: Vec<&str> = spawned.iter().map(|e| e.path.as_str()).collect();
    let one = |n: usize, key: &str| -> Result<Ran, String> {
        let (exe, cwd) = cwd_of.get(key).ok_or("unknown test")?;
        let name = split_key(key).map_or("", |(_, n)| n);
        let dir = j.work_dir.join(format!("t{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // The run's own status does not matter: a red test still leaves its profile.
        let mut c = if strace {
            let mut c = Command::new("strace");
            c.args(["-f", "-qq", "-s", "4096", "-e", "trace=file,process", "-o"])
                .arg(dir.join("strace.txt"))
                .arg("--")
                .arg(exe);
            c
        } else {
            Command::new(exe)
        };
        if let Some(d) = &bins_dir {
            c.env("MASON_COVMAP_BINS", d);
        }
        c.args([name, "--exact"])
            .current_dir(cwd)
            .env("LLVM_PROFILE_FILE", dir.join("p-%p-%m.profraw"))
            // Helper binaries come from this job's instrumented build, and a spawned daemon is
            // stopped so that it writes its profile (tests/support/mod.rs).
            .env("RUSTFLAGS", flags)
            .env("CARGO_TARGET_DIR", j.target_dir)
            .env("MASON_COVMAP", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // A test that hangs would hold its shard until the runner's own limit cancels the whole
        // run and loses every result of the shard (2026-12-06: 400 of 419 measured, then nothing,
        // and no map since 2026-12-05). One killed here is left out, so it stays pending and
        // selection always runs it.
        let was = j.prior.and_then(|p| p.took.get(key)).copied();
        let limit = test_limit_secs(j.local, was, limit_override());
        if run_test_limited(&mut c, std::time::Duration::from_secs(limit), n)?.is_none() {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("{OVER_LIMIT} of {limit} s, killed"));
        }
        let reads = if strace {
            std::fs::read_to_string(dir.join("strace.txt"))
                .map(|t| {
                    let mut r =
                        reads_from_strace(&t, &root, cwd, &tracked, &dirs, &ignored_pids(&t));
                    r.extend(execs_from_strace(&t, &exec_names));
                    r
                })
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        let raws: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "profraw"))
            .collect();
        if raws.is_empty() {
            return Ok(Ran {
                reads,
                ..Default::default()
            });
        }
        let merged = dir.join("merged.profdata");
        let st = Command::new(&profdata)
            .args(["merge", "-sparse", "-o"])
            .arg(&merged)
            .args(&raws)
            .output()
            .map_err(|e| format!("llvm-profdata: {e}"))?;
        if !st.status.success() {
            return Err("llvm-profdata merge failed".into());
        }
        let mut c = Command::new(&cov);
        c.args(["export", "--format=text", "-instr-profile"])
            .arg(&merged)
            .arg(exe);
        for o in objects.iter().filter(|o| **o != exe.as_str()) {
            c.arg(format!("-object={o}"));
        }
        let ran = run_export(&mut c, &root, in_test_map);
        // The profiles are large: keep none past their test.
        let _ = std::fs::remove_dir_all(&dir);
        let (fns, files) = ran?;
        Ok(Ran { fns, files, reads })
    };
    let mut map = measure(
        map,
        &Refresh {
            listed: &listed,
            prior: j.prior,
            resume: j.resume,
            changed: &changed_x,
            cur: &cur,
            shard: j.shard,
            workers: j.workers,
            go_on: j.go_on,
            say: j.say,
        },
        &one,
    )?;
    // Every Rust file the map should know, with its residue as it stands at this commit.
    for f in tracked_list.iter().filter(|f| f.ends_with(".rs")) {
        if let Some(h) = cur.residue(f) {
            map.file_hashes.insert(f.clone(), h);
        }
    }
    Ok(map)
}

/// Stale entries above which a landing asks for a new map (`[coverage] refresh_stale` in
/// `daemon.toml` overrides it).
pub const REFRESH_STALE: usize = 300;
/// The least time between two incremental runs started for staleness.
pub const REFRESH_FLOOR_SECS: u64 = 2 * 3600;
/// With stale entries above the threshold, no map for this long raises an attention line.
pub const ALERT_AGE_SECS: u64 = 12 * 3600;

/// `[coverage] refresh_stale` from `daemon.toml`, read live; [`REFRESH_STALE`] without it.
pub fn refresh_stale(config_dir: &Path) -> usize {
    std::fs::read_to_string(config_dir.join("daemon.toml"))
        .ok()
        .and_then(|t| t.parse::<toml_edit::DocumentMut>().ok())
        .and_then(|doc| {
            doc.get("coverage")?
                .as_table_like()?
                .get("refresh_stale")?
                .as_integer()
        })
        .map_or(REFRESH_STALE, |n| n.max(0) as usize)
}

/// Is a new map due? None yet, or the one on disk is of the old format, or many tests are still
/// pending (at once, without an age floor), or a run was cut short,
/// or it is a day old and Rust sources or manifests changed since its commit (`changed_src`), or
/// more entries are stale than the threshold (`stale_over`) and the map is at least
/// [`REFRESH_FLOOR_SECS`] old, or somebody asked for one (`forced`: honoured at once).
pub fn due(
    old: Option<&CoverageMap>,
    now_secs: u64,
    changed_src: bool,
    forced: bool,
    stale_over: bool,
) -> bool {
    match old {
        None => true,
        Some(m) => {
            let age = now_secs.saturating_sub(m.made_at);
            forced
                || m.legacy()
                || m.work_left() > REFRESH_STALE
                || (m.work_left() > 0 && age >= 6 * 3600)
                || (age >= 24 * 3600 && changed_src)
                || (stale_over && age >= REFRESH_FLOOR_SECS)
        }
    }
}

/// Should a landing ask for a new map: more tests pending than `threshold`, or more entries stale
/// than it and the map not younger than the age floor. Pure.
pub fn should_refresh(
    old: Option<&CoverageMap>,
    now_secs: u64,
    stale: Option<usize>,
    threshold: usize,
) -> bool {
    if old.is_some_and(|m| m.work_left() > threshold) {
        return true;
    }
    match (old, stale) {
        (Some(m), Some(n)) => {
            n > threshold && now_secs.saturating_sub(m.made_at) >= REFRESH_FLOOR_SECS
        }
        _ => false,
    }
}

/// `1328` as `1,328`.
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// How often the reads are measured by a Linux run of their own.
pub const READS_EVERY_SECS: u64 = 7 * 24 * 3600;

/// Is a run to measure the reads due: none ever measured, a week old, or asked for. Pure.
pub fn reads_due(m: &CoverageMap, now_secs: u64, forced: bool) -> bool {
    forced
        || m.reads_base()
            .is_none_or(|(_, at)| now_secs.saturating_sub(at) >= READS_EVERY_SECS)
}

/// The age of the read data, for the test-step note: "file reads of 1a2b3c4 3 d old". Pure.
pub fn reads_note(m: &CoverageMap, now_secs: u64) -> String {
    let Some((commit, at)) = m.reads_base() else {
        return "no file reads measured".to_string();
    };
    let age = now_secs.saturating_sub(at);
    let how = if age < 48 * 3600 {
        format!("{} h", age / 3600)
    } else {
        format!("{} d", age / 86_400)
    };
    format!(
        "file reads of {} {how} old",
        commit.get(..7).unwrap_or(commit)
    )
}

/// What the run that measures the reads is given in place of the map: nothing to carry, and the
/// tests without a read record first in line.
pub fn reads_prior(m: &CoverageMap) -> CoverageMap {
    let mut p = CoverageMap::new(&m.commit, m.made_at);
    for k in m.test_keys().chain(m.pending.iter().map(String::as_str)) {
        if !m.has_reads(k) {
            p.pending.insert(k.to_string());
        }
    }
    p.never = m.never.intersection(&p.pending).cloned().collect();
    p
}

/// How old the map is and how many of its entries no longer hold, for the test-step note and
/// `mason check --explain`: "map 9 h old, 1,328 entries stale". Pure.
pub fn age_note(m: &CoverageMap, now_secs: u64, stale: usize) -> String {
    let age = now_secs.saturating_sub(m.made_at);
    let how = if age < 3600 {
        format!("{} min", age / 60)
    } else {
        format!("{} h", age / 3600)
    };
    format!("map {how} old, {} entries stale", thousands(stale))
}

/// What the map holds and lacks, beside [`age_note`]'s stale count: "1,710 tests measured,
/// 6,641 pending (not reached), 27 not measurable". Pure.
pub fn counts_note(m: &CoverageMap) -> String {
    format!(
        "{} tests measured, {} pending (not reached), {} not measurable",
        thousands(m.test_count()),
        thousands(m.work_left()),
        thousands(m.not_measurable())
    )
}

/// How many of the map's tests no longer hold against the text `read` gives. The picker's own
/// test, so it is the number of tests staleness adds to a pick of every binary.
pub fn stale_count(m: &CoverageMap, read: &dyn Fn(&str) -> Option<String>) -> usize {
    if m.legacy() {
        return 0;
    }
    let cur = Current::new(read);
    m.test_keys().filter(|k| !entry_holds(m, k, &cur)).count()
}

/// The attention text when no map has finished for [`ALERT_AGE_SECS`] while the stale count is
/// above `threshold`. Pure.
pub fn stale_alert(age_secs: u64, stale: usize, threshold: usize) -> Option<String> {
    (age_secs >= ALERT_AGE_SECS && stale > threshold).then(|| {
        format!(
            "No coverage map refresh has finished for {} h and {} entries are stale (threshold {}): \
             every test step runs them again. The refresh runs after landings: check the coverage map job.",
            age_secs / 3600,
            thousands(stale),
            thousands(threshold)
        )
    })
}

/// What a refresh of `m` has to measure, in test-seconds: its `stale` entries and its pending
/// tests that can be measured, each at the seconds it took last time or [`UNKNOWN_SECS`].
pub fn work_secs<'a>(m: &'a CoverageMap, stale: impl IntoIterator<Item = &'a str>) -> u64 {
    stale
        .into_iter()
        .chain(
            m.pending
                .iter()
                .map(String::as_str)
                .filter(|k| !m.never.contains(*k)),
        )
        .map(|k| m.took.get(k).map_or(UNKNOWN_SECS, |t| u64::from(*t)))
        .sum()
}

/// How many runners a map run is split over, by the test-seconds it has to measure
/// ([`work_secs`]): a map made from nothing (`None`) is a full build and run of every test and
/// goes to [`MAX_SHARDS`].
pub fn shards_for_secs(work: Option<u64>) -> u32 {
    match work {
        None => MAX_SHARDS,
        Some(s) => s.div_ceil(SHARD_SECS).clamp(1, u64::from(MAX_SHARDS)) as u32,
    }
}

/// [`shards_for_secs`] for tests whose time is not known.
pub fn shards_for(tests: Option<usize>) -> u32 {
    shards_for_secs(tests.map(|n| n as u64 * UNKNOWN_SECS))
}

/// The most runners one map run uses.
pub const MAX_SHARDS: u32 = 10;
/// How many tests of unknown time one runner is given.
pub const PER_SHARD: usize = 500;
/// The seconds a test is taken to need when it was never timed.
pub const UNKNOWN_SECS: u64 = 20;
/// The test-seconds one runner is given: inside [`BUDGET_SECS`] with two tests at once.
pub const SHARD_SECS: u64 = PER_SHARD as u64 * UNKNOWN_SECS;
const _: () = assert!(SHARD_SECS <= 2 * BUDGET_SECS);

/// What the runner runs for a `covmap` run (#780): the daemon's own coverage job, in this
/// checkout, writing [`RESULTS_GLOB`]. `rustup component add llvm-tools` is here, not in the
/// workflow, so the workflow file stays as it is; so is `strace`, which the job uses where it can
/// to see which files the tests open (a runner without it makes a map with no read data).
pub const REMOTE_COMMAND: &str = "rustup component add llvm-tools && \
(command -v strace >/dev/null 2>&1 || sudo apt-get install -y -qq strace >/dev/null 2>&1 || true) && \
cargo run -q -p mason-daemon --bin masond -- covmap-job";

/// The results the remote run leaves in the checkout's root: one file per shard, named for it.
pub const RESULTS_GLOB: &str = "covmap-shard-*.kv";

pub fn results_name(shard: u32) -> String {
    format!("covmap-shard-{shard}.kv")
}

/// Files the daemon may leave in the checkout for the job (#1618): the map to reuse, and the
/// paths changed since its commit, one per line.
pub const PRIOR: &str = "covmap-prior.kv";
pub const CHANGED: &str = "covmap-changed.txt";

/// How long the job measures before it stops and returns a partial map (seconds): inside
/// [`REMOTE_LIMIT`], which also covers the build and the upload.
const BUDGET_SECS: u64 = 85 * 60;

/// The longest the job lets one test run while measuring it (seconds). A test over it is killed
/// and stays pending, which selection always runs.
pub const TEST_LIMIT_SECS: u64 = 900;

/// The limit of a run on this machine (decision 4037): a hung test holds one of the shared test
/// worlds, so it is stopped sooner. Under coverage 99.9 % of passing tests end within 93 s
/// (2026-12-27, 8,698 tests).
pub const LOCAL_TEST_LIMIT_SECS: u64 = 300;

/// A test that last took more than this under coverage keeps [`TEST_LIMIT_SECS`] on this machine.
pub const LONG_TEST_SECS: u32 = 150;

/// Tests the job does not measure: they stay pending, which selection always runs. The 27 tests
/// of `exit_runner_budget` each run the whole exit-script runner in a throwaway repository under
/// `strace -f`, and 3 to 19 of them per run went past the per-test limit (2026-12-10, 12-14), a
/// quarter hour each. Their cause was not found (decision 2618); until it is, they are left out
/// rather than measured without `strace`, because empty reads would let a change to a file they
/// open go unselected.
fn not_measured(key: &str) -> bool {
    split_key(key).is_some_and(|(bin, _)| bin == "mason-daemon/exit_runner_budget")
}

/// `MASON_COVMAP_TEST_LIMIT_SECS` (tests).
fn limit_override() -> Option<u64> {
    std::env::var("MASON_COVMAP_TEST_LIMIT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n >= 1)
}

/// The limit of one test: `set` if given; else [`TEST_LIMIT_SECS`] away from this machine, and on
/// it [`LOCAL_TEST_LIMIT_SECS`] unless the test last took `was` above [`LONG_TEST_SECS`].
fn test_limit_secs(local: bool, was: Option<u32>, set: Option<u64>) -> u64 {
    set.unwrap_or(if local && was.is_none_or(|t| t <= LONG_TEST_SECS) {
        LOCAL_TEST_LIMIT_SECS
    } else {
        TEST_LIMIT_SECS
    })
}

/// The [`Job::workers`] of a map job on a machine of `cores` cores. `shared` is a machine that
/// does other work too (the coordinator, a node): a sixth of its cores, at least one and at most
/// six, because each worker runs a whole integration test and then `llvm-cov export` (several
/// threads, hundreds of MiB). One worker per core took a 36-core coordinator to 30 exports
/// holding 21 GB and overloaded it for over half an hour (2026-12-29). A GitHub runner is the
/// job's alone and keeps every core (0).
fn map_workers(cores: usize, shared: bool) -> usize {
    if shared {
        (cores / 6).clamp(1, 6)
    } else {
        0
    }
}

/// [`map_workers`] of this machine.
fn workers_here(shared: bool) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    map_workers(cores, shared)
}

/// The environment variable that marks every process a measured test started (inherited by its
/// descendants, also by those that moved to a session of their own). Its value is
/// `<job pid>-<test number>`.
const TAG_VAR: &str = "MASON_COVMAP_TAG";

/// The group leaders of the tests that are running now, so the job can end them before it exits.
static LIVE: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// Pids of processes (Linux: `/proc`; macOS: `ps -E`) whose environment carries
/// `MASON_COVMAP_TAG` starting with `prefix`: what a test left running even after it moved a child
/// to a new session and exited.
#[cfg(target_os = "macos")]
fn tagged_pids(prefix: &str) -> Vec<u32> {
    let me = std::process::id();
    let mut pids = mason_platform::process::pids_with_env(&format!("{TAG_VAR}={prefix}"));
    pids.retain(|pid| *pid != me);
    pids
}

#[cfg(not(target_os = "macos"))]
fn tagged_pids(prefix: &str) -> Vec<u32> {
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return vec![];
    };
    let want = format!("{TAG_VAR}={prefix}");
    let me = std::process::id();
    rd.flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
        .filter(|pid| *pid != me)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|b| {
                b.split(|c| *c == 0)
                    .any(|kv| kv.starts_with(want.as_bytes()))
            })
        })
        .collect()
}

/// End everything a test started: its group, every process found under it (also those in a new
/// session, noted in `snap` while they had a parent in the tree) and every process tagged with
/// `prefix`. Children are found with `ps` (`pgrep -P` where it exists is the same walk).
fn sweep(snap: &mut mason_platform::process::TreeSnapshot, group: u32, prefix: &str) {
    use mason_platform::process::{signal_group, signal_process, Signal};
    snap.refresh();
    let _ = signal_group(group, Signal::Kill);
    snap.signal(Signal::Kill);
    for pid in tagged_pids(prefix) {
        let _ = signal_process(pid, Signal::Kill);
    }
}

/// Run one measured test to its end or `limit`. `Some(code)`: it ended; `None`: it was over the
/// limit and was killed. Either way nothing it started is left running afterwards: the group,
/// the descendants noted while it ran and anything tagged with its number are killed (a test
/// that moved a child to a session of its own got away from the group kill alone, and a child
/// that outlived it held the shard job open until the runner's limit, 2026-12-14).
fn run_test_limited(
    cmd: &mut Command,
    limit: std::time::Duration,
    n: usize,
) -> Result<Option<i32>, String> {
    use mason_platform::process::{signal_group, spawn_group, Signal, TreeSnapshot};
    let prefix = format!("{}-{n}", std::process::id());
    cmd.env(TAG_VAR, &prefix);
    let mut child = spawn_group(cmd).map_err(|e| e.to_string())?;
    let pid = child.id();
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
    let mut snap = TreeSnapshot::take(pid, &[]);
    let end = std::time::Instant::now() + limit;
    let mut last_look = std::time::Instant::now();
    let r = loop {
        match child.try_wait() {
            Err(e) => break Err(e.to_string()),
            Ok(Some(st)) => break Ok(st.code()),
            Ok(None) if std::time::Instant::now() >= end => {
                snap.refresh();
                let _ = signal_group(pid, Signal::Kill);
                let _ = child.kill();
                let _ = child.wait();
                break Ok(None);
            }
            Ok(None) => {
                if last_look.elapsed() >= std::time::Duration::from_secs(1) {
                    snap.refresh();
                    last_look = std::time::Instant::now();
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    };
    sweep(&mut snap, pid, &prefix);
    LIVE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|p| *p != pid);
    r
}

/// Kill the group of every test still running and everything tagged by this job (the job is
/// about to exit).
fn end_tests() {
    let live: Vec<u32> = std::mem::take(&mut *LIVE.lock().unwrap_or_else(|e| e.into_inner()));
    for g in live {
        let _ = mason_platform::process::signal_group(g, mason_platform::process::Signal::Kill);
    }
    for pid in tagged_pids(&format!("{}-", std::process::id())) {
        let _ = mason_platform::process::signal_process(pid, mason_platform::process::Signal::Kill);
    }
}

/// `masond covmap-job`: make the map of the checkout in the current directory, or one shard of it
/// (`MASON_SHARD`, `MASON_SHARDS`), and write it to [`results_name`]. The commit comes from
/// `MASON_COVMAP_COMMIT` (the runner's checkout is a snapshot commit, not the base tip). Returns
/// the exit code.
pub fn job_main() -> i32 {
    let Ok(cwd) = std::env::current_dir() else {
        return 2;
    };
    let Ok(commit) = std::env::var("MASON_COVMAP_COMMIT") else {
        eprintln!("covmap-job: MASON_COVMAP_COMMIT is not set");
        return 2;
    };
    let num = |k: &str, d: u32| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|n| *n >= 1)
            .unwrap_or(d)
    };
    let shards = num("MASON_SHARDS", 1);
    let shard = num("MASON_SHARD", 1).min(shards);
    // The runner's limit is 2 h and the build came first: stop measuring well inside it and hand
    // back what is finished.
    let budget = std::env::var("MASON_COVMAP_BUDGET_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(BUDGET_SECS);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(budget);
    let prior = std::fs::read_to_string(cwd.join(PRIOR))
        .ok()
        .and_then(|t| CoverageMap::decode(&t));
    let changed: BTreeSet<String> = std::fs::read_to_string(cwd.join(CHANGED))
        .map(|t| t.lines().map(String::from).collect())
        .unwrap_or_default();
    let r = run_job(&Job {
        wt: &cwd,
        commit: &commit,
        target_dir: &cwd.join("target/covmap"),
        work_dir: &cwd.join("target/covmap-prof"),
        now_secs: now_secs(),
        go_on: &|| std::time::Instant::now() < deadline,
        // A node's job environment sets `MASON_NODE`; a GitHub runner's does not.
        workers: workers_here(std::env::var_os("MASON_NODE").is_some()),
        prior: prior.as_ref(),
        resume: false,
        changed: &changed,
        shard: (shard, shards),
        local: false,
        // Unbuffered, and one write a line: what is said before a kill is in the pipe.
        say: &|l| {
            use std::io::Write;
            let _ = std::io::stderr().write_all(format!("covmap-job: {l}\n").as_bytes());
        },
    });
    let code = match r {
        Ok(m) => match std::fs::write(cwd.join(results_name(shard)), m.encode()) {
            Ok(()) => {
                eprintln!("covmap-job: shard {shard} wrote {}", results_name(shard));
                0
            }
            Err(e) => {
                eprintln!("covmap-job: cannot write {}: {e}", results_name(shard));
                1
            }
        },
        Err(e) => {
            eprintln!("covmap-job: {e:?}");
            1
        }
    };
    // The file is written: end the process now, not by returning through whatever a test left
    // running (a job that outlived its shard held the run to its 2 h limit and lost every shard).
    end_tests();
    std::process::exit(code);
}

/// A map made on GitHub or a node is used only if it is of the commit asked for.
pub fn accept(text: &str, tip: &str) -> Result<CoverageMap, String> {
    let m = CoverageMap::decode(text).ok_or("the run returned no coverage map")?;
    if m.commit != tip {
        return Err(format!("the map is of {}, not of {tip}", m.commit));
    }
    Ok(m)
}

/// The facts a due-check needs, as the daemon finds them.
pub struct Want<'a> {
    pub old: Option<&'a CoverageMap>,
    pub tip: &'a str,
    pub changed_src: bool,
    pub now_secs: u64,
    /// The owner asked for a map now ([`request`]).
    pub forced: bool,
    /// Runners to split the run over (see [`shards_for`]); 0 or 1: one.
    pub shards: u32,
}

/// Ask GitHub for a map when one is due: one run of kind `covmap` on `tip` (`site.cwd` is a
/// checkout of it), whose command is [`REMOTE_COMMAND`] and whose results are [`RESULTS_GLOB`].
/// `Ok(None)`: none is due, nothing was pushed.
pub fn make_remote(
    site: &crate::remote::Site,
    want: &Want,
    project: &str,
    log_dir: &Path,
    limit: std::time::Duration,
    stop: &dyn Fn() -> Option<crate::remote::StopWhy>,
    grant: &crate::remote::Grant,
) -> Result<Option<CoverageMap>, String> {
    use crate::remote as rm;
    // `pass` already decided a run is due (staleness included): only the other causes are
    // checked again here, and a stale-entry run is let through once the map is past the floor.
    let spec = rm::with_site_env(covmap_spec(want, project, limit, "ubuntu-latest"), site);
    // A run an earlier daemon left going is collected whether or not a new one is due.
    let out_already = rm::live_run_ids(log_dir, &spec.id).contains(&spec.id);
    if !out_already && !due(want.old, want.now_secs, want.changed_src, want.forced, true) {
        return Ok(None);
    }
    clear_results(&site.cwd);
    let out = match rm::execute_sharded(site, &spec, log_dir, stop, grant) {
        Ok(o) => o,
        Err(rm::Fail::Environmental(e)) | Err(rm::Fail::Error(e)) => return Err(e),
    };
    // The daemon stopped and the run goes on: the next start collects it. Not a failure.
    if matches!(out, rm::Outcome::Stopped(rm::StopWhy::Detached)) {
        return Ok(None);
    }
    read_map(out, &site.cwd, want.tip, want.shards.max(1)).map(Some)
}

fn clear_results(cwd: &Path) {
    for f in result_files(cwd) {
        let _ = std::fs::remove_file(f);
    }
}

/// The shard result files in `cwd`.
fn result_files(cwd: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(cwd)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with("covmap-shard-") && n.ends_with(".kv")
            })
        })
        .collect();
    v.sort();
    v
}

/// How many shard result files in `cwd` hold a map of `tip`.
fn kept_shards(cwd: &Path, tip: &str) -> usize {
    result_files(cwd)
        .iter()
        .filter(|p| std::fs::read_to_string(p).is_ok_and(|t| accept(&t, tip).is_ok()))
        .count()
}

/// The run that makes the map of `want.tip`, away from this machine.
fn covmap_spec(
    want: &Want,
    project: &str,
    limit: std::time::Duration,
    runs_on: &str,
) -> crate::remote::RunSpec {
    let id = format!("covmap-{}", &want.tip[..want.tip.len().min(12)]);
    let env = vec![("MASON_COVMAP_COMMIT".to_string(), want.tip.to_string())];
    let mut spec =
        crate::remote::spec_for(project, &id, None, REMOTE_COMMAND, limit, &env, runs_on, "");
    spec.suite = "covmap".into();
    spec.results_file = Some(RESULTS_GLOB.into());
    // Split over runners on GitHub; a node runs the whole of it (decision 1655).
    if runs_on != "node" && want.shards > 1 {
        spec.shards = want.shards;
        spec.shard_lists = vec![vec![]; want.shards as usize];
        spec.partial_lists = true;
        // A lost shard's tests stay pending; running it again only delays the map by hours.
        spec.keep_delivered = true;
    }
    spec
}

/// The last `n` non-empty lines of a run's log, as ": a | b | c" (empty for no output).
fn log_tail(output: &str, n: usize) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(": {}", lines[lines.len().saturating_sub(n)..].join(" | "))
}

/// The map a finished run left in the checkout `cwd`: its shards, put together. Every shard
/// file that is there and valid is kept, whatever the run's exit code and whether it was cut at
/// its limit: a run whose shards measured and whose job then hung still made a map (#2857). A
/// shard with no usable file is left out (its tests are unknown to the map, so selection runs
/// them). `Err` only when no file can be read. `asked` is the number of shards the run was
/// split into, for the log.
fn read_map(
    out: crate::remote::Outcome,
    cwd: &Path,
    tip: &str,
    asked: u32,
) -> Result<CoverageMap, String> {
    let f = match out {
        crate::remote::Outcome::Done(f) => f,
        crate::remote::Outcome::Stopped(_) => return Err("stopped".into()),
    };
    let files = result_files(cwd);
    let mut all: Option<CoverageMap> = None;
    let mut kept = 0u32;
    let mut first_err: Option<String> = None;
    for p in files {
        let part = std::fs::read_to_string(&p)
            .map_err(|e| format!("cannot read {}: {e}", p.display()))
            .and_then(|text| accept(&text, tip));
        match part {
            Ok(part) => {
                kept += 1;
                match all.as_mut() {
                    Some(m) => m.absorb(&part),
                    None => all = Some(part),
                }
            }
            Err(e) => {
                tracing::warn!("coverage map: {} left out: {e}", p.display());
                first_err.get_or_insert(e);
            }
        }
    }
    match all {
        Some(m) => {
            if f.code != 0 || kept < asked {
                tracing::warn!(
                    "coverage map: kept {kept} of {asked} shards of a run that ended with code {}{}",
                    f.code,
                    if f.timed_out { " (cut at its limit)" } else { "" }
                );
            }
            Ok(m)
        }
        None => Err(format!(
            "{} (0 of {asked} shards kept)",
            match first_err {
                Some(e) => e,
                None if f.code != 0 => format!(
                    "the covmap run exited {} and left no covmap-shard-*.kv{}",
                    f.code,
                    log_tail(&f.output, 5)
                ),
                None => "the covmap run left no covmap-shard-*.kv".to_string(),
            }
        )),
    }
}

/// What the daemon remembers about map runs between passes and restarts (#1618): a run that is
/// out, and how often runs failed in a row. Kept in `covmap/state.kv`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunState {
    /// Failed runs in a row.
    pub failures: u32,
    /// Unix seconds of the last failure.
    pub last_fail: u64,
    /// Unix seconds a run was started, 0 when none is out.
    pub out_since: u64,
    pub last_error: String,
    /// Unix seconds the pass queued for runner units and is still waiting, 0 when it is not.
    pub waiting_since: u64,
    /// How many runner units it waits for.
    pub waiting_units: u32,
    /// What the scheduler last said holds the waiting run.
    pub waiting_why: String,
    /// Finished runs in a row after which no fewer tests were pending than before.
    pub stalls: u32,
    /// The pending tests after the last finished run.
    pub pending_left: usize,
}

/// A map that has waited this long for runner units ranks ahead of ordinary task work.
pub const MAP_PROMOTE_AFTER_S: u64 = 600;

/// A wait this long is shown in the alert (a short wait is the normal queue).
pub const WAIT_ALERT_AFTER_S: u64 = 300;

/// Failures in a row that raise an alert.
pub const ALERT_AFTER: u32 = 2;

/// Finished runs in a row without fewer pending tests that raise an alert.
pub const STALL_ALERT_AFTER: u32 = 3;

impl RunState {
    pub fn encode(&self) -> String {
        format!(
            "failures={}\nlast_fail={}\nout_since={}\nlast_error={}\nwaiting_since={}\n\
             waiting_units={}\nwaiting_why={}\nstalls={}\npending_left={}\n",
            self.failures,
            self.last_fail,
            self.out_since,
            self.last_error.replace('\n', " "),
            self.waiting_since,
            self.waiting_units,
            self.waiting_why,
            self.stalls,
            self.pending_left
        )
    }

    pub fn decode(text: &str) -> RunState {
        let mut s = RunState::default();
        for l in text.lines() {
            match l.split_once('=') {
                Some(("failures", v)) => s.failures = v.parse().unwrap_or(0),
                Some(("last_fail", v)) => s.last_fail = v.parse().unwrap_or(0),
                Some(("out_since", v)) => s.out_since = v.parse().unwrap_or(0),
                Some(("last_error", v)) => s.last_error = v.into(),
                Some(("waiting_since", v)) => s.waiting_since = v.parse().unwrap_or(0),
                Some(("waiting_units", v)) => s.waiting_units = v.parse().unwrap_or(0),
                Some(("waiting_why", v)) => s.waiting_why = v.into(),
                Some(("stalls", v)) => s.stalls = v.parse().unwrap_or(0),
                Some(("pending_left", v)) => s.pending_left = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        s
    }

    /// Seconds to wait after the last failure: an hour, doubling, at most a day.
    pub fn backoff_secs(&self) -> u64 {
        if self.failures == 0 {
            return 0;
        }
        (3600u64 << (self.failures - 1).min(5)).min(24 * 3600)
    }

    /// May a run start now? `Err` says why not: one is still out (a run that has had its limit
    /// and a margin is taken as lost), or the last one failed too recently.
    pub fn may_start(&self, now: u64) -> Result<(), String> {
        let limit = REMOTE_LIMIT.as_secs() + 600;
        if self.out_since > 0 && now.saturating_sub(self.out_since) < limit {
            return Err("a run is still out".into());
        }
        let until = self.last_fail + self.backoff_secs();
        if self.failures > 0 && now < until {
            return Err(format!("backing off for {} s", until - now));
        }
        Ok(())
    }

    pub fn started(&mut self, now: u64) {
        self.out_since = now;
        self.waiting_since = 0;
        self.waiting_units = 0;
        self.waiting_why.clear();
    }

    /// A run ended: `Ok` (a whole or partial map) clears the failures; `Err` counts one.
    pub fn ended(&mut self, now: u64, r: Result<(), String>) {
        self.out_since = 0;
        self.waiting_since = 0;
        self.waiting_units = 0;
        self.waiting_why.clear();
        match r {
            Ok(()) => {
                self.failures = 0;
                self.last_error.clear();
            }
            Err(e) => {
                self.failures += 1;
                self.last_fail = now;
                self.last_error = e;
            }
        }
    }

    /// A finished run left `after` tests pending where there were `before`.
    pub fn pending_went(&mut self, before: usize, after: usize) {
        self.pending_left = after;
        self.stalls = if after > 0 && after >= before {
            self.stalls + 1
        } else {
            0
        };
    }

    /// The alert text once [`STALL_ALERT_AFTER`] finished runs in a row did not shrink the
    /// pending list.
    pub fn stall_alert(&self, project: &str) -> Option<String> {
        (self.stalls >= STALL_ALERT_AFTER).then(|| {
            format!(
                "The coverage map of project {project} has had {} finished refreshes without \
                 fewer pending tests ({} pending): every pick of their binaries runs them. Check \
                 the coverage map job's log for tests that fail to measure or runners cut off.",
                self.stalls,
                thousands(self.pending_left)
            )
        })
    }

    /// "waiting for N runner units since T", once the wait is long enough to matter.
    pub fn waiting_text(&self, now: u64) -> Option<String> {
        (self.waiting_since > 0 && now.saturating_sub(self.waiting_since) >= WAIT_ALERT_AFTER_S)
            .then(|| {
                let mut text = format!(
                    "waiting for {} runner units since {} UTC",
                    self.waiting_units,
                    mason_core::introspect::utc_minute(self.waiting_since * 1000)
                );
                if !self.waiting_why.is_empty() {
                    text.push_str(&format!(" ({})", self.waiting_why));
                }
                text
            })
    }

    /// The alert text once [`ALERT_AFTER`] runs failed in a row; `made_at` is the age base of the
    /// map on disk.
    pub fn alert(&self, project: &str, made_at: Option<u64>, now: u64) -> Option<String> {
        let age = match made_at {
            Some(t) => format!(
                "the map on disk is {} old",
                mason_core::progress_text::duration(now.saturating_sub(t) * 1000)
            ),
            None => "there is no map on disk".to_string(),
        };
        // A map that waits for runners says so, in place of an old failure's text.
        if let Some(w) = self.waiting_text(now) {
            return Some(format!(
                "The coverage map of project {project} is {w}; {age}, so test selection runs \
                 whole every test binary the map does not cover."
            ));
        }
        if self.failures < ALERT_AFTER {
            return None;
        }
        Some(format!(
            "The coverage map of project {project} could not be made {} times in a row ({}); {age}, \
             so test selection runs whole every test binary the map does not cover. The next try \
             is in {} s.",
            self.failures,
            self.last_error,
            (self.last_fail + self.backoff_secs()).saturating_sub(now)
        ))
    }
}

/// Where a queued map lease stands after one look.
#[derive(Debug, PartialEq, Eq)]
pub enum RunnerWait {
    Granted,
    Gone,
    Waiting,
}

/// One look at a map's lease for `units` runner units. While it waits, the first look records
/// `waiting_since`/`waiting_units` in `dir`'s state and logs once; after
/// [`MAP_PROMOTE_AFTER_S`] the lease is promoted for one unit, once (`promoted`). The
/// caller loops on its own background thread, and calls [`clear_wait`] when it stops waiting.
pub fn poll_runners(
    broker: &crate::sched::Broker,
    id: u64,
    dir: &Path,
    what: &str,
    units: u32,
    now: u64,
    promoted: &mut bool,
) -> RunnerWait {
    match broker.lease_poll(id) {
        crate::sched::LeaseState::Granted { .. } => RunnerWait::Granted,
        crate::sched::LeaseState::Gone => {
            clear_wait(dir);
            RunnerWait::Gone
        }
        crate::sched::LeaseState::Waiting { explain } => {
            let mut st = load_state(dir);
            let why = explain.replace('\n', " ");
            let first = st.waiting_since == 0;
            if first {
                st.waiting_since = now;
                st.waiting_units = units;
                tracing::info!("{what}: queued for {units} runner units: {why}");
            }
            let mut changed = first || st.waiting_why != why;
            st.waiting_why = why;
            if !*promoted && now.saturating_sub(st.waiting_since) >= MAP_PROMOTE_AFTER_S {
                *promoted = broker.lease_promote(id);
                if *promoted {
                    st.waiting_units = 1;
                    changed = true;
                    tracing::info!("{what}: waited {MAP_PROMOTE_AFTER_S} s for runners; the next free unit goes to it, ahead of task steps");
                }
            }
            if changed {
                save_state(dir, &st);
            }
            RunnerWait::Waiting
        }
    }
}

/// The pass stopped waiting (shutdown, a restart): forget the wait.
pub fn clear_wait(dir: &Path) {
    let mut st = load_state(dir);
    if st.waiting_since > 0 || st.waiting_units > 0 {
        st.waiting_since = 0;
        st.waiting_units = 0;
        st.waiting_why.clear();
        save_state(dir, &st);
    }
}

/// Forget a run that ended with an earlier daemon, so that the next one need not wait out its
/// limit. `left` is the `out_since` this daemon found at its start; a run started since has
/// another. A run made on this machine works inside the daemon and cannot outlive it. One on
/// GitHub or a node can, and has a live record: it is adopted, not forgotten. `true` if forgotten.
pub fn forget_lost_run(dir: &Path, left: u64) -> bool {
    let mut st = load_state(dir);
    if left == 0
        || st.out_since != left
        || !crate::remote::live_run_ids(&dir.join("remote"), "covmap-").is_empty()
    {
        return false;
    }
    st.out_since = 0;
    save_state(dir, &st);
    tracing::info!(
        "coverage map: the run an earlier daemon was making ended with it; a new one may start"
    );
    true
}

/// Wait for lease `id` until it is granted. `true` when granted. A shutdown ends the wait: the
/// lease is closed and the wait forgotten. A moving base does not: the lease keeps its place,
/// and the caller reads the tip once it is granted.
pub fn await_runners(
    d: &crate::daemon::Daemon,
    id: u64,
    dir: &Path,
    what: &str,
    units: u32,
) -> bool {
    let mut promoted = false;
    loop {
        if d.is_shutting_down() {
            clear_wait(dir);
            d.broker.lease_close(id);
            return false;
        }
        match poll_runners(&d.broker, id, dir, what, units, now_secs(), &mut promoted) {
            RunnerWait::Granted => return true,
            RunnerWait::Gone => return false,
            RunnerWait::Waiting => std::thread::sleep(std::time::Duration::from_secs(2)),
        }
    }
}

fn state_file(dir: &Path) -> PathBuf {
    dir.join("state.kv")
}

pub fn load_state(dir: &Path) -> RunState {
    std::fs::read_to_string(state_file(dir))
        .map(|t| RunState::decode(&t))
        .unwrap_or_default()
}

pub(crate) fn save_state(dir: &Path, s: &RunState) {
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join("state.kv.tmp");
    let _ = std::fs::write(&tmp, s.encode()).and_then(|()| std::fs::rename(&tmp, state_file(dir)));
}

/// What the alert pass takes from the map file: its `made_at` and `commit`, and whether it is
/// the old format. `None` when the file does not decode. Read again only when the file changes
/// (see [`crate::statcache`]), so the pass every 5 s does not decode a multi-megabyte map.
#[derive(Debug, Clone, PartialEq)]
struct MapHead {
    made_at: u64,
    commit: String,
    legacy: bool,
}

static MAP_HEAD: std::sync::LazyLock<crate::statcache::StatCache<Option<MapHead>>> =
    std::sync::LazyLock::new(crate::statcache::StatCache::new);

fn map_head(cache: &crate::statcache::StatCache<Option<MapHead>>, file: &Path) -> Option<MapHead> {
    cache
        .get(file, |p| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|t| CoverageMap::decode(&t))
                .map(|m| MapHead {
                    made_at: m.made_at,
                    commit: m.commit.clone(),
                    legacy: m.legacy(),
                })
        })
        .and_then(|h| (*h).clone())
}

/// [`stale_estimate`] from the map's head: the answer is kept by (repo, map commit, `made_at`,
/// tip), so the map itself is decoded (`load`) only when that question is new.
fn stale_estimate_of(
    repo: &Path,
    head: &MapHead,
    tip: &str,
    load: impl FnOnce() -> Option<CoverageMap>,
) -> Option<usize> {
    if head.legacy {
        return None;
    }
    let key = (
        repo.to_path_buf(),
        head.commit.clone(),
        head.made_at,
        tip.to_string(),
    );
    stale_memo(&STALE_MEMO, key, || {
        let old = load()?;
        stale_from_git(repo, &old, tip)
    })
}

/// The commit a base ref names: from the ref files, else git. Empty when neither can say.
fn tip_of(repo: &Path, base_ref: &str) -> String {
    crate::file_hold::read_ref(repo, base_ref).unwrap_or_else(|| {
        mason_landing::git::run(repo, &["rev-parse", base_ref])
            .map(|t| t.trim().to_string())
            .unwrap_or_default()
    })
}

/// The covmap alert, if runs keep failing: (key, kind, text).
pub fn alerts(d: &crate::daemon::Daemon) -> Vec<(String, String, String)> {
    let dir = d.cfg.data_dir.join("covmap");
    let file = file_in(&dir);
    let head = map_head(&MAP_HEAD, &file);
    let made = head.as_ref().map(|h| h.made_at);
    let proj = d.projects().into_values().find(|p| maps_project(p));
    let project = proj.as_ref().map_or("mason".to_string(), |p| p.id.clone());
    let mut out: Vec<(String, String, String)> = load_state(&dir)
        .alert(&project, made, now_secs())
        .map(|t| ("covmap".to_string(), "covmap".to_string(), t))
        .into_iter()
        .collect();
    if let Some(t) = load_state(&dir).stall_alert(&project) {
        out.push(("covmap-pending".to_string(), "covmap".to_string(), t));
    }
    // No refresh for 12 h while the stale count is over the threshold.
    if let (Some(head), Some(p)) = (head, proj) {
        let age = now_secs().saturating_sub(head.made_at);
        if age >= ALERT_AGE_SECS {
            let tip = tip_of(&p.path, &p.base_ref());
            let n = stale_estimate_of(&p.path, &head, &tip, || {
                std::fs::read_to_string(&file)
                    .ok()
                    .and_then(|t| CoverageMap::decode(&t))
            })
            .unwrap_or(0);
            if let Some(t) = stale_alert(age, n, refresh_stale(&d.cfg.config_dir)) {
                out.push(("covmap-stale".to_string(), "covmap".to_string(), t));
            }
        }
    }
    out
}

/// The one way this module starts a thread: a panic in `body` is filed as a bug. What the body
/// holds is released by its own guards ([`OnePass`], `CloseLease`, [`RunOut`]).
fn spawn_guarded(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    what: &'static str,
    body: impl FnOnce(&std::sync::Arc<crate::daemon::Daemon>) + Send + 'static,
) {
    let d = d.clone();
    std::thread::spawn(move || crate::bg::guarded(&d, what, || {}, || body(&d)));
}

/// Ends, on unwind, the run recorded in a state directory: a panic would otherwise leave
/// `out_since` set, and no run would start again until it is taken as lost, restarts included.
/// It counts as a failure, so a pass that always panics backs off.
struct RunOut(PathBuf);

impl Drop for RunOut {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let mut st = load_state(&self.0);
        if st.out_since > 0 {
            st.ended(now_secs(), Err("the run's thread panicked".into()));
            save_state(&self.0, &st);
        } else {
            clear_wait(&self.0);
        }
    }
}

/// A batch landed on the base: if the map has gone stale past the threshold, ask for a new one
/// (the incremental run measures only the stale tests). Works in a thread: git calls.
pub fn after_landing(d: &std::sync::Arc<crate::daemon::Daemon>, pid: mason_core::ProjectId) {
    spawn_guarded(d, "coverage map after a landing", move |d| {
        use mason_landing::git;
        let Some(dir) = DIR.get().cloned() else {
            return;
        };
        let Some(p) = d.projects().remove(&pid).filter(|p| maps_project(p)) else {
            return;
        };
        if request_file(&dir).exists() {
            return;
        }
        let Ok(tip) = git::run(&p.path, &["rev-parse", &p.base_ref()]) else {
            return;
        };
        let old = std::fs::read_to_string(file_in(&dir))
            .ok()
            .and_then(|t| CoverageMap::decode(&t));
        let stale = stale_estimate(&p.path, old.as_ref(), tip.trim());
        if !should_refresh(
            old.as_ref(),
            now_secs(),
            stale,
            refresh_stale(&d.cfg.config_dir),
        ) {
            return;
        }
        let _ = std::fs::create_dir_all(&dir);
        if std::fs::write(request_file(&dir), b"requested\n").is_ok() {
            pass(d);
        }
    });
}

/// How a try at a map ended.
enum Made {
    /// Nothing was run (not due, no tools): not a failure.
    NotRun,
    Whole,
    Partial,
    /// A round made here that stopped with tests still to reach: its progress is saved beside the
    /// map in use.
    Cut,
    Failed(String),
}

/// How a round made here ended; `stopped`: its `go_on` said to stop; `before`: the work left in
/// the progress it resumed. A round that left no less than that ends the map as it stands, so
/// rounds cannot go on for ever.
fn made_of(m: &CoverageMap, stopped: bool, before: Option<usize>) -> Made {
    let left = m.work_left();
    if stopped && left > 0 && before.is_none_or(|b| left < b) {
        Made::Cut
    } else if m.partial() {
        Made::Partial
    } else {
        Made::Whole
    }
}

/// The progress of a map being made here in rounds: a map of the commit the first round started
/// at, with what is not reached yet pending. Selection never reads it. The map in use stays as it
/// was until the last round, because one hash per function serves all entries of a map: an entry
/// kept from the old map beside newly measured ones would pass for fresh and be left out.
fn round_file(dir: &Path) -> PathBuf {
    dir.join("covmap.round.kv")
}

fn read_round(dir: &Path) -> Option<CoverageMap> {
    std::fs::read_to_string(round_file(dir))
        .ok()
        .and_then(|t| CoverageMap::decode(&t))
}

/// Keep what a round made here returned: a cut one as progress, a finished one as the map.
pub(crate) fn keep_round(dir: &Path, m: &CoverageMap, stopped: bool) {
    let made = made_of(m, stopped, read_round(dir).map(|r| r.work_left()));
    if matches!(made, Made::Cut) {
        let tmp = dir.join("covmap.round.tmp");
        if let Err(e) =
            std::fs::write(&tmp, m.encode()).and_then(|()| std::fs::rename(&tmp, round_file(dir)))
        {
            note(dir, &Made::Failed(format!("cannot save the progress: {e}")));
            return;
        }
        tracing::info!("coverage map: round over, {}", counts_note(m));
    } else {
        store(dir, m, &m.commit);
    }
    note(dir, &made);
}

/// Failed tries in a row after which saved progress is dropped, so that the next one starts from
/// the base as it is then.
const ROUND_GIVE_UP: u32 = 3;

/// How long one round of a map made on this machine measures. A run lives inside the daemon and
/// stores its map only when it returns, so one of hours lost everything to an update. A round
/// keeps what it reached, and the next one carries that over and measures the rest.
const LOCAL_ROUND: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// The clock of one round. It starts at the first look, which comes after the build.
struct Round {
    limit: std::time::Duration,
    began: OnceLock<std::time::Instant>,
    stopped: std::sync::atomic::AtomicBool,
}

impl Round {
    fn new(limit: std::time::Duration) -> Round {
        Round {
            limit,
            began: OnceLock::new(),
            stopped: Default::default(),
        }
    }

    /// May another test start at `now`?
    fn go_on(&self, now: std::time::Instant, stopping: bool) -> bool {
        let began = *self.began.get_or_init(|| now);
        let on = !stopping && now.saturating_duration_since(began) < self.limit;
        if !on {
            self.stopped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        on
    }

    fn stopped(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The kind of hold a GitHub map run keeps: not a debt, so the debt yield never stops it.
pub const MAP_HOLD_KIND: &str = "map";

/// The runner units a map run of `shards` shards holds: one per runner it uses.
fn hold_units(shards: u32) -> u32 {
    shards.max(1)
}

/// The grant a coverage map's GitHub run pushes under: one `gha` unit per shard, the units its
/// lease holds, so the push knows it holds them.
pub fn map_grant(shards: u32) -> crate::remote::Grant {
    crate::remote::Grant::borrowed(
        None,
        crate::remote::units_for("ubuntu-latest", hold_units(shards)),
    )
}

/// Did MASON cancel the run (a yield, the owner, a superseding run, a shutdown) rather than the
/// run reaching its own limit? Read from the no-artifact message of the run.
fn cancelled_by_mason(e: &str) -> bool {
    e.split_once("cancelled during the `run` step, by ")
        .is_some_and(|(_, rest)| !rest.starts_with("limit"))
}

/// Record how a run ended in the state file.
fn note(dir: &Path, made: &Made) {
    let mut st = load_state(dir);
    match made {
        Made::Failed(e) if cancelled_by_mason(e) => st.out_since = 0,
        Made::NotRun => st.out_since = 0,
        Made::Whole | Made::Partial => st.ended(now_secs(), Ok(())),
        Made::Cut => st.ended(now_secs(), Ok(())),
        Made::Failed(e) => st.ended(now_secs(), Err(e.clone())),
    }
    // A map made (here or away) or no tools to make one ends any rounds; a failed try leaves the
    // progress for after the back-off.
    let over = match made {
        Made::Cut => false,
        Made::Failed(_) => st.failures >= ROUND_GIVE_UP,
        Made::NotRun | Made::Whole | Made::Partial => true,
    };
    if over {
        let _ = std::fs::remove_file(round_file(dir));
    }
    save_state(dir, &st);
}

/// The name `mason schedule run` takes for a map build now (decision 1655).
pub const ROW: &str = "covmap";

/// The file whose presence asks the next [`pass`] for a map whether or not one is due.
fn request_file(dir: &Path) -> PathBuf {
    dir.join("request")
}

/// Ask for a map now: leave the request and look at every project at once, off this thread.
/// Gives what to tell the person.
pub fn request(d: &std::sync::Arc<crate::daemon::Daemon>) -> Result<String, String> {
    let dir = DIR
        .get()
        .cloned()
        .ok_or("the coverage map job is off (debt_interval is zero)")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(request_file(&dir), b"requested\n").map_err(|e| e.to_string())?;
    let status = status_text(d, &dir);
    spawn_guarded(d, "coverage map request", pass);
    Ok(format!(
        "a coverage map build was requested; progress is in the daemon log and `covmap/state.kv`\n\
         {status}"
    ))
}

/// The name `mason schedule run` takes to measure the reads now (#4259).
pub const READS_ROW: &str = "covmap-reads";

/// Ask for the reads to be measured now, on a GitHub Linux runner.
pub fn request_reads(d: &std::sync::Arc<crate::daemon::Daemon>) -> Result<String, String> {
    let dir = DIR
        .get()
        .cloned()
        .ok_or("the coverage map job is off (debt_interval is zero)")?;
    let rdir = dir.join("reads");
    std::fs::create_dir_all(&rdir).map_err(|e| e.to_string())?;
    std::fs::write(request_file(&rdir), b"requested\n").map_err(|e| e.to_string())?;
    spawn_reads_pass(d, dir);
    Ok(
        "a run to measure the files the tests open was requested; progress is in the daemon \
        log and `covmap/reads/state.kv`"
            .to_string(),
    )
}

fn spawn_reads_pass(d: &std::sync::Arc<crate::daemon::Daemon>, dir: PathBuf) {
    spawn_guarded(d, "coverage map reads", move |d| reads_pass(d, &dir));
}

/// Measure the reads when they are due: one Linux run a week on GitHub (`strace` is there), of
/// which only the reads are taken. `dir` is the map's; the run keeps its state in `dir/reads`.
pub fn reads_pass(d: &std::sync::Arc<crate::daemon::Daemon>, dir: &Path) {
    let rdir = dir.join("reads");
    let Some(_one) = OnePass::take(&rdir) else {
        return;
    };
    let _out = RunOut(rdir.clone());
    for (pid, p) in d.projects() {
        if d.is_shutting_down() || !maps_project(p) {
            continue;
        }
        let Some(old) = read_disk(dir) else {
            continue;
        };
        let records = rdir.join("remote");
        // A run an earlier daemon left going is collected, not made again.
        let adopted = crate::remote::live_run_ids(&records, READS_ID)
            .into_iter()
            .next()
            .and_then(|id| {
                let short = id.strip_prefix(READS_ID)?.to_string();
                mason_landing::git::run(&p.path, &["rev-parse", "--verify", &short])
                    .ok()
                    .map(|t| t.trim().to_string())
            });
        let forced = request_file(&rdir).exists();
        if adopted.is_none() {
            if !reads_due(&old, now_secs(), forced) {
                continue;
            }
            if let Err(why) = load_state(&rdir).may_start(now_secs()) {
                tracing::debug!("coverage map reads: not started: {why}");
                continue;
            }
        }
        if crate::remote::site_for(d, &p.id, &p.path).is_none() {
            tracing::debug!("coverage map reads: not started: no [remote_runs] section");
            continue;
        }
        let uses = BTreeMap::from([("gha".to_string(), MAX_SHARDS)]);
        let id = d.broker.lease_open_as(
            "coverage map reads",
            &uses,
            Some(crate::sched::Standing {
                steps_remaining: 100,
                priority: 3,
                started_at: 1,
                ..Default::default()
            }),
        );
        let lease = CloseLease { d, id };
        d.broker
            .lease_set_class(id, mason_scheduler::Class::Maintenance);
        if !await_runners(d, id, &rdir, "coverage map reads", MAX_SHARDS) {
            continue;
        }
        let shards = d
            .broker
            .lease_units(id)
            .get(mason_scheduler::GHA)
            .copied()
            .unwrap_or(MAX_SHARDS);
        let tip = granted_tip(String::new(), adopted.as_deref(), || {
            tip_of(&p.path, &p.base_ref())
        });
        let mut st = load_state(&rdir);
        st.started(now_secs());
        save_state(&rdir, &st);
        d.crash.panic_point("covmap-reads");
        let ran = reads_run(d, pid, &p.id, &p.path, &rdir, &tip, &old, shards);
        match ran {
            Ok(Some(m)) => {
                let kept = store_reads(dir, &m);
                if let Err(e) = &kept {
                    tracing::warn!("coverage map reads: {e}");
                } else {
                    tracing::info!(commit = %tip, "coverage map reads measured");
                }
                note(&rdir, &kept.map_or_else(Made::Failed, |()| Made::Whole));
                let _ = std::fs::remove_file(request_file(&rdir));
            }
            // Left running for the next daemon.
            Ok(None) => note(&rdir, &Made::NotRun),
            Err(e) => {
                tracing::warn!("coverage map reads: {e}");
                note(&rdir, &Made::Failed(e));
                let _ = std::fs::remove_file(request_file(&rdir));
            }
        }
        drop(lease);
    }
}

/// The start of the id of a run that measures reads; the commit follows.
const READS_ID: &str = "covreads-";

/// The GitHub run that measures the reads of `tip`, from a checkout of it. `Ok(None)`: the
/// daemon stopped and the run goes on.
#[allow(clippy::too_many_arguments)]
fn reads_run(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    pid: mason_core::ProjectId,
    project: &str,
    repo: &Path,
    rdir: &Path,
    tip: &str,
    old: &CoverageMap,
    shards: u32,
) -> Result<Option<CoverageMap>, String> {
    use crate::remote as rm;
    use mason_landing::git;
    let _ = std::fs::create_dir_all(rdir);
    let wt = rdir.join("wt");
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
        git::run(
            repo,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), tip],
        )
        .map_err(|e| format!("cannot make a checkout: {e}"))?;
    }
    let _ = std::fs::write(wt.join(PRIOR), reads_prior(old).encode());
    let records = rdir.join("remote");
    let r = rm::site_for(d, project, &wt)
        .ok_or_else(|| "the project has no [remote_runs] section".to_string())
        .and_then(|site| {
            let want = Want {
                old: Some(old),
                tip,
                changed_src: false,
                now_secs: now_secs(),
                forced: true,
                shards,
            };
            let mut spec = covmap_spec(&want, project, REMOTE_LIMIT, "ubuntu-latest");
            spec.id = format!("{READS_ID}{}", &tip[..tip.len().min(12)]);
            let spec = rm::with_site_env(spec, &site);
            let _hold = rm::HoldGuard::new(
                &d.cfg.hosts_dir(),
                &spec,
                "coverage map reads",
                "coverage map reads",
                hold_units(shards),
                &records,
                MAP_HOLD_KIND,
                0,
            );
            clear_results(&site.cwd);
            let out = rm::execute_sharded(
                &site,
                &spec,
                &records,
                &|| d.is_shutting_down().then_some(rm::StopWhy::Detached),
                &map_grant(shards),
            )
            .map_err(|e| match e {
                rm::Fail::Environmental(e) | rm::Fail::Error(e) => e,
            })?;
            if matches!(out, rm::Outcome::Stopped(rm::StopWhy::Detached)) {
                return Ok(None);
            }
            read_map(out, &site.cwd, tip, shards.max(1)).map(Some)
        });
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
    }
    r
}

/// The map on disk in one line: its age, its stale entries at the base tip, and its counts.
fn status_text(d: &crate::daemon::Daemon, dir: &Path) -> String {
    let wait = load_state(dir)
        .waiting_text(now_secs())
        .map_or_else(String::new, |w| format!("; a refresh is {w}"));
    let Some(m) = std::fs::read_to_string(file_in(dir))
        .ok()
        .and_then(|t| CoverageMap::decode(&t))
    else {
        return format!("there is no map yet{wait}");
    };
    let stale = d
        .projects()
        .into_values()
        .find(|p| maps_project(p))
        .and_then(|p| stale_estimate(&p.path, Some(&m), &tip_of(&p.path, &p.base_ref())));
    match stale {
        Some(n) => format!("{}; {}{wait}", age_note(&m, now_secs(), n), counts_note(&m)),
        None => format!("{}{wait}", counts_note(&m)),
    }
}

static SAID_NO_TOOLS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Look once an hour (`debt_interval`, the idle pass's interval; zero turns it off) whether a
/// map is due on each project's base branch.
pub fn spawn(d: &std::sync::Arc<crate::daemon::Daemon>) {
    // A wait saved by an earlier daemon is over: nothing is queued after a start.
    clear_wait(&d.cfg.data_dir.join("covmap"));
    let every = d.cfg.debt_interval;
    if every.is_zero() {
        return;
    }
    let dir = d.cfg.data_dir.join("covmap");
    set_dir(dir.clone());
    let left = load_state(&dir).out_since;
    let mut first = true;
    crate::bg::spawn_loop(d, "covmap", move |weak| {
        crate::bg::sleep(if first {
            every.min(std::time::Duration::from_secs(300))
        } else {
            every
        });
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if first {
            // Only now: the tests of the lost run may outlive its daemon by some seconds, and a
            // new run uses the same folders.
            forget_lost_run(&dir, left);
        }
        first = false;
        pass(&d);
        spawn_reads_pass(&d, dir.clone());
        true
    });
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Does the one map describe this project? Only MASON's own workspace (`[self]`) has one.
fn maps_project(p: &crate::config::ProjectCfg) -> bool {
    p.self_cfg.is_some()
}

/// The marker saying the state file was cleaned of runs of other projects (#2005).
fn cleaned_marker(dir: &Path) -> PathBuf {
    dir.join("state-per-project")
}

/// On the first pass after the fix, forget failures recorded while every project's run counted
/// against the one state: they were not the map's own, and held its back-off.
fn clear_foreign_failures(dir: &Path) {
    let marker = cleaned_marker(dir);
    if marker.exists() {
        return;
    }
    let mut st = load_state(dir);
    if st.failures > 0 || st.out_since > 0 {
        st.failures = 0;
        st.last_fail = 0;
        st.out_since = 0;
        st.last_error.clear();
        save_state(dir, &st);
    }
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(&marker, b"done\n");
}

/// One look at every project. Idle time only: no compile waiting, and a `test-suite` slot taken
/// as work behind every task.
pub fn pass(d: &std::sync::Arc<crate::daemon::Daemon>) {
    if let Some(dir) = DIR.get() {
        pass_in(d, dir.clone());
    }
}

/// The state directories a pass is at work in, its wait for a slot included, and whether another
/// pass was turned away meanwhile.
static PASSES: std::sync::Mutex<BTreeMap<PathBuf, bool>> = std::sync::Mutex::new(BTreeMap::new());

/// One pass over a state directory. The hourly look, a landing and a request each start one, and
/// `out_since` is set only once a slot is granted: two that waited together were both granted, and
/// a map made on this machine has one checkout, which the second took away from the first's build.
#[derive(Debug)]
pub struct OnePass(PathBuf);

impl OnePass {
    /// `None` while another pass is at work in `dir`, which is told so ([`OnePass::end`]).
    pub fn take(dir: &Path) -> Option<OnePass> {
        let mut at = PASSES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(turned_away) = at.get_mut(dir) {
            *turned_away = true;
            return None;
        }
        at.insert(dir.to_path_buf(), false);
        Some(OnePass(dir.to_path_buf()))
    }

    /// Over: was another pass turned away while this one was at work?
    pub fn end(self) -> bool {
        let at = PASSES.lock().unwrap_or_else(|e| e.into_inner());
        at.get(&self.0).copied().unwrap_or(false)
    }
}

impl Drop for OnePass {
    fn drop(&mut self) {
        let mut at = PASSES.lock().unwrap_or_else(|e| e.into_inner());
        at.remove(&self.0);
    }
}

/// Run the map job against a particular state directory, unless a pass is already at work there.
pub fn pass_in(d: &std::sync::Arc<crate::daemon::Daemon>, dir: PathBuf) {
    use mason_landing::git;
    let Some(one) = OnePass::take(&dir) else {
        tracing::debug!("coverage map: not started: another pass is at work");
        return;
    };
    // Dropped before `one`: the state is settled while the pass is still held.
    let _out = RunOut(dir.clone());
    let (mut again, mut ran) = (false, false);
    clear_foreign_failures(&dir);
    for (pid, p) in d.projects() {
        if d.is_shutting_down() {
            return;
        }
        // The map is of MASON's own workspace: no other project's run is made, leased or
        // recorded in the shared state (#2005).
        if !maps_project(p) {
            continue;
        }
        let Ok(tip) = git::run(&p.path, &["rev-parse", &p.base_ref()]) else {
            continue;
        };
        let mut tip = tip.trim().to_string();
        // A map run a stopped daemon left going is waited for, not made again for a newer tip.
        let adopted = adoptable_tip(&p.path, &dir.join("remote"));
        if let Some(t) = &adopted {
            tracing::info!(tip = %t, "coverage map: attaching to the run left going by an earlier daemon");
            if let Some(site) = crate::remote::site_for(d, &p.id, &p.path) {
                if crate::remote::collect_finished_map(&site, &dir, t) {
                    continue;
                }
            }
            tip = t.clone();
        }
        let old = std::fs::read_to_string(file_in(&dir))
            .ok()
            .and_then(|t| CoverageMap::decode(&t));
        let changed_src = sources_changed(&p.path, old.as_ref(), &tip);
        let refresh = dir.join("remote/refresh");
        let replacing = adopted.is_none() && refresh.exists();
        let forced = forced_now(&dir, replacing);
        let changed_src = changed_src || adopted.is_some();
        // Staleness is looked at only once the age floor has passed: it costs git calls.
        let stale_over = old.as_ref().is_some_and(|m| {
            now_secs().saturating_sub(m.made_at) >= REFRESH_FLOOR_SECS
                && stale_estimate(&p.path, Some(m), &tip)
                    .is_some_and(|n| n > refresh_stale(&d.cfg.config_dir))
        });
        if adopted.is_none() && !due(old.as_ref(), now_secs(), changed_src, forced, stale_over) {
            continue;
        }
        // One run at a time, and not again at once after a failure (#1618). A run already out
        // is attached to, not started, so the back-off does not hold it.
        if let Err(why) = load_state(&dir).may_start(now_secs()).or_else(|e| {
            if adopted.is_some() || replacing {
                Ok(())
            } else {
                Err(e)
            }
        }) {
            tracing::debug!("coverage map: not started: {why}");
            continue;
        }
        // A nodes-only project (#1150) has a node make it, holding nothing here. One that may
        // never run here waits for a later pass while no node has room.
        if crate::place::nodes_only(d, &p.id) {
            if let crate::remote::Executor::Node { nid, .. } =
                crate::remote::executor_global(d, &p.id)
            {
                if crate::place::wait_for(&nid) != Some("") {
                    let want = Want {
                        old: old.as_ref(),
                        tip: &tip,
                        changed_src,
                        now_secs: now_secs(),
                        forced,
                        shards: 1,
                    };
                    // Not marked to wait: this loop must not stand on one project's node.
                    let nid = crate::place::wait_for(&nid).unwrap_or(&nid);
                    make_away(d, pid, &p.id, &p.path, &dir, &want, Some(nid));
                }
                continue;
            }
        }
        // With remote runs on, GitHub makes the map (a node does not: it is GitHub's own `gha`
        // pool that is leased here) and the work leases `gha`, not this Mac's
        // `test-suite` (#780). `gha` full: wait for a later pass.
        let remote = matches!(
            crate::remote::executor_global(d, &p.id),
            crate::remote::Executor::GitHub { .. }
        ) && crate::remote::site_for(d, &p.id, &p.path).is_some();
        // `[nodes] coordinator_only`: a map that GitHub does not make is not made here.
        if !remote && crate::place::coordinator_only(d) {
            tracing::debug!("coverage map: not started: {}", crate::place::COORDINATES);
            continue;
        }
        let c = d.broker.compilation();
        if !remote && !forced && (!c.pending.is_empty() || (c.limit > 0 && c.used >= c.limit)) {
            // A requested map (the owner's, or a landing's) is not idle-only.
            return;
        }
        // A GitHub map holds one runner unit per shard it runs (R1 of the 2026-12-17 plan).
        let shards = shards_for_secs(old.as_ref().and_then(|m| refresh_secs(&p.path, m, &tip)));
        let units = if remote { hold_units(shards) } else { 1 };
        let mut uses = BTreeMap::new();
        uses.insert(if remote { "gha" } else { "test-suite" }.to_string(), units);
        let id = d.broker.lease_open_as(
            "coverage map",
            &uses,
            Some(crate::sched::Standing {
                steps_remaining: 100,
                priority: 3,
                started_at: 1,
                ..Default::default()
            }),
        );
        let lease = CloseLease { d, id };
        // Maintenance class (#3121): behind test and develop work until it has waited
        // [`MAP_PROMOTE_AFTER_S`]. One `gha` unit is also guaranteed to it at once.
        d.broker
            .lease_set_class(id, mason_scheduler::Class::Maintenance);
        let granted = await_runners(d, id, &dir, "coverage map", units);
        // The base may have moved, and the map changed, while this waited.
        let (mut old, mut changed_src, mut shards) = (old, changed_src, shards);
        if granted {
            tip = granted_tip(tip, adopted.as_deref(), || tip_of(&p.path, &p.base_ref()));
            old = std::fs::read_to_string(file_in(&dir))
                .ok()
                .and_then(|t| CoverageMap::decode(&t));
            changed_src = adopted.is_some() || sources_changed(&p.path, old.as_ref(), &tip);
            // A promoted lease holds fewer units than it first asked for.
            if let Some(n) = d.broker.lease_units(id).get(mason_scheduler::GHA) {
                shards = *n;
            }
        }
        if granted {
            let mut st = load_state(&dir);
            st.started(now_secs());
            save_state(&dir, &st);
            d.crash.panic_point("covmap-run");
        }
        if granted && remote {
            let want = Want {
                old: old.as_ref(),
                tip: &tip,
                changed_src,
                now_secs: now_secs(),
                forced,
                shards,
            };
            make_away(d, pid, &p.id, &p.path, &dir, &want, None);
        } else if granted {
            make(d, pid, &p.path, &dir, &tip, old.as_ref());
        }
        if granted {
            // A request is answered by the run it asked for.
            let _ = std::fs::remove_file(request_file(&dir));
            if replacing {
                let _ = std::fs::remove_file(refresh);
            }
        }
        if granted {
            // Whatever the run did not record, it is no longer out.
            let mut st = load_state(&dir);
            if st.out_since > 0 {
                st.out_since = 0;
                save_state(&dir, &st);
            }
        }
        drop(lease);
        // Many tests still pending and this run got somewhere: ask for the next one now
        // rather than at the next look. It queues as background work like this one.
        let finished = map_head(&MAP_HEAD, &file_in(&dir)).is_some_and(|h| {
            old.as_ref()
                .is_none_or(|m| m.made_at != h.made_at || m.commit != h.commit)
        });
        ran |= granted;
        again |= granted && wants_another(&dir, finished);
    }
    // Over before the next one starts, or that would find this one still at work. A pass that ran
    // nothing may have turned away one that has something to run.
    let turned_away = one.end();
    if again || (turned_away && !ran) {
        spawn_guarded(d, "coverage map", move |d| pass_in(d, dir));
    }
}

/// A map run's lease, closed however the run ends, so a panic holds no runner.
struct CloseLease<'a> {
    d: &'a crate::daemon::Daemon,
    id: u64,
}

impl Drop for CloseLease<'_> {
    fn drop(&mut self) {
        self.d.broker.lease_close(self.id);
    }
}

/// Are rounds under way, or did the last run `publish` a map, shrink the pending list and leave
/// more than [`REFRESH_STALE`] on it?
fn wants_another(dir: &Path, published: bool) -> bool {
    let st = load_state(dir);
    st.failures == 0
        && (round_file(dir).exists()
            || (published && st.stalls == 0 && st.pending_left > REFRESH_STALE))
}

/// Is a map wanted whether or not one is [`due`], and however busy the machine: a requested
/// refresh, the owner's request, or the rest of the rounds under way?
fn forced_now(dir: &Path, replacing: bool) -> bool {
    replacing || request_file(dir).exists() || round_file(dir).exists()
}

// A dispatched run is pinned to its own commit. Only an unstarted run tracks the base.
fn granted_tip(queued: String, adopted: Option<&str>, base: impl FnOnce() -> String) -> String {
    let now = adopted.map_or_else(base, str::to_string);
    if now.is_empty() {
        queued
    } else {
        now
    }
}

/// Did Rust sources or manifests change between the map's commit and `tip`? Yes without a map,
/// or when git cannot say.
fn sources_changed(repo: &Path, old: Option<&CoverageMap>, tip: &str) -> bool {
    old.is_none_or(|m| {
        mason_landing::git::run(
            repo,
            &[
                "diff",
                "--name-only",
                &m.commit,
                tip,
                "--",
                "crates",
                "Cargo.toml",
                "Cargo.lock",
            ],
        )
        .map_or(true, |o| !o.trim().is_empty())
    })
}

pub(crate) fn save_adopted(
    dir: &Path,
    repo: &Path,
    mut m: CoverageMap,
    shards_missing: bool,
) -> std::io::Result<()> {
    if shards_missing {
        keep_prior_on_disk(dir, repo, &mut m);
    }
    write_map(dir, &m)?;
    note(
        dir,
        &if m.partial() {
            Made::Partial
        } else {
            Made::Whole
        },
    );
    let _ = std::fs::remove_file(request_file(dir));
    Ok(())
}

/// Where the records of the map's GitHub runs are kept, once the job is on.
pub fn remote_dir() -> Option<PathBuf> {
    DIR.get().map(|d| d.join("remote"))
}

/// The commit of a map run an earlier daemon left going on GitHub: its record in `records` is
/// not collected and not cancelled. The id names the commit by its first 12 characters, which
/// `repo` expands. `None` when no run is out, or its commit is not known here.
pub fn adoptable_tip(repo: &Path, records: &Path) -> Option<String> {
    let id = crate::remote::live_run_ids(records, "covmap-")
        .into_iter()
        .next()?;
    let short = id.strip_prefix("covmap-")?;
    if short.is_empty() || !short.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    mason_landing::git::run(
        repo,
        &["rev-parse", "--verify", &format!("{short}^{{commit}}")],
    )
    .ok()
    .map(|t| t.trim().to_string())
}

/// How many of the older map's tests no longer hold at `tip` (their functions or files changed):
/// what a new run would measure again. `None` without a map of this format: all of them.
fn stale_estimate(repo: &Path, old: Option<&CoverageMap>, tip: &str) -> Option<usize> {
    let old = old.filter(|m| !m.legacy())?;
    let key = (
        repo.to_path_buf(),
        old.commit.clone(),
        old.made_at,
        tip.to_string(),
    );
    stale_memo(&STALE_MEMO, key, || stale_from_git(repo, old, tip))
}

type StaleKey = (PathBuf, String, u64, String);
type StaleMemo = std::sync::Mutex<Vec<(StaleKey, Option<usize>)>>;

/// The last few answers of [`stale_estimate`]. It reads every file the map's tests depend on
/// from the tip (a `git show` each), and its inputs are two commits and the map made on one of
/// them, so the same question gets the same answer until the tip or the map moves.
static STALE_MEMO: StaleMemo = std::sync::Mutex::new(Vec::new());

fn stale_memo(
    memo: &StaleMemo,
    key: StaleKey,
    compute: impl FnOnce() -> Option<usize>,
) -> Option<usize> {
    if let Some((_, n)) = memo
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| *k == key)
    {
        return *n;
    }
    let n = compute();
    // A failed read is not kept: git may answer next time.
    if n.is_some() {
        let mut m = memo.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() >= 8 {
            m.remove(0);
        }
        m.push((key, n));
    }
    n
}

fn stale_from_git(repo: &Path, old: &CoverageMap, tip: &str) -> Option<usize> {
    stale_keys_from_git(repo, old, tip).map(|k| k.len())
}

/// [`work_secs`] of `old` at `tip`. `None` without a map of this format or when git cannot say.
fn refresh_secs(repo: &Path, old: &CoverageMap, tip: &str) -> Option<u64> {
    if old.legacy() {
        return None;
    }
    let stale = stale_keys_from_git(repo, old, tip)?;
    Some(work_secs(old, stale.iter().map(String::as_str)))
}

/// [`keep_prior`] with the map on disk and what `repo` says changed between its commit and
/// `new`'s. Nothing to do without one, or when git cannot say.
fn keep_prior_on_disk(dir: &Path, repo: &Path, new: &mut CoverageMap) {
    use mason_landing::git;
    let Some(prior) = std::fs::read_to_string(file_in(dir))
        .ok()
        .and_then(|t| CoverageMap::decode(&t))
    else {
        return;
    };
    let Ok(diff) = git::run(repo, &["diff", "--name-only", &prior.commit, &new.commit]) else {
        return;
    };
    let tip = new.commit.clone();
    let files: BTreeSet<String> = prior.fn_keys().map(|k| key_file(k).to_string()).collect();
    let batch = git::texts_at(repo, &tip, &files.into_iter().collect::<Vec<_>>());
    let changed = diff.lines().map(String::from).collect();
    keep_prior(new, &prior, &changed, &|p| match batch.get(p) {
        Some(t) => t.clone(),
        None => git::run(repo, &["show", &format!("{tip}:{p}")]).ok(),
    });
}

fn stale_keys_from_git(repo: &Path, old: &CoverageMap, tip: &str) -> Option<Vec<String>> {
    use mason_landing::git;
    let changed: BTreeSet<String> = git::run(repo, &["diff", "--name-only", &old.commit, tip])
        .ok()?
        .lines()
        .map(String::from)
        .collect();
    // The files the check below reads are those of the functions of every test whose reads hold
    // (the others stop at `reads_hold`): all of them are read in one `git cat-file --batch`
    // and not one `git show` each. A file the batch did not answer is asked for alone, as before.
    let files: BTreeSet<String> = old
        .test_keys()
        .filter(|k| reads_hold(old, k, &changed))
        .flat_map(|k| old.fns_of(k).map(|f| key_file(f).to_string()))
        .collect();
    let batch = git::texts_at(repo, tip, &files.into_iter().collect::<Vec<_>>());
    Some(stale_keys(old, &changed, &batch, |p| {
        git::run(repo, &["show", &format!("{tip}:{p}")]).ok()
    }))
}

/// [`stale_from_git`]'s count.
#[cfg(test)]
fn stale_with(
    old: &CoverageMap,
    changed: &BTreeSet<String>,
    batch: &BTreeMap<String, Option<String>>,
    alone: impl Fn(&str) -> Option<String>,
) -> usize {
    stale_keys(old, changed, batch, alone).len()
}

/// The tests that no longer hold, with each file's text from `batch` when it has it and from `alone`
/// when it does not.
fn stale_keys(
    old: &CoverageMap,
    changed: &BTreeSet<String>,
    batch: &BTreeMap<String, Option<String>>,
    alone: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    let read = |p: &str| match batch.get(p) {
        Some(t) => t.clone(),
        None => alone(p),
    };
    let cur = Current::new(&read);
    old.test_keys()
        .filter(|k| !(reads_hold(old, k, changed) && entry_holds(old, k, &cur)))
        .map(String::from)
        .collect()
}

/// Make the map away from this machine, from a checkout of the tip, and keep it: on the node
/// `node`, else on GitHub.
fn make_away(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    pid: mason_core::ProjectId,
    project: &str,
    repo: &Path,
    dir: &Path,
    want: &Want,
    node: Option<&str>,
) {
    use mason_landing::git;
    let _ = std::fs::create_dir_all(dir);
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
        if let Err(e) = git::run(
            repo,
            &[
                "worktree",
                "add",
                "--detach",
                &wt.to_string_lossy(),
                want.tip,
            ],
        ) {
            tracing::warn!("coverage map: cannot make a checkout: {e}");
            note(dir, &Made::Failed(format!("cannot make a checkout: {e}")));
            return;
        }
    }
    // The older map and what changed since it go with the checkout, so the job runs only the
    // tests that need it.
    let changed: BTreeSet<String> = want.old.map_or_else(BTreeSet::new, |old| {
        git::run(repo, &["diff", "--name-only", &old.commit, want.tip])
            .map(|o| o.lines().map(String::from).collect())
            .unwrap_or_default()
    });
    if let Some(old) = want.old {
        let _ = std::fs::write(wt.join(PRIOR), old.encode());
        let _ = std::fs::write(
            wt.join(CHANGED),
            changed.iter().cloned().collect::<Vec<_>>().join("\n"),
        );
    }
    let stop = || d.is_shutting_down().then_some(crate::remote::StopWhy::Gone);
    let mut r = match node {
        Some(nid) => crate::node_exec::execute(
            d,
            Some(nid),
            &covmap_spec(want, project, REMOTE_LIMIT, "node"),
            &wt,
            &d.project(pid).map_or_else(String::new, |p| p.base_ref()),
            &dir.join("remote"),
            &stop,
            &mut |_, _| {},
        )
        .map_err(|e| match e {
            crate::remote::Fail::Environmental(e) | crate::remote::Fail::Error(e) => e,
        })
        .and_then(|out| read_map(out, &wt, want.tip, 1).map(Some)),
        None => match crate::remote::site_for(d, project, &wt) {
            Some(site) => {
                let spec_like = crate::remote::spec_for(
                    project,
                    &format!("covmap-{}", &want.tip[..want.tip.len().min(12)]),
                    None,
                    REMOTE_COMMAND,
                    REMOTE_LIMIT,
                    &[],
                    "ubuntu-latest",
                    "",
                );
                let _hold = crate::remote::HoldGuard::new(
                    &d.cfg.hosts_dir(),
                    &spec_like,
                    "coverage map",
                    "coverage map",
                    hold_units(want.shards),
                    &dir.join("remote"),
                    MAP_HOLD_KIND,
                    0,
                );
                make_remote(
                    &site,
                    want,
                    project,
                    &dir.join("remote"),
                    REMOTE_LIMIT,
                    &|| {
                        d.is_shutting_down()
                            .then_some(crate::remote::StopWhy::Detached)
                    },
                    &map_grant(want.shards),
                )
            }
            None => Err("the project has no [remote_runs] section".into()),
        },
    };
    // A GitHub run split over runners may have lost some shards' files: keep what they carried.
    if node.is_none() && kept_shards(&wt, want.tip) < want.shards.max(1) as usize {
        if let Ok(Some(m)) = r.as_mut() {
            keep_prior_on_disk(dir, repo, m);
        }
    }
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
    }
    match r {
        Ok(Some(m)) => {
            let made = if m.partial() {
                Made::Partial
            } else {
                Made::Whole
            };
            store(dir, &m, want.tip);
            note(dir, &made);
        }
        Ok(None) => note(dir, &Made::NotRun),
        Err(e) => {
            tracing::warn!("coverage map (away from this machine): {e}");
            note(dir, &Made::Failed(e));
        }
    }
}

/// How long the remote job may run: an instrumented build and one run per module.
const REMOTE_LIMIT: std::time::Duration = std::time::Duration::from_secs(2 * 3600);

/// Keep a made map (a temporary file, then a rename).
pub fn store(dir: &Path, m: &CoverageMap, tip: &str) {
    if write_map(dir, m).is_err() {
        tracing::warn!("coverage map: cannot write it");
    } else {
        tracing::info!(commit = tip, "coverage map made: {}", counts_note(m));
    }
}

/// Held while the map file is read and replaced: the map run and the reads run both write it.
static MAP_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn replace_map(dir: &Path, m: &CoverageMap) -> std::io::Result<()> {
    let tmp = dir.join("covmap.kv.tmp");
    std::fs::write(&tmp, m.encode())?;
    std::fs::rename(tmp, file_in(dir))
}

fn read_disk(dir: &Path) -> Option<CoverageMap> {
    std::fs::read_to_string(file_in(dir))
        .ok()
        .and_then(|t| CoverageMap::decode(&t))
}

/// Put the reads of `run` into the map on disk. `Err` says why nothing was taken.
fn store_reads(dir: &Path, run: &CoverageMap) -> Result<(), String> {
    let _g = MAP_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = read_disk(dir).ok_or("there is no coverage map to put the reads in")?;
    if !m.take_reads(run) {
        return Err("the run had no `strace`: it measured no reads".into());
    }
    replace_map(dir, &m).map_err(|e| format!("cannot write the map: {e}"))
}

fn write_map(dir: &Path, m: &CoverageMap) -> std::io::Result<()> {
    let _g = MAP_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let before = read_disk(dir);
    let mut m = m.clone();
    if let Some(b) = &before {
        m.keep_reads(b);
    }
    replace_map(dir, &m)?;
    // The first map there ever was has nothing to have shrunk from.
    if let Some(b) = before {
        let mut st = load_state(dir);
        st.pending_went(b.work_left(), m.work_left());
        save_state(dir, &st);
    }
    Ok(())
}

/// The job of one round on this machine, which does other work too.
fn local_job<'a>(
    wt: &'a Path,
    tip: &'a str,
    // The target directory and the profiles'.
    dirs: &'a (PathBuf, PathBuf),
    old: Option<&'a CoverageMap>,
    resumed: Option<&'a CoverageMap>,
    changed: &'a BTreeSet<String>,
    go_on: &'a (dyn Fn() -> bool + Sync),
) -> Job<'a> {
    fn say(l: &str) {
        tracing::info!("coverage map: {l}");
    }
    Job {
        wt,
        commit: tip,
        target_dir: &dirs.0,
        work_dir: &dirs.1,
        // The map is as old as its first round.
        now_secs: resumed.map_or_else(now_secs, |r| r.made_at),
        go_on,
        workers: workers_here(true),
        prior: resumed.or(old),
        resume: resumed.is_some(),
        changed,
        shard: (1, 1),
        say: &say,
        local: true,
    }
}

fn make(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    pid: mason_core::ProjectId,
    repo: &Path,
    dir: &Path,
    tip: &str,
    old: Option<&CoverageMap>,
) {
    use mason_landing::git;
    let _ = std::fs::create_dir_all(dir);
    // Rounds under way go on at their own commit, so that they end whatever lands meanwhile.
    let resumed = read_round(dir);
    let tip = resumed.as_ref().map_or(tip, |r| r.commit.as_str());
    let prior = resumed.as_ref().or(old);
    let wt = dir.join("wt");
    let lock = d.repo_lock(pid);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
        if let Err(e) = git::run(
            repo,
            &["worktree", "add", "--detach", &wt.to_string_lossy(), tip],
        ) {
            tracing::warn!("coverage map: cannot make a checkout: {e}");
            note(dir, &Made::Failed(format!("cannot make a checkout: {e}")));
            return;
        }
    }
    let changed: BTreeSet<String> = prior.map_or_else(BTreeSet::new, |o| {
        git::run(repo, &["diff", "--name-only", &o.commit, tip])
            .map(|t| t.lines().map(String::from).collect())
            .unwrap_or_default()
    });
    let def = d.current_def(pid);
    let round = Round::new(LOCAL_ROUND);
    let dirs = (dir.join("target"), dir.join("prof"));
    let r = crate::jobs::setup_own_checkout(&def, &wt)
        .map_err(JobError::Failed)
        .and_then(|()| {
            run_job(&local_job(
                &wt,
                tip,
                &dirs,
                old,
                resumed.as_ref(),
                &changed,
                &|| round.go_on(std::time::Instant::now(), d.is_shutting_down()),
            ))
        });
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
    }
    match r {
        Ok(m) => {
            keep_round(dir, &m, round.stopped());
        }
        Err(JobError::NoLlvmTools) => {
            note(dir, &Made::NotRun);
            if !SAID_NO_TOOLS.swap(true, std::sync::atomic::Ordering::SeqCst) {
                tracing::warn!(
                    "coverage map: the llvm-tools component is not installed \
                     (`rustup component add llvm-tools`); test selection runs whole binaries"
                );
            }
        }
        Err(JobError::Failed(e)) => {
            tracing::warn!("coverage map: {e}");
            note(dir, &Made::Failed(e));
        }
    }
}

/// A binary needs this many tests before a file most of them open can be called ambient.
pub const AMBIENT_MIN_TESTS: usize = 10;

#[cfg(test)]
mod tests {

    #[test]
    fn a_map_made_without_strace_keeps_the_last_measured_reads() {
        let dir = tempfile::tempdir().unwrap();
        let set = |s: &str| BTreeSet::from([s.to_string()]);
        let mut linux = CoverageMap::new("aaa", 100);
        linux.reads_measured = true;
        linux.insert_test("p/lib", "reads", &BTreeSet::new(), &set("data.json"));
        linux.insert_test("p/lib", "none", &BTreeSet::new(), &BTreeSet::new());
        store(dir.path(), &linux, "aaa");
        // Two maps without `strace` in a row: the records stay, with where they came from.
        for (commit, at) in [("bbb", 200), ("ccc", 300)] {
            let mut mac = CoverageMap::new(commit, at);
            for name in ["reads", "none", "new"] {
                mac.insert_test("p/lib", name, &BTreeSet::new(), &BTreeSet::new());
            }
            store(dir.path(), &mac, commit);
        }
        let m = read_disk(dir.path()).unwrap();
        assert!(
            !m.reads_measured,
            "not of this commit: no answer at landing"
        );
        assert_eq!(m.reads_base(), Some(("aaa", 100)));
        assert_eq!(
            m.tests_reading("p/lib", "data.json"),
            BTreeSet::from(["reads"])
        );
        assert!(m.has_reads("p/lib/none") && !m.has_reads("p/lib/new"));
        assert_eq!(
            reads_note(&m, 100 + 3 * 86_400),
            "file reads of aaa 3 d old"
        );
        assert!(!reads_due(&m, 100, false) && reads_due(&m, 100 + READS_EVERY_SECS, false));
        // A run for the reads alone: only its records and their date are taken.
        let mut run = CoverageMap::new("ddd", 400);
        run.reads_measured = true;
        run.insert_test("p/lib", "new", &set("f.rs::g"), &set("data.json"));
        store_reads(dir.path(), &run).unwrap();
        let m = read_disk(dir.path()).unwrap();
        assert_eq!(
            (m.commit.as_str(), m.reads_base()),
            ("ccc", Some(("ddd", 400)))
        );
        assert_eq!(m.fns_of("p/lib/new").count(), 0);
        assert_eq!(
            m.tests_reading("p/lib", "data.json"),
            BTreeSet::from(["new", "reads"])
        );
        run.reads_measured = false;
        assert!(
            store_reads(dir.path(), &run).is_err(),
            "no strace: nothing taken"
        );
    }

    #[test]
    fn a_run_on_this_machine_stops_a_test_sooner_unless_it_is_known_to_be_long() {
        let short = LOCAL_TEST_LIMIT_SECS;
        assert_eq!(test_limit_secs(true, None, None), short);
        assert_eq!(test_limit_secs(true, Some(LONG_TEST_SECS), None), short);
        assert_eq!(
            test_limit_secs(true, Some(LONG_TEST_SECS + 1), None),
            TEST_LIMIT_SECS
        );
        assert_eq!(test_limit_secs(false, None, None), TEST_LIMIT_SECS);
        assert_eq!(test_limit_secs(true, Some(700), Some(20)), 20);
    }

    #[test]
    fn a_failed_build_says_its_first_error() {
        let text = "   Compiling a v0.1.0\nerror: could not read `x.rs`\n\nerror: aborting\n";
        assert_eq!(build_error(text), ": error: could not read `x.rs`");
        assert_eq!(build_error("  Compiling a\nkilled\n"), ": killed");
        assert_eq!(build_error(""), "");
    }

    #[test]
    fn the_coverage_build_starts_afresh_over_the_deps_limit_and_keeps_a_directory_in_use() {
        let t = tempfile::tempdir().unwrap();
        // Cargo stops at this manifest: only what happens before it is looked at.
        std::fs::write(t.path().join("Cargo.toml"), "not a manifest").unwrap();
        let target = t.path().join("target");
        let kept = target.join("debug").join("deps").join("it-aaaa");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "a test binary").unwrap();
        let build = |size: &dyn Fn(&Path) -> Option<u64>| {
            let out = build_tests(t.path(), &target, "", size, &|_| {}).unwrap();
            assert!(!out.status.success());
        };
        build(&crate::taskcache::deps_size);
        assert!(kept.exists(), "under the limit");
        let over = |_: &Path| Some(crate::taskcache::DEPS_LIMIT_BYTES + 1);
        let lock = std::fs::File::create(target.join("debug").join(".cargo-lock")).unwrap();
        lock.lock().unwrap();
        build(&over);
        assert!(kept.exists(), "a build is running in it");
        lock.unlock().unwrap();
        // Windows renames no directory that holds an open file.
        drop(lock);
        build(&over);
        assert!(!kept.exists(), "renamed aside before cargo starts");
    }

    /// A broker whose `gha` pool (`n` units) is all held.
    fn full_pool(dir: &Path, n: u32) -> (std::sync::Arc<crate::sched::Broker>, u64) {
        let b = crate::sched::tests::runner_broker(dir, n, 1, 0);
        b.set_landing_units(0);
        let held = b.lease_open("holder", &BTreeMap::from([("gha".to_string(), n)]));
        assert!(matches!(
            b.lease_poll(held),
            crate::sched::LeaseState::Granted { .. }
        ));
        (b, held)
    }

    #[test]
    fn an_adopted_runs_wait_is_judged_against_its_own_tip() {
        let at = |adopted, base: &str| granted_tip("old".into(), adopted, || base.into());
        assert_eq!(at(Some("old"), "new"), "old");
        assert_eq!(at(None, "new"), "new");
        assert_eq!(at(Some("other"), "old"), "other");
        assert_eq!(at(None, ""), "old", "git cannot say: the tip queued for");
    }

    #[test]
    fn a_due_map_queues_for_runners_when_the_pool_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let (b, held) = full_pool(dir.path(), 2);
        let uses = BTreeMap::from([("gha".to_string(), 1u32)]);
        let id = b.lease_open_as(
            "coverage map",
            &uses,
            Some(crate::sched::Standing {
                steps_remaining: 100,
                priority: 3,
                started_at: 1,
                ..Default::default()
            }),
        );
        let mut promoted = false;
        let now = 1_000_000;
        let r = poll_runners(&b, id, dir.path(), "coverage map", 1, now, &mut promoted);
        assert_eq!(r, RunnerWait::Waiting);
        let st = load_state(dir.path());
        assert_eq!((st.waiting_since, st.waiting_units), (now, 1));
        assert!(!promoted, "not promoted before the bounded wait");
        // Past the bounded wait it is promoted, once.
        let r = poll_runners(
            &b,
            id,
            dir.path(),
            "coverage map",
            1,
            now + MAP_PROMOTE_AFTER_S,
            &mut promoted,
        );
        assert_eq!(r, RunnerWait::Waiting);
        assert!(promoted);
        // The pool frees up: the queued lease is granted and the start clears the wait.
        b.lease_close(held);
        assert_eq!(
            poll_runners(&b, id, dir.path(), "coverage map", 1, now, &mut promoted),
            RunnerWait::Granted
        );
        let mut st = load_state(dir.path());
        st.started(now);
        assert_eq!((st.waiting_since, st.waiting_units), (0, 0));
        b.lease_close(id);
    }
    #[test]
    fn a_map_past_the_bound_gets_the_next_free_unit_ahead_of_task_steps() {
        for (pool, units) in [("test-suite", 1u32), ("gha", 4)] {
            let dir = tempfile::tempdir().unwrap();
            let b = crate::sched::tests::runner_broker(dir.path(), units, 1, 0);
            b.set_landing_units(0);
            b.set_limit(pool, units).unwrap();
            let one = BTreeMap::from([(pool.to_string(), 1u32)]);
            let task = |n: u32| {
                b.lease_open_as(
                    &format!("#{n}"),
                    &one,
                    Some(crate::sched::Standing {
                        steps_remaining: 1,
                        priority: 2,
                        started_at: 5,
                        ..Default::default()
                    }),
                )
            };
            let granted = |id| matches!(b.lease_poll(id), crate::sched::LeaseState::Granted { .. });
            let holders: Vec<u64> = (0..units).map(task).collect();
            assert!(holders.iter().all(|h| granted(*h)));
            let map = b.lease_open_as(
                "coverage map",
                &BTreeMap::from([(pool.to_string(), units)]),
                Some(crate::sched::Standing {
                    steps_remaining: 100,
                    priority: 3,
                    started_at: 1,
                    ..Default::default()
                }),
            );
            b.lease_set_class(map, mason_scheduler::Class::Maintenance);
            let early = task(10);
            let mut promoted = false;
            let mut poll = |now| {
                poll_runners(
                    &b,
                    map,
                    dir.path(),
                    "coverage map",
                    units,
                    now,
                    &mut promoted,
                )
            };
            assert_eq!(poll(1000), RunnerWait::Waiting);
            assert_eq!(poll(1000 + MAP_PROMOTE_AFTER_S - 1), RunnerWait::Waiting);
            // Before the bound a freed unit goes to the task step.
            b.lease_close(holders[0]);
            assert!(granted(early), "{pool}");
            let late = task(11);
            assert_eq!(poll(1000 + MAP_PROMOTE_AFTER_S), RunnerWait::Waiting);
            let st = load_state(dir.path());
            assert_eq!((st.waiting_since, st.waiting_units), (1000, 1));
            assert!(!st.waiting_why.is_empty());
            let text = st.waiting_text(1000 + MAP_PROMOTE_AFTER_S).unwrap();
            assert!(text.ends_with(&format!("({})", st.waiting_why)), "{text}");
            // Nothing held is taken away; the next unit that frees is the map's.
            assert!(granted(early));
            b.lease_close(early);
            assert_eq!(
                poll(1000 + MAP_PROMOTE_AFTER_S),
                RunnerWait::Granted,
                "{pool}"
            );
            assert!(!granted(late), "{pool}");
        }
    }

    #[test]
    fn a_yielded_map_run_is_not_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let before = RunState {
            failures: 1,
            last_fail: 77,
            out_since: 5,
            last_error: "old".into(),
            ..RunState::default()
        };
        save_state(dir.path(), &before);
        let e = "run https://x ended (cancelled) without a result artifact (cancelled during the `run` step, by yield to #7; the runner is not at fault)";
        note(dir.path(), &Made::Failed(e.into()));
        let st = load_state(dir.path());
        assert_eq!((st.failures, st.last_fail, st.out_since), (1, 77, 0));
        // A cut at its own limit is still a failure.
        let e = e.replace("yield to #7", "limit");
        note(dir.path(), &Made::Failed(e));
        assert_eq!(load_state(dir.path()).failures, 2);
    }

    #[test]
    fn the_map_hold_counts_one_unit_per_shard() {
        assert_eq!(hold_units(10), 10);
        assert_eq!(hold_units(0), 1);
        let u = crate::remote::units_for("ubuntu-latest", hold_units(10));
        assert_eq!(u.get("gha"), Some(&10));
        assert_ne!(MAP_HOLD_KIND, "debt");
    }

    #[test]
    fn dep_paths_are_normalised_against_the_crate_directory() {
        let root = Path::new("/r");
        let cwd = Path::new("/r/crates/daemon");
        assert_eq!(
            normalise_dep_path(
                root,
                cwd,
                "/r/crates/daemon/src/../../../.mason/rules/x.toml"
            ),
            Some(".mason/rules/x.toml".to_string())
        );
        assert_eq!(
            normalise_dep_path(root, cwd, "src/../../../.mason/rules/x.toml"),
            Some(".mason/rules/x.toml".to_string())
        );
        assert_eq!(normalise_dep_path(root, cwd, "/usr/lib/x.rs"), None);
        assert_eq!(normalise_dep_path(root, cwd, "../../../../etc/x"), None);
        assert_eq!(
            normalise_dep_path(
                root,
                Path::new("/r/crates/core"),
                "/r/crates/daemon/src/http.rs"
            ),
            Some("crates/daemon/src/http.rs".to_string())
        );
    }

    #[test]
    fn the_map_head_is_decoded_again_only_when_the_file_is_replaced() {
        let dir = std::env::temp_dir().join(format!("covmap-head-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("covmap.kv");
        let write = |at: u64| {
            let tmp = dir.join("covmap.kv.tmp");
            std::fs::write(&tmp, CoverageMap::new("abc", at).encode()).unwrap();
            std::fs::rename(&tmp, &f).unwrap();
        };
        let cache = crate::statcache::StatCache::new();
        assert!(map_head(&cache, &f).is_none());
        write(1000);
        assert_eq!(map_head(&cache, &f).unwrap().made_at, 1000);
        assert_eq!(map_head(&cache, &f).unwrap().commit, "abc");
        assert_eq!(cache.loads(), 1, "the second look decodes nothing");
        write(2000);
        assert_eq!(map_head(&cache, &f).unwrap().made_at, 2000);
        assert_eq!(cache.loads(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_map_is_loaded_for_a_stale_estimate_only_when_the_question_is_new() {
        let head = MapHead {
            made_at: 77,
            commit: "no-such-commit".into(),
            legacy: false,
        };
        let loads = std::cell::Cell::new(0);
        let ask = |repo: &str, h: &MapHead| {
            stale_estimate_of(Path::new(repo), h, "tip", || {
                loads.set(loads.get() + 1);
                None
            })
        };
        // A failed answer is not kept, so each ask loads: the memo is exercised by the older
        // test; here the legacy format asks for nothing at all.
        assert_eq!(ask("/nonexistent-repo", &head), None);
        assert_eq!(loads.get(), 1);
        let old = MapHead {
            legacy: true,
            ..head
        };
        assert_eq!(ask("/nonexistent-repo", &old), None);
        assert_eq!(loads.get(), 1, "an old-format map is never loaded");
    }

    #[test]
    fn a_stale_estimate_is_worked_out_once_per_map_and_tip() {
        let memo: StaleMemo = std::sync::Mutex::new(Vec::new());
        let key = |tip: &str| {
            (
                PathBuf::from("/r"),
                "old".to_string(),
                7u64,
                tip.to_string(),
            )
        };
        let runs = std::cell::Cell::new(0);
        let ask = |k: StaleKey, n: Option<usize>| {
            stale_memo(&memo, k, || {
                runs.set(runs.get() + 1);
                n
            })
        };
        assert_eq!(ask(key("t1"), Some(3)), Some(3));
        assert_eq!(
            ask(key("t1"), Some(9)),
            Some(3),
            "same inputs: the first answer"
        );
        assert_eq!(runs.get(), 1);
        assert_eq!(
            ask(key("t2"), Some(9)),
            Some(9),
            "a moved tip is asked again"
        );
        assert_eq!(runs.get(), 2);
        assert_eq!(ask(key("t3"), None), None);
        assert_eq!(
            ask(key("t3"), Some(1)),
            Some(1),
            "a failed read is not kept"
        );
        assert_eq!(runs.get(), 4);
        let mut other_map = key("t1");
        other_map.2 = 8;
        assert_eq!(ask(other_map, Some(5)), Some(5), "a new map is asked again");
    }

    use super::*;
    use crate::covtext::{fn_hashes, residue_hash};

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    const A_RS: &str = "pub fn run() {\n    1;\n}\npub fn other() {\n    2;\n}\n";
    const T_RS: &str = "#[test]\nfn works() {\n    1;\n}\n";

    /// A map of two tests over two files, with the hashes of those files' text.
    fn map() -> CoverageMap {
        let mut m = CoverageMap {
            commit: "abc1234def".into(),
            made_at: 100,
            version: FORMAT,
            reads_measured: true,
            ..Default::default()
        };
        m.bins
            .insert("c/it".into(), "crates/c/tests/it/main.rs".into());
        m.bins.insert("c/lib".into(), String::new());
        m.inputs
            .insert("c/lib".into(), set(&["crates/c/src/table.txt"]));
        for (file, text) in [
            ("crates/c/src/a.rs", A_RS),
            ("crates/c/tests/it/t.rs", T_RS),
        ] {
            m.file_hashes.insert(file.into(), residue_hash(text));
            for (n, h) in fn_hashes(text) {
                m.fn_hashes.insert(format!("{file}::{n}"), h);
            }
        }
        m.insert_test(
            "c/it",
            "t::works",
            &set(&["crates/c/src/a.rs::run", "crates/c/tests/it/t.rs::works"]),
            &set(&["crates/c/tests/data/", "crates/c/tests/data/x.json"]),
        );
        m.insert_test(
            "c/lib",
            "a::tests::other_ok",
            &set(&["crates/c/src/a.rs::other"]),
            &BTreeSet::new(),
        );
        m.pending.insert("c/it/late::t".into());
        m
    }

    fn files() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("crates/c/src/a.rs".to_string(), A_RS.to_string()),
            ("crates/c/tests/it/t.rs".to_string(), T_RS.to_string()),
        ])
    }

    #[test]
    fn a_source_file_every_test_opens_is_ambient_and_one_test_body_read_is_not() {
        let mut m = map();
        for i in 0..AMBIENT_MIN_TESTS {
            let mut reads = set(&["crates/c/src/main.rs"]);
            if i == 0 {
                reads.insert("crates/c/src/only.rs".into());
            }
            m.insert_test("c/amb", &format!("t{i}"), &BTreeSet::new(), &reads);
        }
        let amb = m.ambient_reads("c/amb");
        assert!(amb.contains("crates/c/src/main.rs"));
        assert!(!amb.contains("crates/c/src/only.rs"));
        assert_eq!(m.tests_reading("c/amb", "crates/c/src/only.rs").len(), 1);
        // too few tests: nothing is ambient
        assert!(m.ambient_reads("c/it").is_empty());
    }

    #[test]
    fn a_map_round_trips_with_its_tests_hashes_reads_and_inputs() {
        let m = map();
        let text = m.encode();
        assert!(text.starts_with("version=2\ncommit=abc1234def\n"));
        assert_eq!(CoverageMap::decode(&text), Some(m));
        assert_eq!(CoverageMap::decode("junk"), None);
        // A file of a format this code does not know is no map.
        assert_eq!(
            CoverageMap::decode(&text.replace("version=2", "version=9")),
            None
        );
    }

    #[test]
    fn the_map_answers_by_test_function_file_and_read() {
        let m = map();
        assert!(m.covers("c/it") && !m.covers("c/other"));
        assert_eq!(
            m.tests_running("c/it", &set(&["crates/c/src/a.rs::run"])),
            BTreeSet::from(["t::works"])
        );
        assert!(m
            .tests_running("c/lib", &set(&["crates/c/src/a.rs::run"]))
            .is_empty());
        assert_eq!(
            m.tests_in_files("c/lib", &set(&["crates/c/src/a.rs"])),
            BTreeSet::from(["a::tests::other_ok"])
        );
        assert_eq!(
            m.tests_reading("c/it", "crates/c/tests/data/x.json"),
            BTreeSet::from(["t::works"])
        );
        assert!(m
            .tests_reading("c/lib", "crates/c/tests/data/x.json")
            .is_empty());
        assert!(m.knows("crates/c/src/a.rs") && !m.knows("crates/c/src/zz.rs"));
        assert_eq!(m.tests_of_bin("c/it").collect::<Vec<_>>(), vec!["t::works"]);
        assert_eq!(
            split_key("mason-daemon/it/proxy::y"),
            Some(("mason-daemon/it", "proxy::y"))
        );
        assert_eq!(bin_id("p", "lib", "p"), "p/lib");
        assert_eq!(bin_id("p", "bin", "x"), "p/bin:x");
        assert_eq!(bin_id("p", "test", "batch"), "p/batch");
    }

    #[test]
    fn an_old_map_file_decodes_as_covering_only_the_it_target() {
        let old = "commit=abc\nmade_at=7\ntarget=crates/daemon/tests/it/main.rs\nmain_hash=5\n\
                   mod holds crates/daemon/src/holds.rs crates/core/src/x.rs\n\
                   mod late crates/daemon/src/late.rs\n\
                   hash holds 77\n\
                   test holds::t crates/daemon/src/holds.rs::run\n\
                   pending late 3\n";
        let m = CoverageMap::decode(old).unwrap();
        assert!(m.legacy());
        assert_eq!(m.version, 1);
        assert_eq!(
            m.bins.keys().cloned().collect::<Vec<_>>(),
            vec!["mason-daemon/it"]
        );
        assert!(!m.covers("mason-daemon/lib") && !m.covers("mason-core/lib"));
        assert!(m.has_test("mason-daemon/it/holds::t"));
        assert_eq!(
            m.fns_of("mason-daemon/it/holds::t").collect::<Vec<_>>(),
            vec!["crates/daemon/src/holds.rs::run"]
        );
        assert!(m.knows("crates/core/src/x.rs"));
        assert_eq!(m.mod_hashes["holds"], 77);
        // The module a stopped run never finished is pending as a whole.
        assert_eq!(m.pending, set(&["mason-daemon/it/late::"]));
        // It always asks for a new map, and nothing carries over from it.
        assert!(due(Some(&m), m.made_at, false, false, false));
        let mut fresh = CoverageMap::default();
        let cur_read = |_: &str| None;
        let cur = Current::new(&cur_read);
        let keys = set(&["mason-daemon/it/holds::t"]);
        assert!(carry(&mut fresh, &m, &keys, &BTreeSet::new(), &cur).is_empty());
    }

    #[test]
    fn due_when_missing_old_format_partial_asked_for_or_old_and_the_sources_changed() {
        let mut m = map();
        m.pending.clear();
        assert!(due(None, 0, false, false, false));
        assert!(due(Some(&m), 101, false, true, false));
        assert!(!due(Some(&m), 101, true, false, false));
        assert!(due(Some(&m), 100 + 24 * 3600, true, false, false));
        assert!(!due(Some(&m), 100 + 24 * 3600, false, false, false));
        // Stale entries over the threshold: due once the age floor has passed, not before; a
        // forced request needs no floor.
        assert!(!due(
            Some(&m),
            100 + REFRESH_FLOOR_SECS - 1,
            false,
            false,
            true
        ));
        assert!(due(Some(&m), 100 + REFRESH_FLOOR_SECS, false, false, true));
        assert!(due(Some(&m), 101, false, true, true));
        assert!(!due(
            Some(&m),
            100 + REFRESH_FLOOR_SECS,
            false,
            false,
            false
        ));
        // A partial map is finished, but not at once after the run that left it.
        let mut p = m.clone();
        p.pending.insert("c/it/x".into());
        assert!(!due(Some(&p), 101, false, false, false));
        assert!(due(Some(&p), 100 + 6 * 3600, false, false, false));
    }

    #[test]
    fn a_landing_asks_for_a_map_only_above_the_threshold_and_past_the_floor() {
        let mut m = map();
        m.pending.clear();
        let late = 100 + REFRESH_FLOOR_SECS;
        assert!(should_refresh(Some(&m), late, Some(301), 300));
        assert!(!should_refresh(Some(&m), late, Some(300), 300));
        assert!(!should_refresh(Some(&m), late - 1, Some(900), 300));
        assert!(!should_refresh(Some(&m), late, None, 300));
        assert!(!should_refresh(None, late, Some(900), 300));
    }

    #[test]
    fn execs_from_strace_keeps_workspace_binaries() {
        let exes: BTreeMap<String, String> = [(
            "/w/target/covmap/debug/mason".to_string(),
            "mason-cli/mason".to_string(),
        )]
        .into();
        let out = concat!(
            "123 execve(\"/w/target/covmap/debug/mason\", [\"mason\"], 0x1 /* 3 vars */) = 0\n",
            "123 execve(\"/usr/bin/git\", [\"git\"], 0x1 /* 3 vars */) = 0\n",
            "124 execve(\"/w/target/covmap/debug/mason\", [\"mason\"], 0x1 /* 3 vars */) = -1 ENOENT (No such file)\n",
            "125 openat(AT_FDCWD, \"/w/target/covmap/debug/mason\", O_RDONLY) = 3\n",
        );
        assert_eq!(
            execs_from_strace(out, &exes),
            set(&["exec:mason-cli/mason"])
        );
        let failed =
            "124 execve(\"/w/target/covmap/debug/mason\", [], 0x1) = -1 ENOENT (No such file)\n";
        assert_eq!(
            execs_from_strace(failed, &exes),
            set(&["exec:mason-cli/mason"])
        );
        assert!(execs_from_strace("1 execve(\"/usr/bin/git\", [], 0x1) = 0\n", &exes).is_empty());
    }

    #[test]
    fn exec_reads_round_trip() {
        let mut m = map();
        m.insert_test(
            "c/it",
            "t::spawns",
            &set(&["crates/c/src/a.rs::run"]),
            &set(&["exec:mason-cli/mason", "exec:mason-daemon/masond"]),
        );
        let back = CoverageMap::decode(&m.encode()).unwrap();
        assert_eq!(back, m);
        assert!(back
            .reads_of("c/it/t::spawns")
            .any(|r| r == "exec:mason-cli/mason"));
        assert_eq!(FORMAT, 2);
    }

    #[test]
    fn carry_drops_test_that_ran_changed_binary() {
        let mut old = map();
        old.insert_test(
            "c/it",
            "t::spawns",
            &set(&["crates/c/src/a.rs::run"]),
            &set(&["exec:c/tool"]),
        );
        let pkgs = vec![Pkg {
            name: "c".into(),
            dir: "crates/c".into(),
            bins: vec!["tool".into()],
            ..Default::default()
        }];
        let f = files();
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        let listed = set(&["c/it/t::spawns", "c/it/t::works"]);
        // A source file of `c` changed that neither test's functions hold.
        let changed = with_changed_execs(&set(&["crates/c/src/other.rs"]), &pkgs);
        assert!(changed.contains("exec:c/tool"));
        let mut m = CoverageMap::default();
        let carried = carry(&mut m, &old, &listed, &changed, &cur);
        assert!(!carried.contains("c/it/t::spawns"), "{carried:?}");
        assert!(carried.contains("c/it/t::works"));
        // A file outside `src/` adds no binary.
        let none = with_changed_execs(&set(&["crates/c/tests/x.rs"]), &pkgs);
        assert!(!none.contains("exec:c/tool"));
    }

    #[test]
    fn the_note_shows_the_maps_age_and_stale_count_and_the_alert_waits_twelve_hours() {
        let m = map();
        assert_eq!(
            age_note(&m, 100 + 9 * 3600, 1328),
            "map 9 h old, 1,328 entries stale"
        );
        assert_eq!(
            age_note(&m, 100 + 600, 7),
            "map 10 min old, 7 entries stale"
        );
        assert!(stale_alert(ALERT_AGE_SECS - 1, 900, 300).is_none());
        assert!(stale_alert(ALERT_AGE_SECS, 300, 300).is_none());
        let t = stale_alert(ALERT_AGE_SECS, 1328, 300).unwrap();
        assert!(t.contains("12 h") && t.contains("1,328"), "{t}");
    }

    #[test]
    fn the_stale_count_is_the_same_from_a_batch_of_files_as_from_one_read_each() {
        let m = map();
        let mut f = files();
        // One function the tests ran has changed.
        f.insert("crates/c/src/a.rs".into(), A_RS.replace("1;", "9;"));
        let changed: BTreeSet<String> = ["crates/c/src/a.rs".to_string()].into();
        let alone = |p: &str| f.get(p).cloned();
        let none = BTreeMap::new();
        let each = stale_with(&m, &changed, &none, alone);
        assert!(each > 0, "the changed function makes a test stale");
        // Every file from the batch, none from the batch, and a mixture: the same count, and a
        // file the batch does not answer is read alone.
        let all: BTreeMap<String, Option<String>> = f
            .iter()
            .map(|(k, v)| (k.clone(), Some(v.clone())))
            .collect();
        let boom = |p: &str| -> Option<String> { panic!("read {p} alone") };
        assert_eq!(stale_with(&m, &changed, &all, boom), each);
        let some: BTreeMap<String, Option<String>> = all
            .iter()
            .filter(|(k, _)| k.ends_with("a.rs"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        assert_eq!(stale_with(&m, &changed, &some, |p| f.get(p).cloned()), each);
        // A file the batch says is gone is gone, whatever `alone` would say.
        let gone: BTreeMap<String, Option<String>> =
            all.keys().map(|k| (k.clone(), None)).collect();
        assert!(stale_with(&m, &changed, &gone, |p| f.get(p).cloned()) >= each);
    }

    #[test]
    fn a_mod_line_added_to_a_file_does_not_invalidate_a_test_but_a_changed_function_does() {
        let m = map();
        let mut f = files();
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        assert!(entry_holds(&m, "c/it/t::works", &cur));
        // A `mod x;` line, a comment and a `use` change nothing the test ran.
        f.insert(
            "crates/c/src/a.rs".into(),
            format!("use std::fmt;\nmod x;\n// note\n{A_RS}"),
        );
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        assert!(entry_holds(&m, "c/it/t::works", &cur));
        // The function the test ran changed.
        f.insert("crates/c/src/a.rs".into(), A_RS.replace("1;", "9;"));
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        assert!(!entry_holds(&m, "c/it/t::works", &cur));
        // A function it did not run changed: the test still holds.
        f.insert("crates/c/src/a.rs".into(), A_RS.replace("2;", "9;"));
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        assert!(entry_holds(&m, "c/it/t::works", &cur));
        // A struct added outside the functions changes the file's residue.
        f.insert("crates/c/src/a.rs".into(), format!("struct S;\n{A_RS}"));
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        assert!(!entry_holds(&m, "c/it/t::works", &cur));
        // A file that is gone.
        f.remove("crates/c/src/a.rs");
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        assert!(!entry_holds(&m, "c/it/t::works", &cur));
    }

    #[test]
    fn what_a_test_opened_holds_while_it_and_its_directory_are_unchanged() {
        let m = map();
        let none = BTreeSet::new();
        assert!(reads_hold(&m, "c/it/t::works", &none));
        assert!(!reads_hold(
            &m,
            "c/it/t::works",
            &set(&["crates/c/tests/data/x.json"])
        ));
        // A file that came into a directory the test listed.
        assert!(!reads_hold(
            &m,
            "c/it/t::works",
            &set(&["crates/c/tests/data/new.json"])
        ));
        assert!(reads_hold(
            &m,
            "c/it/t::works",
            &set(&["crates/c/tests/elsewhere/y"])
        ));
    }

    #[test]
    fn a_second_map_carries_over_what_still_holds_and_measures_the_rest() {
        let old = map();
        let mut f = files();
        let listed = set(&["c/it/t::works", "c/lib/a::tests::other_ok", "c/lib/new::t"]);
        // Nothing changed: both known tests carry; the new one is left to run.
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        let mut m = CoverageMap::default();
        let carried = carry(&mut m, &old, &listed, &BTreeSet::new(), &cur);
        assert_eq!(carried, set(&["c/it/t::works", "c/lib/a::tests::other_ok"]));
        assert_eq!(m.fns_of("c/it/t::works").count(), 2);
        assert_eq!(m.fn_hashes, {
            let mut h = old.fn_hashes.clone();
            h.retain(|k, _| {
                m.fns_of("c/it/t::works")
                    .chain(m.fns_of("c/lib/a::tests::other_ok"))
                    .any(|x| x == k)
            });
            h
        });
        assert!(m
            .reads_of("c/it/t::works")
            .any(|p| p == "crates/c/tests/data/x.json"));
        assert_eq!(m.inputs["c/lib"], set(&["crates/c/src/table.txt"]));
        // `run` changed: the test that ran it is measured again, the other one carries.
        f.insert("crates/c/src/a.rs".into(), A_RS.replace("1;", "9;"));
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        let mut m = CoverageMap::default();
        let carried = carry(&mut m, &old, &listed, &BTreeSet::new(), &cur);
        assert_eq!(carried, set(&["c/lib/a::tests::other_ok"]));
        // A data file it opened changed: measured again.
        let f = files();
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        let mut m = CoverageMap::default();
        let changed = set(&["crates/c/tests/data/x.json"]);
        let carried = carry(&mut m, &old, &listed, &changed, &cur);
        assert_eq!(carried, set(&["c/lib/a::tests::other_ok"]));
        // A compile-time input of the library changed: its tests are measured again.
        let changed = set(&["crates/c/src/table.txt"]);
        let mut m = CoverageMap::default();
        let carried = carry(&mut m, &old, &listed, &changed, &cur);
        assert_eq!(carried, set(&["c/it/t::works"]));
    }

    fn map_of(commit: &str) -> CoverageMap {
        CoverageMap {
            commit: commit.into(),
            made_at: 5,
            version: FORMAT,
            ..Default::default()
        }
    }

    fn ran(f: &str, g: &str) -> Ran {
        Ran {
            fns: set(&[&format!("{f}::{g}")]),
            files: set(&[f]),
            reads: BTreeSet::new(),
        }
    }

    #[test]
    fn a_job_stopped_part_way_leaves_the_unfinished_tests_pending() {
        let tests: Vec<String> = ["c/it/a::t1", "c/it/a::t2", "c/it/b::t1", "c/it/c::t1"]
            .map(String::from)
            .to_vec();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let lines = std::sync::Mutex::new(Vec::new());
        // One worker; the fake stops the job after the second test.
        let (done, err) = collect(
            &tests,
            1,
            &|| !stop.load(std::sync::atomic::Ordering::SeqCst),
            &|l| lines.lock().unwrap().push(l.to_string()),
            &|_, t| {
                if t == "c/it/a::t2" {
                    stop.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Ok(ran("crates/c/src/a.rs", "run"))
            },
        );
        assert_eq!(err, None);
        assert_eq!(done.len(), 2);
        assert!(lines
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .starts_with("2/4 tests measured"));
        let f = files();
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        let mut m = CoverageMap {
            commit: "new".into(),
            made_at: 5,
            version: FORMAT,
            ..Default::default()
        };
        assemble(&mut m, &tests, &done, &cur);
        assert!(m.partial());
        assert_eq!(m.pending, set(&["c/it/b::t1", "c/it/c::t1"]));
        assert!(m.has_test("c/it/a::t1") && !m.has_test("c/it/b::t1"));
        // What the measured tests ran is hashed as the checkout has it.
        assert_eq!(
            m.fn_hashes["crates/c/src/a.rs::run"],
            fn_hashes(A_RS)["run"]
        );
        assert_eq!(m.file_hashes["crates/c/src/a.rs"], residue_hash(A_RS));
        assert_eq!(CoverageMap::decode(&m.encode()), Some(m));
    }

    #[test]
    fn a_round_cut_at_its_limit_is_kept_and_the_next_measures_only_the_rest() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let listed = set(&["c/it/a::t1", "c/it/a::t2", "c/it/b::t1", "c/it/c::t1"]);
        let f = files();
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        let dir = tempfile::tempdir().unwrap();
        // One round of 10 s on a clock that each measured test moves on by 5 s.
        let round_of = |commit: &str, prior: Option<&CoverageMap>| {
            let round = Round::new(std::time::Duration::from_secs(10));
            let (t0, secs) = (std::time::Instant::now(), AtomicU64::new(0));
            let ran_now = std::sync::Mutex::new(Vec::new());
            let map = CoverageMap {
                commit: commit.into(),
                made_at: 5,
                version: FORMAT,
                ..Default::default()
            };
            let refresh = Refresh {
                listed: &listed,
                prior,
                resume: prior.is_some(),
                changed: &BTreeSet::new(),
                cur: &cur,
                shard: (1, 1),
                workers: 1,
                go_on: &|| {
                    let at = std::time::Duration::from_secs(secs.load(Ordering::SeqCst));
                    round.go_on(t0 + at, false)
                },
                say: &|_| {},
            };
            let m = measure(map, &refresh, &|_, t| {
                ran_now.lock().unwrap().push(t.to_string());
                secs.fetch_add(5, Ordering::SeqCst);
                // The first ran a function the checkout has no hash for: it never "holds".
                Ok(ran(
                    "crates/c/src/a.rs",
                    if t.ends_with("t1") { "nosuch" } else { "run" },
                ))
            })
            .unwrap();
            keep_round(dir.path(), &m, round.stopped());
            (m, ran_now.into_inner().unwrap())
        };
        // The map in use, of which nothing still holds.
        let mut old = map_of("old");
        old.insert_test(
            "c/it",
            "b::t1",
            &set(&["crates/c/src/a.rs::run"]),
            &BTreeSet::new(),
        );
        store(dir.path(), &old, "old");
        let (first, ran_first) = round_of("one", None);
        assert_eq!(ran_first, ["c/it/a::t1", "c/it/a::t2"]);
        assert_eq!(first.pending, set(&["c/it/b::t1", "c/it/c::t1"]));
        // It stays in use, whole; the progress is beside it.
        assert_eq!(read_disk(dir.path()), Some(old));
        let saved = read_round(dir.path()).unwrap();
        assert_eq!(saved, first);
        // The rest is wanted at once, few as they are, and after a failed try too.
        assert!(wants_another(dir.path(), false) && forced_now(dir.path(), false));
        note(dir.path(), &Made::Failed("own".into()));
        assert!(forced_now(dir.path(), false) && !wants_another(dir.path(), false));
        let (second, ran_second) = round_of("one", Some(&saved));
        assert_eq!(ran_second, ["c/it/b::t1", "c/it/c::t1"]);
        assert!(!second.partial() && second.has_test("c/it/a::t1"));
        assert_eq!(read_disk(dir.path()), Some(second));
        assert!(!wants_another(dir.path(), true) && !forced_now(dir.path(), false));
    }

    #[test]
    fn rounds_end_without_progress_and_saved_progress_is_dropped_after_failures() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = map_of("one");
        m.pending = set(&["c/it/a::t1", "c/it/a::t2"]);
        keep_round(dir.path(), &m, true);
        assert!(read_round(dir.path()).is_some() && read_disk(dir.path()).is_none());
        for failed in 1..=ROUND_GIVE_UP {
            assert!(read_round(dir.path()).is_some(), "{failed}");
            note(dir.path(), &Made::Failed("own".into()));
        }
        assert!(read_round(dir.path()).is_none());
        // A round that left no less than it found publishes what there is.
        keep_round(dir.path(), &m, true);
        keep_round(dir.path(), &m, true);
        assert!(read_round(dir.path()).is_none());
        assert_eq!(read_disk(dir.path()), Some(m));
    }

    #[test]
    fn a_map_made_here_measures_as_few_at_once_as_a_shared_machine_does() {
        let p = Path::new("/w");
        let changed = BTreeSet::new();
        let dirs = (p.to_path_buf(), p.to_path_buf());
        let j = local_job(p, "tip", &dirs, None, None, &changed, &|| true);
        assert!(j.local);
        assert_eq!(j.workers, workers_here(true));
        assert!((1..=6).contains(&j.workers), "{}", j.workers);
    }

    #[test]
    fn a_shared_machine_measures_few_tests_at_once_and_a_runner_one_per_core() {
        for (cores, want) in [(1, 1), (5, 1), (6, 1), (12, 2), (18, 3), (36, 6), (128, 6)] {
            assert_eq!(map_workers(cores, true), want, "{cores} cores");
            // 0 is one per core (`collect`).
            assert_eq!(map_workers(cores, false), 0, "{cores} cores");
        }
    }

    #[test]
    fn a_test_that_fails_to_measure_is_pending_not_the_whole_job() {
        let tests: Vec<String> = ["c/it/a::t1", "c/it/b::t1"].map(String::from).to_vec();
        let (done, err) = collect(&tests, 2, &|| true, &|_| {}, &|_, t| {
            if t == "c/it/b::t1" {
                Err("export failed".into())
            } else {
                Ok(ran("crates/c/src/a.rs", "run"))
            }
        });
        assert_eq!(err.as_deref(), Some("c/it/b::t1: export failed"));
        let f = files();
        let read = |p: &str| f.get(p).cloned();
        let cur = Current::new(&read);
        let mut m = CoverageMap::default();
        assemble(&mut m, &tests, &done, &cur);
        assert!(m.has_test("c/it/a::t1") && m.pending.contains("c/it/b::t1"));
    }

    #[test]
    fn shards_split_the_tests_to_run_without_overlap_or_gap() {
        let all: Vec<String> = (0..23).map(|i| format!("c/it/m::t{i:02}")).collect();
        let parts: Vec<Vec<String>> = (1..=4).map(|i| shard_of(&all, (i, 4))).collect();
        let mut joined: Vec<String> = parts.concat();
        joined.sort();
        assert_eq!(joined, all);
        assert!(parts.iter().all(|p| p.len() == 5 || p.len() == 6));
        assert_eq!(shard_of(&all, (1, 1)), all);
        assert_eq!(shard_of(&all, (0, 0)), all);
        assert_eq!(shards_for(None), MAX_SHARDS);
        assert_eq!(shards_for(Some(0)), 1);
        assert_eq!(shards_for(Some(PER_SHARD + 1)), 2);
        assert_eq!(shards_for(Some(100_000)), MAX_SHARDS);
    }

    #[test]
    fn shard_maps_put_together_hold_every_test_and_no_pending_one_a_shard_finished() {
        let mut a = map();
        a.pending.clear();
        a.pending.insert("c/it/x::t".into());
        let mut b = CoverageMap {
            commit: a.commit.clone(),
            made_at: 100,
            version: FORMAT,
            ..Default::default()
        };
        b.insert_test(
            "c/it",
            "x::t",
            &set(&["crates/c/src/a.rs::run"]),
            &BTreeSet::new(),
        );
        b.fn_hashes
            .insert("crates/c/src/a.rs::run".into(), fn_hashes(A_RS)["run"]);
        let mut all = a.clone();
        all.absorb(&b);
        assert!(all.has_test("c/it/x::t") && all.has_test("c/it/t::works"));
        assert!(all.pending.is_empty(), "{:?}", all.pending);
        assert_eq!(all.test_count(), 3);
        let again = CoverageMap::decode(&all.encode()).unwrap();
        assert_eq!(again.test_count(), 3);
    }

    #[test]
    fn the_files_a_test_opened_come_from_the_strace_output() {
        let root = Path::new("/w");
        let cwd = Path::new("/w/crates/c");
        let tracked = set(&["crates/c/tests/data/x.json", ".mason/mason.toml"]);
        let dirs = set(&[
            "crates/c",
            "crates/c/tests",
            "crates/c/tests/data",
            ".mason",
        ]);
        let out = "\
1234 openat(AT_FDCWD, \"/w/crates/c/tests/data/x.json\", O_RDONLY|O_CLOEXEC) = 3\n\
1234 openat(AT_FDCWD, \"../../.mason/mason.toml\", O_RDONLY) = 4\n\
1234 newfstatat(AT_FDCWD, \"/w/crates/c/tests/data\", {st_mode=S_IFDIR}, 0) = 0\n\
1235 openat(AT_FDCWD, \"/w/crates/c/tests/data/missing.json\", O_RDONLY) = -1 ENOENT (No such file)\n\
1235 openat(AT_FDCWD, \"/tmp/world/.mason/mason.toml\", O_RDONLY) = 5\n\
1235 openat(7, \"relative-to-a-descriptor\", O_RDONLY) = 6\n\
1235 read(3, \"/w/crates/c/tests/data/x.json\", 10) = 10\n\
1235 +++ exited with 0 +++\n";
        assert_eq!(
            reads_from_strace(out, root, cwd, &tracked, &dirs, &BTreeSet::new()),
            set(&[
                "crates/c/tests/data/x.json",
                ".mason/mason.toml",
                "crates/c/tests/data/"
            ])
        );
    }

    const BUILD_STRACE: &str = "\
10 execve(\"/t/it\", [], 0x1) = 0\n\
10 clone(child_stack=NULL, flags=SIGCHLD) = 11\n\
11 execve(\"/usr/bin/cargo\", [], 0x1) = 0\n\
11 clone(child_stack=NULL, flags=SIGCHLD) = 12\n\
12 execve(\"/x/rustc\", [], 0x1) = 0\n\
12 openat(AT_FDCWD, \"/w/crates/a/src/x.rs\", O_RDONLY) = 3\n\
10 openat(AT_FDCWD, \"/w/data/y.txt\", O_RDONLY) = 4\n\
10 clone(child_stack=NULL, flags=SIGCHLD) = 13\n\
13 execve(\"/bin/bash\", [], 0x1) = 0\n\
13 openat(AT_FDCWD, \"/w/data/z.txt\", O_RDONLY) = 5\n";

    #[test]
    fn ignored_pids_follow_build_tools_and_their_children() {
        let ig = ignored_pids(BUILD_STRACE);
        assert_eq!(ig, [11u32, 12].into_iter().collect());
        let ig2 = ignored_pids("[pid 5] execve(\"/a/rustc\", [], 0) = 0\n");
        assert!(ig2.contains(&5));
    }

    #[test]
    fn reads_by_build_tools_are_dropped_and_other_children_kept() {
        let tracked = set(&["crates/a/src/x.rs", "data/y.txt", "data/z.txt"]);
        let dirs = BTreeSet::new();
        let got = reads_from_strace(
            BUILD_STRACE,
            Path::new("/w"),
            Path::new("/w"),
            &tracked,
            &dirs,
            &ignored_pids(BUILD_STRACE),
        );
        assert_eq!(got, set(&["data/y.txt", "data/z.txt"]));
    }

    #[test]
    fn a_dependency_file_lists_what_the_compiler_read() {
        let d = "target/debug/deps/it-abc: crates/c/tests/it/main.rs crates/c/src/a.rs \\\n  crates/c/src/my\\ table.txt /abs/other.rs\n\ncrates/c/tests/it/main.rs:\n";
        assert_eq!(
            dep_info_files(d),
            vec![
                "crates/c/tests/it/main.rs",
                "crates/c/src/a.rs",
                "crates/c/src/my table.txt",
                "/abs/other.rs"
            ]
        );
        assert!(dep_info_files("nothing here").is_empty());
    }

    #[test]
    fn mangled_names_give_the_bare_function() {
        assert_eq!(
            bare_fn_name("_ZN10mason_leaf6shapes4area17h0123456789abcdefE").as_deref(),
            Some("area")
        );
        assert_eq!(
            bare_fn_name(
                "_ZN10mason_leaf6shapes4area27_$u7b$$u7b$closure$u7d$$u7d$17h0123456789abcdefE"
            )
            .as_deref(),
            Some("area")
        );
        assert_eq!(
            bare_fn_name("_RNvCs1a2b_10mason_leaf4area").as_deref(),
            Some("area")
        );
        assert_eq!(bare_fn_name("main"), None);
    }

    /// Symbols `rustc -C symbol-mangling-version=v0 -C instrument-coverage` made for a small
    /// sample crate (and the std items it instantiates), with the name the source gives each.
    const V0_REAL: &[(&str, &str)] = &[
        ("_RNvNtNtCs2I9osUIdZl7_3lib5outer5inner7free_fn", "free_fn"),
        ("_RNvNtNtCs2I9osUIdZl7_3lib5outer5inner5step2", "step2"),
        ("_RNvNtNtCs2I9osUIdZl7_3lib5outer5inner7__helper", "_helper"),
        ("_RNvNtNtCs2I9osUIdZl7_3lib5outer5inner9const_one", "const_one"),
        ("_RNvMCs2I9osUIdZl7_3libNtB2_3Foo8inherent", "inherent"),
        ("_RNvMs_Cs2I9osUIdZl7_3libINtB4_3GenNtNtCs8dnTdrJsiec_5alloc6string6StringE10gen_methodB4_", "gen_method"),
        ("_RNvMs_Cs2I9osUIdZl7_3libINtB4_3GenNtNtCsaLOjE9VYtxK_3std4path7PathBufE10gen_methodB4_", "gen_method"),
        ("_RINvMs_Cs2I9osUIdZl7_3libINtB5_3GenNtNtCs8dnTdrJsiec_5alloc6string6StringE11gen_genericReEB5_", "gen_generic"),
        ("_RNvXs0_Cs2I9osUIdZl7_3libNtB5_3FooNtB5_5Speak5speak", "speak"),
        ("_RNvXs1_Cs2I9osUIdZl7_3libINtNtCs8dnTdrJsiec_5alloc3vec3VecNtNtBs_6string6StringENtB5_5Speak5speak", "speak"),
        ("_RNvXs2_Cs2I9osUIdZl7_3libNtB5_3FooNtB5_5Shape4area", "area"),
        ("_RNvYNtCs2I9osUIdZl7_3lib3FooNtB4_5Speak14default_methodB4_", "default_method"),
        ("_RNvYINtNtCs8dnTdrJsiec_5alloc3vec3VecNtNtB7_6string6StringENtCs2I9osUIdZl7_3lib5Speak14default_methodBX_", "default_method"),
        ("_RINvCs2I9osUIdZl7_3lib10generic_fnNtNtCs8dnTdrJsiec_5alloc6string6StringEB2_", "generic_fn"),
        ("_RINvCs2I9osUIdZl7_3lib10generic_fnNtNtCsaLOjE9VYtxK_3std4path7PathBufEB2_", "generic_fn"),
        ("_RINvCs2I9osUIdZl7_3lib10generic_fnThtEEB2_", "generic_fn"),
        ("_RINvCs2I9osUIdZl7_3lib10generic_fnAhj3_EB2_", "generic_fn"),
        ("_RINvCs2I9osUIdZl7_3lib8block_onNCNvB2_8async_fn0EB2_", "block_on"),
        ("_RNCNvCs2I9osUIdZl7_3lib12closure_user0B3_", "closure_user"),
        ("_RNCNvCs2I9osUIdZl7_3lib8async_fn0B3_", "async_fn"),
        ("_RNCNvMs_Cs2I9osUIdZl7_3libINtB6_3GenNtNtCs8dnTdrJsiec_5alloc6string6StringE11gen_closure0B6_", "gen_closure"),
        ("_RNCNvMs_Cs2I9osUIdZl7_3libINtB6_3GenNtNtCsaLOjE9VYtxK_3std4path7PathBufE11gen_closure0B6_", "gen_closure"),
        ("_RNvCs2I9osUIdZl7_3lib12closure_user", "closure_user"),
        ("_RNvCs2I9osUIdZl7_3lib6driver", "driver"),
        ("_RNvCs2I9osUIdZl7_3lib8async_fn", "async_fn"),
        ("_RNvNvCs2I9osUIdZl7_3lib8block_on3raw", "raw"),
        ("_RNvNvNvCs2I9osUIdZl7_3lib8block_on3raw2cl", "cl"),
        ("_RNvNtCs8dnTdrJsiec_5alloc3fmt6formatCs2I9osUIdZl7_3lib", "format"),
        ("_RNCNvCs2I9osUIdZl7_3lib6exotic0B3_", "exotic"),
        ("_RNvCs2I9osUIdZl7_3lib2fp", "fp"),
        ("_RINvCs2I9osUIdZl7_3lib4takeFG_hRL0_eEhEB2_", "take"),
        ("_RINvCs2I9osUIdZl7_3lib4takeRDINtNtNtCs6sq8b9ugfBC_4core3ops8function2FnThEEp6OutputhEL_EB2_", "take"),
        ("_RINvCs2I9osUIdZl7_3lib4takeINtNtCs8dnTdrJsiec_5alloc5boxed3BoxDNtB2_5ShapeNtNtCs6sq8b9ugfBC_4core6marker4SendEL_EEB2_", "take"),
        ("_RINvCs2I9osUIdZl7_3lib4takeOAhj2_EB2_", "take"),
        ("_RINvCs2I9osUIdZl7_3lib4takePAhj2_EB2_", "take"),
        ("_RINvCs2I9osUIdZl7_3lib4takeQShEB2_", "take"),
        ("_RINvCs2I9osUIdZl7_3lib4takeuEB2_", "take"),
        ("_RINvCs2I9osUIdZl7_3lib4takebEB2_", "take"),
        ("_RNSNvYNCNvCs2I9osUIdZl7_3lib6exotic0INtNtNtCs6sq8b9ugfBC_4core3ops8function6FnOnceThEE9call_once6vtableB8_", "call_once"),
        ("_RNvYNCNvCs2I9osUIdZl7_3lib6exotic0INtNtNtCs6sq8b9ugfBC_4core3ops8function6FnOnceThEE9call_onceB6_", "call_once"),
        ("_RINvNtCs6sq8b9ugfBC_4core3ptr13drop_in_placeINtNtCs8dnTdrJsiec_5alloc3vec3VecNtNtBL_6string6StringEECs2I9osUIdZl7_3lib", "drop_in_place"),
        ("_RINvNtCs6sq8b9ugfBC_4core3ptr13drop_in_placeINtNtCs8dnTdrJsiec_5alloc5boxed3BoxINtNtNtB4_3mem12maybe_uninit11MaybeUninitANtNtBL_6string6Stringj1_EEECs2I9osUIdZl7_3lib", "drop_in_place"),
        ("_RINvNtCs6sq8b9ugfBC_4core3ptr13drop_in_placeTmNtNtCs8dnTdrJsiec_5alloc6string6StringBI_BI_BI_EECs2I9osUIdZl7_3lib", "drop_in_place"),
        ("_RINvNtCs6sq8b9ugfBC_4core3ptr13drop_in_placeTNtNtCs8dnTdrJsiec_5alloc6string6StringNtNtCsaLOjE9VYtxK_3std4path7PathBufThtEAhj3_EECs2I9osUIdZl7_3lib", "drop_in_place"),
        ("_RINvNtCs6sq8b9ugfBC_4core3ptr13drop_in_placeTNtNtCs8dnTdrJsiec_5alloc6string6StringBH_BH_NtNtCsaLOjE9VYtxK_3std4path7PathBufB1p_EECs2I9osUIdZl7_3lib", "drop_in_place"),
        ("_RINvNtCs6sq8b9ugfBC_4core3ptr13drop_in_placeDNtCs2I9osUIdZl7_3lib5ShapeNtNtB4_6marker4SendEL_EBJ_", "drop_in_place"),
        ("_RINvXs_NvMNtCs8dnTdrJsiec_5alloc5sliceSp9to_vec_inhNtB5_10ConvertVec6to_vecNtNtBa_5alloc6GlobalECs2I9osUIdZl7_3lib", "to_vec"),
        ("_RINvXsl_NtCs6sq8b9ugfBC_4core5arrayhNtB6_14SpecArrayClone5cloneKj3_ECs2I9osUIdZl7_3lib", "clone"),
        ("_RINvMs2_NtCs6sq8b9ugfBC_4core3fmtNtB6_9Arguments3newKj6_Kj1_ECs2I9osUIdZl7_3lib", "new"),
        ("_RINvMNtCs6sq8b9ugfBC_4core6optionINtB3_6OptionReE11map_or_elseNtNtCs8dnTdrJsiec_5alloc6string6StringNCNvNtB12_3fmt6format0NvYeNtNtB12_6borrow7ToOwned8to_ownedECs2I9osUIdZl7_3lib", "map_or_else"),
        ("_RINvYINtNtNtCs6sq8b9ugfBC_4core5slice4iter4IterNtNtCs8dnTdrJsiec_5alloc6string6StringENtNtNtNtBa_4iter6traits8iterator8Iterator8try_foldjNCINvNtNtB1s_8adapters3map12map_try_foldRBJ_jjINtNtBa_6option6OptionjENCNCINvNtBN_3str17join_generic_copyehBJ_E00NvMs9_NtBa_3numj11checked_addE0B2V_ECs2I9osUIdZl7_3lib", "try_fold"),
        ("_RNCINvNtNtNtCs6sq8b9ugfBC_4core4iter8adapters3map12map_try_foldRNtNtCs8dnTdrJsiec_5alloc6string6StringjjINtNtBa_6option6OptionjENCNCINvNtB14_3str17join_generic_copyehB10_E00NvMs9_NtBa_3numj11checked_addE0Cs2I9osUIdZl7_3lib", "map_try_fold"),
        ("_RNCNCINvNtCs8dnTdrJsiec_5alloc3str17join_generic_copyehNtNtB8_6string6StringE00Cs2I9osUIdZl7_3lib", "join_generic_copy"),
        ("_RNvXs_NtCs8dnTdrJsiec_5alloc3strSNtNtB6_6string6StringINtNtB6_5slice4JoinReE4joinCs2I9osUIdZl7_3lib", "join"),
        ("_RNvXs8_NtCs8dnTdrJsiec_5alloc5boxedINtB5_3BoxNCNvCs2I9osUIdZl7_3lib8async_fn0ENtNtNtCs6sq8b9ugfBC_4core3ops4drop4Drop4dropBL_", "drop"),
        ("_RNvNvXs2_NtNtCs6sq8b9ugfBC_4core5slice5indexINtNtNtBb_3ops5range5RangejEINtB7_10SliceIndexSpE17get_unchecked_mut18precondition_checkCs2I9osUIdZl7_3lib", "precondition_check"),
        ("_RNvYNvYeNtNtCs8dnTdrJsiec_5alloc6borrow7ToOwned8to_ownedINtNtNtCs6sq8b9ugfBC_4core3ops8function6FnOnceTReEE9call_onceCs2I9osUIdZl7_3lib", "call_once"),
        ("_RNvYThtENtNtCs6sq8b9ugfBC_4core5clone5Clone5cloneCs2I9osUIdZl7_3lib", "clone"),
        ("_RNvMNtCs8dnTdrJsiec_5alloc6stringNtB2_6String3newCs2I9osUIdZl7_3lib", "new"),
    ];

    #[test]
    fn v0_symbols_from_a_real_crate_give_the_name_after_fn() {
        let wrong: Vec<String> = V0_REAL
            .iter()
            .filter(|(sym, want)| bare_fn_name(sym).as_deref() != Some(*want))
            .map(|(sym, want)| format!("{sym}: want {want}, got {:?}", bare_fn_name(sym)))
            .collect();
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn a_backref_is_an_offset_not_a_length() {
        // `B4_` reads as "4 bytes", and the old reader took `NtB5_` + the digits after it.
        assert_eq!(
            bare_fn_name(
                "_RNvXs1_Cs2I9osUIdZl7_3libINtNtCs8dnTdrJsiec_5alloc3vec3VecNtNtBs_6string6StringENtB5_5Speak5speak"
            )
            .as_deref(),
            Some("speak")
        );
        assert_eq!(
            bare_fn_name(
                "_RNvMs_Cs2I9osUIdZl7_3libINtB4_3GenNtNtCs8dnTdrJsiec_5alloc6string6StringE10gen_methodB4_"
            )
            .as_deref(),
            Some("gen_method")
        );
    }

    #[test]
    fn a_generic_instantiation_gives_the_function_not_its_type_argument() {
        assert_eq!(
            bare_fn_name(
                "_RINvCs2I9osUIdZl7_3lib10generic_fnNtNtCs8dnTdrJsiec_5alloc6string6StringEB2_"
            )
            .as_deref(),
            Some("generic_fn")
        );
        assert_eq!(
            bare_fn_name(
                "_RINvCs2I9osUIdZl7_3lib10generic_fnNtNtCsaLOjE9VYtxK_3std4path7PathBufEB2_"
            )
            .as_deref(),
            Some("generic_fn")
        );
    }

    #[test]
    fn v0_forms_the_sample_does_not_make_are_read_by_the_grammar() {
        let cases: &[(&str, &str)] = &[
            // An encoding version after `_R`, and a vendor suffix after the path.
            ("_R0NvCs1a2b_3lib3foo", "foo"),
            ("_RNvCs1a2b_3lib3foo.llvm.123456789", "foo"),
            // Nested closures, and a closure with a disambiguator.
            ("_RNCNCNvCs1a2b_3lib3foo00B2_", "foo"),
            ("_RNCNvCs1a2b_3lib3foos_0B2_", "foo"),
            // An identifier that starts with a digit, and a punycode one: raw, never matching.
            ("_RNvCs1a2b_3lib4_1abc", "1abc"),
            ("_RNvCs1a2b_3libu8caf_xyzw", "caf_xyzw"),
            // Constants and lifetimes among the generic arguments.
            ("_RINvCs1a2b_3lib3fooKin5_E", "foo"),
            ("_RINvCs1a2b_3lib3fooKb0_Kj1f_E", "foo"),
            ("_RINvCs1a2b_3lib3fooKpL_L0_E", "foo"),
            // A fn pointer and a dyn type in a method's self type.
            ("_RNvMCs1a2b_3libFUKChEDNtB2_5Shapep4ItemhEL_3foo", "foo"),
        ];
        for (sym, want) in cases {
            assert_eq!(bare_fn_name(sym).as_deref(), Some(*want), "{sym}");
        }
    }

    #[test]
    fn a_v0_symbol_it_cannot_read_keeps_the_whole_symbol_as_its_name() {
        // Never `None` and never a fragment: a name no source function has keeps the tests that
        // ran the function stale, where a dropped key would lose the link to it.
        let bad = [
            "_R",
            "_R0",
            "_RZ",
            // Cut short at every kind of place.
            "_RNvCs2I9osUIdZl7_3lib12closure_us",
            "_RNvCs2I9osUIdZl7_3lib",
            "_RNvCs2I9osUIdZl",
            "_RINvCs2I9osUIdZl7_3lib10generic_fnNtNtCs8dnTdrJsiec_5alloc6string6Strin",
            "_RINvCs2I9osUIdZl7_3lib10generic_fnNtNtCs8dnTdrJsiec_5alloc6string6String",
            "_RNvMCs2I9osUIdZl7_3libNtB2_3Foo",
            // Tops that name no function.
            "_RCs2I9osUIdZl7_3lib",
            "_RNtCs2I9osUIdZl7_3lib3Foo",
            "_RMCs2I9osUIdZl7_3libNtB2_3Foo",
            "_RNvCs2I9osUIdZl7_3lib0",
            // A type tag the grammar does not have.
            "_RINvCs2I9osUIdZl7_3lib3fooWEB2_",
            // A backref to itself, forward, to before `_R`, a cycle, and a bad number.
            "_RB_",
            "_RNvB9_3foo",
            "_RNvB_3foo",
            "_RNvNvB_3foo3bar",
            "_RNvBz!_3foo",
        ];
        for sym in bad {
            assert_eq!(bare_fn_name(sym).as_deref(), Some(sym), "{sym}");
        }
    }

    #[test]
    fn deep_nesting_is_read_to_a_limit_and_then_keeps_the_whole_symbol() {
        let nested = |n: usize| {
            format!(
                "_RINvCs1a2b_3lib3foo{}C3lib{}E",
                "I".repeat(n),
                "E".repeat(n)
            )
        };
        assert_eq!(bare_fn_name(&nested(20)).as_deref(), Some("foo"));
        let deep = nested(3000);
        assert_eq!(bare_fn_name(&deep), Some(deep));
    }

    #[test]
    fn an_export_gives_the_functions_with_a_count_in_any_rust_file_of_the_workspace() {
        let json = r#"{"data":[{"functions":[
            {"name":"_ZN1c1a3foo17h0123456789abcdefE","count":2,"filenames":["/w/crates/c/src/a.rs"]},
            {"name":"_ZN1c1a3bar17h0123456789abcdefE","count":0,"filenames":["/w/crates/c/src/a.rs"]},
            {"name":"_ZN1c1b3baz17h0123456789abcdefE","count":1,"filenames":["/w/crates/c/tests/b.rs"]},
            {"name":"_ZN1c1b3qux17h0123456789abcdefE","count":1,"filenames":["/w/target/debug/build/x/out.rs"]},
            {"name":"_ZN1c1b3out17h0123456789abcdefE","count":1,"filenames":["/home/u/.cargo/registry/src/dep.rs"]}]}]}"#;
        let (fns, files) = covered_functions(json, Path::new("/w")).unwrap();
        assert_eq!(
            fns,
            set(&["crates/c/src/a.rs::foo", "crates/c/tests/b.rs::baz"])
        );
        assert_eq!(files, set(&["crates/c/src/a.rs", "crates/c/tests/b.rs"]));
    }

    #[test]
    fn an_export_with_v0_names_gives_the_function_each_names() {
        let json = r#"{"data":[{"functions":[
            {"name":"_RNvXs0_Cs2I9osUIdZl7_3libNtB5_3FooNtB5_5Speak5speak","count":1,"filenames":["/w/crates/c/src/a.rs"]},
            {"name":"_RINvCs2I9osUIdZl7_3lib10generic_fnNtNtCs8dnTdrJsiec_5alloc6string6StringEB2_","count":3,"filenames":["/w/crates/c/src/a.rs"]},
            {"name":"_RNCNvCs2I9osUIdZl7_3lib12closure_user0B3_","count":1,"filenames":["/w/crates/c/src/b.rs"]},
            {"name":"_RNvCs2I9osUIdZl7_3lib4gone","count":0,"filenames":["/w/crates/c/src/b.rs"]},
            {"name":"_RNvCs2I9osUIdZl7_3lib12closure_us","count":1,"filenames":["/w/crates/c/src/b.rs"]}]}]}"#;
        let (fns, _) = covered_functions(json, Path::new("/w")).unwrap();
        assert_eq!(
            fns,
            set(&[
                "crates/c/src/a.rs::speak",
                "crates/c/src/a.rs::generic_fn",
                "crates/c/src/b.rs::closure_user",
                "crates/c/src/b.rs::_RNvCs2I9osUIdZl7_3lib12closure_us",
            ])
        );
    }

    /// An export as llvm-cov writes it: regions, more than one `data` entry, members nobody
    /// reads, and functions that never ran.
    const EXPORT: &str = r#"{"data":[
        {"files":[{"filename":"/w/src/a.rs","segments":[[1,2,3,true,true,false]]}],
         "functions":[
            {"branches":[],"count":2,"filenames":["/w/src/a.rs","/w/src/macro.rs"],
             "name":"_ZN1c1a3foo17h0123456789abcdefE","regions":[[1,1,3,2,2,0,0,0]]},
            {"count":0,"filenames":["/w/src/a.rs"],"name":"_ZN1c1a3bar17h0123456789abcdefE",
             "regions":[[4,1,6,2,0,0,0,0]]}],
         "totals":{"functions":{"count":2,"covered":1}}},
        {"functions":[
            {"count":7,"filenames":["/w/src/b.rs"],"name":"_ZN1c1b3baz17h0123456789abcdefE",
             "regions":[[1,1,2,2,7,0,0,0]]},
            {"count":0,"filenames":["/w/src/c.rs"],"name":"_ZN1c1c3qux17h0123456789abcdefE",
             "regions":[]}]}],
        "type":"llvm.coverage.json.export","version":"3.1.0"}"#;

    #[test]
    fn an_export_is_read_across_its_data_entries_and_a_broken_one_is_an_error() {
        let (fns, files) = covered_functions(EXPORT, Path::new("/w")).unwrap();
        assert_eq!(fns, set(&["src/a.rs::foo", "src/b.rs::baz"]));
        assert_eq!(files, set(&["src/a.rs", "src/b.rs"]));
        // Cut off anywhere, and anything that is not an export: never "ran nothing".
        for bad in [
            &EXPORT[..EXPORT.len() - 1],
            &EXPORT[..EXPORT.len() / 2],
            "",
            "{}",
            r#"{"data":[{}]}"#,
            "no export",
            "[]",
            r#"{"data":{}}"#,
            r#"{"data":[{"functions":{}}]}"#,
            r#"{"data":[{"functions":[]},{}]}"#,
            &format!("{EXPORT} x"),
        ] {
            assert!(covered_functions(bad, Path::new("/w")).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_export_that_fails_or_is_cut_off_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("export.json");
        std::fs::write(&file, EXPORT).unwrap();
        let run = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script, "sh"]).arg(&file);
            run_export(&mut c, Path::new("/w"), in_test_map)
        };
        assert_eq!(
            run(r#"cat "$1""#).unwrap().0,
            set(&["src/a.rs::foo", "src/b.rs::baz"])
        );
        // A whole export and a bad exit, a cut one and a good exit.
        assert!(run(r#"cat "$1"; exit 1"#).is_err());
        assert!(run(r#"head -c 100 "$1""#).is_err());
        assert!(run(r#"cat "$1"; echo x"#).is_err());
        // Refused at its first byte with much more to print than a pipe holds: it still ran to
        // its end.
        assert!(run(r#"echo x; head -c 1000000 /dev/zero && : > "$1.done""#).is_err());
        assert!(d.path().join("export.json.done").exists());
        // Much on stderr does not stop it, and the end of it is said.
        let e =
            run(r#"head -c 1000000 /dev/zero >&2; echo >&2; echo why >&2; exit 1"#).unwrap_err();
        assert!(e.ends_with("why") && e.len() < 8192, "{e}");
    }

    #[test]
    fn meminfo_gives_the_available_memory() {
        let t = "MemTotal:       16374512 kB\nMemFree:          210000 kB\nMemAvailable:    3145728 kB\n";
        assert_eq!(mem_available_mb(t), Some(3072));
        assert_eq!(mem_available_mb("MemTotal: 1 kB\n"), None);
        assert_eq!(mem_available_mb("MemAvailable: many kB\n"), None);
    }

    #[test]
    fn a_process_status_gives_its_name_and_resident_memory() {
        let t = "Name:\tllvm-cov\nUmask:\t0022\nVmPeak:\t 9999999 kB\nVmRSS:\t 2097152 kB\n";
        assert_eq!(status_rss(t), Some(("llvm-cov".to_string(), 2048)));
        // A kernel thread has no VmRSS.
        assert_eq!(status_rss("Name:\tkworker\nThreads:\t1\n"), None);
    }

    #[test]
    fn low_room_is_said_on_falling_under_the_mark_and_again_only_when_it_has_halved() {
        let mut last = None;
        // What is left, and whether that is said.
        for (left, said) in [
            (8000, false),
            (LOW_ROOM_MB, false),
            (3000, true),
            (2999, false),
            (1501, false),
            (1500, true),
            (LOW_ROOM_MB + 1, false),
            (2900, false),
            (ROOM_BACK_MB, false),
            (2900, true),
            (0, true),
            (0, false),
        ] {
            let (warn, keep) = low_room(left, last);
            assert_eq!(warn, said, "{left} after {last:?}");
            last = keep;
        }
    }

    #[test]
    fn the_list_gives_every_test_of_a_binary() {
        let l = "a::t1: test\na::b::t2: test\ntop_level: test\nbench_x: benchmark\n3 tests, 1 benchmark\n";
        assert_eq!(tests_listed(l), vec!["a::t1", "a::b::t2", "top_level"]);
    }

    #[test]
    fn the_build_output_gives_the_test_executables_of_each_package() {
        let json = r#"{"reason":"compiler-artifact","manifest_path":"/w/crates/c/Cargo.toml","target":{"name":"c","kind":["lib"]},"profile":{"test":true},"executable":"/t/deps/c-1"}
{"reason":"compiler-artifact","manifest_path":"/w/crates/c/Cargo.toml","target":{"name":"cd","kind":["bin"]},"profile":{"test":false},"executable":"/t/cd"}
{"reason":"compiler-artifact","manifest_path":"/w/crates/c/Cargo.toml","target":{"name":"c","kind":["lib"]},"profile":{"test":false},"executable":null}
{"reason":"build-finished","success":true}"#;
        let e = executables(json);
        assert_eq!(e.len(), 2);
        assert_eq!(
            (e[0].manifest_dir.as_str(), e[0].kind.as_str(), e[0].is_test),
            ("/w/crates/c", "lib", true)
        );
        assert_eq!(e[1].path, "/t/cd");
    }

    // ---- #1618: back-off and alert (nothing is timed) ----

    #[test]
    fn progress_lines_name_done_total_and_seconds() {
        let tests: Vec<String> = (0..30).map(|i| format!("c/it/m::t{i}")).collect();
        let lines = std::sync::Mutex::new(Vec::new());
        collect(
            &tests,
            3,
            &|| true,
            &|l| lines.lock().unwrap().push(l.to_string()),
            &|_, _| Ok(Ran::default()),
        );
        let l = lines.lock().unwrap();
        assert!(l.iter().any(|x| x.starts_with("25/30 tests, ")), "{l:?}");
        assert!(l.last().unwrap().starts_with("30/30 tests measured, "));
    }

    #[test]
    fn a_failed_run_is_not_restarted_at_once_and_none_starts_while_one_is_out() {
        let mut s = RunState::default();
        assert!(s.may_start(1000).is_ok());
        s.started(1000);
        assert!(s.may_start(1001).is_err(), "one is out");
        // A run lost for good (past its limit and margin) does not block for ever.
        assert!(s.may_start(1000 + REMOTE_LIMIT.as_secs() + 601).is_ok());
        s.ended(2000, Err("timed out".into()));
        assert_eq!(s.out_since, 0);
        assert!(s.may_start(2001).unwrap_err().starts_with("backing off"));
        assert!(s.may_start(2000 + 3600).is_ok());
        s.ended(9000, Err("timed out".into()));
        assert!(s.may_start(9000 + 3600).is_err(), "the wait doubles");
        assert!(s.may_start(9000 + 7200).is_ok());
        for _ in 0..10 {
            s.ended(9000, Err("x".into()));
        }
        assert_eq!(s.backoff_secs(), 24 * 3600);
        // A success clears it, and the state survives the file.
        let mut t = s.clone();
        assert_eq!(RunState::decode(&t.encode()), t);
        t.ended(10_000, Ok(()));
        assert!(t.may_start(10_001).is_ok());
    }

    #[test]
    fn repeated_failures_raise_an_alert_that_says_how_old_the_map_is() {
        let mut s = RunState::default();
        for i in 0..(ALERT_AFTER - 1) {
            s.ended(
                1000 + u64::from(i),
                Err("timed out after 118 minutes".into()),
            );
            assert_eq!(s.alert("mason", Some(0), 2000), None);
        }
        s.ended(
            1002,
            Err("timed out after 118 minutes (0 of 9 shards kept)".into()),
        );
        let t = s.alert("mason", Some(1), 1 + 3 * 86_400).unwrap();
        assert!(
            t.contains("2 times in a row")
                && t.contains("timed out after 118")
                && t.contains("0 of 9 shards kept"),
            "{t}"
        );
        assert!(t.contains("72h"), "{t}");
        assert!(s
            .alert("mason", None, 1002)
            .unwrap()
            .contains("no map on disk"));
        s.ended(1003, Ok(()));
        assert_eq!(s.alert("mason", None, 1003), None);
    }

    #[test]
    fn only_the_self_project_has_a_map() {
        let own = crate::config::parse_project(
            "mason",
            "path = \"/tmp/m\"\nbase = \"develop\"\ntest = \"true\"\n[self]\n",
        )
        .unwrap();
        let other = crate::config::parse_project(
            "trd",
            "path = \"/tmp/t\"\nbase = \"main\"\ntest = \"true\"\n",
        )
        .unwrap();
        assert!(maps_project(&own));
        assert!(!maps_project(&other));
    }

    #[test]
    fn old_failures_are_cleared_once() {
        let d = tempfile::tempdir().unwrap();
        let mut s = RunState::default();
        for _ in 0..3 {
            s.ended(5, Err("x".into()));
        }
        save_state(d.path(), &s);
        clear_foreign_failures(d.path());
        assert_eq!(load_state(d.path()), RunState::default());
        note(d.path(), &Made::Failed("own".into()));
        clear_foreign_failures(d.path());
        assert_eq!(load_state(d.path()).failures, 1, "cleared only once");
    }

    #[test]
    fn the_alert_names_the_project_and_the_log_tail() {
        let out = "a\n\nb\nc\nd\ne\nerror: could not find `Cargo.toml` in /x/trd-slot-1\n";
        let t = log_tail(out, 5);
        assert!(
            t.starts_with(": b | c | d | e | error: could not find"),
            "{t}"
        );
        assert_eq!(log_tail("", 5), "");
        let mut s = RunState::default();
        for _ in 0..ALERT_AFTER {
            s.ended(1, Err(format!("the covmap run exited 101{t}")));
        }
        let a = s.alert("mason", Some(0), 10).unwrap();
        assert!(
            a.contains("project mason") && a.contains("could not find `Cargo.toml`"),
            "{a}"
        );
    }

    #[test]
    fn state_is_kept_in_a_file() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load_state(d.path()), RunState::default());
        let mut s = RunState::default();
        s.started(7);
        save_state(d.path(), &s);
        assert_eq!(load_state(d.path()).out_since, 7);
        note(d.path(), &Made::Failed("boom".into()));
        let s = load_state(d.path());
        assert_eq!(
            (s.failures, s.out_since, s.last_error.as_str()),
            (1, 0, "boom")
        );
        note(d.path(), &Made::Partial);
        assert_eq!(load_state(d.path()).failures, 0);
    }

    #[test]
    fn a_run_lost_with_its_daemon_no_longer_holds_the_next_one() {
        let d = tempfile::tempdir().unwrap();
        let out = |at| {
            let mut s = RunState::default();
            s.started(at);
            save_state(d.path(), &s);
        };
        // Made on this machine: it ended with its daemon.
        out(1000);
        assert!(load_state(d.path()).may_start(1300).is_err());
        assert!(forget_lost_run(d.path(), 1000));
        let s = load_state(d.path());
        assert_eq!((s.out_since, s.failures), (0, 0), "lost, not failed");
        assert!(s.may_start(1300).is_ok());
        assert!(!forget_lost_run(d.path(), 0), "nothing was left");
        // Started by this daemon since: kept.
        out(1200);
        assert!(!forget_lost_run(d.path(), 1000));
        assert_eq!(load_state(d.path()).out_since, 1200);
        // On GitHub: it goes on without the daemon and is adopted.
        let remote = d.path().join("remote");
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::write(
            remote.join("covmap-abc.remote"),
            "sha=abc\nref=mason/run/p/abc\nrun_id=42\ndispatched=1\n",
        )
        .unwrap();
        assert!(!forget_lost_run(d.path(), 1200));
        assert_eq!(load_state(d.path()).out_since, 1200);
    }

    #[test]
    fn the_runs_command_carries_the_commit_and_the_results_are_one_file_per_shard() {
        let want = Want {
            old: None,
            tip: "0123456789abcdef0123",
            changed_src: true,
            now_secs: 1,
            forced: false,
            shards: 4,
        };
        let spec = covmap_spec(
            &want,
            "p",
            std::time::Duration::from_secs(60),
            "ubuntu-latest",
        );
        assert_eq!(spec.results_file.as_deref(), Some(RESULTS_GLOB));
        assert_eq!((spec.shards, spec.shard_lists.len()), (4, 4));
        assert!(
            spec.keep_delivered,
            "a lost shard does not lose the delivered ones"
        );
        assert_eq!(results_name(3), "covmap-shard-3.kv");
        // A node runs the whole of it.
        let node = covmap_spec(&want, "p", std::time::Duration::from_secs(60), "node");
        assert_eq!(node.shards, 0);
        assert_eq!(spec.command, REMOTE_COMMAND);
    }

    #[test]
    fn the_shard_files_in_a_checkout_are_found_and_put_together() {
        let d = tempfile::tempdir().unwrap();
        let mut a = map();
        a.pending.clear();
        let mut b = CoverageMap {
            commit: a.commit.clone(),
            made_at: 100,
            version: FORMAT,
            ..Default::default()
        };
        b.insert_test(
            "c/it",
            "z::t",
            &set(&["crates/c/src/a.rs::run"]),
            &BTreeSet::new(),
        );
        std::fs::write(d.path().join(results_name(1)), a.encode()).unwrap();
        std::fs::write(d.path().join(results_name(2)), b.encode()).unwrap();
        std::fs::write(d.path().join("other.kv"), "x").unwrap();
        assert_eq!(result_files(d.path()).len(), 2);
        let done = crate::remote::Outcome::Done(crate::remote::Finished {
            code: 0,
            signal: 0,
            output: String::new(),
            timed_out: false,
            stop: None,
            ran_ms: None,
            phase: None,
            run_s: None,
            timeout_min: None,
            platform: None,
            ran_on: String::new(),
            parts: vec![],
            missing: vec![],
        });
        let m = read_map(done, d.path(), "abc1234def", 2).unwrap();
        assert_eq!(m.test_count(), 3);
        // A shard of another commit is refused.
        let bad = crate::remote::Outcome::Done(crate::remote::Finished {
            code: 0,
            signal: 0,
            output: String::new(),
            timed_out: false,
            stop: None,
            ran_ms: None,
            phase: None,
            run_s: None,
            timeout_min: None,
            platform: None,
            ran_on: String::new(),
            parts: vec![],
            missing: vec![],
        });
        assert!(read_map(bad, d.path(), "other", 2)
            .unwrap_err()
            .contains("not of"));
        clear_results(d.path());
        assert!(result_files(d.path()).is_empty());
    }
    fn finished(code: i32, timed_out: bool) -> crate::remote::Outcome {
        crate::remote::Outcome::Done(crate::remote::Finished {
            code,
            signal: if timed_out { 9 } else { 0 },
            output: String::new(),
            timed_out,
            stop: None,
            ran_ms: None,
            phase: None,
            run_s: None,
            timeout_min: None,
            platform: None,
            ran_on: String::new(),
            parts: vec![],
            missing: vec![],
        })
    }

    fn shard_map(test: &str) -> CoverageMap {
        let mut m = CoverageMap {
            commit: "abc1234def".into(),
            made_at: 100,
            version: FORMAT,
            ..Default::default()
        };
        m.insert_test(
            "c/it",
            test,
            &set(&["crates/c/src/a.rs::run"]),
            &BTreeSet::new(),
        );
        m
    }

    #[test]
    fn a_run_cut_at_its_limit_keeps_the_shards_that_finished() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(results_name(1)), shard_map("m::a").encode()).unwrap();
        std::fs::write(d.path().join(results_name(2)), shard_map("m::b").encode()).unwrap();
        let m = read_map(finished(-1, true), d.path(), "abc1234def", 9).unwrap();
        assert_eq!(m.test_count(), 2);
        // One valid file and one corrupt one: the valid one stays.
        std::fs::write(d.path().join(results_name(2)), "not a map").unwrap();
        let m = read_map(finished(-1, true), d.path(), "abc1234def", 9).unwrap();
        assert_eq!(m.test_count(), 1);
        // None readable: an error that says so.
        std::fs::write(d.path().join(results_name(1)), "also not").unwrap();
        let e = read_map(finished(-1, true), d.path(), "abc1234def", 9).unwrap_err();
        assert!(e.contains("0 of 9 shards kept"), "{e}");
        clear_results(d.path());
        let e = read_map(finished(-1, true), d.path(), "abc1234def", 9).unwrap_err();
        assert!(e.contains("exited -1") && e.contains("0 of 9"), "{e}");
    }

    #[test]
    fn a_run_that_exited_non_zero_keeps_the_shard_files_it_left() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(results_name(1)), shard_map("m::a").encode()).unwrap();
        let m = read_map(finished(1, false), d.path(), "abc1234def", 1).unwrap();
        assert_eq!(m.test_count(), 1);
        let stopped = crate::remote::Outcome::Stopped(crate::remote::StopWhy::Gone);
        assert_eq!(
            read_map(stopped, d.path(), "abc1234def", 1).unwrap_err(),
            "stopped"
        );
    }

    #[test]
    fn a_completed_run_with_some_shard_artifacts_is_read_as_a_partial_map_before_release() {
        let d = tempfile::tempdir().unwrap();
        // 7 of 10 shards uploaded; the other 3 jobs failed.
        for k in 1..=7u32 {
            std::fs::write(
                d.path().join(results_name(k)),
                shard_map(&format!("m::t{k}")).encode(),
            )
            .unwrap();
        }
        let m = read_map(finished(1, false), d.path(), "abc1234def", 10).unwrap();
        assert_eq!(m.test_count(), 7);
        let dir = tempfile::tempdir().unwrap();
        let mut s = RunState::default();
        for i in 0..4 {
            s.ended(i, Err("run ended without a result artifact".into()));
        }
        save_state(dir.path(), &s);
        assert_eq!(load_state(dir.path()).failures, 4);
        note(dir.path(), &Made::Partial);
        let after = load_state(dir.path());
        assert_eq!(after.failures, 0);
        assert!(after.last_error.is_empty());
    }

    #[test]
    fn a_run_released_without_a_map_counts_one_failure_with_its_reason() {
        let d = tempfile::tempdir().unwrap();
        let e = read_map(finished(1, false), d.path(), "abc1234def", 10).unwrap_err();
        assert!(e.contains("left no covmap-shard-*.kv"), "{e}");
        let dir = tempfile::tempdir().unwrap();
        note(dir.path(), &Made::Failed(e.clone()));
        let st = load_state(dir.path());
        assert_eq!(st.failures, 1);
        assert_eq!(st.last_error, e);
        assert_eq!(st.out_since, 0);
    }

    #[test]
    fn two_failures_alert_and_a_partial_map_clears_them() {
        let mut s = RunState::default();
        s.ended(10, Err("x (0 of 9 shards kept)".into()));
        assert_eq!(s.alert("mason", Some(0), 20), None);
        s.ended(11, Err("y (0 of 9 shards kept)".into()));
        let t = s.alert("mason", Some(0), 20).unwrap();
        assert!(t.contains("y (0 of 9 shards kept)"), "{t}");
        let dir = tempfile::tempdir().unwrap();
        save_state(dir.path(), &s);
        note(dir.path(), &Made::Partial);
        let after = load_state(dir.path());
        assert_eq!(after.failures, 0);
        assert_eq!(after.alert("mason", Some(0), 20), None);
    }

    #[test]
    fn a_map_of_any_age_loads_and_still_raises_the_stale_alert() {
        let d = tempfile::tempdir().unwrap();
        let mut m = shard_map("m::a");
        m.made_at = 1_000_000;
        std::fs::write(file_in(d.path()), m.encode()).unwrap();
        let now = m.made_at + 30 * 24 * 3600;
        let got = load_from(d.path(), now).unwrap();
        assert_eq!(got.test_count(), 1);
        assert!(stale_alert(now - got.made_at, 1328, 300).is_some());
    }

    #[test]
    fn the_exit_runner_budget_tests_are_not_measured() {
        assert!(not_measured("mason-daemon/exit_runner_budget/a_test"));
        assert!(!not_measured("mason-daemon/it/exit_runner_budget::x"));
        assert!(!not_measured("mason-daemon/lib/covmap::tests::a"));
    }
}
