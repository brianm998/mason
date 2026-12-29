// SPDX-License-Identifier: GPL-3.0-or-later

//! The memory limit of a step. Every process of a step may use so much real memory; the first
//! that uses more is killed, and the step with it, before it can take the machine down.
//!
//! The limit is on real memory (`mason_platform::memory`), not on what a program was told: on
//! 2026-12-28 a JVM started with `-Xmx512m` passed 100 GB of native memory, growing about 7 GB
//! a second, and four such runs crashed a 256 GB Mac twice in an hour.
//!
//! What was stopped is recorded in `memory.kv` in the host's directory *before* anything is
//! killed, so whoever collects the result never takes it for a plain failure.

use crate::registry::{now_ms, read_kv, write_kv};
use mason_platform::memory::{self, Machine};
use mason_platform::process::{self, ProcEntry, Signal};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The variable that carries a suite's own limit, in MB, to the host that runs it, on whichever
/// machine that is. 0 turns the limit off.
pub const LIMIT_ENV: &str = "MASON_MEMORY_LIMIT_MB";

/// How often a host reads its step's memory. A process that grows 7 GB a second is then found
/// at most that far over its limit.
pub const EVERY: Duration = Duration::from_secs(1);

/// The file in a host's directory that says what was stopped for memory.
pub const FILE: &str = "memory.kv";

/// Starts the text of a step stopped at the limit for one process.
pub const LIMIT_MARK: &str = "stopped at the memory limit";
/// Starts the text of a step stopped because the whole machine was running out.
pub const MACHINE_MARK: &str = "stopped because the machine ran out of memory";

const GB: u64 = 1024;
const MB: u64 = 1024 * 1024;

/// The limit for one process where nothing else is set: an eighth of the machine's memory, but
/// at least 16 GB, and never more than half the machine. 32 GB on a 256 GB Mac, 16 GB on 128,
/// 64 and 32 GB, 8 GB on 16 GB.
///
/// The largest honest step processes seen on the 256 GB coordinator were a benchmark at 9 GB,
/// `rustc` at 7 GB, a JVM at 5 GB and `llvm-cov export` at 2 GB, so 16 GB leaves room for all
/// of them; a runaway JVM passed 100 GB.
pub fn default_limit_mb(total_mb: u64) -> u64 {
    (total_mb / 8).max(16 * GB).min(total_mb / 2)
}

/// `[memory] step_limit_mb` of this machine; `u64::MAX` while it is not set.
static MACHINE_LIMIT: AtomicU64 = AtomicU64::new(u64::MAX);

/// Set this machine's own limit for one step process (0: none) for the hosts this process
/// starts. `None` goes back to [`default_limit_mb`].
pub fn set_machine_limit(mb: Option<u64>) {
    MACHINE_LIMIT.store(mb.unwrap_or(u64::MAX), Ordering::Relaxed);
}

/// The limit of a host started with `env`: the suite's own ([`LIMIT_ENV`]), else the machine's,
/// else the default. 0 for none.
pub fn limit_for(env: &[(String, String)]) -> u64 {
    let suite = env
        .iter()
        .rev()
        .find(|(k, _)| k == LIMIT_ENV)
        .and_then(|(_, v)| v.parse().ok());
    let machine = Some(MACHINE_LIMIT.load(Ordering::Relaxed)).filter(|m| *m != u64::MAX);
    resolve(suite, machine, memory::machine().map_or(0, |m| m.total_mb))
}

/// [`limit_for`] from its parts. A suite's limit is written for no machine in particular, so it
/// is held to three quarters of this one's memory; `total_mb` 0 (unknown) means no default.
pub fn resolve(suite: Option<u64>, machine: Option<u64>, total_mb: u64) -> u64 {
    match suite {
        Some(s) if total_mb > 0 => s.min(total_mb / 4 * 3),
        Some(s) => s,
        None => machine.unwrap_or_else(|| default_limit_mb(total_mb)),
    }
}

