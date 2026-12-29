// SPDX-License-Identifier: GPL-3.0-or-later

//! Process groups, signals, liveness and replacing the running image.
//!
//! On Unix these call `nix` / `std::os::unix` exactly as the callers did
//! before. On Windows there are no process groups or signals: the pieces that
//! need a job object or `TerminateProcess` use those: [`spawn_group`] puts the
//! child in a named Job Object and [`signal_group`] terminates that job.

use std::io;
use std::process::{Command, ExitStatus};

/// The signals MASON sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// Ask politely (SIGTERM).
    Term,
    /// Cannot be caught (SIGKILL).
    Kill,
    /// Resume a stopped process (SIGCONT).
    Cont,
    /// Stop a process until it is continued (SIGSTOP; the daemon's heat shed).
    Stop,
}

#[cfg(unix)]
fn nix_signal(s: Signal) -> nix::sys::signal::Signal {
    match s {
        Signal::Term => nix::sys::signal::Signal::SIGTERM,
        Signal::Kill => nix::sys::signal::Signal::SIGKILL,
        Signal::Cont => nix::sys::signal::Signal::SIGCONT,
        Signal::Stop => nix::sys::signal::Signal::SIGSTOP,
    }
}

/// The variable that says where an instrumented program writes its profile.
pub const PROFILE_VAR: &str = "LLVM_PROFILE_FILE";

/// Under the coverage job (`MASON_COVMAP` in `parent`), the profile path to hand on to a command
/// started with a clean environment; `None` in a normal run. Without it an instrumented program
/// writes `default_*.profraw` into its current directory, which is a task's worktree, and the
/// gate then finds uncommitted files there.
pub fn coverage_profile(parent: &dyn Fn(&str) -> Option<String>) -> Option<(String, String)> {
    parent("MASON_COVMAP").filter(|v| !v.is_empty())?;
    let path = parent(PROFILE_VAR).filter(|v| !v.is_empty())?;
    Some((PROFILE_VAR.to_string(), path))
}

/// Make the child lead its own process group, so the whole tree can be
/// signalled at once. (`process_group(0)` on Unix. Windows has no groups; the
/// process-tree port task will use a job object here.)
pub fn group_leader(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        std::os::unix::process::CommandExt::process_group(cmd, 0)
    }
    #[cfg(windows)]
    {
        cmd
    }
}

/// Make `cmd` start detached from our console and process group, so closing
/// the terminal that started us, or our exit, does not reach it. Unix needs
/// nothing here (the step host calls `setsid` itself). Windows: no console
/// window of its own (children inherit the hidden one) and its own group.
pub fn detached(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        /// `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`.
        const FLAGS: u32 = 0x0800_0000 | 0x0000_0200;
        std::os::windows::process::CommandExt::creation_flags(cmd, FLAGS)
    }
    #[cfg(unix)]
    {
        cmd
    }
}

/// An opaque string that, with the pid, identifies one process even after the
/// pid is reused: the creation time. Windows only; Unix callers use `ps`.
pub fn start_time(pid: u32) -> Option<String> {
    #[cfg(windows)]
    {
        windows_job::start_time(pid)
    }
    #[cfg(unix)]
    {
        let _ = pid;
        None
    }
}

/// The path of a process's executable. Windows only; Unix callers use `ps`.
pub fn image_path(pid: u32) -> Option<String> {
    #[cfg(windows)]
    {
        windows_job::image_path(pid)
    }
    #[cfg(unix)]
    {
        let _ = pid;
        None
    }
}

/// What the kernel says about a process, without starting `ps` (macOS).
#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BsdInfo {
    /// The process has exited and not yet been waited for (`ps` stat `Z`).
    pub zombie: bool,
    /// Process group id.
    pub pgid: u32,
    /// Start time as `ps -o lstart=` prints it: `Tue Dec 15 09:39:20 2026`, local time.
    pub lstart: String,
}

