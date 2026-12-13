// SPDX-License-Identifier: GPL-3.0-or-later

//! What a node knows of its memory, and what it clears away when a job ends (task 2030).
//!
//! Memory: macOS `kern.memorystatus_vm_pressure_level` (1 normal, 2 warning, 4 critical) and
//! `vm.swapusage`; Linux `MemAvailable` and `SwapFree` from `/proc/meminfo`. A reading that
//! cannot be taken is `None` and never blocks a job.
//!
//! Leftovers: a test that starts a daemon which detaches outlives its job. When a job ends and
//! no other job holds its slot, the processes of this user whose program or working directory is
//! inside the slot are stopped. The choice is a pure function over rows; listing the rows and
//! stopping them is the part that touches the machine.

// The leftover-stopping half (process listing, signals) is Unix-only.
#![cfg_attr(not(unix), allow(dead_code))]

use std::path::PathBuf;
use std::process::Command;

/// A level above this is pressure (macOS: 1 normal, 2 warning, 4 critical).
pub const NORMAL_PRESSURE: u32 = 1;

/// The node's memory as read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub pressure: Option<u32>,
    pub swap_used_mb: Option<u64>,
}

/// `vm.swapusage` text ("total = 8192.00M  used = 7782.25M  free = 409.75M  (encrypted)"): the
/// used swap in MB.
pub fn parse_swapusage(text: &str) -> Option<u64> {
    let rest = text.split("used =").nth(1)?.split_whitespace().next()?;
    let (num, unit) = rest.split_at(rest.len().checked_sub(1)?);
    let n: f64 = num.parse().ok()?;
    let mb = match unit {
        "K" => n / 1024.0,
        "M" => n,
        "G" => n * 1024.0,
        "T" => n * 1024.0 * 1024.0,
        _ => return None,
    };
    (mb.is_finite() && mb >= 0.0).then_some(mb as u64)
}

/// `/proc/meminfo` text: `(pressure, swap_used_mb)`. Pressure is 2 when less than 5 % of the
/// memory is available, else 1.
pub fn parse_meminfo(text: &str) -> (Option<u32>, Option<u64>) {
    let kb = |key: &str| -> Option<u64> {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    let pressure = match (kb("MemAvailable"), kb("MemTotal")) {
        (Some(a), Some(t)) if t > 0 => Some(if a * 20 < t { 2 } else { 1 }),
        _ => None,
    };
    let swap = match (kb("SwapTotal"), kb("SwapFree")) {
        (Some(t), Some(f)) => Some(t.saturating_sub(f) / 1024),
        _ => None,
    };
    (pressure, swap)
}

fn command_text(prog: &str, args: &[&str]) -> Option<String> {
    command_text_within(prog, args, std::time::Duration::from_secs(30))
}

/// Run a program and read its output, giving up (and killing it) after `limit`: a listing that
/// blocks on a stale mount must not hold the job thread, and with it the slot, for ever.
fn command_text_within(prog: &str, args: &[&str], limit: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        buf
    });
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() < limit => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let buf = reader.join().ok()?;
    status
        .filter(|s| s.success())
        .map(|_| String::from_utf8_lossy(&buf).into_owned())
}

/// Read the machine. `MASON_TEST_MEM_PRESSURE` and `MASON_TEST_SWAP_USED_MB` replace a reading
/// (a test's way to give a node memory trouble).
pub fn read() -> Memory {
    let (mut pressure, mut swap_used_mb) = if cfg!(target_os = "macos") {
        (
            command_text(
                "/usr/sbin/sysctl",
                &["-n", "kern.memorystatus_vm_pressure_level"],
            )
            .and_then(|t| t.trim().parse().ok()),
            command_text("/usr/sbin/sysctl", &["-n", "vm.swapusage"])
                .and_then(|t| parse_swapusage(&t)),
        )
    } else {
        std::fs::read_to_string("/proc/meminfo")
            .map(|t| parse_meminfo(&t))
            .unwrap_or((None, None))
    };
    let over = |k: &str| std::env::var(k).ok().and_then(|v| v.trim().parse().ok());
    if let Some(v) = over("MASON_TEST_MEM_PRESSURE") {
        pressure = Some(v as u32);
    }
    if let Some(v) = over("MASON_TEST_SWAP_USED_MB") {
        swap_used_mb = Some(v);
    }
    Memory {
        pressure,
        swap_used_mb,
    }
}

