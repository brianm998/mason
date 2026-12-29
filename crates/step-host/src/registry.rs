// SPDX-License-Identifier: GPL-3.0-or-later

//! The registry: one directory per host under a root. The daemon scans it after
//! a restart to find hosts that kept running, and reads journals and exit
//! records from disk for hosts that have already gone.
//!
//! ```text
//! <root>/<id>/host.kv     written once the host is up (pid, child pid, socket)
//! <root>/<id>/journal     every byte the child wrote (stdout and stderr merged)
//! <root>/<id>/exit.kv     written once, when the child has exited
//! <root>/<id>/hb          last heartbeat time in ms, rewritten atomically until exit.kv is written
//! <root>/<id>/sock        unix socket while the host is running
//! <root>/<id>/host.err    the host's own standard error, written by the launcher
//! <root>/<id>/paused      ms the daemon has held the command stopped for heat, in total
//! <root>/<id>/memory.kv   what was stopped for using too much memory ([`crate::memory::Stop`])
//! <root>/<id>/stops       one line for each request to stop the command: when, who, how it went
//! ```

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Atomically replace `path` with `key=value` lines.
pub fn write_kv(path: &Path, pairs: &[(&str, String)]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let body: String = pairs.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path)
}

pub fn read_kv(path: &Path) -> io::Result<HashMap<String, String>> {
    let text = fs::read_to_string(path)?;
    Ok(text
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect())
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostInfo {
    pub id: String,
    pub dir: PathBuf,
    pub host_pid: u32,
    pub child_pid: u32,
    pub sock: PathBuf,
    pub started_ms: u64,
    pub heartbeat_ms: u64,
    /// The command is an agent's session (false in a record from before this was written).
    pub agent: bool,
}

impl HostInfo {
    pub fn read(dir: &Path) -> io::Result<HostInfo> {
        let kv = read_kv(&dir.join("host.kv"))?;
        let num = |k: &str| -> io::Result<u64> {
            kv.get(k).and_then(|v| v.parse().ok()).ok_or_else(|| bad(k))
        };
        Ok(HostInfo {
            id: kv.get("id").cloned().ok_or_else(|| bad("id"))?,
            dir: dir.to_path_buf(),
            host_pid: num("host_pid")? as u32,
            child_pid: num("child_pid")? as u32,
            sock: PathBuf::from(kv.get("sock").ok_or_else(|| bad("sock"))?),
            started_ms: num("started_ms")?,
            heartbeat_ms: num("heartbeat_ms")?,
            agent: kv.get("agent").is_some_and(|v| v == "true"),
        })
    }
}

/// What is left of `limit` for a host that started at `started_ms`, given the time `now`.
pub fn remaining_at(limit: std::time::Duration, started_ms: u64, now: u64) -> std::time::Duration {
    limit.saturating_sub(std::time::Duration::from_millis(
        now.saturating_sub(started_ms),
    ))
}

/// What is left of `limit` for the host in `dir`, counted from when that host started
/// (`started_ms` in its `host.kv`), so a restarted daemon does not begin the count again.
/// A host whose record cannot be read gets the whole limit.
///
/// Time the daemon held the command stopped for heat ([`paused_ms`]) is added to the limit: a
/// run is not charged for minutes it was not allowed to run.
pub fn remaining_limit(limit: std::time::Duration, dir: &Path) -> std::time::Duration {
    let limit = limit + Duration::from_millis(paused_ms(dir));
    match HostInfo::read(dir) {
        Ok(i) => remaining_at(limit, i.started_ms, now_ms()),
        Err(_) => limit,
    }
}

/// Record that `who` asked the host in `dir` to stop, and `how` that went: what a command
/// that did not end is explained by. Best effort.
pub fn note_stop(dir: &Path, who: &str, how: &str) {
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("stops"))
    {
        let _ = writeln!(f, "{} {who}: {how}", now_ms());
    }
}

/// How long, in ms in total, the daemon has held the command of the host in `dir` stopped
/// (SIGSTOP) while the machine was too hot. 0 when it never was.
pub fn paused_ms(dir: &Path) -> u64 {
    fs::read_to_string(dir.join("paused"))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}

/// Record the total [`paused_ms`] of the host in `dir`, atomically.
pub fn write_paused_ms(dir: &Path, ms: u64) -> io::Result<()> {
    let tmp = dir.join("paused.tmp");
    fs::write(&tmp, ms.to_string())?;
    fs::rename(&tmp, dir.join("paused"))
}

/// A deadline timer's check once its end has come: the paused time recorded since the timer
/// last looked (`credited`, updated here), by which the end moves out. Zero: the end stands.
pub fn new_pause_credit(dir: &Path, credited: &mut u64) -> Duration {
    let now = paused_ms(dir);
    let more = now.saturating_sub(*credited);
    *credited = (*credited).max(now);
    Duration::from_millis(more)
}