/// `Some(Some(info))` for a process, `Some(None)` when there is no such process, `None` when
/// the kernel would not say, or the process is a zombie (the caller asks `ps`). Macs only.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn bsd_info(pid: u32) -> Option<Option<BsdInfo>> {
    use nix::libc;
    use std::mem::size_of;
    // SAFETY: an all-zero `proc_bsdinfo` is a valid value of that plain C struct.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is live and `size` is its size in bytes, which is what
    // PROC_PIDTBSDINFO takes and fills in.
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if n != size {
        // The kernel also answers ESRCH for a zombie, which `ps` still lists: only a pid that
        // `kill(pid, 0)` cannot find is certainly gone.
        return (!exists(pid)).then_some(None);
    }
    let secs = info.pbi_start_tvsec as libc::time_t;
    // SAFETY: `tm` is plain data; `localtime_r` fills it from `secs` and `strftime` writes at
    // most `buf.len()` bytes, NUL included, and returns how many.
    let lstart = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&secs, &mut tm).is_null() {
            return None;
        }
        let mut buf = [0u8; 64];
        // `%c` of the C locale, which is what `ps` prints for lstart.
        let n = libc::strftime(
            buf.as_mut_ptr().cast(),
            buf.len(),
            c"%a %b %e %H:%M:%S %Y".as_ptr(),
            &tm,
        );
        if n == 0 {
            return None;
        }
        String::from_utf8_lossy(&buf[..n]).into_owned()
    };
    Some(Some(BsdInfo {
        zombie: info.pbi_status == libc::SZOMB,
        pgid: info.pbi_pgid,
        lstart,
    }))
}

static SPAWN_HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Hold every new process outside the system directories (set while macOS's `syspolicyd` is
/// down: a new non-Apple binary then hangs at `_dyld_start`). Running processes are left
/// alone. Returns whether the hold was already on.
pub fn set_spawn_hold(on: bool) -> bool {
    SPAWN_HOLD.swap(on, std::sync::atomic::Ordering::SeqCst)
}

/// Is the spawn hold on?
pub fn spawn_held() -> bool {
    SPAWN_HOLD.load(std::sync::atomic::Ordering::SeqCst)
}

/// Does a hold apply to `program`? Not to anything under `/usr/bin`, `/bin`, `/usr/sbin`,
/// `/sbin` or `/System`. A bare name is looked up on `PATH`; one that is not found is held.
pub fn hold_applies(program: &std::ffi::OsStr) -> bool {
    let path = std::path::Path::new(program);
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else if path.components().count() == 1 {
        let found = std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|d| d.join(path))
                .find(|c| c.is_file())
        });
        match found {
            Some(f) => f,
            None => return true,
        }
    } else {
        return true;
    };
    !["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/System"]
        .iter()
        .any(|d| full.starts_with(d))
}

/// Block while the spawn hold is on and applies to `program`; returns at once otherwise.
pub fn wait_while_spawn_held(program: &std::ffi::OsStr) {
    if cfg!(windows) {
        return;
    }
    while spawn_held() && hold_applies(program) {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// Start `cmd` as the leader of a new process tree that [`signal_group`] can
/// stop as a whole. Unix: `process_group(0)` then spawn. Windows: spawn, then
/// put the child in a Job Object named after its pid. The job does not kill on
/// close, so a step host (and its tree) outlives the daemon that started it,
/// as on Unix, and any process can find the job by pid to terminate it later.
///
/// On Windows a grandchild started in the instant between the spawn and the
/// job assignment is not in the job. If the assignment fails the child still
/// runs, and `signal_group` then terminates just that process.
pub fn spawn_group(cmd: &mut Command) -> io::Result<std::process::Child> {
    wait_while_spawn_held(cmd.get_program());
    group_leader(cmd);
    let child = cmd.spawn()?;
    #[cfg(windows)]
    windows_job::adopt(&child);
    Ok(child)
}

/// Signal every process in the group led by `pgid` (`killpg`). On Windows the
/// group is the job [`spawn_group`] made for `pgid`; there are no signals, so
/// `Term` and `Kill` both terminate it, and `Cont` and `Stop` are `Unsupported`.
pub fn signal_group(pgid: u32, sig: Signal) -> io::Result<()> {
    #[cfg(unix)]
    {
        nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pgid as i32), nix_signal(sig))
            .map_err(io::Error::from)
    }
    #[cfg(windows)]
    {
        if sig == Signal::Cont || sig == Signal::Stop {
            return Err(crate::unsupported(
                "stopping or resuming a process",
                "process trees",
            ));
        }
        windows_job::terminate_group(pgid)
    }
}

