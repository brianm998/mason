// SPDX-License-Identifier: GPL-3.0-or-later

//! What processes and the machine use of real memory, read without starting a program.
//!
//! macOS: a process's physical footprint, which counts memory that was compressed or swapped
//! out (its resident size does not: on 2026-12-28 a Mac died with 491 GB compressed while its
//! resident sizes and `kern.memorystatus_vm_pressure_level` looked normal). Linux: resident plus
//! swapped memory, from `/proc`. Windows: nothing is read.

use crate::process::ProcEntry;

/// The machine's memory, in MB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Machine {
    pub total_mb: u64,
    /// What programs can still get without anything being compressed or swapped: on macOS all
    /// that is not wired, not a program's own (anonymous) memory and not the compressor's; on
    /// Linux `MemAvailable`.
    pub available_mb: u64,
    /// macOS: the size, before compression, of what is in the compressor or swapped out from it.
    /// 0 elsewhere.
    pub compressed_mb: u64,
}

/// This user's processes now (`start` is left empty). Empty where they cannot be read.
pub fn processes() -> Vec<ProcEntry> {
    imp::processes()
}

/// The real memory of `pid` in bytes. `None` for a process that is gone or not ours to read.
pub fn footprint(pid: u32) -> Option<u64> {
    imp::footprint(pid)
}

/// The processor time `pid` has used so far, user and system, in nanoseconds. `None` for a
/// process that is gone or not ours to read, and on Windows.
pub fn cpu_time_ns(pid: u32) -> Option<u64> {
    imp::cpu_time_ns(pid)
}

/// Mach absolute time units as nanoseconds, by the machine's timebase (1/1 on Intel, 125/3 on
/// Apple Silicon).
pub fn mach_to_ns(units: u64, numer: u32, denom: u32) -> u64 {
    let ns = u128::from(units) * u128::from(numer) / u128::from(denom.max(1));
    u64::try_from(ns).unwrap_or(u64::MAX)
}

/// `utime + stime` in clock ticks from the text of `/proc/<pid>/stat`.
pub fn parse_stat_ticks(text: &str) -> Option<u64> {
    let mut rest = text.rsplit_once(')')?.1.split_whitespace().skip(11);
    let user: u64 = rest.next()?.parse().ok()?;
    let system: u64 = rest.next()?.parse().ok()?;
    Some(user + system)
}

/// The path of the program `pid` runs, or its short name.
pub fn program(pid: u32) -> Option<String> {
    imp::program(pid)
}

/// The machine's memory now, or `None` where it cannot be read.
pub fn machine() -> Option<Machine> {
    imp::machine()
}

/// The machine's memory from the text of `/proc/meminfo`.
pub fn parse_meminfo(text: &str) -> Option<Machine> {
    Some(Machine {
        total_mb: kb_field(text, "MemTotal")? / 1024,
        available_mb: kb_field(text, "MemAvailable")? / 1024,
        compressed_mb: 0,
    })
}

/// Resident plus swapped bytes from the text of `/proc/<pid>/status`. `None` for a process with
/// no memory of its own (a kernel thread, a zombie).
pub fn parse_status(text: &str) -> Option<u64> {
    let rss = kb_field(text, "VmRSS")?;
    Some((rss + kb_field(text, "VmSwap").unwrap_or(0)) * 1024)
}

/// `(ppid, pgid)` from the text of `/proc/<pid>/stat`. The program's name, in parentheses, may
/// itself hold spaces and parentheses, so the fields are counted from the last one.
pub fn parse_stat(text: &str) -> Option<(u32, u32)> {
    let mut rest = text.rsplit_once(')')?.1.split_whitespace().skip(1);
    Some((rest.next()?.parse().ok()?, rest.next()?.parse().ok()?))
}

