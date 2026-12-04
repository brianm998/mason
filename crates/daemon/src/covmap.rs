// SPDX-License-Identifier: GPL-3.0-or-later

//! A run-time coverage map of a directory integration target (#656, decision 0721).
//!
//! `affected.rs` can only guess, from the words in a module's source, which modules of the
//! daemon's `it` executable a change reaches: every module can spawn `masond`. This records
//! what each module really ran. A job builds the package with `-C instrument-coverage`, runs
//! the target one module at a time with every child process writing profiles to that module's
//! own directory, and keeps module -> the `src` files with a covered line, with the commit it
//! was made on. Selection uses the map where it can and falls back to the name scan.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// A map older than this is not used (seconds).
pub const MAX_AGE_SECS: u64 = 7 * 24 * 3600;

/// Where the daemon keeps the map file, set once at start. `None`: no map is ever used.
static DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

pub fn file_in(dir: &Path) -> PathBuf {
    dir.join("covmap.kv")
}

/// The map file's usable contents now: present, readable and not older than [`MAX_AGE_SECS`].
pub fn load_fresh(now_secs: u64) -> Option<CoverageMap> {
    let text = std::fs::read_to_string(file_in(DIR.get()?)).ok()?;
    let m = CoverageMap::decode(&text)?;
    (now_secs.saturating_sub(m.made_at) <= MAX_AGE_SECS).then_some(m)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverageMap {
    /// The commit the map was made on.
    pub commit: String,
    /// Unix seconds.
    pub made_at: u64,
    /// The target's root file (`crates/daemon/tests/it/main.rs`).
    pub target: String,
    /// A hash of that root file's text: the module list changed when it differs.
    pub main_hash: u64,
    /// Module name -> workspace-relative `src` files with any covered line.
    pub modules: BTreeMap<String, BTreeSet<String>>,
    /// Module name -> [`hash_text`] of the module's own source text when the map was made. A
    /// module whose text still hashes so keeps its entries; a new or changed one runs whole.
    /// Empty for a map made before #1585: then `main_hash` decides for the whole target.
    pub mod_hashes: BTreeMap<String, u64>,
    /// Full test name (`module::test`) -> the functions it ran, as `path::fn` keys
    /// ([`fn_key`]). Empty for a map made before #1585.
    pub tests: BTreeMap<String, BTreeSet<String>>,
    /// Module name -> text hash, for modules a stopped run did not finish (#1618). They have no
    /// entry in `modules`, `mod_hashes` or `tests`, so selection runs them whole; the hash lets a
    /// later pass carry the module over from an older map when nothing it ran has changed.
    pub pending: BTreeMap<String, u64>,
}

/// FNV-1a, enough to see a changed `main.rs`. Trailing whitespace is left out: the daemon reads
/// the file through `git show`, whose output `git::run` trims, while the job that makes the map
/// reads it from disk. Hashing both as they came made every map from GitHub "not the one the
/// daemon saw".
pub fn hash_text(t: &str) -> u64 {
    t.trim_end().bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

impl CoverageMap {
    pub fn encode(&self) -> String {
        let mut s = format!(
            "commit={}\nmade_at={}\ntarget={}\nmain_hash={}\n",
            self.commit, self.made_at, self.target, self.main_hash
        );
        for (m, files) in &self.modules {
            let f: Vec<&str> = files.iter().map(String::as_str).collect();
            s.push_str(&format!("mod {m} {}\n", f.join(" ")));
        }
        for (m, h) in &self.mod_hashes {
            s.push_str(&format!("hash {m} {h}\n"));
        }
        for (t, fns) in &self.tests {
            let f: Vec<&str> = fns.iter().map(String::as_str).collect();
            s.push_str(&format!("test {t} {}\n", f.join(" ")));
        }
        for (m, h) in &self.pending {
            s.push_str(&format!("pending {m} {h}\n"));
        }
        s
    }

    pub fn decode(text: &str) -> Option<CoverageMap> {
        let mut m = CoverageMap::default();
        let mut seen = 0;
        for line in text.lines() {
            if let Some(r) = line.strip_prefix("mod ") {
                let mut w = r.split_whitespace();
                let name = w.next()?.to_string();
                m.modules.insert(name, w.map(String::from).collect());
            } else if let Some(r) = line.strip_prefix("hash ") {
                let mut w = r.split_whitespace();
                let name = w.next()?.to_string();
                m.mod_hashes.insert(name, w.next()?.parse().ok()?);
            } else if let Some(r) = line.strip_prefix("pending ") {
                let mut w = r.split_whitespace();
                let name = w.next()?.to_string();
                m.pending.insert(name, w.next()?.parse().ok()?);
            } else if let Some(r) = line.strip_prefix("test ") {
                let mut w = r.split_whitespace();
                let name = w.next()?.to_string();
                m.tests.insert(name, w.map(String::from).collect());
            } else if let Some((k, v)) = line.split_once('=') {
                match k {
                    "commit" => m.commit = v.into(),
                    "made_at" => m.made_at = v.parse().ok()?,
                    "target" => m.target = v.into(),
                    "main_hash" => m.main_hash = v.parse().ok()?,
                    _ => continue,
                }
                seen += 1;
            }
        }
        (seen >= 4 && !m.commit.is_empty()).then_some(m)
    }

    /// The modules whose covered set holds `file`.
    pub fn modules_of<'a>(&'a self, file: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.modules
            .iter()
            .filter(move |(_, f)| f.contains(file))
            .map(|(m, _)| m.as_str())
    }

    /// Does the map's entry for module `m` (text `text` now) still stand? With per-module hashes
    /// the module's own text decides; a map without them lists the module or does not.
    pub fn module_fits(&self, m: &str, text: &str) -> bool {
        if self.mod_hashes.is_empty() {
            self.modules.contains_key(m)
        } else {
            self.mod_hashes.get(m) == Some(&hash_text(text))
        }
    }

    /// Did a run stop before every module was measured?
    pub fn partial(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Does the map hold per-test function sets?
    pub fn has_tests(&self) -> bool {
        !self.tests.is_empty()
    }

    /// Does any test's function set name `key` (see [`fn_key`])?
    pub fn knows_fn(&self, key: &str) -> bool {
        self.tests.values().any(|f| f.contains(key))
    }

    /// The tests of module `m` (`m::...`) whose function set holds any of `keys`.
    pub fn tests_running<'a>(
        &'a self,
        m: &'a str,
        keys: &'a BTreeSet<String>,
    ) -> impl Iterator<Item = &'a str> + 'a {
        let prefix = format!("{m}::");
        self.tests
            .iter()
            .filter(move |(t, f)| t.starts_with(&prefix) && keys.iter().any(|k| f.contains(k)))
            .map(|(t, _)| t.as_str())
    }

    /// How many tests the map holds for module `m`.
    pub fn tests_in(&self, m: &str) -> usize {
        let prefix = format!("{m}::");
        self.tests.keys().filter(|t| t.starts_with(&prefix)).count()
    }

    /// Does any module's set name `file`?
    pub fn knows(&self, file: &str) -> bool {
        self.modules.values().any(|f| f.contains(file))
    }
}

/// The files of an lcov report with at least one line run, as paths under `root`, keeping only
/// `crates/<name>/src/...` ones.
pub fn lcov_files(lcov: &str, root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cur: Option<String> = None;
    let mut hit = false;
    let mut flush = |cur: &mut Option<String>, hit: &mut bool| {
        if let (Some(f), true) = (cur.take(), *hit) {
            out.insert(f);
        }
        *hit = false;
    };
    for line in lcov.lines() {
        if let Some(f) = line.strip_prefix("SF:") {
            flush(&mut cur, &mut hit);
            cur = Path::new(f)
                .strip_prefix(root)
                .ok()
                .map(|r| r.to_string_lossy().into_owned())
                .filter(|r| {
                    r.strip_prefix("crates/")
                        .is_some_and(|x| x.contains("/src/"))
                });
        } else if let Some(r) = line.strip_prefix("DA:") {
            if r.split(',').nth(1).and_then(|c| c.parse::<u64>().ok()) > Some(0) {
                hit = true;
            }
        } else if line == "end_of_record" {
            flush(&mut cur, &mut hit);
        }
    }
    flush(&mut cur, &mut hit);
    out
}

/// The key a function has in the map: its file and its bare name. Two functions of a file with
/// one name share a key, which only widens a selection.
pub fn fn_key(file: &str, name: &str) -> String {
    format!("{file}::{name}")
}

/// The bare function name in a mangled symbol (legacy `_ZN..E` or v0 `_R..`): the last
/// length-prefixed identifier that is not the hash or a closure marker. `None` if there is none.
pub fn bare_fn_name(sym: &str) -> Option<String> {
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
    } else if sym.starts_with("_R") {
        i = 2;
        while i < b.len() {
            if b[i].is_ascii_digit() {
                let mut n = 0usize;
                while i < b.len() && b[i].is_ascii_digit() {
                    n = n * 10 + (b[i] - b'0') as usize;
                    i += 1;
                }
                if b.get(i) == Some(&b'_') {
                    i += 1;
                }
                match sym.get(i..i + n) {
                    Some(id) => idents.push(id.to_string()),
                    None => break,
                }
                i += n;
            } else if b[i] == b's' {
                // A disambiguator: `s<base62>_`.
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_alphanumeric() {
                    j += 1;
                }
                i = if b.get(j) == Some(&b'_') {
                    j + 1
                } else {
                    i + 1
                };
            } else {
                i += 1;
            }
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

/// What one `llvm-cov export` (JSON) says a run executed: the `path::fn` keys of every function
/// with a nonzero count in a `crates/<name>/src/` file under `root`, and those files.
pub fn covered_functions(json: &str, root: &Path) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut fns = BTreeSet::new();
    let mut files = BTreeSet::new();
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return (fns, files);
    };
    for d in v["data"].as_array().into_iter().flatten() {
        for f in d["functions"].as_array().into_iter().flatten() {
            if f["count"].as_u64().unwrap_or(0) == 0 {
                continue;
            }
            let Some(file) = f["filenames"][0]
                .as_str()
                .and_then(|p| Path::new(p).strip_prefix(root).ok())
                .map(|r| r.to_string_lossy().into_owned())
                .filter(|r| {
                    r.strip_prefix("crates/")
                        .is_some_and(|x| x.contains("/src/"))
                })
            else {
                continue;
            };
            files.insert(file.clone());
            if let Some(n) = f["name"].as_str().and_then(bare_fn_name) {
                fns.insert(fn_key(&file, &n));
            }
        }
    }
    (fns, files)
}

/// Full test names from `<test exe> --list` output (`mod::test_name: test`), modules only.
pub fn tests_listed(list: &str) -> Vec<String> {
    list.lines()
        .filter_map(|l| l.strip_suffix(": test"))
        .filter(|l| l.contains("::"))
        .map(String::from)
        .collect()
}

/// Module names from `<test exe> --list` output (`mod::test_name: test`).
pub fn modules_listed(list: &str) -> BTreeSet<String> {
    list.lines()
        .filter_map(|l| l.strip_suffix(": test"))
        .filter_map(|l| l.split_once("::").map(|(m, _)| m.to_string()))
        .collect()
}

/// Paths of the executables in `cargo ... --message-format=json` output.
pub fn executables(json_lines: &str) -> Vec<(String, String, bool)> {
    json_lines
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["reason"] == "compiler-artifact")
        .filter_map(|v| {
            let exe = v["executable"].as_str()?.to_string();
            let name = v["target"]["name"].as_str()?.to_string();
            Some((name, exe, v["profile"]["test"].as_bool().unwrap_or(false)))
        })
        .collect()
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
    /// The package directory the tests run in, relative to `wt` (`crates/daemon`).
    pub pkg_dir: &'a str,
    pub package: &'a str,
    pub test: &'a str,
    /// The target's root file, relative to `wt`.
    pub main_rs: &'a str,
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
    /// An older map and the files changed since its commit: a module it measured whose text and
    /// covered files are unchanged is carried over, not run again.
    pub prior: Option<&'a CoverageMap>,
    pub changed: &'a BTreeSet<String>,
    /// Progress lines ("120/950 tests, 300 s").
    pub say: &'a (dyn Fn(&str) + Sync),
}

