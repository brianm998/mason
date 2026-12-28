// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3814: a job of the base branch's CI that GitHub found no runner for says nothing about
//! the code, so the watch reruns it (decision 3559): at most [`MAX_RERUNS`] times per run,
//! [`GAP_MS`] apart, with each request kept in the watch's saved state. While it waits the card
//! reads `rerunning`; after the last miss it reads `unknown` and one alert stands.

use crate::ci_watch::Source;
use crate::daemon::Daemon;
use mason_adapters::ci_infra::not_acquired;
use serde_json::{json, Value};

pub const MAX_RERUNS: u32 = 3;
pub const GAP_MS: u64 = 15 * 60_000;
/// The most runs whose requests are remembered.
const KEPT: usize = 32;

/// What was asked for one run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub run: u64,
    pub sha: String,
    pub url: String,
    pub created_ms: u64,
    /// The full (dispatched) run, not a push run.
    pub full: bool,
    /// The attempt the last request was made for.
    pub attempt: u32,
    /// Reruns so far, ours and anyone's.
    pub count: u32,
    /// When the last one was asked for, or first seen, in ms.
    pub at_ms: u64,
    /// The last request was refused.
    pub refused: bool,
    /// The job that waits, and its runner's kind ("" when not known).
    pub job: String,
    pub kind: String,
    /// No runner after the last rerun, as of the last pass.
    pub given_up: bool,
}

/// The run a rerun may be asked for.
pub struct Run<'a> {
    pub id: u64,
    pub sha: &'a str,
    pub url: &'a str,
    pub created_ms: u64,
    pub full: bool,
    pub attempt: u32,
}

/// What the card says of a run without a runner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
    pub given_up: bool,
    pub line: String,
    pub url: String,
}

impl Wait {
    /// `rerunning` while it waits; `unknown`, neither green nor red, once given up.
    pub fn state(&self) -> &'static str {
        if self.given_up {
            "unknown"
        } else {
            "rerunning"
        }
    }

    /// Of several, the first still waiting, else the first.
    pub fn first(waits: Vec<Wait>) -> Option<Wait> {
        let i = waits.iter().position(|w| !w.given_up).unwrap_or(0);
        waits.into_iter().nth(i)
    }
}

/// Why a finished run did not pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    /// Every job that did not pass never got a runner: the job and its runner's kind.
    Runnerless { job: String, kind: String },
    /// A job failed, timed out or was cancelled for another reason.
    Other,
    /// Its jobs cannot be read.
    Unknown,
}

pub fn classify(src: &dyn Source, run: u64) -> Class {
    let jobs = src.jobs(run).unwrap_or_default();
    let bad: Vec<_> = jobs
        .iter()
        .filter(|j| {
            !matches!(
                j.conclusion.as_deref(),
                None | Some("success" | "neutral" | "skipped")
            )
        })
        .collect();
    let Some(first) = bad.first() else {
        return Class::Unknown;
    };
    let unacquired = |id| src.annotations(id).is_some_and(|a| not_acquired(&a));
    if !bad.iter().all(|j| unacquired(j.id)) {
        return Class::Other;
    }
    let more = match bad.len() - 1 {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    Class::Runnerless {
        job: format!("{}{more}", first.name),
        kind: kind_of(&src.job_labels(run, first.id)).into(),
    }
}

/// The kind of runner a job's labels ask for; empty when they do not say.
fn kind_of(labels: &[String]) -> &'static str {
    let has = |p: &str| labels.iter().any(|l| l.to_lowercase().starts_with(p));
    if has("macos") {
        "macOS"
    } else if has("windows") {
        "Windows"
    } else if has("ubuntu") || has("linux") {
        "Linux"
    } else {
        ""
    }
}

fn wait_of(r: &Record, made: u32) -> Wait {
    let line = if r.given_up {
        format!("Not tested: no runner for {} after {made} reruns", r.job)
    } else {
        let runner = if r.kind.is_empty() {
            "a runner".to_string()
        } else {
            format!("a {} runner", r.kind)
        };
        format!(
            "Waiting for {runner}: {} (rerun {} of {MAX_RERUNS})",
            r.job,
            made.max(1)
        )
    };
    Wait {
        given_up: r.given_up,
        line,
        url: r.url.clone(),
    }
}

