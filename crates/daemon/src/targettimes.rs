// SPDX-License-Identifier: GPL-3.0-or-later
//! The run time of each cargo test executable, and what it says about a narrowed test step
//! (s649, decision 0642): a step whose selected targets are all short takes the `test-small`
//! lane instead of queueing for `test-suite` behind a whole run.

use std::collections::BTreeMap;

/// The key of a test executable from a `Running ... (target/debug/deps/name-hash)` line: the
/// file name without cargo's hash, `mason_daemon` or `it`. A doc-test run is `doc:<crate>`.
fn exe_key(line: &str) -> Option<String> {
    let t = line.trim();
    if let Some(rest) = t.strip_prefix("Doc-tests ") {
        return Some(format!("doc:{}", rest.trim().replace('-', "_")));
    }
    let rest = t.strip_prefix("Running ")?;
    let path = rest.rsplit_once('(')?.1.strip_suffix(')')?;
    let file = path.rsplit('/').next()?;
    let (name, hash) = file.rsplit_once('-')?;
    (!name.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| name.to_string())
}

/// `finished in 1.23s` of a `test result:` line, in milliseconds.
fn finished_ms(line: &str) -> Option<u64> {
    let t = line.trim();
    if !t.starts_with("test result:") {
        return None;
    }
    let secs = t.rsplit_once("finished in ")?.1.trim().strip_suffix('s')?;
    let v: f64 = secs.parse().ok()?;
    (v.is_finite() && v >= 0.0).then(|| (v * 1000.0).round() as u64)
}

/// One `(target, ms)` per executable a cargo log ran. Two executables with one key (a crate's
/// library and binary unit tests) are added up.
pub fn parse_log(log: &str) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = vec![];
    let mut current: Option<String> = None;
    for line in log.lines() {
        if let Some(k) = exe_key(line) {
            current = Some(k);
        } else if let Some(ms) = finished_ms(line) {
            let Some(k) = current.take() else { continue };
            match out.iter_mut().find(|(n, _)| *n == k) {
                Some(e) => e.1 += ms,
                None => out.push((k, ms)),
            }
        }
    }
    out
}

/// The number in `N <word>` of a `test result:` line (`3 passed`, `12 filtered out`).
fn result_number(line: &str, word: &str) -> u64 {
    line.split(';')
        .filter_map(|part| {
            // `test result: ok. 2 passed` holds its first figure after the verdict.
            let part = part.rsplit(". ").next().unwrap_or(part).trim();
            let (n, rest) = part.split_once(' ')?;
            (rest.trim() == word)
                .then(|| n.parse::<u64>().ok())
                .flatten()
        })
        .sum()
}

/// One `(target, tests)` per executable a cargo log ran (#2258): the tests an unfiltered run of
/// it executes, `passed + failed + filtered out` of its `test result:` line, so a filtered run
/// still says how big the whole executable is. Ignored tests are left out: the live count never
/// counts them. Two executables with one key are added up, as [`parse_log`] does.
pub fn parse_counts(log: &str) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = vec![];
    let mut current: Option<String> = None;
    for line in log.lines() {
        if let Some(k) = exe_key(line) {
            current = Some(k);
        } else if line.trim_start().starts_with("test result:") {
            let Some(k) = current.take() else { continue };
            let n = result_number(line, "passed")
                + result_number(line, "failed")
                + result_number(line, "filtered out");
            match out.iter_mut().find(|(x, _)| *x == k) {
                Some(e) => e.1 += n,
                None => out.push((k, n)),
            }
        }
    }
    out
}

/// About how many tests a narrowed run of `groups` executes (#2258): per group, the recorded
/// size of each target it selects (`counts`, from [`parse_counts`]); a group with name filters
/// (after ` -- `) counts the recorded test names (`names`) any filter matches, at most its
/// targets' size. `None` when a group selects something this cannot name or a target has no
/// recorded size: no total is better than a wrong one.
pub fn expected_tests(
    groups: &[String],
    counts: &BTreeMap<String, u64>,
    names: &[String],
) -> Option<u64> {
    if groups.is_empty() {
        return None;
    }
    let mut total = 0u64;
    for g in groups {
        let (head, filters) = match g.split_once(" -- ") {
            Some((h, f)) => (h.trim(), f),
            None => (g.strip_suffix(" --").unwrap_or(g).trim(), ""),
        };
        let size = group_keys(head)?
            .iter()
            .try_fold(0u64, |a, k| Some(a.saturating_add(*counts.get(k)?)))?;
        let filters: Vec<&str> = filters
            .split_whitespace()
            .filter(|f| !f.starts_with('-'))
            .collect();
        let n = if filters.is_empty() {
            size
        } else {
            if names.is_empty() {
                return None;
            }
            let hit = names
                .iter()
                .filter(|n| filters.iter().any(|f| n.contains(f)))
                .count() as u64;
            hit.min(size)
        };
        total = total.saturating_add(n);
    }
    Some(total)
}

