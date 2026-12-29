// SPDX-License-Identifier: GPL-3.0-or-later

//! Making the exit-script coverage map (decision 1657): the job that measures scripts on a runner,
//! and the daemon's background pass that asks for it.
//!
//! The job (`masond exitcov-job`) builds the workspace with `-C instrument-coverage` in the
//! checkout's own `target/` (the scripts run `target/debug/...` by that path), runs each script it
//! was given with a profile directory of its own and, on Linux, under `strace`, and writes the
//! scripts' entries to `exitcov-<shard>.kv`. The pass decides what needs measuring (scripts the
//! last map does not answer for, by the same rules as a selection), splits that by weight over
//! runners, asks for the runs, and merges what comes back with the entries it carries over.

use crate::exitcov::{
    changed_items, decide, diff_files, executed, file_in, is_runnable, now_secs, script_hash,
    script_hashes, traced_reads, Entry, ExitMap, Skip, MAX_AGE_SECS,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Scripts measured at once on one runner: none. They bind ports and share `target/`.
/// Runners at once for one map, so the account's job limit is not eaten.
const WAVE: usize = 4;

/// Most runners one map uses. They run [`WAVE`] at a time and each wave's results are kept before
/// the next starts, so more of them cost wall time, not work already done (decision 1763).
const MAX_SHARDS: usize = 24;

/// Runner time one shard is planned for, in seconds. A script under coverage and `strace` runs
/// about half as long again as its weight says.
const SHARD_SECS: f64 = 70.0 * 60.0;
const SLOWDOWN: f64 = 1.5;

/// How long one script may run under measurement (seconds), as the runner's own limit.
const SCRIPT_LIMIT_SECS: u64 = 900;

/// How long a shard measures before it stops and returns what it has (seconds): inside
/// [`REMOTE_LIMIT`], which also covers the instrumented build and the upload.
const BUDGET_SECS: u64 = 85 * 60;

/// How long one remote run may last.
const REMOTE_LIMIT: Duration = Duration::from_secs(2 * 3600);

/// A script that ran over its limit is not tried again for this long (seconds): it ran over it
/// once and nothing says it will not again, and each try costs a runner its whole limit.
const OVER_LIMIT_HOLD_SECS: u64 = 3 * 24 * 3600;

/// A script that exited red under measurement is not tried again for this long (seconds).
const RED_HOLD_SECS: u64 = 24 * 3600;

/// An entry measured longer ago than this is measured again, after the scripts with no entry.
const REFRESH_AFTER_SECS: u64 = MAX_AGE_SECS / 2;

/// An affected script is measured before its entry is old only when what changed of what it ran
/// is at most this many functions or files,
const EARLY_ITEMS: usize = 5;

/// each of them one that at most a tenth of the map's scripts (or this many) ran or opened: not
/// start-up code.
const EARLY_SHARED: usize = 2;

/// The most runner hours a day the passes may use (`[exitcov] runner_hours_a_day` of
/// `daemon.toml`).
pub const RUNNER_HOURS_A_DAY: u64 = 20;

/// What a shard is charged for beside its scripts: the instrumented build and the upload.
pub const SHARD_OVERHEAD_SECS: u64 = 10 * 60;

/// The least time between two rebuilds while the map still lacks scripts (seconds).
const INCOMPLETE_GAP_SECS: u64 = 2 * 3600;

/// The file listing what to measure: `<shard> <script>` per line.
pub const TODO: &str = "exitcov-todo.txt";

/// What the runner runs: the daemon's own job, built apart from the instrumented workspace.
/// `strace` is installed when the image lacks it (the map is useless for non-Rust files without
/// it, and the job refuses to make one on Linux then).
pub const REMOTE_COMMAND: &str = "(command -v strace >/dev/null 2>&1 || sudo apt-get install -y strace >/dev/null 2>&1 || true); \
rustup component add llvm-tools && \
CARGO_TARGET_DIR=target/exitcov-job cargo build -q -p mason-daemon --bin masond && \
target/exitcov-job/debug/masond exitcov-job";

fn result_name(shard: usize) -> String {
    format!("exitcov-{shard}.kv")
}

// ---- the job ----------------------------------------------------------------------------------

/// Is `strace` here and able to follow children with a seccomp filter?
fn strace_flags() -> Option<Vec<&'static str>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    for flags in [vec!["--seccomp-bpf", "-f"], vec!["-f"]] {
        let ok = Command::new("strace")
            .args(&flags)
            .args(["-qq", "-e", "trace=openat", "-o", "/dev/null", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return Some(flags);
        }
    }
    None
}

/// Run `cmd` to its end or `limit`; on the limit its whole process group is killed.
pub(crate) fn run_limited(cmd: &mut Command, limit: Duration) -> Result<Option<i32>, String> {
    let mut child = mason_platform::process::spawn_group(cmd).map_err(|e| e.to_string())?;
    let end = Instant::now() + limit;
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(st) => return Ok(st.code()),
            None if Instant::now() >= end => {
                let _ = mason_platform::process::signal_group(
                    child.id(),
                    mason_platform::process::Signal::Kill,
                );
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// `llvm-profdata` and `llvm-cov`: the toolchain's `llvm-tools` component, or the pair named by
/// `MASON_LLVM_PROFDATA` and `MASON_LLVM_COV` (a machine that has the tools elsewhere).
fn llvm_tools() -> Option<(PathBuf, PathBuf)> {
    if let (Some(p), Some(c)) = (
        std::env::var_os("MASON_LLVM_PROFDATA"),
        std::env::var_os("MASON_LLVM_COV"),
    ) {
        return Some((p.into(), c.into()));
    }
    crate::covmap::llvm_tools()
}

/// What one job needs.
pub struct JobCfg<'a> {
    /// The checkout (the repository root).
    pub root: &'a Path,
    pub commit: &'a str,
    /// Scripts to measure, as repository paths.
    pub todo: &'a [String],
    pub work_dir: &'a Path,
    pub budget: Duration,
    pub say: &'a dyn Fn(&str),
}

/// Build instrumented, then measure each script of the todo list. Stops starting scripts when the
/// budget is spent. A script that exits red, or runs over its limit, is left out of the map (it
/// then runs whole in every selection): what it covered is not what it covers when it works.
pub fn run_job(j: &JobCfg) -> Result<ExitMap, String> {
    let (profdata, cov) = llvm_tools().ok_or("the llvm-tools component is missing")?;
    let root = std::fs::canonicalize(j.root).map_err(|e| e.to_string())?;
    let flags = "-C instrument-coverage";
    let trace_flags = strace_flags();
    if cfg!(target_os = "linux") && trace_flags.is_none() {
        return Err(
            "strace is not usable here, so the files scripts open cannot be measured".into(),
        );
    }
    let tracked: BTreeSet<String> = crate::exitcov::git_in_dir(&root, &["ls-files"], None)?
        .lines()
        .map(String::from)
        .collect();
    (j.say)("building the workspace with coverage");
    let built = Command::new("cargo")
        .args([
            "build",
            "--workspace",
            "--all-targets",
            "--message-format=json",
        ])
        .current_dir(&root)
        .env("RUSTFLAGS", flags)
        .env_remove("CARGO_TARGET_DIR")
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo build: {e}"))?;
    if !built.status.success() {
        return Err("the coverage build failed".into());
    }
    let objects: Vec<String> = crate::covmap::executables(&String::from_utf8_lossy(&built.stdout))
        .into_iter()
        .map(|e| e.path)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut map = ExitMap {
        commit: j.commit.to_string(),
        made_at: now_secs(),
        traced: trace_flags.is_some(),
        ..ExitMap::default()
    };
    let started = Instant::now();
    let mut failures = vec![];
    for (n, script) in j.todo.iter().enumerate() {
        if started.elapsed() >= j.budget {
            (j.say)(&format!(
                "out of time: {} scripts not measured",
                j.todo.len() - n
            ));
            break;
        }
        let began = Instant::now();
        let r = measure(
            &root,
            script,
            n,
            j.work_dir,
            &objects,
            &profdata,
            &cov,
            trace_flags.as_deref(),
            &tracked,
        );
        let secs = began.elapsed().as_secs();
        match r {
            Ok(mut e) => {
                (j.say)(&format!(
                    "{script}: {} functions, {} files, {} opened ({secs} s)",
                    e.fns.len(),
                    e.files.len(),
                    e.reads.len()
                ));
                e.commit = j.commit.to_string();
                e.at = now_secs();
                e.secs = secs;
                map.scripts.insert(script.clone(), e);
            }
            Err(e) => {
                (j.say)(&format!("{script}: not measured: {e} ({secs} s)"));
                if let Ok(text) = std::fs::read_to_string(root.join(script)) {
                    map.skipped.insert(
                        script.clone(),
                        Skip {
                            hash: script_hash(&text),
                            at: now_secs(),
                            secs,
                            why: e.chars().take(300).collect(),
                        },
                    );
                }
                failures.push(format!("{script}: {e}"));
            }
        }
    }
    (j.say)(&format!(
        "{} measured, {} not ({} s)",
        map.scripts.len(),
        failures.len(),
        started.elapsed().as_secs()
    ));
    // The scripts that cannot be measured are listed, so they can be seen (and found in the log).
    for (p, k) in &map.skipped {
        (j.say)(&format!("not measurable: {p}: {}", k.why));
    }
    if map.scripts.is_empty() && !j.todo.is_empty() && !map.skipped.values().any(Skip::over_limit) {
        return Err(format!(
            "no script could be measured; first: {}",
            failures.first().map_or("none ran", String::as_str)
        ));
    }
    Ok(map)
}

#[allow(clippy::too_many_arguments)]
fn measure(
    root: &Path,
    script: &str,
    n: usize,
    work: &Path,
    objects: &[String],
    profdata: &Path,
    cov: &Path,
    strace: Option<&[&str]>,
    tracked: &BTreeSet<String>,
) -> Result<Entry, String> {
    let text = std::fs::read_to_string(root.join(script)).map_err(|e| e.to_string())?;
    let dir = work.join(format!("s{n}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let trace = dir.join("trace.txt");
    let log = std::fs::File::create(dir.join("out.log")).map_err(|e| e.to_string())?;
    let log2 = log.try_clone().map_err(|e| e.to_string())?;
    let mut c = match strace {
        Some(f) => {
            let mut c = Command::new("strace");
            c.args(f)
                .args([
                    "-y",
                    "-qq",
                    "-s",
                    "512",
                    "-e",
                    "trace=openat,open,execve",
                    "-o",
                ])
                .arg(&trace)
                .arg("bash")
                .arg(script);
            c
        }
        None => {
            let mut c = Command::new("bash");
            c.arg(script);
            c
        }
    };
    c.current_dir(root)
        .env("LLVM_PROFILE_FILE", dir.join("p-%p-%m.profraw"))
        .env("RUSTFLAGS", "-C instrument-coverage")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("MASON_TESTS_ALREADY_RAN")
        // The cargo parts are what most coverage is; once is enough of a repetition.
        .env("MASON_EXIT_REPEAT", "1")
        .env("MASON_SKIP_SWIFT", "1")
        .env("MASON_SKIP_COMPOSE", "1")
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log2);
    match run_limited(&mut c, Duration::from_secs(SCRIPT_LIMIT_SECS))? {
        Some(0) => {}
        Some(code) => {
            let tail = std::fs::read_to_string(dir.join("out.log")).unwrap_or_default();
            let tail: Vec<&str> = tail.lines().rev().take(3).collect();
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!(
                "exited {code}: {}",
                tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
            ));
        }
        None => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("over {SCRIPT_LIMIT_SECS} s"));
        }
    }
    let reads = match strace {
        Some(_) => traced_reads(
            &std::fs::read_to_string(&trace).unwrap_or_default(),
            root,
            tracked,
        ),
        None => BTreeSet::new(),
    };
    let raws: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "profraw"))
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let (fns, files) = if raws.is_empty() {
        (BTreeSet::new(), BTreeSet::new())
    } else {
        let list = dir.join("profraws.txt");
        std::fs::write(&list, raws.join("\n")).map_err(|e| e.to_string())?;
        let merged = dir.join("merged.profdata");
        let st = Command::new(profdata)
            .args(["merge", "-sparse", "-f"])
            .arg(&list)
            .arg("-o")
            .arg(&merged)
            .output()
            .map_err(|e| format!("llvm-profdata: {e}"))?;
        if !st.status.success() {
            return Err("llvm-profdata merge failed".into());
        }
        let mut export = Command::new(cov);
        export
            .args(["export", "--format=text", "-instr-profile"])
            .arg(&merged)
            .arg("-ignore-filename-regex=(/\\.cargo/|/\\.rustup/|/rustc/)");
        let mut it = objects.iter();
        if let Some(first) = it.next() {
            export.arg(first);
        }
        for o in it {
            export.arg(format!("-object={o}"));
        }
        let out = export.output().map_err(|e| format!("llvm-cov: {e}"))?;
        if !out.status.success() {
            return Err("llvm-cov export failed".into());
        }
        executed(&String::from_utf8_lossy(&out.stdout), root)
    };
    // The profiles are large: keep none past their script.
    let _ = std::fs::remove_dir_all(&dir);
    Ok(Entry {
        hash: script_hash(&text),
        fns,
        files,
        reads,
        ..Entry::default()
    })
}