#[derive(Debug, PartialEq, Eq)]
pub enum JobError {
    /// The `llvm-tools` component is missing: selection stays on the name scan.
    NoLlvmTools,
    Failed(String),
}

fn sh(c: &mut Command, what: &str) -> Result<std::process::Output, JobError> {
    c.output()
        .map_err(|e| JobError::Failed(format!("{what}: {e}")))
}

/// What one test ran: the functions, and the `src` files holding them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ran {
    pub fns: BTreeSet<String>,
    pub files: BTreeSet<String>,
}

/// Run `one` for every test on `workers` threads, until all are done, `go_on` says stop, or all
/// that remain fail. A test whose `one` fails is left out (its module stays unmeasured) and the
/// first reason is kept. `say` gets a progress line every few tests and at the end.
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
    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| loop {
                if !go_on() {
                    return;
                }
                let n = next.fetch_add(1, Ordering::SeqCst);
                let Some(t) = tests.get(n) else { return };
                let r = one(n, t);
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
                        "{done}/{} tests, {} s",
                        tests.len(),
                        started.elapsed().as_secs()
                    ));
                }
            });
        }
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

/// Carry module `m` over from `prior` into `map` when its text hash is `hash` there too and none
/// of the `src` files it covered changed since. Gives whether it did.
pub fn carry(
    map: &mut CoverageMap,
    prior: &CoverageMap,
    changed: &BTreeSet<String>,
    m: &str,
    hash: u64,
) -> bool {
    let fits = prior.mod_hashes.get(m) == Some(&hash);
    let files = prior.modules.get(m);
    let (true, Some(files)) = (fits, files) else {
        return false;
    };
    if files.iter().any(|f| changed.contains(f)) {
        return false;
    }
    let prefix = format!("{m}::");
    map.modules.insert(m.to_string(), files.clone());
    map.mod_hashes.insert(m.to_string(), hash);
    map.pending.remove(m);
    for (t, f) in prior.tests.iter().filter(|(t, _)| t.starts_with(&prefix)) {
        map.tests.insert(t.clone(), f.clone());
    }
    true
}

