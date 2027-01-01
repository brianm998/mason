// SPDX-License-Identifier: GPL-3.0-or-later

//! Recurring jobs (Part 14). `[schedule.<name>]` in a project's local overlay says what runs
//! and how often. A job is one of:
//!
//! - `task` (the default): files one Low-priority task, which runs through the project's own
//!   graph with the same resources, monitor and alerts as any task. Not filed again while the
//!   last one is still open.
//! - `base-health`, `mutants`, `live`: runs a command on a clean checkout of the base branch and
//!   reads the failures from its output. The first run only records the failures it finds as
//!   the baseline. Every later run compares with the baseline: only failures not in it file
//!   a Low-priority task, and the baseline becomes what failed this time. `mutants` is meant for
//!   `cargo mutants` (survivors are read from `mutants.out/missed.txt`) and `live` for the
//!   adapters' live runs; both need what they run, so they are only ever scheduled by the owner.
//! - `suites`: runs every listed suite whole on the base tip, here or on GitHub, as work below
//!   every task, and records the verdict like a `ci` full test (`ci_schedule::run_suites`).
//! - `command`: runs the project's own command (`sh -c`) on a clean checkout of the base tip on a
//!   timer, as work below every task, and records how it ended. A failure is an alert, not a
//!   task (`command_schedule`, decision 1380).
//! - `ci`: dispatches a slow CI workflow on the base branch when it matters, follows the run,
//!   reruns its failed jobs once and files tasks for the reds and the flakes (`ci_schedule`).
//!   Off unless configured.
//! - `deps`: the project's `command` lists outdated dependencies; releases older than `min_age`
//!   (7 days) are filed as one task per ecosystem and level, proposed unless `queue` names the
//!   level (`deps_schedule`).

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_core::deps::Level;
use mason_core::introspect::{new_failures, parse_every};
use mason_core::release_auto::AfterRun;
use mason_core::*;
use mason_store::ScheduleRow;
use std::sync::Arc;
use std::time::{Duration, Instant};
use toml_edit::DocumentMut;

/// A schedule as written in the overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub name: String,
    pub kind: String,
    pub every_ms: u64,
    pub title: String,
    pub body: String,
    pub command: Option<String>,
    /// `tap` (the `not ok` lines) or `lines` (every line of the results file).
    pub parser: String,
    pub results_file: Option<String>,
    pub timeout: Duration,
    /// The `ci` kind's settings.
    pub ci: Option<CiSpec>,
    /// The `deps` kind's settings.
    pub deps: Option<DepsSpec>,
    /// The `command` kind's settings.
    pub cmd: Option<CommandSpec>,
    /// The `release` kind's settings.
    pub release: Option<ReleaseSpec>,
    /// `runs_here = true`: keep this schedule's shell command on this Mac although
    /// `[nodes] coordinator_only` is on (#2011).
    pub runs_here: bool,
    /// The `rolling` kind's settings (`suites`, `max_share`, `max_tickets`), kept apart from
    /// `ci` so it is never taken for a full-test schedule (#3750).
    pub rolling: Option<CiSpec>,
}

/// What a `kind = "deps"` schedule says (s1419).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepsSpec {
    /// How long a release must have been out before it is proposed.
    pub min_age_s: u64,
    /// The levels filed as queued; the others are filed as proposed.
    pub queue: Vec<Level>,
}

/// What a `kind = "release"` schedule says (#1699): when a train builds by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseSpec {
    /// The train; the project's only one when unset.
    pub train: Option<String>,
    pub settings: mason_core::release_auto::Settings,
}

/// What a `kind = "command"` schedule says (#1403).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandSpec {
    /// Minutes after midnight, local time: once a day at this time (instead of `every`).
    pub at: Option<u32>,
    /// Run once the project has been quiet this long; milliseconds.
    pub when_quiet: Option<u64>,
    /// Run only when a file matching one of these globs changed on the base branch since the
    /// last successful run; empty means always.
    pub if_changed: Vec<String>,
    /// Resource classes to hold while it runs, as `(name, amount)`.
    pub needs: Vec<(String, u32)>,
    pub env: Vec<(String, String)>,
}

/// What a `kind = "ci"` schedule says (s175).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiSpec {
    /// The workflow file, `gherkin.yml`.
    pub workflow: String,
    /// The branch to dispatch on; the project's base branch when unset.
    pub git_ref: Option<String>,
    pub inputs: Vec<(String, String)>,
    /// The run-name the workflow gives a dispatch, which is how its runs are told from others.
    pub run_name: String,
    /// Minutes after midnight, local time: once a day at this time (instead of `every`).
    pub at: Option<u32>,
    /// Run a full test once the project has been quiet this long (s782); milliseconds.
    pub when_quiet: Option<u64>,
    /// `every` was written (as opposed to the placeholder a quiet-only schedule carries).
    pub every: bool,
    /// Inline globs, or the workflow file whose `on.pull_request.paths` holds them.
    pub paths: Vec<String>,
    pub paths_from: Option<String>,
    /// `kind = "suites"` (#783): the suites to run whole; empty means every suite bound to the
    /// test step and the landing tiers.
    pub suites: Vec<String>,
    pub group_by: mason_core::ci_schedule::GroupBy,
    pub max_tickets: usize,
    /// The most runners the dispatched full run's matrices use at once (`max-parallel`), sent to
    /// the workflow as the `max_runners` input (#1280).
    pub max_runners: u32,
    /// The most macOS runners the dispatched full run uses at once, sent as `max_macos_runners`
    /// (#1655). `None`: half of the account's `gha-macos` ceiling, at least 1.
    pub max_macos_runners: Option<u32>,
    /// The least time between two full tests a landing batch asks this schedule for
    /// (`request_gap`, milliseconds; default [`crate::ci_schedule::REQUEST_GAP_MS`]). A started
    /// run, a cancelled one and the schedule's own timed run all count.
    pub request_gap_ms: u64,
    /// The latest start of a due full test (`max_defer`, milliseconds): once it has been
    /// deferred this long since its due time it starts anyway, with `max_runners` capped to the
    /// full-CI share of the pool. `None`: a deferral may repeat without limit.
    pub max_defer_ms: Option<u64>,
    /// `kind = "rolling"` (#3750): the most of the GitHub runner pool its slices take, in
    /// percent (`max_share`).
    pub max_share: u32,
}

impl Default for CiSpec {
    fn default() -> CiSpec {
        CiSpec {
            workflow: String::new(),
            git_ref: None,
            inputs: vec![],
            run_name: String::new(),
            at: None,
            when_quiet: None,
            every: false,
            paths: vec![],
            paths_from: None,
            suites: vec![],
            group_by: Default::default(),
            max_tickets: 6,
            max_runners: 6,
            max_macos_runners: None,
            request_gap_ms: crate::ci_schedule::REQUEST_GAP_MS,
            max_defer_ms: None,
            max_share: 25,
        }
    }
}

pub const KINDS: [&str; 10] = [
    "task",
    "base-health",
    "mutants",
    "live",
    "ci",
    "suites",
    "command",
    "deps",
    "release",
    "rolling",
];

/// The keys a `kind = "release"` schedule takes.
const RELEASE_KEYS: [&str; 9] = [
    "kind",
    "train",
    "at",
    "when_drained",
    "after_run",
    "settle",
    "min_gap",
    "every_days",
    "enabled",
];