/// A finished run whose jobs never got a runner: ask for a rerun when one is due, and say
/// what the card shows.
pub fn settle(
    src: &dyn Source,
    records: &mut Vec<Record>,
    run: &Run,
    job: String,
    kind: String,
    now: u64,
) -> Wait {
    let attempt = run.attempt.max(1);
    let i = match records.iter().position(|r| r.run == run.id) {
        Some(i) => i,
        None => {
            records.push(Record {
                run: run.id,
                sha: run.sha.into(),
                url: run.url.into(),
                created_ms: run.created_ms,
                full: run.full,
                ..Record::default()
            });
            records.len() - 1
        }
    };
    let r = &mut records[i];
    r.job = job;
    r.kind = kind;
    // Someone else reran it (an owner, a workflow of the repository): that counts, and the
    // gap starts when it is first seen.
    if attempt > 1 && r.attempt + 1 < attempt {
        r.attempt = attempt - 1;
        r.count = r.count.max(attempt - 1);
        r.at_ms = now;
        r.refused = false;
    }
    // Asked for this attempt already: GitHub has not shown the new one yet.
    let asked = |r: &Record| r.count > 0 && r.attempt == attempt && !r.refused;
    let made = r.count.max(attempt - 1);
    let due = r.count == 0 || now.saturating_sub(r.at_ms) >= GAP_MS;
    if !asked(r) && made < MAX_RERUNS && due {
        r.count = made + 1;
        r.attempt = attempt;
        r.at_ms = now;
        r.refused = false;
        if let Err(e) = src.rerun_failed(run.id) {
            tracing::warn!(
                run = run.id,
                "the rerun of a runner-less run was refused: {e}"
            );
            r.refused = true;
        }
    }
    let made = r.count.max(attempt - 1);
    r.given_up = made >= MAX_RERUNS && !asked(r);
    let wait = wait_of(r, made);
    trim(records);
    wait
}

/// A run with a record that is not finished: the rerun is still on its way.
pub fn in_flight(records: &[Record], run: u64, attempt: u32) -> Option<Wait> {
    let r = records.iter().find(|r| r.run == run)?;
    let r = Record {
        given_up: false,
        ..r.clone()
    };
    Some(wait_of(&r, r.count.max(attempt.saturating_sub(1))))
}

/// A finished run that no longer waits for a runner is forgotten.
pub fn forget(records: &mut Vec<Record>, run: u64) {
    records.retain(|r| r.run != run);
}

fn trim(records: &mut Vec<Record>) {
    if records.len() > KEPT {
        records.sort_by_key(|r| std::cmp::Reverse(r.at_ms));
        records.truncate(KEPT);
    }
}

pub fn encode(records: &[Record]) -> Value {
    records
        .iter()
        .map(|r| {
            json!({"run": r.run, "sha": r.sha, "url": r.url, "created_ms": r.created_ms,
                   "full": r.full, "attempt": r.attempt, "count": r.count, "at_ms": r.at_ms,
                   "refused": r.refused, "job": r.job, "kind": r.kind,
                   "given_up": r.given_up})
        })
        .collect()
}

pub fn decode(v: &Value) -> Vec<Record> {
    let u = |x: &Value| x.as_u64().unwrap_or(0);
    let s = |x: &Value| x.as_str().unwrap_or_default().to_string();
    let b = |x: &Value| x.as_bool().unwrap_or(false);
    v.as_array()
        .into_iter()
        .flatten()
        .map(|r| Record {
            run: u(&r["run"]),
            sha: s(&r["sha"]),
            url: s(&r["url"]),
            created_ms: u(&r["created_ms"]),
            full: b(&r["full"]),
            attempt: u(&r["attempt"]) as u32,
            count: u(&r["count"]) as u32,
            at_ms: u(&r["at_ms"]),
            refused: b(&r["refused"]),
            job: s(&r["job"]),
            kind: s(&r["kind"]),
            given_up: b(&r["given_up"]),
        })
        .collect()
}

/// One alert per project while a run of its base branch is left untested for want of a runner.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for p in d.projects().values() {
        let lines: Vec<String> = crate::ci_watch::load(d, &p.id)
            .reruns
            .iter()
            .filter(|r| r.given_up)
            .map(|r| wait_of(r, MAX_RERUNS).line)
            .collect();
        if !lines.is_empty() {
            out.push((
                format!("ci-no-runner:{}", p.id),
                "environment".into(),
                format!("{}: {}", p.id, lines.join("; ")),
            ));
        }
    }
    out
}