/// Fill a (possibly partial) map's unmeasured modules from `prior` where [`carry`] allows.
pub fn merge_prior(map: &mut CoverageMap, prior: &CoverageMap, changed: &BTreeSet<String>) {
    let pending: Vec<(String, u64)> = map.pending.iter().map(|(m, h)| (m.clone(), *h)).collect();
    for (m, h) in pending {
        carry(map, prior, changed, &m, h);
    }
}

/// Put the measured tests into `map`: a module whose tests all finished gets its entry; any
/// other is `pending` with its text hash (kept out of `mod_hashes`, so selection runs it whole).
pub fn assemble(
    map: &mut CoverageMap,
    tests: &[String],
    done: &BTreeMap<String, Ran>,
    hashes: &BTreeMap<String, u64>,
) {
    let mut by_mod: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    for t in tests {
        by_mod
            .entry(t.split("::").next().unwrap_or(t))
            .or_default()
            .push(t);
    }
    for (m, ts) in by_mod {
        if map.modules.contains_key(m) {
            continue; // carried over
        }
        if ts.iter().all(|t| done.contains_key(*t)) {
            let entry = map.modules.entry(m.to_string()).or_default();
            for t in ts {
                let r = &done[t];
                entry.extend(r.files.iter().cloned());
                map.tests.insert(t.clone(), r.fns.clone());
            }
            if let Some(h) = hashes.get(m) {
                map.mod_hashes.insert(m.to_string(), *h);
            }
        } else if let Some(h) = hashes.get(m) {
            map.pending.insert(m.to_string(), *h);
        } else {
            map.pending.insert(m.to_string(), 0);
        }
    }
    for (m, h) in hashes {
        if !map.modules.contains_key(m) && !map.pending.contains_key(m) {
            map.mod_hashes.insert(m.clone(), *h);
        }
    }
}

