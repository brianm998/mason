// SPDX-License-Identifier: GPL-3.0-or-later

//! Build only the cargo test targets that held a batch's failing tests.
//!
//! A bisect runs a few named tests, but `cargo test --workspace` builds and starts every test
//! executable to do it. Cargo says which target each red came from
//! (`error: test failed, to rerun pass `-p a --test b``), so the runs the batch already made tell
//! the next one what to build. This only ever narrows a rerun of named tests, which nothing lands
//! on alone; when any test's target is unknown, the suite is left as it is.

use mason_testing::Suite;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const RERUN_HINT: &str = "error: test failed, to rerun pass `";

/// Cargo's target selectors, each once: a repeated `--lib` is refused by cargo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Targets {
    packages: BTreeSet<String>,
    tests: BTreeSet<String>,
    bins: BTreeSet<String>,
    lib: bool,
}

impl Targets {
    /// Add the selectors of one hint (`-p a --test b`). `false` for a hint this does not
    /// understand, such as a doc test (`--doc` cannot be built without running).
    fn add(&mut self, hint: &str) -> bool {
        let mut words = hint.split_whitespace();
        let mut selects = false;
        while let Some(w) = words.next() {
            if w == "--lib" {
                self.lib = true;
                selects = true;
                continue;
            }
            let set = match w {
                "-p" => &mut self.packages,
                "--test" => &mut self.tests,
                "--bin" => &mut self.bins,
                _ => return false,
            };
            let Some(v) = words.next().filter(|v| plain(v)) else {
                return false;
            };
            set.insert(v.to_string());
            selects |= w != "-p";
        }
        selects
    }

    fn flags(&self) -> String {
        let mut out = vec![];
        for (flag, set) in [
            ("-p", &self.packages),
            ("--test", &self.tests),
            ("--bin", &self.bins),
        ] {
            out.extend(set.iter().map(|v| format!("{flag} {v}")));
        }
        if self.lib {
            out.push("--lib".into());
        }
        out.join(" ")
    }
}

