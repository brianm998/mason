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
            .and_then(|r| r.split_once('`'))
            .filter(|(_, after)| after.is_empty() || after.starts_with(' '))
            .map(|(hint, _)| hint)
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

/// The targets of the suite's logs in `log_dir` that `tests` failed in. `None` when any test's
/// target is unknown or not one this can build, or when no target is named.
fn targets_of(suite: &Suite, log_dir: &Path, tests: &[String]) -> Option<Targets> {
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
    (targets != Targets::default()).then_some(targets)
}

/// `suite` with its `build` and `rerun` narrowed to the targets that `tests` failed in, as
/// the suite's logs in `log_dir` name them; with the flags used. `None` to run it as it is.
pub(crate) fn narrowed(suite: &Suite, log_dir: &Path, tests: &[String]) -> Option<(Suite, String)> {
    let rerun = suite.rerun.as_deref().filter(|r| r.contains(" -- "))?;
    let targets = targets_of(suite, log_dir, tests)?;
    let flags = targets.flags();
    let mut s = suite.clone();
    s.rerun = Some(with_flags(rerun, &flags)?);
    if let Some(b) = &suite.build {
        s.build = Some(with_flags(b, &flags)?);
    }
    Some((s, flags))
}

/// `command` narrowed to `targets`: the flags go in as for [`with_flags`], and a `--workspace`
/// goes out when they name packages, which it would otherwise widen to the whole workspace
/// (decision 2062). `--exclude` needs `--workspace`, so a command with one is left alone.
fn with_targets(command: &str, targets: &Targets) -> Option<String> {
    let mut out = with_flags(command, &targets.flags())?;
    if targets.packages.is_empty() {
        return Some(out);
    }
    let cut = out.find(" -- ").unwrap_or(out.len());
    let (cargo, rest) = out.split_at(cut);
    if cargo.split_whitespace().any(|w| w.starts_with("--exclude")) {
        return None;
    }
    let cargo: Vec<&str> = cargo
        .split(' ')
        .filter(|w| *w != "--workspace" && *w != "--all")
        .collect();
    out = format!("{}{rest}", cargo.join(" "));
    Some(out)
}

/// `suite` with its `command` (and `build`) narrowed to the test binaries that `tests` failed in,
/// as the suite's logs in `log_dir` name them, each binary run with all its tests (#2875); with
/// the flags used. The `rerun` template is left alone, and the suite runs as one: its shards
/// are for the whole `command`. Pass the suite with `{project_test}` written in.
///
/// `None` for anything this cannot do exactly: a test whose binary the logs do not name, a doc
/// test, a suite with no plain `cargo test` command, or one that selects targets already.
pub(crate) fn binaries_of(
    suite: &Suite,
    log_dir: &Path,
    tests: &[String],
) -> Option<(Suite, String)> {
    if tests.is_empty() {
        return None;
    }
    let targets = targets_of(suite, log_dir, tests)?;
    let flags = targets.flags();
    let mut s = suite.clone();
    s.command = with_targets(&suite.command, &targets)?;
    if let Some(b) = &suite.build {
        s.build = Some(with_targets(b, &targets)?);
    }
    s.shards = 0;
    s.shard_command = None;
    s.dev_shard_command = None;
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

    fn plain_suite() -> Suite {
        let mut s = Suite::new(
            "cargo-workspace",
            "RUSTDOC=\"$PWD/r.sh\" cargo test --locked --workspace --config 'a.b=1' -- -Z unstable-options --report-time",
            ParserKind::Regex,
        );
        s.build = Some("cargo test --locked --workspace --no-run".into());
        s.rerun = Some("cargo test --workspace -- --exact {tests}".into());
        s.shards = 8;
        s.shard_command = Some("python3 -I shard.py -- cargo test --workspace".into());
        s
    }

    #[test]
    fn the_binaries_that_held_the_failing_tests_are_all_that_rerun() {
        let d = logs("b1-r1-0-u-cargo-workspace.log");
        let (s, flags) =
            binaries_of(&plain_suite(), d.path(), &names(&["testing::twice"])).unwrap();
        assert_eq!(flags, "-p mason-daemon --test it");
        assert_eq!(
            s.command,
            "RUSTDOC=\"$PWD/r.sh\" cargo test --locked --config 'a.b=1' -p mason-daemon --test it -- -Z unstable-options --report-time"
        );
        assert_eq!(
            s.build.unwrap(),
            "cargo test --locked --no-run -p mason-daemon --test it"
        );
        // The other binary's hint is left out: its test passed.
        assert!(!s.command.contains("mason-scheduler"));
        // The rerun template is the suite's own, and one runner runs it.
        assert_eq!(s.rerun, plain_suite().rerun);
        assert_eq!((s.shards, s.shard_command), (0, None));
    }

    #[test]
    fn a_hint_with_a_suffix_names_its_binary_too() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("b1-r1-0-u-cargo-workspace.log"),
            "     Running tests/it/main.rs (x)\ntest a::b ... FAILED <0.1s>\n\nerror: test failed, to rerun pass `-p mason-daemon --test it` (exit status 101)\n",
        )
        .unwrap();
        let (_, flags) = binaries_of(&plain_suite(), d.path(), &names(&["a::b"])).unwrap();
        assert_eq!(flags, "-p mason-daemon --test it");
    }

    #[test]
    fn what_cannot_be_narrowed_exactly_runs_whole() {
        let d = logs("b1-r1-0-u-cargo-workspace.log");
        let t = names(&["testing::twice"]);
        // An unknown test, and one with no hint.
        for unknown in ["never::ran", "quiet::unnamed"] {
            assert!(binaries_of(&plain_suite(), d.path(), &names(&[unknown])).is_none());
        }
        assert!(binaries_of(&plain_suite(), d.path(), &[]).is_none());
        // A suite that selects targets already, is chained, or is not cargo.
        for command in [
            "cargo test --workspace --lib",
            "cargo test -p a --test b",
            "cd x && cargo test --workspace",
            "sh run.sh",
        ] {
            let mut s = plain_suite();
            s.command = command.into();
            assert!(binaries_of(&s, d.path(), &t).is_none(), "{command}");
        }
        // A build that cannot be narrowed leaves the suite whole too.
        let mut s = plain_suite();
        s.build = Some("sh build.sh".into());
        assert!(binaries_of(&s, d.path(), &t).is_none());
        // `--exclude` needs the `--workspace` the packages replace.
        let mut s = plain_suite();
        s.command = "cargo test --workspace --exclude x".into();
        assert!(binaries_of(&s, d.path(), &t).is_none());
        // A doc test hint.
        let doc = tempfile::tempdir().unwrap();
        std::fs::write(
            doc.path().join("b1-r1-0-u-cargo-workspace.log"),
            "test src/a.rs - a (line 3) ... FAILED\n\nerror: test failed, to rerun pass `-p a --doc`\n",
        )
        .unwrap();
        assert!(binaries_of(
            &plain_suite(),
            doc.path(),
            &names(&["src/a.rs - a (line 3)"])
        )
        .is_none());
    }

    #[test]
    fn a_package_less_hint_keeps_the_workspace_flag() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("b1-r1-0-u-cargo-workspace.log"),
            "test a::b ... FAILED\n\nerror: test failed, to rerun pass `--lib`\n",
        )
        .unwrap();
        let (s, _) = binaries_of(&plain_suite(), d.path(), &names(&["a::b"])).unwrap();
        assert!(
            s.command.contains("--workspace") && s.command.contains(" --lib -- "),
            "{}",
            s.command
        );
    }
}