/// Build with coverage and run the target's tests, several at once and each alone; merge each
/// test's profiles and read the functions it ran. Stops early (`go_on`) with a partial map.
pub fn run_job(j: &Job) -> Result<CoverageMap, JobError> {
    let (profdata, cov) = llvm_tools().ok_or(JobError::NoLlvmTools)?;
    // The profiles carry the paths the compiler saw: use the canonical root throughout.
    let root = std::fs::canonicalize(j.wt).map_err(|e| JobError::Failed(e.to_string()))?;
    let flags = "-C instrument-coverage";
    let built = sh(
        Command::new("cargo")
            .args(["test", "-p", j.package, "--test", j.test, "--no-run"])
            .arg("--message-format=json")
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", j.target_dir)
            .env("RUSTFLAGS", flags),
        "cargo build",
    )?;
    if !built.status.success() {
        return Err(JobError::Failed("the coverage build failed".into()));
    }
    let exes = executables(&String::from_utf8_lossy(&built.stdout));
    let test_exe = exes
        .iter()
        .find(|(n, _, t)| n == j.test && *t)
        .map(|(_, e, _)| e.clone())
        .ok_or_else(|| JobError::Failed("no test executable in the build output".into()))?;
    let listed = sh(Command::new(&test_exe).arg("--list"), "list")?;
    let all_tests = tests_listed(&String::from_utf8_lossy(&listed.stdout));
    let files: Vec<String> = sh(
        Command::new("git").args(["ls-files"]).current_dir(&root),
        "git ls-files",
    )
    .map(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(String::from)
            .collect()
    })
    .unwrap_or_default();
    let target = crate::affected::TestTarget {
        name: j.test.to_string(),
        src: j.main_rs.to_string(),
    };
    let texts = crate::affected::module_texts(&target, &files, &|p| {
        std::fs::read_to_string(root.join(p)).ok()
    });
    let hashes: BTreeMap<String, u64> = texts
        .iter()
        .map(|(m, t)| (m.clone(), hash_text(t)))
        .collect();
    let mut map = CoverageMap {
        commit: j.commit.to_string(),
        made_at: j.now_secs,
        target: j.main_rs.to_string(),
        main_hash: hash_text(&std::fs::read_to_string(j.wt.join(j.main_rs)).unwrap_or_default()),
        ..Default::default()
    };
    // Modules the prior map still answers for are not run again.
    let mut tests = Vec::new();
    for t in all_tests {
        let m = t.split("::").next().unwrap_or(&t).to_string();
        let reused = map.modules.contains_key(&m)
            || match (j.prior, hashes.get(&m)) {
                (Some(p), Some(h)) => carry(&mut map, p, j.changed, &m, *h),
                _ => false,
            };
        if !reused {
            tests.push(t);
        }
    }
    (j.say)(&format!(
        "{} tests to run, {} modules carried over",
        tests.len(),
        map.modules.len()
    ));
    let one = |n: usize, t: &str| -> Result<Ran, String> {
        let dir = j.work_dir.join(format!("t{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // The run's own status does not matter: a red test still leaves its profile.
        Command::new(&test_exe)
            .args([t, "--exact"])
            .current_dir(root.join(j.pkg_dir))
            .env("LLVM_PROFILE_FILE", dir.join("p-%p-%m.profraw"))
            .output()
            .map_err(|e| format!("run: {e}"))?;
        let raws: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "profraw"))
            .collect();
        if raws.is_empty() {
            return Ok(Ran::default());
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
            .arg(&test_exe);
        for (_, e, _) in exes.iter().filter(|(_, e, _)| *e != test_exe) {
            c.arg(format!("-object={e}"));
        }
        let out = c.output().map_err(|e| format!("llvm-cov: {e}"))?;
        // The profiles are large: keep none past their test.
        let _ = std::fs::remove_dir_all(&dir);
        if !out.status.success() {
            return Err("llvm-cov export failed".into());
        }
        let (fns, files) = covered_functions(&String::from_utf8_lossy(&out.stdout), &root);
        Ok(Ran { fns, files })
    };
    let (done, err) = collect(&tests, j.workers, j.go_on, j.say, &one);
    if done.is_empty() && !tests.is_empty() {
        return Err(JobError::Failed(
            err.unwrap_or_else(|| "stopped before any test finished".into()),
        ));
    }
    assemble(&mut map, &tests, &done, &hashes);
    Ok(map)
}

/// Is a new map due? None yet, or a day old and `changed_src` (the daemon's `src` changed since
/// its commit), or `main.rs` is not the one it saw.
pub fn due(
    old: Option<&CoverageMap>,
    now_secs: u64,
    changed_src: bool,
    main_hash_now: u64,
) -> bool {
    match old {
        None => true,
        Some(m) => {
            m.main_hash != main_hash_now
                || (now_secs.saturating_sub(m.made_at) >= 24 * 3600 && changed_src)
        }
    }
}

/// What the runner runs for a `covmap` run (#780): the daemon's own coverage job, in this
/// checkout, writing [`RESULTS`]. `rustup component add llvm-tools` is here, not in the workflow,
/// so the workflow file stays as it is.
pub const REMOTE_COMMAND: &str = "rustup component add llvm-tools && \
cargo run -q -p mason-daemon --bin masond -- covmap-job";

/// The results file the remote run leaves in the checkout's root.
pub const RESULTS: &str = "covmap.kv";

/// Files the daemon may leave in the checkout for the job (#1618): the map to reuse, and the
/// paths changed since its commit, one per line.
pub const PRIOR: &str = "covmap-prior.kv";
pub const CHANGED: &str = "covmap-changed.txt";

/// How long the job measures before it stops and returns a partial map (seconds): inside
/// [`REMOTE_LIMIT`], which also covers the build of masond and the upload.
const BUDGET_SECS: u64 = 85 * 60;

