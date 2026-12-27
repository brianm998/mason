// SPDX-License-Identifier: GPL-3.0-or-later

//! Introspection (Part 14), as pure functions: telling a permanent error from a transient
//! one, the rule-based detectors, the arithmetic of the digest, whether a landed fix moved
//! its metric, the difference between a baseline and a red base, the checks on what the
//! analyst agent writes, and which triage answers go to the owner for review.
//! No I/O and no clock: the daemon reads the recorded data and passes it in.

use crate::proposal::evidence_ok;
use std::collections::{BTreeMap, BTreeSet};

// ---- recorded attempts -------------------------------------------------------------------

/// One attempt at one step, as recorded when it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub task: u64,
    pub project: String,
    pub step: String,
    /// `green`, `red` or `fail`.
    pub outcome: String,
    pub reason: String,
    /// The reason with numbers, hashes and paths taken out, so equal failures compare equal.
    pub signature: String,
    /// How many times this step had run for the task, this one included (1 is the first try).
    pub retry_n: u32,
    pub at: u64,
}

impl Attempt {
    pub fn failed(&self) -> bool {
        self.outcome == "fail"
    }
    /// A second or later try of a step.
    pub fn is_retry(&self) -> bool {
        self.retry_n >= 2
    }
}

/// A failure reason reduced to what stays the same between occurrences: lower case, with
/// every run of digits or hex, and every path, replaced by `#` or `<path>`.
pub fn signature(reason: &str) -> String {
    let mut words: Vec<String> = vec![];
    for raw in reason.split_whitespace() {
        let w = raw.trim_matches(|c: char| ",;:.()\"'`".contains(c));
        let lower = w.to_lowercase();
        let is_path = lower.contains('/') && !lower.contains(' ');
        let hexish = lower.len() >= 7 && lower.chars().all(|c| c.is_ascii_hexdigit());
        let w = if is_path {
            "<path>".to_string()
        } else if hexish {
            "#".to_string()
        } else {
            let mut out = String::new();
            let mut digits = false;
            for c in lower.chars() {
                if c.is_ascii_digit() {
                    if !digits {
                        out.push('#');
                    }
                    digits = true;
                } else {
                    digits = false;
                    out.push(c);
                }
            }
            out
        };
        if !w.is_empty() {
            words.push(w);
        }
    }
    words.join(" ")
}

/// Words that say a failure will happen again however often it is tried.
const PERMANENT: [&str; 17] = [
    "not found",
    "no such file",
    "does not exist",
    "permission denied",
    "unauthorized",
    "forbidden",
    "authentication",
    "invalid api key",
    "unknown model",
    "not supported",
    "unsupported",
    "no account",
    "is not configured",
    "no command",
    "malformed",
    "invalid",
    "command not found",
];

/// Words that say it may pass by itself. A reason with both is transient: the safer reading,
/// because retrying a transient error is right and calling a permanent one transient only
/// misses a finding.
const TRANSIENT: [&str; 12] = [
    "timed out",
    "timeout",
    "ran out of time",
    "rate limit",
    "usage limit",
    "429",
    "503",
    "502",
    "connection reset",
    "temporarily",
    "try again",
    "overloaded",
];

/// Whether retrying this failure is pointless.
pub fn is_permanent(reason: &str) -> bool {
    let r = reason.to_lowercase();
    !TRANSIENT.iter().any(|t| r.contains(t)) && PERMANENT.iter().any(|p| r.contains(p))
}

/// The agent ended its turn without submitting.
pub fn is_no_result(reason: &str) -> bool {
    reason.contains("without submitting")
}

// ---- metrics ------------------------------------------------------------------------------

/// Every metric a finding may name.
pub const METRICS: [&str; 11] = [
    "retry_loop_rate",
    "no_result_rate",
    "repeat_failure_rate",
    "wait_share",
    "force_skip_rate",
    "landing_idle_ms",
    // The median of a timing series since a fix landed (task 2268): what a `slowdown` names.
    "duration_median_ms",
    "expired_switches",
    "interventions_per_landed",
    "correction_recurrence",
    "tool_error_tasks_per_day",
];

/// The timing series kept as daily rollups (task 2268): name, unit of the value, whether its
/// keys are alternatives whose mix can move (so a pooled rise with no key slower is a mix
/// change), and what the key is.
pub const TIMING_SERIES: [(&str, &str, bool, &str); 10] = [
    ("lead_time", "ms", true, "priority; admitted to landed"),
    (
        "step",
        "ms",
        false,
        "step (explore, develop, test, review, land)",
    ),
    ("wait", "ms", true, "resource; one ended slot or lease wait"),
    ("suite_run", "ms", true, "suite@host; one placed run"),
    ("suite_phase", "ms", false, "suite/phase (build or run)"),
    ("pickup", "ms", true, "suite; GitHub runner pickup delay"),
    (
        "batch",
        "ms",
        false,
        "total; one landing batch, start to finish",
    ),
    (
        "batch_phase",
        "ms",
        false,
        "phase; time a batch spent in it",
    ),
    (
        "daemon_cpu",
        "permille",
        false,
        "masond; one minute's CPU share",
    ),
    (
        "daemon_rss",
        "kib",
        false,
        "masond; resident memory when sampled",
    ),
];

/// The series of a node's load history (task 3826) start with this. They say how busy a node
/// was, so more is not slower: [`slowdowns`] skips them.
pub const NODE_SERIES_PREFIX: &str = "node_";

/// The unit of a timing series (`ms` for one not listed).
pub fn series_unit(series: &str) -> &'static str {
    TIMING_SERIES
        .iter()
        .find(|s| s.0 == series)
        .map_or("ms", |s| s.1)
}

/// Whether a series' keys are alternatives whose mix can move.
pub fn series_pooled(series: &str) -> bool {
    TIMING_SERIES.iter().any(|s| s.0 == series && s.2)
}

pub fn known_metric(m: &str) -> bool {
    METRICS.contains(&m)
}

/// A rate with the numbers behind it: no estimate, `num / den` over `n` samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measure {
    pub num: f64,
    pub den: f64,
    /// How many records the rate is built from.
    pub n: u64,
}

impl Measure {
    pub fn rate(&self) -> f64 {
        if self.den <= 0.0 {
            0.0
        } else {
            self.num / self.den
        }
    }
}

/// What was recorded in a stretch of time: the input of every measure.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub attempts: Vec<Attempt>,
    pub landed: u64,
    pub force_skips: u64,
    pub interventions: u64,
    /// Milliseconds tasks spent waiting on something (a wait reason), and all active time.
    pub wait_ms: u64,
    pub active_ms: u64,
    /// `wait_ms` by what was waited on ("a slot", "the owner", a resource), largest first is
    /// worked out where it is shown.
    pub wait_by: std::collections::BTreeMap<String, u64>,
    /// The `compile` slot count in force now, if known.
    pub compile_cap: Option<u64>,
    /// Task 2102: the texts of the owner's corrections in the window (retry notes, rejection and
    /// cancel reasons), for `correction_recurrence`.
    pub corrections: Vec<String>,
    /// The source keys of the lesson being judged: what its corrections said.
    pub keys: Vec<String>,
    /// Task 2268: the values of a timing series in the window, for `duration_median_ms`.
    pub durations: Vec<u64>,
    /// Task 2273: the failed tool calls recorded in the window, the signature of the finding
    /// being judged (all signatures when `None`) and the window's length, for
    /// `tool_error_tasks_per_day`.
    pub tool_errors: Vec<ToolErr>,
    pub tool_subject: Option<String>,
    pub span_ms: u64,
}

/// Whether a correction says what a lesson's source key says: the key, lower case and with
/// its words in order, is part of the correction. A key with no letters or digits matches nothing.
pub fn correction_matches(text: &str, keys: &[String]) -> bool {
    let norm = |s: &str| {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let t = norm(text);
    keys.iter().any(|k| {
        let k = norm(k);
        !k.is_empty() && t.contains(&k)
    })
}

/// `a slot 70%, the owner 20%, ...`, largest first, at most five.
pub fn wait_breakdown(by: &std::collections::BTreeMap<String, u64>) -> String {
    let total: u64 = by.values().sum();
    if total == 0 {
        return "no breakdown recorded".into();
    }
    let mut v: Vec<(&String, &u64)> = by.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    v.iter()
        .take(5)
        .map(|(k, n)| format!("{k} {:.0}%", **n as f64 * 100.0 / total as f64))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The resource with the longest wait and the compile count in force.
pub fn wait_longest(s: &Stats) -> String {
    let top = s
        .wait_by
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .map_or("none".to_string(), |(k, ms)| format!("{k} ({ms} ms)"));
    let cap = s
        .compile_cap
        .map_or("unknown".to_string(), |n| n.to_string());
    format!("longest wait: {top}; compile slots in force: {cap}")
}

/// A metric's value over `stats`, if it can be measured over a window of recorded data.
/// `landing_idle_ms` and `expired_switches` are snapshots of now, not windows, so a fix to
/// them cannot be checked this way.
pub fn measure(metric: &str, s: &Stats) -> Option<Measure> {
    let n_att = s.attempts.len() as f64;
    let attempts = s.attempts.len() as u64;
    match metric {
        "retry_loop_rate" => Some(Measure {
            num: permanent_retries(&s.attempts) as f64,
            den: n_att,
            n: attempts,
        }),
        "no_result_rate" => Some(Measure {
            num: s
                .attempts
                .iter()
                .filter(|a| is_no_result(&a.reason))
                .count() as f64,
            den: n_att,
            n: attempts,
        }),
        "repeat_failure_rate" => {
            let mut by: BTreeMap<&str, u64> = BTreeMap::new();
            for a in s.attempts.iter().filter(|a| a.failed()) {
                *by.entry(a.signature.as_str()).or_default() += 1;
            }
            let repeated: u64 = by.values().filter(|n| **n >= 3).sum();
            Some(Measure {
                num: repeated as f64,
                den: n_att,
                n: attempts,
            })
        }
        "wait_share" => Some(Measure {
            num: s.wait_ms as f64,
            den: s.active_ms as f64,
            n: s.landed.max(attempts),
        }),
        "force_skip_rate" => Some(Measure {
            num: s.force_skips as f64,
            den: s.landed as f64,
            n: s.landed,
        }),
        "interventions_per_landed" => Some(Measure {
            num: s.interventions as f64,
            den: s.landed as f64,
            n: s.landed,
        }),
        // Corrections that say what a lesson says, per landed task: a lesson works when the
        // owner stops making the correction it was written from.
        "correction_recurrence" => Some(Measure {
            num: s
                .corrections
                .iter()
                .filter(|c| correction_matches(c, &s.keys))
                .count() as f64,
            den: s.landed as f64,
            n: s.landed,
        }),
        // A timing series' median over the window; none without values.
        "duration_median_ms" => median(s.durations.clone()).map(|m| Measure {
            num: m as f64,
            den: 1.0,
            n: s.durations.len() as u64,
        }),
        // Tasks (and owner sessions) that hit the tool error, per day of the window; `n` is
        // the whole days observed, so a fix is judged after `min_samples` days.
        "tool_error_tasks_per_day" => {
            let sources: BTreeSet<&str> = s
                .tool_errors
                .iter()
                .filter(|e| !is_normal_work(e))
                .filter(|e| s.tool_subject.as_ref().is_none_or(|x| *x == e.signature))
                .map(|e| e.source.as_str())
                .collect();
            Some(Measure {
                num: sources.len() as f64,
                den: s.span_ms as f64 / DAY_MS as f64,
                n: s.span_ms / DAY_MS,
            })
        }
        _ => None,
    }
}

const DAY_MS: u64 = 24 * 3600 * 1000;

// ---- tool errors (task 2273) --------------------------------------------------------------

/// One failed tool call an agent made, as recorded in a task's `tool-errors.jsonl`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolErr {
    /// Who hit it: `#123` for a task, `owner session 4` for an owner session.
    pub source: String,
    pub tool: String,
    /// The program a shell call ran; empty for any other tool.
    pub command: String,
    pub exit: Option<i64>,
    /// The error's first telling line, as the agent saw it.
    pub line: String,
    /// [`tool_signature`] of the above.
    pub signature: String,
    pub at: u64,
}

impl ToolErr {
    pub fn new(
        source: &str,
        tool: &str,
        command: &str,
        exit: Option<i64>,
        line: &str,
        at: u64,
    ) -> ToolErr {
        ToolErr {
            source: source.into(),
            tool: tool.into(),
            command: command.into(),
            exit,
            line: line.into(),
            signature: tool_signature(tool, command, exit, line),
            at,
        }
    }
}

/// What stays the same between occurrences of one tool error: the program (or the tool, when
/// the call ran none), the exit code, and the error line through [`signature`], cut to 160
/// characters. `gh exit 4: you are not logged into any github hosts`.
pub fn tool_signature(tool: &str, command: &str, exit: Option<i64>, line: &str) -> String {
    let who = if command.is_empty() { tool } else { command };
    let code = exit.map_or(String::new(), |n| format!(" exit {n}"));
    let s = format!("{who}{code}: {}", signature(line));
    s.chars().take(160).collect::<String>().trim().to_string()
}

/// Tools whose failure is the agent's work: a red `run_check` is the tests it is fixing, and a
/// refused submission is review feedback.
pub const NORMAL_WORK_TOOLS: [&str; 2] = ["mcp__mason__run_check", "mcp__mason__submit_change"];

/// Programs whose exit code 1 is an answer, not an error: no match, files differ, false.
pub const NORMAL_WORK_EXIT1: [&str; 6] = ["grep", "rg", "diff", "cmp", "test", "["];

/// Error lines of work in progress: a failing test, a compile error, an edit or read of a file
/// that is not as the agent guessed. Matched lower case anywhere in the line.
pub const NORMAL_WORK_TEXT: [&str; 13] = [
    "test result: failed",
    "tests failed",
    "failures:",
    "panicked at",
    "assertion",
    "error[e",
    "could not compile",
    "aborting due to",
    "build failed",
    "string to replace not found",
    "file has not been read yet",
    "modified since read",
    "file does not exist",
];

/// Whether a tool error is an agent's normal work and stays out of the `tool_error` rule.
pub fn is_normal_work(e: &ToolErr) -> bool {
    let low = e.line.to_lowercase();
    NORMAL_WORK_TOOLS.contains(&e.tool.as_str())
        || (e.exit == Some(1) && NORMAL_WORK_EXIT1.contains(&e.command.as_str()))
        || NORMAL_WORK_TEXT.iter().any(|t| low.contains(t))
}

/// One signature's tool errors in a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolErrGroup {
    pub signature: String,
    /// Tasks and owner sessions that hit it.
    pub sources: BTreeSet<String>,
    pub count: u64,
    /// The latest error line seen.
    pub sample: String,
    pub tool: String,
}

