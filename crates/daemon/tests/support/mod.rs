// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(dead_code)]

//! A scratch world for end-to-end tests: a bare "origin", a clone, a project
//! file pointing at the scripted stand-in for `claude`, and a daemon config.

pub mod clean;
pub mod listener;
pub mod lw;
pub mod release_fake;
#[cfg(unix)]
pub mod slots;
#[cfg(unix)]
pub mod template;

/// Milliseconds of each network-retry wait, for in-process and subprocess daemons alike.
pub const TEST_NETWORK_BACKOFF_MS: u64 = 20;

use mason_core::*;
use mason_daemon::config::DaemonConfig;
use mason_daemon::Daemon;
use mason_landing::git;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Landing's step notes are kept by batch number for the whole process, so tests that write them
/// take turns.
pub static BATCH_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A binary from another package. Cargo only builds (and rebuilds) every
/// package's binaries for `cargo test --workspace`, so build it, once per run:
/// a stale binary would silently test old behaviour.
pub fn bin(package: &str, name: &str) -> PathBuf {
    static BUILT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    // The coverage job builds every binary once, instrumented, and names where they are: a
    // nested build here would compile an uninstrumented copy whose counters reach no profile.
    // A binary the job did not build (no test of its package needs it) is built as usual.
    if let Some(dir) = std::env::var_os("MASON_COVMAP_BINS") {
        let exe = PathBuf::from(dir).join(name);
        if exe.exists() {
            return exe;
        }
    }
    // A sharded run's build job shipped the binaries (`scripts/test-shard.py --prebuilt`) and
    // names where they are: a nested build here would recompile the workspace per shard.
    if let Some(dir) = std::env::var_os("MASON_PREBUILT_BINS") {
        let exe = PathBuf::from(dir).join(name);
        if exe.exists() {
            return exe;
        }
    }
    let exe = std::env::current_exe().unwrap();
    let target = exe.parent().unwrap().parent().unwrap();
    // The suite's build step built every helper (#2891): use it, run no nested cargo.
    let flagged = std::env::var_os("MASON_TEST_HELPERS_BUILT").is_some();
    match helper_path(target, name, flagged) {
        Ok(Some(path)) => return path,
        Ok(None) => {}
        Err(e) => panic!("{e}"),
    }
    let mut built = BUILT.lock().unwrap();
    if !built.iter().any(|b| b == name) {
        let started = Instant::now();
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        // Build into the target directory this test binary came from. The suite passes
        // `--target-dir` on the command line, which a nested cargo does not inherit, so without
        // this the binary lands in the worktree's `target/` while we return a path under the
        // suite's: a narrowed run (`-p mason-daemon --test it`) then finds no `mason` at all,
        // or a stale one left in a restored cache.
        let target_root = target.parent().unwrap();
        let mut cmd = std::process::Command::new(cargo);
        cmd.args(bin_build_args(package, name))
            .arg("--target-dir")
            .arg(target_root);
        // The suite's runner gives this process RUSTC_BOOTSTRAP=1 (s634) and cargo gives it
        // CARGO_MANIFEST_DIR, CARGO_PKG_*; build scripts (`ring`'s) rerun when those change,
        // so a build that kept them would recompile the workspace the suite's build compiled.
        strip_nested_cargo_env(&mut cmd);
        let ok = cmd.status().unwrap().success();
        assert!(ok, "could not build {name}");
        built.push(name.to_string());
        report_phase(&format!("bin:{name}"), started.elapsed().as_millis());
    }
    target.join(name)
}

/// Where a helper binary is when the suite's build step built it (`built`): the file under the
/// profile's `target`, or an error naming that step when it is missing. `Ok(None)` when it was not
/// built by the suite (a test run by hand): the caller builds it.
pub fn helper_path(target: &Path, name: &str, built: bool) -> Result<Option<PathBuf>, String> {
    if !built {
        return Ok(None);
    }
    let path = target.join(name);
    if path.exists() {
        Ok(Some(path))
    } else {
        Err(format!(
            "{} is missing: the helper binaries are built by the suite's build step; run \
             `scripts/build-test-helpers.sh`",
            path.display()
        ))
    }
}

/// The variables to drop from a nested `cargo`, given the names of the current environment.
/// Cargo and `scripts/test-shard.py` set these for a test binary; `ring`'s build script declares
/// `rerun-if-env-changed` for `CARGO_MANIFEST_DIR` and `CARGO_PKG_NAME`, so a nested build that
/// kept them reruns it and rebuilds rustls and everything above it. It watches `OUT_DIR` too, which
/// cargo sets for the tests of a package with a build script (`mason-daemon`): a nested build that
/// kept it leaves the next cargo call, which has none, to rebuild again. `CARGO`, `CARGO_HOME`,
/// `CARGO_TARGET_DIR`, `CARGO_BUILD_*` and the like are kept: the nested build needs them.
/// A copy lives in `crates/adapters/tests/common/mod.rs`; keep the two in step.
pub fn nested_cargo_env_removals<I, S>(names: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    names
        .into_iter()
        .map(|n| n.as_ref().to_string())
        .filter(|n| {
            matches!(
                n.as_str(),
                "CARGO_MANIFEST_DIR"
                    | "CARGO_MANIFEST_PATH"
                    | "CARGO_CRATE_NAME"
                    | "CARGO_PRIMARY_PACKAGE"
                    | "CARGO_TARGET_TMPDIR"
                    | "RUSTC_BOOTSTRAP"
                    | "OUT_DIR"
            ) || n.starts_with("CARGO_PKG_")
                || n.starts_with("CARGO_BIN_")
        })
        .collect()
}

/// Remove from `cmd` every variable of this process that a nested cargo must not inherit.
pub fn strip_nested_cargo_env(cmd: &mut std::process::Command) {
    for name in
        nested_cargo_env_removals(std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()))
    {
        cmd.env_remove(name);
    }
}

/// The `cargo` arguments that build `name` of `package` for [`bin`]. A daemon binary is built
/// with the `test-config` feature, as the test build's own `masond` is: both land on the same
/// `target/debug/masond`, and one built without it would read the machine's real CPU and disk
/// for every daemon started after it, so the gates hold and the tests wait on them.
pub fn bin_build_args(package: &str, name: &str) -> Vec<String> {
    let mut args: Vec<String> = ["build", "-q", "-p", package, "--bin", name]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if package == "mason-daemon" {
        args.extend(["--features".to_string(), "test-config".to_string()]);
    }
    args
}

/// The phases a [`Scratch`] world reports, in the order `Scratch::new` runs them.
pub const SCRATCH_PHASES: [&str; 4] = ["sweep", "slot", "claim", "git"];

/// The line for one phase of a test's world set-up, or nothing when `on` is false. A pure
/// function: the switch is a parameter so a test can check it without the process environment.
pub fn format_phase(on: bool, phase: &str, ms: u128, test: &str) -> Option<String> {
    on.then(|| format!("mason-world-phase {phase} {ms} {test}"))
}

/// `MASON_WORLD_PHASES=1` turns the phase lines on; read once.
fn phases_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("MASON_WORLD_PHASES").is_ok_and(|v| v == "1"))
}

/// Write `line` and its newline to `out` in one write.
///
/// The log of a test run is the process's stdout and stderr together, and stderr is unbuffered:
/// `writeln!` with arguments writes each piece by itself, so libtest's `test … ok` line could
/// land inside ours. CI keeps only the lines that start with `test `, so that test then read as
/// never run (s4720).
pub fn write_line(out: &mut impl std::io::Write, line: &str) {
    let _ = out.write_all(format!("{line}\n").as_bytes());
}

/// Say, on the process's stderr (past output capture, as [`report_world_wait`]), how long
/// `phase` took for the running test. Writes nothing unless the switch is on.
pub fn report_phase(phase: &str, ms: u128) {
    let me = std::thread::current();
    if let Some(line) = format_phase(phases_on(), phase, ms, me.name().unwrap_or("?")) {
        write_line(&mut std::io::stderr(), &line);
    }
}

/// Run `f` and report how long it took as `phase`.
pub fn timed<T>(phase: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let r = f();
    report_phase(phase, t.elapsed().as_millis());
    r
}