/// `masond exitcov-job`: measure this shard's scripts in the current directory's checkout and write
/// `exitcov-<shard>.kv`. The commit comes from `MASON_EXITCOV_COMMIT`, the shard from
/// `MASON_EXITCOV_SHARD` (`i/n`, default `1/1`), the list from [`TODO`]. Returns the exit code.
pub fn job_main() -> i32 {
    let Ok(cwd) = std::env::current_dir() else {
        return 2;
    };
    let Ok(commit) = std::env::var("MASON_EXITCOV_COMMIT") else {
        eprintln!("exitcov-job: MASON_EXITCOV_COMMIT is not set");
        return 2;
    };
    let shard: usize = std::env::var("MASON_EXITCOV_SHARD")
        .ok()
        .and_then(|s| s.split('/').next().and_then(|i| i.parse().ok()))
        .unwrap_or(1);
    let budget = std::env::var("MASON_EXITCOV_BUDGET_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(BUDGET_SECS);
    let file = std::env::var("MASON_EXITCOV_TODO").unwrap_or_else(|_| TODO.into());
    let todo: Vec<String> = std::fs::read_to_string(cwd.join(&file))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (i, p) = l.split_once(' ')?;
            (i.parse::<usize>().ok()? == shard && is_runnable(p)).then(|| p.to_string())
        })
        .collect();
    let r = run_job(&JobCfg {
        root: &cwd,
        commit: &commit,
        todo: &todo,
        work_dir: &cwd.join("target/exitcov-prof"),
        budget: Duration::from_secs(budget),
        say: &|l| eprintln!("exitcov-job: {l}"),
    });
    match r {
        Ok(m) => match std::fs::write(cwd.join(result_name(shard)), m.encode()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("exitcov-job: cannot write the result: {e}");
                1
            }
        },
        Err(e) => {
            eprintln!("exitcov-job: {e}");
            1
        }
    }
}

// ---- planning ---------------------------------------------------------------------------------

/// Seconds a script takes: what a finished run of it took (`finished`,
/// [`crate::exitcov::exit_times`]), else the weights files (`sNN seconds` lines; measured ones
/// win). A script none of them names is taken as 60 s by the callers.
pub fn weights(
    read: &dyn Fn(&str) -> Option<String>,
    finished: &BTreeMap<String, u64>,
) -> BTreeMap<String, u64> {
    let mut w = BTreeMap::new();
    for f in [
        "scripts/exit/weights.txt",
        "scripts/exit/weights.measured.txt",
    ] {
        for l in read(f).unwrap_or_default().lines() {
            let mut it = l.split_whitespace();
            if let (Some(n), Some(s)) = (it.next(), it.next().and_then(|s| s.parse().ok())) {
                w.insert(n.to_string(), s);
            }
        }
    }
    w.extend(finished.iter().map(|(n, s)| (n.clone(), *s)));
    w
}

/// Why a script is on a rebuild's list, in the order a rebuild takes them and spends the day's
/// hours: a script with no entry first, then one whose text changed, then one that was tried and
/// could not be measured and is due another try, then an entry that has grown old, and last one a
/// code change since its entry may have altered and that pays to measure early.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// A full test never ran it (task 3746).
    CutOff,
    Unmapped,
    Edited,
    Retry,
    Aged,
    Affected,
}

impl Why {
    pub fn word(self) -> &'static str {
        match self {
            Why::CutOff => "never ran in a full test",
            Why::Unmapped => "not in the map",
            Why::Edited => "text changed",
            Why::Affected => "code it ran changed",
            Why::Aged => "entry is old",
            Why::Retry => "could not be measured before",
        }
    }
}

/// What a rebuild has to do: the current text hash of every script, what to measure and why, and
/// what is held back.
#[derive(Debug, Default)]
pub struct Assess {
    /// Every runnable script of the tip -> [`script_hash`].
    pub hashes: BTreeMap<String, u64>,
    pub todo: BTreeMap<String, Why>,
    /// Scripts whose entry may be out of date after a change since it was measured. They are in
    /// `todo` only when old or when it pays to measure them early (decision 3471); the merge keeps
    /// such an entry at its old commit, which marks it, unless it is measured again.
    pub affected: BTreeSet<String>,
    /// Scripts not tried, because a try failed recently: path -> why that try failed.
    pub held: BTreeMap<String, String>,
}

fn hold_secs(k: &Skip) -> u64 {
    if k.over_limit() {
        OVER_LIMIT_HOLD_SECS
    } else {
        RED_HOLD_SECS
    }
}

/// The part of [`assess`] that needs no repository history: scripts with no entry or a changed
/// text, entries that have grown old, and tried-and-failed scripts coming due again.
pub fn needs(
    old: Option<&ExitMap>,
    hashes: &BTreeMap<String, u64>,
    now: u64,
) -> (BTreeMap<String, Why>, BTreeMap<String, String>) {
    let (mut todo, mut held) = (BTreeMap::new(), BTreeMap::new());
    for (p, h) in hashes {
        let entry = old.and_then(|m| m.scripts.get(p));
        let mut why = match entry {
            Some(e) if e.hash == *h => {
                if now.saturating_sub(e.at) >= REFRESH_AFTER_SECS {
                    Some(Why::Aged)
                } else {
                    None
                }
            }
            Some(_) => Some(Why::Edited),
            None => Some(Why::Unmapped),
        };
        if let (Some(w), Some(k)) = (why, old.and_then(|m| m.skipped.get(p))) {
            // The same text was tried and could not be measured.
            if k.hash == *h {
                if now.saturating_sub(k.at) < hold_secs(k) {
                    held.insert(p.clone(), k.why.clone());
                    why = None;
                } else if w == Why::Unmapped {
                    why = Some(Why::Retry);
                }
            }
        }
        if let Some(w) = why {
            todo.insert(p.clone(), w);
        }
    }
    (todo, held)
}

/// Decide what the rebuild of `tip` measures, from the last map (`old`). A script with an entry is
/// asked, by the rules a selection uses, whether a change since the commit the entry stands at
/// reaches it; the entries do not all stand at one commit, since a rebuild that did not reach a
/// script leaves its entry where it was. `Err` when git cannot say.
pub fn assess(
    run: crate::exitcov::Git,
    old: Option<&ExitMap>,
    tip: &str,
    now: u64,
) -> Result<Assess, String> {
    let hashes = script_hashes(run, tip)?;
    let every: BTreeSet<String> = hashes.keys().cloned().collect();
    let mut a = Assess {
        hashes,
        ..Assess::default()
    };
    let mut early = BTreeSet::new();
    if let Some(m) = old {
        // Item -> how many scripts of the map ran or opened it.
        let mut shared: BTreeMap<&str, usize> = BTreeMap::new();
        for e in m.scripts.values() {
            let all: BTreeSet<&str> = e
                .fns
                .iter()
                .chain(&e.files)
                .chain(&e.reads)
                .map(String::as_str)
                .collect();
            for i in all {
                *shared.entry(i).or_default() += 1;
            }
        }
        let few = (m.scripts.len() / 10).max(EARLY_SHARED);
        let mut groups: BTreeMap<&str, BTreeMap<String, Entry>> = BTreeMap::new();
        for (p, e) in &m.scripts {
            if a.hashes.get(p) == Some(&e.hash) {
                groups
                    .entry(e.commit.as_str())
                    .or_default()
                    .insert(p.clone(), e.clone());
            }
        }
        for (c, es) in groups {
            if c == tip {
                continue;
            }
            let sub = ExitMap {
                commit: c.to_string(),
                made_at: m.made_at,
                traced: m.traced,
                scripts: es.clone(),
                skipped: BTreeMap::new(),
            };
            match decide(run, Some(&sub), c, tip, None) {
                Ok((sel, _)) => a.affected.extend(
                    sel.scripts(&every)
                        .into_iter()
                        .filter(|s| es.contains_key(s)),
                ),
                Err(_) => a.affected.extend(es.keys().cloned()),
            }
            let show = |p: &str, new: bool| {
                run(
                    &["show", &format!("{}:{p}", if new { tip } else { c })],
                    None,
                )
                .unwrap_or_default()
            };
            let Ok(diffs) = diff_files(run, c, tip) else {
                continue;
            };
            early.extend(
                changed_items(&sub, &diffs, &show)
                    .into_iter()
                    .filter(|(_, items)| {
                        items.len() <= EARLY_ITEMS
                            && items
                                .iter()
                                .all(|i| shared.get(i.as_str()).is_some_and(|n| *n <= few))
                    })
                    .map(|(s, _)| s),
            );
        }
    }
    let (mut todo, held) = needs(old, &a.hashes, now);
    for s in a.affected.intersection(&early) {
        // A try of this text that failed lately is not repeated.
        let failed = old.and_then(|m| m.skipped.get(s)).is_some_and(|k| {
            a.hashes.get(s) == Some(&k.hash) && now.saturating_sub(k.at) < hold_secs(k)
        });
        if !held.contains_key(s) && !failed {
            todo.entry(s.clone()).or_insert(Why::Affected);
        }
    }
    a.todo = todo;
    a.held = held;
    Ok(a)
}