/// Tool errors grouped by signature, normal work left out: the most tasks first, then the
/// most errors, then the signature.
pub fn group_tool_errors(rows: &[ToolErr]) -> Vec<ToolErrGroup> {
    let mut by: BTreeMap<&str, ToolErrGroup> = BTreeMap::new();
    let mut latest: BTreeMap<&str, u64> = BTreeMap::new();
    for e in rows.iter().filter(|e| !is_normal_work(e)) {
        let g = by
            .entry(e.signature.as_str())
            .or_insert_with(|| ToolErrGroup {
                signature: e.signature.clone(),
                sources: BTreeSet::new(),
                count: 0,
                sample: e.line.clone(),
                tool: e.tool.clone(),
            });
        g.sources.insert(e.source.clone());
        g.count += 1;
        let l = latest.entry(e.signature.as_str()).or_insert(0);
        if e.at >= *l {
            *l = e.at;
            g.sample = e.line.clone();
        }
    }
    let mut out: Vec<ToolErrGroup> = by.into_values().collect();
    out.sort_by(|a, b| {
        b.sources
            .len()
            .cmp(&a.sources.len())
            .then(b.count.cmp(&a.count))
            .then(a.signature.cmp(&b.signature))
    });
    out
}

/// The fewest tasks (or owner sessions) one tool error must reach in the window to be a
/// finding. Decision 2072 explains it.
pub const TOOL_ERROR_SOURCES: usize = 3;

/// The `tool_error` rule: a signature seen in at least `min_sources` tasks or owner sessions in
/// `rows` (a window of `window_ms`) is a finding about `project`, with the tasks, the counts
/// and one sample line.
pub fn detect_tool_errors(
    project: &str,
    rows: &[ToolErr],
    min_sources: usize,
    window_ms: u64,
) -> Vec<Finding> {
    let mut out = vec![];
    for g in group_tool_errors(rows) {
        if g.sources.len() < min_sources.max(1) || g.signature.is_empty() {
            continue;
        }
        let n = g.sources.len();
        out.push(Finding {
            rule: "tool_error".into(),
            subject: g.signature.clone(),
            project: project.into(),
            title: format!("Agents hit the same tool error in {n} tasks: {}", short(&g.signature)),
            body: format!(
                "The same failed tool call, `{}`, came back {} time(s) in {n} task(s) or owner session(s): {}. A failed call like this does not fail the step, so no detector saw it; each agent lost time working around it. The last one said: {:?}. Fix the tool, the node or the setting behind it, or tell agents what to do instead.",
                g.signature,
                g.count,
                list(&g.sources, 8),
                g.sample
            ),
            evidence: format!(
                "tool-errors.jsonl in the task folders of {} ({} error(s), tool {}); look at {}",
                list(&g.sources, 6),
                g.count,
                g.tool,
                pointer("tool_error")
            ),
            metric: "tool_error_tasks_per_day".into(),
            category: String::new(),
            before: Some(Measure {
                num: n as f64,
                den: window_ms as f64 / DAY_MS as f64,
                n: (window_ms / DAY_MS).max(1),
            }),
            impact: estimate("tool_error").0,
            cost: estimate("tool_error").1,
            source_keys: vec![],
        });
    }
    out
}

/// Failed retries of a permanent error.
pub fn permanent_retries(attempts: &[Attempt]) -> usize {
    attempts
        .iter()
        .filter(|a| a.failed() && a.is_retry() && is_permanent(&a.reason))
        .count()
}

// ---- detectors ----------------------------------------------------------------------------

/// The thresholds the detectors use. Decision 0048 explains the defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thresholds {
    /// Retries of one permanent error in one task before it is a loop.
    pub loop_per_task: usize,
    /// Retries of one permanent error across a project in the window.
    pub loop_per_project: usize,
    pub no_result_rate: f64,
    /// Fewest attempts a rate needs before a detector trusts it.
    pub min_samples: u64,
    pub wait_share: f64,
    /// The same failure signature this many times.
    pub same_signature: usize,
    pub force_skips: u64,
    pub landing_idle_ms: u64,
    /// Task 2268 (decision 2070): a timing series is slower when its median or p90 over the
    /// last 24 h is above the trailing 7 days' by more than this share...
    pub slowdown_rise: f64,
    /// ...and by at least this much (for a series in milliseconds).
    pub slowdown_min_ms: u64,
}

impl Default for Thresholds {
    fn default() -> Thresholds {
        Thresholds {
            loop_per_task: 3,
            loop_per_project: 5,
            no_result_rate: 0.3,
            min_samples: 5,
            wait_share: 0.6,
            same_signature: 3,
            force_skips: 3,
            landing_idle_ms: 10 * 60_000,
            slowdown_rise: 0.3,
            slowdown_min_ms: 2 * 60_000,
        }
    }
}

/// The six questions the pipeline review asks, as the category a finding of it names.
pub const CATEGORIES: [&str; 6] = ["stuck", "speed", "narrow", "coverage", "crash", "automate"];

/// What a detector or the pipeline review found. It becomes a proposal with this evidence.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// The rule that found it (`retry_loop`, ...), or `review` (the pipeline review; findings
    /// recorded before it are `analyst`).
    pub rule: String,
    /// Part of the dedupe key: one finding per rule and subject while it is open.
    pub subject: String,
    pub project: String,
    pub title: String,
    pub body: String,
    pub evidence: String,
    /// The metric expected to move once this is fixed. A review finding may leave it empty.
    pub metric: String,
    /// Which of [`CATEGORIES`] a review finding answers; empty for any other.
    pub category: String,
    /// The metric as it stood when found.
    pub before: Option<Measure>,
    /// How much it matters and how big the fix looks, which with the owner's
    /// `[proposals.introspection]` table decide proposed or queued.
    pub impact: crate::proposal::Impact,
    pub cost: crate::proposal::Cost,
    /// The corrections a lesson answers (task 2102); empty for any other finding.
    pub source_keys: Vec<String>,
}

/// What a detector's rule estimates for its findings. Until a rule has a basis for a cheaper
/// estimate every one is high and large, so a table that queues only the small, low ones
/// reaches analyst findings alone.
pub fn estimate(_rule: &str) -> (crate::proposal::Impact, crate::proposal::Cost) {
    (crate::proposal::Impact::High, crate::proposal::Cost::Large)
}

impl Finding {
    /// A finding without evidence is refused. A review finding must name a category and may
    /// name a metric; any other finding must name a known metric.
    pub fn check(&self) -> Result<(), String> {
        if self.title.trim().is_empty() || self.title.chars().count() > 120 {
            return Err("a finding needs a title of 1 to 120 characters".into());
        }
        if self.body.trim().is_empty() {
            return Err("a finding needs a body".into());
        }
        evidence_ok(&self.evidence)?;
        let review = self.rule == "review";
        if review && !CATEGORIES.contains(&self.category.as_str()) && self.category != "lesson" {
            return Err(format!(
                "unknown category {:?}: name one of {}",
                self.category,
                CATEGORIES.join(", ")
            ));
        }
        let optional =
            (review || FOLLOW_UPS.contains(&self.rule.as_str())) && self.metric.is_empty();
        if !optional && !known_metric(&self.metric) {
            return Err(format!(
                "unknown metric {:?}: name one of {}",
                self.metric,
                METRICS.join(", ")
            ));
        }
        Ok(())
    }
}

/// Findings the daemon files from its own totals (task 2102); they name no metric.
pub const FOLLOW_UPS: [&str; 2] = ["rule_expiry", "eval_case"];

/// Where a rule points a reader, so a proposal's evidence names a file.
fn pointer(rule: &str) -> &'static str {
    match rule {
        "retry_loop" | "repeat_failure" => "crates/daemon/src/jobs.rs",
        "no_result" => "crates/daemon/src/jobs.rs",
        "wait_share" => "crates/daemon/src/sched.rs",
        "landing_idle" => "crates/daemon/src/landing.rs",
        "force_skips" => "crates/daemon/src/suites/mod.rs",
        "slowdown" => "crates/daemon/src/timings.rs",
        "tool_error" => "crates/daemon/src/toolerrors.rs",
        _ => "crates/daemon/src/sweep.rs",
    }
}

fn list<T: ToString>(it: impl IntoIterator<Item = T>, max: usize) -> String {
    let all: Vec<String> = it.into_iter().map(|x| x.to_string()).collect();
    let mut s = all.iter().take(max).cloned().collect::<Vec<_>>().join(", ");
    if all.len() > max {
        s += &format!(" and {} more", all.len() - max);
    }
    s
}