thread_local! {
    /// When this test's daemon started, until the first wait that succeeds reports `first_launch`.
    static DAEMON_STARTED: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

pub struct Scratch {
    pub root: tempfile::TempDir,
    pub origin: PathBuf,
    pub repo: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub script: PathBuf,
    /// The starting repositories this world's were copied from.
    #[cfg(unix)]
    seed: Arc<template::Snapshot>,
    daemons: std::sync::Mutex<Vec<Started>>,
    /// Held for as long as this scratch world lives (declared last, so released last).
    _slot: Option<Slot>,
    /// The root's `owner.lock`, held while this world lives.
    _owner: Owner,
}

/// How many scratch worlds (each a real daemon with step hosts, git and a scripted
/// agent) run at once on the whole machine, across every test binary and every task's
/// suites. A per-binary limit let N binaries run 8*N daemons and hang the Mac. A test
/// waits for a slot before its world exists, so the wait never counts against its
/// deadlines. A test that already holds a world does not wait for its next one
/// ([`slots::claim`]). `MASON_TEST_WORLDS` lowers the number for one run; a higher one opens no
/// more slots than the machine's.
///
/// The number is a node's ([`mason_daemon::node_run::node_test_worlds`]): two thirds of the
/// cores, from 2 to 16. It was a quarter of the cores, at most 8, set on an 18-core Mac: on the
/// 36-core coordinator the suites queued for those 8 while three quarters of the CPU was idle
/// (2026-12-27).
pub fn world_limit() -> usize {
    let asked = std::env::var("MASON_TEST_WORLDS")
        .ok()
        .and_then(|v| v.parse().ok());
    asked
        .filter(|n| *n > 0)
        .unwrap_or(usize::MAX)
        .min(machine_worlds())
}

fn machine_worlds() -> usize {
    let cpus = std::thread::available_parallelism().map_or(4, |n| n.get());
    mason_daemon::node_run::node_test_worlds(cpus)
}

/// The margin a test waits for a world slot beyond the longest a holder may hold one
/// (`MASON_TEST_WORLD_MAX_S`, see [`slots::patience`]), before it goes ahead without one.
///
/// Going ahead is what the wait always ends in when it ends badly: a test that makes two worlds
/// cannot deadlock on its own slot, and a slot held by a leaked or hung process cannot stop the
/// suite for good. So a long patience only delays. It was 600 s, and in a week of recorded
/// times tests that needed one second were charged 284, 384, 601 and 602 s, 160 of the 196
/// minutes of the workspace's slowest tests. A world is held for seconds by most tests and for
/// a few minutes by the slowest, so two minutes outlasts an ordinary queue (the wait is fair,
/// see [`slots`]) and still gives up quickly on a slot that is not coming free.
pub const WORLD_PATIENCE: Duration = Duration::from_secs(120);

#[cfg(unix)]
struct Slot(#[allow(dead_code)] slots::Claim);

#[cfg(unix)]
impl Slot {
    fn take() -> Slot {
        let t = std::time::Instant::now();
        // Outlast the watchdog: a hung holder is killed after `slots::max_hold()`, and its
        // waiters must still be waiting then.
        let patience = slots::patience(WORLD_PATIENCE, slots::max_hold());
        slots::identify_from_env(world_limit());
        let claim = slots::claim(&slots::shared_dir(), machine_worlds(), patience);
        // The wait counts in libtest's `--report-time`; say how long it was so the parser can
        // take it off (#778). The thread's name is the test's name.
        let ms = t.elapsed().as_millis();
        report_phase("slot", ms);
        if ms >= 50 {
            let me = std::thread::current();
            report_world_wait(ms, me.name().unwrap_or("?"));
        }
        Slot(claim)
    }
}

/// Say, in the run's log, that test `name` waited `ms` for a world slot.
///
/// This writes to the process's stderr itself. `eprintln!` is captured by libtest for the
/// running test and shown only if it fails, so for a passing test (every one that matters here)
/// the line never reached the log and the parser (`mason-testing`'s `subtract_world_waits`)
/// never saw it: the recorded time of a test that waited 600 s stayed 600 s.
#[cfg(unix)]
pub fn report_world_wait(ms: u128, name: &str) {
    write_line(
        &mut std::io::stderr(),
        &format!("mason-world-wait {ms} {name}"),
    );
}

/// Windows has no flock-based slots; the daemon tests only build there, never run.
#[cfg(not(unix))]
struct Slot;

#[cfg(not(unix))]
impl Slot {
    fn take() -> Slot {
        Slot
    }
}

static PROCESS_WORLD: std::sync::OnceLock<Slot> = std::sync::OnceLock::new();

/// Take one world slot for the whole test process, once, and let every [`Scratch`] made after
/// it share it instead of taking its own. For a binary whose tests run one at a time under a
/// process-wide lock (so one world exists at a time): each test taking its own slot waited up
/// to its whole patience ([`WORLD_PATIENCE`]) for it with the lock held while other binaries held every slot, and the
/// waits of the tests queued behind added up. Call it with the lock held.
pub fn hold_world_for_process() {
    PROCESS_WORLD.get_or_init(|| {
        let slot = Slot::take();
        // Held on purpose for the whole process, so not a hang.
        #[cfg(unix)]
        if let Some(h) = &slot.0.held {
            h.unwatch();
        }
        slot
    });
}

/// What the scripted agent commits. Every task's worktree also gets a file of its
/// own, so a task that starts after another has landed still has something to
/// commit, whatever the timing (identical commits would leave it with nothing).
pub const TASK_SCRIPT_COMMIT: &str = "echo hello > hello.txt && echo task > unique-$(basename \"$PWD\").txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm 'add hello'";

/// The same as `TASK_SCRIPT_COMMIT` (kept for the tests that named it).
pub const UNIQUE_COMMIT: &str = TASK_SCRIPT_COMMIT;

pub fn sh(cwd: &Path, args: &[&str]) -> String {
    git::quiet_test_repos();
    git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"))
}

/// The repositories a scratch world starts with, made by git under `root`: a bare `o.git`
/// and its clone `repo`, one commit on `main`, fetched, the clone on another branch.
fn make_starting_repos(root: &Path) {
    let origin = root.join("o.git");
    let repo = root.join("repo");
    std::fs::create_dir_all(&origin).unwrap();
    sh(&origin, &["init", "-q", "--bare", "-b", "main"]);
    sh(root, &["clone", "-q", origin.to_str().unwrap(), "repo"]);
    sh(&repo, &["checkout", "-q", "-b", "main"]);
    std::fs::write(repo.join("README"), "scratch\n").unwrap();
    sh(&repo, &["add", "-A"]);
    sh(&repo, &["commit", "-q", "-m", "init"]);
    sh(&repo, &["push", "-q", "origin", "main"]);
    // As a daemon's first fetch leaves it (see [`Scratch::prefetch`]).
    sh(&repo, &["fetch", "-q", "--prune", "origin"]);
    // The owner's checkout sits on another branch, as it would while MASON works.
    sh(&repo, &["checkout", "-q", "-b", "owner-work"]);
}

/// [`make_starting_repos`], run once for many worlds.
#[cfg(unix)]
fn starting_repos() -> Arc<template::Snapshot> {
    static MADE: template::Cache = template::Cache::new();
    static MAKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = MAKING.lock().unwrap_or_else(|e| e.into_inner());
    MADE.get("").unwrap_or_else(|| {
        let dir = tempfile::Builder::new()
            .prefix("mason-test-repos-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        make_starting_repos(&root);
        MADE.put("", template::Snapshot::read(&root, &["o.git", "repo"]))
    })
}

/// A daemon this world started, and the probe of its threads, which outlives it.
struct Started {
    daemon: std::sync::Weak<Daemon>,
    threads: Box<dyn Fn() -> Vec<String> + Send>,
}

/// How long a world's end waits for its daemons' threads. A thread that outlasts it leaves the
/// root for a later sweep, at worst.
const THREADS_PATIENCE: Duration = Duration::from_secs(20);

/// Wait until no thread that can still write into a world is running. The request pools'
/// threads are left out: they end only when the daemon itself is dropped, which a test that
/// still holds it has not done.
fn wait_for_threads(started: &[Started]) {
    let end = Instant::now() + THREADS_PATIENCE;
    loop {
        let busy: Vec<String> = started
            .iter()
            .flat_map(|s| (s.threads)())
            .filter(|n| !n.starts_with("blocking-") && !n.starts_with("views-"))
            .collect();
        if busy.is_empty() {
            return;
        }
        if Instant::now() >= end {
            eprintln!("mason-test: daemon threads still running at the world's end: {busy:?}");
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Drop for Scratch {
    /// Step hosts outlive their daemon by design, so a test's temp dir going away
    /// would leave them (and their agents) running for ever. Runs on a panic too.
    fn drop(&mut self) {
        let started = self.daemons.get_mut().unwrap_or_else(|e| e.into_inner());
        for daemon in started.iter().filter_map(|s| s.daemon.upgrade()) {
            daemon.shut_down();
        }
        // The hosts first, so the jobs that follow them end; again once the threads are gone,
        // for a host one of them was still launching.
        kill_hosts(&self.data_dir);
        wait_for_threads(started);
        kill_hosts(&self.data_dir);
        // Removed here, not by `TempDir`: that gives up on the first thing that is written
        // while it works, says nothing, and may already have taken `owner.lock`.
        #[cfg(unix)]
        {
            orphans::remove_world(self.root.path());
            self.root.disable_cleanup(true);
        }
    }
}

/// A child that runs in a process group of its own and whose whole group is killed when this
/// is dropped, on a panic too, so a test that fails does not leave its `sleep` or gate loop
/// running (and holding a test shard's output pipe open).
#[cfg(unix)]
pub struct GroupChild {
    child: std::process::Child,
}

#[cfg(unix)]
impl GroupChild {
    /// Spawn `cmd` as the leader of a new process group.
    pub fn spawn(cmd: &mut std::process::Command) -> std::io::Result<GroupChild> {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        Ok(GroupChild {
            child: cmd.spawn()?,
        })
    }

    /// Kill the child's group now.
    pub fn kill_group(&mut self) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(self.child.id() as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
impl std::ops::Deref for GroupChild {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.child
    }
}

#[cfg(unix)]
impl std::ops::DerefMut for GroupChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.child
    }
}

#[cfg(unix)]
impl Drop for GroupChild {
    fn drop(&mut self) {
        self.kill_group();
    }
}

/// A shell loop that blocks until `gate` exists and ends by itself when the test that made it
/// is gone: a killed test never runs its cleanup, and a loop with no such exit runs for ever
/// once its step host is dead, spawning a `sleep` every tick. Use it in place of a bare
/// `while [ ! -f F ]; do sleep T; done`.
pub fn gate_loop(gate: &Path, tick: &str) -> String {
    gate_loop_for(&gate.display().to_string(), tick)
}

/// As [`gate_loop`], for a gate named by a shell word (`$G/go`, `{dir}/go` already filled in).
pub fn gate_loop_for(gate: &str, tick: &str) -> String {
    format!(
        "while [ ! -e '{gate}' ] && kill -0 {} 2>/dev/null; do sleep {tick}; done",
        std::process::id()
    )
}

/// Creates the file a test's `while [ ! -f F ]` gate loop waits for when dropped, so a failing
/// test lets the loop end.
pub struct OpenOnDrop(pub PathBuf);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.0, "");
    }
}

#[cfg(unix)]
pub mod orphans {
    use nix::fcntl::{Flock, FlockArg};
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};

    /// One process of `ps`.
    struct Proc {
        pid: i32,
        ppid: i32,
        pgid: i32,
        uid: u32,
        /// How long it has run.
        age: std::time::Duration,
        command: String,
    }

    fn process_table() -> Vec<Proc> {
        let Ok(out) = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,pgid=,uid=,etime=,command="])
            .output()
        else {
            return vec![];
        };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                let pid = it.next()?.parse().ok()?;
                let ppid = it.next()?.parse().ok()?;
                let pgid = it.next()?.parse().ok()?;
                let uid = it.next()?.parse().ok()?;
                let age = parse_etime(it.next()?)?;
                let command = it.collect::<Vec<_>>().join(" ");
                Some(Proc {
                    pid,
                    ppid,
                    pgid,
                    uid,
                    age,
                    command,
                })
            })
            .collect()
    }

    /// `ps`'s `etime`: `[[dd-]hh:]mm:ss`.
    pub fn parse_etime(s: &str) -> Option<std::time::Duration> {
        let (days, rest) = match s.split_once('-') {
            Some((d, r)) => (d.parse::<u64>().ok()?, r),
            None => (0, s),
        };
        let mut secs = 0u64;
        let mut parts = 0;
        for p in rest.split(':') {
            secs = secs * 60 + p.parse::<u64>().ok()?;
            parts += 1;
        }
        if parts > 3 {
            return None;
        }
        Some(std::time::Duration::from_secs(days * 86_400 + secs))
    }

    /// Whether a command line is one of this suite's own fixtures: a gate loop
    /// (`while [ ! -f <gate> ]; do sleep 0.05; done`, with or without the `msgate`/`pmr`
    /// preamble), a scripted `checks.sh` / `wait.sh`, a test binary's `hangs` test, or the
    /// test repos' hook-less `git`. Only the shape counts; the caller requires the process to
    /// be an orphan of this user's and old.
    pub fn is_leaked_fixture(command: &str) -> bool {
        let gate_loop = command.contains("while [ ")
            && command.contains("do sleep 0.")
            && command.contains("; done");
        let scripted = [
            "sh checks.sh",
            "sh ./checks.sh",
            "sh wait.sh",
            "sh ./wait.sh",
        ]
        .iter()
        .any(|s| command == *s || command.starts_with(&format!("{s} ")));
        let hangs = command.contains("/target/covmap/") && command.ends_with(" hangs --exact");
        let git = command.starts_with("git -c core.hooksPath=/dev/null");
        gate_loop || scripted || hangs || git
    }

    /// Orphans (parent 1) of this user, at least `min_age` old, that look like this suite's
    /// fixtures. A step host that died (a killed test binary, a timeout) leaves its agent's
    /// gate loops re-parented to launchd, and nothing in their command line names the scratch
    /// root, so the sweep by root cannot find them. A live fixture always has its step host
    /// as its parent, so an old orphan is never one that is still wanted.
    fn leaked_fixtures(table: &[Proc], min_age: std::time::Duration) -> Vec<i32> {
        // This process's own uid, read from the same table (nix's `getuid` needs a feature).
        let me = std::process::id() as i32;
        let Some(uid) = table.iter().find(|p| p.pid == me).map(|p| p.uid) else {
            return vec![];
        };
        table
            .iter()
            .filter(|p| p.ppid == 1 && p.pid > 1 && p.uid == uid && p.age >= min_age)
            .filter(|p| is_leaked_fixture(&p.command))
            .map(|p| p.pid)
            .collect()
    }

    /// How old an orphaned fixture must be before a sweep stops it.
    const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_secs(15 * 60);

    /// Stop this user's orphaned fixtures older than `min_age`. Only the processes
    /// themselves are signalled, never a group: an orphan's group may still hold a live
    /// test's process. Returns how many it signalled.
    pub fn sweep_leftovers(min_age: std::time::Duration) -> usize {
        let _one_sweep = SweepGuard::take();
        stop_leftovers(min_age)
    }

    fn stop_leftovers(min_age: std::time::Duration) -> usize {
        use nix::sys::signal::{kill, Signal};
        use nix::unistd::Pid;
        let pids = leaked_fixtures(&process_table(), min_age);
        for pid in &pids {
            let _ = kill(Pid::from_raw(*pid), Signal::SIGKILL);
        }
        pids.len()
    }

    /// The `/tmp/ms*` scratch root a command line's `--dir` or `--data-dir` names, if any.
    /// Only that shape matches: a real pipeline's hosts live elsewhere.
    pub fn scratch_root_of(command: &str) -> Option<PathBuf> {
        let mut words = command.split(' ');
        while let Some(w) = words.next() {
            if w != "--dir" && w != "--data-dir" {
                continue;
            }
            let path = Path::new(words.next()?);
            let rest = path
                .strip_prefix("/tmp")
                .or_else(|_| path.strip_prefix("/private/tmp"))
                .ok()?;
            let first = rest.components().next()?.as_os_str().to_str()?;
            if first.starts_with("ms") && first.len() > 2 {
                return Some(Path::new("/tmp").join(first));
            }
        }
        None
    }

    /// How old a root without `owner.lock` must be before it counts as left over: an older
    /// test binary (made before locks) may still be running in a younger one.
    const LOCKLESS_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

    /// The same for what is left of a world (see [`world_remains`]): longer than any test runs.
    const REMAINS_AGE: std::time::Duration = std::time::Duration::from_secs(30 * 60);

    /// Whether `root`, which has no `owner.lock`, is what a removed world left: it is named as
    /// [`super::Scratch`] names its root (`ms` and six characters, so not a test's own
    /// `msgate…` directory) and holds nothing, or something only a world holds. A world takes
    /// its lock before it makes anything, so such a root has had its lock removed.
    fn world_remains(root: &Path) -> bool {
        let named = root.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.len() == 8 && n.starts_with("ms") && n.bytes().all(|b| b.is_ascii_alphanumeric())
        });
        if !named {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            return false;
        };
        let mut empty = true;
        for e in entries.flatten() {
            empty = false;
            let name = e.file_name();
            let name = name.to_string_lossy();
            // The mark alone is left when a sweep wrote it while the root was being removed.
            if ["d", "c", "repo", "o.git", SWEPT].contains(&name.as_ref())
                || name.starts_with("script.json")
            {
                return true;
            }
        }
        empty
    }

    /// The scratch root's ownership: an exclusive `flock` on `<root>/owner.lock`, held for
    /// the scratch's life. The kernel drops it when the process dies, however it dies.
    pub struct Owner(#[allow(dead_code)] Option<Flock<File>>);

    /// Take ownership of `root`, writing this pid in the lock file for diagnostics. The pid
    /// is written after the lock is held, so a sweep that sees an unlocked, empty file knows
    /// the owner is still starting up.
    pub fn claim(root: &Path) -> Owner {
        let open = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("owner.lock"));
        let Ok(file) = open else { return Owner(None) };
        let Ok(mut lock) = Flock::lock(file, FlockArg::LockExclusiveNonblock) else {
            return Owner(None);
        };
        let _ = lock.set_len(0);
        let _ = write!(&mut *lock, "{}", std::process::id());
        Owner(Some(lock))
    }

    /// What a root's lock says.
    #[derive(PartialEq, Debug)]
    enum Lock {
        Missing,
        Held,
        /// Nobody holds it and a pid was written: the owner is gone.
        Free,
        /// Nobody holds it and nothing was written: an owner between create and lock.
        Starting,
    }

    fn lock_state(root: &Path) -> Lock {
        let path = root.join("owner.lock");
        if !path.exists() {
            return Lock::Missing;
        }
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
            return Lock::Held;
        };
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Err(_) => Lock::Held,
            Ok(lock) => {
                if lock.metadata().map_or(0, |m| m.len()) > 0 {
                    Lock::Free
                } else {
                    Lock::Starting
                }
            }
        }
    }

    fn age(path: &Path) -> std::time::Duration {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .unwrap_or_default()
    }

    /// What the sweep makes of a scratch root that exists.
    #[derive(PartialEq, Debug)]
    enum Fate {
        /// Its owner holds it (or may be starting up): never touched.
        Alive,
        /// Its owner is gone: stop what runs under it, then remove it.
        Dead,
        /// No lock, and either what a world left or over a day old (an older test binary's):
        /// removed only if no process references it, and nothing is stopped.
        Stale,
    }

    fn fate(root: &Path) -> Fate {
        match lock_state(root) {
            Lock::Held => Fate::Alive,
            Lock::Free => Fate::Dead,
            Lock::Starting | Lock::Missing if age(root) > LOCKLESS_AGE => Fate::Stale,
            Lock::Missing if age(root) > REMAINS_AGE && world_remains(root) => Fate::Stale,
            Lock::Starting | Lock::Missing => Fate::Alive,
        }
    }

    /// Remove a dead root, its mark and `owner.lock` last and only once the rest is gone: a
    /// removal cut short (the test binary ended) or one that failed (something was written
    /// meanwhile) leaves a free lock with a pid in it, so the next sweep still knows the root
    /// is dead.
    fn remove_root(root: &Path) {
        let lock = root.join("owner.lock");
        let swept = root.join(SWEPT);
        let mut emptied = true;
        for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let path = e.path();
            if path == lock || path == swept {
                continue;
            }
            let removed = if e.file_type().is_ok_and(|t| t.is_dir()) {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            emptied &= match removed {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
        }
        if emptied {
            let _ = std::fs::remove_file(&swept);
            let _ = std::fs::remove_file(&lock);
            let _ = std::fs::remove_dir(root);
        }
    }

    /// Remove a world's root, trying again while something is still being written into it (a
    /// killed host's last beat, a git its daemon had started). One that stays keeps its lock,
    /// for a sweep.
    pub fn remove_world(root: &Path) {
        for _ in 0..100 {
            remove_root(root);
            if !root.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        eprintln!("mason-test: {} could not be removed", root.display());
    }

    /// The sweep of `roots` alone, done before it returns: what a test of the sweep calls, so
    /// that it neither waits for nor depends on what else is in `/tmp`.
    pub fn sweep_these(roots: &[&Path]) {
        let _one_sweep = SweepGuard::take();
        for root in sweep_processes(Some(roots), true) {
            remove_root(&root);
        }
    }

    /// Held for a whole sweep. A sweep probes each `owner.lock` with a non-blocking flock, so
    /// a second sweep probing at the same moment reads a dead root as held and skips it.
    /// Sweeps of this process queue on a mutex, those of other test binaries on a lock file.
    struct SweepGuard(
        #[allow(dead_code)] std::sync::MutexGuard<'static, ()>,
        #[allow(dead_code)] Option<Flock<File>>,
    );

    impl SweepGuard {
        fn mutex() -> &'static std::sync::Mutex<()> {
            static M: std::sync::Mutex<()> = std::sync::Mutex::new(());
            &M
        }

        fn take() -> SweepGuard {
            let m = Self::mutex().lock().unwrap_or_else(|e| e.into_inner());
            let file = lock_file("/tmp/.mason-test-sweep.lock")
                .and_then(|f| Flock::lock(f, FlockArg::LockExclusive).ok());
            SweepGuard(m, file)
        }

        /// The guard if nobody is sweeping now.
        fn try_take() -> Option<SweepGuard> {
            let m = Self::mutex().try_lock().ok()?;
            let file = try_lock("/tmp/.mason-test-sweep.lock")?;
            Some(SweepGuard(m, Some(file)))
        }
    }

    fn lock_file(path: &str) -> Option<File> {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .ok()
    }

    fn try_lock(path: &str) -> Option<Flock<File>> {
        Flock::lock(lock_file(path)?, FlockArg::LockExclusiveNonblock).ok()
    }

    /// How long after one test binary's sweep the next one starts without its own.
    const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

    /// Whether the last sweep, marked by `stamp`'s time, is at least `every` ago; if so the
    /// mark is renewed. One `stat` for a process that need not sweep, so a runner that starts
    /// a process per test does not scan `/tmp` for each.
    pub fn sweep_due(stamp: &Path, every: std::time::Duration) -> bool {
        let fresh = std::fs::metadata(stamp)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a < every);
        if !fresh {
            let _ = std::fs::write(stamp, std::process::id().to_string());
        }
        !fresh
    }

    /// Left in a dead root by the sweep that stopped its processes. Such a root no longer asks
    /// for an early sweep: a removal that did not finish waits for the next one that is due.
    const SWEPT: &str = "swept";

    /// Whether the owner of `root` took its lock and is gone, and no sweep has been there
    /// since. An empty lock is an owner that is still taking it, and is not even probed: the
    /// probe would take the lock from it.
    fn owner_gone(root: &Path) -> bool {
        !root.join(SWEPT).exists()
            && std::fs::metadata(root.join("owner.lock")).is_ok_and(|m| m.len() > 0)
            && lock_state(root) == Lock::Free
    }

    /// Whether to sweep now: a sweep is due ([`sweep_due`]), or one of `roots` has lost its
    /// owner and not been swept. A test killed just after a sweep leaves hosts that the next
    /// test's first world has to stop, however fresh the mark is.
    pub fn sweep_wanted(stamp: &Path, every: std::time::Duration, roots: &[PathBuf]) -> bool {
        sweep_due(stamp, every) || roots.iter().any(|r| owner_gone(r))
    }

    /// The directories in `/tmp` named as scratch roots are.
    fn tmp_roots() -> Vec<PathBuf> {
        std::fs::read_dir("/tmp")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.starts_with("ms") && name.len() > 2
            })
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect()
    }

    /// The names of the `/tmp/ms*` entries any command line mentions, under either spelling
    /// of `/tmp`. Read once, so that looking a root up does not go through the table again.
    fn referenced(table: &[Proc]) -> std::collections::HashSet<&str> {
        let mut names = std::collections::HashSet::new();
        for p in table {
            for (at, _) in p.command.match_indices("/tmp/ms") {
                let rest = &p.command[at + "/tmp/".len()..];
                let end = rest
                    .find(|c: char| !c.is_ascii_alphanumeric())
                    .unwrap_or(rest.len());
                names.insert(&rest[..end]);
            }
        }
        names
    }

    /// Stop what runs under dead roots, and return the roots to remove: the dead ones and,
    /// with `with_stale`, the lock-less ones nothing references. `only` limits the sweep to
    /// those roots. The caller holds the [`SweepGuard`].
    fn sweep_processes(only: Option<&[&Path]>, with_stale: bool) -> Vec<PathBuf> {
        use nix::sys::signal::{kill, killpg, Signal};
        use nix::unistd::{getpgrp, getpid, Pid};
        let table = process_table();
        let used = referenced(&table);
        let wanted = |root: &Path| only.is_none_or(|o| o.contains(&root));
        let (me, my_group) = (getpid().as_raw(), getpgrp().as_raw());
        let mut dead: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        let mut stale: Vec<PathBuf> = Vec::new();
        let roots: Vec<PathBuf> = match only {
            Some(o) => o
                .iter()
                .filter(|r| r.is_dir())
                .map(|r| r.to_path_buf())
                .collect(),
            None => tmp_roots(),
        };
        for root in roots {
            match fate(&root) {
                Fate::Alive => {}
                Fate::Dead => {
                    dead.insert(root.clone());
                    seen.insert(root);
                }
                Fate::Stale => {
                    let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if with_stale && !used.contains(name) {
                        stale.push(root);
                    }
                }
            }
        }
        for p in &table {
            if let Some(root) = scratch_root_of(&p.command) {
                if wanted(&root) && !root.exists() {
                    dead.insert(root);
                }
            }
        }
        for p in &table {
            let Some(root) = scratch_root_of(&p.command) else {
                continue;
            };
            if !dead.contains(&root) || p.pid <= 1 || p.pid == me {
                continue;
            }
            // Only a group the process leads is killed whole. A test daemon runs in its job's
            // group, led by the `sh` of another job's whole test run on the same machine.
            for c in table.iter().filter(|c| c.ppid == p.pid) {
                if c.pgid == c.pid && c.pgid != my_group {
                    let _ = killpg(Pid::from_raw(c.pgid), Signal::SIGKILL);
                }
                let _ = kill(Pid::from_raw(c.pid), Signal::SIGKILL);
            }
            if p.pgid == p.pid && p.pgid != my_group {
                let _ = killpg(Pid::from_raw(p.pgid), Signal::SIGKILL);
            }
            let _ = kill(Pid::from_raw(p.pid), Signal::SIGKILL);
        }
        // Their processes are stopped: none of them asks for another early sweep.
        for root in &seen {
            let _ = std::fs::write(root.join(SWEPT), "");
        }
        stale.extend(dead.into_iter().filter(|r| seen.contains(r)));
        stale
    }

    /// The sweep, once per test binary, before its first world, and not at all when another
    /// binary is sweeping, or did within [`SWEEP_EVERY`] and no root has lost its owner since
    /// ([`sweep_wanted`]). Processes are stopped before the
    /// first world starts; the roots, which can be many and large, are removed on a thread of
    /// their own, so no test waits for the disk. One process at a time removes lock-less
    /// roots, so that a large backlog is not gone through by every binary at once.
    pub fn sweep_orphans() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let Some(one_sweep) = SweepGuard::try_take() else {
                return;
            };
            let stamp = Path::new("/tmp/.mason-test-sweep.stamp");
            if !sweep_wanted(stamp, SWEEP_EVERY, &tmp_roots()) {
                return;
            }
            stop_leftovers(LEFTOVER_AGE);
            let reaping = try_lock("/tmp/.mason-test-reap.lock");
            let roots = sweep_processes(None, reaping.is_some());
            drop(one_sweep);
            if !roots.is_empty() {
                std::thread::spawn(move || {
                    let _one_reaper = reaping;
                    roots.iter().for_each(|r| remove_root(r));
                });
            }
        });
    }

    /// A shell `while` loop that blocks until `release` exists, and ends early when `dir` is
    /// gone or the process `owner` (the test) is. A killed test never runs its cleanup, so the
    /// loop must notice by itself, or the step host running it polls for ever.
    pub fn blocking_loop(dir: &Path, release: &Path, owner: u32, tick: &str) -> String {
        format!(
            "while [ -d '{d}' ] && [ ! -e '{f}' ] && kill -0 {owner} 2>/dev/null; do sleep {tick}; done",
            d = dir.display(),
            f = release.display(),
        )
    }
}

