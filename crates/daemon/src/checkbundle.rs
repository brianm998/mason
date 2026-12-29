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
            "( {} )\nrc=$?\necho\necho \"MASON_BUNDLE_EXIT {} $rc\"\n",
            c.cmd, c.suite
        ));
    }
    s.push_str("exit 0\n");
    s
}

/// Reads the per-member results back from a bundle script's output.
/// The output marker carries each suite’s exit status through a shared shell.
pub fn parse_results(output: &str) -> Vec<MemberResult> {
    output
        .lines()
        .filter_map(|l| {
            // The marker line `script` prints after each check with its exit code: output, not a setting.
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

/// What a member's output is: the lines its command printed before the marker that records its
/// exit, and that exit. Members whose marker is missing (the run ended before them) are absent.
pub fn member_outputs(output: &str) -> Vec<(MemberResult, String)> {
    let mut out = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for l in output.lines() {
        if let Some(rest) = l.strip_prefix("MASON_BUNDLE_EXIT ") {
            if let Some((suite, code)) = rest.rsplit_once(' ') {
                if let Ok(exit) = code.trim().parse::<i32>() {
                    let mut text = cur.join("\n");
                    text.push('\n');
                    out.push((
                        MemberResult {
                            suite: suite.to_string(),
                            passed: exit == 0,
                            exit,
                        },
                        text,
                    ));
                    cur.clear();
                    continue;
                }
            }
        }
        cur.push(l);
    }
    out
}

/// The id a member's own result and log go by: the bundle run's id and the suite's name.
pub fn member_id(run_id: &str, suite: &str) -> String {
    format!("{run_id}-{suite}")
}

/// The bundle's one run as a check spec of its own: `base` (what a single suite's spec carries)
/// with the script as its command, one runner unit, and a label naming the members
/// ("#7 check fmt+guards+exit-census").
pub fn spec_of(
    mut base: crate::hostedcheck::CheckSpec,
    b: &Bundle,
) -> crate::hostedcheck::CheckSpec {
    base.cmd = script(b);
    base.holds = b.units();
    let names: Vec<&str> = b.checks.iter().map(|c| c.suite.as_str()).collect();
    base.label = format!("{} {}", base.label, names.join("+"));
    base
}

/// Each member's own outcome, read from the bundle run's `outcome`: its exit, its output slice as
/// its log (`<run id>-<suite>.log` in `log_dir`) and its tail, so everything that reads a run's
/// log by id finds the member's alone. A member the run never reached (the run timed out, was
/// stopped or lost) gets the run's own outcome, red unless the run was stopped. A run that gave
/// no result at all gives every member that error.
pub fn member_outcomes(
    b: &Bundle,
    log_dir: &std::path::Path,
    res: &Result<crate::hostedcheck::CheckOutcome, String>,
) -> Vec<(String, Result<crate::hostedcheck::CheckOutcome, String>)> {
    let o = match res {
        Ok(o) => o,
        Err(e) => {
            return b
                .checks
                .iter()
                .map(|c| (c.suite.clone(), Err(e.clone())))
                .collect()
        }
    };
    let text = std::fs::read_to_string(log_dir.join(format!("{}.log", o.id)))
        .unwrap_or_else(|_| o.full.clone());
    let found = member_outputs(&text);
    b.checks
        .iter()
        .map(|c| {
            let r = match found.iter().find(|(m, _)| m.suite == c.suite) {
                Some((m, seg)) if o.stopped.is_none() => {
                    let id = member_id(&o.id, &c.suite);
                    let _ = std::fs::write(log_dir.join(format!("{id}.log")), seg);
                    Ok(crate::hostedcheck::CheckOutcome {
                        passed: m.passed,
                        timed_out: false,
                        output: crate::jobs::tail(seg, 40),
                        full: seg.clone(),
                        id,
                        stopped: None,
                        phase: None,
                        reused: o.reused.clone(),
                    })
                }
                _ => Ok(crate::hostedcheck::CheckOutcome {
                    passed: false,
                    ..o.clone()
                }),
            };
            (c.suite.clone(), r)
        })
        .collect()
}

/// Runs the bundle as one hosted check (`base` is a member's spec; see [`spec_of`]) and gives
/// each member its own outcome. One run, one runner unit, whatever the number of members.
pub fn run_hosted(
    d: &std::sync::Arc<crate::daemon::Daemon>,
    base: crate::hostedcheck::CheckSpec,
    b: &Bundle,
    progress: Option<&crate::hostedcheck::CheckProgress>,
    grant: &crate::remote::Grant,
) -> Vec<(String, Result<crate::hostedcheck::CheckOutcome, String>)> {
    let spec = spec_of(base, b);
    let res = crate::hostedcheck::run_with(d, &spec, progress, grant);
    member_outcomes(b, &spec.log_dir, &res)
}