/// Whether the command of the host in `dir` really ran past `limit` (s355). A deadline
/// timer can fire after the command has already ended on its own: a restarted daemon
/// re-attaches to a host that finished long ago, counts the limit from when the host
/// started, and finds it spent. The command ran past its limit only if it was ended by a
/// signal (the timer's stop) or ended later than `limit` after it started. With no
/// records to go by, it did.
pub fn ran_past(limit: std::time::Duration, dir: &Path) -> bool {
    match (HostInfo::read(dir), ExitRecord::read(dir)) {
        (Ok(h), Ok(e)) => {
            let ran = e
                .ended_ms
                .saturating_sub(h.started_ms)
                .saturating_sub(paused_ms(dir));
            e.signal != 0 || u128::from(ran) >= limit.as_millis()
        }
        _ => true,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitRecord {
    /// -1 when killed by a signal.
    pub code: i32,
    /// 0 when the child exited normally.
    pub signal: i32,
    pub output_len: u64,
    pub ended_ms: u64,
}

impl ExitRecord {
    pub fn read(dir: &Path) -> io::Result<ExitRecord> {
        let kv = read_kv(&dir.join("exit.kv"))?;
        let n = |k: &str| {
            kv.get(k)
                .and_then(|v| v.parse::<i64>().ok())
                .ok_or_else(|| bad(k))
        };
        Ok(ExitRecord {
            code: n("code")? as i32,
            signal: n("signal")? as i32,
            output_len: n("output_len")? as u64,
            ended_ms: n("ended_ms")? as u64,
        })
    }

    pub fn write(&self, dir: &Path) -> io::Result<()> {
        write_kv(
            &dir.join("exit.kv"),
            &[
                ("code", self.code.to_string()),
                ("signal", self.signal.to_string()),
                ("output_len", self.output_len.to_string()),
                ("ended_ms", self.ended_ms.to_string()),
            ],
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostState {
    /// The host process is alive and the child has not been reported exited.
    Running,
    /// The child exited. The record and journal are on disk; the host may or
    /// may not still be lingering for a controller to collect them.
    Exited(ExitRecord),
    /// The host is gone and left no exit record (killed, or the machine
    /// restarted). The journal holds output up to that point.
    Lost,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostStatus {
    pub info: HostInfo,
    pub state: HostState,
    pub last_heartbeat_ms: Option<u64>,
    pub journal_len: u64,
}

pub fn pid_alive(pid: u32) -> bool {
    mason_platform::process::is_alive(pid)
}

/// Whether the process recorded as the host in `dir` is still that process: the pid is
/// alive, its start time is the recorded `host_start` (a reused pid has another), and it
/// is not a zombie (dead, but not yet reaped by its parent).
fn host_is_running(dir: &Path, info: &HostInfo) -> bool {
    if !pid_alive(info.host_pid) {
        return false;
    }
    let kv = read_kv(&dir.join("host.kv")).unwrap_or_default();
    let pid = info.host_pid;
    let same = match kv.get("host_start") {
        Some(want) if !want.is_empty() => start_is_cached(pid, want),
        _ => true,
    };
    same && not_zombie_cached(pid)
}

/// How long "this pid started at this time" is trusted without asking `ps` again. A process
/// keeps its start time for as long as it lives, and the pid is checked live (`pid_alive`) on
/// every call, so only a pid reused inside this window by a process that began at the same
/// second could be taken for the host.
const START_TRUST: Duration = Duration::from_secs(60);

/// How long "not a zombie" is trusted: the pollers of every host (the heat shed, the CPU
/// sampler, the restart guard) share one `ps` per host per window instead of one each.
const ZOMBIE_TRUST: Duration = Duration::from_secs(2);

type Seen<K> = std::sync::Mutex<HashMap<K, std::time::Instant>>;
static STARTS_SEEN: std::sync::LazyLock<Seen<(u32, String)>> =
    std::sync::LazyLock::new(Default::default);
static LIVE_SEEN: std::sync::LazyLock<Seen<u32>> = std::sync::LazyLock::new(Default::default);

#[cfg(all(test, unix))]
thread_local! {
    /// How many times this thread asked `ps` (a test's count).
    static PS_ASKED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn seen_within<K: std::hash::Hash + Eq + Clone>(seen: &Seen<K>, key: &K, ttl: Duration) -> bool {
    let mut m = seen.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 4096 {
        m.retain(|_, t| t.elapsed() < ttl);
    }
    m.get(key).is_some_and(|t| t.elapsed() < ttl)
}

fn note_seen<K: std::hash::Hash + Eq>(seen: &Seen<K>, key: K) {
    seen.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, std::time::Instant::now());
}

/// `proc_start(pid) == want`, asking `ps` only when the answer was not found true lately.
fn start_is_cached(pid: u32, want: &str) -> bool {
    let key = (pid, want.to_string());
    if seen_within(&STARTS_SEEN, &key, START_TRUST) {
        return true;
    }
    let same = start_is(pid, want);
    if same {
        note_seen(&STARTS_SEEN, key);
    }
    same
}

/// Not a zombie, asking `ps` only when that was not found true lately.
fn not_zombie_cached(pid: u32) -> bool {
    if seen_within(&LIVE_SEEN, &pid, ZOMBIE_TRUST) {
        return true;
    }
    let live = !is_zombie(pid);
    if live {
        note_seen(&LIVE_SEEN, pid);
    }
    live
}

/// Whether `pid` is a zombie. Always false where `ps` has no such state (Windows).
pub fn is_zombie(pid: u32) -> bool {
    #[cfg(unix)]
    {
        #[cfg(target_os = "macos")]
        if let Some(i) = bsd(pid) {
            return i.is_some_and(|i| i.zombie);
        }
        ps_field(pid, "stat").is_some_and(|s| s.starts_with('Z'))
    }
    #[cfg(windows)]
    {
        let _ = pid;
        false
    }
}

pub fn status_of(dir: &Path) -> io::Result<HostStatus> {
    let info = HostInfo::read(dir)?;
    let state = match ExitRecord::read(dir) {
        Ok(rec) => HostState::Exited(rec),
        Err(_) if host_is_running(dir, &info) => HostState::Running,
        Err(_) => HostState::Lost,
    };
    let last_heartbeat_ms = fs::read_to_string(dir.join("hb"))
        .ok()
        .and_then(|s| s.trim().parse().ok());
    let journal_len = fs::metadata(dir.join("journal")).map_or(0, |m| m.len());
    Ok(HostStatus {
        info,
        state,
        last_heartbeat_ms,
        journal_len,
    })
}

pub struct Registry {
    pub root: PathBuf,
}

impl Registry {
    pub fn new(root: impl Into<PathBuf>) -> Registry {
        Registry { root: root.into() }
    }

    pub fn host_dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    /// Every host under this root (not the retired ones in `done/`), sorted by id. Directories
    /// without a `host.kv` (a host that never finished starting) are skipped.
    pub fn scan(&self) -> io::Result<Vec<HostStatus>> {
        self.scan_where(|_| true)
    }

    /// Like `scan`, but only reads the directories whose name `keep` accepts, so
    /// a caller that wants one task's hosts does not read every host's files.
    pub fn scan_where(&self, keep: impl Fn(&str) -> bool) -> io::Result<Vec<HostStatus>> {
        let mut out = vec![];
        let entries = match fs::read_dir(&self.root) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for e in entries {
            let e = e?;
            let name = e.file_name();
            if name == DONE_DIR || !keep(&name.to_string_lossy()) {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                if let Ok(s) = status_of(&p) {
                    out.push(s);
                }
            }
        }
        out.sort_by(|a, b| a.info.id.cmp(&b.info.id));
        Ok(out)
    }
}

/// Where finished hosts go once nothing is likely to look at them: `<root>/done/<id>`.
pub const DONE_DIR: &str = "done";

/// The directory of host `id` under `root`: the live one, else the retired one in `done/`
/// when only that exists, else the live path (which may not exist).
pub fn find_dir(root: &Path, id: &str) -> PathBuf {
    let live = root.join(id);
    if live.join("host.kv").exists() {
        return live;
    }
    let done = root.join(DONE_DIR).join(id);
    if done.join("host.kv").exists() {
        done
    } else {
        live
    }
}

/// What one retention pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Retired {
    /// Ids moved from the root to `done/`.
    pub moved: Vec<String>,
    /// Ids deleted from `done/`.
    pub deleted: Vec<String>,
}

/// The newest modification time among the files a host keeps writing, and the directory
/// itself when `with_dir` (moving a directory can change its own time).
fn last_touched(dir: &Path, with_dir: bool) -> Option<SystemTime> {
    let dirs: &[&str] = if with_dir { &[""] } else { &[] };
    dirs.iter()
        .chain(["journal", "exit.kv", "hb", "host.kv"].iter())
        .filter_map(|f| fs::metadata(dir.join(f)).and_then(|m| m.modified()).ok())
        .max()
}

fn older_than(dir: &Path, now: SystemTime, age: Duration, with_dir: bool) -> bool {
    last_touched(dir, with_dir)
        .and_then(|t| now.duration_since(t).ok())
        .is_some_and(|d| d > age)
}

impl Registry {
    /// Like [`find_dir`] under this registry's root.
    pub fn find_dir(&self, id: &str) -> PathBuf {
        find_dir(&self.root, id)
    }

    /// Retire hosts nobody scans for any more. A host whose command has exited, whose host
    /// process is gone and whose files were last touched more than `finished_after` before
    /// `now` moves to `done/<id>` (with its `<id>.in` input file); one in `done/` untouched
    /// for more than `keep_done` is deleted. A host that is running, or whose state cannot
    /// be read, stays. Ids `skip` accepts are left to whoever else looks after them.
    pub fn retire_finished(
        &self,
        now: SystemTime,
        finished_after: Duration,
        keep_done: Duration,
        skip: impl Fn(&str) -> bool,
    ) -> Retired {
        let mut out = Retired::default();
        let done = self.root.join(DONE_DIR);
        for e in fs::read_dir(&self.root).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let dir = e.path();
            if name == DONE_DIR || skip(&name) || !dir.is_dir() {
                continue;
            }
            if !older_than(&dir, now, finished_after, true) {
                continue;
            }
            let Ok(st) = status_of(&dir) else { continue };
            if !matches!(st.state, HostState::Exited(_)) || pid_alive(st.info.host_pid) {
                continue;
            }
            if fs::create_dir_all(&done).is_err() || fs::rename(&dir, done.join(&name)).is_err() {
                continue;
            }
            remove_outside_socket(&dir);
            let input = self.root.join(format!("{name}.in"));
            if input.exists() {
                let _ = fs::rename(&input, done.join(format!("{name}.in")));
            }
            out.moved.push(name);
        }
        for e in fs::read_dir(&done).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if name.ends_with(".in") {
                continue;
            }
            if p.is_dir() && older_than(&p, now, keep_done, false) && fs::remove_dir_all(&p).is_ok()
            {
                let _ = fs::remove_file(done.join(format!("{name}.in")));
                out.deleted.push(name);
            }
        }
        out
    }
}

/// Read journal bytes `[offset, offset + max)` straight from disk. Used when
/// the host is gone.
pub fn read_journal(dir: &Path, offset: u64, max: usize) -> io::Result<Vec<u8>> {
    let f = fs::File::open(dir.join("journal"))?;
    let mut buf = vec![0u8; max];
    let n = mason_platform::fs::read_at(&f, &mut buf, offset)?;
    buf.truncate(n);
    Ok(buf)
}

// ---- Why a host was lost, and killing only what is verifiably ours ----

/// One kernel lookup of a process (counts like a `ps` in the tests: it is the same question).
#[cfg(target_os = "macos")]
fn bsd(pid: u32) -> Option<Option<mason_platform::process::BsdInfo>> {
    #[cfg(test)]
    PS_ASKED.with(|c| c.set(c.get() + 1));
    mason_platform::process::bsd_info(pid)
}

#[cfg(unix)]
fn ps_field(pid: u32, field: &str) -> Option<String> {
    #[cfg(all(test, unix))]
    PS_ASKED.with(|c| c.set(c.get() + 1));
    let out = std::process::Command::new("ps")
        .args(["-o", &format!("{field}="), "-p", &pid.to_string()])
        .output()
        .ok()?;
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !t.is_empty() {
        Some(t)
    } else {
        None
    }
}

/// The start time of a process as `ps` prints it (whole seconds). With the pid it
/// identifies one process, even after the OS reuses the pid.
pub fn proc_start(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        #[cfg(target_os = "macos")]
        if let Some(i) = bsd(pid) {
            return i.map(|i| i.lstart);
        }
        ps_field(pid, "lstart")
    }
    #[cfg(windows)]
    {
        mason_platform::process::start_time(pid)
    }
}

/// Whether the process `pid` started at `want`, a start time as recorded by [`proc_start`] now
/// or by an earlier build that took it from `ps`. The two spell it the same on a Mac (`%c` of
/// the C locale); where `ps` spelled it another way (another locale) a start that differs is
/// compared once more against `ps` itself, so a recorded string never stops matching.
pub fn start_is(pid: u32, want: &str) -> bool {
    match proc_start(pid) {
        None => false,
        Some(s) if s == want => true,
        #[cfg(target_os = "macos")]
        Some(_) => ps_field(pid, "lstart").as_deref() == Some(want),
        #[cfg(not(target_os = "macos"))]
        Some(_) => false,
    }
}

/// The command line of a process, as `ps` prints it.
/// On Windows this is the executable's path: there is no cheap way to read
/// another process's command line, so `reap_dir` does not check the directory
/// there (the start time already pins the process).
pub fn proc_command(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        ps_field(pid, "command")
    }
    #[cfg(windows)]
    {
        mason_platform::process::image_path(pid)
    }
}

/// The process group of a process.
pub fn proc_pgid(pid: u32) -> Option<u32> {
    #[cfg(unix)]
    {
        #[cfg(target_os = "macos")]
        if let Some(i) = bsd(pid) {
            return i.map(|i| i.pgid);
        }
        ps_field(pid, "pgid")?.parse().ok()
    }
    #[cfg(windows)]
    {
        // `spawn_group` makes every child the leader of its own job, named by its pid.
        mason_platform::process::is_alive(pid).then_some(pid)
    }
}

/// `HH:MM:SS` local time of a time in ms since the epoch.
pub fn clock(ms: u64) -> String {
    let secs = ms / 1000;
    for flag in ["-r", "-d@"] {
        let arg = if flag == "-r" {
            vec!["-r".to_string(), secs.to_string(), "+%H:%M:%S".to_string()]
        } else {
            vec![format!("-d@{secs}"), "+%H:%M:%S".to_string()]
        };
        if let Ok(o) = std::process::Command::new("date").args(&arg).output() {
            let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if o.status.success() && t.len() == 8 {
                return t;
            }
        }
    }
    let d = secs % 86400;
    format!("{:02}:{:02}:{:02} UTC", d / 3600, d % 3600 / 60, d % 60)
}

/// What is known about a host that went away without an exit record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LostReport {
    pub id: String,
    pub host_pid: u32,
    pub child_pid: u32,
    /// The host process still exists (and is the one recorded).
    pub host_alive: bool,
    /// The child still exists (and is the one recorded).
    pub child_alive: bool,
    /// The signal the host's parent saw end it; None when unknown (a daemon that
    /// did not start it, or restarted since).
    pub signal: Option<i32>,
    pub journal_len: u64,
    /// The journal's last byte is not a newline: the child was cut off mid-line.
    pub ends_mid_line: bool,
    pub last_heartbeat_ms: Option<u64>,
    /// When the host was seen gone (ms since the epoch): the detection time, not the
    /// time of death, which lies between the last heartbeat and this.
    pub at_ms: u64,
    /// The last lines of the host's `kills` ledger: who signalled it, and when.
    pub kills: Vec<String>,
    /// Where the loss is put down to: the ledger, a daemon stop, or no record.
    pub attribution: String,
}