#[cfg(unix)]
use orphans::{claim, sweep_orphans, Owner};

/// Orphan sweeping needs `ps` and signals; other platforms skip it.
#[cfg(not(unix))]
fn sweep_orphans() {}

#[cfg(not(unix))]
pub struct Owner;

#[cfg(not(unix))]
fn claim(_root: &Path) -> Owner {
    Owner
}

impl Scratch {
    pub fn new(test_cmd: &str, script: Value) -> Scratch {
        timed("sweep", sweep_orphans);
        let slot = if PROCESS_WORLD.get().is_some() {
            None
        } else {
            Some(Slot::take())
        };
        let root = tempfile::Builder::new()
            .prefix("ms")
            .tempdir_in("/tmp")
            .unwrap();
        let owner = timed("claim", || claim(root.path()));
        let r = std::fs::canonicalize(root.path()).unwrap();
        clean::prepare(root.path());
        let origin = r.join("o.git");
        let repo = r.join("repo");
        let git_started = Instant::now();
        #[cfg(unix)]
        let seed = {
            let seed = starting_repos();
            seed.write(&r);
            seed
        };
        #[cfg(not(unix))]
        make_starting_repos(&r);
        report_phase("git", git_started.elapsed().as_millis());

        let config_dir = r.join("c");
        std::fs::create_dir_all(config_dir.join("projects")).unwrap();
        let script_path = r.join("script.json");
        std::fs::write(&script_path, script.to_string()).unwrap();
        let s = Scratch {
            root,
            origin,
            repo,
            config_dir,
            data_dir: r.join("d"),
            script: script_path,
            #[cfg(unix)]
            seed,
            daemons: Default::default(),
            _slot: slot,
            _owner: owner,
        };
        s.write_project("scratch", test_cmd, "");
        s
    }