/// Split `todo` over runners by the seconds each is expected to take, heaviest first onto the
/// lightest: (shard count, `(shard, script)` lines with shards from 1). A runner measures its
/// lines in the order given and stops when its time is spent, so within a runner they are in the
/// order of [`Why`], and the quick ones before the slow ones of a kind.
///
/// `known`: seconds a script took to measure before (traced), which beats the weights files' plain
/// run time, itself scaled by [`SLOWDOWN`]; a script in neither weighs a minute.
pub fn plan(
    todo: &BTreeMap<String, Why>,
    weights: &BTreeMap<String, u64>,
    known: &BTreeMap<String, u64>,
) -> (usize, Vec<(usize, String)>) {
    let weight = |p: &str| script_secs(p, weights, known);
    let total: f64 = todo.keys().map(|p| weight(p)).sum();
    let n = ((total / SHARD_SECS).ceil() as usize).clamp(1, MAX_SHARDS);
    let mut order: Vec<&String> = todo.keys().collect();
    order.sort_by(|a, b| weight(b).total_cmp(&weight(a)).then(a.cmp(b)));
    let mut load = vec![0f64; n];
    let mut shards: Vec<Vec<&String>> = vec![vec![]; n];
    for p in order {
        let i = (0..n)
            .min_by(|a, b| load[*a].total_cmp(&load[*b]))
            .unwrap_or(0);
        load[i] += weight(p);
        shards[i].push(p);
    }
    let mut out = vec![];
    for (i, mut s) in shards.into_iter().enumerate() {
        s.sort_by(|a, b| {
            todo[*a]
                .cmp(&todo[*b])
                .then(weight(a).total_cmp(&weight(b)))
                .then(a.cmp(b))
        });
        out.extend(s.into_iter().map(|p| (i + 1, p.clone())));
    }
    (n, out)
}

/// The seconds a script is planned for.
fn script_secs(p: &str, weights: &BTreeMap<String, u64>, known: &BTreeMap<String, u64>) -> f64 {
    if let Some(s) = known.get(p).filter(|s| **s > 0) {
        return *s as f64;
    }
    let name = p.rsplit('/').next().unwrap_or(p).trim_end_matches(".sh");
    weights.get(name).copied().unwrap_or(60) as f64 * SLOWDOWN
}

// ---- the daily bound ------------------------------------------------------------------------

/// `[exitcov] runner_hours_a_day` of a `daemon.toml` text.
pub fn parse_runner_hours(text: &str) -> Result<u64, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    match doc.get("exitcov").and_then(|t| t.get("runner_hours_a_day")) {
        None => Ok(RUNNER_HOURS_A_DAY),
        Some(v) => v
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| {
                "daemon.toml: exitcov.runner_hours_a_day must be a whole number".to_string()
            }),
    }
}

/// The bound in seconds, from `config_dir`; the default when the file cannot be used.
fn day_limit_secs(config_dir: &Path) -> u64 {
    let hours = match std::fs::read_to_string(config_dir.join("daemon.toml")) {
        Ok(t) => parse_runner_hours(&t).unwrap_or_else(|e| {
            tracing::warn!("{e}");
            RUNNER_HOURS_A_DAY
        }),
        Err(_) => RUNNER_HOURS_A_DAY,
    };
    hours.saturating_mul(3600)
}

fn spend_file(dir: &Path) -> PathBuf {
    dir.join("spend.kv")
}

/// The runs of the last day: (when, runner seconds).
fn spends(dir: &Path, now: u64) -> Vec<(u64, u64)> {
    std::fs::read_to_string(spend_file(dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (at, s) = l.split_once(' ')?;
            Some((at.parse().ok()?, s.parse().ok()?))
        })
        .filter(|(at, _)| now.saturating_sub(*at) < 24 * 3600)
        .collect()
}

/// Runner seconds used in the 24 hours before `now`.
pub fn spent(dir: &Path, now: u64) -> u64 {
    spends(dir, now).iter().map(|(_, s)| s).sum()
}

/// Record a run of `secs` runner seconds.
pub fn charge(dir: &Path, now: u64, secs: u64) {
    let mut all = spends(dir, now);
    all.push((now, secs));
    let text: String = all.iter().map(|(a, s)| format!("{a} {s}\n")).collect();
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(spend_file(dir), text);
}

/// Cut `todo` to what `left_secs` of runner time cover, shard overhead included: in the order of
/// [`Why`], the oldest measurement first within one, stopping at the first that does not fit.
/// Returns (what to measure, what is left).
pub fn within_bound(
    todo: &BTreeMap<String, Why>,
    old: Option<&ExitMap>,
    weights: &BTreeMap<String, u64>,
    known: &BTreeMap<String, u64>,
    left_secs: u64,
) -> (BTreeMap<String, Why>, BTreeMap<String, Why>) {
    let at = |p: &str| old.and_then(|m| m.scripts.get(p)).map_or(0, |e| e.at);
    let mut order: Vec<(&String, Why)> = todo.iter().map(|(p, w)| (p, *w)).collect();
    order.sort_by_key(|(p, w)| (*w, at(p), *p));
    let (mut taken, mut left) = (BTreeMap::new(), BTreeMap::new());
    let mut secs = 0f64;
    for (p, w) in order {
        let next = secs + script_secs(p, weights, known);
        let shards = (next / SHARD_SECS).ceil().max(1.0);
        if left.is_empty() && next + shards * SHARD_OVERHEAD_SECS as f64 <= left_secs as f64 {
            secs = next;
            taken.insert(p.clone(), w);
        } else {
            left.insert(p.clone(), w);
        }
    }
    (taken, left)
}

/// What the status says of the scripts the bound left out.
pub fn left_text(left: &BTreeMap<String, Why>, limit_secs: u64) -> String {
    let mut by: BTreeMap<Why, usize> = BTreeMap::new();
    for w in left.values() {
        *by.entry(*w).or_default() += 1;
    }
    let parts: Vec<String> = by
        .iter()
        .map(|(w, n)| format!("{n} {}", w.word()))
        .collect();
    format!(
        "the daily bound of {} runner hours is reached: {} scripts left to measure ({})\n",
        limit_secs / 3600,
        left.len(),
        parts.join(", ")
    )
}

fn left_file(dir: &Path) -> PathBuf {
    dir.join("left.txt")
}

fn save_left(dir: &Path, left: &BTreeMap<String, Why>, limit_secs: u64) {
    if left.is_empty() {
        let _ = std::fs::remove_file(left_file(dir));
    } else {
        let text = left_text(left, limit_secs);
        tracing::info!("exit-script coverage map: {}", text.trim_end());
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(left_file(dir), text);
    }
}

/// The map of `tip` from the last map, what was assessed and what the shards measured.
///
/// - An entry of the last map is kept when its script still exists with the same text and it was
///   measured less than [`MAX_AGE_SECS`] ago, whether or not this rebuild reached the script
///   (decision 1763); a script with a changed text or none is dropped. A script measured now takes
///   the new entry.
/// - A kept entry that nothing since changed (not in `assess.affected`) moves up to `tip`. One
///   that a change may have altered and was not measured again stays at the commit it was
///   measured at; while there is one, the map's own commit stays where the last map's was, so that
///   a selection counts every file changed since as moved.
/// - `made_at` is `now`; each entry has its own `at`, and it is that which ages it out.
pub fn merge(
    tip: &str,
    now: u64,
    old: Option<&ExitMap>,
    asm: &Assess,
    measured: &[ExitMap],
) -> ExitMap {
    let fresh_now = |p: &str| measured.iter().any(|x| x.scripts.contains_key(p));
    let mut m = ExitMap {
        commit: tip.to_string(),
        made_at: now,
        traced: !measured.is_empty() && measured.iter().all(|x| x.traced),
        ..ExitMap::default()
    };
    if measured.is_empty() {
        m.traced = old.is_some_and(|p| p.traced);
    }
    let mut stale = false;
    if let Some(p) = old {
        // Everything measured with tracing and carried keeps it; a mixed map is untraced.
        if !measured.is_empty() && !p.traced {
            m.traced = false;
        }
        for (s, e) in &p.scripts {
            if asm.hashes.get(s) != Some(&e.hash)
                || fresh_now(s)
                || now.saturating_sub(e.at) > MAX_AGE_SECS
            {
                continue;
            }
            let mut e = e.clone();
            if asm.affected.contains(s) {
                stale = true;
            } else {
                e.commit = tip.to_string();
            }
            m.scripts.insert(s.clone(), e);
        }
        if stale {
            m.commit = p.commit.clone();
        }
        for (s, k) in &p.skipped {
            if asm.hashes.get(s) == Some(&k.hash) {
                m.skipped.insert(s.clone(), k.clone());
            }
        }
    }
    for x in measured {
        for (s, e) in &x.scripts {
            m.scripts.insert(s.clone(), e.clone());
            m.skipped.remove(s);
        }
        for (s, k) in &x.skipped {
            if asm.hashes.get(s) == Some(&k.hash) && !m.scripts.contains_key(s) {
                m.skipped.insert(s.clone(), k.clone());
            }
        }
    }
    m
}

/// What `mason status`-style readers show of the map: how many scripts it answers for, and the
/// ones that cannot be measured with the reason. `total`: the runnable scripts of the commit it
/// was made for, when known.
pub fn status_text(m: &ExitMap, total: Option<usize>, now: u64) -> String {
    let mut s = match total {
        Some(n) => format!(
            "exit coverage map at {}: {} of {n} scripts measured\n",
            &m.commit[..m.commit.len().min(12)],
            m.scripts.len()
        ),
        None => format!(
            "exit coverage map at {}: {} scripts measured\n",
            &m.commit[..m.commit.len().min(12)],
            m.scripts.len()
        ),
    };
    if let Some(t) = m.oldest_at() {
        s.push_str(&format!(
            "oldest measurement {} h ago, map last updated {} h ago\n",
            now.saturating_sub(t) / 3600,
            now.saturating_sub(m.made_at) / 3600
        ));
    }
    s.push_str(&format!(
        "{} scripts could not be measured (they run in every selection):\n",
        m.skipped.len()
    ));
    for (p, k) in &m.skipped {
        s.push_str(&format!("  {p}: {} ({} s)\n", k.why, k.secs));
    }
    if m.skipped.is_empty() {
        s.push_str("  none\n");
    }
    s
}

// ---- the daemon's pass --------------------------------------------------------------------------

/// Failures in a row that raise an alert.
const ALERT_AFTER: u32 = 3;

fn state_file(dir: &Path) -> PathBuf {
    dir.join("state.kv")
}

fn load_state(dir: &Path) -> crate::covmap::RunState {
    std::fs::read_to_string(state_file(dir))
        .map(|t| crate::covmap::RunState::decode(&t))
        .unwrap_or_default()
}