/// The keys a `kind = "command"` schedule takes.
const COMMAND_KEYS: [&str; 10] = [
    "kind",
    "every",
    "command",
    "at",
    "when_quiet",
    "if_changed",
    "timeout",
    "needs",
    "env",
    "runs_here",
];

/// `after_run = { workflow = "gherkin.yml", run_name = "Gherkin: full" }`.
fn parse_after_run(at: &str, v: &toml_edit::Item) -> Result<AfterRun, String> {
    let bad =
        || format!("{at} `after_run` must be a table with the strings `workflow` and `run_name`");
    let table = v.as_table_like().ok_or_else(bad)?;
    if let Some((k, _)) = table
        .iter()
        .find(|(k, _)| !["workflow", "run_name"].contains(k))
    {
        return Err(format!("{at} `after_run` has an unknown key `{k}`"));
    }
    let text = |k: &str| {
        table
            .get(k)
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .ok_or_else(|| format!("{at} `after_run` needs `{k}`"))
    };
    Ok(AfterRun {
        workflow: text("workflow")?,
        run_name: text("run_name")?,
    })
}

/// A duration like `30m`, `1h`, `90s`, `2d` of at least a second.
fn parse_timeout(s: &str) -> Option<Duration> {
    let s = s.trim();
    let n = s.len().checked_sub(1)?;
    let (num, unit) = s.split_at(n);
    let mult = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    };
    let v: u64 = num.parse().ok().filter(|v| *v >= 1)?;
    Some(Duration::from_secs(v.checked_mul(mult)?))
}

