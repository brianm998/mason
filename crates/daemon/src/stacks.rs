// SPDX-License-Identifier: GPL-3.0-or-later

//! Stack dumps of a run that writes no output (s4860). The stall watcher (`watch.rs`) asks for
//! one; it is written beside the run's log, and the frames of the main or test thread go into
//! the feedback of a red run. Nothing here stops a run or judges it, and a command that fails is
//! only logged.

use crate::hung::{tree_of, Proc};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Processes of one tree that are dumped.
const PROCESSES: usize = 3;
/// Frame lines quoted in feedback.
pub const LINES: usize = 60;
/// Each dump command's time limit.
const LIMIT: Duration = Duration::from_secs(30);
/// Characters kept of one quoted line.
const WIDTH: usize = 200;

/// Where the dump of the run writing `log` is saved.
pub fn path_for(log: &Path) -> PathBuf {
    log.with_extension("stacks.txt")
}

/// The processes of the tree under `root` with the most CPU time, at most [`PROCESSES`].
pub fn busiest(procs: &[Proc], root: u32) -> Vec<u32> {
    let mut tree = tree_of(procs, root);
    tree.sort_by(|a, b| b.cpu_ms.cmp(&a.cpu_ms).then(a.pid.cmp(&b.pid)));
    tree.iter().take(PROCESSES).map(|p| p.pid).collect()
}

/// Dump the busiest processes of the tree into [`path_for`] `log`. `dump_cmd`, when set, is run
/// with each pid instead of the platform's tools (tests). `None` when nothing could be read.
pub fn dump(dump_cmd: Option<&Path>, procs: &[Proc], root: u32, log: &Path) -> Option<PathBuf> {
    let path = path_for(log);
    let mut text = String::new();
    for pid in busiest(procs, root) {
        let out = match dump_cmd {
            Some(c) => run(Command::new(c).arg(pid.to_string())),
            None => stack_of(pid, &path),
        };
        match out.filter(|o| !o.trim().is_empty()) {
            Some(o) => text.push_str(&format!("==== pid {pid} ====\n{}\n", o.trim_end())),
            None => tracing::warn!(pid, "no stack dump of this process"),
        }
    }
    if text.is_empty() {
        return None;
    }
    if let Err(e) = std::fs::write(&path, text) {
        tracing::warn!("cannot save the stack dump {}: {e}", path.display());
        return None;
    }
    crate::redactfile::file_or_note(&path);
    Some(path)
}

fn run(cmd: &mut Command) -> Option<String> {
    mason_platform::net::output_within(cmd, LIMIT)
}

/// The program `pid` runs, with its directory.
fn program_of(pid: u32) -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        return std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    }
    let out = run(Command::new("/bin/ps").args(["-o", "comm=", "-p", &pid.to_string()]))?;
    Some(PathBuf::from(out.trim()))
}

/// One process: `jcmd Thread.print` from its own JDK for `java`, else `sample` on macOS and
/// `/proc/<pid>/stack` on Linux. `beside` is the dump file, next to which `sample` writes.
fn stack_of(pid: u32, beside: &Path) -> Option<String> {
    let program = program_of(pid);
    if let Some(java) = program.filter(|p| p.file_name().is_some_and(|n| n == "java")) {
        let jcmd = java.with_file_name("jcmd");
        if let Some(out) = run(Command::new(jcmd).args([&pid.to_string(), "Thread.print"])) {
            return Some(out);
        }
        tracing::warn!(pid, "jcmd gave no thread dump");
    }
    if cfg!(target_os = "macos") {
        let part = beside.with_extension("part");
        let done = run(Command::new("/usr/bin/sample")
            .args([&pid.to_string(), "3", "-file"])
            .arg(&part));
        let out = done.and_then(|_| std::fs::read(&part).ok());
        let _ = std::fs::remove_file(&part);
        return out.map(|b| String::from_utf8_lossy(&b).into_owned());
    }
    if cfg!(target_os = "linux") {
        return std::fs::read_to_string(format!("/proc/{pid}/stack")).ok();
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Sample,
    Java,
}

/// One thread of a `sample` or `jcmd` report.
struct Thread<'a> {
    kind: Kind,
    lines: Vec<&'a str>,
}

impl Thread<'_> {
    /// 2 for a test's thread, 1 for the main thread, 0 for any other.
    fn rank(&self) -> u8 {
        let head = self.lines[0];
        // libtest names a test's thread after the test; Gradle's is "Test worker".
        let name = match self.kind {
            Kind::Sample => head.split_once("Thread_").map_or("", |(_, n)| n),
            Kind::Java => head.split('"').nth(1).unwrap_or(""),
        };
        let test = name.to_ascii_lowercase().contains("test")
            || (self.kind == Kind::Sample
                && name.split_once(": ").is_some_and(|(_, n)| n.contains("::")));
        let main = name == "main" || head.contains("main-thread");
        if test {
            2
        } else {
            u8::from(main)
        }
    }
}