/// Signal one process (`kill`).
pub fn signal_process(pid: u32, sig: Signal) -> io::Result<()> {
    #[cfg(unix)]
    {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), nix_signal(sig))
            .map_err(io::Error::from)
    }
    #[cfg(windows)]
    {
        if sig == Signal::Cont || sig == Signal::Stop {
            return Err(crate::unsupported(
                "stopping or resuming a process",
                "process trees",
            ));
        }
        windows_job::terminate_process(pid)
    }
}

/// Whether a process with this pid exists (`kill(pid, 0)`; on Windows an open
/// process handle whose exit code is still "active").
pub fn is_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok()
    }
    #[cfg(windows)]
    {
        windows_alive(pid)
    }
}

#[cfg(windows)]
mod windows_job {
    #![allow(unsafe_code)]
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, OpenJobObjectW, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    /// `JOB_OBJECT_TERMINATE`, which windows-sys does not define.
    const JOB_OBJECT_TERMINATE: u32 = 0x0008;
    /// The exit code of a process we terminated (like 128 + SIGKILL).
    const KILLED: u32 = 137;

    fn job_name(pid: u32) -> Vec<u16> {
        format!("mason-job-{pid}\0").encode_utf16().collect()
    }

    /// Put `child` in the job named for its pid. Best effort: see `spawn_group`.
    pub fn adopt(child: &Child) {
        let name = job_name(child.id());
        // SAFETY: `name` is NUL-terminated and outlives the calls; the handles
        // are checked, and the job handle is closed. Closing it does not end
        // the job while the child lives (a job lasts until its last handle is
        // closed AND its processes have exited) and, with kill-on-close not
        // set, does not kill the child.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), name.as_ptr());
            if job.is_null() {
                return;
            }
            let _ = AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
            CloseHandle(job);
        }
    }

    pub fn start_time(pid: u32) -> Option<String> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{
            GetProcessTimes, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: plain values in; FILETIMEs are written by the call; the
        // handle is checked and closed.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let z = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut created, mut a, mut b, mut c) = (z, z, z, z);
            let ok = GetProcessTimes(h, &mut created, &mut a, &mut b, &mut c);
            CloseHandle(h);
            (ok != 0).then(|| {
                let t =
                    (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
                t.to_string()
            })
        }
    }

    pub fn image_path(pid: u32) -> Option<String> {
        use windows_sys::Win32::System::Threading::{
            QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: the buffer and its length are ours; the handle is checked
        // and closed.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(h);
            (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    pub fn terminate_group(pid: u32) -> io::Result<()> {
        let name = job_name(pid);
        // SAFETY: as in `adopt`.
        unsafe {
            let job = OpenJobObjectW(JOB_OBJECT_TERMINATE, 0, name.as_ptr());
            if job.is_null() {
                // No job: it was never made, or everything in it has exited.
                return terminate_process(pid);
            }
            let ok = TerminateJobObject(job, KILLED);
            let err = io::Error::last_os_error();
            CloseHandle(job);
            if ok == 0 {
                return Err(err);
            }
        }
        Ok(())
    }

    pub fn terminate_process(pid: u32) -> io::Result<()> {
        // SAFETY: plain values in; the handle is checked and closed.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let ok = TerminateProcess(h, KILLED);
            let err = io::Error::last_os_error();
            CloseHandle(h);
            if ok == 0 {
                return Err(err);
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    /// `STILL_ACTIVE`: the exit code of a process that has not exited.
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: OpenProcess takes plain values; the handle it returns is checked
    // for null, used for one query and closed.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        ok != 0 && code == STILL_ACTIVE
    }
}

/// Like [`is_alive`], but a process we are not allowed to signal still counts
/// as existing (`EPERM`).
pub fn exists(pid: u32) -> bool {
    #[cfg(unix)]
    {
        use nix::errno::Errno;
        !matches!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None),
            Err(Errno::ESRCH)
        )
    }
    #[cfg(windows)]
    {
        is_alive(pid)
    }
}

/// The process group of this process (`getpgrp`). Windows has none, so this is
/// the pid, which keeps "never signal our own group" checks meaningful.
pub fn own_group() -> u32 {
    #[cfg(unix)]
    {
        nix::unistd::getpgrp().as_raw() as u32
    }
    #[cfg(windows)]
    {
        std::process::id()
    }
}

/// The pid of this process's parent. It becomes 1 (or a subreaper) when the parent exits.
/// Windows keeps no such link, so it reads as 0 there and never changes.
pub fn parent_pid() -> u32 {
    #[cfg(unix)]
    {
        nix::unistd::getppid().as_raw() as u32
    }
    #[cfg(windows)]
    {
        0
    }
}

/// Start a new session, detaching from the controlling terminal (`setsid`).
/// Fails harmlessly if already a session leader.
pub fn detach_session() -> io::Result<()> {
    #[cfg(unix)]
    {
        nix::unistd::setsid().map(|_| ()).map_err(io::Error::from)
    }
    #[cfg(windows)]
    {
        Err(crate::unsupported("detaching a session", "process trees"))
    }
}

/// The signal that ended a child, if one did. Windows has no signals.
pub fn exit_signal(status: &ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::signal(status)
    }
    #[cfg(windows)]
    {
        let _ = status;
        None
    }
}