/// `masond covmap-job`: make the map of the checkout in the current directory and write it to
/// [`RESULTS`]. The commit comes from `MASON_COVMAP_COMMIT` (the runner's checkout is a snapshot
/// commit, not the base tip). Returns the exit code.
pub fn job_main() -> i32 {
    let Ok(cwd) = std::env::current_dir() else {
        return 2;
    };
    let Ok(commit) = std::env::var("MASON_COVMAP_COMMIT") else {
        eprintln!("covmap-job: MASON_COVMAP_COMMIT is not set");
        return 2;
    };
    // The runner's limit is 2 h and the build of masond came first: stop measuring well inside it
    // and hand back what is finished.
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
        pkg_dir: PKG_DIR,
        package: PACKAGE,
        test: TEST,
        main_rs: MAIN_RS,
        commit: &commit,
        target_dir: &cwd.join("target/covmap"),
        work_dir: &cwd.join("target/covmap-prof"),
        now_secs: now_secs(),
        go_on: &|| std::time::Instant::now() < deadline,
        workers: 0,
        prior: prior.as_ref(),
        changed: &changed,
        say: &|l| eprintln!("covmap-job: {l}"),
    });
    match r {
        Ok(m) => match std::fs::write(cwd.join(RESULTS), m.encode()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("covmap-job: cannot write {RESULTS}: {e}");
                1
            }
        },
        Err(e) => {
            eprintln!("covmap-job: {e:?}");
            1
        }
    }
}

/// A map made on GitHub is used only if it is of the commit asked for and of the `main.rs` the
/// daemon saw.
pub fn accept(text: &str, tip: &str, main_hash: u64) -> Result<CoverageMap, String> {
    let m = CoverageMap::decode(text).ok_or("the run returned no coverage map")?;
    if m.commit != tip {
        return Err(format!("the map is of {}, not of {tip}", m.commit));
    }
    if m.main_hash != main_hash {
        return Err("the map's main.rs is not the one the daemon saw".into());
    }
    Ok(m)
}

/// The facts a due-check needs, as the daemon finds them.
pub struct Want<'a> {
    pub old: Option<&'a CoverageMap>,
    pub tip: &'a str,
    pub main_text: &'a str,
    pub changed_src: bool,
    pub now_secs: u64,
}

/// Ask GitHub for a map when one is due: one run of kind `covmap` on `tip` (`site.cwd` is a
/// checkout of it), whose command is [`REMOTE_COMMAND`] and whose results file is [`RESULTS`].
/// `Ok(None)`: none is due, nothing was pushed.
pub fn make_remote(
    site: &crate::remote::Site,
    want: &Want,
    project: &str,
    log_dir: &Path,
    limit: std::time::Duration,
    stop: &dyn Fn() -> Option<crate::remote::StopWhy>,
) -> Result<Option<CoverageMap>, String> {
    use crate::remote as rm;
    let hash = hash_text(want.main_text);
    if !due(want.old, want.now_secs, want.changed_src, hash) {
        return Ok(None);
    }
    let _ = std::fs::remove_file(site.cwd.join(RESULTS));
    let spec = rm::with_site_env(covmap_spec(want, project, limit, "ubuntu-latest"), site);
    let out = match rm::execute(
        site,
        &spec,
        log_dir,
        stop,
        &rm::Grant::unplumbed("covmap: a background run outside the pipeline's slots"),
    ) {
        Ok(o) => o,
        Err(rm::Fail::Environmental(e)) | Err(rm::Fail::Error(e)) => return Err(e),
    };
    read_map(out, &site.cwd, want.tip, hash).map(Some)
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
    spec.results_file = Some(RESULTS.into());
    spec
}

/// The map a finished run left in the checkout `cwd`.
fn read_map(
    out: crate::remote::Outcome,
    cwd: &Path,
    tip: &str,
    hash: u64,
) -> Result<CoverageMap, String> {
    let f = match out {
        crate::remote::Outcome::Done(f) => f,
        crate::remote::Outcome::Stopped(_) => return Err("stopped".into()),
    };
    if f.code != 0 {
        return Err(format!("the covmap run exited {}", f.code));
    }
    let text = std::fs::read_to_string(cwd.join(RESULTS))
        .map_err(|_| "the covmap run left no covmap.kv".to_string())?;
    accept(&text, tip, hash)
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
}

/// Failures in a row that raise an alert.
pub const ALERT_AFTER: u32 = 3;