fn save_state(dir: &Path, s: &crate::covmap::RunState) {
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join("state.kv.tmp");
    let _ = std::fs::write(&tmp, s.encode()).and_then(|()| std::fs::rename(&tmp, state_file(dir)));
}

/// The file whose presence asks for a map now (`masond exitcov-request` makes it).
pub fn request_file(dir: &Path) -> PathBuf {
    dir.join("request")
}

/// `masond exitcov-request [--data-dir D]`: ask the running daemon for a map now.
pub fn request_main(data_dir: &Path) -> i32 {
    let dir = data_dir.join("exitcov");
    let _ = std::fs::create_dir_all(&dir);
    match std::fs::write(request_file(&dir), format!("{}\n", now_secs())) {
        Ok(()) => {
            println!(
                "asked for an exit-script coverage map; the daemon starts it within a minute \
                 (progress: {})",
                dir.join("remote").display()
            );
            0
        }
        Err(e) => {
            eprintln!("cannot write {}: {e}", request_file(&dir).display());
            1
        }
    }
}

/// `masond exitcov-select [--map FILE] BASE HEAD`: in the repository of the current directory, print
/// what a change from BASE to HEAD (any tree-ish) selects, and why, from the map in FILE (default:
/// the daemon's, under `--data-dir D`). With `--check`: what a develop check runs of the change
/// (decision 1709), the scripts it adds or edits, whatever the map holds. For checking a selection
/// by hand; it changes nothing.
pub fn select_main(args: &[String], default_data: &Path) -> i32 {
    let mut map_file = file_in(&default_data.join("exitcov"));
    let mut rest = vec![];
    let mut check = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--check" => check = true,
            "--map" => map_file = it.next().map(PathBuf::from).unwrap_or(map_file),
            "--data-dir" => {
                map_file = it
                    .next()
                    .map_or(map_file, |d| file_in(&Path::new(d).join("exitcov")))
            }
            _ => rest.push(a.as_str()),
        }
    }
    let [base, head] = rest[..] else {
        eprintln!("usage: masond exitcov-select [--check] [--map FILE | --data-dir D] BASE HEAD");
        return 2;
    };
    let map = std::fs::read_to_string(&map_file)
        .ok()
        .and_then(|t| ExitMap::decode(&t));
    let Ok(cwd) = std::env::current_dir() else {
        return 2;
    };
    let run = |a: &[&str], i: Option<&[u8]>| crate::exitcov::git_in_dir(&cwd, a, i);
    if check {
        let changed = run(
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--diff-filter=d",
                base,
                head,
            ],
            None,
        );
        return match changed {
            Ok(o) => {
                let own: Vec<String> = o
                    .lines()
                    .filter(|p| crate::exitcov::is_runnable(p))
                    .map(String::from)
                    .collect();
                let sel = crate::exitcov::check_selection(&own, &[]);
                println!("{}", crate::exitcov::check_words(&sel));
                for p in sel.picked.keys() {
                    println!("{p}");
                }
                0
            }
            Err(e) => {
                eprintln!("exitcov-select: {e}");
                1
            }
        };
    }
    match decide(&run, map.as_ref(), base, head, None) {
        Ok((sel, _)) => {
            println!("{}", sel.summary());
            print!("{}", sel.render());
            0
        }
        Err(e) => {
            eprintln!("exitcov-select: {e}");
            1
        }
    }
}

static MADE_AT: std::sync::LazyLock<crate::statcache::StatCache<Option<u64>>> =
    std::sync::LazyLock::new(crate::statcache::StatCache::new);

/// The map file's `made_at`, decoded again only when the file is replaced (the map is 31 MB and
/// the alert pass asks every 5 s while runs fail).
fn made_at_of(cache: &crate::statcache::StatCache<Option<u64>>, file: &Path) -> Option<u64> {
    cache
        .get(file, |p| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|t| ExitMap::decode(&t))
                .map(|m| m.made_at)
        })
        .and_then(|v| *v)
}

/// What the alert says of the failure: the error and when it happened, or, for a refresh a
/// restart cut off (`out_since` with no live record), that.
pub fn error_text(st: &crate::covmap::RunState, live_record: bool) -> String {
    if st.out_since > 0 && !live_record {
        return "the last refresh was cut off by a restart".to_string();
    }
    if st.last_fail == 0 {
        return st.last_error.clone();
    }
    format!(
        "{} at {}",
        st.last_error,
        mason_core::introspect::utc_minute(st.last_fail * 1000)
    )
}

/// The alert, if map runs keep failing: (key, kind, text).
pub fn alerts(d: &crate::daemon::Daemon) -> Vec<(String, String, String)> {
    let dir = d.cfg.data_dir.join("exitcov");
    let st = load_state(&dir);
    let waiting = st.waiting_text(now_secs());
    if st.failures < ALERT_AFTER && waiting.is_none() {
        return vec![];
    }
    let made = made_at_of(&MADE_AT, &file_in(&dir));
    let age = match made {
        Some(t) => format!(
            "the map on disk is {} old",
            mason_core::progress_text::duration(now_secs().saturating_sub(t) * 1000)
        ),
        None => "there is no map on disk".to_string(),
    };
    if let Some(w) = waiting {
        return vec![(
            "exitcov".to_string(),
            "exitcov".to_string(),
            format!(
                "The exit-script coverage map is {w}; {age}, so every task runs {} exit scripts \
                 the map has no answer for.",
                if made.is_some() { "the" } else { "all" },
            ),
        )];
    }
    vec![(
        "exitcov".to_string(),
        "exitcov".to_string(),
        format!(
            "The exit-script coverage map could not be made {} times in a row ({}); {age}, so \
             every task runs {} exit scripts the map has no answer for. The next try is in {} s.",
            st.failures,
            error_text(
                &st,
                !crate::remote::live_run_ids(&dir.join("remote"), "exitcov-").is_empty()
            ),
            if made.is_some() { "the" } else { "all" },
            (st.last_fail + st.backoff_secs()).saturating_sub(now_secs())
        ),
    )]
}

/// Look every few seconds for a request, and once an hour (`debt_interval`) whether a map is due
/// on each project's base branch.
pub fn spawn(d: &std::sync::Arc<crate::daemon::Daemon>) {
    // A wait saved by an earlier daemon is over: nothing is queued after a start.
    crate::covmap::clear_wait(&d.cfg.data_dir.join("exitcov"));
    let every = d.cfg.debt_interval;
    if every.is_zero() {
        return;
    }
    let dir = d.cfg.data_dir.join("exitcov");
    crate::exitcov::set_dir(dir.clone());
    let mut last = Instant::now();
    let mut first = true;
    crate::bg::spawn_loop(d, "exitcov", move |weak| {
        crate::bg::sleep(Duration::from_secs(30));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        // Confirmations left waiting by a restart or a run that could not be made.
        crate::exitcov_reds::kick(&d);
        let asked = request_file(&dir).exists();
        let due_check = if first {
            // The first look after a start waits a few minutes, as the test map's does.
            last.elapsed() >= every.min(Duration::from_secs(300))
        } else {
            last.elapsed() >= every
        };
        if asked || due_check {
            first = false;
            last = Instant::now();
            pass(&d, asked);
        }
        true
    });
}

/// A map is due: none yet, one asked for, one a day old with changes to code, scripts or build
/// inputs since its commit (or with entries that have grown old), or one that lacks scripts and
/// was last made [`INCOMPLETE_GAP_SECS`] ago, so a map the runners' time cannot finish in one
/// rebuild fills up over a few.
pub fn due(old: Option<&ExitMap>, now: u64, changed: bool, asked: bool, incomplete: bool) -> bool {
    match old {
        None => true,
        Some(m) => {
            let age = now.saturating_sub(m.made_at);
            asked || (age >= 24 * 3600 && changed) || (incomplete && age >= INCOMPLETE_GAP_SECS)
        }
    }
}

/// The map is never made here, so a project that only prefers this machine (`favor-local`) has it
/// made on GitHub wherever a check of its own would go now; `local` is a choice of no GitHub.
pub fn may_use_github(placed: &crate::remote::Executor, mode: crate::place::Mode) -> bool {
    matches!(placed, crate::remote::Executor::GitHub { .. }) || mode != crate::place::Mode::Local
}