    /// Diagnoses are off unless `extra` says `diagnose = true`, the opposite of the product's
    /// default. With them on, a task that fails gets a recovery session; the scripted agent has
    /// no turn for it, and a session with no verdict retries the task from develop, so a test
    /// that looks late reads the retry instead of the failure (s1187, s69).
    /// The Codex home of this world's sessions: tests never read the machine's `~/.codex`.
    pub fn codex_home(&self) -> std::path::PathBuf {
        self.config_dir.join("codex-home")
    }

    pub fn write_project(&self, id: &str, test_cmd: &str, extra: &str) {
        let says = |l: &str| {
            l.trim_start()
                .strip_prefix("diagnose")
                .is_some_and(|r| r.trim_start().starts_with('='))
        };
        let diagnose = match extra.lines().any(says) {
            true => "",
            false => "diagnose = false\n",
        };
        let toml = format!(
            "path = \"{repo}\"\nbase = \"main\"\nremote = \"origin\"\ntest = \"{test}\"\nclaude_bin = \"{fake}\"\n\
             step_timeout_s = 120\ntest_timeout_s = 60\n{diagnose}{extra}\n[agent_env]\nCODEX_HOME = \"{codex}\"\nFAKE_CLAUDE_SCRIPT = \"{script}\"\n",
            repo = self.repo.display(),
            test = test_cmd,
            fake = bin("mason-adapters", "fake-claude").display(),
            script = self.script.display(),
            codex = self.codex_home().display(),
        );
        std::fs::write(
            self.config_dir.join("projects").join(format!("{id}.toml")),
            toml,
        )
        .unwrap();
    }

