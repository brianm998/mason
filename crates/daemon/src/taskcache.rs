// SPDX-License-Identifier: GPL-3.0-or-later

//! A task's build directory (`task_cache` in the project file, s78).
//!
//! The directory lives outside the worktree, so removing the worktree leaves it behind; at 4 to
//! 11 GB each they filled the owner's disk. When a task lands its directory is removed, and the
//! reconcile sweep removes the ones a restart or a miss left. Removal is refused for any path
//! that could take something else with it, and a refusal or a failure is logged, never fatal.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use mason_core::*;
use mason_step_host::registry::{status_of, HostState};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Check a `task_cache` template when the project file is read: it must name the task, so that
/// no two tasks share a directory.
pub fn check_template(t: &str) -> Result<(), String> {
    if t.trim().is_empty() {
        return Err("`task_cache` is empty".into());
    }
    if !t.contains("{task}") {
        return Err(
            "`task_cache` must contain `{task}`, so each task has its own directory".into(),
        );
    }
    Ok(())
}

/// Expand `$HOME`, `${HOME}`, other environment variables, a leading `~` and `{task}`.
/// A variable that is not set expands to nothing.
pub fn expand(template: &str, task: u64, home: &Path) -> String {
    expand_name(template, &task.to_string(), home)
}

/// [`expand`] with any name in place of `{task}` (the landing area's directories are named
/// `<project>-b<slot>`).
pub fn expand_name(template: &str, name: &str, home: &Path) -> String {
    let mut s = template.replace("{task}", name);
    if s == "~" || s.starts_with("~/") {
        s = format!("{}{}", home.display(), &s[1..]);
    }
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let braced = it.peek() == Some(&'{');
        if braced {
            it.next();
        }
        let mut name = String::new();
        while let Some(&n) = it.peek() {
            if n.is_ascii_alphanumeric() || n == '_' {
                name.push(n);
                it.next();
            } else {
                break;
            }
        }
        if braced && it.peek() == Some(&'}') {
            it.next();
        }
        if name == "HOME" {
            out.push_str(&home.to_string_lossy());
        } else if let Ok(v) = std::env::var(&name) {
            out.push_str(&v);
        }
    }
    out
}

/// Why a directory is not removed.
#[derive(Debug, PartialEq)]
pub enum Refused {
    Empty,
    Relative,
    DotDot,
    Home,
    Protected(PathBuf),
    Symlink,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Empty => write!(f, "the path expands to nothing"),
            Refused::Relative => write!(f, "the path is not absolute"),
            Refused::DotDot => write!(f, "the path contains `..`"),
            Refused::Home => write!(f, "the path is the home directory or a parent of it"),
            Refused::Protected(p) => write!(f, "the path is or contains {}", p.display()),
            Refused::Symlink => write!(f, "the path is a symlink"),
        }
    }
}

/// The path rules. `keep` is every directory that must not be inside the one removed: the
/// project, the worktrees, the landing area.
pub fn check_path(expanded: &str, home: &Path, keep: &[PathBuf]) -> Result<PathBuf, Refused> {
    if expanded.trim().is_empty() {
        return Err(Refused::Empty);
    }
    let p = PathBuf::from(expanded);
    if p.components().any(|c| c == Component::ParentDir) {
        return Err(Refused::DotDot);
    }
    if !p.is_absolute() {
        return Err(Refused::Relative);
    }
    // `/`, `/Users` and `/Users/me` itself are all "home or a parent of it".
    if home.starts_with(&p) {
        return Err(Refused::Home);
    }
    for k in keep {
        if k.starts_with(&p) {
            return Err(Refused::Protected(k.clone()));
        }
    }
    if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Refused::Symlink);
    }
    Ok(p)
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn keep_list(d: &Daemon, p: &ProjectCfg) -> Vec<PathBuf> {
    vec![
        p.path.clone(),
        d.cfg.worktrees_dir(),
        d.cfg.landing_dir(),
        d.cfg.data_dir.clone(),
    ]
}

/// The directory of `task` if the project names one and the rules allow it. `None` also when the
/// project has no `task_cache`.
fn target(d: &Daemon, p: &ProjectCfg, task: u64) -> Option<Result<PathBuf, Refused>> {
    let t = p.task_cache.as_ref()?;
    let h = home();
    Some(check_path(&expand(t, task, &h), &h, &keep_list(d, p)))
}

/// Objects younger than this are never pruned: a build may be writing them.
const OBJECT_GRACE_MS: u64 = 15 * 60 * 1000;

/// The crate-and-hash part of a codegen-unit object's name (`name-hash.cgu.rcgu.o`), or `None`
/// for any other file.
fn object_unit(file: &str) -> Option<&str> {
    let stem = file.strip_suffix(".rcgu.o")?;
    stem.split('.').next().filter(|u| !u.is_empty())
}

fn unit_crate(unit: &str) -> &str {
    unit.rsplit_once('-').map_or(unit, |(n, _)| n)
}

/// Which of `files` (name, modified ms) are stale codegen-unit objects. Cargo's macOS default
/// leaves each unit's `.rcgu.o` beside the executable because the debug info is read from it,
/// one more set per crate hash. For each crate the set with the newest object is the live one
/// and stays; sets of older hashes go, except any object modified within the grace period, and
/// none of a crate's older sets go while its newest set is itself within the grace period.
pub fn stale_objects(files: &[(String, u64)], now_ms: u64) -> Vec<String> {
    let mut newest: std::collections::BTreeMap<&str, (&str, u64)> = Default::default();
    for (f, t) in files {
        let Some(unit) = object_unit(f) else { continue };
        let e = newest.entry(unit_crate(unit)).or_insert((unit, *t));
        if *t > e.1 {
            *e = (unit, *t);
        }
    }
    files
        .iter()
        .filter(|(f, t)| {
            let Some(unit) = object_unit(f) else {
                return false;
            };
            // While a crate's newest set is still within the grace period a build may be
            // writing it, and the set before it is the last complete one: keep both until then.
            newest.get(unit_crate(unit)).is_some_and(|(live, live_t)| {
                *live != unit && now_ms.saturating_sub(*live_t) >= OBJECT_GRACE_MS
            }) && now_ms.saturating_sub(*t) >= OBJECT_GRACE_MS
        })
        .map(|(f, _)| f.clone())
        .collect()
}

/// The units among `names` (the entries of `debug/deps`) whose executable is still there: an
/// executable is named exactly like its unit, `<crate>-<hash>`.
fn executable_units(names: &[String]) -> BTreeSet<String> {
    let with_objects: BTreeSet<&str> = names.iter().filter_map(|n| object_unit(n)).collect();
    names
        .iter()
        .filter(|n| !n.contains('.') && with_objects.contains(n.as_str()))
        .cloned()
        .collect()
}

/// Delete the stale codegen-unit objects in `<dir>/debug/deps` (see [`stale_objects`]), keeping
/// those of every unit that still has an executable there: cargo does not look at the objects
/// when it finds the executable fresh, so one of an older hash can still be run, and without
/// them its backtraces name no file and line (decision 3930). Called before a suite build.
/// Returns the count removed.
pub fn prune_objects(dir: &Path, now_ms: u64) -> usize {
    let deps = dir.join("debug").join("deps");
    let Ok(rd) = std::fs::read_dir(&deps) else {
        return 0;
    };
    let entries: Vec<(String, std::fs::DirEntry)> = rd
        .flatten()
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e)))
        .collect();
    let names: Vec<String> = entries.iter().map(|(n, _)| n.clone()).collect();
    let runnable = executable_units(&names);
    let files: Vec<(String, u64)> = entries
        .into_iter()
        .filter_map(|(name, e)| {
            if !name.ends_with(".rcgu.o") {
                return None;
            }
            let m = e.metadata().ok()?.modified().ok()?;
            let ms = m.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
            Some((name, ms))
        })
        .collect();
    let mut n = 0;
    // Filtered after the choice: a runnable unit's set still counts as its crate's newest.
    for f in stale_objects(&files, now_ms) {
        if object_unit(&f).is_some_and(|u| runnable.contains(u)) {
            continue;
        }
        if std::fs::remove_file(deps.join(&f)).is_ok() {
            n += 1;
        }
    }
    n
}

/// How many incremental directories of one crate name and kind (compiled or check-only) stay.
///
/// Cargo never removes `debug/incremental/<crate>-<hash>` of a hash it no longer uses, and the
/// hash changes with the package version, the toolchain, the features and the profile. Looked at
/// on 2026-12-26: `mason_daemon` in a landing slot had nine compiled directories, the library
/// with and without `test-config` and its test harness, once for each of three generations of
/// hashes; a build directory that also runs clippy holds the same three again, check-only. So
/// three of each kind are live. Removing one too many costs only that the next compile of that
/// unit is not incremental: cargo's freshness does not look at this directory.
pub const INCREMENTAL_KEEP: usize = 3;

/// One `debug/incremental/<crate>-<hash>` directory.
#[derive(Debug, Clone)]
pub struct Incremental {
    /// The directory's name.
    pub name: String,
    /// It holds object files: a compile that generated code, not a check.
    pub compiled: bool,
    /// The newest modification in it.
    pub newest_ms: u64,
}