pub fn parse(id: &str, doc: &DocumentMut) -> Result<Vec<Spec>, String> {
    let Some(t) = doc.get("schedule").and_then(|v| v.as_table_like()) else {
        return Ok(vec![]);
    };
    let mut out = vec![];
    for (name, item) in t.iter() {
        let at = format!("{id}: `[schedule.{name}]`");
        let tbl = item
            .as_table_like()
            .ok_or_else(|| format!("{at} must be a table"))?;
        let mut spec = Spec {
            name: name.to_string(),
            kind: "task".into(),
            every_ms: 0,
            title: String::new(),
            body: String::new(),
            command: None,
            parser: "tap".into(),
            results_file: None,
            timeout: Duration::from_secs(1800),
            ci: None,
            deps: None,
            cmd: None,
            release: None,
            rolling: None,
            runs_here: false,
        };
        let mut deps = DepsSpec {
            min_age_s: 7 * 86_400,
            queue: vec![],
        };
        let mut deps_key = None;
        let mut ci = CiSpec::default();
        let mut ci_keys: Vec<&str> = vec![];
        let mut seen: Vec<&str> = vec![];
        let mut cmd = CommandSpec::default();
        let mut cmd_keys: Vec<&str> = vec![];
        let mut timeout_set = false;
        let mut rel_keys: Vec<&str> = vec![];
        let mut rel = ReleaseSpec {
            train: None,
            settings: Default::default(),
        };
        for (k, v) in tbl.iter() {
            let s = || {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| format!("{at} `{k}` must be a string"))
            };
            seen.push(k);
            match k {
                "kind" => {
                    spec.kind = s()?;
                    if !KINDS.contains(&spec.kind.as_str()) {
                        return Err(format!(
                            "{at} `kind` must be one of {}, not {:?}",
                            KINDS.join(", "),
                            spec.kind
                        ));
                    }
                }
                "every" => {
                    spec.every_ms = parse_every(&s()?).ok_or_else(|| {
                        format!(
                        "{at} `every` must be hourly, daily, weekly or a number with s, m, h or d"
                    )
                    })?
                }
                "runs_here" => {
                    spec.runs_here = v
                        .as_bool()
                        .ok_or_else(|| format!("{at} `runs_here` must be true or false"))?
                }
                "title" => spec.title = s()?,
                "body" => spec.body = s()?,
                "command" => spec.command = Some(s()?).filter(|c| !c.trim().is_empty()),
                "parser" => {
                    spec.parser = s()?;
                    if !["tap", "lines"].contains(&spec.parser.as_str()) {
                        return Err(format!("{at} `parser` must be \"tap\" or \"lines\""));
                    }
                }
                "results_file" => spec.results_file = Some(s()?).filter(|c| !c.is_empty()),
                "timeout" => {
                    cmd_keys.push(k);
                    timeout_set = true;
                    spec.timeout = parse_timeout(&s()?).ok_or_else(|| {
                        format!("{at} `timeout` must be a duration like \"30m\" or \"2h\"")
                    })?;
                }
                "if_changed" => {
                    cmd_keys.push(k);
                    let arr = v
                        .as_array()
                        .ok_or_else(|| format!("{at} `if_changed` must be a list of globs"))?;
                    for g in arr.iter() {
                        cmd.if_changed.push(
                            g.as_str()
                                .filter(|g| !g.is_empty())
                                .ok_or_else(|| format!("{at} `if_changed` holds only globs"))?
                                .to_string(),
                        );
                    }
                }
                "needs" => {
                    cmd_keys.push(k);
                    let arr = v.as_array().ok_or_else(|| {
                        format!("{at} `needs` must be a list of resource classes, like [\"gpu\"]")
                    })?;
                    for g in arr.iter() {
                        let t = g
                            .as_str()
                            .filter(|g| !g.is_empty())
                            .ok_or_else(|| format!("{at} `needs` holds only resource names"))?;
                        let (name, n) = match t.split_once('=') {
                            Some((n, amt)) => (
                                n,
                                amt.parse::<u32>().ok().filter(|a| *a >= 1).ok_or_else(|| {
                                    format!("{at} `needs` amount in {t:?} must be a whole number from 1")
                                })?,
                            ),
                            None => (t, 1),
                        };
                        cmd.needs.push((name.to_string(), n));
                    }
                }
                "env" => {
                    cmd_keys.push(k);
                    let tb = v
                        .as_table_like()
                        .ok_or_else(|| format!("{at} `env` must be a table of strings"))?;
                    for (ek, ev) in tb.iter() {
                        let val = ev
                            .as_str()
                            .ok_or_else(|| format!("{at} `env.{ek}` must be a string"))?;
                        cmd.env.push((ek.to_string(), val.to_string()));
                    }
                }
                "timeout_s" => {
                    spec.timeout =
                        Duration::from_secs(v.as_integer().filter(|n| *n >= 1).ok_or_else(|| {
                            format!("{at} `timeout_s` must be a whole number from 1")
                        })? as u64)
                }
                "workflow" | "ref" | "run_name" | "at" | "paths_from" | "group_by" => {
                    ci_keys.push(k);
                    let t = s()?;
                    match k {
                        "workflow" => ci.workflow = t,
                        "ref" => ci.git_ref = Some(t).filter(|r| !r.is_empty()),
                        "run_name" => ci.run_name = t,
                        "paths_from" => ci.paths_from = Some(t).filter(|r| !r.is_empty()),
                        "at" => {
                            ci.at =
                                Some(mason_core::ci_schedule::parse_at(&t).ok_or_else(|| {
                                    format!("{at} `at` must be a time of day like \"23:00\"")
                                })?)
                        }
                        _ => {
                            ci.group_by = mason_core::ci_schedule::GroupBy::parse(&t)
                                .map_err(|e| format!("{at} {e}"))?
                        }
                    }
                }
                "when_quiet" => {
                    ci_keys.push(k);
                    ci.when_quiet = Some(
                        mason_core::introspect::parse_every(&s()?)
                            .filter(|ms| *ms >= 60_000)
                            .ok_or_else(|| {
                                format!("{at} `when_quiet` must be a duration of at least a minute, like \"30m\"")
                            })?,
                    );
                }
                "inputs" => {
                    ci_keys.push(k);
                    let tb = v
                        .as_table_like()
                        .ok_or_else(|| format!("{at} `inputs` must be a table of strings"))?;
                    for (ik, iv) in tb.iter() {
                        let val = iv
                            .as_str()
                            .ok_or_else(|| format!("{at} `inputs.{ik}` must be a string"))?;
                        ci.inputs.push((ik.to_string(), val.to_string()));
                    }
                }
                "paths" => {
                    ci_keys.push(k);
                    let arr = v
                        .as_array()
                        .ok_or_else(|| format!("{at} `paths` must be a list of globs"))?;
                    for g in arr.iter() {
                        ci.paths.push(
                            g.as_str()
                                .filter(|g| !g.is_empty())
                                .ok_or_else(|| format!("{at} `paths` holds only globs"))?
                                .to_string(),
                        );
                    }
                }
                "suites" => {
                    ci_keys.push(k);
                    let arr = v
                        .as_array()
                        .ok_or_else(|| format!("{at} `suites` must be a list of suite names"))?;
                    for g in arr.iter() {
                        ci.suites.push(
                            g.as_str()
                                .filter(|g| !g.is_empty())
                                .ok_or_else(|| format!("{at} `suites` holds only suite names"))?
                                .to_string(),
                        );
                    }
                }
                "max_tickets" => {
                    ci_keys.push(k);
                    ci.max_tickets = v
                        .as_integer()
                        .filter(|n| *n >= 0)
                        .ok_or_else(|| format!("{at} `max_tickets` must be a whole number"))?
                        as usize;
                }
                "request_gap" => {
                    ci_keys.push(k);
                    ci.request_gap_ms = mason_core::introspect::parse_every(&s()?)
                        .filter(|ms| *ms >= 60_000)
                        .ok_or_else(|| {
                            format!("{at} `request_gap` must be a duration of at least a minute, like \"6h\"")
                        })?;
                }
                "max_defer" => {
                    ci_keys.push(k);
                    ci.max_defer_ms = Some(
                        mason_core::introspect::parse_every(&s()?)
                            .filter(|ms| *ms >= 60_000)
                            .ok_or_else(|| {
                                format!("{at} `max_defer` must be a duration of at least a minute, like \"4h\"")
                            })?,
                    );
                }
                "max_share" => {
                    ci_keys.push(k);
                    ci.max_share = v
                        .as_integer()
                        .filter(|n| (1..=100).contains(n))
                        .ok_or_else(|| {
                            format!("{at} `max_share` must be a percent from 1 to 100")
                        })? as u32;
                }
                "max_runners" => {
                    ci_keys.push(k);
                    ci.max_runners = v
                        .as_integer()
                        .filter(|n| (1..=256).contains(n))
                        .ok_or_else(|| {
                            format!("{at} `max_runners` must be a whole number from 1 to 256")
                        })? as u32;
                }
                "max_macos_runners" => {
                    ci_keys.push(k);
                    ci.max_macos_runners = Some(
                        v.as_integer()
                            .filter(|n| (1..=256).contains(n))
                            .ok_or_else(|| {
                                format!(
                                    "{at} `max_macos_runners` must be a whole number from 1 to 256"
                                )
                            })? as u32,
                    );
                }
                "min_age" => {
                    deps_key = Some(k);
                    deps.min_age_s = parse_every(&s()?).ok_or_else(|| {
                        format!("{at} `min_age` must be a duration like \"7d\" or \"12h\"")
                    })? / 1000;
                }
                "queue" => {
                    deps_key = Some(k);
                    let bad = || format!("{at} `queue` must be a list of \"patch\" and \"minor\"");
                    for l in v.as_array().ok_or_else(bad)?.iter() {
                        deps.queue
                            .push(l.as_str().and_then(Level::parse).ok_or_else(bad)?);
                    }
                }
                "train" => {
                    rel_keys.push(k);
                    rel.train = Some(s()?).filter(|t| !t.trim().is_empty());
                }
                "when_drained" => {
                    rel_keys.push(k);
                    rel.settings.when_drained = v
                        .as_bool()
                        .ok_or_else(|| format!("{at} `when_drained` must be true or false"))?
                }
                "after_run" => {
                    rel_keys.push(k);
                    rel.settings.after_run = Some(parse_after_run(&at, v)?);
                }
                "enabled" => {
                    rel_keys.push(k);
                    rel.settings.enabled = v
                        .as_bool()
                        .ok_or_else(|| format!("{at} `enabled` must be true or false"))?
                }
                "every_days" => {
                    rel_keys.push(k);
                    rel.settings.every_days = v
                        .as_integer()
                        .filter(|n| (1..=14).contains(n))
                        .ok_or_else(|| {
                            format!("{at} `every_days` must be a whole number from 1 to 14")
                        })? as u32;
                }
                "settle" | "min_gap" => {
                    rel_keys.push(k);
                    let ms = mason_core::introspect::parse_every(&s()?)
                        .filter(|ms| *ms >= 60_000)
                        .ok_or_else(|| {
                            format!(
                                "{at} `{k}` must be a duration of at least a minute, like \"10m\""
                            )
                        })?;
                    if k == "settle" {
                        rel.settings.settle_ms = ms;
                    } else {
                        rel.settings.min_gap_ms = ms;
                    }
                }
                other => return Err(format!("{at} has an unknown key `{other}`")),
            }
        }
        if spec.runs_here
            && !["command", "deps", "mutants", "base-health", "live"].contains(&spec.kind.as_str())
        {
            return Err(format!(
                "{at} `runs_here` is for schedules that run a shell command (command, deps, mutants, base-health, live)"
            ));
        }
        if spec.kind == "command" {
            if let Some(k) = seen.iter().find(|k| !COMMAND_KEYS.contains(k)) {
                return Err(format!("{at} `{k}` is not a key of kind = \"command\""));
            }
            if spec.command.is_none() {
                return Err(format!("{at} is a command schedule and needs a `command`"));
            }
            if ci.at.is_some() && spec.every_ms != 0 {
                return Err(format!("{at} takes `at` or `every`, not both"));
            }
            if ci.at.is_none() && spec.every_ms == 0 {
                return Err(format!(
                    "{at} needs `at = \"01:00\"` or an `every` (a `when_quiet` is an addition)"
                ));
            }
            if !timeout_set {
                spec.timeout = Duration::from_secs(3600);
            }
            cmd.at = ci.at;
            cmd.when_quiet = ci.when_quiet;
            if cmd.at.is_some() {
                spec.every_ms = 24 * 3_600_000;
            }
            spec.cmd = Some(cmd);
        } else if spec.kind == "release" {
            if let Some(k) = seen.iter().find(|k| !RELEASE_KEYS.contains(k)) {
                return Err(format!("{at} `{k}` is not a key of kind = \"release\""));
            }
            rel.settings.nightly_at = ci.at;
            let tip = rel.settings.nightly_at.is_some() || rel.settings.when_drained;
            if rel.settings.after_run.is_some() && tip {
                return Err(format!(
                    "{at} takes `after_run` without `at` or `when_drained`: those build the tip of the base branch, and `after_run` builds the commit its run tested"
                ));
            }
            if rel.settings.enabled && !tip && rel.settings.after_run.is_none() {
                return Err(format!(
                    "{at} is a release schedule and needs `at = \"02:30\"`, `when_drained = true`, `after_run` or `enabled = false`"
                ));
            }
            // A daily row: the once-a-night stamp lives in its last run.
            spec.every_ms = 24 * 3_600_000;
            spec.release = Some(rel);
        } else if let Some(k) = cmd_keys.first() {
            return Err(format!("{at} `{k}` belongs to `kind = \"command\"`"));
        } else if spec.kind == "rolling" {
            if let Some(k) = ci_keys
                .iter()
                .find(|k| !["suites", "max_share", "max_tickets"].contains(k))
            {
                return Err(format!("{at} `{k}` is not a key of kind = \"rolling\""));
            }
            spec.rolling = Some(ci);
        } else if spec.kind == "suites" {
            // Runs MASON's own suites: no workflow and no CI host, so only the timing keys.
            if let Some(k) = ci_keys
                .iter()
                .find(|k| !["at", "when_quiet", "suites", "request_gap"].contains(k))
            {
                return Err(format!("{at} `{k}` belongs to `kind = \"ci\"`"));
            }
            if ci.at.is_some() && spec.every_ms != 0 {
                return Err(format!("{at} takes `at` or `every`, not both"));
            }
            if ci.at.is_none() && spec.every_ms == 0 && ci.when_quiet.is_none() {
                return Err(format!(
                    "{at} needs `at = \"01:00\"`, an `every` or a `when_quiet = \"30m\"`"
                ));
            }
            ci.every = spec.every_ms != 0;
            if ci.at.is_some() || spec.every_ms == 0 {
                spec.every_ms = 24 * 3_600_000;
            }
            spec.ci = Some(ci);
        } else if spec.kind == "ci" {
            if ci.at.is_some() && ci.max_defer_ms.is_none() {
                ci.max_defer_ms = Some(crate::ci_schedule::DEFAULT_MAX_DEFER_MS);
            }
            if ci_keys.contains(&"max_share") {
                return Err(format!("{at} `max_share` belongs to `kind = \"rolling\"`"));
            }
            if !ci.suites.is_empty() {
                return Err(format!("{at} `suites` belongs to `kind = \"suites\"`"));
            }
            if ci.workflow.trim().is_empty() {
                return Err(format!("{at} is a ci schedule and needs a `workflow` (the file, such as \"gherkin.yml\")"));
            }
            if ci.at.is_some() && spec.every_ms != 0 {
                return Err(format!("{at} takes `at` or `every`, not both"));
            }
            if ci.at.is_none() && spec.every_ms == 0 && ci.when_quiet.is_none() {
                return Err(format!(
                    "{at} needs `at = \"23:00\"`, an `every` or a `when_quiet = \"30m\"`"
                ));
            }
            ci.every = spec.every_ms != 0;
            if ci.at.is_none() && spec.every_ms == 0 {
                // A quiet-only schedule has no cadence; the row wants a number.
                spec.every_ms = 24 * 3_600_000;
            }
            if ci.paths_from.is_some() && !ci.paths.is_empty() {
                return Err(format!("{at} takes `paths` or `paths_from`, not both"));
            }
            if ci.at.is_some() {
                spec.every_ms = 24 * 3_600_000;
            }
            spec.ci = Some(ci);
        } else if let Some(k) = ci_keys.first() {
            return Err(format!("{at} `{k}` belongs to `kind = \"ci\"`"));
        }
        if let (Some(k), false) = (rel_keys.first(), spec.kind == "release") {
            return Err(format!("{at} `{k}` belongs to `kind = \"release\"`"));
        }
        if spec.every_ms == 0 {
            return Err(format!(
                "{at} needs `every = \"daily\"` (or hourly, weekly, 6h, 30m)"
            ));
        }
        if spec.kind == "task" && spec.title.trim().is_empty() {
            return Err(format!("{at} is a task schedule and needs a `title`"));
        }
        // Defaults that make `mutants` do what it is for.
        if spec.kind == "mutants" {
            spec.command
                .get_or_insert_with(|| "cargo mutants --no-shuffle".into());
            spec.results_file
                .get_or_insert_with(|| "mutants.out/missed.txt".into());
            spec.parser = "lines".into();
        }
        if spec.kind == "live" && spec.command.is_none() {
            return Err(format!("{at} is a live run and needs a `command`"));
        }
        if spec.kind == "deps" {
            if spec.command.is_none() {
                return Err(format!(
                    "{at} is a deps schedule and needs a `command` that lists the releases"
                ));
            }
            spec.deps = Some(deps);
        } else if let Some(k) = deps_key {
            return Err(format!("{at} `{k}` belongs to `kind = \"deps\"`"));
        }
        out.push(spec);
    }
    Ok(out)
}