/// One look at every project: the first with an exit-script directory gets its map made. Never on
/// this machine: away, on a node or GitHub.
pub fn pass(d: &std::sync::Arc<crate::daemon::Daemon>, asked: bool) {
    use mason_landing::git;
    let Some(dir) = crate::exitcov::dir().map(Path::to_path_buf) else {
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
        let has_scripts = git::run(
            &p.path,
            &[
                "ls-tree",
                "--name-only",
                &tip,
                "scripts/run-changed-exit-scripts.sh",
            ],
        )
        .is_ok_and(|o| !o.trim().is_empty());
        if !has_scripts {
            continue;
        }
        let old = std::fs::read_to_string(file_in(&dir))
            .ok()
            .and_then(|t| ExitMap::decode(&t));
        let changed = old.as_ref().is_none_or(|m| {
            git::run(
                &p.path,
                &[
                    "diff",
                    "--name-only",
                    &m.commit,
                    &tip,
                    "--",
                    "crates",
                    "scripts",
                    ".mason",
                    "Cargo.toml",
                    "Cargo.lock",
                    ".cargo",
                ],
            )
            .map_or(true, |o| !o.trim().is_empty())
        });
        let now = now_secs();
        let grown_old = old
            .as_ref()
            .and_then(ExitMap::oldest_at)
            .is_some_and(|t| now.saturating_sub(t) >= REFRESH_AFTER_SECS);
        let incomplete = old.as_ref().is_some_and(|m| {
            let run = |a: &[&str], i: Option<&[u8]>| crate::exitcov::git_in_dir(&p.path, a, i);
            script_hashes(&run, &tip).is_ok_and(|h| {
                needs(Some(m), &h, now)
                    .0
                    .values()
                    .any(|w| matches!(w, Why::Unmapped | Why::Edited | Why::Retry))
            })
        });
        if !due(old.as_ref(), now, changed || grown_old, asked, incomplete) {
            continue;
        }
        let mut state = load_state(&dir);
        // The day's hours are spent: nothing starts, but runs a restart left are taken up.
        if load_plan(&dir, &tip).is_none()
            && spent(&dir, now) + SHARD_OVERHEAD_SECS >= day_limit_secs(&d.cfg.config_dir)
        {
            tracing::debug!("exit-script coverage map: not started: the daily bound is reached");
            continue;
        }
        if load_plan(&dir, &tip).is_some() {
            // A pass a restart cut off: its shards are taken up again, not waited out.
            state.out_since = 0;
        }
        if let Err(why) = state.may_start(if asked { u64::MAX / 2 } else { now_secs() }) {
            tracing::debug!("exit-script coverage map: not started: {why}");
            continue;
        }
        if asked {
            let _ = std::fs::remove_file(request_file(&dir));
        }
        let node = if crate::place::nodes_only(d, &p.id) {
            match crate::remote::executor_global(d, &p.id) {
                // A nodes-only project (#1150): the node chosen now, or none has room yet and a
                // later pass tries again.
                crate::remote::Executor::Node { nid, .. } => {
                    match crate::place::wait_for(&nid).filter(|n| !n.is_empty()) {
                        Some(n) => Some(n.to_string()),
                        None => continue,
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        let github = node.is_none()
            && may_use_github(
                &crate::remote::executor_global(d, &p.id),
                crate::place::project_effective(d, &p.id).0,
            )
            && crate::remote::site_for(d, &p.id, &p.path).is_some();
        if node.is_none() && !github {
            tracing::warn!(
                "exit-script coverage map: project {} has no remote runs or node, and the map is \
                 never made on this machine",
                p.id
            );
            continue;
        }
        let mut uses = BTreeMap::new();
        uses.insert(
            if github { "gha" } else { "test-suite" }.to_string(),
            WAVE as u32,
        );
        let id = d.broker.lease_open_as(
            "exit-script coverage map",
            &uses,
            Some(crate::sched::Standing {
                steps_remaining: 100,
                priority: 3,
                started_at: 1,
                ..Default::default()
            }),
        );
        d.broker
            .lease_set_class(id, mason_scheduler::Class::Maintenance);
        // Full pool: the lease (WAVE units, not flexible) waits in the broker's queue and keeps
        // its place; after a bounded wait it asks for one unit, ahead of task steps.
        let mut granted =
            crate::covmap::await_runners(d, id, &dir, "exit-script coverage map", WAVE as u32);
        // The base may have moved while this waited: map the tip current now.
        let mut tip = tip;
        if granted {
            if let Ok(t) = git::run(&p.path, &["rev-parse", &p.base_ref()]) {
                let t = t.trim();
                // A plan is of one tip: without it the daily bound holds again.
                granted = t == tip
                    || load_plan(&dir, t).is_some()
                    || spent(&dir, now_secs()) + SHARD_OVERHEAD_SECS
                        < day_limit_secs(&d.cfg.config_dir);
                tip = t.to_string();
            }
            if !granted {
                crate::covmap::clear_wait(&dir);
            }
        }
        if granted {
            let mut st = load_state(&dir);
            st.started(now_secs());
            save_state(&dir, &st);
            // The wave is as wide as the runner units the lease was given, never wider than
            // the shards left; a node map keeps the fixed wave.
            let held = if github {
                d.broker
                    .lease_units(id)
                    .get(mason_scheduler::GHA)
                    .copied()
                    .unwrap_or(WAVE as u32)
            } else {
                WAVE as u32
            };
            make_away(
                d,
                pid,
                &p.id,
                &p.path,
                &dir,
                &tip,
                old.as_ref(),
                node.as_deref(),
                held,
            );
            let mut st = load_state(&dir);
            if st.out_since > 0 && !d.is_shutting_down() {
                st.out_since = 0;
                save_state(&dir, &st);
            }
        }
        d.broker.lease_close(id);
        return; // one map: the first project that has the scripts
    }
}

#[allow(clippy::too_many_arguments)]
fn make_away(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    pid: mason_core::ProjectId,
    project: &str,
    repo: &Path,
    dir: &Path,
    tip: &str,
    old: Option<&ExitMap>,
    node: Option<&str>,
    held: u32,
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
            fail(dir, format!("cannot make a checkout: {e}"));
            return;
        }
    }
    let base = d.project(pid).map_or_else(String::new, |p| p.base_ref());
    let result = plan_and_run(d, project, &base, repo, &wt, dir, tip, old, node, held);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
    }
    if matches!(&result, Err(e) if e == STOPPED) {
        // The shard runs outlive this daemon; the next start goes on from the saved plan.
        return;
    }
    clear_plan(dir);
    match result {
        Ok((map, failed)) => {
            store(dir, &map);
            let mut st = load_state(dir);
            match failed {
                None => st.ended(now_secs(), Ok(())),
                Some(e) => st.ended(now_secs(), Err(e)),
            }
            save_state(dir, &st);
        }
        Err(e) => fail(dir, e),
    }
}

fn fail(dir: &Path, e: String) {
    tracing::warn!("exit-script coverage map: {e}");
    let mut st = load_state(dir);
    st.ended(now_secs(), Err(e));
    save_state(dir, &st);
}

/// Keep a made map (a temporary file, then a rename).
pub fn store(dir: &Path, m: &ExitMap) {
    let tmp = dir.join("exitcov.kv.tmp");
    if std::fs::write(&tmp, m.encode())
        .and_then(|()| std::fs::rename(&tmp, file_in(dir)))
        .is_err()
    {
        tracing::warn!("exit-script coverage map: cannot write it");
    } else {
        tracing::info!(
            commit = m.commit,
            scripts = m.scripts.len(),
            traced = m.traced,
            "exit-script coverage map made"
        );
    }
}

/// Decide what to measure, run the shards and merge. `Ok((map, failure))`: the map to keep, and a
/// failure text when some shard did not finish (the map holds what did). The map is kept after
/// each wave of shards, so a stop or a lost run keeps what the waves before it measured.
#[allow(clippy::too_many_arguments)]
fn plan_and_run(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    project: &str,
    base: &str,
    repo: &Path,
    wt: &Path,
    dir: &Path,
    tip: &str,
    old: Option<&ExitMap>,
    node: Option<&str>,
    held: u32,
) -> Result<(ExitMap, Option<String>), String> {
    let run = |args: &[&str], stdin: Option<&[u8]>| crate::exitcov::git_in_dir(repo, args, stdin);
    // A pass a restart cut off goes on from its saved plan: the same shards over the same scripts
    // against the map the pass began with (#3091).
    let saved = load_plan(dir, tip);
    let resumed = saved.is_some();
    let old_saved = saved.as_ref().map(|p| p.old.clone());
    let old: Option<&ExitMap> = match &old_saved {
        Some(o) => o.as_ref(),
        None => old,
    };
    // What the old map no longer answers for, by the rules a selection uses, from the commit each
    // entry stands at to the tip; and what it has no entry for.
    let mut asm = assess(&run, old, tip, now_secs())?;
    crate::exitcov_reds::never_run_first(d, project, &asm.hashes, &mut asm.todo);
    let limit = day_limit_secs(&d.cfg.config_dir);
    let w = weights(
        &|f| std::fs::read_to_string(wt.join(f)).ok(),
        &crate::exitcov::exit_times(&d.cfg.landing_dir(), project),
    );
    let mut known: BTreeMap<String, u64> = BTreeMap::new();
    if let Some(m) = old {
        known.extend(m.scripts.iter().map(|(p, e)| (p.clone(), e.secs)));
        known.extend(m.skipped.iter().map(|(p, k)| (p.clone(), k.secs)));
    }
    let (todo, left) = match saved {
        Some(_) => (BTreeMap::new(), BTreeMap::new()),
        None => within_bound(
            &asm.todo,
            old,
            &w,
            &known,
            limit.saturating_sub(spent(dir, now_secs())),
        ),
    };
    if !resumed {
        save_left(dir, &left, limit);
        if todo.is_empty() {
            let map = merge(tip, now_secs(), old, &asm, &[]);
            write_status(dir, &map, asm.hashes.len());
            return Ok((map, None));
        }
    }
    let (n, text) = match saved {
        Some(p) => (p.n, p.todo),
        None => {
            let (n, lines) = plan(&todo, &w, &known);
            let count = |why: Why| todo.values().filter(|w| **w == why).count();
            tracing::info!(
                "exit-script coverage map: measuring {} of {} scripts on {n} runners ({} unmapped, \
                 {} edited, {} retried, {} old, {} affected; {} affected wait for their age; {} \
                 held back as not measurable)",
                todo.len(),
                asm.hashes.len(),
                count(Why::Unmapped),
                count(Why::Edited),
                count(Why::Retry),
                count(Why::Aged),
                count(Why::Affected),
                asm.affected
                    .iter()
                    .filter(|s| !asm.todo.contains_key(*s))
                    .count(),
                asm.held.len()
            );
            let text: String = lines.iter().map(|(i, p)| format!("{i} {p}\n")).collect();
            save_plan(dir, tip, n, &text, old);
            (n, text)
        }
    };
    // The scripts of shard `i`, and the runner seconds it is planned to take.
    let of_shard = |i: usize| -> Vec<String> {
        text.lines()
            .filter_map(|l| l.split_once(' '))
            .filter(|(s, _)| s.parse() == Ok(i))
            .map(|(_, p)| p.to_string())
            .collect()
    };
    let cost = |i: usize| -> u64 {
        let secs: f64 = of_shard(i).iter().map(|p| script_secs(p, &w, &known)).sum();
        secs as u64 + SHARD_OVERHEAD_SECS
    };
    std::fs::write(wt.join(TODO), &text).map_err(|e| e.to_string())?;
    // A stop leaves the shard runs going: a later start attaches to them (#3091).
    let stop = || {
        d.is_shutting_down()
            .then_some(crate::remote::StopWhy::Detached)
    };
    let mut maps: Vec<ExitMap> = vec![];
    let mut errors = vec![];
    let finished = finished_shards(dir, tip, n);
    for i in &finished {
        if let Some(m) = load_shard(dir, *i) {
            maps.push(m);
        }
    }
    let live = if resumed {
        crate::remote::live_run_ids(&dir.join("remote"), &shard_prefix(tip))
    } else {
        vec![]
    };
    let after = resume(tip, n, &finished, &live);
    if resumed {
        tracing::info!(
            "exit-script coverage map: goes on after a restart: {} shards done, {} still running, \
             {} to start",
            after.collected.len(),
            after.attach.len(),
            after.fresh.len()
        );
    }
    let shards: Vec<usize> = after.attach.iter().chain(&after.fresh).copied().collect();
    let mut at = 0;
    let mut bounded = false;
    while at < shards.len() {
        let size = wave_size(held, shards.len() - at);
        let wave = &shards[at..at + size];
        // Runs already going are waited on; a new wave starts only within the day's hours.
        let planned: u64 = wave.iter().map(|&i| cost(i)).sum();
        if !wave.iter().any(|i| after.attach.contains(i))
            && spent(dir, now_secs()) + planned > limit
        {
            let rest: BTreeMap<String, Why> = shards[at..]
                .iter()
                .flat_map(|&i| of_shard(i))
                .filter_map(|p| asm.todo.get(&p).map(|w| (p.clone(), *w)))
                .collect();
            save_left(dir, &rest, limit);
            bounded = true;
            break;
        }
        at += size;
        let results: std::sync::Mutex<Vec<(usize, Result<ExitMap, String>)>> =
            std::sync::Mutex::new(vec![]);
        std::thread::scope(|sc| {
            for &i in wave {
                let (results, stop) = (&results, &stop);
                sc.spawn(move || {
                    let r = run_shard(d, project, base, wt, dir, tip, i, n, node, stop);
                    if let Ok(m) = &r {
                        save_shard(dir, i, m);
                    }
                    results
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((i, r));
                });
            }
        });
        let mut done = results.into_inner().unwrap_or_else(|e| e.into_inner());
        done.sort_by_key(|(i, _)| *i);
        for (i, r) in done {
            // A run a daemon stop left going is charged when it is collected.
            match &r {
                Ok(m) => {
                    let ran: u64 = m.scripts.values().map(|e| e.secs).sum::<u64>()
                        + m.skipped.values().map(|k| k.secs).sum::<u64>();
                    charge(dir, now_secs(), ran + SHARD_OVERHEAD_SECS);
                }
                Err(_) if !d.is_shutting_down() => charge(dir, now_secs(), cost(i)),
                Err(_) => {}
            }
            match r {
                Ok(m) => maps.push(m),
                Err(_) if d.is_shutting_down() => {}
                Err(e) => errors.push(format!("shard {i}/{n}: {e}")),
            }
        }
        if d.is_shutting_down() {
            return Err(STOPPED.into());
        }
        if !maps.is_empty() {
            // Keep what the waves so far measured; a stored wave is progress.
            store(dir, &merge(tip, now_secs(), old, &asm, &maps));
            let mut st = load_state(dir);
            wave_stored(&mut st);
            save_state(dir, &st);
            // What failed under coverage is confirmed by an ordinary run (task 3745).
            crate::exitcov_reds::note_wave(d, project, tip, old, &maps);
            crate::exitcov_reds::kick(d);
        }
    }
    if maps.is_empty() && !(bounded && errors.is_empty()) {
        return Err(errors.join("; "));
    }
    let map = merge(tip, now_secs(), old, &asm, &maps);
    write_status(dir, &map, asm.hashes.len());
    Ok((map, (!errors.is_empty()).then(|| errors.join("; "))))
}

/// How many shards the next wave runs at once: the runner units free at its start, at least one
/// and at most the shards left.
pub fn wave_size(free: u32, left: usize) -> usize {
    (free as usize).clamp(1, left.max(1)).min(left)
}

/// The holds of one wave: a hold file and record per shard run, one runner unit each, so a
/// restart adopts the wave at its true size. They go when the guards are dropped.
pub fn hold_wave(
    hosts: &Path,
    project: &str,
    tip: &str,
    wave: &[usize],
    n: usize,
    dir: &Path,
) -> Vec<crate::remote::HoldGuard> {
    wave.iter()
        .map(|&i| {
            let spec = shard_spec(project, tip, i, n, false);
            hold_shard(hosts, &spec, dir)
        })
        .collect()
}

fn hold_shard(hosts: &Path, spec: &crate::remote::RunSpec, dir: &Path) -> crate::remote::HoldGuard {
    crate::remote::HoldGuard::new(
        hosts,
        spec,
        &spec.id,
        "exit-script coverage map",
        1,
        dir,
        crate::covmap::MAP_HOLD_KIND,
        0,
    )
}

/// The failure text of a pass a stop cut off: not a failure.
const STOPPED: &str = "stopped by a daemon stop";

/// A wave stored entries: a partial map is a success, so the failures in a row and the error they
/// left are over.
pub fn wave_stored(st: &mut crate::covmap::RunState) {
    st.failures = 0;
    st.last_error.clear();
}

fn shard_prefix(tip: &str) -> String {
    format!("exitcov-{}-", &tip[..tip.len().min(12)])
}

/// What a pass that starts again over a saved plan does with each shard.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resume {
    /// Shards whose map is already kept: collected, not run again.
    pub collected: Vec<usize>,
    /// Shards whose run is still going (a record left by the stopped daemon): waited on.
    pub attach: Vec<usize>,
    /// Shards with neither: started now.
    pub fresh: Vec<usize>,
}