/// One process, as listed: its user, the program it runs and its working directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub pid: u32,
    pub user: String,
    pub exe: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
}

/// The processes to stop: of `user`, not `me`, with the program or working directory inside one
/// of `roots` (the slot, and its build directory when that is elsewhere).
pub fn choose_leftovers(rows: &[Row], user: &str, me: u32, roots: &[PathBuf]) -> Vec<u32> {
    let inside = |p: &Option<PathBuf>| {
        p.as_deref()
            .is_some_and(|p| roots.iter().any(|r| p.starts_with(r)))
    };
    rows.iter()
        .filter(|r| r.pid != me && r.user == user && (inside(&r.exe) || inside(&r.cwd)))
        .map(|r| r.pid)
        .collect()
}

/// Rows from `lsof -F pLfn` output: `p` starts a process, `L` is its user, `f` names the file
/// descriptor (`cwd`, `txt`) that the following `n` line gives the path of. The first `txt` is
/// the program.
pub fn parse_lsof(text: &str) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut fd = String::new();
    for l in text.lines() {
        let (k, v) = l.split_at(l.chars().next().map_or(0, char::len_utf8));
        match k {
            "p" => {
                if let Ok(pid) = v.parse() {
                    rows.push(Row {
                        pid,
                        user: String::new(),
                        exe: None,
                        cwd: None,
                    });
                }
            }
            "L" => {
                if let Some(r) = rows.last_mut() {
                    r.user = v.to_string();
                }
            }
            "f" => fd = v.to_string(),
            "n" => {
                if let Some(r) = rows.last_mut() {
                    match fd.as_str() {
                        "cwd" => r.cwd = Some(PathBuf::from(v)),
                        "txt" if r.exe.is_none() => r.exe = Some(PathBuf::from(v)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    rows
}

/// Linux: the rows from `/proc`, with the owner's numeric id as the user.
#[cfg(unix)]
fn list_proc() -> Vec<Row> {
    use std::os::unix::fs::MetadataExt;
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let p = e.path();
            Some(Row {
                pid,
                user: std::fs::metadata(&p).ok()?.uid().to_string(),
                exe: std::fs::read_link(p.join("exe")).ok(),
                cwd: std::fs::read_link(p.join("cwd")).ok(),
            })
        })
        .collect()
}

#[cfg(unix)]
fn list(user: &str) -> Vec<Row> {
    if cfg!(target_os = "linux") {
        return list_proc();
    }
    command_text(
        "/usr/sbin/lsof",
        &["-w", "-a", "-u", user, "-d", "cwd,txt", "-F", "pLfn"],
    )
    .map(|t| parse_lsof(&t))
    .unwrap_or_default()
}

/// Is `pid` running? A zombie (stopped, not yet collected by its parent) is not.
pub fn alive(pid: u32) -> bool {
    let state = command_text_within(
        "/bin/ps",
        &["-o", "stat=", "-p", &pid.to_string()],
        std::time::Duration::from_secs(10),
    )
    .map(|t| t.trim().to_string())
    .unwrap_or_default();
    !state.is_empty() && !state.starts_with('Z')
}

#[cfg(unix)]
fn signal(sig: nix::sys::signal::Signal, pids: &[u32]) {
    for p in pids {
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(*p as i32), sig);
    }
}

/// Stop what a finished job left inside `roots`: SIGTERM, then SIGKILL for what is still there
/// after a few seconds. Logs each process; returns how many were stopped.
#[cfg(unix)]
pub fn stop_leftovers(roots: &[PathBuf]) -> u32 {
    let user = command_text(
        "/usr/bin/id",
        &[if cfg!(target_os = "linux") {
            "-u"
        } else {
            "-un"
        }],
    )
    .map(|t| t.trim().to_string())
    .unwrap_or_default();
    if user.is_empty() {
        return 0;
    }
    // lsof reports real paths.
    let roots: Vec<PathBuf> = roots
        .iter()
        .filter(|r| r.exists())
        .map(|r| std::fs::canonicalize(r).unwrap_or_else(|_| r.clone()))
        .collect();
    if roots.is_empty() {
        return 0;
    }
    let rows = list(&user);
    let pids = choose_leftovers(&rows, &user, std::process::id(), &roots);
    for r in rows.iter().filter(|r| pids.contains(&r.pid)) {
        eprintln!(
            "node: stopping pid {} left behind by a finished job ({})",
            r.pid,
            r.exe
                .as_deref()
                .or(r.cwd.as_deref())
                .unwrap_or(std::path::Path::new("?"))
                .display()
        );
    }
    if pids.is_empty() {
        return 0;
    }
    signal(nix::sys::signal::Signal::SIGTERM, &pids);
    for _ in 0..30 {
        if !pids.iter().any(|p| alive(*p)) {
            return pids.len() as u32;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let stubborn: Vec<u32> = pids.iter().copied().filter(|p| alive(*p)).collect();
    signal(nix::sys::signal::Signal::SIGKILL, &stubborn);
    pids.len() as u32
}

/// One process as `ps` lists it, for the orphan sweep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    /// Seconds since it started.
    pub age_s: u64,
    pub command: String,
}

/// `ps` elapsed time (`[[dd-]hh:]mm:ss`) in seconds.
pub fn parse_etime(t: &str) -> Option<u64> {
    let (days, rest) = match t.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, t),
    };
    let mut secs = 0u64;
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    for p in parts {
        secs = secs * 60 + p.parse::<u64>().ok()?;
    }
    Some(days * 86400 + secs)
}

/// Rows from `ps -o pid=,ppid=,pgid=,etime=,command=` output.
pub fn parse_ps(text: &str) -> Vec<Proc> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.parse().ok()?;
            let pgid = it.next()?.parse().ok()?;
            let age_s = parse_etime(it.next()?)?;
            let command = it.collect::<Vec<_>>().join(" ");
            Some(Proc {
                pid,
                ppid,
                pgid,
                age_s,
                command,
            })
        })
        .collect()
}

