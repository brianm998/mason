// SPDX-License-Identifier: GPL-3.0-or-later

//! Test daemons that outlived their exit script (task 4331). A script that starts `masond` under
//! `/tmp/mason-s*` and loses its pid leaves it running under pid 1 for ever, and no job is known
//! that would clean it up. The sweeper stops such a daemon and removes its folder, and removes
//! the folders no process uses any more.
//!
//! mason-owned-targets: the only processes signalled are daemons named `masond` whose data folder
//! is a test folder of an exit script, orphaned, of this user and hours old.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// An orphaned test daemon younger than this is left alone.
pub const MIN_AGE: Duration = Duration::from_secs(2 * 3600);

/// A test folder younger than this is left alone, unless its daemon was just stopped.
pub const FOLDER_AGE: Duration = Duration::from_secs(24 * 3600);

/// How often a running daemon looks, and how long it runs before the first look.
pub const EVERY: Duration = Duration::from_secs(600);

/// The folders exit scripts make: `mktemp -d /tmp/mason-s<N>.XXXXXX`.
const PREFIX: &str = "mason-s";

/// One process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub age_s: u64,
    /// The program, as `ps -o comm=` names it.
    pub name: String,
    /// The full command line.
    pub command: String,
}

/// What a pass sees of the machine and does to it; a test gives its own.
pub trait Machine {
    /// Every process, or `None` when they cannot be listed.
    fn processes(&self) -> Option<Vec<Proc>>;
    /// The process `pid` as it is now.
    fn process(&self, pid: u32) -> Option<Proc>;
    /// Send TERM, or KILL.
    fn signal(&self, pid: u32, kill: bool);
    /// Every path this user's processes hold open or work in, or `None` when unknown.
    fn open_paths(&self) -> Option<Vec<PathBuf>>;
    /// Wait a little for a signalled process to end.
    fn pause(&self);
}

/// The test folder directly under `tmp` that `path` is in.
fn folder_of(path: &str, tmp: &Path) -> Option<PathBuf> {
    let path = Path::new(path);
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    let first = path.strip_prefix(tmp).ok()?.components().next()?;
    let name = first.as_os_str().to_str()?;
    name.strip_prefix(PREFIX)?
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| tmp.join(name))
}

/// The value of the one `--data-dir` of a command line.
fn data_dir(command: &str) -> Option<&str> {
    let mut found = command.match_indices("--data-dir");
    let (at, flag) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let rest = &command[at + flag.len()..];
    let rest = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('='))?;
    Some(rest.split(" --").next().unwrap_or(rest).trim_end())
}

/// The test folder of `p` when `p` is an orphaned test daemon to stop: all of named `masond`, data
/// folder in a test folder under one of `tmps`, parent pid 1, of user `uid`, older than
/// [`MIN_AGE`].
pub fn orphan_folder(p: &Proc, uid: u32, tmps: &[PathBuf]) -> Option<PathBuf> {
    let named = Path::new(&p.name)
        .file_name()
        .is_some_and(|n| n == "masond");
    if !named || p.ppid != 1 || p.uid != uid || p.age_s <= MIN_AGE.as_secs() {
        return None;
    }
    let dir = data_dir(&p.command)?;
    tmps.iter().find_map(|t| folder_of(dir, t))
}

/// Does a command line name `folder` (under any of its spellings) or something in it?
fn names(command: &str, folder: &str) -> bool {
    command.match_indices(folder).any(|(at, _)| {
        command[at + folder.len()..]
            .chars()
            .next()
            .is_none_or(|c| c == '/' || c == ' ')
    })
}

/// Does any process use the test folder called `name`?
fn in_use(name: &str, tmps: &[PathBuf], rows: &[Proc], open: &[PathBuf]) -> bool {
    tmps.iter().any(|t| {
        let folder = t.join(name);
        let text = folder.to_string_lossy();
        rows.iter().any(|r| names(&r.command, &text)) || open.iter().any(|p| p.starts_with(&folder))
    })
}