    pub fn config(&self) -> DaemonConfig {
        let mut c = DaemonConfig::new(
            &self.data_dir,
            &self.config_dir,
            bin("mason-step-host", "step-host"),
            bin("mason-adapters", "mason-mcp"),
        );
        c.sweep_interval = Duration::from_secs(3600);
        c.heartbeat = Duration::from_millis(100);
        c.hold_retry = Duration::from_millis(300);
        // Tests never read the machine's real load.
        c.cpu = Some(mason_daemon::cpu::FakeCpu::new(0));
        // Nor the real disk: a full volume must not hold up the suite.
        c.disk = Some(mason_daemon::disk::FakeDisk::new_gb(1000));
        // The launches the frozen-launch alert counts are the whole test process's: one test's
        // host that is slow to come up on a busy Mac must not raise an alert in every other
        // test's daemon (the notify tests count alerts and announcements exactly).
        c.launch_frozen_alert = false;
        // Tests file their tasks one after another and expect them in one batch: the window
        // stays whole unless a test is about the early formation (#731).
        c.landing_window_always = true;
        // The world is deleted with the test, so its commits need not reach the disk: each
        // synced one cost about 45 KB of writes, against 12 KB unsynced.
        c.relaxed_store_sync = true;
        // A push the remote's hook rejects counts as transient ("remote rejected", #772), and
        // the landing tries it again after each wait of the production backoff (10 + 30 + 90 s).
        // That wait, once per failure, was the ~131 s the tests that reject pushes spent
        // (s1576). A short one keeps the retries and drops the clock; tests about the backoff
        // set their own.
        c.network_backoff = vec![Duration::from_millis(TEST_NETWORK_BACKOFF_MS); 3];
        // A batch held for want of a network looks again after this long (15 s in production);
        // tests that hold one would wait it out (#2890).
        c.network_probe = Duration::from_millis(200);
        // A push that meets no network is tried again after this long (30 s in production).
        c.outage_step = Duration::from_millis(200);
        c
    }

    /// What a daemon that ran before would already have fetched: startup reads the
    /// remote-tracking refs as they are and does no network (the watcher fetches).
    pub fn prefetch(&self) {
        #[cfg(unix)]
        if template::fetched_already(&self.repo, &self.origin) {
            return;
        }
        // Only a remote on this disk: a test that points origin at a network
        // address (a silent listener) means to leave it unanswered.
        let url = git::run(&self.repo, &["config", "remote.origin.url"])
            .map(|o| o.trim().to_string())
            .unwrap_or_default();
        if !url.starts_with('/') {
            return;
        }
        let _ = git::run_for(
            &self.repo,
            &["fetch", "-q", "--prune", "origin"],
            Duration::from_secs(120),
        );
    }

    pub fn start(&self) -> Arc<Daemon> {
        self.start_with(|_| {})
    }

    /// In-process daemons share libtest's environment. Set the world's paths at
    /// the step-host boundary instead of changing HOME or PATH under other tests.
    /// exec preserves host PIDs and the launcher still controls --clear-env and
    /// the explicitly passed step values. A node puts its own CLI shims first.
    #[cfg(unix)]
    fn isolated_host(&self, host: &Path) -> PathBuf {
        use std::io::Write;
        let mut script = tempfile::NamedTempFile::new_in(self.root.path()).unwrap();
        writeln!(
            script,
            "#!/bin/sh\ncase $PATH in {}/node/shims:*) shims=\"${{PATH%%:*}}:\" ;; *) shims= ;; esac", self.data_dir.display()
        )
        .unwrap();
        let mut pass = String::new();
        let cmd = self.command(host);
        for (key, value) in cmd.get_envs() {
            let key = key.to_str().unwrap();
            if matches!(
                key,
                "HOME"
                    | "CODEX_HOME"
                    | "TMPDIR"
                    | "PATH"
                    | "CARGO_HOME"
                    | "RUSTUP_HOME"
                    | "GRADLE_USER_HOME"
            ) {
                let value = value.unwrap().to_string_lossy().replace('\'', "'\\''");
                writeln!(script, "export {key}='{value}'").unwrap();
                pass.push_str(&format!(" --env-pass {key}"));
            }
        }
        let host = host.to_string_lossy().replace('\'', "'\\''");
        writeln!(
            script,
            "export PATH=\"$shims$PATH\"\nexec '{host}'{pass} \"$@\""
        )
        .unwrap();
        mason_platform::fs::set_executable(script.path(), true).unwrap();
        script.into_temp_path().keep().unwrap()
    }

    /// Start a daemon after letting `f` adjust its configuration.
    pub fn start_with(&self, f: impl FnOnce(&mut DaemonConfig)) -> Arc<Daemon> {
        scrub_step_env();
        self.prefetch();
        let mut c = self.config();
        #[cfg(unix)]
        {
            c.host_bin = self.isolated_host(&c.host_bin);
        }
        f(&mut c);
        git::keep_global_config();
        let d = timed("daemon_start", || Daemon::start(c).expect("daemon starts"));
        DAEMON_STARTED.with(|s| s.set(Some(Instant::now())));
        let weak = Arc::downgrade(&d);
        self.daemons.lock().unwrap().push(Started {
            daemon: weak.clone(),
            threads: Box::new(d.thread_probe()),
        });
        sample_live_daemons(weak);
        // Admission waits for the first definitions pass; a test that files work and looks at
        // admission right away would otherwise be looking at that wait.
        let end = Instant::now() + Duration::from_secs(60);
        while !d.ready_to_admit() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        d
    }

    /// Commit files to the remote's `main`, as somebody else would (a landed
    /// change to `.mason/`, a new source file, ...), without touching our clone.
    pub fn push_files(&self, files: &[(&str, &str)], msg: &str) {
        // The first push to an untouched origin does the same whoever makes it: one is
        // made by git, and the others get its files. Anything a test has changed first (a
        // hook, a branch, a running daemon) takes git's way.
        #[cfg(unix)]
        {
            static MADE: template::Cache = template::Cache::new();
            let root = self.repo.parent().unwrap();
            let untouched = !root.join("pusher").exists()
                && self.daemons.lock().unwrap().is_empty()
                && self.seed.unchanged(root, "o.git");
            if untouched {
                let key = format!("{} {msg:?} {files:?}", self.seed.id);
                match MADE.get(&key) {
                    Some(made) => made.write(root),
                    None => {
                        self.push_files_with_git(files, msg);
                        MADE.put(&key, template::Snapshot::read(root, &["o.git", "pusher"]));
                    }
                }
                return;
            }
        }
        self.push_files_with_git(files, msg);
    }

    fn push_files_with_git(&self, files: &[(&str, &str)], msg: &str) {
        let dir = self.repo.parent().unwrap().join("pusher");
        if !dir.exists() {
            sh(
                self.repo.parent().unwrap(),
                &[
                    "clone",
                    "-q",
                    self.origin.to_str().unwrap(),
                    dir.to_str().unwrap(),
                ],
            );
        }
        sh(&dir, &["pull", "-q", "origin", "main"]);
        for (path, body) in files {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-q", "-m", msg]);
        sh(&dir, &["push", "-q", "origin", "HEAD:main"]);
    }

    pub fn origin_log(&self) -> Vec<String> {
        sh(&self.origin, &["log", "--format=%s", "main"])
            .lines()
            .map(String::from)
            .collect()
    }
}

/// The commit a full or `origin/...` ref of the clone at `repo` points at: read from its
/// ref files, and asked of git only when they do not plainly say.
pub fn tip_of(repo: &Path, name: &str) -> String {
    #[cfg(unix)]
    {
        let full = match name.strip_prefix("origin/") {
            Some(branch) => format!("refs/remotes/origin/{branch}"),
            None => name.to_string(),
        };
        let read = template::read_ref(&repo.join(".git"), &full);
        if let Some(id) = read.filter(|id| !id.starts_with("ref: ")) {
            return id;
        }
    }
    sh(repo, &["rev-parse", name])
}

/// Lifetime guard for an in-process daemon fixture with its own temporary directory.
pub struct DaemonDir {
    daemon: std::sync::Weak<Daemon>,
    dir: tempfile::TempDir,
}

impl DaemonDir {
    pub fn new(daemon: &Arc<Daemon>, dir: tempfile::TempDir) -> Self {
        let daemon = Arc::downgrade(daemon);
        sample_live_daemons(daemon.clone());
        Self { daemon, dir }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for DaemonDir {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.upgrade() {
            daemon.shut_down();
        }
    }
}

/// The number of live tracked daemons can only increase when another daemon starts.
fn sample_live_daemons(daemon: std::sync::Weak<Daemon>) {
    use std::io::Write;
    static LIVE: std::sync::Mutex<Vec<std::sync::Weak<Daemon>>> = std::sync::Mutex::new(Vec::new());
    let Some(path) = std::env::var_os("MASON_TEST_DAEMON_SAMPLES") else {
        return;
    };
    let mut live = LIVE.lock().unwrap();
    live.retain(|d| d.strong_count() != 0);
    live.push(daemon);
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(log, "{}", live.len()).unwrap();
}

/// What MASON puts in the environment of a step, and what its exit-scripts runner reads.
/// When MASON runs this suite as a task's test step these are in the test process's
/// environment. A test daemon is not part of that step: its hosts inherit what it has, so a
/// check would read MASON_STEP and act as a test step.
const STEP_ENV: &[&str] = &[
    "MASON_TASK",
    "MASON_TASK_CACHE",
    "MASON_TITLE",
    "MASON_PROJECT",
    "MASON_WORKTREE",
    "MASON_BRANCH",
    "MASON_BASE",
    "MASON_STEP",
    "MASON_ATTEMPT",
    "MASON_HELD",
    "MASON_RESULT_FILE",
    "MASON_PROGRESS_FILE",
    "MASON_TESTS_ALREADY_RAN",
    "MASON_EXIT_IN_CHECK",
    "MASON_EXIT_CACHE",
    "MASON_EXIT_TREE_KEY",
    "MASON_EXIT_PASSES",
    "MASON_EXIT_REPEAT",
    "MASON_EXIT_SHARD",
    "MASON_EXIT_JOBS",
    "MASON_EXIT_ONLY",
    "MASON_EXIT_SCRIPT_LIMIT_S",
    "MASON_RUN_BUDGET_S",
    "MASON_RUN_BUDGET_MARGIN_S",
    "MASON_RUN_BUDGET_FLOOR_S",
];

/// Remove [`STEP_ENV`] from this process, for a daemon started inside it. Once: the other
/// tests of the process run meanwhile.
fn scrub_step_env() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for k in STEP_ENV {
            std::env::remove_var(k);
        }
    });
}