fn threads(dump: &str) -> Vec<Thread<'_>> {
    let mut out: Vec<Thread> = vec![];
    let mut open = false;
    for line in dump.lines() {
        // `    885 Thread_1234   name` of a sample's call graph, or `"name" #12 ...` of jcmd.
        let sample = line.strip_prefix("    ").is_some_and(|l| {
            l.split_once(' ')
                .is_some_and(|(n, rest)| n.parse::<u64>().is_ok() && rest.starts_with("Thread_"))
        });
        let java = line.starts_with('"');
        if sample || java {
            let kind = if java { Kind::Java } else { Kind::Sample };
            out.push(Thread {
                kind,
                lines: vec![line],
            });
            open = true;
        } else if line.trim().is_empty() || line.starts_with("====") {
            open = false;
        } else if open {
            if let Some(t) = out.last_mut() {
                t.lines.push(line);
            }
        }
    }
    out
}

/// The frames of the test's thread, else of the main thread, at most [`LINES`] lines. A `sample`
/// lists the innermost frame last, so both ends of a long one are kept; `jcmd` lists it first.
/// A dump with no thread in a known form gives its first lines.
pub fn excerpt(dump: &str) -> String {
    let all = threads(dump);
    // The first of the best rank: the busiest process is dumped first.
    let best = all
        .iter()
        .enumerate()
        .max_by_key(|(i, t)| (t.rank(), std::cmp::Reverse(*i)))
        .map(|(_, t)| t);
    let lines: Vec<&str> = match best {
        Some(t) if t.kind == Kind::Sample && t.lines.len() > LINES => {
            let head = 10;
            let mut v = t.lines[..head].to_vec();
            v.push("    ...");
            v.extend(&t.lines[t.lines.len() - (LINES - head - 1)..]);
            v
        }
        Some(t) => t.lines.iter().take(LINES).copied().collect(),
        None => dump.lines().take(LINES).collect(),
    };
    lines
        .iter()
        .map(|l| l.chars().take(WIDTH).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, ppid: u32, cpu_ms: u64) -> Proc {
        Proc {
            pid,
            ppid,
            pgid: 10,
            cpu_ms,
            stopped: false,
        }
    }

    #[test]
    fn the_three_busiest_of_the_tree_are_dumped() {
        let procs = [
            p(10, 1, 0),
            p(11, 10, 50),
            p(12, 10, 5),
            p(13, 12, 900),
            // Not of the tree: another process group.
            Proc {
                pgid: 99,
                ..p(99, 1, 9999)
            },
        ];
        assert_eq!(busiest(&procs, 10), vec![13, 11, 12]);
    }

    const SAMPLE: &str = "==== pid 1 ====\nCall graph:\n    885 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n      885 start  (in dyld)\n        885 park  (in t)\n    885 Thread_2: watch::tests::hangs\n      885 thread_start  (in libsystem_pthread.dylib)\n        885 spin  (in t)\n\nTotal number in stack:\n";

    #[test]
    fn the_test_thread_comes_before_the_main_thread() {
        let e = excerpt(SAMPLE);
        assert!(
            e.contains("watch::tests::hangs") && e.contains("spin"),
            "{e}"
        );
        assert!(!e.contains("main-thread") && !e.contains("Total"), "{e}");
        let java = "\"main\" #1 prio=5\n   at A.wait\n\n\"Test worker\" #20 prio=5\n   at B.advanceTimeByFrame\n\n\"GC\" os_prio=31\n";
        assert_eq!(
            excerpt(java),
            "\"Test worker\" #20 prio=5\n   at B.advanceTimeByFrame"
        );
    }

    #[test]
    fn a_long_sample_keeps_both_ends_within_the_limit() {
        let mut dump = String::from("    9 Thread_1   com.apple.main-thread\n");
        for i in 0..200 {
            dump.push_str(&format!("      9 frame{i}\n"));
        }
        let e = excerpt(&dump);
        assert_eq!(e.lines().count(), LINES);
        assert!(e.contains("main-thread") && e.ends_with("frame199"), "{e}");
    }

    #[test]
    fn an_unknown_form_gives_its_first_lines() {
        let dump = "x\n".repeat(100);
        assert_eq!(excerpt(&dump).lines().count(), LINES);
    }
}