/// `<crate>` of `<crate>-<hash>`, or `None` for a name that is not of that form.
fn incremental_crate(name: &str) -> Option<&str> {
    let (krate, hash) = name.rsplit_once('-')?;
    (!krate.is_empty() && hash.len() >= 8 && hash.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(krate)
}

/// Which incremental directories are stale: of each crate name and kind, all but the
/// [`INCREMENTAL_KEEP`] newest, and of those none modified within the grace period.
pub fn stale_incremental(dirs: &[Incremental], now_ms: u64) -> Vec<String> {
    let mut groups: std::collections::BTreeMap<(&str, bool), Vec<&Incremental>> =
        Default::default();
    for d in dirs {
        if let Some(krate) = incremental_crate(&d.name) {
            groups.entry((krate, d.compiled)).or_default().push(d);
        }
    }
    let mut out = vec![];
    for mut g in groups.into_values() {
        g.sort_by(|a, b| (b.newest_ms, &b.name).cmp(&(a.newest_ms, &a.name)));
        out.extend(
            g.into_iter()
                .skip(INCREMENTAL_KEEP)
                .filter(|d| now_ms.saturating_sub(d.newest_ms) >= OBJECT_GRACE_MS)
                .map(|d| d.name.clone()),
        );
    }
    out
}

fn modified_ms(m: &std::fs::Metadata) -> u64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

/// The incremental directory at `path`: its newest modification and whether it was compiled.
fn read_incremental(name: String, path: &Path) -> Incremental {
    let mut d = Incremental {
        name,
        compiled: false,
        newest_ms: std::fs::symlink_metadata(path).map_or(0, |m| modified_ms(&m)),
    };
    for session in std::fs::read_dir(path).into_iter().flatten().flatten() {
        let Ok(m) = session.metadata() else { continue };
        d.newest_ms = d.newest_ms.max(modified_ms(&m));
        if m.is_dir() && !d.compiled {
            d.compiled = std::fs::read_dir(session.path())
                .into_iter()
                .flatten()
                .flatten()
                .any(|f| f.path().extension().is_some_and(|x| x == "o"));
        }
    }
    d
}

/// Take the stale incremental directories (see [`stale_incremental`]) out of the build directory
/// `dir`: they are renamed into one directory beside it, which `remove` is given once (it must
/// not block). Symlinks are never followed or moved. Returns how many were taken.
pub fn prune_incremental(dir: &Path, now_ms: u64, remove: &mut dyn FnMut(PathBuf)) -> usize {
    let debug = dir.join("debug");
    let incremental = debug.join("incremental");
    let real = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    if !(real(&debug) && real(&incremental)) {
        return 0;
    }
    let names: Vec<String> = std::fs::read_dir(&incremental)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    // Only a crate with more than the number kept is looked into.
    let mut count: std::collections::BTreeMap<&str, usize> = Default::default();
    for n in names.iter().filter_map(|n| incremental_crate(n)) {
        *count.entry(n).or_default() += 1;
    }
    let dirs: Vec<Incremental> = names
        .iter()
        .filter(|n| incremental_crate(n).is_some_and(|c| count[c] > INCREMENTAL_KEEP))
        .map(|n| read_incremental(n.clone(), &incremental.join(n)))
        .collect();
    let stale = stale_incremental(&dirs, now_ms);
    if stale.is_empty() {
        return 0;
    }
    let Some(aside) = aside_of(dir, "incremental-", now_ms) else {
        return 0;
    };
    if let Err(e) = std::fs::create_dir(&aside) {
        eprintln!("cannot create {}: {e}", aside.display());
        return 0;
    }
    let mut n = 0;
    for name in stale {
        match std::fs::rename(incremental.join(&name), aside.join(&name)) {
            Ok(()) => n += 1,
            Err(e) => eprintln!("cannot move {name} out of {}: {e}", incremental.display()),
        }
    }
    remove(aside);
    n
}

/// A name beside `dir` that the leftover removal finds again after a restart, not yet used.
fn aside_of(dir: &Path, what: &str, now_ms: u64) -> Option<PathBuf> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = dir.file_name()?.to_string_lossy().into_owned();
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Some(dir.with_file_name(format!("{ASIDE}{what}{name}-{now_ms}-{n}")))
}

/// Prune the build directory of `task` before one of its suite builds, if the project names one.
pub fn prune_task_objects(d: &Daemon, p: &ProjectCfg, task: u64, now_ms: u64) {
    if let Some(Ok(dir)) = target(d, p, task) {
        let n = prune_objects(&dir, now_ms);
        if n > 0 {
            eprintln!(
                "task {task}: pruned {n} stale object files in {}",
                dir.display()
            );
        }
    }
}

/// The hard bound: a build directory whose `deps` entry (the directory's own size, from one
/// `stat`) is over this many bytes is renamed aside before the build, without being listed. At or
/// under it the directory is listed and its stale object sets are pruned ([`stale_objects`]).
///
/// Measured on node marmot on 2026-12-15 (`stat` and `ls` only): a directory entry costs 32 bytes
/// per file, so the size is 32 times the entry count. The `deps` of its twelve landing slots, which
/// build the whole workspace with every test binary, held 9.6k to 106k entries (0.3 to 3.4 MB),
/// 94 to 98% of them `.rcgu.o`. The three slots measured in full had 11.9k, 5.2k and 4.8k stale
/// entries (19%, 30% and 12%): pruning takes a 2.4 MB directory to about 2.0 MB, so most of the
/// size is the live set and no prune can bring it under a 2 MB limit. A task's is about 0.5 MB
/// (15k entries). The earlier 2 MB limit therefore renamed a landing slot's live build aside on
/// 11 of the landing runs logged between 2026-11-26 and 2026-12-15 (2.2 to 5.5 MB), and each of
/// those compiled the whole workspace from scratch.
///
/// The ones that stalled every compile on 2026-11-17 were 12.9 to 24.9 MB (390k to 750k entries).
/// 8 MB (about 250k entries) is 2.4 times the largest live set measured and 1.6 times under the
/// smallest stalled one, so the one listing a prune needs stays below the size that was seen to
/// stall.
pub const DEPS_LIMIT_BYTES: u64 = 8 * 1024 * 1024;

/// The size of `<dir>/debug/deps` as the directory's own entry reports it, never by listing it.
/// `None` when there is no such directory.
pub fn deps_size(dir: &Path) -> Option<u64> {
    std::fs::metadata(dir.join("debug").join("deps"))
        .ok()
        .map(|m| m.len())
}

/// What [`prepare_dir`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Prepared {
    /// Nothing there yet.
    Absent,
    /// At or under the bound; this many stale object files were removed.
    Pruned(usize),
    /// Over the limit: renamed to this path, to be removed in the background.
    RenamedAside { size: u64, aside: PathBuf },
}

/// Get a build directory ready for the build that is about to run in it. `size` reads the `deps`
/// size (tests give a fake), `remove` is called once with the renamed directory (it must not
/// block).
///
/// Over [`DEPS_LIMIT_BYTES`] (the hard bound) the directory is renamed aside and not listed at
/// all: listing it is the call that stalls. Otherwise its stale object sets are pruned
/// ([`stale_objects`]), whatever its size: a full-workspace build's live set is most of a size
/// above 2 MB, and renaming it aside would only make the next build cold.
pub fn prepare_dir(
    dir: &Path,
    now_ms: u64,
    limit: u64,
    size: &dyn Fn(&Path) -> Option<u64>,
    remove: &mut dyn FnMut(PathBuf),
) -> Prepared {
    let Some(sz) = size(dir) else {
        return Prepared::Absent;
    };
    if sz <= limit {
        // Objects first: an object is a hard link of one in `incremental`.
        let objects = prune_objects(dir, now_ms);
        let n = prune_incremental(dir, now_ms, remove);
        if n > 0 {
            eprintln!(
                "pruned {n} stale incremental directories in {}",
                dir.display()
            );
        }
        return Prepared::Pruned(objects);
    }
    let name = dir
        .file_name()
        .map_or("dir".into(), |n| n.to_string_lossy().into_owned());
    let aside = dir.with_file_name(format!("{ASIDE}{name}-{now_ms}"));
    match std::fs::rename(dir, &aside) {
        Ok(()) => {
            remove(aside.clone());
            Prepared::RenamedAside { size: sz, aside }
        }
        Err(e) => {
            eprintln!("cannot rename {} aside: {e}", dir.display());
            Prepared::Pruned(0)
        }
    }
}

/// The prefix of a directory renamed aside; the sweep finds leftovers by it.
pub(crate) const ASIDE: &str = ".removing-";