/// The exit code of a daemon that has handed over to a successor it started
/// (Windows takeover). The managed loader reads it as "do not restart me".
pub const HANDOVER_EXIT: i32 = 75;

/// The environment variable that tells a successor which pid it replaces: it
/// does not bind its port until that process is gone.
pub const TAKEOVER_FROM_ENV: &str = "MASON_TAKEOVER_FROM";

/// Replace this process with `cmd`. Unix: `exec`, keeping the pid; only returns,
/// with the error, if that fails. Windows has no exec: the successor is started
/// with [`TAKEOVER_FROM_ENV`] set, and this process exits with [`HANDOVER_EXIT`]
/// (it holds the port, which cannot be shared there, so it must leave before the
/// successor can bind; the successor waits for that, see [`predecessor`]).
/// Windows only returns, with the error, if the successor cannot be started.
pub fn replace_process(cmd: &mut Command) -> io::Error {
    #[cfg(unix)]
    {
        std::os::unix::process::CommandExt::exec(cmd)
    }
    #[cfg(windows)]
    {
        cmd.env(TAKEOVER_FROM_ENV, std::process::id().to_string());
        match detached(cmd).spawn() {
            Ok(mut child) => {
                // One look: a successor that died at once is a failed start, not a handover.
                if let Ok(Some(status)) = child.try_wait() {
                    return io::Error::other(format!("the new runtime exited at once ({status})"));
                }
                std::process::exit(HANDOVER_EXIT)
            }
            Err(e) => e,
        }
    }
}

/// In a successor: the pid named by [`TAKEOVER_FROM_ENV`], if this start is a takeover.
pub fn predecessor() -> Option<u32> {
    std::env::var(TAKEOVER_FROM_ENV).ok()?.parse().ok()
}