/// How a host reads memory; a test hands in its own.
#[derive(Clone, Copy)]
pub struct Reader {
    pub processes: fn() -> Vec<ProcEntry>,
    pub footprint: fn(u32) -> Option<u64>,
}

impl Default for Reader {
    fn default() -> Self {
        Reader {
            processes: memory::processes,
            footprint: memory::footprint,
        }
    }
}

/// The largest process of the step whose command is `root`, with its size in MB, rounded up so
/// that any byte over a limit in MB counts. `recorded` is the step's tree as last written: a
/// process whose parent has ended is found only there.
pub fn largest(r: &Reader, root: u32, recorded: &[ProcEntry]) -> Option<(u32, u64)> {
    let table = (r.processes)();
    let tree = process::descendants(&table, root, &[std::process::id()]);
    let escaped = recorded.iter().filter(|e| {
        e.pid > 1
            && tree.iter().all(|t| t.pid != e.pid)
            && table.iter().any(|t| t.pid == e.pid && t.pgid == e.pgid)
    });
    let mut sizes: Vec<(u32, u64, Option<&ProcEntry>)> = tree
        .iter()
        .map(|e| (e.pid, None))
        .chain(escaped.map(|e| (e.pid, Some(e))))
        .filter_map(|(pid, was)| Some((pid, (r.footprint)(pid)?.div_ceil(MB), was)))
        .collect();
    sizes.sort_by_key(|(pid, mb, _)| (std::cmp::Reverse(*mb), *pid));
    // A recorded pid may have been given to a stranger since.
    sizes
        .into_iter()
        .find(|(pid, _, was)| was.is_none_or(|w| crate::registry::start_is(*pid, &w.start)))
        .map(|(pid, mb, _)| (pid, mb))
}

/// Kill `pid` and everything under it.
pub fn kill_tree(pid: u32) {
    let under = process::descendants(&memory::processes(), pid, &[std::process::id()]);
    let _ = process::signal_process(pid, Signal::Kill);
    for e in under {
        let _ = process::signal_process(e.pid, Signal::Kill);
    }
}

/// Why a process was stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// It passed the limit for one process.
    Limit { limit_mb: u64 },
    /// The machine was running out, and it was the largest process of any step.
    Machine { free_mb: u64, compressed_mb: u64 },
}

/// One process stopped for its memory use, as recorded in [`FILE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    pub why: Why,
    pub pid: u32,
    /// The program's path, or its name.
    pub program: String,
    pub used_mb: u64,
    /// The last test the step's output names, if any.
    pub last_test: Option<String>,
    /// Whether the whole step was ended with it. An agent's session goes on without the process.
    pub whole_step: bool,
    pub at_ms: u64,
}

impl Stop {
    pub fn new(why: Why, pid: u32, used_mb: u64, dir: &Path, whole_step: bool) -> Stop {
        Stop {
            why,
            pid,
            program: memory::program(pid).unwrap_or_else(|| "a process".into()),
            used_mb,
            last_test: last_test_of(dir),
            whole_step,
            at_ms: now_ms(),
        }
    }

    /// The stop recorded in the host directory `dir`, if there was one.
    pub fn read(dir: &Path) -> Option<Stop> {
        let kv = read_kv(&dir.join(FILE)).ok()?;
        let num = |k: &str| kv.get(k).and_then(|v| v.parse::<u64>().ok());
        Some(Stop {
            why: match kv.get("why")?.as_str() {
                "limit" => Why::Limit {
                    limit_mb: num("limit_mb")?,
                },
                _ => Why::Machine {
                    free_mb: num("free_mb")?,
                    compressed_mb: num("compressed_mb")?,
                },
            },
            pid: num("pid")? as u32,
            program: kv.get("program")?.clone(),
            used_mb: num("used_mb")?,
            last_test: kv.get("last_test").cloned().filter(|t| !t.is_empty()),
            whole_step: kv.get("whole_step").is_some_and(|v| v == "true"),
            at_ms: num("at_ms")?,
        })
    }

