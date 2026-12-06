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
    decide, executed, file_in, is_runnable, now_secs, script_hash, traced_reads, Entry, ExitMap,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Scripts measured at once on one runner: none. They bind ports and share `target/`.
/// Runners at once for one map, so the account's job limit is not eaten.
const WAVE: usize = 4;

/// Most runners one map uses.
const MAX_SHARDS: usize = 12;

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
fn run_limited(cmd: &mut Command, limit: Duration) -> Result<Option<i32>, String> {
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
        match measure(
            &root,
            script,
            n,
            j.work_dir,
            &objects,
            &profdata,
            &cov,
            trace_flags.as_deref(),
            &tracked,
        ) {
            Ok(e) => {
                (j.say)(&format!(
                    "{script}: {} functions, {} files, {} opened",
                    e.fns.len(),
                    e.files.len(),
                    e.reads.len()
                ));
                map.scripts.insert(script.clone(), e);
            }
            Err(e) => {
                (j.say)(&format!("{script}: not measured: {e}"));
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
    if map.scripts.is_empty() && !j.todo.is_empty() {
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

/// Seconds a script takes by the weights files (`sNN seconds` lines; measured ones win), 60 when
/// none says.
pub fn weights(read: &dyn Fn(&str) -> Option<String>) -> BTreeMap<String, u64> {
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
    w
}

/// Split `todo` over runners, heaviest first onto the lightest: (shard count, `(shard, script)`
/// lines with shards from 1).
pub fn plan(
    todo: &BTreeSet<String>,
    weights: &BTreeMap<String, u64>,
) -> (usize, Vec<(usize, String)>) {
    let weight = |p: &str| -> f64 {
        let name = p.rsplit('/').next().unwrap_or(p).trim_end_matches(".sh");
        weights.get(name).copied().unwrap_or(60) as f64 * SLOWDOWN
    };
    let total: f64 = todo.iter().map(|p| weight(p)).sum();
    let n = ((total / SHARD_SECS).ceil() as usize).clamp(1, MAX_SHARDS);
    let mut order: Vec<&String> = todo.iter().collect();
    order.sort_by(|a, b| weight(b).total_cmp(&weight(a)).then(a.cmp(b)));
    let mut load = vec![0f64; n];
    let mut out = vec![];
    for p in order {
        let i = (0..n)
            .min_by(|a, b| load[*a].total_cmp(&load[*b]))
            .unwrap_or(0);
        load[i] += weight(p);
        out.push((i + 1, p.clone()));
    }
    out.sort();
    (n, out)
}

/// The map of `tip` from what is carried over and what the shards measured. A carried entry is
/// kept only for a script that still exists.
pub fn merge(
    tip: &str,
    now: u64,
    prior: Option<&ExitMap>,
    every: &BTreeSet<String>,
    measured: &[ExitMap],
    todo: &BTreeSet<String>,
) -> ExitMap {
    let mut m = ExitMap {
        commit: tip.to_string(),
        made_at: now,
        traced: !measured.is_empty() && measured.iter().all(|x| x.traced),
        ..ExitMap::default()
    };
    if measured.is_empty() {
        m.traced = prior.is_some_and(|p| p.traced);
    }
    if let Some(p) = prior {
        // Everything measured with tracing and carried keeps it; a mixed map is untraced.
        if !measured.is_empty() && !p.traced {
            m.traced = false;
        }
        for (s, e) in &p.scripts {
            if every.contains(s) && !todo.contains(s) {
                m.scripts.insert(s.clone(), e.clone());
            }
        }
    }
    for x in measured {
        for (s, e) in &x.scripts {
            m.scripts.insert(s.clone(), e.clone());
        }
    }
    m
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

/// The alert, if map runs keep failing: (key, kind, text).
pub fn alerts(d: &crate::daemon::Daemon) -> Vec<(String, String, String)> {
    let dir = d.cfg.data_dir.join("exitcov");
    let st = load_state(&dir);
    if st.failures < ALERT_AFTER {
        return vec![];
    }
    let made = std::fs::read_to_string(file_in(&dir))
        .ok()
        .and_then(|t| ExitMap::decode(&t))
        .map(|m| m.made_at);
    let age = match made {
        Some(t) => format!(
            "the map on disk is {} old",
            mason_core::progress_text::duration(now_secs().saturating_sub(t) * 1000)
        ),
        None => "there is no map on disk".to_string(),
    };
    vec![(
        "exitcov".to_string(),
        "exitcov".to_string(),
        format!(
            "The exit-script coverage map could not be made {} times in a row ({}); {age}, so \
             every task runs {} exit scripts the map has no answer for. The next try is in {} s.",
            st.failures,
            st.last_error,
            if made.is_some() { "the" } else { "all" },
            (st.last_fail + st.backoff_secs()).saturating_sub(now_secs())
        ),
    )]
}

/// Look every few seconds for a request, and once an hour (`debt_interval`) whether a map is due
/// on each project's base branch.
pub fn spawn(d: &std::sync::Arc<crate::daemon::Daemon>) {
    let every = d.cfg.debt_interval;
    if every.is_zero() {
        return;
    }
    let dir = d.cfg.data_dir.join("exitcov");
    crate::exitcov::set_dir(dir.clone());
    let mut last = Instant::now();
    let mut first = true;
    crate::bg::spawn_loop(d, "exitcov", move |weak| {
        std::thread::sleep(Duration::from_secs(30));
        let Some(d) = weak.upgrade() else {
            return false;
        };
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

/// A map is due: none yet, one asked for, or one a day old with changes to code, scripts or build
/// inputs since its commit.
pub fn due(old: Option<&ExitMap>, now: u64, changed: bool, asked: bool) -> bool {
    match old {
        None => true,
        Some(m) => asked || (now.saturating_sub(m.made_at) >= 24 * 3600 && changed),
    }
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
        if !due(old.as_ref(), now_secs(), changed, asked) {
            continue;
        }
        if let Err(why) = load_state(&dir).may_start(if asked { u64::MAX / 2 } else { now_secs() })
        {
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
            && matches!(
                crate::remote::executor_global(d, &p.id),
                crate::remote::Executor::GitHub { .. }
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
        if github
            && d.broker
                .limit("gha")
                .is_some_and(|l| d.broker.used("gha") + WAVE as u32 > l)
        {
            return;
        }
        let id = d.broker.lease_open_as(
            "exit-script coverage map",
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
                    std::thread::sleep(Duration::from_secs(2))
                }
            }
        };
        if granted {
            let mut st = load_state(&dir);
            st.started(now_secs());
            save_state(&dir, &st);
            make_away(
                d,
                pid,
                &p.id,
                &p.path,
                &dir,
                &tip,
                old.as_ref(),
                node.as_deref(),
            );
            let mut st = load_state(&dir);
            if st.out_since > 0 {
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
    let result = plan_and_run(d, project, &base, repo, &wt, dir, tip, old, node);
    {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        git::remove_worktree(repo, &wt);
    }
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
/// failure text when some shard did not finish (the map holds what did).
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
) -> Result<(ExitMap, Option<String>), String> {
    let run = |args: &[&str], stdin: Option<&[u8]>| crate::exitcov::git_in_dir(repo, args, stdin);
    // What the old map no longer answers for, by the rules a selection uses: from its commit to the tip.
    let (todo, every): (BTreeSet<String>, BTreeSet<String>) = match old {
        Some(m) => match decide(&run, Some(m), &m.commit, tip, None) {
            Ok((sel, every)) => (sel.scripts(&every).into_iter().collect(), every),
            Err(_) => all_scripts(&run, tip)?,
        },
        None => all_scripts(&run, tip)?,
    };
    if todo.is_empty() {
        return Ok((merge(tip, now_secs(), old, &every, &[], &todo), None));
    }
    let w = weights(&|f| std::fs::read_to_string(wt.join(f)).ok());
    let (n, lines) = plan(&todo, &w);
    tracing::info!(
        "exit-script coverage map: measuring {} of {} scripts on {n} runners",
        todo.len(),
        every.len()
    );
    let text: String = lines.iter().map(|(i, p)| format!("{i} {p}\n")).collect();
    std::fs::write(wt.join(TODO), text).map_err(|e| e.to_string())?;
    let stop = || d.is_shutting_down().then_some(crate::remote::StopWhy::Gone);
    let results: std::sync::Mutex<Vec<(usize, Result<ExitMap, String>)>> =
        std::sync::Mutex::new(vec![]);
    let shards: Vec<usize> = (1..=n).collect();
    for wave in shards.chunks(WAVE) {
        std::thread::scope(|sc| {
            for &i in wave {
                let (results, stop) = (&results, &stop);
                sc.spawn(move || {
                    let r = run_shard(d, project, base, wt, dir, tip, i, n, node, stop);
                    results
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((i, r));
                });
            }
        });
        if d.is_shutting_down() {
            return Err("stopped".into());
        }
    }
    let mut done = results.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_by_key(|(i, _)| *i);
    let mut maps = vec![];
    let mut errors = vec![];
    for (i, r) in done {
        match r {
            Ok(m) => maps.push(m),
            Err(e) => errors.push(format!("shard {i}/{n}: {e}")),
        }
    }
    if maps.is_empty() {
        return Err(errors.join("; "));
    }
    let map = merge(tip, now_secs(), old, &every, &maps, &todo);
    Ok((map, (!errors.is_empty()).then(|| errors.join("; "))))
}

fn all_scripts(
    run: crate::exitcov::Git,
    tip: &str,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let (_, every) = decide(run, None, tip, tip, None)?;
    Ok((every.clone(), every))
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
    let id = format!("exitcov-{}-{i}", &tip[..tip.len().min(12)]);
    let env = vec![
        ("MASON_EXITCOV_COMMIT".to_string(), tip.to_string()),
        ("MASON_EXITCOV_SHARD".to_string(), format!("{i}/{n}")),
        ("MASON_SKIP_SWIFT".to_string(), "1".to_string()),
        ("MASON_SKIP_COMPOSE".to_string(), "1".to_string()),
    ];
    let mut spec = rm::spec_for(
        project,
        &id,
        None,
        REMOTE_COMMAND,
        REMOTE_LIMIT,
        &env,
        if node.is_some() {
            "node"
        } else {
            "ubuntu-latest"
        },
        "",
    );
    spec.suite = "exitcov".into();
    spec.results_file = Some(result_name(i));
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
            rm::execute(
                &site,
                &spec,
                &log_dir,
                stop,
                &rm::Grant::unplumbed("exitcov: a background run outside the pipeline's slots"),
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
            scripts: s.iter().map(|(p, h)| (p.to_string(), e(*h))).collect(),
        }
    }

    #[test]
    fn the_plan_splits_by_weight_heaviest_first_and_counts_runners_from_the_total() {
        let todo: BTreeSet<String> = (1..=6).map(|i| format!("scripts/exit/s{i}.sh")).collect();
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
        let (n, lines) = plan(&todo, &w);
        // 6300 s * 1.5 = 9450 s of work over 4200 s a shard: three runners.
        assert_eq!(n, 3);
        assert_eq!(lines.len(), 6);
        // The heaviest has a runner to itself.
        let shard_of = |s: &str| lines.iter().find(|(_, p)| p.ends_with(s)).unwrap().0;
        assert_ne!(shard_of("s1.sh"), shard_of("s2.sh"));
        assert_ne!(shard_of("s2.sh"), shard_of("s3.sh"));
        // An empty todo is one runner with nothing.
        assert_eq!(plan(&BTreeSet::new(), &w).0, 1);
        // Unlisted scripts weigh a minute: 905 of them need the most runners there are.
        let many: BTreeSet<String> = (0..905).map(|i| format!("scripts/exit/s{i}.sh")).collect();
        assert_eq!(plan(&many, &BTreeMap::new()).0, MAX_SHARDS);
    }

    #[test]
    fn weights_files_are_read_with_measured_ones_winning() {
        let read = |f: &str| match f {
            "scripts/exit/weights.txt" => Some("s1 10\ns2 20\n".to_string()),
            "scripts/exit/weights.measured.txt" => Some("s2 99\n".to_string()),
            _ => None,
        };
        let w = weights(&read);
        assert_eq!((w["s1"], w["s2"]), (10, 99));
    }

    #[test]
    fn a_merged_map_carries_what_is_not_measured_again_and_takes_what_is() {
        let prior = map(
            "old",
            true,
            &[
                ("scripts/exit/s1.sh", 1),
                ("scripts/exit/s2.sh", 2),
                ("scripts/exit/s9.sh", 9),
            ],
        );
        let every: BTreeSet<String> = ["s1", "s2", "s3"]
            .map(|s| format!("scripts/exit/{s}.sh"))
            .into();
        let todo: BTreeSet<String> = ["scripts/exit/s2.sh", "scripts/exit/s3.sh"]
            .map(String::from)
            .into();
        let measured = map(
            "new",
            true,
            &[("scripts/exit/s2.sh", 22), ("scripts/exit/s3.sh", 3)],
        );
        let m = merge("new", 5, Some(&prior), &every, &[measured], &todo);
        let hashes: Vec<(&str, u64)> = m
            .scripts
            .iter()
            .map(|(p, e)| (p.as_str(), e.hash))
            .collect();
        // s1 carried, s2 re-measured, s3 new, s9 (deleted) gone.
        assert_eq!(
            hashes,
            [
                ("scripts/exit/s1.sh", 1),
                ("scripts/exit/s2.sh", 22),
                ("scripts/exit/s3.sh", 3)
            ]
        );
        assert_eq!((m.commit.as_str(), m.made_at, m.traced), ("new", 5, true));
        // Carrying a map made without tracing into a traced one makes it untraced.
        let prior = map("old", false, &[("scripts/exit/s1.sh", 1)]);
        let m = merge(
            "new",
            5,
            Some(&prior),
            &every,
            &[map("new", true, &[])],
            &todo,
        );
        assert!(!m.traced);
        // Nothing to measure: the carried map moves to the tip as it was.
        let m = merge("new", 5, Some(&prior), &every, &[], &BTreeSet::new());
        assert!(!m.traced && m.scripts.len() == 1);
    }

    #[test]
    fn a_map_is_due_when_none_exists_or_one_is_asked_for_or_a_day_old_with_changes() {
        let m = map("c", true, &[]);
        assert!(due(None, 5, false, false));
        assert!(due(Some(&m), 5, false, true));
        assert!(!due(Some(&m), 100, true, false));
        assert!(due(Some(&m), 24 * 3600 + 1, true, false));
        assert!(!due(Some(&m), 24 * 3600 + 1, false, false));
    }

    #[test]
    fn a_request_leaves_a_file_the_pass_looks_for() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(request_main(t.path()), 0);
        assert!(request_file(&t.path().join("exitcov")).exists());
    }
}