/// Poll `cond` until it holds or `limit` passes; whether it held.
pub fn wait_until(limit: std::time::Duration, mut cond: impl FnMut() -> bool) -> bool {
    let end = std::time::Instant::now() + limit;
    loop {
        if cond() {
            return true;
        }
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// One row of the process table: enough to find a tree and to tell, later,
/// whether a pid still names the same process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    /// The process start time as `ps` prints it (`lstart`). A reused pid has a
    /// different one.
    pub start: String,
}

/// Parse `ps -axo pid=,ppid=,pgid=,lstart=` output. `lstart` is five words
/// (`Fri Nov 13 10:00:00 2026`); it is kept as one string. Unreadable lines are skipped.
pub fn parse_table(text: &str) -> Vec<ProcEntry> {
    text.lines()
        .filter_map(|line| {
            let mut w = line.split_whitespace();
            let pid = w.next()?.parse().ok()?;
            let ppid = w.next()?.parse().ok()?;
            let pgid = w.next()?.parse().ok()?;
            let start = w.collect::<Vec<_>>().join(" ");
            (!start.is_empty()).then_some(ProcEntry {
                pid,
                ppid,
                pgid,
                start,
            })
        })
        .collect()
}

/// The process table now. Empty if it cannot be read (and on Windows, which has
/// no `ps`: stopping a step there keeps its current behaviour).
pub fn read_table() -> Vec<ProcEntry> {
    #[cfg(unix)]
    {
        Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,pgid=,lstart="])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_table(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_default()
    }
    #[cfg(windows)]
    {
        Vec::new()
    }
}

/// The pids in the output of `ps -Eww -axo pid=,command=` (macOS: `-E` appends each process's
/// environment to its command) that have a word starting with `want`, such as `NAME=prefix`.
/// Unreadable lines are skipped.
pub fn pids_with_env_text(ps_text: &str, want: &str) -> Vec<u32> {
    ps_text
        .lines()
        .filter_map(|line| {
            let mut w = line.split_whitespace();
            let pid = w.next()?.parse().ok()?;
            w.any(|word| word.starts_with(want)).then_some(pid)
        })
        .collect()
}

/// The processes whose environment has an entry starting with `want`, this one's parent or not.
/// Empty if `ps` cannot be run. Macs only: Linux callers read `/proc`.
#[cfg(target_os = "macos")]
pub fn pids_with_env(want: &str) -> Vec<u32> {
    Command::new("/bin/ps")
        .args(["-Eww", "-axo", "pid=,command="])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| pids_with_env_text(&String::from_utf8_lossy(&o.stdout), want))
        .unwrap_or_default()
}

/// Everything under `root` by parent pid, plus the members of the process group
/// of `root` and of every descendant that leads one. Walks to a fixed point, so
/// a grandchild that moved to its own group is found by its parent, and that
/// group's other members (reparented to init already) are found by the group.
/// `root` itself is included when present. Pid 0, pid 1 and anything in
/// `exclude` are never returned, and the walk does not pass through them.
pub fn descendants(table: &[ProcEntry], root: u32, exclude: &[u32]) -> Vec<ProcEntry> {
    use std::collections::HashSet;
    let skip = |pid: u32| pid <= 1 || exclude.contains(&pid);
    if skip(root) || !table.iter().any(|p| p.pid == root) {
        return Vec::new();
    }
    let mut seen: HashSet<u32> = HashSet::from([root]);
    let mut groups: HashSet<u32> = HashSet::new();
    loop {
        let before = seen.len();
        for e in table {
            if seen.contains(&e.pid) && e.pgid == e.pid {
                groups.insert(e.pid);
            }
        }
        for e in table {
            if !skip(e.pid) && (seen.contains(&e.ppid) || groups.contains(&e.pgid)) {
                seen.insert(e.pid);
            }
        }
        if seen.len() == before {
            break;
        }
    }
    table
        .iter()
        .filter(|e| seen.contains(&e.pid))
        .cloned()
        .collect()
}

/// The entries of `snapshot` that are still the same process in `now`: same pid
/// and same start time. A pid that was reused is not returned.
pub fn still_running(snapshot: &[ProcEntry], now: &[ProcEntry]) -> Vec<ProcEntry> {
    snapshot
        .iter()
        .filter(|s| now.iter().any(|n| n.pid == s.pid && n.start == s.start))
        .cloned()
        .collect()
}

/// What is left of the tree of `root` once `root` has exited and been reaped: the members of the
/// process group it led, and everything under them. A pid cannot be given out again while a group
/// still bears it, so these are the step's own. A `root` that is in the table is another process
/// that got the pid, so nothing is returned.
pub fn survivors(table: &[ProcEntry], root: u32, exclude: &[u32]) -> Vec<ProcEntry> {
    if root <= 1 || table.iter().any(|p| p.pid == root) {
        return Vec::new();
    }
    let mut found: Vec<ProcEntry> = Vec::new();
    for member in table.iter().filter(|p| p.pgid == root) {
        for e in descendants(table, member.pid, exclude) {
            if !found.iter().any(|f| f.pid == e.pid) {
                found.push(e);
            }
        }
    }
    found
}