/// `c` with none of this process's own streams. A removal can outlive the process that began it,
/// and whoever reads that process's output through a pipe would then wait for the removal too.
fn silent(mut c: std::process::Command) -> std::process::Command {
    use std::process::Stdio;
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

/// Remove `path` one at a time, at background I/O priority (`taskpolicy -b`), on a thread of its
/// own. A million unlinks at normal priority starve the builds that share the disk.
pub fn remove_aside_in_background(path: PathBuf) {
    let name = format!("aside-{}", path.display());
    in_background(name, move || {
        let ok = silent(std::process::Command::new("/usr/sbin/taskpolicy"))
            .args(["-b", "/bin/rm", "-rf"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let _ = std::fs::remove_dir_all(&path);
        }
    });
}

/// Queue the removal of every directory a restart left renamed aside in `parent`.
pub(crate) fn resume_removals(parent: &Path) {
    let Ok(rd) = std::fs::read_dir(parent) else {
        return;
    };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().starts_with(ASIDE) {
            remove_aside_in_background(e.path());
        }
    }
}

/// The directory a build run in `cwd` uses, by the project's convention
/// `<task_cache parent>/<basename of cwd>`: `base-<suite>`, `<project>-b<slot>`, `wt` or a task's
/// own number. `None` when the project names no `task_cache` or the path rules refuse it.
pub fn build_dir_for(d: &Daemon, p: &ProjectCfg, cwd: &Path) -> Option<PathBuf> {
    let name = cwd.file_name()?.to_str()?;
    let parent = shared_parent(p)?;
    check_path(
        &format!("{}/{name}", parent.display()),
        &home(),
        &keep_list(d, p),
    )
    .ok()
}

/// The directory that holds every build directory of the project: what comes before `{task}` in
/// its `task_cache`. Task directories (a number) and the shared ones (`base-<suite>`,
/// `<project>-b<slot>`, `wt`) live side by side in it.
pub fn shared_parent(p: &ProjectCfg) -> Option<PathBuf> {
    let (before, _) = p.task_cache.as_ref()?.split_once("{task}")?;
    let e = expand(before.trim_end_matches('/'), 0, &home());
    (!e.is_empty()).then(|| PathBuf::from(e))
}

/// Words for a `deps` size, with the limit.
pub fn deps_note(name: &str, bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if bytes > DEPS_LIMIT_BYTES {
        format!(
            "build directory {name}: deps listing {mb:.1} MB, OVER the {} MB limit (it is renamed aside before the next build there)",
            DEPS_LIMIT_BYTES / (1024 * 1024)
        )
    } else {
        format!("build directory {name}: deps listing {mb:.1} MB")
    }
}

/// The file in a host's directory that names the build directory its command uses.
const USES: &str = "build.dir";

/// One lock per build directory, so that looking who uses it, preparing it and recording the new
/// user are one step.
static GATES: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());

/// Start a command in `cwd` as the host in `host_dir` (`spawn` starts it): the one way a command
/// starts on this machine, so that every build finds its build directory prepared, whoever asked
/// for it (a suite, a check, landing's build floor or lint).
///
/// Before `spawn`, the directory is pruned or, over [`DEPS_LIMIT_BYTES`], renamed aside
/// ([`prepare_unused`]). Not once a build of the tree `cwd` holds has passed there: what follows
/// runs the programs of that build.
pub(crate) fn spawn_in_build_dir<T, E>(
    d: &Daemon,
    p: Option<&ProjectCfg>,
    cwd: &Path,
    host_dir: &Path,
    spawn: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let Some(dir) = p.and_then(|p| build_dir_for(d, p, cwd)) else {
        return spawn();
    };
    let gate = GATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(dir.clone())
        .or_default()
        .clone();
    let _one = gate.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = dir.parent() {
        resume_removals(parent);
    }
    let now_ms = crate::daemon::now_ms();
    let prepared = prepare_unused(
        &dir,
        now_ms,
        DEPS_LIMIT_BYTES,
        &deps_size,
        crate::suites::built_tree(cwd),
        &|| used_by_a_host(&d.cfg.hosts_dir(), &dir, host_dir),
        &mut remove_aside_in_background,
    );
    match prepared {
        None | Some(Prepared::Absent | Prepared::Pruned(0)) => {}
        Some(Prepared::Pruned(n)) => {
            eprintln!("pruned {n} stale object files in {}", dir.display())
        }
        Some(Prepared::RenamedAside { size, aside }) => {
            let text = format!(
                "build directory {} had a deps listing of {} MB; renamed to {} and removed in the background (the next build there is cold)",
                dir.display(),
                size / (1024 * 1024),
                aside.display()
            );
            eprintln!("{text}");
            d.broker.note(now_ms, text);
        }
    }
    let started = spawn()?;
    let _ = std::fs::write(host_dir.join(USES), dir.to_string_lossy().as_bytes());
    Ok(started)
}

/// [`spawn_in_build_dir`]'s preparation for a build directory no host serves (the coverage
/// map's own), for a caller that builds there before it runs anything from it. Left while
/// cargo is building in it. Also queues what a restart left renamed aside beside it.
pub(crate) fn prepare_own_build_dir(
    dir: &Path,
    size: &dyn Fn(&Path) -> Option<u64>,
) -> Option<Prepared> {
    if let Some(parent) = dir.parent() {
        resume_removals(parent);
    }
    prepare_unused(
        dir,
        crate::daemon::now_ms(),
        DEPS_LIMIT_BYTES,
        size,
        false,
        &|| false,
        &mut remove_aside_in_background,
    )
}

/// [`prepare_dir`], unless `dir` is in use: `built` says a build of the tree about to be used
/// has passed, cargo's locks say a build is running, and `used` (asked only over the limit, when
/// the directory would be renamed) says a command that may run its programs is. `None`: left.
fn prepare_unused(
    dir: &Path,
    now_ms: u64,
    limit: u64,
    size: &dyn Fn(&Path) -> Option<u64>,
    built: bool,
    used: &dyn Fn() -> bool,
    remove: &mut dyn FnMut(PathBuf),
) -> Option<Prepared> {
    if built {
        return None;
    }
    let over = size(dir)? > limit;
    if cargo_building(dir) || (over && used()) {
        if over {
            eprintln!(
                "build directory {} is over the limit and in use: not renamed now",
                dir.display()
            );
        }
        return None;
    }
    Some(prepare_dir(dir, now_ms, limit, size, remove))
}

/// Is cargo building into `dir` now? It holds these locks while it builds, not while the tests
/// it built run.
fn cargo_building(dir: &Path) -> bool {
    [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"]
        .iter()
        .any(|name| {
            std::fs::File::open(dir.join("debug").join(name))
                .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
        })
}

/// Is a command still running under a host in `hosts`, other than `own`, that was started for
/// the build directory `dir`?
fn used_by_a_host(hosts: &Path, dir: &Path, own: &Path) -> bool {
    std::fs::read_dir(hosts)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .any(|h| {
            h != own
                && std::fs::read_to_string(h.join(USES)).is_ok_and(|t| Path::new(&t) == dir)
                && status_of(&h).is_ok_and(|s| s.state == HostState::Running)
        })
}

/// What a directory beside the tasks' build directories is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildKind {
    /// A task's (its number).
    Task,
    /// `<project>-b<slot>`, `<project>-post<slot>` or `<project>-postland`.
    Landing,
    /// `base-r<run>`: a comparison run's.
    Comparison(u64),
    /// `wt` or `base-<suite>`: known, and shared.
    Shared,
    /// A name MASON does not know: counted, never touched.
    Unknown,
}

impl BuildKind {
    /// The word `mason disk` totals it under.
    pub fn word(self) -> &'static str {
        match self {
            BuildKind::Task => "task",
            BuildKind::Landing => "landing slot",
            BuildKind::Comparison(_) => "comparison run",
            BuildKind::Shared | BuildKind::Unknown => "other",
        }
    }
}

fn digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// What the build directory named `name` is, for the projects `projects`.
pub fn build_kind(name: &str, projects: &[&str]) -> BuildKind {
    if digits(name).is_some() {
        return BuildKind::Task;
    }
    if let Some(run) = name.strip_prefix("base-r").and_then(digits) {
        return BuildKind::Comparison(run);
    }
    let landing = projects.iter().any(|p| {
        name.strip_prefix(p)
            .and_then(|r| r.strip_prefix('-'))
            .is_some_and(|r| {
                r == "postland"
                    || r.strip_prefix("post")
                        .or_else(|| r.strip_prefix('b'))
                        .and_then(digits)
                        .is_some()
            })
    });
    if landing {
        BuildKind::Landing
    } else if name == "wt" || name.starts_with("base-") {
        BuildKind::Shared
    } else {
        BuildKind::Unknown
    }
}

/// One build directory on this machine.
#[derive(Debug, Clone)]
pub struct BuildDir {
    pub project_id: ProjectId,
    pub project: String,
    pub name: String,
    pub path: PathBuf,
    pub kind: BuildKind,
    pub modified_ms: u64,
}