/// Sort the shards `1..=n` of `tip` by what a restart left of them. `finished`: shards whose map
/// was kept; `live`: ids of runs still recorded as going. Pure.
pub fn resume(
    tip: &str,
    n: usize,
    finished: &std::collections::BTreeSet<usize>,
    live: &[String],
) -> Resume {
    let prefix = shard_prefix(tip);
    let mut r = Resume::default();
    for i in 1..=n {
        if finished.contains(&i) {
            r.collected.push(i);
        } else if live.iter().any(|id| *id == format!("{prefix}{i}")) {
            r.attach.push(i);
        } else {
            r.fresh.push(i);
        }
    }
    r
}

// What a pass in progress keeps in `plan/`, so a restart does not lose it: the tip, the shard
// count, the scripts of each shard, the map the pass began with and each finished shard's map.

struct Saved {
    n: usize,
    todo: String,
    old: Option<ExitMap>,
}

fn plan_dir(dir: &Path) -> PathBuf {
    dir.join("plan")
}

fn save_plan(dir: &Path, tip: &str, n: usize, todo: &str, old: Option<&ExitMap>) {
    let p = plan_dir(dir);
    let _ = std::fs::remove_dir_all(&p);
    let _ = std::fs::create_dir_all(&p);
    let _ = std::fs::write(p.join("todo"), todo);
    if let Some(m) = old {
        let _ = std::fs::write(p.join("old.kv"), m.encode());
    }
    // Written last: a plan without it is not one.
    let _ = std::fs::write(p.join("plan.kv"), format!("tip={tip}\nn={n}\n"));
}

fn load_plan(dir: &Path, tip: &str) -> Option<Saved> {
    let p = plan_dir(dir);
    let head = std::fs::read_to_string(p.join("plan.kv")).ok()?;
    let mut t = "";
    let mut n = 0usize;
    for l in head.lines() {
        match l.split_once('=') {
            Some(("tip", v)) => t = v,
            Some(("n", v)) => n = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    if t != tip || n == 0 {
        return None;
    }
    let todo = std::fs::read_to_string(p.join("todo")).ok()?;
    let old = std::fs::read_to_string(p.join("old.kv"))
        .ok()
        .and_then(|t| ExitMap::decode(&t));
    Some(Saved { n, todo, old })
}

fn shard_file(dir: &Path, i: usize) -> PathBuf {
    plan_dir(dir).join(format!("shard-{i}.kv"))
}

fn save_shard(dir: &Path, i: usize, m: &ExitMap) {
    let _ = std::fs::write(shard_file(dir, i), m.encode());
}

fn load_shard(dir: &Path, i: usize) -> Option<ExitMap> {
    std::fs::read_to_string(shard_file(dir, i))
        .ok()
        .and_then(|t| ExitMap::decode(&t))
}

fn finished_shards(dir: &Path, tip: &str, n: usize) -> std::collections::BTreeSet<usize> {
    (1..=n)
        .filter(|i| load_shard(dir, *i).is_some_and(|m| m.commit == tip))
        .collect()
}

fn clear_plan(dir: &Path) {
    let _ = std::fs::remove_dir_all(plan_dir(dir));
}

/// Write `status.txt` next to the map: what [`status_text`] says of it.
fn write_status(dir: &Path, m: &ExitMap, total: usize) {
    let left = std::fs::read_to_string(left_file(dir)).unwrap_or_default();
    let _ = std::fs::write(
        dir.join("status.txt"),
        status_text(m, Some(total), now_secs()) + &left,
    );
}

/// `masond exitcov-status [--data-dir D]`: what the map covers and the scripts that cannot be
/// measured, from the map on disk. Changes nothing.
pub fn status_main(default_data: &Path, map_file: Option<&Path>) -> i32 {
    let file = map_file.map_or_else(|| file_in(&default_data.join("exitcov")), PathBuf::from);
    match std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| ExitMap::decode(&t))
    {
        Some(m) => {
            print!("{}", status_text(&m, None, now_secs()));
            if map_file.is_none() {
                let left = left_file(&default_data.join("exitcov"));
                print!("{}", std::fs::read_to_string(left).unwrap_or_default());
            }
            0
        }
        None => {
            eprintln!("exitcov-status: no usable map at {}", file.display());
            1
        }
    }
}

/// `masond exitcov-merge --old FILE --tip REV [--now SECS] [--out FILE] SHARD...`: in the
/// repository of the current directory, make what a rebuild of REV would keep from the old map
/// and the shard results (files in the format a runner returns), and print or write it. For
/// checking a rebuild by hand, and what the exit test drives.
pub fn merge_main(args: &[String]) -> i32 {
    let (mut old, mut tip, mut now, mut out) = (None, None, now_secs(), None);
    let mut shards = vec![];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--old" => old = it.next().map(PathBuf::from),
            "--tip" => tip = it.next().cloned(),
            "--now" => now = it.next().and_then(|v| v.parse().ok()).unwrap_or(now),
            "--out" => out = it.next().map(PathBuf::from),
            f => shards.push(PathBuf::from(f)),
        }
    }
    let Some(tip) = tip else {
        eprintln!(
            "usage: masond exitcov-merge [--old FILE] --tip REV [--now SECS] [--out FILE] SHARD..."
        );
        return 2;
    };
    let read = |f: &Path| {
        std::fs::read_to_string(f)
            .ok()
            .and_then(|t| ExitMap::decode(&t))
    };
    let old = old.as_deref().and_then(read);
    let measured: Vec<ExitMap> = shards.iter().filter_map(|f| read(f)).collect();
    let Ok(cwd) = std::env::current_dir() else {
        return 2;
    };
    let run = |a: &[&str], i: Option<&[u8]>| crate::exitcov::git_in_dir(&cwd, a, i);
    let tip = match run(&["rev-parse", &tip], None) {
        Ok(t) => t.trim().to_string(),
        Err(e) => {
            eprintln!("exitcov-merge: {e}");
            return 1;
        }
    };
    let asm = match assess(&run, old.as_ref(), &tip, now) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("exitcov-merge: {e}");
            return 1;
        }
    };
    let m = merge(&tip, now, old.as_ref(), &asm, &measured);
    eprintln!(
        "todo before: {}",
        asm.todo
            .iter()
            .map(|(p, w)| format!("{p}={}", w.word()))
            .collect::<Vec<_>>()
            .join(", ")
    );
    match out {
        Some(f) => match std::fs::write(&f, m.encode()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("exitcov-merge: cannot write {}: {e}", f.display());
                1
            }
        },
        None => {
            print!("{}", m.encode());
            0
        }
    }
}

/// The run of shard `i` of `n`. Its environment names the shard and the commit only: the push
/// takes its git credentials from the site (`rm::with_site_env`, then the daemon's global git
/// config), the same path as the covmap job's, never from here.
fn shard_spec(project: &str, tip: &str, i: usize, n: usize, node: bool) -> crate::remote::RunSpec {
    let id = format!("exitcov-{}-{i}", &tip[..tip.len().min(12)]);
    let env = vec![
        ("MASON_EXITCOV_COMMIT".to_string(), tip.to_string()),
        ("MASON_EXITCOV_SHARD".to_string(), format!("{i}/{n}")),
        ("MASON_SKIP_SWIFT".to_string(), "1".to_string()),
        ("MASON_SKIP_COMPOSE".to_string(), "1".to_string()),
    ];
    let mut spec = crate::remote::spec_for(
        project,
        &id,
        None,
        REMOTE_COMMAND,
        REMOTE_LIMIT,
        &env,
        if node { "node" } else { "ubuntu-latest" },
        "",
    );
    spec.suite = "exitcov".into();
    spec.results_file = Some(result_name(i));
    spec
}