/// The executable keys a group of `cargo test` arguments (`-p pkg --lib --test it`) runs, or
/// `None` when it selects something this cannot name (a whole package, `--workspace`).
fn group_keys(group: &str) -> Option<Vec<String>> {
    let mut toks = group.split_whitespace();
    let mut pkg: Option<String> = None;
    let mut keys = vec![];
    let mut kinds: Vec<&str> = vec![];
    let mut tests: Vec<String> = vec![];
    while let Some(t) = toks.next() {
        match t {
            "-p" => pkg = Some(toks.next()?.replace('-', "_")),
            "--lib" | "--bins" | "--doc" => kinds.push(t),
            "--test" => tests.push(toks.next()?.to_string()),
            "--bin" => tests.push(toks.next()?.to_string()),
            _ => return None,
        }
    }
    let pkg = pkg?;
    if kinds.is_empty() && tests.is_empty() {
        return None;
    }
    for k in kinds {
        keys.push(if k == "--doc" {
            format!("doc:{pkg}")
        } else {
            pkg.clone()
        });
    }
    keys.extend(tests);
    keys.sort();
    keys.dedup();
    Some(keys)
}

/// The summed median run time, in ms, of the targets `groups` select; `None` when any has no
/// record (it counts as heavy) or a group names something unknown.
pub fn estimate_ms(groups: &[String], medians: &BTreeMap<String, u64>) -> Option<u64> {
    let mut keys: Vec<String> = vec![];
    for g in groups {
        keys.extend(group_keys(g)?);
    }
    keys.sort();
    keys.dedup();
    if keys.is_empty() {
        return None;
    }
    keys.iter()
        .try_fold(0u64, |a, k| Some(a.saturating_add(*medians.get(k)?)))
}

/// What a narrowed run is expected to take at most, in ms: [`estimate_ms`] with each group's
/// name filter (after ` -- `) left off, as the filter only drops tests from its targets. `None`
/// when a target has no record (#1278).
pub fn upper_estimate_ms(groups: &[String], medians: &BTreeMap<String, u64>) -> Option<u64> {
    let heads: Vec<String> = groups
        .iter()
        .map(|g| g.split(" -- ").next().unwrap_or(g).trim().to_string())
        .collect();
    // A group this cannot name counts as the median target time, as long as another group
    // gives a time (#2235).
    let (known, unknown): (Vec<String>, Vec<String>) =
        heads.into_iter().partition(|g| group_keys(g).is_some());
    let base = estimate_ms(&known, medians)?;
    if unknown.is_empty() {
        return Some(base);
    }
    let mut all: Vec<u64> = medians.values().copied().collect();
    all.sort_unstable();
    let median = *all.get(all.len() / 2)?;
    Some(base.saturating_add(median.saturating_mul(unknown.len() as u64)))
}

/// A narrowed run expected to take longer than this is split across runners (#1278).
pub const LONG_RUN_MS: u64 = 15 * 60 * 1000;

/// The estimate, if the narrowed run is under `small_run_s` seconds (0: never small).
pub fn small_estimate_ms(
    groups: &[String],
    medians: &BTreeMap<String, u64>,
    small_run_s: u64,
) -> Option<u64> {
    let ms = estimate_ms(groups, medians)?;
    (small_run_s > 0 && ms < small_run_s.saturating_mul(1000)).then_some(ms)
}