/// Every build directory under the projects' `task_cache` parents, each once. A child that is a
/// symlink, a file or a directory renamed aside is not one.
pub fn build_dirs(d: &Daemon) -> Vec<BuildDir> {
    let projects = d.projects();
    let ids: Vec<&str> = projects.values().map(|p| p.id.as_str()).collect();
    let mut parents = BTreeSet::new();
    let mut out = vec![];
    for (pid, p) in &projects {
        let Some(parent) = shared_parent(p) else {
            continue;
        };
        if !parents.insert(parent.clone()) {
            continue;
        }
        for e in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            out.push(BuildDir {
                project_id: *pid,
                project: p.id.clone(),
                kind: build_kind(&name, &ids),
                path: e.path(),
                modified_ms: e.metadata().map_or(0, |m| modified_ms(&m)),
                name,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Is the comparison run `run` over: known, not its task's open run, and with no job?
pub fn run_is_over(d: &Daemon, w: &mason_engine::World, run: u64) -> bool {
    let id = StepRunId(run);
    w.step_runs
        .get(&id)
        .is_some_and(|r| w.open_run(r.task) != Some(id) && !d.has_job_for_run(id))
}

/// Remove the build directory of a build that ran in `cwd` (a throwaway checkout): renamed aside
/// now, so a later build of the same name starts in its own, and removed in the background.
pub fn remove_build_of(d: &Daemon, p: &ProjectCfg, cwd: &Path) -> bool {
    let Some(dir) = build_dir_for(d, p, cwd) else {
        return false;
    };
    remove_build_dir(&dir)
}

/// Rename the build directory `dir` aside and remove it in the background. A symlink stays.
pub(crate) fn remove_build_dir(dir: &Path) -> bool {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let Some(aside) = aside_of(dir, "", crate::daemon::now_ms()) else {
        return false;
    };
    match std::fs::rename(dir, &aside) {
        Ok(()) => {
            remove_aside_in_background(aside);
            true
        }
        Err(e) => {
            eprintln!("cannot rename {} aside: {e}", dir.display());
            false
        }
    }
}

/// The sweep's part for comparison runs: the build directory of each `base-r<run>` whose run is
/// over goes. Also queues what a restart left renamed aside. Returns how many were removed.
pub fn sweep_runs(d: &Daemon, w: &mason_engine::World) -> usize {
    for parent in d
        .projects()
        .values()
        .filter_map(|p| shared_parent(p))
        .collect::<BTreeSet<_>>()
    {
        resume_removals(&parent);
    }
    // The coverage map's target directory is renamed aside there.
    resume_removals(&d.cfg.data_dir.join("covmap"));
    build_dirs(d)
        .into_iter()
        .filter(|b| match b.kind {
            BuildKind::Comparison(run) => run_is_over(d, w, run) && remove_build_dir(&b.path),
            _ => false,
        })
        .count()
}

/// Prune the incremental data of every build directory nothing is building in (a build prunes
/// its own before it starts, see [`spawn_in_build_dir`]). Unknown names are left. Returns the
/// directories pruned from, with how many went from each.
pub fn prune_idle_builds(d: &Daemon, now_ms: u64) -> Vec<(PathBuf, usize)> {
    let mut out = vec![];
    for b in build_dirs(d) {
        let busy = match b.kind {
            BuildKind::Unknown => true,
            BuildKind::Task => digits(&b.name).is_some_and(|t| d.has_job_for_task(TaskId(t))),
            BuildKind::Comparison(run) => d.has_job_for_run(StepRunId(run)),
            BuildKind::Landing => {
                let running = d.landing.running_slots(b.project_id);
                b.name
                    .rsplit(|c: char| !c.is_ascii_digit())
                    .next()
                    .and_then(digits)
                    .is_some_and(|n| running.iter().any(|s| *s as u64 == n))
            }
            BuildKind::Shared => false,
        };
        if busy {
            continue;
        }
        let n = prune_incremental(&b.path, now_ms, &mut remove_aside_in_background);
        if n > 0 {
            eprintln!(
                "pruned {n} stale incremental directories in {}",
                b.path.display()
            );
            out.push((b.path, n));
        }
    }
    out
}

/// The shared build directories under the project's `task_cache` parent (every one whose name is
/// not a task number) and the size of each `deps`, for the Compilation section and `doctor`.
pub fn shared_deps_sizes(parent: &Path) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if name.starts_with('.') || name.parse::<u64>().is_ok() {
                return None;
            }
            Some((name, deps_size(&e.path())?))
        })
        .collect();
    v.sort();
    v
}

/// Remove `task`'s directory now, on this thread. Logged, never an error.
pub fn remove_now(d: &Daemon, p: &ProjectCfg, task: u64) -> bool {
    let path = match target(d, p, task) {
        None => return false,
        Some(Err(why)) => {
            eprintln!("task {task}: not removing its task_cache directory: {why}");
            return false;
        }
        Some(Ok(path)) => path,
    };
    if std::fs::symlink_metadata(&path).is_err() {
        return false; // nothing there
    }
    match std::fs::remove_dir_all(&path) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("task {task}: removing {} failed: {e}", path.display());
            false
        }
    }
}

/// Removals queued or running, by thread name, which ends in the directory to be removed
/// (`own-cache-<path>`). A task number alone would not do: two daemons in one process (the tests)
/// both have a task 0, and one removal would be dropped as a repeat of the other.
static BUSY: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Held by the removal that is running, so they run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Run `remove` on a thread of its own, outside any daemon lock (it can take minutes), unless a
/// removal of the same name is already queued or running, and never two at once.
///
/// On 2026-11-13 `task_cache` was set on a project with 90 landed tasks' directories (8 GB each).
/// The sweep started a thread for each, and every later pass started another for each one not
/// yet gone. Over a thousand threads unlinked files on one USB disk at once, and every build on
/// it stalled in the kernel. One at a time, a backlog takes longer to clear but stalls nothing.
fn in_background(name: String, remove: impl FnOnce() + Send + 'static) {
    if !BUSY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.clone())
    {
        return;
    }
    let done = |key: &str| {
        BUSY.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    };
    let key = name.clone();
    let spawned = std::thread::Builder::new()
        .name(name.clone())
        .spawn(move || {
            {
                let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
                remove();
            }
            done(&key);
        });
    if spawned.is_err() {
        done(&name);
    }
}

/// Remove it in the background (see [`in_background`]).
pub fn remove_in_background(d: &Arc<Daemon>, p: &ProjectCfg, task: u64) {
    if p.task_cache.is_none() {
        return;
    }
    // No path (none, or refused): `remove_now` removes nothing and logs why.
    let name = match target(d, p, task) {
        Some(Ok(path)) => format!("task-cache-{}", path.display()),
        _ => format!("task-cache-refused-{task}"),
    };
    let (d, p) = (d.clone(), p.clone());
    in_background(name, move || {
        remove_now(&d, &p, task);
    });
}

/// Every `task_cache` directory that exists for a task in `w`, for sizing.
pub fn dirs(d: &Daemon, w: &mason_engine::World) -> Vec<PathBuf> {
    w.tasks
        .values()
        .filter_map(|t| match target(d, d.project(t.project)?, t.id.0)? {
            Ok(p) if std::fs::symlink_metadata(&p).is_ok() => Some(p),
            _ => None,
        })
        .collect()
}

/// The directory MASON owns for `task` (`MASON_TASK_CACHE`), created now, as text for the
/// environment. Creation is best effort: a step that needs it will say so itself.
pub fn own_dir(d: &Daemon, task: u64) -> String {
    let p = d.cfg.task_cache_dir(task);
    let _ = std::fs::create_dir_all(&p);
    p.to_string_lossy().into_owned()
}

/// Remove the directory MASON owns for `task`. Only ever the path MASON built under its own
/// data directory, and never a symlink.
pub fn remove_own_now(d: &Daemon, task: u64) -> bool {
    let p = d.cfg.task_cache_dir(task);
    if !std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_dir()) {
        return false;
    }
    match std::fs::remove_dir_all(&p) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("task {task}: removing {} failed: {e}", p.display());
            false
        }
    }
}

/// Remove it in the background (see [`in_background`]).
pub fn remove_own_in_background(d: &Arc<Daemon>, task: u64) {
    let name = format!("own-cache-{}", d.cfg.task_cache_dir(task).display());
    let d = d.clone();
    in_background(name, move || {
        remove_own_now(&d, task);
    });
}

/// The sweep's part for the owned directories: each one whose task landed or was canceled (or
/// failed more than the keep days ago) and has no job. Never one whose task is running.
pub fn sweep_own(d: &Arc<Daemon>, w: &mason_engine::World) -> usize {
    let Ok(rd) = std::fs::read_dir(d.cfg.data_dir.join("c")) else {
        return 0;
    };
    let now = crate::daemon::now_ms();
    let mut n = 0;
    for e in rd.flatten() {
        let Some(id) = e.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let Some(t) = w.tasks.get(&TaskId(id)) else {
            continue;
        };
        let keep_days = d
            .project(t.project)
            .and_then(|p| p.task_cache_keep_days)
            .unwrap_or(DEFAULT_KEEP_DAYS);
        let go = match t.state {
            State::Landed | State::Canceled => true,
            State::Failed => expired(t.state, last_step_ms(w, t.id), now, keep_days),
            _ => false,
        };
        if go && !d.has_job_for_task(t.id) {
            remove_own_in_background(d, id);
            n += 1;
        }
    }
    n
}

/// Days a canceled or failed task's directory is kept after its last step, unless the project
/// says otherwise (`task_cache_keep_days`).
pub const DEFAULT_KEEP_DAYS: u64 = 7;

/// Is a canceled or failed task's directory old enough to go? Counted from the task's last
/// step, and never while the task has a job (a revived task is running again).
pub fn expired(state: State, last_step_ms: u64, now_ms: u64, keep_days: u64) -> bool {
    matches!(state, State::Canceled | State::Failed)
        && now_ms.saturating_sub(last_step_ms) > keep_days.saturating_mul(86_400_000)
}

/// When the task last started a step (when it entered its state, if it never did).
pub fn last_step_ms(w: &mason_engine::World, task: TaskId) -> u64 {
    w.step_runs
        .values()
        .filter(|r| r.task == task)
        .map(|r| r.started_at.0)
        .max()
        .unwrap_or_else(|| w.tasks.get(&task).map_or(0, |t| t.state_entered_at.0))
}