/// One pass over `tmp` (`/tmp` in a daemon): stop the orphaned test daemons, then remove their
/// folders and the test folders older than [`FOLDER_AGE`] that no process uses. `me` is never
/// signalled. Returns the pids stopped and the folders removed.
pub fn pass(
    m: &dyn Machine,
    tmp: &Path,
    uid: u32,
    me: u32,
    now: std::time::SystemTime,
) -> (Vec<u32>, Vec<PathBuf>) {
    // Both spellings: macOS reports `/private/tmp` for `/tmp`.
    let mut tmps = vec![tmp.to_path_buf()];
    if let Ok(real) = std::fs::canonicalize(tmp) {
        if real != tmp {
            tmps.push(real);
        }
    }
    let Some(rows) = m.processes() else {
        return Default::default();
    };
    // Checked again on the command line as it is now, right before each signal.
    let still = |pid: u32| {
        m.process(pid)
            .is_some_and(|p| orphan_folder(&p, uid, &tmps).is_some())
    };
    let mut stopped = Vec::new();
    let mut theirs = Vec::new();
    for p in rows.iter().filter(|p| p.pid != me) {
        let Some(folder) = orphan_folder(p, uid, &tmps) else {
            continue;
        };
        if !still(p.pid) {
            continue;
        }
        tracing::warn!(
            pid = p.pid,
            age_s = p.age_s,
            command = %p.command,
            "stopping a test daemon its script left behind"
        );
        m.signal(p.pid, false);
        stopped.push(p.pid);
        theirs.extend(folder.file_name().map(|n| n.to_os_string()));
    }
    for _ in 0..50 {
        if !stopped.iter().any(|pid| still(*pid)) {
            break;
        }
        m.pause();
    }
    for pid in &stopped {
        if still(*pid) {
            tracing::warn!(pid, "the test daemon ignored TERM: killing it");
            m.signal(*pid, true);
            m.pause();
        }
    }

    let old = |meta: &std::fs::Metadata| {
        meta.modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > FOLDER_AGE)
    };
    let candidates: Vec<PathBuf> = std::fs::read_dir(tmp)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = tmp.join(e.file_name());
            folder_of(path.to_str()?, tmp)?;
            // Not followed: a link is never removed, nor anything it points at.
            let meta = std::fs::symlink_metadata(&path).ok()?;
            #[cfg(unix)]
            if std::os::unix::fs::MetadataExt::uid(&meta) != uid {
                return None;
            }
            (meta.is_dir() && (theirs.contains(&e.file_name()) || old(&meta))).then_some(path)
        })
        .collect();
    let mut removed = Vec::new();
    if candidates.is_empty() {
        return (stopped, removed);
    }
    let (Some(rows), Some(open)) = (m.processes(), m.open_paths()) else {
        tracing::warn!("cannot tell which test folders are in use: none removed");
        return (stopped, removed);
    };
    for path in candidates {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if in_use(name, &tmps, &rows, &open) {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {
                tracing::info!(folder = %path.display(), "removed a leftover test folder");
                removed.push(path);
            }
            Err(e) => {
                tracing::warn!(folder = %path.display(), "cannot remove a test folder: {e}")
            }
        }
    }
    (stopped, removed)
}

/// This machine, through `ps` and `lsof` (`/proc` on Linux).
#[cfg(unix)]
struct Here {
    uid: u32,
}

#[cfg(unix)]
impl Here {
    /// `ps` rows of every process, or of `pid` alone.
    fn ps(pid: Option<u32>) -> Option<Vec<Proc>> {
        let pid = pid.map(|p| p.to_string());
        let which = match &pid {
            Some(p) => vec!["-p", p.as_str()],
            None => vec!["-A"],
        };
        let ask = |columns: &str| {
            let mut args = which.clone();
            args.extend(["-ww", "-o", columns]);
            crate::node_mem::command_text("/bin/ps", &args)
        };
        // Two calls: a program path may hold spaces, so it cannot share a line with the command.
        let names = ask("pid=,comm=")?;
        let rows = ask("pid=,ppid=,uid=,etime=,command=")?;
        Some(parse(&names, &rows))
    }
}

/// Rows from `ps -o pid=,comm=` and `ps -o pid=,ppid=,uid=,etime=,command=` output.
pub fn parse(names: &str, rows: &str) -> Vec<Proc> {
    let names: std::collections::HashMap<u32, &str> = names
        .lines()
        .filter_map(|l| {
            let (pid, name) = l.trim().split_once(' ')?;
            Some((pid.parse().ok()?, name.trim()))
        })
        .collect();
    rows.lines()
        .filter_map(|l| {
            let mut rest = l;
            let mut field = || {
                let (f, after) = rest.trim_start().split_once(' ')?;
                rest = after;
                Some(f)
            };
            let pid = field()?.parse().ok()?;
            let ppid = field()?.parse().ok()?;
            let uid = field()?.parse().ok()?;
            let age_s = crate::node_mem::parse_etime(field()?)?;
            Some(Proc {
                pid,
                ppid,
                uid,
                age_s,
                name: names.get(&pid)?.to_string(),
                command: rest.trim().to_string(),
            })
        })
        .collect()
}

#[cfg(unix)]
impl Machine for Here {
    fn processes(&self) -> Option<Vec<Proc>> {
        Self::ps(None).filter(|r| !r.is_empty())
    }

    fn process(&self, pid: u32) -> Option<Proc> {
        Self::ps(Some(pid))?.into_iter().find(|p| p.pid == pid)
    }

    fn signal(&self, pid: u32, kill: bool) {
        use nix::sys::signal::Signal;
        let sig = if kill {
            Signal::SIGKILL
        } else {
            Signal::SIGTERM
        };
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), sig);
    }

    fn open_paths(&self) -> Option<Vec<PathBuf>> {
        if cfg!(target_os = "linux") {
            let mut paths = Vec::new();
            for e in std::fs::read_dir("/proc").ok()?.flatten() {
                let p = e.path();
                let links = ["cwd", "exe"].map(|n| p.join(n));
                let fds = std::fs::read_dir(p.join("fd")).into_iter().flatten();
                for link in links.into_iter().chain(fds.flatten().map(|f| f.path())) {
                    paths.extend(std::fs::read_link(link).ok());
                }
            }
            return Some(paths);
        }
        // Every open file: tens of thousands of lines, seconds on a busy machine.
        let text = crate::node_mem::command_text_within(
            "/usr/sbin/lsof",
            &["-w", "-u", &self.uid.to_string(), "-F", "n"],
            Duration::from_secs(120),
        )?;
        Some(
            text.lines()
                .filter_map(|l| l.strip_prefix('n'))
                .filter(|p| p.starts_with('/'))
                .map(PathBuf::from)
                .collect(),
        )
    }

    fn pause(&self) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The pass a running daemon makes over `/tmp`.
pub fn sweep() {
    #[cfg(unix)]
    {
        let uid = crate::node_doctor::effective_uid();
        pass(
            &Here { uid },
            Path::new("/tmp"),
            uid,
            std::process::id(),
            std::time::SystemTime::now(),
        );
    }
}