#[allow(clippy::too_many_arguments)]
fn run_shard(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    project: &str,
    base: &str,
    wt: &Path,
    dir: &Path,
    tip: &str,
    i: usize,
    n: usize,
    node: Option<&str>,
    stop: &(dyn Fn() -> Option<crate::remote::StopWhy> + Sync),
) -> Result<ExitMap, String> {
    use crate::remote as rm;
    let spec = shard_spec(project, tip, i, n, node.is_some());
    let _ = std::fs::remove_file(wt.join(result_name(i)));
    let log_dir = dir.join("remote");
    let out = match node {
        Some(nid) => crate::node_exec::execute(
            d,
            Some(nid),
            &spec,
            wt,
            base,
            &log_dir,
            stop,
            &mut |_, _| {},
        ),
        None => {
            let site =
                rm::site_for(d, project, wt).ok_or("the project has no [remote_runs] section")?;
            let spec = rm::with_site_env(spec, &site);
            // One runner unit per shard run, held by a hold file while it is out.
            let _hold = hold_shard(&d.cfg.hosts_dir(), &spec, &log_dir);
            rm::execute(
                &site,
                &spec,
                &log_dir,
                stop,
                &rm::Grant::borrowed(None, rm::units_for(&spec.runs_on, 1)),
            )
        }
    }
    .map_err(|e| match e {
        rm::Fail::Environmental(e) | rm::Fail::Error(e) => e,
    })?;
    let f = match out {
        rm::Outcome::Done(f) => f,
        rm::Outcome::Stopped(_) => return Err("stopped".into()),
    };
    if f.code != 0 {
        return Err(format!("the run exited {}", f.code));
    }
    let text = std::fs::read_to_string(wt.join(result_name(i)))
        .map_err(|_| format!("the run left no {}", result_name(i)))?;
    let m = ExitMap::decode(&text).ok_or("the run returned no map")?;
    if m.commit != tip {
        return Err(format!("the map is of {}, not of {tip}", m.commit));
    }
    Ok(m)
}