impl ProjectCfg {
    /// The project's recurring jobs (validated when the project loaded).
    pub fn schedules(&self) -> Vec<Spec> {
        self.try_schedules().unwrap_or_default()
    }

    /// As [`ProjectCfg::schedules`], but `None` when the registration cannot be read, so that
    /// is not taken for a project with no schedules.
    pub fn try_schedules(&self) -> Option<Vec<Spec>> {
        let doc = self.overlay_text.parse::<DocumentMut>().ok()?;
        parse(&self.id, &doc).ok()
    }
}

/// Does the project have a full-test schedule with a trigger (`at` or `when_quiet`)? A
/// batch narrowed to its tests (s804) needs one: the whole suite runs there.
pub fn has_full_test_trigger(specs: &[Spec]) -> bool {
    specs.iter().any(|s| {
        s.ci.as_ref()
            .is_some_and(|c| c.at.is_some() || c.when_quiet.is_some())
    })
}

/// The row name of a project's schedule.
pub fn row_name(project: &str, name: &str) -> String {
    format!("{project}/{name}")
}

/// Run one schedule now. Returns what happened, in a sentence, and records it.
pub fn run(d: &Arc<Daemon>, project: &ProjectCfg, spec: &Spec) -> String {
    run_at(d, project, spec, now_ms())
}

/// As [`run`], at the time `now` (a fake clock for tests).
pub fn run_at(d: &Arc<Daemon>, project: &ProjectCfg, spec: &Spec, now: u64) -> String {
    let key = row_name(&project.id, &spec.name);
    let mut row = d
        .store
        .schedule(&key)
        .ok()
        .flatten()
        .unwrap_or_else(|| ScheduleRow {
            name: key.clone(),
            project: project.id.clone(),
            kind: spec.kind.clone(),
            every_ms: spec.every_ms,
            ..Default::default()
        });
    row.kind = spec.kind.clone();
    row.every_ms = spec.every_ms;
    let before = (row.last_run, row.runs);
    row.last_run = now;
    row.runs += 1;
    let say = if spec.kind == "task" {
        run_task(d, project, spec, &mut row)
    } else if spec.kind == "suites" {
        crate::ci_schedule::run_suites(d, project, spec, now)
    } else if spec.kind == "rolling" {
        crate::rolling::run(d, project, spec, now)
    } else if spec.kind == "command" {
        let say = crate::command_schedule::run(d, project, spec, &mut row, now);
        // What the command brought in (downloads, say) shows in the notices at once.
        crate::notices::request(d, &project.id);
        say
    } else if spec.kind == "ci" {
        let (say, decided) = crate::ci_schedule::run(d, project, spec, &mut row, now);
        if !decided {
            // Only a followed run moved, or the start was deferred: the schedule did not run
            // again. A followed run cancelled for task work has already left it due.
            if row.last_run == now {
                row.last_run = before.0;
            }
            row.runs = before.1;
        }
        say
    } else if spec.kind == "deps" {
        crate::deps_schedule::run(d, project, spec, &mut row)
    } else if spec.kind == "release" {
        crate::release_schedule::run(d, project, spec, &mut row, now)
    } else {
        run_check(d, project, spec, &mut row)
    };
    row.last_status = say.clone();
    let _ = d.store.put_schedule(&row);
    d.poke();
    tracing::info!(schedule = %key, %say, "recurring job ran");
    say
}