    /// The stop that ended the step in `dir`: what decides how its result is read.
    pub fn of_step(dir: &Path) -> Option<Stop> {
        Self::read(dir).filter(|s| s.whole_step)
    }

    pub fn write(&self, dir: &Path) -> io::Result<()> {
        let line = |s: &str| s.replace(['\n', '\r'], " ");
        let mut kv = match self.why {
            Why::Limit { limit_mb } => vec![
                ("why", "limit".to_string()),
                ("limit_mb", limit_mb.to_string()),
            ],
            Why::Machine {
                free_mb,
                compressed_mb,
            } => vec![
                ("why", "machine".to_string()),
                ("free_mb", free_mb.to_string()),
                ("compressed_mb", compressed_mb.to_string()),
            ],
        };
        kv.extend([
            ("pid", self.pid.to_string()),
            ("program", line(&self.program)),
            ("used_mb", self.used_mb.to_string()),
            ("last_test", line(self.last_test.as_deref().unwrap_or(""))),
            ("whole_step", self.whole_step.to_string()),
            ("at_ms", self.at_ms.to_string()),
        ]);
        write_kv(&dir.join(FILE), &kv)
    }

    /// What happened, in one line: the program, its memory, the limit and the last test.
    pub fn text(&self) -> String {
        let name = Path::new(&self.program)
            .file_name()
            .map_or(self.program.clone(), |n| n.to_string_lossy().into_owned());
        let (pid, used) = (self.pid, gb(self.used_mb));
        let mut t = match self.why {
            Why::Limit { limit_mb } => format!(
                "{LIMIT_MARK}: {name} (pid {pid}) used {used} and one process may use {}",
                gb(limit_mb)
            ),
            Why::Machine {
                free_mb,
                compressed_mb,
            } => format!(
                "{MACHINE_MARK}: {name} (pid {pid}) used {used}, the most of any step \
                 ({} free, {} compressed)",
                gb(free_mb),
                gb(compressed_mb)
            ),
        };
        if let Some(l) = &self.last_test {
            t.push_str(&format!("; last test in its output: {l}"));
        }
        if matches!(self.why, Why::Limit { .. }) {
            t.push_str(
                " (if it needs that much, set memory_limit_mb on the suite, or step_limit_mb \
                 under [memory] in this machine's resources.toml)",
            );
        }
        t
    }
}

/// Whether `text` tells of a step that a memory stop ended.
pub fn is_stop(text: &str) -> bool {
    is_limit_stop(text) || text.contains(MACHINE_MARK)
}

/// Whether `text` tells of a step stopped at its own limit: running it again ends the same way.
pub fn is_limit_stop(text: &str) -> bool {
    text.contains(LIMIT_MARK)
}

fn gb(mb: u64) -> String {
    if mb < GB {
        format!("{mb} MB")
    } else {
        format!("{:.1} GB", mb as f64 / GB as f64)
    }
}

fn last_test_of(dir: &Path) -> Option<String> {
    const TAIL: u64 = 64 * 1024;
    let len = std::fs::metadata(dir.join("journal")).ok()?.len();
    let tail = crate::registry::read_journal(dir, len.saturating_sub(TAIL), TAIL as usize).ok()?;
    last_test(&String::from_utf8_lossy(&tail))
}

/// The last test that `output` names: a line of cargo's harness (`test a::b ...`), Gradle
/// (`Class > name STARTED`), XCTest (`Test Case '-[A b]' started.`), Swift Testing (`Test b()
/// started.`) or pytest (`path.py::name PASSED`).
pub fn last_test(output: &str) -> Option<String> {
    output
        .lines()
        .rev()
        .find_map(|l| test_in(l.trim()))
        .map(|t| t.chars().take(200).collect())
}