/// The orphans to stop: processes whose parent is pid 1, whose process group is not one of
/// `protected` (the groups of the running step hosts and their commands), and that are older
/// than `older_than_s` (the run that is ending, so nothing it started is touched). Never `me`,
/// its group, or a daemon of this tool.
pub fn choose_orphans(
    procs: &[Proc],
    me: u32,
    my_pgid: u32,
    protected: &[u32],
    older_than_s: u64,
) -> Vec<u32> {
    procs
        .iter()
        .filter(|p| {
            p.ppid == 1
                && p.pid > 1
                && p.pgid > 1
                && p.pid != me
                && p.pgid != my_pgid
                && !protected.contains(&p.pgid)
                && !protected.contains(&p.pid)
                && p.age_s > older_than_s
                && !p.command.contains("masond")
                && !p.command.contains("mason-step-host")
        })
        .map(|p| p.pid)
        .collect()
}

/// Stop this user's orphans (parent pid 1, in the group of no running host, older than
/// `older_than_s`): SIGTERM, then SIGKILL after a few seconds. Returns how many were stopped.
#[cfg(unix)]
pub fn stop_orphans(protected: &[u32], older_than_s: u64) -> u32 {
    let Some(user) = command_text("/usr/bin/id", &["-un"]).map(|t| t.trim().to_string()) else {
        return 0;
    };
    if user.is_empty() {
        return 0;
    }
    let Some(text) = command_text(
        "/bin/ps",
        &["-u", &user, "-o", "pid=,ppid=,pgid=,etime=,command="],
    ) else {
        return 0;
    };
    let me = std::process::id();
    let my_pgid = nix::unistd::getpgrp().as_raw() as u32;
    let procs = parse_ps(&text);
    let pids = choose_orphans(&procs, me, my_pgid, protected, older_than_s);
    for p in procs.iter().filter(|p| pids.contains(&p.pid)) {
        eprintln!(
            "node: stopping orphan pid {} (group {}, parent 1): {}",
            p.pid, p.pgid, p.command
        );
    }
    if pids.is_empty() {
        return 0;
    }
    signal(nix::sys::signal::Signal::SIGTERM, &pids);
    for _ in 0..30 {
        if !pids.iter().any(|p| alive(*p)) {
            return pids.len() as u32;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let stubborn: Vec<u32> = pids.iter().copied().filter(|p| alive(*p)).collect();
    signal(nix::sys::signal::Signal::SIGKILL, &stubborn);
    pids.len() as u32
}

#[cfg(not(unix))]
pub fn stop_orphans(_protected: &[u32], _older_than_s: u64) -> u32 {
    0
}

/// Leftover stopping is Unix-only (process listing and signals): nothing is stopped.
#[cfg(not(unix))]
pub fn stop_leftovers(_roots: &[PathBuf]) -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapusage_text_gives_the_used_megabytes() {
        let t = "total = 8192.00M  used = 7782.25M  free = 409.75M  (encrypted)";
        assert_eq!(parse_swapusage(t), Some(7782));
        assert_eq!(
            parse_swapusage("total = 2.00G  used = 1.50G  free = 0.5G"),
            Some(1536)
        );
        assert_eq!(
            parse_swapusage("total = 0.00M  used = 0.00M  free = 0.00M"),
            Some(0)
        );
        assert_eq!(parse_swapusage("nonsense"), None);
        assert_eq!(parse_swapusage("used = x"), None);
    }

    #[test]
    fn meminfo_text_gives_pressure_and_swap() {
        let t = "MemTotal: 1000000 kB\nMemAvailable: 400000 kB\nSwapTotal: 4194304 kB\nSwapFree: 2097152 kB\n";
        assert_eq!(parse_meminfo(t), (Some(1), Some(2048)));
        let low = "MemTotal: 1000000 kB\nMemAvailable: 10000 kB\n";
        assert_eq!(parse_meminfo(low), (Some(2), None));
        assert_eq!(parse_meminfo(""), (None, None));
    }

    fn row(pid: u32, user: &str, exe: &str, cwd: &str) -> Row {
        Row {
            pid,
            user: user.into(),
            exe: Some(exe.into()),
            cwd: Some(cwd.into()),
        }
    }

    #[test]
    fn leftovers_are_the_users_processes_inside_the_slot_but_never_the_node() {
        let roots = vec![PathBuf::from("/n/work/c/p/p-slot-1")];
        let rows = vec![
            row(10, "me", "/usr/bin/sleep", "/n/work/c/p/p-slot-1/t/x"),
            row(11, "me", "/n/work/c/p/p-slot-1/target/debug/d", "/"),
            row(12, "me", "/usr/bin/sleep", "/n/work/c/p/p-slot-2"),
            row(13, "other", "/usr/bin/sleep", "/n/work/c/p/p-slot-1"),
            row(14, "me", "/usr/bin/masond", "/n/work/c/p/p-slot-1"),
            row(15, "me", "/usr/bin/sleep", "/n/work/c/p/p-slot-10"),
        ];
        assert_eq!(choose_leftovers(&rows, "me", 14, &roots), vec![10, 11]);
    }

    fn proc(pid: u32, ppid: u32, pgid: u32, age_s: u64, command: &str) -> Proc {
        Proc {
            pid,
            ppid,
            pgid,
            age_s,
            command: command.into(),
        }
    }

    #[test]
    fn orphans_in_no_hosts_group_are_chosen_and_a_running_hosts_are_not() {
        let procs = vec![
            proc(10, 1, 5, 900, "sleep 900"),
            proc(11, 1, 77, 900, "sleep 600"),
            proc(12, 5, 5, 900, "sleep 1"),
            proc(13, 1, 5, 10, "sleep 2"),
            proc(14, 1, 99, 900, "/usr/bin/masond --x"),
            proc(15, 1, 20, 900, "mine"),
        ];
        // Group 77 is a running host's; 20 is this node's.
        assert_eq!(choose_orphans(&procs, 99, 20, &[77], 100), vec![10]);
    }

    #[test]
    fn ps_rows_and_elapsed_times_parse() {
        assert_eq!(parse_etime("01:02"), Some(62));
        assert_eq!(parse_etime("1-00:00:05"), Some(86405));
        assert_eq!(parse_etime("x"), None);
        let rows = parse_ps("  42     1  42  02:00 sleep 900\n");
        assert_eq!(rows, vec![proc(42, 1, 42, 120, "sleep 900")]);
    }

    #[test]
    fn lsof_output_becomes_rows() {
        let t = "p42\nLme\nfcwd\nn/a/b\nftxt\nn/bin/x\nftxt\nn/lib/y.dylib\np43\nLroot\nfcwd\nn/\n";
        let rows = parse_lsof(t);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], row(42, "me", "/bin/x", "/a/b"));
        assert_eq!(rows[1].exe, None);
    }
}