// ---- tests ---------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_due_map_queues_for_runners_when_the_pool_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let (b, held) = full_pool(dir.path(), WAVE as u32);
        let uses = BTreeMap::from([("gha".to_string(), WAVE as u32)]);
        let id = b.lease_open_as(
            "exit-script coverage map",
            &uses,
            Some(crate::sched::Standing {
                steps_remaining: 100,
                priority: 3,
                started_at: 1,
                ..Default::default()
            }),
        );
        let mut promoted = false;
        let r = crate::covmap::poll_runners(
            &b,
            id,
            dir.path(),
            "exit-script coverage map",
            WAVE as u32,
            5000,
            &mut promoted,
        );
        assert_eq!(r, crate::covmap::RunnerWait::Waiting);
        let st = load_state(dir.path());
        assert_eq!((st.waiting_since, st.waiting_units), (5000, WAVE as u32));
        // The whole wave is one request: it is granted only when all its units are free.
        b.lease_close(held);
        assert_eq!(
            crate::covmap::poll_runners(
                &b,
                id,
                dir.path(),
                "exit-script coverage map",
                WAVE as u32,
                5001,
                &mut promoted
            ),
            crate::covmap::RunnerWait::Granted
        );
        b.lease_close(id);
    }

    #[test]
    fn the_alert_says_the_map_waits_for_runners() {
        let dir = tempfile::tempdir().unwrap();
        let mut st = crate::covmap::RunState::default();
        st.ended(1, Err("push failed".into()));
        st.ended(2, Err("push failed".into()));
        st.waiting_since = 1000;
        st.waiting_units = WAVE as u32;
        save_state(dir.path(), &st);
        let back = load_state(dir.path());
        assert_eq!(
            (back.waiting_since, back.waiting_units),
            (1000, WAVE as u32)
        );
        let text = back.waiting_text(1000 + 3600).unwrap();
        assert!(
            text.contains(&format!("waiting for {WAVE} runner units since")),
            "{text}"
        );
        assert!(!text.contains("push failed"), "{text}");
        // A short wait is the normal queue, not an alert.
        assert_eq!(back.waiting_text(1010), None);
        // The covmap's own alert names the wait too, and not the stale error.
        let a = back.alert("mason", Some(0), 1000 + 3600).unwrap();
        assert!(
            a.contains("waiting for") && !a.contains("push failed"),
            "{a}"
        );
    }

    #[test]
    fn shard_push_uses_the_covmap_credentials() {
        // The covmap job's spec carries only its commit; the exitcov shard's carries only its own
        // MASON_* variables. Neither sets a git credential, so both pushes (`remote::push_once`,
        // run in `site.cwd` by `git::run`) take them from `with_site_env` and the daemon's global
        // git config alike.
        let spec = shard_spec("p", "0123456789abcdef", 2, 8, false);
        for (k, _) in &spec.env {
            let k = k.to_ascii_uppercase();
            assert!(
                !k.starts_with("GIT_")
                    && !k.contains("CRED")
                    && !k.contains("TOKEN")
                    && !k.contains("PASSWORD"),
                "{k}"
            );
        }
        assert!(spec
            .env
            .iter()
            .any(|(k, v)| k == "MASON_EXITCOV_SHARD" && v == "2/8"));
        assert_eq!(spec.suite, "exitcov");
    }

    #[test]
    fn made_at_is_decoded_again_only_when_the_map_file_is_replaced() {
        let dir = std::env::temp_dir().join(format!("exitcov-made-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("m.kv");
        let write = |at: u64| {
            let m = crate::exitcov::ExitMap {
                commit: "abc".into(),
                made_at: at,
                ..Default::default()
            };
            let tmp = dir.join("m.kv.tmp");
            std::fs::write(&tmp, m.encode()).unwrap();
            std::fs::rename(&tmp, &f).unwrap();
        };
        let cache = crate::statcache::StatCache::new();
        assert_eq!(made_at_of(&cache, &f), None);
        write(500);
        assert_eq!(made_at_of(&cache, &f), Some(500));
        assert_eq!(made_at_of(&cache, &f), Some(500));
        assert_eq!(cache.loads(), 1);
        write(600);
        assert_eq!(made_at_of(&cache, &f), Some(600));
        assert_eq!(cache.loads(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn e(h: u64) -> Entry {
        Entry {
            hash: h,
            ..Entry::default()
        }
    }

    fn map(commit: &str, traced: bool, s: &[(&str, u64)]) -> ExitMap {
        ExitMap {
            commit: commit.into(),
            made_at: 1,
            traced,
            scripts: s
                .iter()
                .map(|(p, h)| {
                    let mut x = e(*h);
                    x.commit = commit.into();
                    x.at = 1;
                    (p.to_string(), x)
                })
                .collect(),
            skipped: BTreeMap::new(),
        }
    }

    fn todo_of(v: &[(&str, Why)]) -> BTreeMap<String, Why> {
        v.iter().map(|(p, w)| (p.to_string(), *w)).collect()
    }

    #[test]
    fn the_plan_splits_by_weight_heaviest_first_and_counts_runners_from_the_total() {
        let todo = todo_of(&[
            ("scripts/exit/s1.sh", Why::Unmapped),
            ("scripts/exit/s2.sh", Why::Unmapped),
            ("scripts/exit/s3.sh", Why::Unmapped),
            ("scripts/exit/s4.sh", Why::Unmapped),
            ("scripts/exit/s5.sh", Why::Unmapped),
            ("scripts/exit/s6.sh", Why::Unmapped),
        ]);
        let w: BTreeMap<String, u64> = [
            ("s1", 3000),
            ("s2", 1500),
            ("s3", 1500),
            ("s4", 100),
            ("s5", 100),
            ("s6", 100),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .into();
        let (n, lines) = plan(&todo, &w, &BTreeMap::new());
        // 6300 s * 1.5 = 9450 s of work over 4200 s a shard: three runners.
        assert_eq!(n, 3);
        assert_eq!(lines.len(), 6);
        // The heaviest has a runner to itself.
        let shard_of = |s: &str| lines.iter().find(|(_, p)| p.ends_with(s)).unwrap().0;
        assert_ne!(shard_of("s1.sh"), shard_of("s2.sh"));
        assert_ne!(shard_of("s2.sh"), shard_of("s3.sh"));
        // An empty todo is one runner with nothing.
        assert_eq!(plan(&BTreeMap::new(), &w, &BTreeMap::new()).0, 1);
        // Unlisted scripts weigh a minute: 1500 of them need the most runners there are.
        let many: BTreeMap<String, Why> = (0..1500)
            .map(|i| (format!("scripts/exit/s{i}.sh"), Why::Unmapped))
            .collect();
        assert_eq!(
            plan(&many, &BTreeMap::new(), &BTreeMap::new()).0,
            MAX_SHARDS
        );
        // Seconds measured before beat the weights file: s4 took 5000 s, so it fills a runner.
        let known: BTreeMap<String, u64> = [("scripts/exit/s4.sh".to_string(), 5000)].into();
        let (_, lines) = plan(&todo, &w, &known);
        let on_s4 = lines.iter().find(|(_, p)| p.ends_with("s4.sh")).unwrap().0;
        assert_eq!(lines.iter().filter(|(i, _)| *i == on_s4).count(), 1);
    }

    #[test]
    fn a_runner_gets_its_scripts_unmapped_first_and_quick_ones_before_slow() {
        let todo = todo_of(&[
            ("scripts/exit/s1.sh", Why::Aged),
            ("scripts/exit/s2.sh", Why::Unmapped),
            ("scripts/exit/s3.sh", Why::Unmapped),
            ("scripts/exit/s4.sh", Why::Retry),
            ("scripts/exit/s5.sh", Why::Edited),
        ]);
        let w: BTreeMap<String, u64> = [("s2", 30), ("s3", 10)]
            .map(|(k, v)| (k.to_string(), v))
            .into();
        let (n, lines) = plan(&todo, &w, &BTreeMap::new());
        assert_eq!(n, 1);
        let order: Vec<&str> = lines.iter().map(|(_, p)| p.as_str()).collect();
        assert_eq!(
            order,
            [
                "scripts/exit/s3.sh",
                "scripts/exit/s2.sh",
                "scripts/exit/s5.sh",
                "scripts/exit/s4.sh",
                "scripts/exit/s1.sh"
            ]
        );
    }

    #[test]
    fn weights_files_are_read_with_measured_ones_winning() {
        let read = |f: &str| match f {
            "scripts/exit/weights.txt" => Some("s1 10\ns2 20\n".to_string()),
            "scripts/exit/weights.measured.txt" => Some("s2 99\n".to_string()),
            _ => None,
        };
        let w = weights(&read, &BTreeMap::new());
        assert_eq!((w["s1"], w["s2"]), (10, 99));
    }

    #[test]
    fn weights_from_finished_runs_win_over_the_weights_file() {
        let dir = tempfile::tempdir().unwrap();
        // The second run is the later one. A script cut at the run's budget, or red early, says
        // nothing about its time; one killed at its own limit took at least that.
        crate::exitcov::record_exit_times(
            dir.path(),
            "p",
            "MASON-EXIT-TIME s1 300\nPASS s1\nMASON-EXIT-TIME s3 4\nPASS s3\n",
        );
        crate::exitcov::record_exit_times(
            dir.path(),
            "p",
            "MASON-EXIT-TIME s1 200\nPASS s1\n\
             MASON-EXIT-TIME s2 7\nFAIL s2 (not run: out of time; cut at the run's time budget)\n\
             MASON-EXIT-TIME s3 1\nFAIL s3\n\
             MASON-EXIT-TIME s4 900\nFAIL s4 (over 900 s)\n\
             MASON-EXIT-TIME s5 0\nPASS s5\n",
        );
        let read = |f: &str| match f {
            "scripts/exit/weights.txt" => Some("s1 10\ns2 20\n".to_string()),
            "scripts/exit/weights.measured.txt" => Some("s1 11\n".to_string()),
            _ => None,
        };
        let w = weights(&read, &crate::exitcov::exit_times(dir.path(), "p"));
        let got: Vec<(&str, u64)> = w.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        assert_eq!(
            got,
            [("s1", 200), ("s2", 20), ("s3", 4), ("s4", 900), ("s5", 1)]
        );
    }

    fn hashes(v: &[(&str, u64)]) -> BTreeMap<String, u64> {
        v.iter().map(|(p, h)| (p.to_string(), *h)).collect()
    }

    fn assessed(h: &BTreeMap<String, u64>, affected: &[&str]) -> Assess {
        Assess {
            hashes: h.clone(),
            affected: affected.iter().map(|s| s.to_string()).collect(),
            ..Assess::default()
        }
    }

    #[test]
    fn a_merge_keeps_what_is_not_measured_again_and_takes_what_is() {
        let prior = map(
            "old",
            true,
            &[
                ("scripts/exit/s1.sh", 1),
                ("scripts/exit/s2.sh", 2),
                ("scripts/exit/s4.sh", 4),
                ("scripts/exit/s9.sh", 9),
            ],
        );
        // s1 and s2 as they were, s3 is new, s4's text changed, s9 is gone.
        let h = hashes(&[
            ("scripts/exit/s1.sh", 1),
            ("scripts/exit/s2.sh", 2),
            ("scripts/exit/s3.sh", 3),
            ("scripts/exit/s4.sh", 44),
        ]);
        let asm = assessed(&h, &["scripts/exit/s2.sh"]);
        // This rebuild reached s3 only.
        let measured = map("new", true, &[("scripts/exit/s3.sh", 3)]);
        let m = merge("new", 5, Some(&prior), &asm, &[measured]);
        let got: Vec<(&str, u64, &str)> = m
            .scripts
            .iter()
            .map(|(p, e)| (p.as_str(), e.hash, e.commit.as_str()))
            .collect();
        // s1 is carried and moves to the tip; s2 is carried but stays where it was measured, since
        // the change since may have altered it; s3 is new; s4 and s9 are dropped.
        assert_eq!(
            got,
            [
                ("scripts/exit/s1.sh", 1, "new"),
                ("scripts/exit/s2.sh", 2, "old"),
                ("scripts/exit/s3.sh", 3, "new")
            ]
        );
        // The map's commit stays at the old one while a stale entry is kept.
        assert_eq!((m.commit.as_str(), m.made_at, m.traced), ("old", 5, true));
        // With nothing stale it is the tip.
        let asm = assessed(&h, &[]);
        let m = merge("new", 5, Some(&prior), &asm, &[]);
        assert_eq!(m.commit, "new");
        // Carrying a map made without tracing into a traced one makes it untraced.
        let prior = map("old", false, &[("scripts/exit/s1.sh", 1)]);
        let m = merge("new", 5, Some(&prior), &asm, &[map("new", true, &[])]);
        assert!(!m.traced);
        // Nothing to measure: the carried map moves to the tip as it was.
        let m = merge("new", 5, Some(&prior), &asm, &[]);
        assert!(!m.traced && m.scripts.len() == 1);
    }

    #[test]
    fn carried_entries_age_out_by_their_own_time_not_the_maps() {
        let mut prior = map(
            "old",
            true,
            &[("scripts/exit/s1.sh", 1), ("scripts/exit/s2.sh", 2)],
        );
        prior.scripts.get_mut("scripts/exit/s2.sh").unwrap().at = MAX_AGE_SECS + 100;
        let h = hashes(&[("scripts/exit/s1.sh", 1), ("scripts/exit/s2.sh", 2)]);
        let asm = assessed(&h, &[]);
        let m = merge("new", MAX_AGE_SECS + 200, Some(&prior), &asm, &[]);
        // s1 was measured at 1: more than a week before; s2 not.
        assert_eq!(m.scripts.keys().collect::<Vec<_>>(), ["scripts/exit/s2.sh"]);
        // The rebuild's own time does not renew an entry: s2 is a week old a week later.
        assert_eq!(m.scripts["scripts/exit/s2.sh"].at, MAX_AGE_SECS + 100);
    }

    #[test]
    fn needs_orders_unmapped_before_the_rest_and_holds_back_what_failed_lately() {
        let mut old = map(
            "c",
            true,
            &[
                ("scripts/exit/s1.sh", 1),
                ("scripts/exit/s2.sh", 2),
                ("scripts/exit/s3.sh", 3),
            ],
        );
        let now = 10 * 24 * 3600;
        old.scripts.get_mut("scripts/exit/s1.sh").unwrap().at = now - 100;
        old.scripts.get_mut("scripts/exit/s2.sh").unwrap().at = now - REFRESH_AFTER_SECS - 1;
        old.scripts.get_mut("scripts/exit/s3.sh").unwrap().at = now - 100;
        let skip = |hash, at, why: &str| Skip {
            hash,
            at,
            secs: 900,
            why: why.into(),
        };
        old.skipped.insert(
            "scripts/exit/s5.sh".into(),
            skip(5, now - 100, "over 900 s"),
        );
        old.skipped.insert(
            "scripts/exit/s6.sh".into(),
            skip(6, now - OVER_LIMIT_HOLD_SECS - 1, "over 900 s"),
        );
        old.skipped
            .insert("scripts/exit/s7.sh".into(), skip(7, now - 100, "exited 1"));
        old.skipped.insert(
            "scripts/exit/s8.sh".into(),
            skip(80, now - 100, "over 900 s"),
        );
        let h = hashes(&[
            ("scripts/exit/s1.sh", 1),  // as measured, recent
            ("scripts/exit/s2.sh", 2),  // as measured, old
            ("scripts/exit/s3.sh", 33), // text changed
            ("scripts/exit/s4.sh", 4),  // never seen
            ("scripts/exit/s5.sh", 5),  // timed out a moment ago
            ("scripts/exit/s6.sh", 6),  // timed out long ago
            ("scripts/exit/s7.sh", 7),  // red a moment ago
            ("scripts/exit/s8.sh", 8),  // timed out, but it was other text
        ]);
        let (todo, held) = needs(Some(&old), &h, now);
        assert_eq!(
            todo,
            todo_of(&[
                ("scripts/exit/s2.sh", Why::Aged),
                ("scripts/exit/s3.sh", Why::Edited),
                ("scripts/exit/s4.sh", Why::Unmapped),
                ("scripts/exit/s6.sh", Why::Retry),
                ("scripts/exit/s8.sh", Why::Unmapped),
            ])
        );
        assert_eq!(
            held.keys().map(String::as_str).collect::<Vec<_>>(),
            ["scripts/exit/s5.sh", "scripts/exit/s7.sh"]
        );
        // No map: everything is unmapped.
        let (todo, _) = needs(None, &h, now);
        assert!(todo.values().all(|w| *w == Why::Unmapped) && todo.len() == 8);
    }

    #[test]
    fn a_job_that_could_not_measure_a_script_says_so_in_what_it_returns() {
        let mut m = map("c", true, &[("scripts/exit/s1.sh", 1)]);
        m.skipped.insert(
            "scripts/exit/s2.sh".into(),
            Skip {
                hash: 2,
                at: 7,
                secs: 900,
                why: "over 900 s".into(),
            },
        );
        let back = ExitMap::decode(&m.encode()).unwrap();
        assert_eq!(back, m);
        let text = status_text(&back, Some(3), 3600 * 5);
        assert!(text.contains("1 of 3 scripts measured"), "{text}");
        assert!(
            text.contains("scripts/exit/s2.sh: over 900 s (900 s)"),
            "{text}"
        );
    }

    #[test]
    fn a_map_is_due_when_none_exists_or_one_is_asked_for_or_a_day_old_with_changes() {
        let m = map("c", true, &[]);
        assert!(due(None, 5, false, false, false));
        assert!(due(Some(&m), 5, false, true, false));
        assert!(!due(Some(&m), 100, true, false, false));
        assert!(due(Some(&m), 24 * 3600 + 1, true, false, false));
        assert!(!due(Some(&m), 24 * 3600 + 1, false, false, false));
        // A map that lacks scripts is made again after the gap, changes or none.
        assert!(!due(Some(&m), INCOMPLETE_GAP_SECS - 1, false, false, true));
        assert!(due(Some(&m), 1 + INCOMPLETE_GAP_SECS, false, false, true));
    }

    #[test]
    fn a_request_leaves_a_file_the_pass_looks_for() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(request_main(t.path()), 0);
        assert!(request_file(&t.path().join("exitcov")).exists());
    }

    #[test]
    fn live_shard_records_of_the_tip_are_adopted_after_a_restart() {
        let tip = "0123456789abcdef0123";
        let finished: std::collections::BTreeSet<usize> = [1, 2].into();
        let live = vec![
            "exitcov-0123456789ab-3".to_string(),
            "exitcov-0123456789ab-4".to_string(),
            // another tip's run is not ours
            "exitcov-ffffffffffff-5".to_string(),
        ];
        let r = resume(tip, 6, &finished, &live);
        assert_eq!(r.collected, vec![1, 2]);
        assert_eq!(r.attach, vec![3, 4]);
        assert_eq!(r.fresh, vec![5, 6]);
    }

    #[test]
    fn a_stored_wave_clears_the_failure_count() {
        let mut st = crate::covmap::RunState {
            failures: 3,
            last_fail: 100,
            last_error: "push failed".into(),
            ..Default::default()
        };
        wave_stored(&mut st);
        assert_eq!(st.failures, 0);
        assert!(st.last_error.is_empty());
    }

    #[test]
    fn the_alert_names_when_its_error_happened() {
        let mut st = crate::covmap::RunState {
            failures: 3,
            last_fail: 1_797_077_820, // 2026-12-12 12:17 UTC
            last_error: "could not push".into(),
            ..Default::default()
        };
        let t = error_text(&st, false);
        assert!(t.starts_with("could not push at 2026-12-12 12:17"), "{t}");
        st.out_since = 1_765_900_000;
        assert!(error_text(&st, false).contains("cut off by a restart"));
        assert!(error_text(&st, true).contains("could not push"));
    }
}