/// What the daily detectors look at besides attempts.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// Tasks waiting to land right now, and how long each project's landing queue has idled.
    pub landing_ready: u64,
    pub landing_idle_ms: u64,
    /// `suite -> times it was skipped by force` in the window.
    pub force_skips: BTreeMap<String, u64>,
    /// Switches (overrides, quarantine) still present after their expiry.
    pub expired_switches: Vec<String>,
}

/// Run every detector over a window of one project's recorded data. The order is fixed so
/// the same history always gives the same findings.
pub fn detect(project: &str, s: &Stats, f: &Facts, t: &Thresholds) -> Vec<Finding> {
    let mut out = vec![];
    let mk = |rule: &str,
              subject: String,
              title: String,
              body: String,
              evidence: String,
              metric: &str,
              before: Option<Measure>| Finding {
        rule: rule.into(),
        subject,
        project: project.into(),
        title,
        body,
        evidence: format!("{evidence}; look at {}", pointer(rule)),
        metric: metric.into(),
        category: String::new(),
        before,
        impact: estimate(rule).0,
        cost: estimate(rule).1,
        source_keys: vec![],
    };

    // A retry loop on a permanent error: the same permanent failure retried again and again.
    let mut per_task: BTreeMap<(u64, &str), Vec<&Attempt>> = BTreeMap::new();
    let mut per_sig: BTreeMap<&str, Vec<&Attempt>> = BTreeMap::new();
    for a in s
        .attempts
        .iter()
        .filter(|a| a.failed() && a.is_retry() && is_permanent(&a.reason))
    {
        per_task
            .entry((a.task, a.signature.as_str()))
            .or_default()
            .push(a);
        per_sig.entry(a.signature.as_str()).or_default().push(a);
    }
    let mut looped: BTreeSet<&str> = BTreeSet::new();
    for ((task, sig), rows) in &per_task {
        if rows.len() >= t.loop_per_task {
            looped.insert(sig);
            let _ = task;
        }
    }
    for (sig, rows) in &per_sig {
        if rows.len() >= t.loop_per_project {
            looped.insert(sig);
        }
    }
    for sig in looped {
        let rows = &per_sig[sig];
        let tasks: BTreeSet<u64> = rows.iter().map(|a| a.task).collect();
        let step = &rows[0].step;
        out.push(mk(
            "retry_loop",
            sig.to_string(),
            format!("Retry loop on a permanent error: {}", short(sig)),
            format!(
                "Step `{step}` was retried {} times after failing with {:?}, an error no retry can fix, in task(s) {}. Retrying a permanent error wastes a slot and a session each time; a step should fail at once, or ask, when the reason will not change.",
                rows.len(),
                rows[0].reason,
                list(tasks.iter().map(|t| format!("#{t}")), 6)
            ),
            format!(
                "step_attempts rows {} (retry_n {}) in the store",
                list(rows.iter().map(|a| format!("task {} step {}", a.task, a.step)), 4),
                list(rows.iter().map(|a| a.retry_n), 6)
            ),
            "retry_loop_rate",
            measure("retry_loop_rate", s),
        ));
    }

    // The same failure signature, at least `same_signature` times (not already a loop above).
    let mut by_sig: BTreeMap<&str, Vec<&Attempt>> = BTreeMap::new();
    for a in s.attempts.iter().filter(|a| a.failed()) {
        by_sig.entry(a.signature.as_str()).or_default().push(a);
    }
    for (sig, rows) in by_sig {
        let is_loop = is_permanent(&rows[0].reason)
            && rows.iter().filter(|a| a.is_retry()).count() >= t.loop_per_task;
        if rows.len() >= t.same_signature
            && !sig.is_empty()
            && !is_no_result(&rows[0].reason)
            && !is_loop
        {
            out.push(mk(
                "repeat_failure",
                sig.to_string(),
                format!("The same failure {} times: {}", rows.len(), short(sig)),
                format!(
                    "Step `{}` failed {} times with the same reason, {:?}. Repeating failures with one signature usually means a cause nobody has fixed.",
                    rows[0].step,
                    rows.len(),
                    rows[0].reason
                ),
                format!(
                    "step_attempts rows for tasks {} in the store",
                    list(rows.iter().map(|a| format!("#{}", a.task)), 6)
                ),
                "repeat_failure_rate",
                measure("repeat_failure_rate", s),
            ));
        }
    }

    // Step no-result rate.
    if let Some(m) = measure("no_result_rate", s) {
        if m.n >= t.min_samples && m.rate() > t.no_result_rate {
            out.push(mk(
                "no_result",
                String::new(),
                format!("Agents end their turn without a result in {:.0}% of attempts", m.rate() * 100.0),
                format!(
                    "{} of {} step attempts in the window ended with the agent not submitting; the threshold is {:.0}%.",
                    m.num, m.den, t.no_result_rate * 100.0
                ),
                format!("step_attempts rows with \"without submitting\" ({} of {})", m.num, m.den),
                "no_result_rate",
                Some(m),
            ));
        }
    }

    // Share of time spent waiting.
    if let Some(m) = measure("wait_share", s) {
        if s.active_ms > 0 && m.n >= t.min_samples && m.rate() > t.wait_share {
            out.push(mk(
                "wait_share",
                String::new(),
                format!("Tasks spend {:.0}% of their time waiting", m.rate() * 100.0),
                format!(
                    "{} ms of {} ms active time was spent waiting on a resource, a slot or the owner; the threshold is {:.0}%.",
                    s.wait_ms, s.active_ms, t.wait_share * 100.0
                ),
                format!(
                    "wait events in the event log: {} ms waiting of {} ms; by what was waited on: {}; {}",
                    s.wait_ms,
                    s.active_ms,
                    wait_breakdown(&s.wait_by),
                    wait_longest(s)
                ),
                "wait_share",
                Some(m),
            ));
        }
    }

    // Ready tasks waiting while the landing queue idles.
    if f.landing_ready > 0 && f.landing_idle_ms >= t.landing_idle_ms {
        out.push(mk(
            "landing_idle",
            String::new(),
            "Tasks wait to land while the landing queue idles".to_string(),
            format!(
                "{} task(s) are ready to land and the landing queue has been idle for {} ms (threshold {} ms).",
                f.landing_ready, f.landing_idle_ms, t.landing_idle_ms
            ),
            format!("landing queue idle {} ms with {} ready", f.landing_idle_ms, f.landing_ready),
            "landing_idle_ms",
            Some(Measure {
                num: f.landing_idle_ms as f64,
                den: 1.0,
                n: 1,
            }),
        ));
    }

    // Frequent force-skips of one suite.
    for (suite, n) in &f.force_skips {
        if *n >= t.force_skips {
            out.push(mk(
                "force_skips",
                suite.clone(),
                format!("Suite {suite} is force-skipped again and again"),
                format!("Suite `{suite}` was skipped by force {n} times in the window (threshold {}). Either the suite is wrong for the work, or something makes it fail that should be fixed.", t.force_skips),
                format!("debts for suite:{suite} ({n} in the window) in the store"),
                "force_skip_rate",
                measure("force_skip_rate", s),
            ));
        }
    }

    // Switches that expired and are still there.
    if !f.expired_switches.is_empty() {
        out.push(mk(
            "expired_switches",
            String::new(),
            "Switches are past their expiry and still there".to_string(),
            format!(
                "These overrides expired and have not been removed or renewed: {}.",
                list(&f.expired_switches, 6)
            ),
            format!("expired entries: {}", list(&f.expired_switches, 6)),
            "expired_switches",
            Some(Measure {
                num: f.expired_switches.len() as f64,
                den: 1.0,
                n: 1,
            }),
        ));
    }
    out
}

fn short(s: &str) -> String {
    let t: String = s.chars().take(70).collect();
    t.trim().to_string()
}

// ---- closing the loop ---------------------------------------------------------------------

/// What the cycle after a fix landed says about it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// Not enough recorded data since the fix landed to say.
    Pending {
        have: u64,
        need: u64,
    },
    Worked {
        before: f64,
        after: f64,
    },
    DidntHelp {
        before: f64,
        after: f64,
    },
    /// A duration is back within [`RECOVERED_MARGIN`] of its baseline (task 2269).
    Recovered {
        before: f64,
        after: f64,
        baseline: f64,
    },
    /// A duration improved by at least [`PARTIAL_GAIN`] of its gap but is not back.
    Partial {
        before: f64,
        after: f64,
        baseline: f64,
    },
    /// A duration improved by less than that, or got worse.
    NoChange {
        before: f64,
        after: f64,
        baseline: f64,
    },
    /// The metric has no windowed measure, so no verdict can be computed.
    Unmeasured,
}

/// The fraction by which a metric must fall for a fix to count as having worked.
pub const WORKED_DROP: f64 = 0.5;

/// A fix worked if, with at least `min_samples` recorded since it landed, the metric fell by
/// at least half. Anything else, with enough data, did not help.
pub fn verdict(before: Option<Measure>, after: Option<Measure>, min_samples: u64) -> Verdict {
    let (Some(b), Some(a)) = (before, after) else {
        return Verdict::Unmeasured;
    };
    if a.n < min_samples {
        return Verdict::Pending {
            have: a.n,
            need: min_samples,
        };
    }
    let (rb, ra) = (b.rate(), a.rate());
    if rb > 0.0 && ra <= rb * (1.0 - WORKED_DROP) {
        Verdict::Worked {
            before: rb,
            after: ra,
        }
    } else {
        Verdict::DidntHelp {
            before: rb,
            after: ra,
        }
    }
}

/// A duration is recovered when the after-window median is at most this far above the baseline
/// from before the regression: 10% is inside the day-to-day spread of a median, so a series back
/// to its usual noise counts, and a regression of the 30% that `slowdown_rise` flags does not.
pub const RECOVERED_MARGIN: f64 = 0.10;
/// A duration is partly recovered when it closed at least this fraction of the gap between the
/// regressed value and the baseline: a third is clearly more than noise, and below it the fix is
/// treated as having done nothing, so a revert is proposed.
pub const PARTIAL_GAIN: f64 = 1.0 / 3.0;

/// Metrics that are durations and take [`duration_verdict`] instead of [`verdict`].
pub fn is_duration_metric(metric: &str) -> bool {
    metric == "duration_median_ms"
}

/// The baseline a slowdown finding carries in its `source_keys`, as `baseline:<value>`.
pub fn baseline_key(v: f64) -> String {
    format!("baseline:{v}")
}

/// The baseline stored by [`baseline_key`] in a finding's `source_keys` (one key per line).
pub fn baseline_of(source_keys: &str) -> Option<f64> {
    source_keys
        .lines()
        .find_map(|l| l.strip_prefix("baseline:"))
        .and_then(|v| v.trim().parse().ok())
        .filter(|v: &f64| v.is_finite() && *v > 0.0)
}

/// The verdict for a duration: the after-window median against the baseline from before the
/// regression, not against the value when it was found. `found` is the value when found.
pub fn duration_verdict(
    found: Option<Measure>,
    baseline: f64,
    after: Option<Measure>,
    min_samples: u64,
) -> Verdict {
    let (Some(b), Some(a)) = (found, after) else {
        return Verdict::Unmeasured;
    };
    if a.n < min_samples {
        return Verdict::Pending {
            have: a.n,
            need: min_samples,
        };
    }
    let (before, after) = (b.rate(), a.rate());
    if after <= baseline * (1.0 + RECOVERED_MARGIN) {
        return Verdict::Recovered {
            before,
            after,
            baseline,
        };
    }
    let gap = before - baseline;
    if gap > 0.0 && before - after >= gap * PARTIAL_GAIN {
        Verdict::Partial {
            before,
            after,
            baseline,
        }
    } else {
        Verdict::NoChange {
            before,
            after,
            baseline,
        }
    }
}