/// The sweep's part: the directories of landed tasks that are still there and that no running
/// job uses, and those of canceled and failed tasks older than `task_cache_keep_days`. Returns
/// how many removals were started.
pub fn sweep(d: &Arc<Daemon>, w: &mason_engine::World) -> usize {
    let mut n = 0;
    let now = crate::daemon::now_ms();
    for t in w.tasks.values() {
        let Some(p) = d.project(t.project) else {
            continue;
        };
        let go = match t.state {
            State::Landed => true,
            State::Canceled | State::Failed => {
                let last = last_step_ms(w, t.id);
                expired(
                    t.state,
                    last,
                    now,
                    p.task_cache_keep_days.unwrap_or(DEFAULT_KEEP_DAYS),
                )
            }
            _ => false,
        };
        if !go || p.task_cache.is_none() || d.has_job_for_task(t.id) {
            continue;
        }
        if let Some(Ok(path)) = target(d, p, t.id.0) {
            if std::fs::symlink_metadata(&path).is_ok() {
                remove_in_background(d, p, t.id.0);
                n += 1;
            }
        }
    }
    n
}

/// First line of the `.cargo/config.toml` MASON writes, so a later run knows the file is its own.
const CARGO_CONFIG_MARK: &str = "# Written by MASON: this task's build directory. Not committed.";

/// The text of the cargo config that points `[build] target-dir` at `dir`. The path is a TOML
/// basic string, so `\` and `"` and control characters are escaped.
pub fn cargo_config_text(dir: &str) -> String {
    let mut q = String::new();
    for c in dir.chars() {
        match c {
            '\\' => q.push_str("\\\\"),
            '"' => q.push_str("\\\""),
            '\n' => q.push_str("\\n"),
            '\r' => q.push_str("\\r"),
            '\t' => q.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                q.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => q.push(c),
        }
    }
    format!("{CARGO_CONFIG_MARK}\n[build]\ntarget-dir = \"{q}\"\n")
}

fn git_out(wt: &Path, args: &[&str]) -> Result<(bool, String), String> {
    let o = mason_landing::git::command_in(wt)
        .args(args)
        .current_dir(wt)
        .output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    Ok((
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).trim().to_string(),
    ))
}

/// Point cargo in the checkout `wt` at `task`'s build directory by writing an untracked
/// `.cargo/config.toml` (a config-file `target-dir`, not `CARGO_TARGET_DIR`: sccache hashes every
/// `CARGO_*` variable) and listing it in the repository's `info/exclude`. Returns whether a file
/// was written. A repository that tracks its own `.cargo/config.toml` keeps it (`Ok(false)`).
pub fn write_cargo_config(
    wt: &Path,
    template: &str,
    task: u64,
    home: &Path,
    keep: &[PathBuf],
) -> Result<bool, String> {
    let dir = check_path(&expand(template, task, home), home, keep)
        .map_err(|why| format!("task_cache directory refused: {why}"))?;
    let rel = ".cargo/config.toml";
    let (tracked, _) = git_out(wt, &["ls-files", "--error-unmatch", "--", rel])?;
    if tracked {
        return Ok(false);
    }
    let file = wt.join(rel);
    if let Ok(old) = std::fs::read_to_string(&file) {
        if !old.starts_with(CARGO_CONFIG_MARK) {
            return Ok(false); // someone else's untracked file
        }
    }
    let (ok, ex) = git_out(wt, &["rev-parse", "--git-path", "info/exclude"])?;
    if !ok || ex.is_empty() {
        return Err("git would not say where info/exclude is".into());
    }
    let ex = wt.join(ex);
    let cur = std::fs::read_to_string(&ex).unwrap_or_default();
    if !cur.lines().any(|l| l.trim() == "/.cargo/config.toml") {
        if let Some(parent) = ex.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let sep = if cur.is_empty() || cur.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        std::fs::write(&ex, format!("{cur}{sep}/.cargo/config.toml\n"))
            .map_err(|e| format!("{}: {e}", ex.display()))?;
    }
    std::fs::create_dir_all(wt.join(".cargo")).map_err(|e| e.to_string())?;
    std::fs::write(&file, cargo_config_text(&dir.to_string_lossy()))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(true)
}

/// [`write_cargo_config`] for a task's worktree, when its project has a `task_cache`. Logged,
/// never fatal.
pub fn point_cargo_at_task_cache(d: &Daemon, p: &ProjectCfg, task: u64, wt: &Path) {
    let Some(t) = p.task_cache.as_ref() else {
        return;
    };
    match write_cargo_config(wt, t, task, &home(), &keep_list(d, p)) {
        Ok(true) => {}
        Ok(false) => eprintln!(
            "task {task}: {} has its own .cargo/config.toml; leaving it",
            wt.display()
        ),
        Err(e) => eprintln!(
            "task {task}: no .cargo/config.toml in {}: {e}",
            wt.display()
        ),
    }
}

/// Clone `src` to `dst` with APFS copy-on-write, keeping mtimes (`cp -c -R -p`). `dst` must not
/// exist. On a system without `cp -c` this fails, and the caller goes on cold.
pub fn apfs_clone(src: &Path, dst: &Path) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("APFS clones are macOS only".into());
    }
    let o = std::process::Command::new("/bin/cp")
        .args(["-c", "-R", "-p"])
        .arg(src)
        .arg(dst)
        .output()
        .map_err(|e| format!("cp: {e}"))?;
    if o.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

/// What [`seed_from`] did.
#[derive(Debug, PartialEq)]
pub enum Seeded {
    /// Cloned from this directory.
    From(PathBuf),
    /// Nothing done, and why.
    Skipped(String),
    /// The clone failed; the task builds cold.
    Failed(String),
}

/// Seed `dest` (a task's build directory, which must not exist) from the first of `sources`
/// whose commit is `base`. `sources` are `(commit, build directory)` pairs. The clone goes to a
/// sibling and is renamed into place, so a failed or killed clone leaves no half directory.
/// `clone` is [`apfs_clone`] outside tests.
pub fn seed_from(
    dest: &Path,
    base: &str,
    sources: &[(String, PathBuf)],
    clone: &dyn Fn(&Path, &Path) -> Result<(), String>,
) -> Seeded {
    if std::fs::symlink_metadata(dest).is_ok() {
        return Seeded::Skipped("the directory already exists".into());
    }
    // A build of any other commit is never used: see decision 0552 on mtimes.
    let Some((_, src)) = sources
        .iter()
        .find(|(c, dir)| c == base && dir.is_dir() && dir != dest)
    else {
        return Seeded::Skipped("no warm build of the base commit".into());
    };
    let Some(name) = dest.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return Seeded::Skipped("the directory has no name".into());
    };
    let tmp = dest.with_file_name(format!(".{name}.seeding"));
    if let Some(parent) = dest.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return Seeded::Failed(format!("{}: {e}", parent.display()));
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    if let Err(e) = clone(src, &tmp) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Seeded::Failed(e);
    }
    match std::fs::rename(&tmp, dest) {
        Ok(()) => Seeded::From(src.clone()),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Seeded::Failed(format!("{}: {e}", dest.display()))
        }
    }
}

fn head_of(dir: &Path) -> Option<String> {
    let (ok, h) = git_out(dir, &["rev-parse", "HEAD"]).ok()?;
    (ok && !h.is_empty()).then_some(h)
}