fn is_live(d: &Daemon, task: u64) -> bool {
    d.world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(task)).map(|t| t.state))
        .is_some_and(|s| !matches!(s, State::Landed | State::Canceled | State::Failed))
}

/// The open task of the project whose title is `title` (as `file_low` cuts it), if any.
pub(crate) fn open_task_titled(d: &Daemon, project: &ProjectCfg, title: &str) -> Option<TaskId> {
    let pid = d.project_id_by_name(&project.id)?;
    let w = d.world().ok()?;
    same_open_title(
        w.tasks
            .values()
            .filter(|t| t.project == pid && !t.state.is_terminal())
            .map(|t| (t.id, t.title.as_str())),
        title,
    )
}

/// The id among `open` (id, title) whose title is `title` cut to the length a filed task keeps.
pub fn same_open_title<'a>(
    open: impl Iterator<Item = (TaskId, &'a str)>,
    title: &str,
) -> Option<TaskId> {
    let cut: String = title.chars().take(120).collect();
    open.filter(|(_, t)| *t == cut)
        .map(|(id, _)| id)
        .min_by_key(|id| id.0)
}

/// File a Low-priority task, unless the last one is still open. Returns its id.
pub fn file_low(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    title: &str,
    body: &str,
) -> Result<TaskId, String> {
    let pid = d.project_id_by_name(&project.id).ok_or("no such project")?;
    let appended = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.chars().take(120).collect(),
            body: body.to_string(),
            priority: Priority::Low,
            trust: TrustSource::OwnerAgent,
            explored: true,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .map_err(|e| e.to_string())?;
    appended
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .ok_or_else(|| "the task was not created".into())
}

fn run_task(d: &Arc<Daemon>, project: &ProjectCfg, spec: &Spec, row: &mut ScheduleRow) -> String {
    if let Some(prev) = row.last_task.filter(|t| is_live(d, *t)) {
        return format!("not filed: task #{prev} from the last run is still open");
    }
    let body = if spec.body.trim().is_empty() {
        format!("Filed by the schedule `{}` ({}).", spec.name, project.id)
    } else {
        spec.body.clone()
    };
    match file_low(d, project, &spec.title, &body) {
        Ok(t) => {
            row.last_task = Some(t.0);
            format!("filed task #{} at low priority", t.0)
        }
        Err(e) => format!("could not file: {e}"),
    }
}

/// The names of what failed in a command's output.
pub fn failures(parser: &str, output: &str, results: Option<&str>, status_ok: bool) -> Vec<String> {
    let mut names: Vec<String> = match parser {
        "lines" => results
            .unwrap_or(output)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect(),
        _ => output
            .lines()
            .filter_map(|l| l.trim_start().strip_prefix("not ok"))
            .map(|rest| {
                rest.trim_start_matches(|c: char| c.is_ascii_digit() || c.is_whitespace())
                    .trim_start_matches('-')
                    .trim()
                    .to_string()
            })
            .filter(|n| !n.is_empty())
            .collect(),
    };
    if names.is_empty() && !status_ok {
        // It failed and said nothing we can name: the run as a whole is the failure.
        names.push("(the command failed without naming a test)".into());
    }
    names.sort();
    names.dedup();
    names
}

fn run_check(d: &Arc<Daemon>, project: &ProjectCfg, spec: &Spec, row: &mut ScheduleRow) -> String {
    let cmd = spec
        .command
        .clone()
        .unwrap_or_else(|| project.test_cmd.clone());
    let wt = match checkout_base(d, project, spec) {
        Ok(wt) => wt,
        Err(e) => return e,
    };
    let ran = match crate::schedule_place::decide(d, &project.id, spec) {
        crate::schedule_place::Where::Node => {
            let alive = || !d.is_shutting_down();
            match crate::schedule_place::run_on_node(
                d,
                project,
                &spec.name,
                &wt,
                &cmd,
                &[],
                spec.timeout,
                spec.results_file.as_deref(),
                &alive,
            ) {
                crate::schedule_place::NodeRun::Waiting => {
                    mason_landing::git::remove_worktree(&project.path, &wt);
                    return crate::schedule_place::WAITING.into();
                }
                crate::schedule_place::NodeRun::Done { code, output } => Ok((code == 0, output)),
                crate::schedule_place::NodeRun::TimedOut => {
                    Err(format!("timed out after {}s", spec.timeout.as_secs()))
                }
                crate::schedule_place::NodeRun::Failed(e) => Err(e),
            }
        }
        _ => {
            // The machine is shared with pipeline work: wait for the test step's units, at
            // the lowest rank, and hold them until the command's group is gone.
            let _lease = match local_lease(d, project, spec) {
                Ok(l) => l,
                Err(e) => {
                    mason_landing::git::remove_worktree(&project.path, &wt);
                    return e;
                }
            };
            run_in(&wt, &cmd, spec.timeout)
        }
    };
    let results = spec
        .results_file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(wt.join(f)).ok());
    mason_landing::git::remove_worktree(&project.path, &wt);
    let (ok, output) = match ran {
        Ok(x) => x,
        Err(e) => return format!("could not run the command: {e}"),
    };
    let current = failures(&spec.parser, &output, results.as_deref(), ok);
    let Some(baseline) = row.baseline.clone() else {
        row.baseline = Some(current.clone());
        return format!(
            "baseline recorded: {} known failure(s); nothing filed",
            current.len()
        );
    };
    let fresh = new_failures(&current, &baseline);
    row.baseline = Some(current.clone());
    let mut filed = vec![];
    for name in fresh.iter().take(10) {
        let title = format!("{} is red on {}: {name}", spec.name, project.base_ref());
        let body = format!(
            "The scheduled run `{}` ran `{cmd}` on `{}` and `{name}` failed. It was not failing in the previous run, so this is new.\n\nThe end of the output:\n```\n{}\n```",
            spec.name,
            project.base_ref(),
            tail(&output, 30)
        );
        // One task per failure: an open task already carrying this title is that failure's.
        if let Some(open) = open_task_titled(d, project, &title) {
            tracing::info!(task = open.0, %title, "not filed: a task for this failure is open");
            continue;
        }
        match file_low(d, project, &title, &body) {
            Ok(t) => filed.push(t.0),
            Err(e) => tracing::warn!(%e, "could not file the task for a new failure"),
        }
    }
    if let Some(t) = filed.last() {
        row.last_task = Some(*t);
    }
    format!(
        "{} failing now, {} already in the baseline, {} new; filed {}",
        current.len(),
        current.len() - fresh.len(),
        fresh.len(),
        if filed.is_empty() {
            "nothing".to_string()
        } else {
            filed
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    )
}

