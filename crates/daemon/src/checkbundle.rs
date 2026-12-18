// SPDX-License-Identifier: GPL-3.0-or-later

//! A task's quick checks share one runner (#3145).
//!
//! fmt, guards, clippy, exit-census and exit-guards each took a GitHub runner of their own and paid
//! checkout and cache restore for a median of 2.4 min of work. [`plan`] groups the quick checks of
//! one task into one bundle, which holds one runner unit; [`run_bundle`] runs the members one after
//! another on that runner and keeps each member's own result, so a red check never hides or
//! fails its neighbours. Pure: the caller supplies the command runner.

use std::collections::BTreeMap;

/// A check that is a candidate for bundling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickCheck {
    pub task: u64,
    pub suite: String,
    pub cmd: String,
    /// The suite's expected run time in seconds.
    pub est_secs: u64,
}

/// Checks expected to finish within this are quick.
pub const QUICK_SECS: u64 = 300;

/// The checks sharing one runner, in the order they were asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub task: u64,
    pub checks: Vec<QuickCheck>,
}

impl Bundle {
    /// The runner units the bundle holds: one `gha`, whatever its size.
    pub fn units(&self) -> BTreeMap<String, u32> {
        crate::remote::units_for("ubuntu-latest", 1)
    }
}

pub fn is_quick(c: &QuickCheck) -> bool {
    c.est_secs <= QUICK_SECS
}

/// One bundle per task holding all its quick checks (two or more); a lone quick check and every
/// slow check stay out, each on its own run. Returns the bundles and the checks left alone.
pub fn plan(checks: &[QuickCheck]) -> (Vec<Bundle>, Vec<QuickCheck>) {
    let mut by_task: BTreeMap<u64, Vec<QuickCheck>> = BTreeMap::new();
    let mut alone = Vec::new();
    for c in checks {
        if is_quick(c) {
            by_task.entry(c.task).or_default().push(c.clone());
        } else {
            alone.push(c.clone());
        }
    }
    let mut bundles = Vec::new();
    for (task, cs) in by_task {
        if cs.len() >= 2 {
            bundles.push(Bundle { task, checks: cs });
        } else {
            alone.extend(cs);
        }
    }
    (bundles, alone)
}

/// One member's result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberResult {
    pub suite: String,
    pub passed: bool,
    pub exit: i32,
}

/// Runs every member in order with `exec` (command to exit code). A failing member does not stop
/// the rest; each gets its own result.
pub fn run_bundle(b: &Bundle, mut exec: impl FnMut(&str) -> i32) -> Vec<MemberResult> {
    b.checks
        .iter()
        .map(|c| {
            let exit = exec(&c.cmd);
            MemberResult {
                suite: c.suite.clone(),
                passed: exit == 0,
                exit,
            }
        })
        .collect()
}

/// The one script a runner executes for a bundle: each member's command, its exit code recorded
/// under its suite name, the script itself always ending 0 so the job reports and the results
/// carry the verdicts.
pub fn script(b: &Bundle) -> String {
    let mut s = String::from("set +e\n");
    for c in &b.checks {
        s.push_str(&format!(
            "( {} )\necho \"MASON_BUNDLE_EXIT {} $?\"\n",
            c.cmd, c.suite
        ));
    }
    s.push_str("exit 0\n");
    s
}

/// Reads the per-member results back from a bundle script's output.
pub fn parse_results(output: &str) -> Vec<MemberResult> {
    output
        .lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("MASON_BUNDLE_EXIT ")?;
            let (suite, code) = rest.rsplit_once(' ')?;
            let exit: i32 = code.trim().parse().ok()?;
            Some(MemberResult {
                suite: suite.to_string(),
                passed: exit == 0,
                exit,
            })
        })
        .collect()
}