fn test_in(l: &str) -> Option<String> {
    const STATES: [&str; 5] = ["STARTED", "PASSED", "FAILED", "SKIPPED", "STANDARD_OUT"];
    if let Some(rest) = l.strip_prefix("test ") {
        let (name, _) = rest.split_once(" ...")?;
        return (!name.contains(' ') || name.ends_with(')')).then(|| name.to_string());
    }
    if let Some(rest) = l.strip_prefix("Test Case '") {
        return Some(rest.split_once('\'')?.0.to_string());
    }
    if let Some(at) = l.find("Test ").filter(|_| l.contains(" started.")) {
        return Some(l[at + 5..].split_once(" started.")?.0.to_string());
    }
    let (name, state) = l.rsplit_once(' ')?;
    if STATES.contains(&state) && name.contains(" > ") {
        return Some(name.to_string());
    }
    let first = l.split(' ').next()?;
    first.contains(".py::").then(|| first.to_string())
}

/// How short of memory the whole machine is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Fine,
    /// Start no new steps.
    Low,
    /// End the largest step process: minutes at most are left.
    Critical,
}

/// The level of a machine. From how much is free and how much was compressed, not from the
/// kernel's pressure level: that stayed at normal through both crashes of 2026-12-28.
///
/// macOS compresses early and harmlessly, and what it compressed may lie there for weeks, so
/// compressed memory counts only while less than a quarter of the memory is free as well: from
/// half of the machine's memory on no new step is started, and from three quarters on one ends.
pub fn level(m: &Machine) -> Level {
    let tight = m.available_mb < m.total_mb / 4;
    if m.total_mb == 0 {
        Level::Fine
    } else if m.available_mb < m.total_mb / 32 || tight && m.compressed_mb > m.total_mb / 4 * 3 {
        Level::Critical
    } else if m.available_mb < m.total_mb / 16 || tight && m.compressed_mb > m.total_mb / 2 {
        Level::Low
    } else {
        Level::Fine
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_leaves_room_for_honest_builds_and_for_the_machine() {
        for (ram, want) in [(256, 32), (128, 16), (64, 16), (32, 16), (16, 8), (512, 64)] {
            assert_eq!(default_limit_mb(ram * GB), want * GB, "{ram} GB");
        }
        // A machine whose memory cannot be read has no default.
        assert_eq!(resolve(None, None, 0), 0);
    }

    #[test]
    fn a_suite_beats_the_machine_and_cannot_ask_for_all_of_it() {
        assert_eq!(resolve(Some(500), Some(900), 256 * GB), 500);
        assert_eq!(resolve(None, Some(900), 256 * GB), 900);
        assert_eq!(resolve(None, Some(0), 256 * GB), 0, "turned off");
        assert_eq!(resolve(Some(999 * GB), None, 256 * GB), 192 * GB);
        let env = |v: &str| vec![(LIMIT_ENV.to_string(), v.to_string())];
        assert_eq!(limit_for(&env("7")), 7);
        assert_eq!(limit_for(&env("0")), 0);
    }

    fn entry(pid: u32, ppid: u32, pgid: u32) -> ProcEntry {
        ProcEntry {
            pid,
            ppid,
            pgid,
            start: "never".into(),
        }
    }

    #[test]
    fn the_largest_process_of_the_step_is_found_and_no_stranger() {
        // Pids far above any real one, so nothing here can be a process of this machine.
        const ROOT: u32 = 3_000_000_000;
        let r = Reader {
            processes: || {
                vec![
                    entry(ROOT, 1, ROOT),
                    entry(ROOT + 1, ROOT, ROOT),
                    entry(ROOT + 2, ROOT + 1, ROOT + 2),
                    entry(ROOT + 7, 1, ROOT + 7),
                ]
            },
            footprint: |pid| Some(u64::from(pid - ROOT + 1) * 100 * MB),
        };
        assert_eq!(largest(&r, ROOT, &[]), Some((ROOT + 2, 300)));
        // Recorded earlier, but its start time says that the pid is now another process.
        let reused = [entry(ROOT + 7, ROOT, ROOT + 7)];
        assert_eq!(largest(&r, ROOT, &reused), Some((ROOT + 2, 300)));
        assert_eq!(largest(&r, ROOT + 50, &[]), None);
        // One byte over 1 MB is over a 1 MB limit: a small shell is between 1 and 2 MB.
        let r = Reader {
            footprint: |_| Some(MB + 1),
            ..r
        };
        assert_eq!(largest(&r, ROOT, &[]), Some((ROOT, 2)));
    }

    fn stop(why: Why) -> Stop {
        Stop {
            why,
            pid: 42,
            program: "/opt/jdk/bin/java".into(),
            used_mb: 33 * GB + 512,
            last_test: Some("PictureTest > every pixel".into()),
            whole_step: true,
            at_ms: 7,
        }
    }

    #[test]
    fn a_stop_is_read_back_and_says_which_program_how_much_and_which_test() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(Stop::read(d.path()), None);
        let own = stop(Why::Limit { limit_mb: 32 * GB });
        own.write(d.path()).unwrap();
        assert_eq!(Stop::read(d.path()), Some(own.clone()));
        let t = own.text();
        assert!(
            t.starts_with(
                "stopped at the memory limit: java (pid 42) used 33.5 GB and one process may \
                 use 32.0 GB; last test in its output: PictureTest > every pixel"
            ),
            "{t}"
        );
        assert!(is_stop(&t) && is_limit_stop(&t));

        let mut all = stop(Why::Machine {
            free_mb: 900,
            compressed_mb: 200 * GB,
        });
        all.last_test = None;
        all.whole_step = false;
        all.write(d.path()).unwrap();
        assert_eq!(Stop::read(d.path()), Some(all.clone()));
        assert_eq!(Stop::of_step(d.path()), None, "the session went on");
        let t = all.text();
        assert!(t.contains("(900 MB free, 200.0 GB compressed)"), "{t}");
        assert!(is_stop(&t) && !is_limit_stop(&t));
        assert!(!is_stop("the machine lost its network"));
    }

    #[test]
    fn the_last_test_is_found_in_each_tools_output() {
        for (line, want) in [
            ("test a::b ... ok", "a::b"),
            (
                "test src/lib.rs - f (line 3) ... ok",
                "src/lib.rs - f (line 3)",
            ),
            (
                "PictureTest > every pixel STARTED",
                "PictureTest > every pixel",
            ),
            ("Test Case '-[A b]' started.", "-[A b]"),
            ("◇ Test draws() started.", "draws()"),
            ("tests/x.py::test_y PASSED [ 3%]", "tests/x.py::test_y"),
        ] {
            let out = format!("test first ... ok\n{line}\nsome other output\n");
            assert_eq!(last_test(&out).as_deref(), Some(want), "{line}");
        }
        assert_eq!(last_test("Compiling x\ntest result: ok. 3 passed\n"), None);
    }

    #[test]
    fn the_level_reads_free_and_compressed_memory() {
        let m = |available_gb: u64, compressed_gb: u64| {
            level(&Machine {
                total_mb: 256 * GB,
                available_mb: available_gb * GB,
                compressed_mb: compressed_gb * GB,
            })
        };
        assert_eq!(m(100, 0), Level::Fine);
        assert_eq!(m(40, 100), Level::Fine, "macOS compresses early");
        assert_eq!(
            m(100, 300),
            Level::Fine,
            "compressed long ago, and room again"
        );
        assert_eq!(m(15, 0), Level::Low);
        assert_eq!(m(40, 130), Level::Low);
        assert_eq!(m(7, 0), Level::Critical);
        // What the Mac held shortly before it crashed.
        assert_eq!(m(20, 491), Level::Critical);
        assert_eq!(level(&Machine::default()), Level::Fine);
    }
}