impl Verdict {
    pub fn sentence(&self, metric: &str) -> String {
        match self {
            Verdict::Pending { have, need } => {
                format!("waiting for data: {have} of {need} samples of {metric} since it landed")
            }
            Verdict::Worked { before, after } => {
                format!("this fix worked: {metric} went from {before:.3} to {after:.3}")
            }
            Verdict::DidntHelp { before, after } => {
                format!("this fix didn't help: {metric} went from {before:.3} to {after:.3}")
            }
            Verdict::Recovered {
                before,
                after,
                baseline,
            } => format!(
                "this fix recovered it: {metric} went from {before:.0} to {after:.0}, baseline {baseline:.0}"
            ),
            Verdict::Partial {
                before,
                after,
                baseline,
            } => format!(
                "this fix helped in part: {metric} went from {before:.0} to {after:.0}, baseline {baseline:.0}; {:.0} of the gap is left",
                after - baseline
            ),
            Verdict::NoChange {
                before,
                after,
                baseline,
            } => format!(
                "this fix changed little: {metric} went from {before:.0} to {after:.0}, baseline {baseline:.0}"
            ),
            Verdict::Unmeasured => {
                format!("{metric} is a snapshot and has no window to compare; check it by hand")
            }
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Verdict::Pending { .. } => "pending",
            Verdict::Worked { .. } => "worked",
            Verdict::DidntHelp { .. } => "didnt_help",
            Verdict::Recovered { .. } => "recovered",
            Verdict::Partial { .. } => "partial",
            Verdict::NoChange { .. } => "no_change",
            Verdict::Unmeasured => "unmeasured",
        }
    }
}

// ---- the digest's arithmetic --------------------------------------------------------------

/// The median of recorded values, or `None` for none. For an even count, the mean of the
/// middle two.
pub fn median(mut v: Vec<u64>) -> Option<u64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    let m = v.len() / 2;
    Some(if v.len() % 2 == 1 {
        v[m]
    } else {
        (v[m - 1] + v[m]) / 2
    })
}

/// The 90th percentile of recorded values by the nearest-rank rule (the smallest value that at
/// least 90% of the values are not above), or `None` for none.
pub fn p90(mut v: Vec<u64>) -> Option<u64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    let rank = (v.len() * 9).div_ceil(10).max(1);
    Some(v[rank - 1])
}

/// The class of a send-back, from the reason the event records: `test_red`, `build_red`,
/// `conflict`, `weakening` or `other`. (A wait on a red the base has too is not a send-back; the
/// digest counts those as `base_red` from the waits.)
pub fn send_back_class(reason: &str) -> &'static str {
    let r = reason.to_ascii_lowercase();
    if r.contains("conflict") {
        "conflict"
    } else if r.contains("weaken") || r.contains("weakening") {
        "weakening"
    } else if r.contains("build of") || r.contains("build is red") || r.contains("building") {
        "build_red"
    } else if r.contains(" red")
        || r.contains("failing")
        || r.contains("failed")
        || r.contains("tests")
    {
        "test_red"
    } else {
        "other"
    }
}

/// `a / b`, or `None` if `b` is zero (no division by zero, no made-up zero).
pub fn per(a: u64, b: u64) -> Option<f64> {
    (b > 0).then(|| a as f64 / b as f64)
}

// ---- base health --------------------------------------------------------------------------

/// The tests failing now that the baseline did not list: the only ones that file tasks.
pub fn new_failures(current: &[String], baseline: &[String]) -> Vec<String> {
    let known: BTreeSet<&str> = baseline.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    current
        .iter()
        .filter(|t| !known.contains(t.as_str()) && seen.insert(t.as_str()))
        .cloned()
        .collect()
}

// ---- schedules ----------------------------------------------------------------------------

/// `daily`, `weekly`, `hourly` or a number with `m`, `h` or `d`, as milliseconds.
pub fn parse_every(s: &str) -> Option<u64> {
    const MIN: u64 = 60_000;
    match s.trim() {
        "hourly" => return Some(60 * MIN),
        "daily" | "nightly" => return Some(24 * 60 * MIN),
        "weekly" => return Some(7 * 24 * 60 * MIN),
        _ => {}
    }
    let t = s.trim();
    let (num, unit) = t.split_at(t.len().checked_sub(1)?);
    let n: u64 = num.parse().ok().filter(|n| *n >= 1)?;
    match unit {
        "s" => Some(n * 1000),
        "m" => Some(n * MIN),
        "h" => Some(n * 60 * MIN),
        "d" => Some(n * 24 * 60 * MIN),
        _ => None,
    }
}

/// Is a schedule due? One that never ran is due at once.
pub fn due(last_run: Option<u64>, now: u64, every_ms: u64) -> bool {
    last_run.is_none_or(|l| now.saturating_sub(l) >= every_ms)
}

// ---- the analyst's output -----------------------------------------------------------------

/// A finding the pipeline review wrote, before it is checked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub title: String,
    pub body: String,
    pub evidence: String,
    /// One of [`CATEGORIES`].
    pub category: String,
    /// Optional: one of [`METRICS`].
    pub metric: String,
    /// `low` or `high`; empty means high.
    pub severity: String,
    /// `small` or `large`; empty means large.
    pub cost: String,
    /// A lesson: phrases its source corrections have in common (task 2102).
    pub source_keys: Vec<String>,
}

/// At most this many source keys are kept on a finding.
pub const MAX_KEYS: usize = 6;

/// Turn the review's drafts into findings; every one that fails its check is refused, with
/// the reason, and nothing from it is kept.
pub fn accept_drafts(project: &str, drafts: &[Draft]) -> (Vec<Finding>, Vec<(String, String)>) {
    let (mut ok, mut refused) = (vec![], vec![]);
    for d in drafts {
        use crate::proposal::{Cost, Impact};
        let impact = match d.severity.trim() {
            "" => Impact::High,
            o => match Impact::parse(o) {
                Some(i) => i,
                None => {
                    refused.push((
                        d.title.clone(),
                        format!("severity {o:?} is not known: use low or high"),
                    ));
                    continue;
                }
            },
        };
        let cost = match d.cost.trim() {
            "" => Cost::Large,
            o => match Cost::parse(o) {
                Some(c) => c,
                None => {
                    refused.push((
                        d.title.clone(),
                        format!("cost {o:?} is not known: use small or large"),
                    ));
                    continue;
                }
            },
        };
        let f = Finding {
            rule: "review".into(),
            subject: crate::proposal::normalise(&d.title),
            project: project.into(),
            title: d.title.trim().into(),
            body: d.body.trim().into(),
            evidence: d.evidence.trim().into(),
            metric: d.metric.trim().into(),
            category: d.category.trim().into(),
            before: None,
            impact,
            cost,
            source_keys: d
                .source_keys
                .iter()
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty())
                .take(MAX_KEYS)
                .collect(),
        };
        match f.check() {
            Ok(()) => ok.push(f),
            Err(why) => refused.push((d.title.clone(), why)),
        }
    }
    (ok, refused)
}

// ---- triage -------------------------------------------------------------------------------

/// Whether the answer to question `id` is queued for the owner's review: a fixed share,
/// chosen by a hash of the id so the same question is always in or out, and every answer
/// the triage agent was unsure of. With `percent` of 100 all are reviewed.
pub fn sample_for_review(id: u64, percent: u32, unsure: bool) -> bool {
    if unsure {
        return true;
    }
    let h = id.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 33;
    (h % 100) < u64::from(percent.min(100))
}

// ---- what the pipeline learns (task 2102) -------------------------------------------------

/// How long a rule may go without a hit before it is proposed for removal.
pub const RULE_IDLE_MS: u64 = 30 * 24 * 3_600_000;
/// Blocks of one rule before the owner's overrides of it count.
pub const MIN_BLOCKS: u64 = 3;

/// What was recorded about one rule in the window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleUse {
    pub id: String,
    /// Hits of any action in the window.
    pub hits: u64,
    /// Hits that blocked an edit, and how many of those the owner then wrote against in a
    /// retry note that names the rule.
    pub blocks: u64,
    pub overridden: u64,
}

/// Rules to propose removing, each with the reason. `observed_ms` is how long rule hits have
/// been recorded: a rule is not called idle on less than [`RULE_IDLE_MS`] of history.
pub fn rules_to_retire(uses: &[RuleUse], observed_ms: u64) -> Vec<(String, String)> {
    let mut out = vec![];
    for u in uses {
        if u.hits == 0 && observed_ms >= RULE_IDLE_MS {
            out.push((u.id.clone(), "it had no hits in 30 days".to_string()));
        } else if u.blocks >= MIN_BLOCKS && u.overridden * 2 >= u.blocks {
            out.push((
                u.id.clone(),
                format!(
                    "{} of its {} blocks were overridden by the owner's retry notes",
                    u.overridden, u.blocks
                ),
            ));
        }
    }
    out
}

/// How far the critic's estimates were from the working time that followed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EstimateError {
    pub n: u64,
    /// Mean of (actual - predicted) minutes: positive means the critic was too optimistic.
    pub mean_error_min: f64,
    /// Mean of |actual - predicted| minutes.
    pub mean_abs_error_min: f64,
}

/// The error of `(predicted, actual)` minute pairs; `None` when there are none.
pub fn estimate_error(pairs: &[(f64, f64)]) -> Option<EstimateError> {
    if pairs.is_empty() {
        return None;
    }
    let n = pairs.len() as f64;
    Some(EstimateError {
        n: pairs.len() as u64,
        mean_error_min: pairs.iter().map(|(p, a)| a - p).sum::<f64>() / n,
        mean_abs_error_min: pairs.iter().map(|(p, a)| (a - p).abs()).sum::<f64>() / n,
    })
}

impl EstimateError {
    pub fn sentence(&self) -> String {
        format!(
            "critic estimates: {} task(s), off by {:.0} min on average ({}{:.0} min, {})",
            self.n,
            self.mean_abs_error_min,
            if self.mean_error_min >= 0.0 { "+" } else { "" },
            self.mean_error_min,
            if self.mean_error_min >= 0.0 {
                "tasks took longer than predicted"
            } else {
                "tasks took less than predicted"
            }
        )
    }
}

/// The share of shadow routing choices where the measured preference agreed with the choice
/// made; `None` when none were logged.
pub fn agreement_rate(agreed: u64, total: u64) -> Option<f64> {
    (total > 0).then(|| agreed as f64 / total as f64)
}

// ---- slowdowns (task 2268) ----------------------------------------------------------------

/// An hour and a day in milliseconds.
pub const HOUR_MS: u64 = 3_600_000;
const SLOW_DAY_MS: u64 = 24 * HOUR_MS;
/// The trailing window the last 24 h are compared with, in days.
pub const BASELINE_DAYS: u64 = 7;
/// Changes from this long before a slowdown's start hour...
pub const CAUSE_BEFORE_MS: u64 = 3 * HOUR_MS;
/// ...to this long after it are listed as candidate causes.
pub const CAUSE_AFTER_MS: u64 = HOUR_MS;
/// At most this many candidate causes are listed, the nearest to the start.
pub const MAX_CAUSES: usize = 12;

/// One recorded value of a timing series: a run time, a wait, a CPU share. `value` is in the
/// series' unit ([`series_unit`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimingSample {
    pub at: u64,
    /// The project's name; empty for the daemon's own series.
    pub project: String,
    pub series: String,
    pub key: String,
    pub value: u64,
}