pub fn explore_turn() -> Value {
    json!([{"call": {"tool": "submit_plan", "args": {
        "summary": "add hello.txt", "files": ["hello.txt"], "approach": "write the file",
        "acceptance_criteria": ["hello.txt exists"]}}}])
}

pub fn develop_turn() -> Value {
    json!([
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
    ])
}

/// The script for the happy path: one explore turn, one develop turn.
pub fn happy_script() -> Value {
    json!({"steps": {"explore": [explore_turn()], "develop": [develop_turn()]}})
}

/// The record of a finished step host of `task`'s run `run`, whose CLI wrote `journal`.
pub fn finished_host(d: &Daemon, task: TaskId, run: u64, journal: &str) {
    let id = format!("t{}r{run}", task.0);
    let dir = d.cfg.hosts_dir().join(&id);
    std::fs::create_dir_all(&dir).unwrap();
    let kv = format!(
        "id={id}\nhost_pid=0\nchild_pid=0\nsock={}\nstarted_ms=0\nheartbeat_ms=0\n",
        dir.join("sock").display()
    );
    std::fs::write(dir.join("host.kv"), kv).unwrap();
    std::fs::write(dir.join("exit.kv"), "code=0\n").unwrap();
    std::fs::write(dir.join("journal"), journal).unwrap();
}

/// A path in the temporary directory that no other test has. The clock is no part of it: macOS
/// counts whole microseconds, so two tests that started together shared one directory.
pub fn outside_path(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("{name}-{}-{n}", std::process::id()));
    // A process that had this id before may have left one.
    let _ = std::fs::remove_dir_all(&path);
    let _ = std::fs::remove_file(&path);
    path
}

/// Like `happy_script`, but every task commits a file of its own (see `UNIQUE_COMMIT`),
/// for tests where tasks run one after another.
pub fn unique_script() -> Value {
    json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": UNIQUE_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
    ]]}})
}

pub fn file_task(d: &Arc<Daemon>, title: &str) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: format!("Please do: {title}"),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| {
            if let Effect::TaskCreated { task } = e {
                Some(*task)
            } else {
                None
            }
        })
        .unwrap()
}

/// File a task whose recovery ladder has no retry from develop left (decision 2842): a session
/// that ends with no verdict then goes straight to the hand-off, where it would otherwise send
/// the task back to develop first (up to `MAX_DEVELOP_RETRIES` times). For a test of what the
/// hand-off, the brief and the alert say; the ladder's own steps are tested in `fallback_ladder`.
pub fn file_task_ladder_spent(d: &Arc<Daemon>, title: &str) -> TaskId {
    let t = file_task(d, title);
    spend_ladder(d, t);
    t
}

/// Use up the retries from develop of `t`'s recovery ladder (see `file_task_ladder_spent`).
pub fn spend_ladder(d: &Arc<Daemon>, t: TaskId) {
    for _ in 0..mason_daemon::fallback::MAX_DEVELOP_RETRIES {
        d.store
            .add_recovery(
                t.0,
                mason_daemon::fallback::DEVELOP_CAUSE,
                mason_daemon::fallback::DECISION,
                "spent by the test",
                0,
                1,
            )
            .unwrap();
    }
}

/// File a task with a body and an explicit explored claim and trust.
pub fn file_task_as(
    d: &Arc<Daemon>,
    title: &str,
    body: &str,
    explored: bool,
    trust: TrustSource,
    proposed: bool,
) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: body.into(),
            priority: Priority::Normal,
            trust,
            explored,
            proposed,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| {
            if let Effect::TaskCreated { task } = e {
                Some(*task)
            } else {
                None
            }
        })
        .unwrap()
}

pub fn task_of(d: &Arc<Daemon>, t: TaskId) -> Task {
    d.world().unwrap().tasks[&t].clone()
}

/// The step names a task ran, in order.
pub fn steps_run(d: &Arc<Daemon>, t: TaskId) -> Vec<String> {
    d.world()
        .unwrap()
        .step_runs
        .values()
        .filter(|r| r.task == t)
        .map(|r| r.name.clone())
        .collect()
}

/// Every wait gets at least this long: a step host can take over a minute to
/// launch on a busy or syspolicyd-stalled Mac, and that is not a test failure.
const MIN_WAIT_SECS: u64 = 900;

/// The floor: `MASON_TEST_MIN_WAIT_S` when it holds a whole number of seconds, else
/// [`MIN_WAIT_SECS`]. A runner with nothing competing sets it lower, so a wait that can never
/// succeed gives up sooner; a wait that succeeds is unchanged.
pub fn min_wait_secs() -> u64 {
    floor_from(std::env::var("MASON_TEST_MIN_WAIT_S").ok().as_deref())
}

pub fn floor_from(v: Option<&str>) -> u64 {
    v.and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(MIN_WAIT_SECS)
}

/// What one look at a wait's condition found.
#[derive(Debug, PartialEq, Eq)]
pub enum Poll {
    /// What the test waits for has happened.
    Done,
    /// Not yet, but it still can.
    Pending,
    /// It can no longer happen, for this reason: fail now rather than sit out the floor.
    Never(String),
}

/// The loop under every wait. `expired` and `pause` are injected so the helper's own tests
/// run on a fake clock and count polls instead of measuring time.
pub fn wait_loop(
    what: &str,
    secs: u64,
    expired: &mut dyn FnMut() -> bool,
    pause: &mut dyn FnMut(),
    poll: &mut dyn FnMut() -> Poll,
) -> Result<(), String> {
    loop {
        match poll() {
            Poll::Done => return Ok(()),
            Poll::Never(why) => return Err(format!("gave up waiting for {what}: {why}")),
            Poll::Pending => {}
        }
        if expired() {
            return Err(format!("timed out after {secs}s waiting for {what}"));
        }
        pause();
    }
}

pub fn try_wait(
    what: &str,
    secs: u64,
    pause_ms: u64,
    mut poll: impl FnMut() -> Poll,
) -> Result<(), String> {
    #[cfg(unix)]
    let _waiting = slots::waiting(what);
    let end = Instant::now() + Duration::from_secs(secs);
    let mut polls = 0u32;
    let mut watched = |p: &mut dyn FnMut() -> Poll| -> Poll {
        match p() {
            Poll::Pending => {
                polls += 1;
                // One `ps` per second at most, not one per poll.
                if polls.is_multiple_of(20) {
                    if let Some(why) = daemon_gone() {
                        return Poll::Never(why);
                    }
                }
                Poll::Pending
            }
            other => other,
        }
    };
    wait_loop(
        what,
        secs,
        &mut || Instant::now() >= end,
        &mut || std::thread::sleep(Duration::from_millis(pause_ms)),
        &mut || watched(&mut poll),
    )
}

fn real_wait(what: &str, secs: u64, pause_ms: u64, poll: impl FnMut() -> Poll) {
    let r = try_wait(what, secs, pause_ms, poll);
    assert!(r.is_ok(), "{}", r.unwrap_err());
}

