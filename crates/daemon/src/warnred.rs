// SPDX-License-Identifier: GPL-3.0-or-later

//! A red of only `warn` group tests is a warning (`docs/test-groups.md`): the checks that the
//! output shows every failure as a named test, and how a CI job's log is judged.

use crate::daemon::Daemon;
use mason_definition::Definition;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

/// What every note of such a warning says first.
pub(crate) const WARNING: &str = "warning: long tests failed: ";

pub(crate) fn note<S: AsRef<str>>(names: &[S]) -> String {
    let names: Vec<&str> = names.iter().map(AsRef::as_ref).collect();
    format!("{WARNING}{}", names.join(", "))
}

/// The number before `word` on a libtest summary line (`... 2 failed; ...`).
fn count_before(line: &str, word: &str) -> Option<usize> {
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .windows(2)
        .find(|w| w[1].trim_end_matches([';', ':']) == word)
        .and_then(|w| w[0].parse().ok())
}

/// `running 3 tests`: a test binary's first line.
fn starts_a_binary(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    words.windows(3).last().is_some_and(|w| {
        w[0] == "running" && w[1].parse::<u32>().is_ok() && matches!(w[2], "test" | "tests")
    })
}

/// Whether nothing in `output` says it failed in a way other than a named test: a build error,
/// a test binary that crashed or was killed, or a shard that stopped early.
pub(crate) fn only_named_failures(output: &str) -> bool {
    let (mut started, mut ended, mut failed, mut reruns) = (0, 0, 0, 0);
    for line in output.lines() {
        if line.contains("could not compile")
            || line.contains("process didn't exit successfully")
            || line.contains("test-shard: stopped at a red")
        {
            return false;
        }
        if line.contains(" failed, to rerun pass ") {
            reruns += 1;
            // test-shard says how each executable ended; 101 is libtest's own red.
            if let Some((_, status)) = line.split_once("(exit status ") {
                if !status.starts_with("101)") {
                    return false;
                }
            }
        }
        if starts_a_binary(line) {
            started += 1;
        }
        if line.contains("test result:") {
            ended += 1;
            if line.contains("test result: FAILED") {
                failed += 1;
            }
        }
    }
    started <= ended && reruns <= failed
}

/// The tests a CI job's log names as failed, when those are all that went wrong in it and it
/// ran every test target. `None` for anything else, a truncated or early-stopped log included.
pub(crate) fn ci_log_names(log: &str) -> Option<Vec<String>> {
    let items = mason_core::full_causes::failing_items(log);
    if items.is_empty() || items.iter().any(|i| i.script) || !only_named_failures(log) {
        return None;
    }
    let results: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("test result: FAILED"))
        .collect();
    // Every failure the summaries count is named here: a log cut at its head has fewer.
    let counted: usize = results
        .iter()
        .map(|l| count_before(l, "failed"))
        .sum::<Option<usize>>()?;
    if counted != items.len() {
        return None;
    }
    // cargo without --no-fail-fast stops at the first red target: the rest never ran.
    let cargo = log.lines().any(|l| l.contains("error: test failed, to rerun pass "));
    let shard = log.lines().any(|l| l.contains("test-shard: shard "));
    if cargo && !shard {
        let ended = log.lines().find_map(|l| {
            let (_, rest) = l.split_once("error: ")?;
            let mut words = rest.split_whitespace();
            let n: usize = words.next()?.parse().ok()?;
            matches!(words.next()?, "target" | "targets").then_some(n)?;
            words.next()?.starts_with("failed").then_some(n)
        });
        if ended != Some(results.len()) {
            return None;
        }
    }
    Some(items.into_iter().map(|i| i.name).collect())
}

/// Whether `job` is one of the CI jobs that prove the suite with these globs.
fn covers(globs: &[String], job: &str) -> bool {
    let short = job.split_once('/').map_or(job, |x| x.1).trim();
    globs
        .iter()
        .any(|g| crate::protect::glob(g, short) || crate::protect::glob(g, job))
}