impl RunState {
    pub fn encode(&self) -> String {
        format!(
            "failures={}\nlast_fail={}\nout_since={}\nlast_error={}\n",
            self.failures,
            self.last_fail,
            self.out_since,
            self.last_error.replace('\n', " ")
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
    }

    /// A run ended: `Ok` (a whole or partial map) clears the failures; `Err` counts one.
    pub fn ended(&mut self, now: u64, r: Result<(), String>) {
        self.out_since = 0;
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

    /// The alert text once [`ALERT_AFTER`] runs failed in a row; `made_at` is the age base of the
    /// map on disk.
    pub fn alert(&self, made_at: Option<u64>, now: u64) -> Option<String> {
        if self.failures < ALERT_AFTER {
            return None;
        }
        let age = match made_at {
            Some(t) => format!(
                "the map on disk is {} old",
                mason_core::progress_text::duration(now.saturating_sub(t) * 1000)
            ),
            None => "there is no map on disk".to_string(),
        };
        Some(format!(
            "The coverage map could not be made {} times in a row ({}); {age}, so test selection \
             uses the name scan where the map has no answer. The next try is in {} s.",
            self.failures,
            self.last_error,
            (self.last_fail + self.backoff_secs()).saturating_sub(now)
        ))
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

fn save_state(dir: &Path, s: &RunState) {
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join("state.kv.tmp");
    let _ = std::fs::write(&tmp, s.encode()).and_then(|()| std::fs::rename(&tmp, state_file(dir)));
}

/// The covmap alert, if runs keep failing: (key, kind, text).
pub fn alerts(d: &crate::daemon::Daemon) -> Vec<(String, String, String)> {
    let dir = d.cfg.data_dir.join("covmap");
    let made = std::fs::read_to_string(file_in(&dir))
        .ok()
        .and_then(|t| CoverageMap::decode(&t))
        .map(|m| m.made_at);
    load_state(&dir)
        .alert(made, now_secs())
        .map(|t| ("covmap".to_string(), "covmap".to_string(), t))
        .into_iter()
        .collect()
}

/// How a try at a map ended.
enum Made {
    /// Nothing was run (not due, no tools): not a failure.
    NotRun,
    Whole,
    Partial,
    Failed(String),
}

/// Record how a run ended in the state file.
fn note(dir: &Path, made: &Made) {
    let mut st = load_state(dir);
    match made {
        Made::NotRun => st.out_since = 0,
        Made::Whole | Made::Partial => st.ended(now_secs(), Ok(())),
        Made::Failed(e) => st.ended(now_secs(), Err(e.clone())),
    }
    save_state(dir, &st);
}

/// The package the map is made for. The job is about the daemon's `it` executable.
const PACKAGE: &str = "mason-daemon";
const PKG_DIR: &str = "crates/daemon";
const TEST: &str = "it";
const MAIN_RS: &str = "crates/daemon/tests/it/main.rs";

static SAID_NO_TOOLS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Look once an hour (`debt_interval`, the idle pass's interval; zero turns it off) whether a
/// map is due on each project's base branch.
pub fn spawn(d: &std::sync::Arc<crate::daemon::Daemon>) {
    let every = d.cfg.debt_interval;
    if every.is_zero() {
        return;
    }
    set_dir(d.cfg.data_dir.join("covmap"));
    let mut first = true;
    crate::bg::spawn_loop(d, "covmap", move |weak| {
        std::thread::sleep(if first {
            every.min(std::time::Duration::from_secs(300))
        } else {
            every
        });
        first = false;
        let Some(d) = weak.upgrade() else {
            return false;
        };
        pass(&d);
        true
    });
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// One look at every project. Idle time only: no compile waiting, and a `test-suite` slot taken
/// as work behind every task.
pub fn pass(d: &std::sync::Arc<crate::daemon::Daemon>) {
    use mason_landing::git;
    let Some(dir) = DIR.get().cloned() else {
        return;
    };
    for (pid, p) in d.projects() {
        if d.is_shutting_down() {
            return;
        }
        let Ok(tip) = git::run(&p.path, &["rev-parse", &p.base_ref()]) else {
            continue;
        };
        let tip = tip.trim().to_string();
        let Ok(main_text) = git::run(&p.path, &["show", &format!("{tip}:{MAIN_RS}")]) else {
            continue;
        };
        let old = std::fs::read_to_string(file_in(&dir))
            .ok()
            .and_then(|t| CoverageMap::decode(&t));
        let changed_src = old.as_ref().is_none_or(|m| {
            git::run(
                &p.path,
                &[
                    "diff",
                    "--name-only",
                    &m.commit,
                    &tip,
                    "--",
                    "crates/daemon/src",
                ],
            )
            .map_or(true, |o| !o.trim().is_empty())
        });
        if !due(old.as_ref(), now_secs(), changed_src, hash_text(&main_text)) {
            continue;
        }
        // One run at a time, and not again at once after a failure (#1618).
        if let Err(why) = load_state(&dir).may_start(now_secs()) {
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
                        main_text: &main_text,
                        changed_src,
                        now_secs: now_secs(),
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
        let c = d.broker.compilation();
        if remote {
            if d.broker
                .limit("gha")
                .is_some_and(|l| d.broker.used("gha") >= l)
            {
                return;
            }
        } else if !c.pending.is_empty() || (c.limit > 0 && c.used >= c.limit) {
            return;
        }
        let mut uses = BTreeMap::new();
        uses.insert(if remote { "gha" } else { "test-suite" }.to_string(), 1u32);
        let id = d.broker.lease_open_as(
            "coverage map",
            &uses,
            Some(crate::sched::Standing {
                steps_remaining: 100,
                priority: 3,
                started_at: 1,
            }),
        );
        let granted = loop {
            if d.is_shutting_down() {
                break false;
            }
            match d.broker.lease_poll(id) {
                crate::sched::LeaseState::Granted { .. } => break true,
                crate::sched::LeaseState::Gone => break false,
                crate::sched::LeaseState::Waiting { .. } => {
                    std::thread::sleep(std::time::Duration::from_secs(2))
                }
            }
        };
        if granted {
            let mut st = load_state(&dir);
            st.started(now_secs());
            save_state(&dir, &st);
        }
        if granted && remote {
            let want = Want {
                old: old.as_ref(),
                tip: &tip,
                main_text: &main_text,
                changed_src,
                now_secs: now_secs(),
            };
            make_away(d, pid, &p.id, &p.path, &dir, &want, None);
        } else if granted {
            make(d, pid, &p.path, &dir, &tip);
        }
        if granted {
            // Whatever the run did not record, it is no longer out.
            let mut st = load_state(&dir);
            if st.out_since > 0 {
                st.out_since = 0;
                save_state(&dir, &st);
            }
        }
        d.broker.lease_close(id);
    }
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
    // modules that need it.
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
    let r = match node {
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
        .and_then(|out| read_map(out, &wt, want.tip, hash_text(want.main_text)).map(Some)),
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
                    1,
                    &dir.join("remote"),
                    "debt",
                    0,
                );
                make_remote(
                    &site,
                    want,
                    project,
                    &dir.join("remote"),
                    REMOTE_LIMIT,
                    &|| d.is_shutting_down().then_some(crate::remote::StopWhy::Gone),
                )
            }
            None => Err("the project has no [remote_runs] section".into()),
        },
    };
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
    }
    match r {
        Ok(Some(mut m)) => {
            if let Some(old) = want.old {
                merge_prior(&mut m, old, &changed);
            }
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
    let tmp = dir.join("covmap.kv.tmp");
    if std::fs::write(&tmp, m.encode())
        .and_then(|()| std::fs::rename(&tmp, file_in(dir)))
        .is_err()
    {
        tracing::warn!("coverage map: cannot write it");
    } else {
        tracing::info!(commit = tip, modules = m.modules.len(), "coverage map made");
    }
}

fn make(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    pid: mason_core::ProjectId,
    repo: &Path,
    dir: &Path,
    tip: &str,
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
            &["worktree", "add", "--detach", &wt.to_string_lossy(), tip],
        ) {
            tracing::warn!("coverage map: cannot make a checkout: {e}");
            note(dir, &Made::Failed(format!("cannot make a checkout: {e}")));
            return;
        }
    }
    let def = d.current_def(pid);
    let r = crate::jobs::setup_checkout(&def, &wt)
        .map_err(JobError::Failed)
        .and_then(|()| {
            run_job(&Job {
                wt: &wt,
                pkg_dir: PKG_DIR,
                package: PACKAGE,
                test: TEST,
                main_rs: MAIN_RS,
                commit: tip,
                target_dir: &dir.join("target"),
                work_dir: &dir.join("prof"),
                now_secs: now_secs(),
                go_on: &|| !d.is_shutting_down(),
                workers: 0,
                prior: None,
                changed: &BTreeSet::new(),
                say: &|l| tracing::info!("coverage map: {l}"),
            })
        });
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
    }
    match r {
        Ok(m) => {
            let made = if m.partial() {
                Made::Partial
            } else {
                Made::Whole
            };
            store(dir, &m, tip);
            note(dir, &made);
        }
        Err(JobError::NoLlvmTools) => {
            note(dir, &Made::NotRun);
            if !SAID_NO_TOOLS.swap(true, std::sync::atomic::Ordering::SeqCst) {
                tracing::warn!(
                    "coverage map: the llvm-tools component is not installed \
                     (`rustup component add llvm-tools`); test selection stays on the name scan"
                );
            }
        }
        Err(JobError::Failed(e)) => {
            tracing::warn!("coverage map: {e}");
            note(dir, &Made::Failed(e));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> CoverageMap {
        CoverageMap {
            commit: "abc1234def".into(),
            made_at: 100,
            target: "t/it/main.rs".into(),
            main_hash: 5,
            modules: BTreeMap::from([
                (
                    "holds".to_string(),
                    BTreeSet::from(["c/src/holds.rs".to_string(), "c/src/sched.rs".to_string()]),
                ),
                ("empty".to_string(), BTreeSet::new()),
            ]),
            mod_hashes: BTreeMap::from([("holds".to_string(), 7)]),
            tests: BTreeMap::from([(
                "holds::t".to_string(),
                BTreeSet::from(["c/src/holds.rs::run".to_string()]),
            )]),
            pending: BTreeMap::from([("late".to_string(), 9)]),
        }
    }

    #[test]
    fn a_map_round_trips() {
        let m = map();
        assert_eq!(CoverageMap::decode(&m.encode()), Some(m));
        assert_eq!(CoverageMap::decode("junk"), None);
    }

    #[test]
    fn a_map_made_from_the_file_is_accepted_for_the_text_git_show_gave() {
        // The job hashes main.rs as read from disk (with its final newline); the daemon hashes
        // the trimmed `git show` output it got through `git::run`.
        let on_disk = "mod holds;\nmod sched;\n";
        let from_git = on_disk.trim();
        let mut m = map();
        m.main_hash = hash_text(on_disk);
        assert!(accept(&m.encode(), &m.commit, hash_text(from_git)).is_ok());
        assert!(!due(Some(&m), m.made_at, false, hash_text(from_git)));
        // A real change to main.rs is still seen.
        assert!(accept(&m.encode(), &m.commit, hash_text("mod holds;\n")).is_err());
    }

    #[test]
    fn lcov_keeps_covered_src_files_only() {
        let root = Path::new("/w");
        let lcov = "SF:/w/crates/a/src/x.rs\nDA:1,3\nend_of_record\n\
                    SF:/w/crates/a/src/never.rs\nDA:1,0\nend_of_record\n\
                    SF:/w/crates/a/tests/t.rs\nDA:1,9\nend_of_record\n\
                    SF:/elsewhere/crates/a/src/y.rs\nDA:1,9\nend_of_record\n";
        assert_eq!(
            lcov_files(lcov, root),
            BTreeSet::from(["crates/a/src/x.rs".to_string()])
        );
    }

    #[test]
    fn the_list_gives_module_names() {
        let l = "a::t1: test\na::b::t2: test\nc::t3: test\n3 tests, 0 benchmarks\n";
        assert_eq!(
            modules_listed(l),
            BTreeSet::from(["a".to_string(), "c".to_string()])
        );
    }

    #[test]
    fn due_when_missing_or_main_changed_or_old_and_changed() {
        let m = map();
        assert!(due(None, 0, false, 5));
        assert!(due(Some(&m), 101, false, 6));
        assert!(!due(Some(&m), 101, true, 5));
        assert!(due(Some(&m), 100 + 24 * 3600, true, 5));
        assert!(!due(Some(&m), 100 + 24 * 3600, false, 5));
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

    #[test]
    fn an_export_gives_the_functions_with_a_count() {
        let json = r#"{"data":[{"functions":[
            {"name":"_ZN1c1a3foo17h0123456789abcdefE","count":2,"filenames":["/w/crates/c/src/a.rs"]},
            {"name":"_ZN1c1a3bar17h0123456789abcdefE","count":0,"filenames":["/w/crates/c/src/a.rs"]},
            {"name":"_ZN1c1b3baz17h0123456789abcdefE","count":1,"filenames":["/w/crates/c/tests/b.rs"]}]}]}"#;
        let (fns, files) = covered_functions(json, Path::new("/w"));
        assert_eq!(fns, BTreeSet::from(["crates/c/src/a.rs::foo".to_string()]));
        assert_eq!(files, BTreeSet::from(["crates/c/src/a.rs".to_string()]));
    }

    #[test]
    fn a_module_fits_by_its_hash_or_by_being_listed() {
        let m = map();
        assert!(m.module_fits("holds", "x") == (hash_text("x") == 7));
        let mut old = map();
        old.mod_hashes.clear();
        assert!(old.module_fits("empty", "anything"));
        assert!(!old.module_fits("new", "anything"));
    }

    // ---- #1618: partial maps, reuse, back-off, alert (a fake test runner stands in for the
    // instrumented executable; nothing is timed) ----

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    fn ran(f: &str) -> Ran {
        Ran {
            fns: BTreeSet::from([format!("{f}::run")]),
            files: BTreeSet::from([f.to_string()]),
        }
    }

    fn fresh() -> CoverageMap {
        CoverageMap {
            commit: "new".into(),
            made_at: 5,
            target: "t/main.rs".into(),
            main_hash: 1,
            ..Default::default()
        }
    }

    #[test]
    fn a_job_stopped_part_way_leaves_a_usable_partial_map() {
        let tests = names(&["a::t1", "a::t2", "b::t1", "c::t1"]);
        let hashes = BTreeMap::from([
            ("a".to_string(), 1),
            ("b".to_string(), 2),
            ("c".to_string(), 3),
        ]);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let lines = std::sync::Mutex::new(Vec::new());
        // One worker; the fake stops the job after module `a` is measured.
        let (done, err) = collect(
            &tests,
            1,
            &|| !stop.load(std::sync::atomic::Ordering::SeqCst),
            &|l| lines.lock().unwrap().push(l.to_string()),
            &|_, t| {
                if t == "a::t2" {
                    stop.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Ok(ran("src/a.rs"))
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
        let mut m = fresh();
        assemble(&mut m, &tests, &done, &hashes);
        assert!(m.partial());
        assert_eq!(
            m.pending,
            BTreeMap::from([("b".to_string(), 2), ("c".to_string(), 3)])
        );
        assert!(m.module_fits("a", "") == (hash_text("") == 1));
        assert_eq!(m.tests_in("a"), 2);
        assert_eq!(m.tests_in("b"), 0);
        assert!(
            !m.mod_hashes.contains_key("b"),
            "an unfinished module is not trusted"
        );
        // It survives the file.
        assert_eq!(CoverageMap::decode(&m.encode()), Some(m));
    }

    #[test]
    fn a_test_that_fails_leaves_its_module_pending_not_the_whole_job() {
        let tests = names(&["a::t1", "b::t1"]);
        let hashes = BTreeMap::from([("a".to_string(), 1), ("b".to_string(), 2)]);
        let (done, err) = collect(&tests, 2, &|| true, &|_| {}, &|_, t| {
            if t == "b::t1" {
                Err("export failed".into())
            } else {
                Ok(ran("src/a.rs"))
            }
        });
        assert_eq!(err.as_deref(), Some("b::t1: export failed"));
        let mut m = fresh();
        assemble(&mut m, &tests, &done, &hashes);
        assert!(m.modules.contains_key("a") && m.pending.contains_key("b"));
    }

    #[test]
    fn a_second_pass_reuses_the_entries_that_did_not_change() {
        let tests = names(&["a::t1", "b::t1"]);
        let hashes = BTreeMap::from([("a".to_string(), 1), ("b".to_string(), 2)]);
        let (done, _) = collect(&tests, 2, &|| true, &|_| {}, &|_, _| Ok(ran("src/x.rs")));
        let mut old = fresh();
        assemble(&mut old, &tests, &done, &hashes);
        assert!(!old.partial());

        // Nothing changed: both carry over and nothing is left to run.
        let mut m = fresh();
        assert!(carry(&mut m, &old, &BTreeSet::new(), "a", 1));
        assert!(carry(&mut m, &old, &BTreeSet::new(), "b", 2));
        assert_eq!(m.tests, old.tests);
        // A module's own text changed, or a file it covered did: it runs again.
        let mut m = fresh();
        assert!(!carry(&mut m, &old, &BTreeSet::new(), "a", 99));
        let changed = BTreeSet::from(["src/x.rs".to_string()]);
        assert!(!carry(&mut m, &old, &changed, "b", 2));
        assert!(m.modules.is_empty());

        // A partial map is filled from the older one for what is unchanged.
        let mut part = fresh();
        part.pending = BTreeMap::from([("a".to_string(), 1), ("b".to_string(), 7)]);
        merge_prior(&mut part, &old, &BTreeSet::new());
        assert_eq!(part.pending, BTreeMap::from([("b".to_string(), 7)]));
        assert!(part.modules.contains_key("a") && part.mod_hashes.contains_key("a"));
    }

    #[test]
    fn progress_lines_name_done_total_and_seconds() {
        let tests: Vec<String> = (0..30).map(|i| format!("m::t{i}")).collect();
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
            assert_eq!(s.alert(Some(0), 2000), None);
        }
        s.ended(1002, Err("timed out after 118 minutes".into()));
        let t = s.alert(Some(1002 - 3 * 86_400), 1002).unwrap();
        assert!(
            t.contains("3 times in a row") && t.contains("timed out after 118"),
            "{t}"
        );
        assert!(t.contains("3d"), "{t}");
        assert!(s.alert(None, 1002).unwrap().contains("no map on disk"));
        s.ended(1003, Ok(()));
        assert_eq!(s.alert(None, 1003), None);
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
}