/// One day of one series and key: the daily rollup the store keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimingRollup {
    /// The day's start, in milliseconds (UTC).
    pub day: u64,
    pub project: String,
    pub series: String,
    pub key: String,
    pub n: u64,
    pub median: u64,
    pub p90: u64,
    pub sum: u64,
}

/// The daily rollups of `samples`, by day, project, series and key.
pub fn rollups(samples: &[TimingSample]) -> Vec<TimingRollup> {
    let mut by: BTreeMap<(u64, &str, &str, &str), Vec<u64>> = BTreeMap::new();
    for s in samples {
        by.entry((
            s.at / SLOW_DAY_MS * SLOW_DAY_MS,
            &s.project,
            &s.series,
            &s.key,
        ))
        .or_default()
        .push(s.value);
    }
    by.into_iter()
        .map(|((day, p, series, key), v)| TimingRollup {
            day,
            project: p.into(),
            series: series.into(),
            key: key.into(),
            n: v.len() as u64,
            sum: v.iter().sum(),
            median: median(v.clone()).unwrap_or(0),
            p90: p90(v).unwrap_or(0),
        })
        .collect()
}

/// How many values, their median and their 90th percentile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub n: u64,
    pub median: u64,
    pub p90: u64,
}

impl Summary {
    pub fn of(v: &[u64]) -> Summary {
        Summary {
            n: v.len() as u64,
            median: median(v.to_vec()).unwrap_or(0),
            p90: p90(v.to_vec()).unwrap_or(0),
        }
    }
}

/// The two shapes of a slowdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// The same work got slower: one key's own values rose.
    Slower,
    /// The mix moved: the series as a whole rose while no key with enough samples did (more
    /// runs of a slow key, more suites picked, more work on the slow host).
    Mix,
}

/// One key's figures on both sides: `before` over the trailing days, `after` the last 24 h.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyShift {
    pub key: String,
    pub before: Summary,
    pub after: Summary,
}

/// A series that got slower, when it started, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slowdown {
    pub project: String,
    pub series: String,
    /// The key that got slower; `*` for a mix change of the whole series.
    pub key: String,
    pub shape: Shape,
    pub before: Summary,
    pub after: Summary,
    /// The hour (its start, UTC) where the series moved.
    pub start: u64,
    /// The figures of each key: the one key for [`Shape::Slower`], every key for [`Shape::Mix`].
    pub keys: Vec<KeyShift>,
}

impl Slowdown {
    /// The finding's subject: `series:key`.
    pub fn subject(&self) -> String {
        format!("{}:{}", self.series, self.key)
    }
}

/// The smallest rise that counts, in the unit of the series: durations use
/// `slowdown_min_ms`; a CPU share 5 points; resident memory 100 MiB.
pub fn slowdown_floor(unit: &str, th: &Thresholds) -> u64 {
    match unit {
        "permille" => 50,
        "kib" => 100 * 1024,
        _ => th.slowdown_min_ms,
    }
}

fn rose(b: &Summary, a: &Summary, floor: u64, rise: f64) -> bool {
    let up = |x: u64, y: u64| y as f64 > x as f64 * (1.0 + rise) && y.saturating_sub(x) >= floor;
    up(b.median, a.median) || up(b.p90, a.p90)
}

/// The hour where a series moved up: of the hour boundaries with values on both sides, the one
/// that splits `(at, value)` points into an earlier and a later run with the least squared
/// error, the later run higher on average. The earliest wins a tie. `None` when no boundary
/// has a higher run after it.
pub fn change_hour(points: &[(u64, u64)]) -> Option<u64> {
    let mut p = points.to_vec();
    p.sort_unstable();
    let n = p.len();
    let mut pre = vec![(0f64, 0f64)];
    for (_, v) in &p {
        let (s, q) = pre[pre.len() - 1];
        let v = *v as f64;
        pre.push((s + v, q + v * v));
    }
    let sse = |i: usize, j: usize| {
        let c = (j - i) as f64;
        let s = pre[j].0 - pre[i].0;
        (pre[j].1 - pre[i].1 - s * s / c).max(0.0)
    };
    let mut best: Option<(f64, u64)> = None;
    for i in 1..n {
        let h = p[i].0 / HOUR_MS * HOUR_MS;
        if p[i - 1].0 >= h {
            continue;
        }
        let left = pre[i].0 / i as f64;
        let right = (pre[n].0 - pre[i].0) / (n - i) as f64;
        if right <= left {
            continue;
        }
        let cost = sse(0, i) + sse(i, n);
        if best.is_none_or(|(c, _)| cost < c - 1e-9 * c.abs().max(1.0)) {
            best = Some((cost, h));
        }
    }
    best.map(|b| b.1)
}

/// Compare the last 24 h before `now` with the [`BASELINE_DAYS`] before that, per project,
/// series and key. A key is slower when both sides have `min_samples` values, its median or
/// p90 rose by more than `slowdown_rise` and at least the floor ([`slowdown_floor`]), and its
/// last `min_samples` values are still that far up (a slow spell that recovered is not
/// reported). A series whose keys are alternatives ([`series_pooled`]) and that rose as a
/// whole with no key slower is a mix change.
pub fn slowdowns(samples: &[TimingSample], now: u64, th: &Thresholds) -> Vec<Slowdown> {
    let recent = now.saturating_sub(SLOW_DAY_MS);
    let base = now.saturating_sub((BASELINE_DAYS + 1) * SLOW_DAY_MS);
    type Points = Vec<(u64, u64)>;
    let mut groups: BTreeMap<(&str, &str), BTreeMap<&str, Points>> = BTreeMap::new();
    let timed = |s: &&TimingSample| {
        s.at >= base && s.at <= now && !s.series.starts_with(NODE_SERIES_PREFIX)
    };
    for s in samples.iter().filter(timed) {
        groups
            .entry((&s.project, &s.series))
            .or_default()
            .entry(&s.key)
            .or_default()
            .push((s.at, s.value));
    }
    let min = th.min_samples.max(1) as usize;
    let split = |pts: &[(u64, u64)]| -> (Vec<(u64, u64)>, Vec<u64>, Vec<u64>) {
        let mut pts = pts.to_vec();
        pts.sort_unstable();
        let before = pts.iter().filter(|p| p.0 < recent).map(|p| p.1).collect();
        let after = pts.iter().filter(|p| p.0 >= recent).map(|p| p.1).collect();
        (pts, before, after)
    };
    let mut out = vec![];
    for ((project, series), keys) in &groups {
        let floor = slowdown_floor(series_unit(series), th);
        let judge = |pts: &[(u64, u64)]| -> Option<(Summary, Summary, u64)> {
            let (pts, before, after) = split(pts);
            if before.len() < min || after.len() < min {
                return None;
            }
            let (b, a) = (Summary::of(&before), Summary::of(&after));
            let last = Summary::of(&after[after.len() - min..]);
            if !(rose(&b, &a, floor, th.slowdown_rise) && rose(&b, &last, floor, th.slowdown_rise))
            {
                return None;
            }
            let start = change_hour(&pts).unwrap_or(recent / HOUR_MS * HOUR_MS);
            Some((b, a, start))
        };
        let shift = |k: &str, pts: &[(u64, u64)]| {
            let (_, before, after) = split(pts);
            KeyShift {
                key: k.to_string(),
                before: Summary::of(&before),
                after: Summary::of(&after),
            }
        };
        let mut slower = false;
        for (k, pts) in keys {
            if let Some((before, after, start)) = judge(pts) {
                slower = true;
                out.push(Slowdown {
                    project: project.to_string(),
                    series: series.to_string(),
                    key: k.to_string(),
                    shape: Shape::Slower,
                    before,
                    after,
                    start,
                    keys: vec![shift(k, pts)],
                });
            }
        }
        if series_pooled(series) && !slower && keys.len() > 1 {
            let all: Vec<(u64, u64)> = keys.values().flatten().copied().collect();
            if let Some((before, after, start)) = judge(&all) {
                out.push(Slowdown {
                    project: project.to_string(),
                    series: series.to_string(),
                    key: "*".into(),
                    shape: Shape::Mix,
                    before,
                    after,
                    start,
                    keys: keys.iter().map(|(k, pts)| shift(k, pts)).collect(),
                });
            }
        }
    }
    out
}

/// Something that changed at a moment: a daemon takeover, a project reload or config edit, a
/// task of MASON's own landing, a node or placement-mode change, a heat hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub at: u64,
    pub kind: String,
    pub what: String,
}

/// The changes near `start` (from [`CAUSE_BEFORE_MS`] before to [`CAUSE_AFTER_MS`] after),
/// the [`MAX_CAUSES`] nearest, in time order. Listed, never blamed.
pub fn candidates(changes: &[Change], start: u64) -> Vec<Change> {
    let mut v: Vec<Change> = changes
        .iter()
        .filter(|c| c.at + CAUSE_BEFORE_MS >= start && c.at <= start + CAUSE_AFTER_MS)
        .cloned()
        .collect();
    v.sort_by_key(|c| (c.at.abs_diff(start), c.at));
    v.truncate(MAX_CAUSES);
    v.sort_by_key(|c| c.at);
    v
}

/// Days since 1970-01-01 to (year, month, day).
pub(crate) fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// `2026-12-10 09:55 UTC`.
pub fn utc_minute(ms: u64) -> String {
    let (y, m, d) = civil((ms / SLOW_DAY_MS) as i64);
    let rem = ms % SLOW_DAY_MS;
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / HOUR_MS,
        rem % HOUR_MS / 60_000
    )
}

/// A value in its series' unit, for a person.
pub fn fmt_value(v: u64, unit: &str) -> String {
    match unit {
        "permille" => format!("{:.1}%", v as f64 / 10.0),
        "kib" => format!("{:.0} MiB", v as f64 / 1024.0),
        _ if v >= HOUR_MS => format!("{:.1} h", v as f64 / HOUR_MS as f64),
        _ if v >= 60_000 => format!("{:.1} min", v as f64 / 60_000.0),
        _ => format!("{:.1} s", v as f64 / 1000.0),
    }
}