/// Whether a red of `names` in CI job `job` is a warning: a suite that job proves records them
/// all in `warn` groups.
pub(crate) fn ci_names_warned(
    d: &Daemon,
    project: &str,
    def: &Definition,
    job: &str,
    names: &[String],
) -> bool {
    def.testing
        .suites
        .iter()
        .filter(|s| covers(&s.ci_jobs, job))
        .any(|s| crate::test_groups::all_warn(d, project, &s.name, names))
}

/// The tests of a failed CI job that is only a warning; `None` when it is a red.
pub(crate) fn ci_job_warned(
    d: &Daemon,
    project: &str,
    def: &Definition,
    job: &str,
    log: &str,
) -> Option<Vec<String>> {
    let names = ci_log_names(log)?;
    ci_names_warned(d, project, def, job, &names).then_some(names)
}

type Read = HashMap<(std::path::PathBuf, u64), Option<Vec<String>>>;

/// What the logs of finished jobs named, so that a standing red is not fetched at every poll.
static READ: Mutex<Option<Read>> = Mutex::new(None);

/// [`ci_job_warned`] for a finished job by id, fetching its log only the first time.
pub(crate) fn ci_job_warned_once(
    d: &Daemon,
    project: &str,
    def: &Definition,
    (job, name): (u64, &str),
    log: &dyn Fn() -> Option<String>,
) -> Option<Vec<String>> {
    let key = (d.cfg.data_dir.clone(), job);
    let known = READ
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .get(&key)
        .cloned();
    let names = match known {
        Some(n) => n,
        None => {
            let names = ci_log_names(&log()?);
            let mut g = READ.lock().unwrap_or_else(|e| e.into_inner());
            let map = g.get_or_insert_with(HashMap::new);
            if map.len() >= 512 {
                map.clear();
            }
            map.insert(key, names.clone());
            names
        }
    }?;
    ci_names_warned(d, project, def, name, &names).then_some(names)
}

/// The suites and tests a run over a tree ended as warnings.
pub(crate) fn warned_in(r: &crate::suites::OverRun) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for red in r.test_report.reds.iter().filter(|t| t.outcome == "warned") {
        out.entry(red.suite.clone()).or_default().push(red.name.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: &str = "running 2 tests\ntest slow ... FAILED\ntest ok ... ok\n\
        test result: FAILED. 1 passed; 1 failed; 0 ignored\n\
        error: test failed, to rerun pass `-p a --lib`\n";

    #[test]
    fn a_build_error_crash_or_early_stop_is_no_named_failure() {
        assert!(only_named_failures(RED));
        for more in [
            "error: could not compile `b` (lib test)",
            "  process didn't exit successfully: `x` (signal: 11, SIGSEGV)",
            "running 4 tests",
            "test-shard: stopped at a red from the first list",
            "error: test failed, to rerun pass `-p b --lib`",
        ] {
            assert!(!only_named_failures(&format!("{RED}{more}\n")), "{more}");
        }
        let timed_out = RED.replace("--lib`", "--lib` (exit status 124)");
        assert!(!only_named_failures(&timed_out));
        assert!(only_named_failures(&RED.replace("--lib`", "--lib` (exit status 101)")));
    }

    #[test]
    fn a_ci_log_must_show_that_every_target_ran_and_name_every_failure() {
        let whole = format!("{RED}error: 1 target failed:\n    `-p a --lib`\n");
        assert_eq!(ci_log_names(&whole), Some(vec!["slow".into()]));
        // Stopped at the first red target.
        assert_eq!(ci_log_names(RED), None);
        // Cut at its head: the summary counts a failure that is not named.
        assert_eq!(ci_log_names(&whole.replace("1 failed", "2 failed")), None);
        assert_eq!(ci_log_names("error: could not compile `a`\n"), None);
        assert_eq!(ci_log_names("Error: lint\n"), None);
    }
}