/// The lease a local scheduled run holds: the test step's `uses` in the current definition, or
/// one `test-suite` when it names none, at the lowest rank. `None` when the project is unknown or
/// the definition has nothing to hold.
fn local_lease(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
) -> Result<Option<crate::sched::Lease>, String> {
    let Some(pid) = d.project_id_by_name(&project.id) else {
        return Ok(None);
    };
    let def = d.current_def(pid);
    let mut uses = def
        .steps
        .iter()
        .find(|s| s.category == State::Testing && !s.uses.is_empty())
        .map(|s| s.uses.clone())
        .unwrap_or_default();
    if uses.is_empty() && def.resources.contains_key("test-suite") {
        uses.insert("test-suite".into(), 1);
    }
    let needs = crate::sched::needs_of(&uses, None);
    if !needs.exclusive && needs.amounts.is_empty() {
        return Ok(None);
    }
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:") && !name.starts_with("device:") {
            d.broker
                .declare(name, def.resources.get(name).copied().unwrap_or(1));
        }
    }
    let rank =
        mason_scheduler::Rank::new(false, u32::MAX, u8::MAX, now_ms(), 0, false).maintenance();
    let alive = || !d.is_shutting_down();
    d.broker
        .acquire_beside(
            crate::sched::NO_TASK,
            &format!("schedule {}/{}", project.id, spec.name),
            rank,
            needs,
            &alive,
            &mut |_| {},
        )
        .map(Some)
        .map_err(|_| "cancelled while waiting for its resources".to_string())
}

/// A clean checkout of the base branch for this schedule, set up as a task's would be. The
/// caller removes it.
pub(crate) fn checkout_base(
    d: &Daemon,
    project: &ProjectCfg,
    spec: &Spec,
) -> Result<std::path::PathBuf, String> {
    let wt = d
        .cfg
        .worktrees_dir()
        .join("schedules")
        .join(format!("{}-{}", project.id, spec.name));
    mason_landing::git::remove_worktree(&project.path, &wt);
    if let Err(e) = mason_landing::git::run(
        &project.path,
        &[
            "worktree",
            "add",
            "--detach",
            &wt.to_string_lossy(),
            &project.base_ref(),
        ],
    ) {
        return Err(format!("could not check out {}: {e}", project.base_ref()));
    }
    if let Some(pid) = d.project_id_by_name(&project.id) {
        if let Err(e) = crate::schedule_place::setup_own_checkout(d, &d.current_def(pid), &wt) {
            mason_landing::git::remove_worktree(&project.path, &wt);
            return Err(e);
        }
    }
    Ok(wt)
}