/// A package or target name that needs no quoting.
fn plain(v: &str) -> bool {
    !v.starts_with('-')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// For each failed test in cargo's `output`, the hints of the targets it failed in. A test's
/// own output (after `failures:`) is not read for names: it may print result lines of its own.
fn failed_in(output: &str, found: &mut BTreeMap<String, BTreeSet<String>>) {
    let mut pending: Vec<&str> = vec![];
    let mut listing = true;
    for line in output.lines() {
        if line.trim_start().starts_with("Running ") {
            pending.clear();
            listing = true;
        } else if line == "failures:" {
            listing = false;
        } else if let Some(hint) = line
            .strip_prefix(RERUN_HINT)
            .and_then(|r| r.strip_suffix('`'))
        {
            for name in pending.drain(..) {
                found
                    .entry(name.to_string())
                    .or_default()
                    .insert(hint.to_string());
            }
            listing = true;
        } else if listing {
            if let Some((name, end)) = line
                .strip_prefix("test ")
                .and_then(|r| r.rsplit_once(" ... "))
            {
                if end.split_whitespace().next() == Some("FAILED") {
                    pending.push(name);
                }
            }
        }
    }
}

/// `command` (one `cargo test`, nothing chained to it) with `flags` among cargo's arguments:
/// before the `--` that starts the test binary's, else at the end. `None` when it is not such a
/// command, or already selects targets.
fn with_flags(command: &str, flags: &str) -> Option<String> {
    let (cargo, binary) = match command.split_once(" -- ") {
        Some((c, b)) => (c, Some(b)),
        None => (command, None),
    };
    let chained = ["&&", "||", ";", "|", "\n"]
        .iter()
        .any(|s| cargo.contains(s));
    let selects = cargo
        .split_whitespace()
        .any(|w| ["--lib", "--test", "--tests", "--bin", "--bins", "--doc"].contains(&w));
    if chained || selects || !cargo.contains("cargo test") {
        return None;
    }
    Some(match binary {
        Some(b) => format!("{cargo} {flags} -- {b}"),
        None => format!("{cargo} {flags}"),
    })
}

/// `suite` with its `build` and `rerun` narrowed to the targets that `tests` failed in, as
/// the suite's logs in `log_dir` name them; with the flags used. `None` to run it as it is.
pub(crate) fn narrowed(suite: &Suite, log_dir: &Path, tests: &[String]) -> Option<(Suite, String)> {
    let rerun = suite.rerun.as_deref().filter(|r| r.contains(" -- "))?;
    let ending = format!("-{}.log", suite.name);
    let mut found = BTreeMap::new();
    for e in std::fs::read_dir(log_dir).ok()?.flatten() {
        if e.file_name().to_string_lossy().ends_with(&ending) {
            if let Ok(bytes) = std::fs::read(e.path()) {
                failed_in(&String::from_utf8_lossy(&bytes), &mut found);
            }
        }
    }
    let mut targets = Targets::default();
    for t in tests {
        for hint in found.get(t)? {
            if !targets.add(hint) {
                return None;
            }
        }
    }
    if targets == Targets::default() {
        return None;
    }
    let flags = targets.flags();
    let mut s = suite.clone();
    s.rerun = Some(with_flags(rerun, &flags)?);
    if let Some(b) = &suite.build {
        s.build = Some(with_flags(b, &flags)?);
    }
    Some((s, flags))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_testing::ParserKind;

    const LOG: &str = "     Running tests/it/main.rs (target/debug/deps/it-1)
test testing::twice ... FAILED <61.2s>
test testing::once ... ok <0.1s>

failures:

---- testing::twice stdout ----
test printed::by_the_test ... FAILED

failures:
    testing::twice

test result: FAILED. 1 passed; 1 failed

error: test failed, to rerun pass `-p mason-daemon --test it`
     Running unittests src/lib.rs (target/debug/deps/mason_scheduler-2)
test order::first ... FAILED

test result: FAILED. 0 passed; 1 failed

error: test failed, to rerun pass `-p mason-scheduler --lib`
     Running tests/quiet.rs (target/debug/deps/quiet-3)
test quiet::unnamed ... FAILED
";

    fn suite() -> Suite {
        let mut s = Suite::new("cargo-workspace", "cargo test", ParserKind::Regex);
        s.build = Some("cargo test --workspace --target-dir $(basename \"$PWD\") --no-run".into());
        s.rerun = Some("cargo test --workspace -- --exact {tests}".into());
        s
    }

    fn logs(name: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(name), LOG).unwrap();
        d
    }

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_rerun_builds_only_the_targets_its_tests_failed_in() {
        let d = logs("b1-r1-0-u-cargo-workspace.log");
        let (s, flags) = narrowed(&suite(), d.path(), &names(&["testing::twice"])).unwrap();
        assert_eq!(flags, "-p mason-daemon --test it");
        assert_eq!(
            s.rerun.unwrap(),
            "cargo test --workspace -p mason-daemon --test it -- --exact {tests}"
        );
        assert_eq!(
            s.build.unwrap(),
            "cargo test --workspace --target-dir $(basename \"$PWD\") --no-run -p mason-daemon --test it"
        );
        let both = names(&["testing::twice", "order::first"]);
        let (_, flags) = narrowed(&suite(), d.path(), &both).unwrap();
        assert_eq!(flags, "-p mason-daemon -p mason-scheduler --test it --lib");
    }

    #[test]
    fn a_test_with_no_known_target_leaves_the_suite_whole() {
        let d = logs("b1-r1-0-u-cargo-workspace.log");
        // No hint follows it; one a test printed itself; one never seen.
        for unknown in ["quiet::unnamed", "printed::by_the_test", "never::ran"] {
            let t = names(&["testing::twice", unknown]);
            assert!(narrowed(&suite(), d.path(), &t).is_none(), "{unknown}");
        }
        // Another suite's log is not this suite's.
        let other = logs("b1-r1-0-u-exit-scripts.log");
        assert!(narrowed(&suite(), other.path(), &names(&["testing::twice"])).is_none());
    }

    #[test]
    fn only_a_single_cargo_test_command_is_narrowed() {
        for command in [
            "sh rerun.sh",
            "cargo test --lib",
            "cd x && cargo test",
            "cargo test; echo done",
        ] {
            assert_eq!(with_flags(command, "--test it"), None, "{command}");
        }
        let mut t = Targets::default();
        assert!(!t.add("-p a --doc"));
        assert!(!t.add("-p a"));
        assert!(!t.add("-p a --test $(x)"));
    }
}