impl std::fmt::Display for LostReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "host pid {} {} at {}",
            self.host_pid,
            if self.host_alive {
                "unreachable"
            } else {
                "gone"
            },
            clock(self.at_ms)
        )?;
        match self.signal {
            Some(s) => write!(f, ", killed by signal {s}")?,
            None => write!(f, ", signal unknown")?,
        }
        write!(f, ", no exit record")?;
        match self.last_heartbeat_ms {
            Some(h) => write!(f, ", last heartbeat {}", clock(h))?,
            None => write!(f, ", no heartbeat")?,
        }
        if !self.attribution.is_empty() {
            write!(f, "; {}", self.attribution)?;
        }
        write!(
            f,
            "; child pid {} {}",
            self.child_pid,
            if self.child_alive {
                "still running"
            } else {
                "gone"
            }
        )?;
        write!(f, "; journal {} bytes", self.journal_len)?;
        if self.ends_mid_line {
            write!(f, " (cut off mid-line)")?;
        }
        Ok(())
    }
}

fn kv_matches(kv: &HashMap<String, String>, key: &str, pid: u32) -> bool {
    match kv.get(key) {
        Some(want) if !want.is_empty() => start_is(pid, want),
        _ => pid_alive(pid),
    }
}

/// Read-only: gather what is known about a lost host in `dir`.
pub fn lost_report(dir: &Path) -> io::Result<LostReport> {
    let info = HostInfo::read(dir)?;
    let kv = read_kv(&dir.join("host.kv")).unwrap_or_default();
    let journal = fs::read(dir.join("journal")).unwrap_or_default();
    let host_alive = info.host_pid > 1 && kv_matches(&kv, "host_start", info.host_pid);
    // A dead host this process started is reaped within moments; wait briefly for that so
    // the report carries the signal even when the caller noticed the death first.
    let wait = if host_alive {
        Duration::ZERO
    } else {
        Duration::from_secs(2)
    };
    let (signal, seen) = crate::launcher::exit_signal_within(dir, wait)
        .map_or((None, None), |(s, at)| (s, Some(at)));
    let last_heartbeat_ms: Option<u64> = fs::read_to_string(dir.join("hb"))
        .ok()
        .and_then(|s| s.trim().parse().ok());
    let at_ms = seen.unwrap_or_else(now_ms);
    let kills: Vec<String> = {
        let all: Vec<String> = fs::read_to_string(dir.join("kills"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        all[all.len().saturating_sub(5)..].to_vec()
    };
    // The daemon-stops file sits beside daemon-starts: in the hosts directory's parent.
    let stops = dir
        .parent()
        .and_then(Path::parent)
        .and_then(|p| fs::read_to_string(p.join("daemon-stops")).ok())
        .unwrap_or_default();
    // `downtime.log` sits in the data directory too: `from to boot` per reboot (#2009).
    let boots = dir
        .parent()
        .and_then(Path::parent)
        .and_then(|p| fs::read_to_string(p.join("downtime.log")).ok())
        .unwrap_or_default();
    let attribution = attribute_with_boots(
        &kills,
        &stops,
        &boots,
        last_heartbeat_ms,
        at_ms,
        STOP_WINDOW_MS,
    );
    Ok(LostReport {
        id: info.id.clone(),
        host_pid: info.host_pid,
        child_pid: info.child_pid,
        host_alive,
        child_alive: info.child_pid > 1 && kv_matches(&kv, "child_start", info.child_pid),
        signal,
        journal_len: journal.len() as u64,
        ends_mid_line: journal.last().is_some_and(|b| *b != b'\n'),
        last_heartbeat_ms,
        at_ms,
        kills,
        attribution,
    })
}

/// How soon after a host's last heartbeat (ms) a daemon stop must lie to be named
/// as the likely cause. Same as `hostloss::RESTART_WINDOW_MS`.
pub const STOP_WINDOW_MS: u64 = 120_000;

/// Say what is known of who ended a lost host. In order: a sender named in the
/// host's kill ledger; a daemon stop (`<ms> <what>` per line of `stops`) after the
/// last heartbeat and within `window` ms of it; otherwise that nothing was recorded.
pub fn attribute(
    kills: &[String],
    stops: &str,
    last_beat: Option<u64>,
    seen: u64,
    window: u64,
) -> String {
    attribute_with_boots(kills, stops, "", last_beat, seen, window)
}

/// The words that name a reboot in an attribution, up to the boot's clock time; the
/// alerts look for them to group losses that share one restart.
pub const RESTART_MARK: &str = "the Mac restarted at ";

/// [`attribute`], also naming a Mac reboot: `boots` is the text of `downtime.log`
/// (`from_ms to_ms boot_ms` per line). A boot after the last heartbeat and not after
/// the time the host was seen gone is the likely cause when nothing else is recorded.
pub fn attribute_with_boots(
    kills: &[String],
    stops: &str,
    boots: &str,
    last_beat: Option<u64>,
    seen: u64,
    window: u64,
) -> String {
    if let Some(k) = kills.last() {
        let mut it = k.splitn(3, ' ');
        let at = it.next().and_then(|t| t.parse::<u64>().ok());
        let who = it.next().unwrap_or("?");
        let rest = it.next().unwrap_or("");
        return match at {
            Some(t) => format!("killed by {who} at {} ({rest})", clock(t)),
            None => format!("killed by {who} ({rest})"),
        };
    }
    if let Some(beat) = last_beat {
        let stop = stops
            .lines()
            .filter_map(|l| {
                let (t, what) = l.split_once(' ').unwrap_or((l, ""));
                Some((t.trim().parse::<u64>().ok()?, what.trim()))
            })
            .filter(|(t, _)| *t >= beat && *t <= seen && *t - beat <= window)
            .min_by_key(|(t, _)| *t);
        if let Some((t, what)) = stop {
            return format!(
                "daemon stop ({what}) at {}, last heartbeat {} s before it",
                clock(t),
                (t - beat) / 1000
            );
        }
    }
    if let Some(beat) = last_beat {
        let boot = boots
            .lines()
            .filter_map(|l| l.split_whitespace().nth(2)?.parse::<u64>().ok())
            .filter(|b| *b > beat && *b <= seen)
            .min();
        if let Some(b) = boot {
            return format!(
                "{RESTART_MARK}{} (boot time), last heartbeat {} s before it",
                clock(b),
                (b - beat) / 1000
            );
        }
    }
    "no kill recorded; not at a daemon stop (the death is between the last heartbeat and the time seen gone)".into()
}

/// Append a line naming the sender to the host directory's `kills` ledger, before a
/// signal is sent. Errors are ignored: the kill goes ahead regardless.
pub fn note_kill(dir: &Path, who: &str, signal: i32) {
    use std::io::Write;
    let (host, child) = HostInfo::read(dir).map_or((0, 0), |i| (i.host_pid, i.child_pid));
    let line = format!(
        "{} {} pid={host} child={child} signal={signal}\n",
        now_ms(),
        who.replace(' ', "_")
    );
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("kills"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// What `reap_dir` did with one registry entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reaped {
    pub id: String,
    pub host_killed: bool,
    pub child_group_killed: bool,
}

/// Kill the host and the child's process group recorded in `dir`, but only the
/// ones that are verifiably still the processes the registry recorded: the start
/// string matches, the host's command line names `step-host` and this directory,
/// and the child leads its own process group. A pid that is 0 or 1, our own pid
/// or our own process group is never signalled, and an entry without start
/// strings (written by an older host) is left alone.
pub fn reap_dir(dir: &Path) -> Reaped {
    reap_dir_by(dir, "reap_dir")
}

/// [`reap_dir`] naming the sender `who` in the host's `kills` ledger.
pub fn reap_dir_by(dir: &Path, who: &str) -> Reaped {
    use mason_platform::process::{own_group, signal_group, signal_process, Signal};
    let mut out = Reaped {
        id: dir
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into()),
        host_killed: false,
        child_group_killed: false,
    };
    let (Ok(info), Ok(kv)) = (HostInfo::read(dir), read_kv(&dir.join("host.kv"))) else {
        return out;
    };
    let own = std::process::id();
    let own_pg = own_group();
    let start_ok = |key: &str, pid: u32| -> bool {
        match kv.get(key) {
            Some(want) if !want.is_empty() => start_is(pid, want),
            _ => false,
        }
    };
    let child = info.child_pid;
    if child > 1
        && child != own
        && child != own_pg
        && start_ok("child_start", child)
        && proc_pgid(child) == Some(child)
    {
        note_kill(dir, who, 9);
        out.child_group_killed = signal_group(child, Signal::Kill).is_ok();
    }
    let host = info.host_pid;
    let dir_s = dir.display().to_string();
    let host_known_dead = !host_may_be_running(dir, &info);
    if host > 1
        && host != own
        && host != own_pg
        && start_ok("host_start", host)
        && proc_command(host)
            .is_some_and(|c| c.contains("step-host") && (cfg!(windows) || c.contains(&dir_s)))
    {
        note_kill(dir, who, 9);
        out.host_killed = signal_process(host, Signal::Kill).is_ok();
    }
    if out.host_killed || host_known_dead {
        if out.host_killed {
            // Give the kill a moment to take effect before looking for leftovers.
            for _ in 0..200 {
                if !host_may_be_running(dir, &info) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        reap_leftovers(dir, LEFTOVER_GRACE);
        remove_outside_socket(dir);
    }
    out
}

/// Remove the socket of the host of `dir` when it lies outside `dir` (a long id, see
/// [`crate::host::sock_path`]): it does not go with the directory, and a killed host leaves it.
fn remove_outside_socket(dir: &Path) {
    let sock = crate::host::sock_path(dir);
    if sock.parent() != Some(dir) {
        let _ = fs::remove_file(sock);
    }
}

/// Whether the host of `dir` may still be running: its pid is alive, is not a zombie, and is a
/// step host started for this directory (a pid another process has taken over is not). Unlike
/// [`host_is_running`] it does not trust a cache, and a start time that does not match the record
/// is not enough to call a live step host of this directory gone.
fn host_may_be_running(dir: &Path, info: &HostInfo) -> bool {
    let pid = info.host_pid;
    if !pid_alive(pid) || is_zombie(pid) {
        return false;
    }
    let dir_s = dir.display().to_string();
    proc_command(pid)
        .is_none_or(|c| c.contains("step-host") && (cfg!(windows) || c.contains(&dir_s)))
}

/// How long a step's leftover processes get after SIGTERM before SIGKILL.
pub const LEFTOVER_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Record the processes of a step's tree (pid, group, start time) in `dir/tree.kv`.
pub fn write_tree(dir: &Path, entries: &[mason_platform::process::ProcEntry]) {
    let mut text = String::new();
    for e in entries {
        text.push_str(&format!("{}\t{}\t{}\n", e.pid, e.pgid, e.start));
    }
    let tmp = dir.join("tree.tmp");
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, dir.join("tree.kv"));
    }
}

/// The tree recorded by [`write_tree`].
pub fn read_tree(dir: &Path) -> Vec<mason_platform::process::ProcEntry> {
    let Ok(text) = fs::read_to_string(dir.join("tree.kv")) else {
        return vec![];
    };
    text.lines()
        .filter_map(|l| {
            let mut w = l.splitn(3, '\t');
            Some(mason_platform::process::ProcEntry {
                pid: w.next()?.parse().ok()?,
                ppid: 0,
                pgid: w.next()?.parse().ok()?,
                start: w.next()?.to_string(),
            })
        })
        .collect()
}

/// Stop what a step left running after its host died: every process the host recorded for the
/// step that is still the same process (same start time, so a reused pid is spared) gets SIGTERM,
/// and SIGKILL after `grace`. Does nothing while the host is still running (its own stop path
/// owns the tree), and never touches another step's processes: only `dir`'s record is read.
/// Returns how many processes were still running.
pub fn reap_leftovers(dir: &Path, grace: std::time::Duration) -> usize {
    use mason_platform::process::{read_table, still_running, Signal, TreeSnapshot};
    let Ok(info) = HostInfo::read(dir) else {
        return 0;
    };
    if info.host_pid <= 1 || host_may_be_running(dir, &info) {
        return 0;
    }
    let recorded = read_tree(dir);
    if recorded.is_empty() {
        return 0;
    }
    let own = std::process::id();
    let recorded: Vec<_> = recorded.into_iter().filter(|e| e.pid != own).collect();
    let live = still_running(&recorded, &read_table());
    if live.is_empty() {
        let _ = fs::remove_file(dir.join("tree.kv"));
        return 0;
    }
    let n = live.len();
    let snap = TreeSnapshot::from_entries(recorded);
    snap.signal(Signal::Term);
    let step = std::time::Duration::from_millis(20);
    let mut waited = std::time::Duration::ZERO;
    while waited < grace {
        if still_running(snap.entries(), &read_table()).is_empty() {
            break;
        }
        std::thread::sleep(step);
        waited += step;
    }
    snap.signal(Signal::Kill);
    let _ = fs::remove_file(dir.join("tree.kv"));
    eprintln!(
        "step-host: reaped {n} leftover process(es) of step {} after its host died",
        dir.file_name()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    );
    n
}

/// `reap_dir` for every host under `root`.
pub fn reap_verified(root: &Path) -> Vec<Reaped> {
    reap_verified_by(root, "reap_verified")
}

/// [`reap_verified`] naming the sender `who` in each host's `kills` ledger.
pub fn reap_verified_by(root: &Path, who: &str) -> Vec<Reaped> {
    let mut out = vec![];
    if let Ok(entries) = fs::read_dir(root) {
        for e in entries.flatten() {
            let p = e.path();
            if p.join("host.kv").exists() {
                out.push(reap_dir_by(&p, who));
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

#[cfg(test)]
mod limit_tests {
    use super::remaining_at;
    use std::time::Duration as D;
    #[test]
    fn remaining_limit_counts_from_host_start() {
        assert_eq!(remaining_at(D::from_secs(3), 1000, 1000), D::from_secs(3));
        assert_eq!(remaining_at(D::from_secs(3), 1000, 3000), D::from_secs(1));
        assert_eq!(remaining_at(D::from_secs(3), 1000, 9000), D::ZERO);
        assert_eq!(remaining_at(D::from_secs(3), 5000, 1000), D::from_secs(3));
    }
}

#[cfg(test)]
mod ran_past_tests {
    use super::{ran_past, write_kv, ExitRecord};
    use std::time::Duration as D;

    fn host(dir: &std::path::Path, started_ms: u64, ended_ms: u64, signal: i32) {
        write_kv(
            &dir.join("host.kv"),
            &[
                ("id", "h".into()),
                ("host_pid", "1".into()),
                ("child_pid", "2".into()),
                ("sock", dir.join("sock").display().to_string()),
                ("started_ms", started_ms.to_string()),
                ("heartbeat_ms", "1000".into()),
            ],
        )
        .unwrap();
        ExitRecord {
            code: if signal == 0 { 0 } else { -1 },
            signal,
            output_len: 0,
            ended_ms,
        }
        .write(dir)
        .unwrap();
    }

    #[test]
    fn a_command_that_ended_within_its_limit_did_not_run_past_it() {
        // #197, 2026-11-14: exited 0 after 88 s; a restarted daemon re-attached 50 min later
        // with a 30 min limit and called it timed out (s355).
        let t = tempfile::tempdir().unwrap();
        host(t.path(), 1_000, 89_000, 0);
        assert!(!ran_past(D::from_secs(1800), t.path()));
        host(t.path(), 1_000, 1_000 + 1_800_000, 0);
        assert!(ran_past(D::from_secs(1800), t.path()), "ended at the limit");
        host(t.path(), 1_000, 5_000, 9);
        assert!(
            ran_past(D::from_secs(1800), t.path()),
            "stopped by a signal"
        );
        let none = tempfile::tempdir().unwrap();
        assert!(
            ran_past(D::from_secs(1800), none.path()),
            "no records: it did"
        );
    }

    #[test]
    fn time_held_stopped_for_heat_is_not_charged_to_the_limit() {
        let t = tempfile::tempdir().unwrap();
        // 35 min from start to end, 10 of them stopped: 25 min of running, under 30.
        host(t.path(), 1_000, 1_000 + 35 * 60_000, 0);
        assert!(ran_past(D::from_secs(1800), t.path()));
        super::write_paused_ms(t.path(), 10 * 60_000).unwrap();
        assert_eq!(super::paused_ms(t.path()), 10 * 60_000);
        assert!(!ran_past(D::from_secs(1800), t.path()));
    }

    #[test]
    fn a_deadline_moves_out_by_the_pause_recorded_since_it_last_looked() {
        let t = tempfile::tempdir().unwrap();
        let mut credited = super::paused_ms(t.path());
        assert_eq!(credited, 0);
        assert_eq!(super::new_pause_credit(t.path(), &mut credited), D::ZERO);
        super::write_paused_ms(t.path(), 4_000).unwrap();
        assert_eq!(
            super::new_pause_credit(t.path(), &mut credited),
            D::from_millis(4_000)
        );
        assert_eq!(super::new_pause_credit(t.path(), &mut credited), D::ZERO);
        super::write_paused_ms(t.path(), 6_500).unwrap();
        assert_eq!(
            super::new_pause_credit(t.path(), &mut credited),
            D::from_millis(2_500)
        );
    }
}

#[cfg(all(test, unix))]
mod status_tests {
    use super::*;

    fn host_dir(start: &str) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        write_kv(
            &t.path().join("host.kv"),
            &[
                ("id", "t1r1-1".to_string()),
                ("host_pid", std::process::id().to_string()),
                ("host_start", start.to_string()),
                ("child_pid", "0".to_string()),
                ("sock", t.path().join("sock").display().to_string()),
                ("started_ms", "0".to_string()),
                ("heartbeat_ms", "0".to_string()),
            ],
        )
        .unwrap();
        t
    }

    #[test]
    fn a_live_pid_with_another_start_time_is_lost() {
        let t = host_dir("Wed Nov 18 07:03:30 2026");
        assert_eq!(status_of(t.path()).unwrap().state, HostState::Lost);
    }

    #[test]
    fn a_live_host_with_its_recorded_start_time_is_running() {
        let start = proc_start(std::process::id()).unwrap();
        let t = host_dir(&start);
        assert_eq!(status_of(t.path()).unwrap().state, HostState::Running);
    }

    #[test]
    fn a_zombie_is_not_running() {
        let child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        while !is_zombie(pid) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let t = host_dir(&proc_start(pid).unwrap());
        let kv = read_kv(&t.path().join("host.kv")).unwrap();
        let mut pairs: Vec<(&str, String)> =
            kv.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        pairs.retain(|(k, _)| *k != "host_pid");
        pairs.push(("host_pid", pid.to_string()));
        write_kv(&t.path().join("host.kv"), &pairs).unwrap();
        assert_eq!(status_of(t.path()).unwrap().state, HostState::Lost);
        drop(child);
    }
}

#[cfg(test)]
mod reboot_tests {
    use super::*;

    const BEAT: u64 = 1_800_000_000_000;

    #[test]
    fn a_boot_between_the_last_beat_and_the_time_seen_names_the_restart() {
        let boots = format!("{} {} {}\n", BEAT - 5000, BEAT + 600_000, BEAT + 120_000);
        let a = attribute_with_boots(&[], "", &boots, Some(BEAT), BEAT + 1_800_000, 120_000);
        assert!(a.starts_with(RESTART_MARK), "{a}");
        assert!(
            a.contains("(boot time), last heartbeat 120 s before it"),
            "{a}"
        );
    }

    #[test]
    fn a_boot_before_the_last_beat_or_after_the_seen_time_does_not() {
        let before = format!("1 2 {}\n", BEAT - 1000);
        let a = attribute_with_boots(&[], "", &before, Some(BEAT), BEAT + 9000, 120_000);
        assert!(a.contains("no kill recorded"), "{a}");
        let after = format!("1 2 {}\n", BEAT + 10_000);
        let b = attribute_with_boots(&[], "", &after, Some(BEAT), BEAT + 9000, 120_000);
        assert!(b.contains("no kill recorded"), "{b}");
        let c = attribute_with_boots(&[], "", &after, None, BEAT + 20_000, 120_000);
        assert!(c.contains("no kill recorded"), "{c}");
    }

    #[test]
    fn a_ledger_line_still_comes_first() {
        let boots = format!("1 2 {}\n", BEAT + 1000);
        let k = vec![format!("{} x pid=1", BEAT + 500)];
        let a = attribute_with_boots(&k, "", &boots, Some(BEAT), BEAT + 9000, 120_000);
        assert!(a.starts_with("killed by"), "{a}");
    }
}

#[cfg(all(test, unix))]
mod ps_cache_tests {
    use super::*;

    fn host(dir: &Path, pid: u32, start: &str) {
        write_kv(
            &dir.join("host.kv"),
            &[
                ("id", "h1".into()),
                ("host_pid", pid.to_string()),
                ("child_pid", pid.to_string()),
                ("sock", "sock".into()),
                ("started_ms", "1".into()),
                ("heartbeat_ms", "1".into()),
                ("host_start", start.into()),
            ],
        )
        .unwrap();
    }

    #[test]
    fn a_running_host_is_not_asked_of_ps_again_and_a_death_or_other_start_is_seen() {
        let d = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        let start = proc_start(pid).unwrap();
        host(d.path(), pid, &start);
        PS_ASKED.with(|c| c.set(0));
        assert_eq!(status_of(d.path()).unwrap().state, HostState::Running);
        let first = PS_ASKED.with(|c| c.get());
        assert!(first >= 1);
        for _ in 0..5 {
            assert_eq!(status_of(d.path()).unwrap().state, HostState::Running);
        }
        assert_eq!(
            PS_ASKED.with(|c| c.get()),
            first,
            "repeat scans ask ps nothing"
        );
        // A different recorded start is another process: asked again, and not the host.
        host(d.path(), pid, "Thu Jan  1 00:00:00 1970");
        assert_eq!(status_of(d.path()).unwrap().state, HostState::Lost);
        assert!(PS_ASKED.with(|c| c.get()) > first);
        // The process dying is seen at once, cache or not.
        host(d.path(), pid, &start);
        assert_eq!(status_of(d.path()).unwrap().state, HostState::Running);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(status_of(d.path()).unwrap().state, HostState::Lost);
    }
}

#[cfg(all(test, unix))]
mod retire_tests {
    use super::*;
    use std::time::Duration as D;

    const DAY: D = D::from_secs(86_400);

    fn age(p: &Path, by: D) {
        let f = fs::File::open(p).unwrap();
        f.set_modified(SystemTime::now() - by).unwrap();
    }

    /// A host dir `id` whose command exited, every file last touched `by` ago.
    fn finished(root: &Path, id: &str, by: D) -> PathBuf {
        let dir = root.join(id);
        fs::create_dir_all(&dir).unwrap();
        write_kv(
            &dir.join("host.kv"),
            &[
                ("id", id.into()),
                ("host_pid", "999999999".into()),
                ("child_pid", "2".into()),
                ("sock", "sock".into()),
                ("started_ms", "1".into()),
                ("heartbeat_ms", "1".into()),
            ],
        )
        .unwrap();
        ExitRecord {
            code: 0,
            signal: 0,
            output_len: 0,
            ended_ms: 5,
        }
        .write(&dir)
        .unwrap();
        fs::write(dir.join("journal"), b"out").unwrap();
        fs::write(root.join(format!("{id}.in")), b"in").unwrap();
        for f in ["host.kv", "exit.kv", "journal"] {
            age(&dir.join(f), by);
        }
        age(&dir, by);
        dir
    }

    fn retire(reg: &Registry) -> Retired {
        reg.retire_finished(SystemTime::now(), DAY, 14 * DAY, |_| false)
    }

    #[test]
    fn a_finished_old_host_moves_to_done_and_is_still_found() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new(d.path());
        finished(d.path(), "old", 2 * DAY);
        finished(d.path(), "fresh", D::from_secs(60));
        let r = retire(&reg);
        assert_eq!(r.moved, vec!["old".to_string()]);
        assert!(!d.path().join("old").exists());
        assert!(!d.path().join("old.in").exists());
        assert!(d.path().join("done/old/journal").exists());
        assert!(d.path().join("done/old.in").exists());
        assert!(d.path().join("fresh").exists());
        assert_eq!(reg.find_dir("old"), d.path().join("done/old"));
        assert_eq!(reg.find_dir("fresh"), d.path().join("fresh"));
        assert_eq!(reg.find_dir("none"), d.path().join("none"));
        assert_eq!(read_journal(&reg.find_dir("old"), 0, 10).unwrap(), b"out");
    }

    #[test]
    fn a_running_host_or_one_that_cannot_be_read_stays() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new(d.path());
        let run = finished(d.path(), "run", 2 * DAY);
        // Its host process is this test's own, and there is no exit record.
        fs::remove_file(run.join("exit.kv")).unwrap();
        let kv = fs::read_to_string(run.join("host.kv"))
            .unwrap()
            .replace("999999999", &std::process::id().to_string());
        fs::write(run.join("host.kv"), kv).unwrap();
        age(&run.join("host.kv"), 2 * DAY);
        age(&run, 2 * DAY);
        // An exited command whose host process is still alive.
        let linger = finished(d.path(), "linger", 2 * DAY);
        let kv = fs::read_to_string(linger.join("host.kv"))
            .unwrap()
            .replace("999999999", &std::process::id().to_string());
        fs::write(linger.join("host.kv"), kv).unwrap();
        age(&linger.join("host.kv"), 2 * DAY);
        age(&linger, 2 * DAY);
        // No host.kv at all.
        let bare = finished(d.path(), "bare", 2 * DAY);
        fs::remove_file(bare.join("host.kv")).unwrap();
        age(&bare, 2 * DAY);
        assert_eq!(retire(&reg), Retired::default());
        assert!(run.exists() && linger.exists() && bare.exists());
    }

    #[test]
    fn a_host_written_to_lately_stays_and_skipped_ids_stay() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new(d.path());
        let busy = finished(d.path(), "busy", 2 * DAY);
        fs::write(busy.join("journal"), b"more").unwrap();
        finished(d.path(), "t1r2-x", 2 * DAY);
        let r = reg.retire_finished(SystemTime::now(), DAY, 14 * DAY, |n| n.starts_with('t'));
        assert_eq!(r, Retired::default());
    }

    #[test]
    fn a_done_host_past_its_keep_time_is_deleted() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new(d.path());
        finished(d.path(), "gone", 20 * DAY);
        finished(d.path(), "kept", 2 * DAY);
        let r = retire(&reg);
        assert_eq!(r.moved.len(), 2);
        assert_eq!(r.deleted, vec!["gone".to_string()]);
        assert_eq!(retire(&reg), Retired::default(), "nothing more to do");
        assert!(!d.path().join("done/gone").exists());
        assert!(!d.path().join("done/gone.in").exists());
        assert!(d.path().join("done/kept").exists());
    }

    #[test]
    fn scan_skips_done() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new(d.path());
        finished(d.path(), "a", 2 * DAY);
        finished(d.path(), "b", 2 * DAY);
        assert_eq!(reg.scan().unwrap().len(), 2);
        // A host sitting where `scan` would read it as `done` is not listed.
        fs::create_dir_all(d.path().join("done")).unwrap();
        fs::rename(d.path().join("b"), d.path().join("done/b")).unwrap();
        // Even a `host.kv` directly in `done/` is not a host of the root.
        fs::copy(d.path().join("a/host.kv"), d.path().join("done/host.kv")).unwrap();
        let ids: Vec<_> = reg.scan().unwrap().into_iter().map(|h| h.info.id).collect();
        assert_eq!(ids, vec!["a".to_string()]);
        let hacked = Registry::new(d.path().join("done")).scan().unwrap();
        assert_eq!(hacked.len(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_kernel_lookup_equals_ps_for_this_process_and_a_recorded_ps_start_still_matches() {
        let pid = std::process::id();
        let i = mason_platform::process::bsd_info(pid).unwrap().unwrap();
        assert!(!i.zombie);
        assert_eq!(Some(i.lstart.clone()), ps_field(pid, "lstart"));
        assert_eq!(
            Some(i.pgid),
            ps_field(pid, "pgid").and_then(|g| g.parse().ok())
        );
        assert_eq!(
            ps_field(pid, "stat").is_some_and(|s| s.starts_with('Z')),
            i.zombie
        );
        // A start string a host recorded from `ps` before this change matches.
        let recorded = ps_field(pid, "lstart").unwrap();
        assert!(start_is(pid, &recorded));
        assert!(!start_is(pid, "Mon Jan  1 00:00:00 2001"));
        // A process that is not there is not there, and not a zombie.
        assert_eq!(mason_platform::process::bsd_info(u32::MAX / 2), Some(None));
        assert!(!is_zombie(u32::MAX / 2));
        assert_eq!(proc_start(u32::MAX / 2), None);
    }

    #[test]
    fn an_exited_unreaped_child_is_a_zombie_and_a_live_one_is_not() {
        let mut live = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let mut dead = std::process::Command::new("true").spawn().unwrap();
        let (lp, dp) = (live.id(), dead.id());
        assert!(!is_zombie(lp));
        assert_eq!(
            proc_pgid(lp),
            ps_field(lp, "pgid").and_then(|g| g.parse().ok())
        );
        assert!(mason_platform::process::wait_until(
            Duration::from_secs(10),
            || is_zombie(dp)
        ));
        assert_eq!(
            is_zombie(dp),
            ps_field(dp, "stat").is_some_and(|s| s.starts_with('Z'))
        );
        dead.wait().unwrap();
        live.kill().unwrap();
        live.wait().unwrap();
    }
}