thread_local! {
    /// The scratch daemons this test thread started and has not dropped.
    pub static DAEMONS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Tell the world-hang watchdog that this test started daemon `pid` (see [`slots::note_child`]).
fn note_daemon(pid: u32) {
    #[cfg(unix)]
    slots::note_child(pid);
    #[cfg(not(unix))]
    let _ = pid;
}

fn forget_daemon(pid: u32) {
    #[cfg(unix)]
    slots::forget_child(pid);
    #[cfg(not(unix))]
    let _ = pid;
}

/// A test daemon of this thread that has exited and is still waiting to be reaped: it died
/// on its own (a panic, a crash), because a test that stops one reaps it at once. A daemon
/// already reaped is not reported.
pub fn daemon_gone() -> Option<String> {
    let pids = DAEMONS.with(|d| d.borrow().clone());
    for pid in pids {
        let o = Command::new("/bin/ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        if String::from_utf8_lossy(&o.stdout)
            .trim_start()
            .starts_with('Z')
        {
            return Some(format!("the test daemon (pid {pid}) exited while waiting"));
        }
    }
    None
}

/// Wait for `f`, at least [`MIN_WAIT_SECS`] if it stays possible. Fails at once when a scratch
/// daemon of this test has exited.
pub fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    wait_poll(what, secs, || if f() { Poll::Done } else { Poll::Pending });
}

/// What task `t` is doing, for a wait that gave up: its state, step, activity, failure,
/// each step run with its outcome, and the logs of its hosts.
pub fn describe_task(d: &Arc<Daemon>, t: TaskId) -> String {
    let w = d.world().unwrap();
    let k = &w.tasks[&t];
    let mut runs: Vec<_> = w.step_runs.values().filter(|r| r.task == t).collect();
    runs.sort_by_key(|r| r.id.0);
    let runs: Vec<String> = runs
        .iter()
        .map(|r| format!("  {} (attempt {}): {:?}", r.name, r.attempt, r.outcome))
        .collect();
    let out = format!(
        "task {t}: state {:?}, step {:?}, activity {:?}, failure {:?} ({:?}), failures {}\nstep runs:\n{}",
        k.state,
        k.step,
        k.activity,
        k.failure,
        k.failure_class,
        k.failures,
        runs.join("\n")
    );
    drop(w);
    // What the broker holds and who waits for it: a task stuck in a step shows its holder here.
    let broker = format!(
        "waiting: {:?}\nbroker: {}",
        d.broker.explain_task(t),
        d.broker.snapshot()
    );
    format!(
        "{out}\n{broker}\nlogs:\n{}",
        mason_daemon::http::render_logs(d, t.0)
    )
}

/// Every batch the daemon recorded, with its phase, round, tasks and note, and what each task is
/// doing: for a wait on landing that gave up.
pub fn describe_batches(d: &Arc<Daemon>) -> String {
    let rows = d.store.batches(None, 50).unwrap_or_default();
    let mut out: Vec<String> = rows
        .iter()
        .map(|b| {
            let members: Vec<u64> = b.tasks.split(',').filter_map(|t| t.parse().ok()).collect();
            format!(
                "batch #{} phase {} round {} tasks {} landed [{}] parked [{}]: {}\n  chosen as: {:?}",
                b.id,
                b.phase,
                b.round,
                b.tasks,
                b.landed,
                b.parked,
                b.note,
                d.landing().plan_of(&members)
            )
        })
        .collect();
    if let Ok(w) = d.world() {
        let mut ts: Vec<_> = w.tasks.iter().collect();
        ts.sort_by_key(|(id, _)| id.0);
        for (id, k) in ts {
            out.push(format!(
                "task {id}: {:?} step {:?} failure {:?}",
                k.state, k.step, k.failure
            ));
        }
    }
    out.join("\n")
}

/// As [`wait_for`], and when it gives up the failure also carries `report()`.
pub fn wait_for_reporting(
    what: &str,
    secs: u64,
    mut f: impl FnMut() -> bool,
    report: impl Fn() -> String,
) {
    let r = try_wait(what, secs.max(min_wait_secs()), 50, || {
        if f() {
            Poll::Done
        } else {
            Poll::Pending
        }
    });
    if let Err(why) = r {
        panic!("{why}\n{}", report());
    }
}

/// As [`wait_for`], and the condition can also say the wait can no longer succeed.
pub fn wait_poll(what: &str, secs: u64, poll: impl FnMut() -> Poll) {
    real_wait(what, secs.max(min_wait_secs()), 50, poll);
    // The first wait that succeeds after a daemon started bounds its first launch.
    if let Some(t) = DAEMON_STARTED.with(|s| s.take()) {
        report_phase("first_launch", t.elapsed().as_millis());
    }
}

/// As [`wait_for_exact`], but the failure comes back as a message.
pub fn try_wait_for_exact(
    what: &str,
    secs: u64,
    pause_ms: u64,
    mut f: impl FnMut() -> bool,
) -> Result<(), String> {
    try_wait(what, secs, pause_ms, || {
        if f() {
            Poll::Done
        } else {
            Poll::Pending
        }
    })
}

/// As [`wait_for`] with exactly `secs` (no floor), for waits on things that need no step host.
pub fn wait_for_exact(what: &str, secs: u64, pause_ms: u64, mut f: impl FnMut() -> bool) {
    real_wait(what, secs, pause_ms, || {
        if f() {
            Poll::Done
        } else {
            Poll::Pending
        }
    });
}

pub fn state_of(d: &Arc<Daemon>, t: TaskId) -> State {
    d.world().unwrap().tasks[&t].state
}

fn terminal(s: State) -> bool {
    matches!(s, State::Failed | State::Canceled | State::Landed)
}

pub fn wait_state(d: &Arc<Daemon>, t: TaskId, want: State, secs: u64) {
    wait_state_settled(d, t, want, secs, |_| false);
}

/// Wait for task `t` to reach `want`. Fails at once if it is in another terminal state, or in
/// a state `settled` says it will not leave without the test acting.
pub fn wait_state_settled(
    d: &Arc<Daemon>,
    t: TaskId,
    want: State,
    secs: u64,
    settled: impl Fn(State) -> bool,
) {
    wait_for(&format!("task {t} to reach {want:?}"), secs, || {
        let s = state_of(d, t);
        if s != want && (terminal(s) || settled(s)) {
            let evs: Vec<String> = d
                .store
                .read_since(0, 1000)
                .unwrap()
                .iter()
                .map(|e| format!("{}: {:?}", e.seq, e.event.kind))
                .collect();
            panic!(
                "task {t} reached {s:?} while waiting for {want:?}\nevents:\n{}\nlogs:\n{}",
                evs.join("\n"),
                mason_daemon::http::render_logs(d, t.0)
            );
        }
        s == want
    });
}

/// Nothing the daemon does by itself will run failed task `t` again, so what a test reads of
/// it holds: its project has diagnoses off, as `Scratch::write_project` leaves them.
pub fn assert_stays_failed(d: &Arc<Daemon>, t: TaskId) {
    assert_eq!(
        mason_daemon::diagnose::start(d, t, StepRunId(0), false),
        Err("the project has diagnoses off".to_string())
    );
}

// ---- running the real binaries ----

use std::process::{Child, Command, Output, Stdio};

pub struct Masond {
    pub child: Child,
    data_dir: PathBuf,
}

impl Drop for Masond {
    fn drop(&mut self) {
        let pid = self.child.id();
        DAEMONS.with(|d| d.borrow_mut().retain(|p| *p != pid));
        forget_daemon(pid);
        if std::env::var_os("MASON_COVMAP").is_some() {
            // The coverage job: let the daemon exit so it writes its profile.
            stop_child(&mut self.child, STOP_POLLS, &mut || {
                std::thread::sleep(Duration::from_millis(10))
            });
        } else {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        kill_hosts(&self.data_dir);
    }
}

/// How many times [`stop_child`] looks for the child's exit before it kills it.
pub const STOP_POLLS: u32 = 500;

/// How [`stop_child`] ended the child.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Exited,
    Killed,
}

/// SIGTERM, then up to `polls` looks (`tick` between them) for the exit, then SIGKILL.
#[cfg(unix)]
pub fn stop_child(child: &mut Child, polls: u32, tick: &mut dyn FnMut()) -> Stop {
    #[cfg(unix)]
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    );
    for _ in 0..polls {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return Stop::Exited;
        }
        tick();
    }
    let _ = child.kill();
    let _ = child.wait();
    Stop::Killed
}

/// Windows has no SIGTERM: the child is killed at once.
#[cfg(not(unix))]
pub fn stop_child(child: &mut Child, _polls: u32, _tick: &mut dyn FnMut()) -> Stop {
    let _ = child.kill();
    let _ = child.wait();
    Stop::Killed
}

/// Step hosts outlive the daemon by design; tests must not leak them.
///
/// Only a host whose pids still are the processes the registry recorded (start
/// strings match, the command line names this host directory, the child leads its
/// own group) is signalled; pids 0 and 1 and our own pid and group never are. A
/// registry keeps every host that ever started, and on a busy machine (ten tasks
/// running tests at once) killing a stale pid could take down another task's host.
pub fn kill_hosts(data_dir: &Path) {
    mason_step_host::registry::reap_verified(&data_dir.join("h"));
}

impl Scratch {
    pub fn masond(&self, extra_args: &[&str], env: &[(&str, &str)]) -> Masond {
        self.masond_with(true, extra_args, env)
    }

    /// As `masond`, but with no `--port`: what the port tests need.
    pub fn masond_no_port(&self, extra_args: &[&str]) -> Masond {
        self.masond_with(false, extra_args, &[])
    }