/// A slowdown as a finding: rule `slowdown`, subject `series:key`, the metric the median of the
/// series (as it stood when found), and the candidate causes in the body.
pub fn slowdown_finding(
    project: &str,
    s: &Slowdown,
    causes: &[Change],
    th: &Thresholds,
    tz_min: i32,
) -> Finding {
    let unit = series_unit(&s.series);
    let f = |v: u64| fmt_value(v, unit);
    // The body is read back by an agent and a parser, so it stays UTC; the title is for the
    // owner, in their zone.
    let since = utc_minute(s.start);
    let since_local = crate::local_time::date_hm(s.start, tz_min);
    let mut title = match s.shape {
        Shape::Slower => format!(
            "Slower {} `{}`: median {} to {} since {since_local}",
            s.series,
            s.key,
            f(s.before.median),
            f(s.after.median)
        ),
        Shape::Mix => format!(
            "The mix of {} moved: median {} to {} since {since_local}",
            s.series,
            f(s.before.median),
            f(s.after.median)
        ),
    };
    if title.chars().count() > 120 {
        title = title.chars().take(117).collect::<String>() + "...";
    }
    let what = TIMING_SERIES
        .iter()
        .find(|x| x.0 == s.series)
        .map_or("", |x| x.3);
    let mut body = format!(
        "Timing series `{}` (key: {what}){}. Over the last 24 h its median was {} (p90 {}, {} values) against {} (p90 {}, {} values) over the {BASELINE_DAYS} days before. The threshold is a rise of more than {:.0}% and at least {}.\n\nIt moved at **{since}**: the hour that best splits the values into a lower and a higher run, not the hour it crossed the threshold.\n\n",
        s.series,
        if s.key == "*" { String::new() } else { format!(", key `{}`", s.key) },
        f(s.after.median),
        f(s.after.p90),
        s.after.n,
        f(s.before.median),
        f(s.before.p90),
        s.before.n,
        th.slowdown_rise * 100.0,
        f(slowdown_floor(unit, th)),
    );
    match s.shape {
        Shape::Slower => body += &format!(
            "**Shape: the same work got slower.** The values of `{}` itself rose; a change in how often it runs does not explain it.\n\n",
            s.key
        ),
        Shape::Mix => {
            body += "**Shape: the mix moved.** No key with enough values got slower on its own, but the series as a whole did: more runs of a slow key, more suites picked, or more work on a slow host. Per key, runs per day over the trailing days and in the last 24 h, and the median before and after:\n\n";
            for k in &s.keys {
                body += &format!(
                    "- `{}`: {:.1}/day to {}/day, median {} to {}\n",
                    k.key,
                    k.before.n as f64 / BASELINE_DAYS as f64,
                    k.after.n,
                    f(k.before.median),
                    f(k.after.median)
                );
            }
            body += "\n";
        }
    }
    if causes.is_empty() {
        body += "No change was recorded from 3 h before the start to 1 h after it (takeovers, reloads and config edits, MASON's own landed tasks, node and placement-mode changes, heat holds).";
    } else {
        body += "Changes recorded from 3 h before the start to 1 h after it, listed as candidates; nothing here is blamed:\n\n";
        for c in causes {
            body += &format!("- {} {}: {}\n", utc_minute(c.at), c.kind, c.what);
        }
    }
    Finding {
        rule: "slowdown".into(),
        subject: s.subject(),
        project: project.into(),
        title,
        body,
        evidence: format!(
            "timing_samples rows of {} for project {:?} in the store ({} in the trailing days, {} in the last 24 h) and their daily timing_rollups; look at {}",
            s.subject(),
            s.project,
            s.before.n,
            s.after.n,
            pointer("slowdown")
        ),
        metric: "duration_median_ms".into(),
        category: String::new(),
        before: Some(Measure {
            num: s.after.median as f64,
            den: 1.0,
            n: s.after.n,
        }),
        impact: estimate("slowdown").0,
        cost: estimate("slowdown").1,
        source_keys: vec![baseline_key(s.before.median as f64)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn att(task: u64, outcome: &str, reason: &str, retry_n: u32, at: u64) -> Attempt {
        Attempt {
            task,
            project: "p".into(),
            step: "develop".into(),
            outcome: outcome.into(),
            reason: reason.into(),
            signature: signature(reason),
            retry_n,
            at,
        }
    }

    #[test]
    fn signatures_ignore_numbers_paths_and_hashes() {
        assert_eq!(
            signature("Cannot open /tmp/x/42/log.txt: no such file (code 2)"),
            signature("cannot open /var/y/7/log.txt: no such file (code 13)")
        );
        assert_ne!(signature("model not found"), signature("quota exceeded"));
        assert_eq!(signature("failed at deadbeef12"), "failed at #");
    }

    #[test]
    fn permanent_and_transient_errors_are_told_apart() {
        assert!(is_permanent("the agent failed: unknown model fable-9"));
        assert!(is_permanent("permission denied"));
        assert!(!is_permanent("request timed out: not found in cache"));
        assert!(!is_permanent("rate limit, try again"));
        assert!(!is_permanent("something odd"));
    }

    fn loop_stats(n: u32) -> Stats {
        Stats {
            attempts: (1..=n)
                .map(|i| {
                    att(
                        3,
                        "fail",
                        "the agent failed: unknown model m-x",
                        i,
                        u64::from(i),
                    )
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_retry_loop_on_a_permanent_error_is_found() {
        let found = detect(
            "p",
            &loop_stats(5),
            &Facts::default(),
            &Thresholds::default(),
        );
        let f = found
            .iter()
            .find(|f| f.rule == "retry_loop")
            .expect("found");
        assert_eq!(f.metric, "retry_loop_rate");
        assert!(f.check().is_ok(), "{:?}", f.check());
        // retry_n 2..=5 are retries: 4 of 5 attempts
        let b = f.before.unwrap();
        assert_eq!((b.num, b.den), (4.0, 5.0));
    }

    #[test]
    fn two_retries_are_not_a_loop_and_transient_errors_never_are() {
        let found = detect(
            "p",
            &loop_stats(3),
            &Facts::default(),
            &Thresholds::default(),
        );
        assert!(found.iter().all(|f| f.rule != "retry_loop"));
        let mut s = loop_stats(8);
        for a in &mut s.attempts {
            a.reason = "the step ran out of time".into();
            a.signature = signature(&a.reason);
        }
        let found = detect("p", &s, &Facts::default(), &Thresholds::default());
        assert!(found.iter().all(|f| f.rule != "retry_loop"));
    }

    #[test]
    fn every_part_14_example_has_a_rule() {
        let mut s = Stats {
            attempts: (0..10)
                .map(|i| {
                    att(
                        i,
                        "fail",
                        "the agent ended its turn 3 times without submitting",
                        1,
                        i,
                    )
                })
                .collect(),
            wait_ms: 900,
            active_ms: 1000,
            landed: 10,
            ..Default::default()
        };
        s.attempts
            .push(att(20, "fail", "build broke at link", 1, 1));
        s.attempts
            .push(att(21, "fail", "build broke at link", 1, 2));
        s.attempts
            .push(att(22, "fail", "build broke at link", 1, 3));
        let f = Facts {
            landing_ready: 2,
            landing_idle_ms: 20 * 60_000,
            force_skips: [("slow".to_string(), 4)].into(),
            expired_switches: vec!["quarantine api::flaky".into()],
        };
        let rules: BTreeSet<String> = detect("p", &s, &f, &Thresholds::default())
            .into_iter()
            .map(|f| f.rule)
            .collect();
        for r in [
            "no_result",
            "wait_share",
            "repeat_failure",
            "landing_idle",
            "force_skips",
            "expired_switches",
        ] {
            assert!(rules.contains(r), "missing {r}: {rules:?}");
        }
        let looped = detect(
            "p",
            &loop_stats(5),
            &Facts::default(),
            &Thresholds::default(),
        );
        assert!(looped.iter().any(|f| f.rule == "retry_loop"));
    }

    #[test]
    fn the_wait_evidence_names_the_longest_wait_and_the_compile_count() {
        let mut s = Stats::default();
        s.wait_by.insert("compile".into(), 900);
        s.wait_by.insert("test-suite".into(), 400);
        s.compile_cap = Some(3);
        let t = wait_longest(&s);
        assert!(
            t.contains("compile (900 ms)") && t.contains("in force: 3"),
            "{t}"
        );
        assert!(wait_longest(&Stats::default()).contains("none"));
    }

    #[test]
    fn findings_need_evidence_and_a_known_metric() {
        let mut f = detect(
            "p",
            &loop_stats(5),
            &Facts::default(),
            &Thresholds::default(),
        )
        .remove(0);
        assert!(f.check().is_ok());
        f.evidence = "it feels slow somewhere".into();
        assert!(f.check().is_err());
        f.evidence = "step_attempts in jobs.rs:10 shows the loop".into();
        f.metric = "vibes".into();
        assert!(f.check().unwrap_err().contains("unknown metric"));
        f.metric = "wait_share".into();
        f.evidence = String::new();
        assert!(f.check().is_err());
    }

    #[test]
    fn the_verdict_needs_data_and_a_halving() {
        let m = |num, den, n| Some(Measure { num, den, n });
        let before = m(4.0, 5.0, 5);
        assert_eq!(
            verdict(before, m(0.0, 3.0, 3), 5),
            Verdict::Pending { have: 3, need: 5 }
        );
        assert!(matches!(
            verdict(before, m(0.0, 8.0, 8), 5),
            Verdict::Worked { .. }
        ));
        assert!(matches!(
            verdict(before, m(4.0, 8.0, 8), 5),
            Verdict::DidntHelp { .. }
        ));
        // exactly half counts; a metric that was already zero cannot have been fixed
        assert!(matches!(
            verdict(m(1.0, 2.0, 2), m(1.0, 4.0, 4), 4),
            Verdict::Worked { .. }
        ));
        assert!(matches!(
            verdict(m(0.0, 5.0, 5), m(0.0, 8.0, 8), 5),
            Verdict::DidntHelp { .. }
        ));
        assert_eq!(verdict(None, m(0.0, 8.0, 8), 5), Verdict::Unmeasured);
        assert!(Verdict::Worked {
            before: 0.8,
            after: 0.0
        }
        .sentence("retry_loop_rate")
        .contains("this fix worked"));
        assert!(Verdict::DidntHelp {
            before: 0.8,
            after: 0.8
        }
        .sentence("retry_loop_rate")
        .contains("this fix didn't help"));
    }

    #[test]
    fn a_send_back_reason_is_put_in_a_class() {
        assert_eq!(
            send_back_class("suite `cargo-workspace` is red"),
            "test_red"
        );
        assert_eq!(
            send_back_class("the build of suite `compose-clients` is red"),
            "build_red"
        );
        assert_eq!(
            send_back_class("the branch conflicts with origin/develop in: a.rs"),
            "conflict"
        );
        assert_eq!(send_back_class("the change weakens a check"), "weakening");
        assert_eq!(send_back_class("a gate failed"), "test_red");
        assert_eq!(send_back_class("the reviewer wants another look"), "other");
    }

    #[test]
    fn digest_arithmetic_makes_nothing_up() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![5, 1, 9]), Some(5));
        assert_eq!(median(vec![2, 4]), Some(3));
        assert_eq!(per(3, 0), None);
        assert_eq!(p90(vec![]), None);
        assert_eq!(p90(vec![7]), Some(7));
        // Nearest rank: ten values, the ninth smallest; eleven, the tenth.
        assert_eq!(p90((1..=10).collect()), Some(9));
        assert_eq!(p90((1..=11).rev().collect()), Some(10));
        assert_eq!(p90(vec![1, 1, 1, 1, 1, 1, 1, 1, 1, 100]), Some(1));
        assert_eq!(per(3, 2), Some(1.5));
    }

    #[test]
    fn only_new_failures_are_new() {
        let base: Vec<String> = vec!["a".into(), "b".into()];
        let now: Vec<String> = vec!["b".into(), "c".into(), "c".into(), "a".into()];
        assert_eq!(new_failures(&now, &base), vec!["c".to_string()]);
        assert!(new_failures(&base, &base).is_empty());
    }

    #[test]
    fn schedules_parse_and_come_due() {
        assert_eq!(parse_every("daily"), Some(86_400_000));
        assert_eq!(parse_every("6h"), Some(21_600_000));
        assert_eq!(parse_every("30m"), Some(1_800_000));
        assert_eq!(parse_every("0h"), None);
        assert_eq!(parse_every("soon"), None);
        assert!(due(None, 5, 100));
        assert!(!due(Some(10), 50, 100));
        assert!(due(Some(10), 110, 100));
    }

    #[test]
    fn the_analyst_is_held_to_the_same_rules() {
        let good = Draft {
            title: "Reviews wait for a slot".into(),
            body: "Review steps queue behind develop.".into(),
            evidence: "crates/daemon/src/sched.rs:120 ranks review below develop".into(),
            category: "speed".into(),
            metric: "wait_share".into(),
            ..Default::default()
        };
        let no_evidence = Draft {
            evidence: "I think so".into(),
            ..good.clone()
        };
        let bad_metric = Draft {
            metric: "happiness".into(),
            ..good.clone()
        };
        let (ok, refused) = accept_drafts("p", &[good, no_evidence, bad_metric]);
        assert_eq!(ok.len(), 1);
        assert_eq!(refused.len(), 2);
        assert!(refused[1].1.contains("unknown metric"));
    }

    #[test]
    fn a_review_finding_names_a_category_and_may_leave_the_metric_out() {
        let draft = |category: &str, evidence: &str| Draft {
            title: "No test covers the takeover".into(),
            body: "A takeover is never exercised.".into(),
            evidence: evidence.into(),
            category: category.into(),
            ..Default::default()
        };
        let ev = "crates/daemon/src/update.rs:771 has no test";
        for c in CATEGORIES {
            let (ok, refused) = accept_drafts("p", &[draft(c, ev)]);
            assert_eq!((ok.len(), refused.len()), (1, 0), "{c}: {refused:?}");
            assert_eq!(ok[0].category, c);
        }
        let (ok, refused) = accept_drafts("p", &[draft("coverage", ev)]);
        assert_eq!((ok.len(), refused.len()), (1, 0));
        assert!(ok[0].metric.is_empty());
        let (ok, refused) = accept_drafts("p", &[draft("morale", ev), draft("", ev)]);
        assert!(ok.is_empty());
        assert!(
            refused.iter().all(|r| r.1.contains("unknown category")),
            "{refused:?}"
        );
        let (ok, refused) =
            accept_drafts("p", &[draft("coverage", ""), draft("crash", "it broke")]);
        assert!(ok.is_empty());
        assert_eq!(refused.len(), 2);
    }

    #[test]
    fn a_detector_finding_still_needs_a_metric() {
        let mut f = accept_drafts(
            "p",
            &[Draft {
                title: "Reviews wait for a slot".into(),
                body: "b".into(),
                evidence: "crates/daemon/src/sched.rs:120 ranks review below develop".into(),
                category: "speed".into(),
                ..Default::default()
            }],
        )
        .0
        .remove(0);
        f.rule = "wait_share".into();
        assert!(f.check().unwrap_err().contains("unknown metric"));
    }

    #[test]
    fn a_draft_gives_severity_and_cost_and_absent_means_high_and_large() {
        use crate::proposal::{Cost, Impact};
        let d = |sev: &str, cost: &str| Draft {
            title: "Reviews wait for a slot".into(),
            body: "Review steps queue behind develop.".into(),
            evidence: "crates/daemon/src/sched.rs:120 ranks review below develop".into(),
            category: "speed".into(),
            metric: "wait_share".into(),
            severity: sev.into(),
            cost: cost.into(),
            ..Default::default()
        };
        let (ok, refused) = accept_drafts("p", &[d("", ""), d("low", "small")]);
        assert!(refused.is_empty());
        assert_eq!((ok[0].impact, ok[0].cost), (Impact::High, Cost::Large));
        assert_eq!((ok[1].impact, ok[1].cost), (Impact::Low, Cost::Small));
        let (ok, refused) = accept_drafts("p", &[d("urgent", ""), d("", "tiny")]);
        assert!(ok.is_empty());
        assert!(refused[0].1.contains("severity"), "{refused:?}");
        assert!(refused[1].1.contains("cost"), "{refused:?}");
    }

    #[test]
    fn a_correction_matches_a_lesson_key_by_its_words() {
        let keys = vec!["Run cargo fmt".to_string()];
        assert!(correction_matches(
            "please, run  cargo-fmt before you submit",
            &keys
        ));
        assert!(!correction_matches("run clippy", &keys));
        assert!(!correction_matches(
            "anything",
            &["".to_string(), "--".to_string()]
        ));
    }

    #[test]
    fn correction_recurrence_counts_matching_corrections_per_landed_task() {
        let s = Stats {
            landed: 4,
            corrections: vec![
                "run cargo fmt".into(),
                "use tabs".into(),
                "Run cargo fmt!".into(),
            ],
            keys: vec!["cargo fmt".into()],
            ..Default::default()
        };
        let m = measure("correction_recurrence", &s).unwrap();
        assert_eq!((m.num, m.den, m.n), (2.0, 4.0, 4));
        assert!(known_metric("correction_recurrence"));
        let after = Stats {
            corrections: vec![],
            ..s.clone()
        };
        let v = verdict(Some(m), measure("correction_recurrence", &after), 3);
        assert!(matches!(v, Verdict::Worked { .. }), "{v:?}");
    }

    #[test]
    fn a_lesson_that_did_not_cut_its_corrections_did_not_help() {
        let mk = |n: usize| Stats {
            landed: 4,
            corrections: vec!["run cargo fmt".to_string(); n],
            keys: vec!["cargo fmt".into()],
            ..Default::default()
        };
        let v = verdict(
            measure("correction_recurrence", &mk(2)),
            measure("correction_recurrence", &mk(2)),
            3,
        );
        assert!(matches!(v, Verdict::DidntHelp { .. }), "{v:?}");
    }

    #[test]
    fn idle_and_overridden_rules_are_retired_but_not_on_short_history() {
        let uses = vec![
            RuleUse {
                id: "idle".into(),
                ..Default::default()
            },
            RuleUse {
                id: "busy".into(),
                hits: 5,
                blocks: 1,
                overridden: 0,
            },
            RuleUse {
                id: "ignored".into(),
                hits: 4,
                blocks: 4,
                overridden: 3,
            },
            RuleUse {
                id: "few".into(),
                hits: 2,
                blocks: 2,
                overridden: 2,
            },
        ];
        let ids = |v: Vec<(String, String)>| v.into_iter().map(|x| x.0).collect::<Vec<_>>();
        assert_eq!(
            ids(rules_to_retire(&uses, RULE_IDLE_MS)),
            ["idle", "ignored"]
        );
        assert_eq!(ids(rules_to_retire(&uses, RULE_IDLE_MS - 1)), ["ignored"]);
    }

    #[test]
    fn the_estimate_error_is_the_mean_gap_between_predicted_and_actual() {
        assert_eq!(estimate_error(&[]), None);
        let e = estimate_error(&[(30.0, 50.0), (60.0, 50.0)]).unwrap();
        assert_eq!(
            (e.n, e.mean_error_min, e.mean_abs_error_min),
            (2, 5.0, 15.0)
        );
        assert!(e.sentence().contains("longer than predicted"));
        assert_eq!(agreement_rate(0, 0), None);
        assert_eq!(agreement_rate(3, 4), Some(0.75));
    }

    #[test]
    fn detector_findings_are_estimated_high_and_large() {
        use crate::proposal::{Cost, Impact};
        assert_eq!(estimate("retry_loop"), (Impact::High, Cost::Large));
    }

    #[test]
    fn wait_breakdown_orders_by_share() {
        let mut by = std::collections::BTreeMap::new();
        assert_eq!(wait_breakdown(&by), "no breakdown recorded");
        by.insert("the owner".to_string(), 25);
        by.insert("a slot".to_string(), 75);
        assert_eq!(wait_breakdown(&by), "a slot 75%, the owner 25%");
    }

    #[test]
    fn triage_samples_are_a_stable_share_and_unsure_ones_always() {
        let n = (0..1000)
            .filter(|i| sample_for_review(*i, 20, false))
            .count();
        assert!((120..=280).contains(&n), "{n}");
        assert_eq!(
            sample_for_review(7, 20, false),
            sample_for_review(7, 20, false)
        );
        assert!(sample_for_review(7, 0, true));
        assert!(!sample_for_review(7, 0, false));
        assert!((0..50).all(|i| sample_for_review(i, 100, false)));
    }

    // ---- duration verdicts (task 2269) ----

    fn dm(v: f64, n: u64) -> Option<Measure> {
        Some(Measure {
            num: v,
            den: 1.0,
            n,
        })
    }

    #[test]
    fn a_duration_back_to_baseline_is_recovered() {
        // Found at 40, baseline 20: 22 is within 10%, though not a halving.
        let v = duration_verdict(dm(40.0, 9), 20.0, dm(22.0, 9), 5);
        assert!(matches!(v, Verdict::Recovered { .. }), "{v:?}");
        assert_eq!(v.name(), "recovered");
    }

    #[test]
    fn a_duration_halfway_is_partial_and_worse_or_flat_is_no_change() {
        let v = duration_verdict(dm(40.0, 9), 20.0, dm(30.0, 9), 5);
        assert!(matches!(v, Verdict::Partial { .. }), "{v:?}");
        assert!(v.sentence("m").contains("10 of the gap"));
        for after in [40.0, 55.0, 35.0] {
            let v = duration_verdict(dm(40.0, 9), 20.0, dm(after, 9), 5);
            assert!(matches!(v, Verdict::NoChange { .. }), "{after}: {v:?}");
        }
        assert!(matches!(
            duration_verdict(dm(40.0, 2), 20.0, dm(30.0, 2), 5),
            Verdict::Pending { .. }
        ));
    }

    #[test]
    fn a_rate_keeps_the_halving_rule() {
        assert!(matches!(
            verdict(dm(8.0, 8), dm(4.0, 8), 5),
            Verdict::Worked { .. }
        ));
        assert!(matches!(
            verdict(dm(8.0, 8), dm(5.0, 8), 5),
            Verdict::DidntHelp { .. }
        ));
    }

    #[test]
    fn the_baseline_travels_in_the_source_keys() {
        assert_eq!(baseline_of(&baseline_key(1200.0)), Some(1200.0));
        assert_eq!(baseline_of("a\nbaseline:7\nb"), Some(7.0));
        assert_eq!(baseline_of("lesson words"), None);
        assert!(is_duration_metric("duration_median_ms"));
        assert!(!is_duration_metric("retries_per_day"));
    }

    // ---- slowdowns (task 2268) ----

    const H: u64 = HOUR_MS;
    const D: u64 = 24 * HOUR_MS;
    /// 2026-12-01 00:00 UTC.
    const D0: u64 = 20_788 * D;

    fn ts(at: u64, series: &str, key: &str, value: u64) -> TimingSample {
        TimingSample {
            at,
            project: "p".into(),
            series: series.into(),
            key: key.into(),
            value,
        }
    }

    /// One `step:test` value every hour (at :07) from `D0` up to `until`.
    fn steady(until: u64, value: u64) -> Vec<TimingSample> {
        (0..)
            .map(|i| D0 + i * H + 7 * 60_000)
            .take_while(|at| *at < until)
            .map(|at| ts(at, "step", "test", value))
            .collect()
    }

    #[test]
    fn a_step_that_doubled_from_a_known_hour_is_found_with_that_hour() {
        let now = D0 + 8 * D + 22 * H;
        let start = D0 + 8 * D + 10 * H;
        let mut s = steady(start, 600_000);
        // Every 20 minutes from 10:05, twice as long.
        s.extend(
            (0..)
                .map(|i| start + 5 * 60_000 + i * 20 * 60_000)
                .take_while(|at| *at <= now)
                .map(|at| ts(at, "step", "test", 1_200_000)),
        );
        let th = Thresholds::default();
        let found = slowdowns(&s, now, &th);
        assert_eq!(found.len(), 1, "{found:?}");
        let f = &found[0];
        assert_eq!((f.shape, f.key.as_str()), (Shape::Slower, "test"));
        assert_eq!(f.start, start);
        assert_eq!((f.before.median, f.after.median), (600_000, 1_200_000));
        assert_eq!(utc_minute(f.start), "2026-12-09 10:00 UTC");
        let changes = vec![
            Change {
                at: start - 5 * 60_000,
                kind: "takeover".into(),
                what: "masond aaaa to bbbb".into(),
            },
            Change {
                at: start - 6 * H,
                kind: "takeover".into(),
                what: "too early".into(),
            },
        ];
        let causes = candidates(&changes, f.start);
        assert_eq!(causes.len(), 1);
        let finding = slowdown_finding("p", f, &causes, &th, 0);
        assert!(finding.check().is_ok(), "{:?}", finding.check());
        assert_eq!(
            (finding.rule.as_str(), finding.subject.as_str()),
            ("slowdown", "step:test")
        );
        assert_eq!(finding.metric, "duration_median_ms");
        // The title is in the owner's zone; at offset 0 it says UTC.
        assert!(
            finding.title.ends_with("since 2026-12-09 10:00 UTC"),
            "{}",
            finding.title
        );
        let local = slowdown_finding("p", f, &causes, &th, -480);
        assert!(
            local.title.ends_with("since 2026-12-09 02:00"),
            "{}",
            local.title
        );
        // The body stays UTC for the agent and the parser, whatever the offset.
        assert!(
            local.body.contains("**2026-12-09 10:00 UTC**"),
            "{}",
            local.body
        );
        assert!(
            finding.body.contains("2026-12-09 10:00 UTC"),
            "{}",
            finding.body
        );
        assert!(
            finding
                .body
                .contains("2026-12-09 09:55 UTC takeover: masond aaaa to bbbb"),
            "{}",
            finding.body
        );
        assert!(finding.body.contains("the same work got slower"));
        assert!(!finding.body.contains("too early"));
    }

    #[test]
    fn more_runs_of_a_slow_key_is_a_mix_change() {
        let now = D0 + 8 * D;
        let mut s = vec![];
        // Seven days before: four runs a day of each suite.
        for day in 0..7 {
            for i in 0..4 {
                let at = D0 + (day + 1) * D - 20 * H + i * 4 * H;
                s.push(ts(at, "suite_run", "a@n", 600_000));
                s.push(ts(at + H, "suite_run", "b@n", 3_600_000));
            }
        }
        // The last 24 h: the same times per run, three times as many runs of the slow suite.
        for i in 0..4 {
            let at = now - 20 * H + i * 5 * H;
            s.push(ts(at, "suite_run", "a@n", 600_000));
            for j in 1..=3 {
                s.push(ts(at + j * H, "suite_run", "b@n", 3_600_000));
            }
        }
        let found = slowdowns(&s, now, &Thresholds::default());
        assert_eq!(found.len(), 1, "{found:?}");
        let f = &found[0];
        assert_eq!((f.shape, f.key.as_str()), (Shape::Mix, "*"));
        let b = f.keys.iter().find(|k| k.key == "b@n").unwrap();
        assert_eq!((b.before.n, b.after.n), (28, 12));
        assert_eq!((b.before.median, b.after.median), (3_600_000, 3_600_000));
        let finding = slowdown_finding("p", f, &[], &Thresholds::default(), 0);
        assert_eq!(finding.subject, "suite_run:*");
        assert!(finding.body.contains("the mix moved"), "{}", finding.body);
        assert!(
            finding.body.contains("`b@n`: 4.0/day to 12/day"),
            "{}",
            finding.body
        );
        // A series whose keys are not alternatives is never a mix change.
        let steps: Vec<TimingSample> = s
            .iter()
            .map(|x| TimingSample {
                series: "step".into(),
                ..x.clone()
            })
            .collect();
        assert!(slowdowns(&steps, now, &Thresholds::default()).is_empty());
    }

    #[test]
    fn too_few_samples_find_nothing() {
        let now = D0 + 8 * D + 22 * H;
        // Plenty before, three in the last 24 h.
        let mut s = steady(now - D, 600_000);
        s.extend((0..3).map(|i| ts(now - 3 * H + i * H, "step", "test", 1_800_000)));
        assert!(slowdowns(&s, now, &Thresholds::default()).is_empty());
        // Enough after, too few before.
        let few: Vec<TimingSample> = (0..3)
            .map(|i| ts(now - 2 * D + i * H, "step", "test", 600_000))
            .chain((0..8).map(|i| ts(now - 10 * H + i * H, "step", "test", 1_800_000)))
            .collect();
        assert!(slowdowns(&few, now, &Thresholds::default()).is_empty());
    }

    #[test]
    fn a_slow_spell_that_recovered_is_not_reported() {
        let now = D0 + 8 * D + 22 * H;
        // A slow day three days ago, inside the trailing window.
        let s: Vec<TimingSample> = steady(now, 600_000)
            .into_iter()
            .map(|mut x| {
                if x.at >= now - 4 * D && x.at < now - 3 * D {
                    x.value = 1_800_000;
                }
                x
            })
            .collect();
        assert!(slowdowns(&s, now, &Thresholds::default()).is_empty());
        // Slow from 20 h ago to 10 h ago, then back: most of the last 24 h was slow, but the
        // latest values are not.
        let s: Vec<TimingSample> = steady(now, 600_000)
            .into_iter()
            .map(|mut x| {
                if x.at >= now - 20 * H && x.at < now - 6 * H {
                    x.value = 1_800_000;
                }
                x
            })
            .collect();
        assert!(slowdowns(&s, now, &Thresholds::default()).is_empty());
    }

    #[test]
    fn a_small_absolute_rise_is_not_a_slowdown() {
        let now = D0 + 8 * D + 22 * H;
        // 30 s to 60 s doubles, but stays under the 2 minute floor.
        let s: Vec<TimingSample> = steady(now, 30_000)
            .into_iter()
            .map(|mut x| {
                if x.at >= now - 12 * H {
                    x.value = 60_000;
                }
                x
            })
            .collect();
        assert!(slowdowns(&s, now, &Thresholds::default()).is_empty());
    }

    #[test]
    fn rollups_are_per_day_and_key() {
        let s = vec![
            ts(D0 + H, "step", "test", 10),
            ts(D0 + 2 * H, "step", "test", 30),
            ts(D0 + 3 * H, "step", "test", 20),
            ts(D0 + D + H, "step", "test", 5),
            ts(D0 + H, "step", "review", 7),
        ];
        let r = rollups(&s);
        assert_eq!(r.len(), 3);
        let t = r.iter().find(|x| x.day == D0 && x.key == "test").unwrap();
        assert_eq!((t.n, t.median, t.p90, t.sum), (3, 20, 30, 60));
        assert_eq!(series_unit("daemon_cpu"), "permille");
        assert!(series_pooled("suite_run") && !series_pooled("step"));
    }

    #[test]
    fn the_duration_metric_is_the_median_of_the_window() {
        let s = Stats {
            durations: vec![5, 1, 9],
            ..Default::default()
        };
        let m = measure("duration_median_ms", &s).unwrap();
        assert_eq!((m.num, m.den, m.n), (5.0, 1.0, 3));
        assert!(measure("duration_median_ms", &Stats::default()).is_none());
        assert!(known_metric("duration_median_ms"));
        assert_eq!(utc_minute(0), "1970-01-01 00:00 UTC");
    }

    // ---- tool errors (task 2273) ----

    fn gh(task: u64, at: u64) -> ToolErr {
        ToolErr::new(
            &format!("#{task}"),
            "Bash",
            "gh",
            Some(4),
            &format!("You are not logged into any GitHub hosts. Run gh auth login (pid {task})"),
            at,
        )
    }

    #[test]
    fn a_tool_error_signature_drops_numbers_and_paths() {
        assert_eq!(gh(1, 0).signature, gh(2, 9).signature);
        assert_eq!(
            gh(1, 0).signature,
            "gh exit 4: you are not logged into any github hosts run gh auth login pid #"
        );
        let a = ToolErr::new("#1", "Bash", "ls", Some(2), "ls: /w/t1/x: No such file", 0);
        let b = ToolErr::new("#2", "Bash", "ls", Some(2), "ls: /w/t9/y: No such file", 0);
        assert_eq!(a.signature, b.signature);
        let mcp = ToolErr::new("#1", "mcp__mason__fetch_ci", "", None, "HTTP 403", 0);
        assert_eq!(mcp.signature, "mcp__mason__fetch_ci: http #");
    }

    #[test]
    fn a_tool_error_in_three_tasks_is_a_finding_and_in_two_is_not() {
        let day = 24 * 3600 * 1000;
        let two = vec![gh(1, 1), gh(1, 2), gh(2, 3)];
        assert!(detect_tool_errors("mason", &two, TOOL_ERROR_SOURCES, day).is_empty());
        let mut three = two.clone();
        three.push(gh(3, 4));
        let f = detect_tool_errors("mason", &three, TOOL_ERROR_SOURCES, day);
        assert_eq!(f.len(), 1);
        let f = &f[0];
        assert_eq!(f.rule, "tool_error");
        assert_eq!(f.subject, gh(1, 0).signature);
        assert!(f.body.contains("#1, #2, #3"), "{}", f.body);
        assert!(f.body.contains("4 time(s)"), "{}", f.body);
        assert_eq!(f.before.unwrap().rate(), 3.0);
        f.check().unwrap();
        // An owner session counts as one more source.
        let mut mixed = two;
        mixed.push(ToolErr {
            source: "owner session 7".into(),
            ..gh(9, 5)
        });
        assert_eq!(
            detect_tool_errors("mason", &mixed, TOOL_ERROR_SOURCES, day).len(),
            1
        );
    }

    #[test]
    fn normal_work_is_left_out_of_the_tool_error_rule() {
        let day = 24 * 3600 * 1000;
        let test = |t: u64| {
            ToolErr::new(
                &format!("#{t}"),
                "Bash",
                "cargo",
                Some(101),
                "test result: FAILED. 3 passed; 1 failed",
                0,
            )
        };
        let rows: Vec<ToolErr> = (1..=5)
            .map(test)
            .chain((1..=5).map(|t| ToolErr::new(&format!("#{t}"), "Bash", "grep", Some(1), "", 0)))
            .chain((1..=5).map(|t| {
                ToolErr::new(
                    &format!("#{t}"),
                    "mcp__mason__run_check",
                    "",
                    None,
                    "check red: 2 tests failed",
                    0,
                )
            }))
            .collect();
        assert!(rows.iter().all(is_normal_work));
        assert!(detect_tool_errors("mason", &rows, TOOL_ERROR_SOURCES, day).is_empty());
        // grep with a real error (exit 2) is not normal work.
        assert!(!is_normal_work(&ToolErr::new(
            "#1",
            "Bash",
            "grep",
            Some(2),
            "grep: bad regex",
            0
        )));
        // The xcodebuild shim's refusal is not normal work.
        assert!(!is_normal_work(&ToolErr::new(
            "#1",
            "Bash",
            "xcodebuild",
            Some(69),
            "refusing to run a UI test bundle under MASON_TASK",
            0
        )));
    }

    #[test]
    fn the_tool_error_rate_is_tasks_per_day_for_the_subject() {
        let day = 24 * 3600 * 1000;
        let other = ToolErr::new("#8", "Bash", "xcodebuild", Some(69), "refused", 0);
        let s = Stats {
            tool_errors: vec![gh(1, 0), gh(2, 0), gh(2, 1), other],
            tool_subject: Some(gh(1, 0).signature),
            span_ms: 2 * day,
            ..Default::default()
        };
        let m = measure("tool_error_tasks_per_day", &s).unwrap();
        assert_eq!((m.num, m.den, m.n), (2.0, 2.0, 2));
        assert_eq!(m.rate(), 1.0);
        // After a fix: none in five days is a worked verdict.
        let after = Stats {
            tool_subject: Some(gh(1, 0).signature),
            span_ms: 5 * day,
            ..Default::default()
        };
        let a = measure("tool_error_tasks_per_day", &after);
        assert_eq!(verdict(Some(m), a, 5).name(), "worked");
    }
}
