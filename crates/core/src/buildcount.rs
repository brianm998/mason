// SPDX-License-Identifier: GPL-3.0-or-later

//! Counting a build from its output (pure). Cargo prints one `Compiling <crate>` line per unit,
//! `swift build` prints `[12/48] Compiling …` (a real total), gradle prints
//! `> Task :app:compileKotlin` for each task it runs. For display only: no verdict comes of it.

/// The sub-count of a develop check's build. One name, reused by every check, so the record
/// holds the build of the check in hand only.
pub const CHECK_SUB: &str = "build of check";

/// Is this sub-count a build's? A build is counted beside a step's own figure, never in it.
pub fn is_build_sub(name: &str) -> bool {
    name == CHECK_SUB || name.ends_with(" build")
}

/// The sub-count name of a suite's build.
pub fn suite_sub(suite: &str) -> String {
    format!("{suite} build")
}

/// Where a suite's typical build size is kept in `step_history`.
pub fn history_key(suite: &str) -> String {
    format!("{suite} / build units")
}

/// What one line of build output says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildLine {
    /// "crates", "files" or "tasks".
    pub unit: &'static str,
    /// `[n/m]` of a swift line: the tool's own count and total.
    pub of: Option<(u32, u32)>,
}

/// `s` without ANSI colour escapes.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.peek() == Some(&'[') {
                it.next();
                for n in it.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `[12/48] rest` of `swift build`: the counts and what follows.
pub fn swift_line(line: &str) -> Option<(u32, u32, &str)> {
    let rest = line.strip_prefix('[')?;
    let (counts, after) = rest.split_once(']')?;
    let (a, b) = counts.split_once('/')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?, after))
}

/// Read one line of build output; `None` for a line that is not one more unit built.
pub fn parse_build_line(line: &str) -> Option<BuildLine> {
    let line = plain(line);
    let t = line.trim();
    if let Some((n, m, after)) = swift_line(t) {
        return after
            .trim_start()
            .starts_with("Compiling")
            .then_some(BuildLine {
                unit: "files",
                of: Some((n, m)),
            });
    }
    if let Some(rest) = t.strip_prefix("Compiling ") {
        return (!rest.trim().is_empty()).then_some(BuildLine {
            unit: "crates",
            of: None,
        });
    }
    if let Some(rest) = t.strip_prefix("> Task ") {
        let mut words = rest.split_whitespace();
        let task = words.next()?;
        let name = task.rsplit(':').next().unwrap_or(task);
        let ran = !matches!(
            words.next(),
            Some("UP-TO-DATE" | "FROM-CACHE" | "NO-SOURCE" | "SKIPPED")
        );
        return (ran && name.starts_with("compile")).then_some(BuildLine {
            unit: "tasks",
            of: None,
        });
    }
    None
}

/// A build's running count, fed bytes as they arrive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildCount {
    partial: Vec<u8>,
    pub unit: &'static str,
    pub done: u64,
    /// The tool's own total (swift), when it gave one.
    pub total: Option<u64>,
}

impl BuildCount {
    /// Take more output; true when the count or the total moved.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        self.partial.extend_from_slice(bytes);
        let mut moved = false;
        while let Some(i) = self.partial.iter().position(|b| *b == b'\n') {
            let raw: Vec<u8> = self.partial.drain(..=i).collect();
            let Some(l) = parse_build_line(&String::from_utf8_lossy(&raw)) else {
                continue;
            };
            if !self.unit.is_empty() && self.unit != l.unit {
                continue;
            }
            self.unit = l.unit;
            match l.of {
                Some((n, m)) => {
                    let (n, m) = (u64::from(n), u64::from(m));
                    if n > self.done || Some(m) != self.total {
                        self.done = self.done.max(n);
                        self.total = Some(m);
                        moved = true;
                    }
                }
                None => {
                    self.done += 1;
                    moved = true;
                }
            }
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO: &str = "\
   Compiling libc v0.2.150
   Compiling serde v1.0.190
\u{1b}[1m\u{1b}[32m   Compiling\u{1b}[0m mason-core v0.1.0 (/w/crates/core)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 41.20s
     Running unittests src/lib.rs (target/debug/deps/mason_core-0123abcd)
";
    const SWIFT: &str = "\
[1/48] Compiling MonitorCore Model.swift
[2/48] Compiling MonitorCore Store.swift
[47/48] Linking Monitor
Build complete! (12.3s)
";
    const GRADLE: &str = "\
> Task :app:preBuild UP-TO-DATE
> Task :app:compileDebugKotlin
> Task :core:compileDebugJavaWithJavac FROM-CACHE
> Task :core:compileDebugKotlin
> Task :app:testClasses
";

    #[test]
    fn cargo_lines_count_one_crate_each() {
        let mut c = BuildCount::default();
        assert!(c.feed(CARGO.as_bytes()));
        assert_eq!((c.unit, c.done, c.total), ("crates", 3, None));
    }

    #[test]
    fn swift_lines_give_a_real_total() {
        let mut c = BuildCount::default();
        c.feed(SWIFT.as_bytes());
        assert_eq!((c.unit, c.done, c.total), ("files", 2, Some(48)));
    }

    #[test]
    fn gradle_counts_only_compile_tasks_that_ran() {
        let mut c = BuildCount::default();
        c.feed(GRADLE.as_bytes());
        assert_eq!((c.unit, c.done, c.total), ("tasks", 2, None));
    }

    #[test]
    fn a_line_split_across_feeds_counts_once() {
        let mut c = BuildCount::default();
        assert!(!c.feed(b"   Compil"));
        assert!(c.feed(b"ing foo v1.0.0\n"));
        assert_eq!(c.done, 1);
    }

    #[test]
    fn a_cached_build_counts_nothing() {
        let mut c = BuildCount::default();
        assert!(!c.feed(b"    Finished `test` profile in 0.2s\n"));
        assert_eq!(c.done, 0);
    }

    #[test]
    fn swift_line_reads_counts_for_any_step() {
        assert_eq!(swift_line("[3/9] Linking X"), Some((3, 9, " Linking X")));
        assert_eq!(swift_line("Compiling x"), None);
    }

    #[test]
    fn build_subs_are_told_apart() {
        assert!(is_build_sub(CHECK_SUB));
        assert!(is_build_sub(&suite_sub("cargo")));
        assert!(!is_build_sub("cargo"));
        assert_eq!(history_key("cargo"), "cargo / build units");
    }
}