/// A tree of processes noted before it was signalled, so it can still be found
/// after its parent dies and the rest are reparented to init.
#[derive(Clone, Debug, Default)]
pub struct TreeSnapshot {
    entries: Vec<ProcEntry>,
    exclude: Vec<u32>,
    root: u32,
}

impl TreeSnapshot {
    /// Note `root` and all its descendants now. `exclude` pids (and this
    /// process) are never part of it.
    pub fn take(root: u32, exclude: &[u32]) -> Self {
        Self::take_from(&read_table(), root, exclude)
    }

    /// [`take`](Self::take) from a table already read.
    pub fn take_from(table: &[ProcEntry], root: u32, exclude: &[u32]) -> Self {
        let mut exclude = exclude.to_vec();
        exclude.push(std::process::id());
        let entries = descendants(table, root, &exclude);
        TreeSnapshot {
            entries,
            exclude,
            root,
        }
    }

    /// The processes noted so far.
    pub fn entries(&self) -> &[ProcEntry] {
        &self.entries
    }

    /// A snapshot of processes noted earlier (read back from disk), with no root to refresh from.
    pub fn from_entries(entries: Vec<ProcEntry>) -> Self {
        TreeSnapshot {
            entries,
            exclude: vec![std::process::id()],
            root: 0,
        }
    }

    /// Add whatever has appeared under the root since the last look, and forget what has ended
    /// (it would never be signalled), so a long-watched tree that forks often stays small.
    pub fn refresh(&mut self) {
        self.refresh_from(&read_table());
    }

    /// [`refresh`](Self::refresh) from a table already read.
    pub fn refresh_from(&mut self, table: &[ProcEntry]) {
        let new = descendants(table, self.root, &self.exclude);
        self.merge(table, new);
    }

    /// The last look, after the root has exited: forget what has ended and add its [`survivors`].
    pub fn finish_from(&mut self, table: &[ProcEntry]) {
        let new = survivors(table, self.root, &self.exclude);
        self.merge(table, new);
    }

    fn merge(&mut self, table: &[ProcEntry], new: Vec<ProcEntry>) {
        // An unreadable table says nothing about who has ended.
        if table.is_empty() {
            return;
        }
        self.entries = still_running(&self.entries, table);
        for e in new {
            if !self
                .entries
                .iter()
                .any(|o| o.pid == e.pid && o.start == e.start)
            {
                self.entries.push(e);
            }
        }
    }