pub(crate) fn tail(s: &str, lines: usize) -> String {
    let all: Vec<&str> = s.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Run `sh -c cmd` in `dir`, killing its whole process group after `limit`. `(exited 0, stdout
/// and stderr)`.
fn run_in(dir: &std::path::Path, cmd: &str, limit: Duration) -> Result<(bool, String), String> {
    crate::jobs::run_shell_full(cmd, dir, limit, &[])
}

/// Wait for `child`, killing it (and its process group, when it leads one) after `limit`.
pub(crate) fn wait_limited(
    mut child: std::process::Child,
    limit: Duration,
) -> Result<std::process::ExitStatus, String> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s),
            Ok(None) if start.elapsed() > limit => {
                let _ = mason_platform::process::signal_group(
                    child.id(),
                    mason_platform::process::Signal::Kill,
                );
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {}s", limit.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_are_read_and_checked() {
        let doc: DocumentMut = r#"
[schedule.nightly]
kind = "base-health"
every = "daily"
[schedule.weekly-note]
every = "weekly"
title = "Look at the logs"
[schedule.mutants]
kind = "mutants"
every = "7d"
"#
        .parse()
        .unwrap();
        let s = parse("web", &doc).unwrap();
        assert_eq!(s.len(), 3);
        let m = s.iter().find(|s| s.name == "mutants").unwrap();
        assert_eq!(m.results_file.as_deref(), Some("mutants.out/missed.txt"));
        assert!(m.command.as_deref().unwrap().contains("cargo mutants"));
        for bad in [
            "[schedule.x]\nkind = \"nope\"\nevery = \"daily\"\n",
            "[schedule.x]\nkind = \"base-health\"\n",
            "[schedule.x]\nevery = \"daily\"\n",
            "[schedule.x]\nkind = \"live\"\nevery = \"daily\"\n",
            "[schedule.x]\nkind = \"base-health\"\nevery = \"daily\"\nfast = true\n",
            "[schedule.x]\nkind = \"base-health\"\nevery = \"daily\"\nworkflow = \"a.yml\"\n",
            "[schedule.x]\nkind = \"ci\"\nat = \"23:00\"\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"25:00\"\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"23:00\"\nevery = \"daily\"\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"23:00\"\npaths = [\"a\"]\npaths_from = \"b.yml\"\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"23:00\"\ngroup_by = \"feature\"\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"23:00\"\nfast = true\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"23:00\"\ninputs = { n = 3 }\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nwhen_quiet = \"never\"\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nwhen_quiet = \"10s\"\n",
            "[schedule.x]\nkind = \"base-health\"\nevery = \"daily\"\nwhen_quiet = \"30m\"\n",
        ] {
            assert!(parse("web", &bad.parse().unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_deps_schedule_reads_its_age_and_queue_and_needs_a_command() {
        let doc: DocumentMut = "[schedule.a]\nkind = \"deps\"\nevery = \"daily\"\ncommand = \"x\"\n[schedule.b]\nkind = \"deps\"\nevery = \"daily\"\ncommand = \"x\"\nmin_age = \"12h\"\nqueue = [\"patch\"]\n"
            .parse()
            .unwrap();
        let s = parse("p", &doc).unwrap();
        let get = |n: &str| {
            s.iter()
                .find(|x| x.name == n)
                .unwrap()
                .deps
                .clone()
                .unwrap()
        };
        assert_eq!((get("a").min_age_s, get("a").queue), (7 * 86_400, vec![]));
        assert_eq!(
            (get("b").min_age_s, get("b").queue),
            (12 * 3_600, vec![Level::Patch])
        );
        for bad in [
            "[schedule.x]\nkind = \"deps\"\nevery = \"daily\"\n",
            "[schedule.x]\nkind = \"deps\"\ncommand = \"x\"\n",
            "[schedule.x]\nkind = \"deps\"\nevery = \"daily\"\ncommand = \"x\"\nmin_age = \"old\"\n",
            "[schedule.x]\nkind = \"deps\"\nevery = \"daily\"\ncommand = \"x\"\nqueue = [\"major\"]\n",
            "[schedule.x]\nkind = \"deps\"\nevery = \"daily\"\ncommand = \"x\"\nqueue = \"patch\"\n",
            "[schedule.x]\nkind = \"base-health\"\nevery = \"daily\"\nmin_age = \"7d\"\n",
        ] {
            assert!(parse("p", &bad.parse().unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn after_run_names_a_workflow_and_a_run_and_stands_alone() {
        let doc = |rest: &str| -> DocumentMut {
            format!("[schedule.x]\nkind = \"release\"\n{rest}\n")
                .parse()
                .unwrap()
        };
        let line = r#"after_run = { workflow = "gherkin.yml", run_name = "Gherkin: full" }"#;
        let got = parse("p", &doc(line)).unwrap()[0].release.clone().unwrap();
        assert_eq!(
            got.settings.after_run,
            Some(AfterRun {
                workflow: "gherkin.yml".into(),
                run_name: "Gherkin: full".into()
            })
        );
        parse(
            "p",
            &doc(&format!("{line}\nevery_days = 2\nmin_gap = \"1h\"")),
        )
        .unwrap();
        for (bad, why) in [
            (r#"after_run = { run_name = "n" }"#, "`workflow`"),
            (r#"after_run = { workflow = "w.yml" }"#, "`run_name`"),
            (
                r#"after_run = { workflow = "w.yml", run_name = "" }"#,
                "`run_name`",
            ),
            (r#"after_run = "w.yml""#, "table"),
            (
                r#"after_run = { workflow = "w", run_name = "n", x = 1 }"#,
                "`x`",
            ),
            (&format!("{line}\nat = \"04:00\""), "build the tip"),
            (&format!("{line}\nwhen_drained = true"), "build the tip"),
        ] {
            let e = parse("p", &doc(bad)).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn a_release_schedule_reads_its_triggers_and_refuses_the_rest() {
        assert_eq!(KINDS.len(), 10);
        let doc: DocumentMut = r#"
[schedule.night]
kind = "release"
at = "02:30"
[schedule.drain]
kind = "release"
train = "ios"
when_drained = true
settle = "15m"
min_gap = "3h"
"#
        .parse()
        .unwrap();
        let s = parse("p", &doc).unwrap();
        let n = s.iter().find(|s| s.name == "night").unwrap();
        let r = n.release.as_ref().unwrap();
        assert_eq!(r.settings.nightly_at, Some(150));
        assert!(!r.settings.when_drained && r.train.is_none());
        assert_eq!(n.every_ms, 24 * 3_600_000);
        let d = s.iter().find(|s| s.name == "drain").unwrap();
        let r = d.release.as_ref().unwrap();
        assert_eq!(r.train.as_deref(), Some("ios"));
        assert_eq!(
            (
                r.settings.when_drained,
                r.settings.settle_ms,
                r.settings.min_gap_ms
            ),
            (true, 15 * 60_000, 3 * 3_600_000)
        );
        for bad in [
            "[schedule.x]\nkind = \"release\"\n",
            "[schedule.x]\nkind = \"release\"\nwhen_drained = false\n",
            "[schedule.x]\nkind = \"release\"\nwhen_drained = true\nsettle = \"30s\"\n",
            "[schedule.x]\nkind = \"release\"\nat = \"25:00\"\n",
            "[schedule.x]\nkind = \"release\"\nat = \"01:00\"\nevery = \"1h\"\n",
            "[schedule.x]\nkind = \"release\"\nat = \"01:00\"\npublish = true\n",
            "[schedule.x]\nkind = \"base-health\"\nevery = \"daily\"\nwhen_drained = true\n",
            "[schedule.x]\nkind = \"release\"\nat = \"01:00\"\nevery_days = 0\n",
            "[schedule.x]\nkind = \"release\"\nat = \"01:00\"\nevery_days = 15\n",
            "[schedule.x]\nkind = \"release\"\nenabled = \"no\"\n",
        ] {
            assert!(parse("p", &bad.parse().unwrap()).is_err(), "{bad}");
        }
        let doc: DocumentMut = "[schedule.x]\nkind = \"release\"\nenabled = false\n"
            .parse()
            .unwrap();
        let r = parse("p", &doc).unwrap()[0].release.clone().unwrap();
        assert!(!r.settings.enabled);
        let doc: DocumentMut = "[schedule.x]\nkind = \"release\"\nat = \"03:30\"\nevery_days = 2\n"
            .parse()
            .unwrap();
        let r = parse("p", &doc).unwrap()[0].release.clone().unwrap();
        assert!(r.settings.enabled && r.settings.every_days == 2);
    }

    #[test]
    fn a_command_schedule_reads_its_keys_and_refuses_the_rest() {
        let doc: DocumentMut = r#"
[schedule.drain]
kind = "command"
every = "1h"
command = "python3 horizon_corpus/drain.py"
[schedule.nightly]
kind = "command"
at = "02:30"
when_quiet = "30m"
command = "python3 horizon_corpus/nightly.py"
if_changed = ["horizon_corpus/**", "*.toml"]
timeout = "3h"
needs = ["gpu", "compile=2"]
env = { CORPUS = "/mnt/nas" }
"#
        .parse()
        .unwrap();
        let s = parse("star", &doc).unwrap();
        let d = s.iter().find(|s| s.name == "drain").unwrap();
        assert_eq!((d.every_ms, d.timeout.as_secs()), (3_600_000, 3600));
        let n = s.iter().find(|s| s.name == "nightly").unwrap();
        let c = n.cmd.as_ref().unwrap();
        assert_eq!((c.at, c.when_quiet), (Some(150), Some(30 * 60_000)));
        assert_eq!(c.if_changed.len(), 2);
        assert_eq!(c.needs, vec![("gpu".into(), 1), ("compile".into(), 2)]);
        assert_eq!(c.env, vec![("CORPUS".to_string(), "/mnt/nas".to_string())]);
        assert_eq!(n.timeout.as_secs(), 3 * 3600);
        for bad in [
            "[schedule.x]\nkind = \"command\"\nevery = \"1h\"\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\nfast = true\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nat = \"01:00\"\nevery = \"1h\"\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\nworkflow = \"a.yml\"\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\nsuites = [\"a\"]\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\ntitle = \"t\"\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\ntimeout_s = 5\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\ntimeout = \"soon\"\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\nenv = { A = 1 }\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\nif_changed = \"a\"\n",
            "[schedule.x]\nkind = \"command\"\ncommand = \"true\"\nwhen_quiet = \"30m\"\n",
            "[schedule.x]\nkind = \"base-health\"\nevery = \"daily\"\nif_changed = [\"a\"]\n",
            "[schedule.x]\nkind = \"base-health\"\nevery = \"daily\"\nneeds = [\"a\"]\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\nenv = { A = \"b\" }\n",
        ] {
            assert!(parse("star", &bad.parse().unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn max_runners_defaults_to_six_and_is_read() {
        let doc: DocumentMut = "[schedule.a]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\n[schedule.b]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\nmax_runners = 3\n"
            .parse()
            .unwrap();
        let s = parse("p", &doc).unwrap();
        let get = |n: &str| {
            s.iter()
                .find(|x| x.name == n)
                .unwrap()
                .ci
                .clone()
                .unwrap()
                .max_runners
        };
        assert_eq!((get("a"), get("b")), (6, 3));
        let bad: DocumentMut =
            "[schedule.a]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\nmax_runners = 0\n"
                .parse()
                .unwrap();
        assert!(parse("p", &bad).is_err());
    }

    #[test]
    fn request_gap_defaults_to_six_hours_and_is_read() {
        let doc: DocumentMut = "[schedule.a]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\n[schedule.b]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\nrequest_gap = \"2h\"\n"
            .parse()
            .unwrap();
        let s = parse("p", &doc).unwrap();
        let get = |n: &str| {
            s.iter()
                .find(|x| x.name == n)
                .unwrap()
                .ci
                .clone()
                .unwrap()
                .request_gap_ms
        };
        assert_eq!((get("a"), get("b")), (6 * 3_600_000, 2 * 3_600_000));
        let bad: DocumentMut = "[schedule.a]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\nrequest_gap = \"1s\"\n"
            .parse()
            .unwrap();
        assert!(parse("p", &bad).is_err());
    }

    #[test]
    fn an_at_schedule_reads_the_default_max_defer() {
        let get = |body: &str| {
            let doc: DocumentMut =
                format!("[schedule.a]\nkind = \"ci\"\nworkflow = \"a.yml\"\n{body}")
                    .parse()
                    .unwrap();
            parse("p", &doc).unwrap()[0]
                .ci
                .clone()
                .unwrap()
                .max_defer_ms
        };
        assert_eq!(get("at = \"01:00\"\n"), Some(3 * 3_600_000));
        assert_eq!(
            get("at = \"01:00\"\nmax_defer = \"5h\"\n"),
            Some(5 * 3_600_000)
        );
        assert_eq!(get("when_quiet = \"30m\"\n"), None);
    }

    #[test]
    fn max_defer_is_read_on_a_ci_schedule_only() {
        let head = "[schedule.a]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\n";
        let get = |extra: &str| {
            let doc: DocumentMut = format!("{head}{extra}").parse().unwrap();
            parse("p", &doc)
        };
        let ok = get("max_defer = \"4h\"\n").unwrap();
        assert_eq!(ok[0].ci.clone().unwrap().max_defer_ms, Some(4 * 3_600_000));
        assert_eq!(
            get("").unwrap()[0].ci.clone().unwrap().max_defer_ms,
            Some(crate::ci_schedule::DEFAULT_MAX_DEFER_MS)
        );
        assert!(get("max_defer = \"10s\"\n").is_err());
        assert!(get("max_defer = \"never\"\n").is_err());
        let suites: DocumentMut =
            "[schedule.a]\nkind = \"suites\"\nat = \"01:00\"\nmax_defer = \"4h\"\n"
                .parse()
                .unwrap();
        assert!(parse("p", &suites).is_err());
        let cmd: DocumentMut =
            "[schedule.a]\nkind = \"command\"\ncommand = \"true\"\nevery = \"1h\"\nmax_defer = \"4h\"\n"
                .parse()
                .unwrap();
        assert!(parse("p", &cmd).is_err());
    }

    #[test]
    fn a_ci_schedule_reads_all_its_keys() {
        let doc: DocumentMut = r#"
[schedule.nightly]
kind = "ci"
workflow = "gherkin.yml"
inputs = { features = "" }
run_name = "Gherkin: full"
at = "23:00"
paths_from = ".github/workflows/gherkin-smoke.yml"
group_by = "<group>/<leg>"
max_tickets = 4
[schedule.inline]
kind = "ci"
workflow = "slow.yml"
every = "12h"
paths = ["src/**", "Cargo.toml"]
"#
        .parse()
        .unwrap();
        let s = parse("star", &doc).unwrap();
        let n = s.iter().find(|s| s.name == "nightly").unwrap();
        let c = n.ci.as_ref().unwrap();
        assert_eq!(n.every_ms, 24 * 3_600_000);
        assert_eq!(c.at, Some(23 * 60));
        assert_eq!(c.inputs, vec![("features".to_string(), String::new())]);
        assert_eq!(c.max_tickets, 4);
        assert!(c.paths_from.is_some() && c.paths.is_empty());
        let i = s.iter().find(|s| s.name == "inline").unwrap();
        assert_eq!(i.every_ms, 12 * 3_600_000);
        let c = i.ci.as_ref().unwrap();
        assert_eq!((c.paths.len(), c.max_tickets, c.at), (2, 6, None));
        assert!(s.iter().all(|s| s.kind == "ci"));
    }

    #[test]
    fn a_full_test_schedule_reads_both_triggers() {
        let doc: DocumentMut = r#"
[schedule.full]
kind = "ci"
workflow = "ci.yml"
at = "01:00"
when_quiet = "30m"
[schedule.only-quiet]
kind = "ci"
workflow = "ci.yml"
when_quiet = "45m"
"#
        .parse()
        .unwrap();
        let s = parse("mason", &doc).unwrap();
        let f = s
            .iter()
            .find(|s| s.name == "full")
            .unwrap()
            .ci
            .clone()
            .unwrap();
        assert_eq!((f.at, f.when_quiet), (Some(60), Some(30 * 60_000)));
        let q = s.iter().find(|s| s.name == "only-quiet").unwrap();
        let c = q.ci.as_ref().unwrap();
        assert_eq!(
            (c.at, c.when_quiet, c.every),
            (None, Some(45 * 60_000), false)
        );
    }

    #[test]
    fn a_failure_with_an_open_task_is_not_filed_again() {
        let open = [
            (
                TaskId(7),
                "exit-scripts is red on origin/develop: FAILED: scripts/exit/s166.sh",
            ),
            (TaskId(9), "something else"),
        ];
        assert_eq!(
            same_open_title(
                open.iter().copied(),
                "exit-scripts is red on origin/develop: FAILED: scripts/exit/s166.sh"
            ),
            Some(TaskId(7))
        );
        assert_eq!(
            same_open_title(
                open.iter().copied(),
                "exit-scripts is red on origin/develop: FAILED: scripts/exit/s12.sh"
            ),
            None
        );
        // A long title is compared as it is filed, cut to 120 characters.
        let long = format!("x{}", "y".repeat(200));
        let cut: String = long.chars().take(120).collect();
        assert_eq!(
            same_open_title([(TaskId(1), cut.as_str())].into_iter(), &long),
            Some(TaskId(1))
        );
    }

    #[test]
    fn failures_are_named_from_the_output() {
        let tap = "1..3\nok 1 - a\nnot ok 2 - b::c\nnot ok 3 d\n";
        assert_eq!(failures("tap", tap, None, false), vec!["b::c", "d"]);
        assert_eq!(
            failures("tap", "boom\n", None, false),
            vec!["(the command failed without naming a test)"]
        );
        assert!(failures("tap", "ok 1 - a\n", None, true).is_empty());
        assert_eq!(
            failures(
                "lines",
                "ignored",
                Some("src/a.rs:1: x\n\nsrc/b.rs:2: y\n"),
                false
            ),
            vec!["src/a.rs:1: x", "src/b.rs:2: y"]
        );
    }

    #[test]
    fn a_suites_schedule_reads_its_suites_and_both_triggers_and_needs_no_workflow() {
        let doc: DocumentMut = r#"
[schedule.full]
kind = "suites"
at = "01:00"
when_quiet = "30m"
suites = ["cargo-workspace", "exit-scripts"]
[schedule.all]
kind = "suites"
when_quiet = "1h"
"#
        .parse()
        .unwrap();
        let s = parse("mason", &doc).unwrap();
        let f = s.iter().find(|s| s.name == "full").unwrap();
        let c = f.ci.as_ref().unwrap();
        assert_eq!((c.at, c.when_quiet), (Some(60), Some(30 * 60_000)));
        assert_eq!(c.suites, vec!["cargo-workspace", "exit-scripts"]);
        assert_eq!(f.every_ms, 24 * 3_600_000);
        let a = s.iter().find(|s| s.name == "all").unwrap();
        assert!(a.ci.as_ref().unwrap().suites.is_empty());
        for bad in [
            "[schedule.x]\nkind = \"suites\"\n",
            "[schedule.x]\nkind = \"suites\"\nat = \"01:00\"\nevery = \"daily\"\n",
            "[schedule.x]\nkind = \"suites\"\nat = \"01:00\"\nworkflow = \"a.yml\"\n",
            "[schedule.x]\nkind = \"suites\"\nat = \"01:00\"\nsuites = \"a\"\n",
            "[schedule.x]\nkind = \"ci\"\nworkflow = \"a.yml\"\nat = \"01:00\"\nsuites = [\"a\"]\n",
        ] {
            assert!(parse("mason", &bad.parse().unwrap()).is_err(), "{bad}");
        }
    }
}