fn kb_field(text: &str, key: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
mod imp {
    #![allow(unsafe_code)]
    use super::Machine;
    use crate::process::ProcEntry;
    use nix::libc;
    use std::mem::{size_of, zeroed};

    pub fn processes() -> Vec<ProcEntry> {
        // SAFETY: a null buffer asks only for the number of processes.
        let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if n <= 0 {
            return Vec::new();
        }
        // Room for what starts in between.
        let mut pids = vec![0 as libc::pid_t; n as usize + 64];
        let bytes = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
        // SAFETY: the buffer is live and `bytes` long.
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        pids.truncate(n.max(0) as usize);
        pids.into_iter()
            .filter(|p| *p > 0)
            .filter_map(entry)
            .collect()
    }

    fn entry(pid: libc::pid_t) -> Option<ProcEntry> {
        // SAFETY: an all-zero `proc_bsdinfo` is a valid value of that plain C struct.
        let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: `info` is live and `size` bytes long, which PROC_PIDTBSDINFO fills in.
        let n = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        (n == size).then(|| ProcEntry {
            pid: pid as u32,
            ppid: info.pbi_ppid,
            pgid: info.pbi_pgid,
            start: String::new(),
        })
    }

    fn rusage(pid: u32) -> Option<libc::rusage_info_v2> {
        // SAFETY: an all-zero `rusage_info_v2` is a valid value of that plain C struct.
        let mut info: libc::rusage_info_v2 = unsafe { zeroed() };
        // SAFETY: the buffer is the struct the flavor RUSAGE_INFO_V2 fills in.
        let r = unsafe {
            libc::proc_pid_rusage(
                pid as libc::c_int,
                libc::RUSAGE_INFO_V2,
                (&mut info as *mut libc::rusage_info_v2).cast(),
            )
        };
        (r == 0).then_some(info)
    }

    pub fn footprint(pid: u32) -> Option<u64> {
        rusage(pid).map(|i| i.ri_phys_footprint)
    }

    pub fn cpu_time_ns(pid: u32) -> Option<u64> {
        let info = rusage(pid)?;
        static BASE: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
        #[allow(deprecated)]
        let (numer, denom) = *BASE.get_or_init(|| {
            let mut b = libc::mach_timebase_info { numer: 0, denom: 0 };
            // SAFETY: `b` is live and the call fills it in.
            let r = unsafe { libc::mach_timebase_info(&mut b) };
            if r == libc::KERN_SUCCESS && b.denom > 0 {
                (b.numer, b.denom)
            } else {
                (1, 1)
            }
        });
        let units = info.ri_user_time.saturating_add(info.ri_system_time);
        Some(super::mach_to_ns(units, numer, denom))
    }

    pub fn program(pid: u32) -> Option<String> {
        let mut buf = [0u8; 4096];
        // SAFETY: the buffer is live and its length is passed.
        let n = unsafe {
            libc::proc_pidpath(
                pid as libc::c_int,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
            )
        };
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
    }

    /// The host port. Kept: each `mach_host_self` call adds a reference to it.
    fn host_port() -> libc::mach_port_t {
        static PORT: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
        // SAFETY: takes nothing and returns a port name.
        #[allow(deprecated)]
        *PORT.get_or_init(|| unsafe { libc::mach_host_self() })
    }

    fn total_bytes() -> Option<u64> {
        let mut total = 0u64;
        let mut len = size_of::<u64>();
        // SAFETY: `hw.memsize` is a 64-bit integer; the buffer and its length are ours.
        let r = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&mut total as *mut u64).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        (r == 0 && total > 0).then_some(total)
    }

    pub fn machine() -> Option<Machine> {
        let total = total_bytes()?;
        // SAFETY: an all-zero `vm_statistics64` is a valid value of that plain C struct.
        let mut vm: libc::vm_statistics64 = unsafe { zeroed() };
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: the buffer is `count` integers long, as HOST_VM_INFO64 takes.
        let r = unsafe {
            libc::host_statistics64(
                host_port(),
                libc::HOST_VM_INFO64,
                (&mut vm as *mut libc::vm_statistics64).cast(),
                &mut count,
            )
        };
        if r != libc::KERN_SUCCESS {
            return None;
        }
        // SAFETY: takes a plain integer.
        let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        // Copied out: the struct is packed.
        let (internal, purgeable) = (vm.internal_page_count, vm.purgeable_count);
        let (wired, compressor) = (vm.wire_count, vm.compressor_page_count);
        let stored = vm.total_uncompressed_pages_in_compressor;
        let used = u64::from(internal).saturating_sub(u64::from(purgeable))
            + u64::from(wired)
            + u64::from(compressor);
        const MB: u64 = 1024 * 1024;
        Some(Machine {
            total_mb: total / MB,
            available_mb: total.saturating_sub(used * page) / MB,
            compressed_mb: stored * page / MB,
        })
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    #![allow(unsafe_code)]
    use super::Machine;
    use crate::process::ProcEntry;
    use std::fs;

    pub fn processes() -> Vec<ProcEntry> {
        let Ok(dir) = fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|e| {
                let pid: u32 = e.file_name().to_str()?.parse().ok()?;
                let stat = fs::read(e.path().join("stat")).ok()?;
                let (ppid, pgid) = super::parse_stat(&String::from_utf8_lossy(&stat))?;
                Some(ProcEntry {
                    pid,
                    ppid,
                    pgid,
                    start: String::new(),
                })
            })
            .collect()
    }

    pub fn footprint(pid: u32) -> Option<u64> {
        let t = fs::read(format!("/proc/{pid}/status")).ok()?;
        super::parse_status(&String::from_utf8_lossy(&t))
    }

    pub fn cpu_time_ns(pid: u32) -> Option<u64> {
        let t = fs::read(format!("/proc/{pid}/stat")).ok()?;
        let ticks = super::parse_stat_ticks(&String::from_utf8_lossy(&t))?;
        // SAFETY: takes a plain integer.
        let hz = u64::try_from(unsafe { nix::libc::sysconf(nix::libc::_SC_CLK_TCK) }).ok()?;
        ticks.saturating_mul(1_000_000_000).checked_div(hz)
    }

    pub fn program(pid: u32) -> Option<String> {
        match fs::read_link(format!("/proc/{pid}/exe")) {
            Ok(p) => Some(p.display().to_string()),
            Err(_) => fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()
                .map(|t| t.trim().to_string()),
        }
    }

    pub fn machine() -> Option<Machine> {
        super::parse_meminfo(&fs::read_to_string("/proc/meminfo").ok()?)
    }
}