/// When the project's `task_cache_seed` is on and the task's directory does not exist yet, clone
/// a landing build of the commit `wt` is at into it. Logged, never fatal.
pub fn seed_task_cache(d: &Daemon, p: &ProjectCfg, task: u64, wt: &Path) {
    if !p.task_cache_seed {
        return;
    }
    let Some(t) = p.task_cache.as_ref() else {
        return;
    };
    let Some(Ok(dest)) = target(d, p, task) else {
        return;
    };
    if std::fs::symlink_metadata(&dest).is_ok() {
        return;
    }
    let Some(base) = head_of(wt) else {
        return;
    };
    let h = home();
    let prefix = format!("{}-b", p.id);
    let mut sources = Vec::new();
    if let Ok(rd) = std::fs::read_dir(d.cfg.landing_dir()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with(&prefix) {
                continue;
            }
            let lwt = e.path();
            // Only a landing checkout with no edits: its build is then of exactly its HEAD.
            let clean =
                git_out(&lwt, &["status", "--porcelain"]).is_ok_and(|(ok, o)| ok && o.is_empty());
            let (Some(c), true) = (head_of(&lwt), clean) else {
                continue;
            };
            let dir = PathBuf::from(expand_name(t, &name, &h));
            if check_path(&dir.to_string_lossy(), &h, &keep_list(d, p)).is_ok() {
                sources.push((c, dir));
            }
        }
    }
    match seed_from(&dest, &base, &sources, &apfs_clone) {
        Seeded::From(src) => eprintln!(
            "task {task}: build directory cloned from {} ({})",
            src.display(),
            &base[..base.len().min(10)]
        ),
        Seeded::Skipped(why) => eprintln!("task {task}: build directory not seeded: {why}"),
        Seeded::Failed(e) => {
            eprintln!("task {task}: seeding the build directory failed, going cold: {e}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/Users/me")
    }
    fn keep() -> Vec<PathBuf> {
        vec![
            PathBuf::from("/Users/me/git/proj"),
            PathBuf::from("/Users/me/Library/mason/w"),
        ]
    }
    fn chk(s: &str) -> Result<PathBuf, Refused> {
        check_path(s, &home(), &keep())
    }

    #[test]
    fn only_objects_of_older_hashes_are_pruned_and_a_running_build_keeps_its_files() {
        let now = 10_000_000_000u64;
        let old = now - 2 * OBJECT_GRACE_MS;
        let f = |n: &str, t: u64| (n.to_string(), t);
        let files = vec![
            f("mason_daemon-aaa.x-cgu.0.rcgu.o", old),
            f("mason_daemon-aaa.x-cgu.1.rcgu.o", old),
            f("mason_daemon-bbb.x-cgu.0.rcgu.o", old + 5),
            f("mason_core-ccc.y-cgu.0.rcgu.o", old),
            // an older set that is still being written, and a file that is no object
            f("mason_core-ddd.y-cgu.0.rcgu.o", now - 1000),
            f("libmason_core-ccc.rlib", old - 9),
        ];
        let mut gone = stale_objects(&files, now);
        gone.sort();
        assert_eq!(
            gone,
            vec![
                "mason_daemon-aaa.x-cgu.0.rcgu.o".to_string(),
                "mason_daemon-aaa.x-cgu.1.rcgu.o".to_string(),
            ]
        );
    }

    #[test]
    fn pruning_a_directory_removes_only_object_files() {
        let t = tempfile::tempdir().unwrap();
        let deps = t.path().join("debug/deps");
        std::fs::create_dir_all(&deps).unwrap();
        for n in ["k-1.a.rcgu.o", "k-2.a.rcgu.o", "libk-1.rlib"] {
            std::fs::write(deps.join(n), b"x").unwrap();
        }
        let n = prune_objects(t.path(), u64::MAX / 4);
        assert!(n <= 1);
        assert!(deps.join("libk-1.rlib").exists());
        assert_eq!(prune_objects(&t.path().join("none"), 0), 0);
    }

    #[test]
    fn keeps_objects_of_an_executable_still_in_deps() {
        let t = tempfile::tempdir().unwrap();
        let deps = t.path().join("debug/deps");
        std::fs::create_dir_all(&deps).unwrap();
        let write = |n: &str, secs: u64| {
            let f = std::fs::File::create(deps.join(n)).unwrap();
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            f.set_modified(at).unwrap();
        };
        // An older hash that can still be run, the crate's newest set, and an older hash
        // whose executable is gone.
        write("backtrace_lines-aaaa1111", 1_000);
        write("backtrace_lines-aaaa1111.a.rcgu.o", 1_000);
        write("backtrace_lines-bbbb2222.a.rcgu.o", 2_000);
        write("backtrace_lines-cccc3333.a.rcgu.o", 1_000);
        assert_eq!(prune_objects(t.path(), u64::MAX / 4), 1);
        assert!(deps.join("backtrace_lines-aaaa1111.a.rcgu.o").exists());
        assert!(deps.join("backtrace_lines-bbbb2222.a.rcgu.o").exists());
        assert!(!deps.join("backtrace_lines-cccc3333.a.rcgu.o").exists());
    }

    #[test]
    fn a_good_path_passes() {
        let e = expand("$HOME/.cache/mason-target/{task}", 7, &home());
        assert_eq!(e, "/Users/me/.cache/mason-target/7");
        assert_eq!(chk(&e), Ok(PathBuf::from(&e)));
        assert_eq!(expand("${HOME}/c/{task}", 3, &home()), "/Users/me/c/3");
        assert_eq!(expand("~/c/{task}", 3, &home()), "/Users/me/c/3");
    }

    #[test]
    fn a_path_that_expands_to_nothing_is_refused() {
        assert_eq!(chk(""), Err(Refused::Empty));
        assert_eq!(chk("  "), Err(Refused::Empty));
        let e = expand("$MASON_SURELY_UNSET_VARIABLE", 1, &home());
        assert_eq!(chk(&e), Err(Refused::Empty));
    }

    #[test]
    fn a_path_with_dot_dot_is_refused() {
        assert_eq!(chk("/Users/me/.cache/../x"), Err(Refused::DotDot));
        assert_eq!(chk("/Users/me/.cache/.."), Err(Refused::DotDot));
    }

    #[test]
    fn a_relative_path_is_refused() {
        assert_eq!(chk("cache/7"), Err(Refused::Relative));
    }

    #[test]
    fn the_home_directory_and_its_parents_are_refused() {
        for p in ["/Users/me", "/Users", "/"] {
            assert_eq!(chk(p), Err(Refused::Home), "{p}");
        }
    }

    #[test]
    fn the_project_or_a_parent_of_it_is_refused() {
        assert!(matches!(
            chk("/Users/me/git/proj"),
            Err(Refused::Protected(_))
        ));
        assert!(matches!(chk("/Users/me/git"), Err(Refused::Protected(_))));
    }

    #[test]
    fn a_worktree_or_a_parent_of_one_is_refused() {
        assert!(matches!(
            chk("/Users/me/Library/mason/w"),
            Err(Refused::Protected(_))
        ));
        assert!(matches!(
            chk("/Users/me/Library/mason"),
            Err(Refused::Protected(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let r = check_path(link.to_str().unwrap(), &home(), &[]);
        assert_eq!(r, Err(Refused::Symlink));
        assert!(check_path(real.to_str().unwrap(), &home(), &[]).is_ok());
    }

    #[test]
    fn a_canceled_or_failed_directory_goes_only_after_the_keep_days() {
        let day = 86_400_000;
        let now = 100 * day;
        for s in [State::Canceled, State::Failed] {
            assert!(expired(s, now - 8 * day, now, 7), "{s:?} older than 7 days");
            assert!(!expired(s, now - 6 * day, now, 7), "{s:?} younger");
            assert!(
                !expired(s, now - 7 * day, now, 7),
                "{s:?} exactly at the limit"
            );
        }
        // A task that is alive again, or landed (handled elsewhere), is never "expired".
        for s in [State::Queued, State::Developing, State::Landed] {
            assert!(!expired(s, 0, now, 7), "{s:?}");
        }
    }

    #[test]
    fn the_template_must_name_the_task() {
        assert!(check_template("$HOME/c/{task}").is_ok());
        assert!(check_template("$HOME/c").is_err());
        assert!(check_template("").is_err());
    }

    fn touch(dir: &Path, name: &str, at_ms: u64) {
        let f = std::fs::File::create(dir.join(name)).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(at_ms))
            .unwrap();
    }

    /// A landing slot and a `base-*` directory prune the same way a task's does: the older hash's
    /// set goes, the newest stays.
    #[test]
    fn stale_sets_go_from_a_landing_slot_and_a_base_directory() {
        let t = tempfile::tempdir().unwrap();
        let now = 10 * 24 * 3600 * 1000;
        for name in ["mason-b0", "base-cargo-workspace"] {
            let deps = t.path().join(name).join("debug").join("deps");
            std::fs::create_dir_all(&deps).unwrap();
            touch(&deps, "mason_core-aaaa.1.rcgu.o", now - 5 * 3600 * 1000);
            touch(&deps, "mason_core-aaaa.2.rcgu.o", now - 5 * 3600 * 1000);
            touch(&deps, "mason_core-bbbb.1.rcgu.o", now - 3600 * 1000);
            touch(&deps, "libmason_core-bbbb.rlib", now - 3600 * 1000);
            let r = prepare_dir(
                &t.path().join(name),
                now,
                DEPS_LIMIT_BYTES,
                &|_| Some(4096),
                &mut |_| panic!("not over the limit"),
            );
            assert_eq!(r, Prepared::Pruned(2));
            let mut left: Vec<String> = std::fs::read_dir(&deps)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            left.sort();
            assert_eq!(
                left,
                ["libmason_core-bbbb.rlib", "mason_core-bbbb.1.rcgu.o"]
            );
        }
    }

    /// A directory over the limit is renamed aside without being listed, the build sees no
    /// `deps`, and the background removal is asked for once, with the renamed path.
    #[test]
    fn a_removal_holds_none_of_the_callers_streams() {
        // `output` pipes only the streams a command has not set itself.
        let sh = |c: std::process::Command| {
            let mut c = c;
            let o = c.args(["-c", "echo out; echo err >&2"]).output().unwrap();
            (o.stdout.is_empty(), o.stderr.is_empty())
        };
        let new = || std::process::Command::new("/bin/sh");
        assert_eq!(sh(new()), (false, false));
        assert_eq!(sh(silent(new())), (true, true));
    }

    #[test]
    fn a_directory_over_the_limit_is_renamed_aside_and_removed_once() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("mason-b0");
        let deps = dir.join("debug").join("deps");
        std::fs::create_dir_all(&deps).unwrap();
        touch(&deps, "x-aaaa.1.rcgu.o", 1);
        let mut removed = vec![];
        let r = prepare_dir(
            &dir,
            99,
            DEPS_LIMIT_BYTES,
            &|_| Some(25 * 1024 * 1024),
            &mut |p| removed.push(p),
        );
        let aside = t.path().join(".removing-mason-b0-99");
        assert_eq!(
            r,
            Prepared::RenamedAside {
                size: 25 * 1024 * 1024,
                aside: aside.clone()
            }
        );
        assert_eq!(removed, std::slice::from_ref(&aside));
        assert!(!dir.exists(), "the build starts with no deps at all");
        assert!(aside.join("debug/deps/x-aaaa.1.rcgu.o").exists());
        // Nothing there: nothing to do and nothing removed.
        let r = prepare_dir(&dir, 100, DEPS_LIMIT_BYTES, &|_| None, &mut |_| panic!());
        assert_eq!(r, Prepared::Absent);
    }

    const H: u64 = 3600 * 1000;

    fn names(deps: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(deps)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    /// A full-workspace landing slot's live `deps` was 2.2 to 3.4 MB: that size is pruned, never
    /// renamed aside, and nothing is handed to the background removal.
    #[test]
    fn a_two_point_four_megabyte_directory_is_pruned_not_renamed() {
        let t = tempfile::tempdir().unwrap();
        let now = 10 * 24 * H;
        let dir = t.path().join("mason-slot-2");
        let deps = dir.join("debug").join("deps");
        std::fs::create_dir_all(&deps).unwrap();
        touch(&deps, "mason_core-aaaa.1.rcgu.o", now - 5 * H);
        touch(&deps, "mason_core-bbbb.1.rcgu.o", now - H);
        let r = prepare_dir(
            &dir,
            now,
            DEPS_LIMIT_BYTES,
            &|_| Some(2_400_000),
            &mut |_| panic!("a 2.4 MB directory is not removed"),
        );
        assert_eq!(r, Prepared::Pruned(1));
        assert!(dir.exists());
        assert_eq!(names(&deps), ["mason_core-bbbb.1.rcgu.o"]);
    }

    /// The bound itself is still listed and pruned; one byte over is renamed with every file
    /// untouched, so nothing was listed or pruned in it (a prune would have removed the old set).
    #[test]
    fn over_the_hard_bound_is_renamed_without_a_prune_and_at_it_is_pruned() {
        let t = tempfile::tempdir().unwrap();
        let now = 10 * 24 * H;
        let mk = |name: &str| {
            let deps = t.path().join(name).join("debug").join("deps");
            std::fs::create_dir_all(&deps).unwrap();
            touch(&deps, "foo-aaaa.1.rcgu.o", now - 5 * H);
            touch(&deps, "foo-bbbb.1.rcgu.o", now - H);
            deps
        };
        let at = mk("at");
        let r = prepare_dir(
            at.parent().unwrap().parent().unwrap(),
            now,
            DEPS_LIMIT_BYTES,
            &|_| Some(DEPS_LIMIT_BYTES),
            &mut |_| panic!("not over the bound"),
        );
        assert_eq!(r, Prepared::Pruned(1));
        let over = mk("over");
        let mut removed = vec![];
        let r = prepare_dir(
            over.parent().unwrap().parent().unwrap(),
            now,
            DEPS_LIMIT_BYTES,
            &|_| Some(DEPS_LIMIT_BYTES + 1),
            &mut |p| removed.push(p),
        );
        let Prepared::RenamedAside { aside, .. } = r else {
            panic!("{r:?}");
        };
        assert_eq!(removed, std::slice::from_ref(&aside));
        assert_eq!(
            names(&aside.join("debug/deps")),
            ["foo-aaaa.1.rcgu.o", "foo-bbbb.1.rcgu.o"]
        );
    }

    /// Pruning a directory in the size range the old limit renamed keeps the newest set of every
    /// crate, its rlib and anything that is not an object, and removes only older sets.
    #[test]
    fn pruning_a_large_live_directory_keeps_the_newest_set() {
        let t = tempfile::tempdir().unwrap();
        let now = 10 * 24 * H;
        let dir = t.path().join("mason-slot-1");
        let deps = dir.join("debug").join("deps");
        std::fs::create_dir_all(&deps).unwrap();
        for c in ["a", "b", "c"] {
            for n in 0..5 {
                touch(&deps, &format!("{c}-old.{n}.rcgu.o"), now - 9 * H);
                touch(&deps, &format!("{c}-new.{n}.rcgu.o"), now - 2 * H);
            }
            touch(&deps, &format!("lib{c}-new.rlib"), now - 2 * H);
        }
        // A set written within the grace period is not stale yet, and neither is its crate's
        // previous one.
        touch(&deps, "d-old.0.rcgu.o", now - 2 * H);
        touch(&deps, "d-new.0.rcgu.o", now - 1000);
        let r = prepare_dir(
            &dir,
            now,
            DEPS_LIMIT_BYTES,
            &|_| Some(3_400_000),
            &mut |_| panic!("not over the bound"),
        );
        assert_eq!(r, Prepared::Pruned(15));
        let left = names(&deps);
        assert_eq!(left.len(), 15 + 3 + 2);
        assert!(left
            .iter()
            .all(|f| !f.contains("-old.") || f.starts_with('d')));
        assert!(left.contains(&"libb-new.rlib".to_string()));
    }

    /// The bound sits between what a full-workspace build holds live (3.4 MB, measured) and
    /// what stalled compiles (12.9 MB).
    #[test]
    fn the_bound_is_above_a_live_workspace_and_below_a_stall() {
        const { assert!(DEPS_LIMIT_BYTES > 3_400_000 * 2) };
        const { assert!(DEPS_LIMIT_BYTES < 12_900_000) };
    }

    #[test]
    fn shared_directories_are_sized_and_flagged() {
        let t = tempfile::tempdir().unwrap();
        for n in ["7", "wt", ".removing-wt-1"] {
            std::fs::create_dir_all(t.path().join(n).join("debug/deps")).unwrap();
        }
        std::fs::create_dir_all(t.path().join("mason-b0")).unwrap(); // never built: no deps
        let v = shared_deps_sizes(t.path());
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].0, "wt");
        assert!(deps_note("x", DEPS_LIMIT_BYTES + 1).contains("OVER"));
        assert!(!deps_note("x", 10).contains("OVER"));
    }

    /// A removal already queued or running is not started again, and removals never overlap.
    /// Ordered by channels, not by time.
    #[test]
    fn a_removal_is_not_started_twice_and_they_run_one_at_a_time() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc::channel;
        static RAN: AtomicUsize = AtomicUsize::new(0);
        static RUNNING: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        let work = || {
            let now = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
            MOST.fetch_max(now, Ordering::SeqCst);
            RAN.fetch_add(1, Ordering::SeqCst);
            RUNNING.fetch_sub(1, Ordering::SeqCst);
        };
        // The first holds its slot until told to go.
        let (go_tx, go_rx) = channel::<()>();
        let (started_tx, started_rx) = channel::<()>();
        let (end_tx, end_rx) = channel::<()>();
        in_background("test-dedupe-a".into(), move || {
            started_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            work();
        });
        started_rx.recv().unwrap();
        // Same name while it runs: dropped. Another name: queued behind it.
        in_background("test-dedupe-a".into(), work);
        in_background("test-dedupe-b".into(), move || {
            work();
            end_tx.send(()).unwrap();
        });
        go_tx.send(()).unwrap();
        end_rx.recv().unwrap();
        assert_eq!(RAN.load(Ordering::SeqCst), 2);
        assert_eq!(MOST.load(Ordering::SeqCst), 1);
    }

    /// The tests of one binary run many daemons in one process, and each one's first task has
    /// the same number: each daemon's directory must still go. Ordered by channels, not by time.
    #[test]
    fn two_daemons_with_the_same_task_number_both_remove_their_directory() {
        use std::sync::mpsc::channel;
        mason_landing::git::keep_global_config();
        let daemon = |root: &Path| {
            Daemon::start(crate::config::DaemonConfig::new(
                root.join("d"),
                root.join("c"),
                PathBuf::from("/usr/bin/false"),
                PathBuf::from("/usr/bin/false"),
            ))
            .unwrap()
        };
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (a, b) = (daemon(a.path()), daemon(b.path()));
        let (dir_a, dir_b) = (own_dir(&a, 0), own_dir(&b, 0));
        // Hold the lane, so neither removal can finish before the other is asked for.
        let (go_tx, go_rx) = channel::<()>();
        let (started_tx, started_rx) = channel::<()>();
        in_background("test-hold-own".into(), move || {
            started_tx.send(()).unwrap();
            go_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();
        remove_own_in_background(&a, 0);
        remove_own_in_background(&b, 0);
        go_tx.send(()).unwrap();
        // A removal leaves `BUSY` when it is done, so none left means all that were taken ran.
        while BUSY
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.starts_with("own-cache-"))
        {
            std::thread::yield_now();
        }
        let left = (Path::new(&dir_a).exists(), Path::new(&dir_b).exists());
        assert_eq!(left, (false, false), "a removal was dropped as a repeat");
    }

    fn repo() -> PathBuf {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "mason-cc-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&d).unwrap();
        for a in [
            &["init", "-q"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "t"],
            &["commit", "-q", "--allow-empty", "-m", "x"],
        ] {
            assert!(git_out(&d, a).unwrap().0);
        }
        d
    }

    #[test]
    fn the_cargo_config_text_escapes_the_path() {
        let t = cargo_config_text("/a b/\"q\"/c\\d");
        assert!(t.contains("target-dir = \"/a b/\\\"q\\\"/c\\\\d\""), "{t}");
    }

    #[test]
    fn a_task_worktree_gets_an_untracked_cargo_config() {
        let wt = repo();
        let h = home();
        assert_eq!(
            write_cargo_config(&wt, "$HOME/.cache/t/{task}", 9, &h, &keep()),
            Ok(true)
        );
        let t = std::fs::read_to_string(wt.join(".cargo/config.toml")).unwrap();
        assert!(t.contains("target-dir = \"/Users/me/.cache/t/9\""), "{t}");
        assert_eq!(git_out(&wt, &["status", "--porcelain"]).unwrap().1, "");
        // Again: same file, one exclude line.
        assert_eq!(
            write_cargo_config(&wt, "$HOME/.cache/t/{task}", 9, &h, &keep()),
            Ok(true)
        );
        let ex = std::fs::read_to_string(wt.join(".git/info/exclude")).unwrap();
        assert_eq!(ex.matches("/.cargo/config.toml").count(), 1);
        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn a_tracked_cargo_config_is_kept_byte_for_byte() {
        let wt = repo();
        std::fs::create_dir_all(wt.join(".cargo")).unwrap();
        let mine = "[build]\njobs = 3\n";
        std::fs::write(wt.join(".cargo/config.toml"), mine).unwrap();
        assert!(git_out(&wt, &["add", ".cargo/config.toml"]).unwrap().0);
        assert_eq!(
            write_cargo_config(&wt, "/x/{task}", 9, &home(), &keep()),
            Ok(false)
        );
        assert_eq!(
            std::fs::read_to_string(wt.join(".cargo/config.toml")).unwrap(),
            mine
        );
        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn a_refused_directory_writes_nothing() {
        let wt = repo();
        assert!(write_cargo_config(&wt, "cache/{task}", 9, &home(), &keep()).is_err());
        assert!(!wt.join(".cargo").exists());
        let _ = std::fs::remove_dir_all(&wt);
    }

    fn fake_build(root: &Path) -> PathBuf {
        let src = root.join("mason-b0");
        std::fs::create_dir_all(src.join("debug/incremental")).unwrap();
        let f = src.join("debug/libx.rlib");
        std::fs::write(&f, "x").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(old)
            .unwrap();
        src
    }

    fn mtime(dir: &Path) -> std::time::SystemTime {
        std::fs::metadata(dir.join("debug/libx.rlib"))
            .unwrap()
            .modified()
            .unwrap()
    }

    fn copy_all(src: &Path, dst: &Path) -> Result<(), String> {
        let o = std::process::Command::new("/bin/cp")
            .args(["-R", "-p"])
            .arg(src)
            .arg(dst)
            .output()
            .map_err(|e| e.to_string())?;
        o.status.success().then_some(()).ok_or("cp failed".into())
    }

    #[test]
    fn a_new_directory_is_made_from_a_build_of_the_base_with_mtimes_kept() {
        let r = tempfile::tempdir().unwrap();
        let src = fake_build(r.path());
        let dest = r.path().join("7");
        let got = seed_from(&dest, "abc", &[("abc".into(), src.clone())], &copy_all);
        assert_eq!(got, Seeded::From(src.clone()));
        assert_eq!(mtime(&src), mtime(&dest));
        assert!(dest.join("debug/incremental").is_dir());
        assert!(!r.path().join(".7.seeding").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_real_clone_keeps_mtimes() {
        let r = tempfile::tempdir().unwrap();
        let src = fake_build(r.path());
        let dest = r.path().join("8");
        match seed_from(&dest, "abc", &[("abc".into(), src.clone())], &apfs_clone) {
            Seeded::From(_) => assert_eq!(mtime(&src), mtime(&dest)),
            // A volume without clones: the task goes cold, and nothing is left.
            Seeded::Failed(_) => assert!(!dest.exists()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn another_commit_or_an_existing_directory_makes_nothing() {
        let r = tempfile::tempdir().unwrap();
        let src = fake_build(r.path());
        let dest = r.path().join("7");
        let got = seed_from(&dest, "abc", &[("other".into(), src.clone())], &copy_all);
        assert!(matches!(got, Seeded::Skipped(_)));
        assert!(!dest.exists());
        std::fs::create_dir_all(&dest).unwrap();
        let got = seed_from(&dest, "abc", &[("abc".into(), src)], &copy_all);
        assert!(matches!(got, Seeded::Skipped(_)));
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    }

    #[test]
    fn a_failed_clone_leaves_nothing_and_is_reported() {
        let r = tempfile::tempdir().unwrap();
        let src = fake_build(r.path());
        let dest = r.path().join("7");
        let bad = |_: &Path, t: &Path| {
            std::fs::create_dir_all(t).unwrap();
            Err("no clones here".to_string())
        };
        let got = seed_from(&dest, "abc", &[("abc".into(), src)], &bad);
        assert_eq!(got, Seeded::Failed("no clones here".into()));
        assert!(!dest.exists() && !r.path().join(".7.seeding").exists());
    }

    /// An incremental directory `name` last touched at `at_ms`, with an object file when
    /// `compiled`.
    fn incr(build: &Path, name: &str, compiled: bool, at_ms: u64) {
        let dir = build.join("debug/incremental").join(name);
        let session = dir.join("s-aaaa-bbbb-cccc");
        std::fs::create_dir_all(&session).unwrap();
        touch(&session, "dep-graph.bin", at_ms);
        if compiled {
            touch(&session, "unit.o", at_ms);
        }
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(at_ms);
        for d in [&session, &dir] {
            std::fs::File::open(d).unwrap().set_modified(at).unwrap();
        }
    }

    /// The three newest of a crate and kind stay (a library with two feature sets and its test
    /// harness), check-only ones are counted apart, and one touched within the grace period
    /// stays however many are newer. A build about to start prunes them.
    #[test]
    fn stale_incremental_directories_go_and_live_variants_stay() {
        let t = tempfile::tempdir().unwrap();
        let now = 100 * 24 * H;
        let dir = t.path().join("mason-b0");
        std::fs::create_dir_all(dir.join("debug/deps")).unwrap();
        for i in 1..=5u64 {
            incr(
                &dir,
                &format!("mason_daemon-compiled{i}"),
                true,
                now - (10 - i) * H,
            );
        }
        for i in 1..=4u64 {
            incr(
                &dir,
                &format!("mason_daemon-checked0{i}"),
                false,
                now - (10 - i) * H,
            );
        }
        for i in 1..=4u64 {
            incr(&dir, &format!("busy-compiled0{i}"), true, now - 1000 - i);
        }
        incr(&dir, "mason_core-onlyone01", true, now - 90 * H);
        incr(&dir, "not a crate dir", true, now - 90 * H);
        let mut removed = vec![];
        let r = prepare_dir(&dir, now, DEPS_LIMIT_BYTES, &|_| Some(4096), &mut |p| {
            removed.push(p)
        });
        assert_eq!(r, Prepared::Pruned(0));
        assert_eq!(removed.len(), 1, "one removal for the whole directory");
        assert_eq!(removed[0].parent(), Some(t.path()));
        assert_eq!(
            names(&removed[0]),
            [
                "mason_daemon-checked01",
                "mason_daemon-compiled1",
                "mason_daemon-compiled2"
            ]
        );
        assert_eq!(names(&dir.join("debug/incremental")).len(), 15 - 3);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_incremental_directory_is_left() {
        let t = tempfile::tempdir().unwrap();
        let now = 100 * 24 * H;
        let other = t.path().join("elsewhere");
        for i in 1..=5u64 {
            incr(&other, &format!("k-compiled{i}"), true, now - (10 - i) * H);
        }
        let dir = t.path().join("7");
        std::fs::create_dir_all(dir.join("debug")).unwrap();
        std::os::unix::fs::symlink(
            other.join("debug/incremental"),
            dir.join("debug/incremental"),
        )
        .unwrap();
        assert_eq!(prune_incremental(&dir, now, &mut |_| panic!()), 0);
        assert_eq!(names(&other.join("debug/incremental")).len(), 5);
    }

    #[test]
    fn build_directories_are_told_apart_by_name() {
        let k = |n: &str| build_kind(n, &["mason", "star"]);
        assert_eq!(k("4143"), BuildKind::Task);
        for n in ["mason-b0", "star-post12", "mason-postland"] {
            assert_eq!(k(n), BuildKind::Landing, "{n}");
        }
        assert_eq!(k("base-r91"), BuildKind::Comparison(91));
        for n in ["wt", "base-cargo-workspace"] {
            assert_eq!(k(n), BuildKind::Shared, "{n}");
        }
        for n in ["tmp", "zz-incr0", "mason-bx", "other-b1", "mason"] {
            assert_eq!(k(n), BuildKind::Unknown, "{n}");
        }
    }

    #[test]
    fn removal_still_refuses_paths_outside_the_template() {
        assert!(chk("/Users/me").is_err());
        assert!(chk("/Users/me/git/proj").is_err());
        assert!(chk("relative/7").is_err());
        assert_eq!(expand_name("/c/{task}", "mason-b0", &home()), "/c/mason-b0");
    }

    #[test]
    fn a_build_directory_in_use_or_holding_a_passed_build_is_not_renamed() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("wt");
        std::fs::create_dir_all(dir.join("debug")).unwrap();
        let lock = std::fs::File::create(dir.join("debug").join(".cargo-lock")).unwrap();
        let go = |built: bool, used: bool| {
            prepare_unused(&dir, 1, 10, &|_| Some(11), built, &|| used, &mut |_| {})
        };
        assert_eq!(go(true, false), None, "a passed build's programs stay");
        assert_eq!(go(false, true), None, "a command's programs stay");
        lock.lock().unwrap();
        assert_eq!(go(false, false), None, "a build is running in it");
        lock.unlock().unwrap();
        assert!(dir.exists());
        // Windows renames no directory that holds an open file.
        drop(lock);
        assert!(matches!(
            go(false, false),
            Some(Prepared::RenamedAside { size: 11, .. })
        ));
        assert!(!dir.exists());
    }
}