    fn masond_with(&self, free_port: bool, extra_args: &[&str], env: &[(&str, &str)]) -> Masond {
        self.prefetch();
        let mut cmd = self.command(env!("CARGO_BIN_EXE_masond"));
        let cfg = self.config();
        cmd.args(["--data-dir", &self.data_dir.display().to_string()])
            .args(["--config-dir", &self.config_dir.display().to_string()])
            .args(["--host-bin", &cfg.host_bin.display().to_string()])
            .args(["--mcp-bin", &cfg.mcp_bin.display().to_string()])
            .args([
                "--heartbeat-ms",
                "100",
                "--hold-retry-s",
                "1",
                "--sweep-ms",
                "3600000",
            ])
            .args([
                "--network-backoff-ms",
                &format!("{0},{0},{0}", TEST_NETWORK_BACKOFF_MS),
            ])
            // A free port, so parallel test daemons never collide on the default.
            .args(if free_port {
                vec!["--port", "0"]
            } else {
                vec![]
            })
            .args(extra_args)
            .stdout(Stdio::null())
            .stderr(match std::env::var("MASON_TEST_LOG") {
                // The test asks for this daemon's log in a file of its own.
                _ if env.iter().any(|(k, _)| *k == "MASON_TEST_STDERR") => env
                    .iter()
                    .find(|(k, _)| *k == "MASON_TEST_STDERR")
                    .and_then(|(_, p)| std::fs::File::create(p).ok())
                    .map_or(Stdio::null(), Stdio::from),
                // A path: append the daemon's log there (failures then quote its tail).
                Ok(p) if p.starts_with('/') => std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)
                    .map_or(Stdio::null(), Stdio::from),
                Ok(_) => Stdio::inherit(),
                Err(_) => Stdio::null(),
            });
        // Tests never read the machine's real load, and never run a sampler per daemon.
        let cpu = self.root.path().join("cpu-for-masond");
        let _ = std::fs::write(&cpu, "0\n");
        let disk = self.root.path().join("disk-for-masond");
        let _ = std::fs::write(&disk, "1000\n");
        // The daemon's gate readings come from the test config, a file the `test-config` build
        // reads. A test overrides a key with an `env` entry named `TEST_CONFIG:<key>`.
        let mut lines = format!("cpu_file={}\ndisk_file={}\n", cpu.display(), disk.display());
        lines.push_str("store_sync=off\n");
        for (k, v) in env {
            if let Some(key) = k.strip_prefix("TEST_CONFIG:") {
                lines.push_str(&format!("{key}={v}\n"));
            }
        }
        static CONFIGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = CONFIGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let config_file = self.root.path().join(format!("test-config-for-masond-{n}"));
        let _ = std::fs::write(&config_file, lines);
        cmd.env("MASON_TEST_CONFIG", &config_file);
        for (k, v) in env.iter().filter(|(k, _)| *k != "MASON_TEST_STDERR") {
            cmd.env(k, v);
        }
        let child = timed("masond_launch", || cmd.spawn().expect("masond starts"));
        DAEMON_STARTED.with(|s| s.set(Some(Instant::now())));
        DAEMONS.with(|d| d.borrow_mut().push(child.id()));
        note_daemon(child.id());
        #[cfg(unix)]
        slots::note_dir(&self.data_dir);
        Masond {
            child,
            data_dir: self.data_dir.clone(),
        }
    }

    /// Wait until the daemon has announced itself and answers.
    pub fn wait_daemon(&self, m: &mut Masond) {
        wait_for("masond to answer", 60, || {
            if let Ok(Some(st)) = m.child.try_wait() {
                panic!("masond exited early: {st}");
            }
            self.mason_within(&["status", "--json"], Duration::from_secs(20))
                .map(|o| o.status.success())
                .unwrap_or(false)
        });
    }

    /// Add fixture executables here, or opt in to a host value by name with Command::env.
    pub fn stubs(&self) -> PathBuf {
        self.root.path().join("stubs")
    }

    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        clean::command(self.root.path(), program)
    }

    pub fn mason_cmd(&self, args: &[&str]) -> Command {
        let mut c = self.command(bin("mason-pipeline", "mason"));
        c.env("MASON_UPDATE_WAIT_S", "8")
            .args(["--data-dir", &self.data_dir.display().to_string()])
            .args(["--config-dir", &self.config_dir.display().to_string()])
            .args(args);
        c
    }

    /// Like `mason`, with extra environment applied after the defaults of `mason_cmd`.
    pub fn mason_with_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut c = self.mason_cmd(args);
        for (k, v) in envs {
            c.env(k, v);
        }
        c.output().expect("mason runs")
    }

    pub fn mason(&self, args: &[&str]) -> Output {
        self.mason_cmd(args).output().expect("mason runs")
    }

    /// Like `mason`, but a call that does not return within `limit` is killed and reported
    /// as an error instead of blocking the test (task 1724).
    pub fn mason_within(&self, args: &[&str], limit: Duration) -> Result<Output, String> {
        let child = self
            .mason_cmd(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("mason runs");
        let pid = child.id();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        match rx.recv_timeout(limit) {
            Ok(r) => r.map_err(|e| format!("mason {args:?} failed to run: {e}")),
            Err(_) => {
                let _ = Command::new("/bin/kill")
                    .args(["-9", &pid.to_string()])
                    .status();
                Err(format!("mason {args:?} did not answer within {limit:?}"))
            }
        }
    }

    pub fn mason_ok(&self, args: &[&str]) -> String {
        let o = self.mason(args);
        assert!(
            o.status.success(),
            "mason {args:?} failed: {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).to_string()
    }

    pub fn task_json(&self, id: u64) -> Value {
        serde_json::from_str(&self.mason_ok(&["task", "show", &id.to_string(), "--json"])).unwrap()
    }

    pub fn wait_task(&self, id: u64, state: &str, secs: u64) {
        wait_for(&format!("task {id} to be {state}"), secs, || {
            let Ok(o) = self.mason_within(
                &["task", "show", &id.to_string(), "--json"],
                Duration::from_secs(20),
            ) else {
                return false; // one slow call is "not yet"
            };
            if !o.status.success() {
                return false; // the daemon may be down or restarting
            }
            let v: Value = serde_json::from_slice(&o.stdout).unwrap_or(Value::Null);
            let now = v["state"].as_str().unwrap_or("");
            if now != state && matches!(now, "failed" | "canceled" | "landed") {
                panic!("task {id} ended {now}, wanted {state}: {v:#}");
            }
            now == state
        });
    }
}

/// With `UPDATE_FIXTURES=1`, save a run's event log as a replay fixture:
/// one `at<TAB>kind<TAB>payload` line per event, in the on-disk text format.
pub fn maybe_record(d: &Arc<Daemon>, name: &str) {
    if std::env::var("UPDATE_FIXTURES").is_err() {
        return;
    }
    let mut out = String::new();
    for e in d.store.read_since(0, 100_000).unwrap() {
        let (kind, payload) = mason_store::encode_event(&e.event.kind);
        out.push_str(&format!("{}\t{kind}\t{payload}\n", e.event.at.0));
    }
    let path = format!(
        "{}/tests/fixtures/{name}.events",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(path, out).unwrap();
}

/// How many rotating slices a sampled run divides the crash boundaries into: a run visits one
/// slice, so any `CRASH_SLICES` consecutive run ids together visit every boundary.
pub const CRASH_SLICES: u64 = 4;

/// Whether a run visits every crash boundary: `MASON_CRASH_ALL=1`, a nightly run
/// (`MASON_NIGHTLY=1` or a scheduled GitHub event), or no run id to rotate by.
pub fn crash_all(env: &dyn Fn(&str) -> Option<String>) -> bool {
    let on = |k: &str| env(k).is_some_and(|v| !v.is_empty() && v != "0");
    on("MASON_CRASH_ALL")
        || on("MASON_NIGHTLY")
        || env("GITHUB_EVENT_NAME").as_deref() == Some("schedule")
        || crash_run_id(env).is_none()
}

/// The run id the sample rotates with: `MASON_RUN_ID`, else `GITHUB_RUN_ID`. A non-number is
/// hashed, so any string rotates.
pub fn crash_run_id(env: &dyn Fn(&str) -> Option<String>) -> Option<u64> {
    let v = env("MASON_RUN_ID").or_else(|| env("GITHUB_RUN_ID"))?;
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    Some(v.parse().unwrap_or_else(|_| fnv(v)))
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

/// Whether the boundary named `key` is in this run's sample. Deterministic in (`key`, run id).
pub fn crash_selected(key: &str, env: &dyn Fn(&str) -> Option<String>) -> bool {
    if crash_all(env) {
        return true;
    }
    let id = crash_run_id(env).unwrap_or(0);
    (fnv(key) % CRASH_SLICES + id).is_multiple_of(CRASH_SLICES)
}

/// `crash_selected` against the process environment. A skipped boundary says so on stderr; a
/// failing one panics with its own name, so it can be rerun exactly with `MASON_CRASH_ALL=1`
/// and the test's name filter.
pub fn crash_sampled(key: &str) -> bool {
    let env = |k: &str| std::env::var(k).ok();
    let yes = crash_selected(key, &env);
    if !yes {
        eprintln!(
            "crash boundary {key} is not in this run's sample (MASON_CRASH_ALL=1 visits all)"
        );
    }
    yes
}

/// The owner secrets of the daemons a test served in-process, by loopback port (#2371).
static SECRETS: std::sync::Mutex<Vec<(u16, String)>> = std::sync::Mutex::new(Vec::new());

/// Note the secret of the daemon just served on `port`, for [`connect`] and [`http_get`].
pub fn remember_secret(port: u16, d: &Daemon) {
    let s = std::fs::read_to_string(mason_daemon::loopback::secret_path(&d.cfg.data_dir))
        .unwrap_or_default();
    SECRETS.lock().unwrap().push((port, s.trim().to_string()));
}

fn secret_of(port: u16) -> String {
    let all = SECRETS.lock().unwrap();
    all.iter()
        .rev()
        .find(|(p, _)| *p == port)
        .map(|(_, s)| s.clone())
        .unwrap_or_default()
}

/// `Client::connect` with the secret of the daemon served on `port`.
pub fn connect(
    port: u16,
    enc: mason_protocol::Encoding,
) -> Result<mason_protocol::client::Client, String> {
    mason_protocol::client::Client::connect_with(port, enc, &secret_of(port))
}

/// A plain `GET` of the loopback API, with the secret: the response body.
pub fn http_get(port: u16, path: &str) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nx-mason-secret: {}\r\n\r\n",
        secret_of(port)
    )
    .unwrap();
    let mut body = String::new();
    s.read_to_string(&mut body).unwrap();
    body.split("\r\n\r\n").nth(1).unwrap_or("").to_string()
}

/// The owner secret of a daemon (or `masond`) that has served on `data_dir`.
pub fn owner_secret_in(data_dir: &Path) -> String {
    std::fs::read_to_string(mason_daemon::loopback::secret_path(data_dir))
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[cfg(test)]
mod bin_build_tests {
    use super::bin_build_args;

    #[test]
    fn a_daemon_binary_is_built_with_the_test_config_and_others_without() {
        let d = bin_build_args("mason-daemon", "masond");
        assert!(d.windows(2).any(|w| w == ["--features", "test-config"]));
        let a = bin_build_args("mason-adapters", "mason-mcp");
        assert!(!a.iter().any(|x| x == "--features"));
        assert_eq!(
            a,
            ["build", "-q", "-p", "mason-adapters", "--bin", "mason-mcp"]
        );
    }
}