/// The wait text's prefix for a small run.
pub fn label(ms: u64) -> String {
    format!("small run, est. {} s", (ms + 500) / 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_upper_estimate_ignores_name_filters() {
        let m: BTreeMap<String, u64> = [("a".to_string(), 600_000), ("b".to_string(), 300_000)]
            .into_iter()
            .collect();
        let g = vec![
            "-p a --lib -- some::mod".to_string(),
            "-p b --lib".to_string(),
        ];
        assert_eq!(upper_estimate_ms(&g, &m), Some(900_000));
        assert_eq!(estimate_ms(&g, &m), None);
        assert_eq!(upper_estimate_ms(&["-p c --lib".to_string()], &m), None);
    }

    #[test]
    fn a_bin_group_takes_the_binary_median() {
        let m = med(&[
            ("masond", 700_000),
            ("mason_daemon", 100_000),
            ("it", 50_000),
        ]);
        let g = vec!["-p mason-daemon --bin masond -- a b".to_string()];
        assert_eq!(upper_estimate_ms(&g, &m), Some(700_000));
        let g = vec![
            "-p mason-daemon --bin masond -- a".to_string(),
            "-p mason-daemon --lib".to_string(),
            "-p mason-daemon --test it".to_string(),
        ];
        assert_eq!(upper_estimate_ms(&g, &m), Some(850_000));
    }

    #[test]
    fn one_unknown_group_counts_as_the_median_target() {
        let m = med(&[("a", 100_000), ("b", 300_000), ("c", 200_000)]);
        let g = vec!["-p a --lib".to_string(), "--workspace".to_string()];
        assert_eq!(upper_estimate_ms(&g, &m), Some(300_000));
        assert_eq!(upper_estimate_ms(&["--workspace".to_string()], &m), None);
    }

    const LOG: &str = "\
   Compiling mason-core v0.1.0
    Finished `test` profile [unoptimized + debuginfo] target(s) in 3.2s
     Running unittests src/lib.rs (target/debug/deps/mason_core-0123abcd4567ef89)

running 2 tests
test a ... ok <0.001s>
test b ... ok <0.002s>

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s

     Running tests/it/main.rs (target/debug/deps/it-89abcdef01234567)

running 1 test
test c ... ok <1.0s>

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 536.50s

   Doc-tests mason-core

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
";

    fn med(items: &[(&str, u64)]) -> BTreeMap<String, u64> {
        items.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn one_entry_per_running_executable() {
        assert_eq!(
            parse_log(LOG),
            vec![
                ("mason_core".to_string(), 20),
                ("it".to_string(), 536_500),
                ("doc:mason_core".to_string(), 0),
            ]
        );
    }

    #[test]
    fn short_selected_targets_are_small() {
        let m = med(&[("mason_core", 20_000), ("other", 30_000), ("it", 536_000)]);
        let g = vec![
            "-p mason-core --lib".to_string(),
            "-p x --test other".to_string(),
        ];
        assert_eq!(small_estimate_ms(&g, &m, 180), Some(50_000));
        assert_eq!(label(70_000), "small run, est. 70 s");
    }

    #[test]
    fn a_long_unrecorded_or_off_selection_is_not_small() {
        let m = med(&[("mason_core", 20_000), ("it", 536_000)]);
        let long = vec![
            "-p mason-core --lib".to_string(),
            "-p d --test it".to_string(),
        ];
        assert_eq!(small_estimate_ms(&long, &m, 180), None);
        let unknown = vec![
            "-p mason-core --lib".to_string(),
            "-p d --test new".to_string(),
        ];
        assert_eq!(small_estimate_ms(&unknown, &m, 180), None);
        let pkgs = vec!["-p mason-core".to_string()];
        assert_eq!(small_estimate_ms(&pkgs, &m, 180), None);
        let ok = vec!["-p mason-core --lib".to_string()];
        assert_eq!(small_estimate_ms(&ok, &m, 0), None);
        assert_eq!(small_estimate_ms(&[], &m, 180), None);
    }

    #[test]
    fn counts_per_executable_include_what_a_filter_left_out() {
        let log = format!(
            "{LOG}     Running tests/x.rs (target/debug/deps/x-0123456789abcdef)\n\
             test result: FAILED. 3 passed; 1 failed; 2 ignored; 0 measured; 40 filtered out; finished in 0.10s\n"
        );
        assert_eq!(
            parse_counts(&log),
            vec![
                ("mason_core".to_string(), 2),
                ("it".to_string(), 1),
                ("doc:mason_core".to_string(), 0),
                ("x".to_string(), 44),
            ]
        );
    }

    #[test]
    fn a_narrowed_selection_is_sized_from_recorded_targets_and_names() {
        let counts = med(&[("mason_core", 300), ("it", 900), ("x", 44)]);
        let names: Vec<String> = ["landing::a", "landing::b", "views::c"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let g = vec![
            "-p mason-core --lib".to_string(),
            "-p d --test it -- landing::".to_string(),
        ];
        assert_eq!(expected_tests(&g, &counts, &names), Some(302));
        // A target with no recorded size, or a whole package: no total.
        assert_eq!(
            expected_tests(&["-p d --test new".to_string()], &counts, &names),
            None
        );
        assert_eq!(
            expected_tests(&["-p mason-core".to_string()], &counts, &names),
            None
        );
        assert_eq!(expected_tests(&[], &counts, &names), None);
        // A filter with no recorded names says nothing.
        assert_eq!(
            expected_tests(&["-p x --test x -- a::".to_string()], &counts, &[]),
            None
        );
    }
}