#[cfg(not(unix))]
mod imp {
    use super::Machine;
    use crate::process::ProcEntry;

    pub fn processes() -> Vec<ProcEntry> {
        Vec::new()
    }

    pub fn footprint(_pid: u32) -> Option<u64> {
        None
    }

    pub fn cpu_time_ns(_pid: u32) -> Option<u64> {
        None
    }

    pub fn program(_pid: u32) -> Option<String> {
        None
    }

    pub fn machine() -> Option<Machine> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_texts_parse() {
        let m = parse_meminfo("MemTotal:  2097152 kB\nMemFree: 1 kB\nMemAvailable: 1048576 kB\n");
        assert_eq!(
            m,
            Some(Machine {
                total_mb: 2048,
                available_mb: 1024,
                compressed_mb: 0
            })
        );
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
        // Swapped memory counts: it is what a runaway process has been pushed out to.
        assert_eq!(
            parse_status("Name:\tx\nVmRSS:\t 10 kB\nVmSwap:\t 5 kB\n"),
            Some(15 * 1024)
        );
        assert_eq!(parse_status("Name:\tkthreadd\n"), None);
        assert_eq!(parse_stat("7 (a) b (c) S 3 9 9 0"), Some((3, 9)));
        assert_eq!(parse_stat("nonsense"), None);
        assert_eq!(
            parse_stat_ticks("7 (a) b) S 3 9 9 0 -1 4 0 0 0 0 12 30 0 0"),
            Some(42)
        );
        assert_eq!(mach_to_ns(24, 125, 3), 1000);
        assert_eq!(mach_to_ns(24, 1, 1), 24);
    }

    #[cfg(unix)]
    #[test]
    fn this_process_and_machine_are_read_without_a_program() {
        let me = std::process::id();
        let all = processes();
        let mine = all.iter().find(|e| e.pid == me).expect("this process");
        assert_eq!(mine.ppid, crate::process::parent_pid());
        assert_eq!(mine.pgid, crate::process::own_group());
        assert!(footprint(me).is_some_and(|b| b > 0));
        assert!(cpu_time_ns(me).is_some());
        assert!(program(me).is_some_and(|p| p.contains("mason_platform")));
        assert_eq!(footprint(u32::MAX / 4), None);
        let m = machine().expect("the machine's memory");
        assert!(m.available_mb <= m.total_mb && m.total_mb > 0, "{m:?}");
    }
}