    /// Signal each member that is still the process it was (same start time),
    /// and the process group of each member that leads one. Returns how many
    /// were still running.
    pub fn signal(&self, sig: Signal) -> usize {
        let live = still_running(&self.entries, &read_table());
        let own = own_group();
        for e in &live {
            if e.pgid == e.pid && e.pid != own && e.pid > 1 {
                let _ = signal_group(e.pid, sig);
            }
            let _ = signal_process(e.pid, sig);
        }
        live.len()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn our_own_process_is_alive_and_a_group_of_our_own_is_signalled() {
        assert!(is_alive(std::process::id()));
        let mut c = Command::new("sleep");
        group_leader(&mut c).arg("30");
        let mut child = c.spawn().unwrap();
        let pid = child.id();
        assert!(is_alive(pid));
        signal_group(pid, Signal::Kill).unwrap();
        let st = child.wait().unwrap();
        assert_eq!(exit_signal(&st), Some(9));
        assert!(!is_alive(pid), "reaped, so gone");
    }

    fn e(pid: u32, ppid: u32, pgid: u32) -> ProcEntry {
        ProcEntry {
            pid,
            ppid,
            pgid,
            start: format!("start{pid}"),
        }
    }

    #[test]
    fn the_table_parses_with_multiword_start_times() {
        let t = parse_table(
            "  12   1  12 Fri Nov 13 10:00:00 2026\nbad line\n 13 12 12 Fri Nov 13 10:00:01 2026\n",
        );
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].ppid, 12);
        assert_eq!(t[1].start, "Fri Nov 13 10:00:01 2026");
    }

    #[test]
    fn pids_with_env_finds_the_tag_word_and_not_a_longer_job_number() {
        let text = "  10 python3 -c x HOME=/h MASON_COVMAP_TAG=77-3 A=b\n\
                    11 sleep 600 MASON_COVMAP_TAG=77-4\n\
                    12 sleep 600 MASON_COVMAP_TAG=770-3\n\
                    13 sleep 600 HOME=/h\n\
                    14 sleep 600 OLD_MASON_COVMAP_TAG=77-3\n\
                    bad MASON_COVMAP_TAG=77-3\n";
        assert_eq!(
            pids_with_env_text(text, "MASON_COVMAP_TAG=77-"),
            vec![10, 11]
        );
        assert_eq!(pids_with_env_text(text, "MASON_COVMAP_TAG=770-"), vec![12]);
        assert!(pids_with_env_text(text, "MASON_COVMAP_TAG=7-").is_empty());
    }

    #[test]
    fn descendants_include_a_grandchild_in_its_own_group_but_not_strangers() {
        // 100 is the step command (group leader); 101 its child; 102 a grandchild
        // that called setsid (own group) and 103 a member of that group already
        // reparented to init; 200 is unrelated; 300 is in 100's group under init;
        // 50 is the step host, excluded.
        let table = vec![
            e(1, 0, 1),
            e(50, 1, 50),
            e(100, 50, 100),
            e(101, 100, 100),
            e(102, 101, 102),
            e(103, 1, 102),
            e(200, 1, 200),
            e(201, 200, 200),
            e(300, 1, 100),
        ];
        let got: Vec<u32> = descendants(&table, 100, &[50])
            .iter()
            .map(|p| p.pid)
            .collect();
        assert_eq!(got, vec![100, 101, 102, 103, 300]);
    }

    #[test]
    fn pid_one_and_excluded_pids_are_never_returned() {
        let table = vec![
            e(1, 0, 1),
            e(100, 1, 100),
            e(101, 100, 100),
            e(102, 101, 100),
        ];
        let got: Vec<u32> = descendants(&table, 100, &[101])
            .iter()
            .map(|p| p.pid)
            .collect();
        assert!(!got.contains(&1) && !got.contains(&101));
        assert_eq!(got, vec![100, 102]);
        assert!(descendants(&table, 1, &[]).is_empty());
        assert!(descendants(&table, 999, &[]).is_empty());
    }

    #[test]
    fn a_reused_pid_with_a_different_start_is_not_still_running() {
        let snap = vec![e(100, 1, 100), e(101, 100, 100)];
        let mut now = vec![e(100, 1, 100), e(101, 1, 101)];
        now[1].start = "later".into();
        let live = still_running(&snap, &now);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].pid, 100);
    }

    #[test]
    fn replacing_a_missing_program_returns_the_error() {
        let e = replace_process(&mut Command::new("/no/such/program/anywhere"));
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn wait_until_returns_when_the_condition_holds_and_says_so_when_it_never_does() {
        let mut n = 0;
        assert!(wait_until(std::time::Duration::from_secs(30), || {
            n += 1;
            n == 3
        }));
        assert!(!wait_until(std::time::Duration::ZERO, || false));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn killing_the_group_kills_the_tree() {
        // cmd starts a ping child; killing the job ends the whole tree.
        let mut c = Command::new("cmd");
        c.args(["/C", "ping -n 60 127.0.0.1 >NUL"]);
        let mut child = spawn_group(&mut c).unwrap();
        let pid = child.id();
        assert!(is_alive(pid));
        signal_group(pid, Signal::Kill).unwrap();
        child.wait().unwrap();
        assert!(!is_alive(pid));
    }

    #[test]
    fn cont_is_unsupported_and_names_the_task() {
        let e = signal_group(1, Signal::Cont).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Unsupported);
        assert!(e.to_string().contains("process trees"));
        assert!(is_alive(std::process::id()));
    }
}
