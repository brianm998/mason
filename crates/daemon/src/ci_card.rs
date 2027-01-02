// SPDX-License-Identifier: GPL-3.0-or-later

//! The CI card of a project card (task 3061): whether the base branch's newest CI is green,
//! running or red, with the run's link. The runs of the newest push commit are folded once per
//! watch poll (`fold`, using `releases::ci_read::judge_runs` and `plan_red`, not a second judge)
//! and kept in the watch's saved state; a view only reads it back (`present`), so it costs no
//! request to the CI host. Pure over the runs, so it is tested on fixtures.

use crate::releases::ci_read::{counts, judge_runs, plan_red, red_runs, RedPlan, Which};
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_releases::release_run::Ci;
use std::collections::BTreeMap;

/// A stale reading is older than this many watch intervals.
pub const STALE_INTERVALS: u64 = 3;

/// What the watch read at one poll.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// `green`, `running`, `red`, `rerunning` or `unknown`.
    pub state: String,
    pub line: String,
    pub url: String,
    pub sha: String,
    /// When the newest run was created, in ms; 0 when not known.
    pub since_ms: u64,
    /// When the watch took the reading, in ms.
    pub read_ms: u64,
    /// The newest finished full run on the base branch (task 3324), kept apart from the push
    /// runs above; `None` when there is none.
    pub full: Option<FullRun>,
    /// What the push runs alone say: `state` before a red full run turns it red.
    pub push_state: String,
}

/// The newest finished full run (`workflow_dispatch`) of the base branch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FullRun {
    /// `green` or `red`; `settled` for a red one whose failures all passed later;
    /// `rerunning` or `unknown` for one whose jobs never got a runner.
    pub state: String,
    pub sha: String,
    pub url: String,
    pub since_ms: u64,
    /// How many push commits newer than the run's commit were seen on the branch.
    pub behind: u32,
    /// A newer full run has not finished.
    pub running: bool,
    pub workflow: String,
    /// What `full_settled` found: for a red run, the card's line (how many failures are left);
    /// for a settled one, the full run's line. Empty when nothing was found.
    pub line: String,
}

/// One run of the base branch as `read_full` needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchRun {
    pub sha: String,
    pub url: String,
    pub created_ms: u64,
    /// `None`: not finished.
    pub conclusion: Option<String>,
    pub event: String,
    pub workflow: String,
}

/// Read the full run: the newest finished `workflow_dispatch` run, passing over one cancelled
/// only because a newer dispatch started (`timed_out` says whether a cancelled run was cut off
/// at its time limit, which is a failure). Push runs are never read here.
pub fn read_full(runs: &[BranchRun], timed_out: &dyn Fn(&BranchRun) -> bool) -> Option<FullRun> {
    let mut full: Vec<&BranchRun> = runs
        .iter()
        .filter(|r| r.event == "workflow_dispatch")
        .collect();
    full.sort_by_key(|r| std::cmp::Reverse(r.created_ms));
    let mut running = false;
    for (i, r) in full.iter().enumerate() {
        let state = match r.conclusion.as_deref() {
            None => {
                running = true;
                continue;
            }
            Some("success" | "neutral" | "skipped") => "green",
            Some("cancelled") => {
                // A newer dispatch cancelled it, or it was stopped by hand: nothing failed.
                if i > 0 || !timed_out(r) {
                    continue;
                }
                "red"
            }
            Some(_) => "red",
        };
        let behind = runs
            .iter()
            .filter(|p| p.event == "push" && p.created_ms > r.created_ms && p.sha != r.sha)
            .map(|p| p.sha.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .len() as u32;
        return Some(FullRun {
            state: state.into(),
            sha: r.sha.clone(),
            url: r.url.clone(),
            since_ms: r.created_ms,
            behind,
            running,
            workflow: r.workflow.clone(),
            line: String::new(),
        });
    }
    None
}

/// Put the full run on a push reading: a red full run makes the card red. A `settled` one
/// does not: the card shows the push runs' state.
pub fn with_full(mut card: Reading, full: Option<FullRun>) -> Reading {
    card.push_state.clone_from(&card.state);
    if let Some(f) = &full {
        // A full run that only warns shows over a green push run, never over a red or running
        // one.
        if f.state == "warn" && card.state == "green" {
            card.line.clone_from(&f.line);
            card.state = "warn".into();
            card.url = f.url.clone();
        }
        if f.state == "red" && card.state != "red" {
            card.line = if f.line.is_empty() {
                format!("CI red: full run on {} failed", short(&f.sha))
            } else {
                f.line.clone()
            };
            card.state = "red".into();
            card.url = f.url.clone();
        }
    }
    card.full = full;
    card
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// Fold the push runs of `sha`. `infra` holds the red jobs of a red run by run id (read only for
/// red runs); a run without an entry is a real failure.
pub fn fold(
    sha: &str,
    runs: &[CommitRun],
    which: &Which,
    infra: &BTreeMap<String, Vec<JobFailure>>,
    since_ms: u64,
    read_ms: u64,
) -> Reading {
    let mut out = Reading {
        sha: sha.to_string(),
        since_ms,
        read_ms,
        ..Reading::default()
    };
    let mine: Vec<&CommitRun> = runs.iter().filter(|r| counts(r, which)).collect();
    let judged = judge_runs(runs, which);
    out.url = mine.first().map_or_else(String::new, |r| r.url.clone());
    match judged.ci {
        Ci::Green => {
            out.state = "green".into();
            out.line = format!("CI green on {}", short(sha));
        }
        Ci::Red => {
            let reds = red_runs(runs, which);
            let pairs: Vec<(&CommitRun, Vec<JobFailure>)> = reds
                .iter()
                .map(|r| (*r, infra.get(&r.id).cloned().unwrap_or_default()))
                .collect();
            match plan_red(&pairs) {
                RedPlan::Rerun(_) => {
                    out.state = "rerunning".into();
                    out.line = "CI rerunning: jobs never got a runner".into();
                }
                plan => {
                    out.state = "red".into();
                    let names: Vec<&str> = reds.iter().map(|r| r.workflow.as_str()).collect();
                    out.line = match plan {
                        RedPlan::InfraAgain(why) => format!("CI red: {why}"),
                        _ => format!("CI red: {} failed", names.join(", ")),
                    };
                    if let Some(r) = reds.first() {
                        out.url = r.url.clone();
                    }
                }
            }
        }
        Ci::Unknown if judged.pending => {
            out.state = "running".into();
            let done = mine.iter().filter(|r| r.status == "completed").count();
            out.line = format!("CI running: {done} of {} workflows", mine.len());
        }
        Ci::Unknown => {
            out.state = "unknown".into();
            out.line = format!("No CI runs on {}", short(sha));
        }
    }
    out
}

/// "5 min", "3 h", "2 d".
pub fn age_text(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..=59 => format!("{s} s"),
        60..=3599 => format!("{} min", s / 60),
        3600..=86_399 => format!("{} h", s / 3600),
        _ => format!("{} d", s / 86_400),
    }
}

/// The card of a `github-actions` project whose `[watch.ci]` is off: nothing reads it.
pub fn watch_off() -> Reading {
    Reading {
        state: "unknown".into(),
        line: "CI connected, but [watch.ci] is off in .mason/mason.toml".into(),
        ..Reading::default()
    }
}

/// Whether any of these workflow files runs on pushes to `base` or on pull requests into it. A
/// release-only workflow (tags or other branches only, or dispatch alone) does not. A text
/// scan of the `on:` entry, in the forms workflows are written in; no YAML parser.
pub fn has_workflow(texts: &[String], base: &str) -> bool {
    texts.iter().any(|t| runs_on_base(t, base))
}

/// The part of a YAML tree an `on:` entry uses.
#[derive(Debug)]
enum Node {
    Scalar(String),
    Seq(Vec<Node>),
    Map(Vec<(String, Node)>),
}

fn runs_on_base(text: &str, base: &str) -> bool {
    let lines: Vec<(usize, &str)> = text
        .lines()
        .map(strip_comment)
        .filter(|l| !l.trim().is_empty())
        .map(|l| (l.len() - l.trim_start().len(), l.trim()))
        .collect();
    let Some((at, value)) = lines.iter().enumerate().find_map(|(i, (indent, l))| {
        let (key, value) = split_key(l)?;
        (*indent == 0 && key == "on").then_some((i, value))
    }) else {
        return false;
    };
    let children: Vec<(usize, &str)> = lines[at + 1..]
        .iter()
        .take_while(|(indent, l)| *indent > 0 || l.starts_with('-'))
        .copied()
        .collect();
    let on = node(value, &children);
    let events: Vec<(&str, Option<&Node>)> = match &on {
        Node::Scalar(s) => vec![(s.as_str(), None)],
        Node::Seq(v) => v
            .iter()
            .filter_map(|n| match n {
                Node::Scalar(s) => Some((s.as_str(), None)),
                _ => None,
            })
            .collect(),
        Node::Map(m) => m.iter().map(|(k, v)| (k.as_str(), Some(v))).collect(),
    };
    events.into_iter().any(|(event, filter)| match event {
        "push" => takes_base(filter, base, true),
        "pull_request" | "pull_request_target" => takes_base(filter, base, false),
        _ => false,
    })
}

/// Whether an event's filters let `base` through. A push filtered by tags alone takes no branch.
fn takes_base(filter: Option<&Node>, base: &str, push: bool) -> bool {
    let Some(Node::Map(m)) = filter else {
        return true;
    };
    let patterns = |key: &str| {
        m.iter().find(|(k, _)| k == key).map(|(_, v)| match v {
            Node::Scalar(s) => vec![s.as_str()],
            Node::Seq(v) => v
                .iter()
                .filter_map(|n| match n {
                    Node::Scalar(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect(),
            Node::Map(_) => vec![],
        })
    };
    if let Some(only) = patterns("branches") {
        // The last pattern that matches decides; `!` takes a branch out again.
        return only
            .iter()
            .fold(false, |taken, p| match p.strip_prefix('!') {
                Some(not) => taken && !glob(not.as_bytes(), base.as_bytes()),
                None => taken || glob(p.as_bytes(), base.as_bytes()),
            });
    }
    if let Some(not) = patterns("branches-ignore") {
        return !not.iter().any(|p| glob(p.as_bytes(), base.as_bytes()));
    }
    !(push && (patterns("tags").is_some() || patterns("tags-ignore").is_some()))
}

/// A branch pattern: `*` is any run without `/`, `**` any run at all.
fn glob(pattern: &[u8], name: &[u8]) -> bool {
    match pattern {
        [] => name.is_empty(),
        [b'*', b'*', rest @ ..] => (0..=name.len()).any(|i| glob(rest, &name[i..])),
        [b'*', rest @ ..] => (0..=name.len())
            .take_while(|i| !name[..*i].contains(&b'/'))
            .any(|i| glob(rest, &name[i..])),
        [c, rest @ ..] => name.first() == Some(c) && glob(rest, &name[1..]),
    }
}

/// The line without its comment: a `#` at the start or after a space, outside quotes.
fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    let mut space = true;
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '#' && space => return &line[..i],
            // A quote opens a quoted scalar only where one can start.
            None if (c == '"' || c == '\'') && (space || line[..i].ends_with(['[', '{', ','])) => {
                quote = Some(c);
            }
            None => {}
        }
        space = c.is_whitespace();
    }
    line
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    ['"', '\'']
        .iter()
        .find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(s)
}

/// `key: value` of a mapping line; the value is empty when the block below holds it.
fn split_key(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(':')?;
    (value.is_empty() || value.starts_with(' ')).then(|| (unquote(key), value.trim()))
}

/// The value of a key: written after it (`inline`), else the indented lines below.
fn node(inline: &str, children: &[(usize, &str)]) -> Node {
    if !inline.is_empty() {
        // A flow collection may run over several lines.
        let mut all = inline.to_string();
        if inline.starts_with(['[', '{']) {
            for (_, l) in children {
                all.push(' ');
                all.push_str(l);
            }
        }
        return flow(&all);
    }
    let Some(&(indent, first)) = children.first() else {
        return Node::Scalar(String::new());
    };
    if first.starts_with(['[', '{']) {
        return node(first, &children[1..]);
    }
    let seq = first == "-" || first.starts_with("- ");
    let mut items = vec![];
    let mut entries = vec![];
    for (i, &(ind, l)) in children.iter().enumerate() {
        if ind != indent {
            continue;
        }
        if seq {
            if let Some(item) = l.strip_prefix('-') {
                items.push(flow(item));
            }
        } else if let Some((key, value)) = split_key(l) {
            let below: Vec<(usize, &str)> = children[i + 1..]
                .iter()
                .take_while(|(n, l)| *n > indent || (*n == indent && l.starts_with('-')))
                .copied()
                .collect();
            entries.push((key.to_string(), node(value, &below)));
        }
    }
    if seq {
        Node::Seq(items)
    } else {
        Node::Map(entries)
    }
}

/// `scalar`, `[a, b]` or `{k: v, k2: [a]}`.
fn flow(s: &str) -> Node {
    let s = s.trim();
    let inner = |open, close| s.strip_prefix(open)?.strip_suffix(close);
    if let Some(body) = inner('[', ']') {
        return Node::Seq(split_flow(body).into_iter().map(flow).collect());
    }
    if let Some(body) = inner('{', '}') {
        return Node::Map(
            split_flow(body)
                .into_iter()
                .map(|e| match e.split_once(':') {
                    Some((k, v)) => (unquote(k).to_string(), flow(v)),
                    None => (unquote(e).to_string(), Node::Scalar(String::new())),
                })
                .collect(),
        );
    }
    Node::Scalar(unquote(s).to_string())
}

/// The items of a flow collection: split at the commas outside brackets and quotes.
fn split_flow(body: &str) -> Vec<&str> {
    let (mut depth, mut quote, mut from) = (0i32, None, 0);
    let mut out = vec![];
    for (i, c) in body.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[' | '{') => depth += 1,
            (None, ']' | '}') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(&body[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&body[from..]);
    out.retain(|s| !s.trim().is_empty());
    out
}

/// The reading as a view shows it. No reading, or one older than `STALE_INTERVALS` of the
/// watch's interval, is `unknown`, the age in the line. `configured` false (no `[ci]`) is `none`.
pub fn present(
    configured: bool,
    reading: Option<&Reading>,
    now_ms: u64,
    interval_s: u64,
) -> Reading {
    if !configured {
        return Reading {
            state: "none".into(),
            line: "No CI configured".into(),
            ..Reading::default()
        };
    }
    let Some(r) = reading else {
        return Reading {
            state: "unknown".into(),
            line: "CI not read yet".into(),
            ..Reading::default()
        };
    };
    let age = now_ms.saturating_sub(r.read_ms);
    if age > interval_s.max(1) * 1000 * STALE_INTERVALS {
        return Reading {
            state: "unknown".into(),
            line: format!("CI reading is {} old", age_text(age)),
            url: r.url.clone(),
            sha: r.sha.clone(),
            since_ms: r.since_ms,
            read_ms: r.read_ms,
            full: r.full.clone(),
            push_state: r.push_state.clone(),
        };
    }
    r.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(wf: &str, status: &str, conc: Option<&str>, id: &str, attempt: u32) -> CommitRun {
        CommitRun {
            workflow: wf.into(),
            path: String::new(),
            event: "push".into(),
            status: status.into(),
            conclusion: conc.map(String::from),
            url: format!("https://github.com/o/r/actions/runs/{id}"),
            id: id.into(),
            attempt,
        }
    }

    const SHA: &str = "0374173abcdef";

    fn f(runs: &[CommitRun], infra: &BTreeMap<String, Vec<JobFailure>>) -> Reading {
        fold(SHA, runs, &Which::default(), infra, 5, 10)
    }

    fn never_ran() -> JobFailure {
        JobFailure {
            workflow: "CI".into(),
            job: "macos".into(),
            infra: Some("never got a runner".into()),
            log: None,
            url: None,
            ..Default::default()
        }
    }

    #[test]
    fn fold_keeps_the_full_run_apart_from_the_push_runs() {
        let mut dispatch = run("CI", "completed", Some("failure"), "9", 1);
        dispatch.event = "workflow_dispatch".into();
        let r = f(
            &[run("Lint", "completed", Some("success"), "1", 1), dispatch],
            &BTreeMap::new(),
        );
        assert_eq!(r.state, "green");
        assert_eq!(r.full, None);
        let b = |ev: &str, sha: &str, at: u64, c: Option<&str>| BranchRun {
            sha: sha.into(),
            url: format!("u/{sha}"),
            created_ms: at,
            conclusion: c.map(String::from),
            event: ev.into(),
            workflow: "CI".into(),
        };
        let runs = [
            b("push", "p2", 30, Some("success")),
            b("push", "p1", 20, Some("success")),
            b("workflow_dispatch", "d1", 10, Some("failure")),
        ];
        let full = read_full(&runs, &|_| false).unwrap();
        assert_eq!(
            (full.state.as_str(), full.sha.as_str(), full.behind),
            ("red", "d1", 2)
        );
        assert_eq!(with_full(r, Some(full)).state, "red");
    }

    #[test]
    fn all_workflows_success_is_green() {
        let r = f(
            &[
                run("CI", "completed", Some("success"), "1", 1),
                run("Lint", "completed", Some("skipped"), "2", 1),
            ],
            &BTreeMap::new(),
        );
        assert_eq!(r.state, "green");
        assert_eq!(r.line, "CI green on 0374173");
        assert_eq!(r.url, "https://github.com/o/r/actions/runs/1");
    }

    #[test]
    fn one_in_progress_is_running() {
        let r = f(
            &[
                run("CI", "completed", Some("success"), "1", 1),
                run("Lint", "in_progress", None, "2", 1),
                run("Swift", "queued", None, "3", 1),
            ],
            &BTreeMap::new(),
        );
        assert_eq!(r.state, "running");
        assert_eq!(r.line, "CI running: 1 of 3 workflows");
    }

    #[test]
    fn a_failed_run_is_red_with_its_url() {
        let r = f(
            &[
                run("CI", "completed", Some("success"), "1", 1),
                run("Swift", "completed", Some("failure"), "2", 1),
            ],
            &BTreeMap::new(),
        );
        assert_eq!(r.state, "red");
        assert_eq!(r.line, "CI red: Swift failed");
        assert_eq!(r.url, "https://github.com/o/r/actions/runs/2");
    }

    #[test]
    fn infra_only_red_is_rerunning_and_after_a_rerun_red_again() {
        let mut infra = BTreeMap::new();
        infra.insert("2".to_string(), vec![never_ran()]);
        let first = [run("Swift", "completed", Some("failure"), "2", 1)];
        let r = f(&first, &infra);
        assert_eq!(r.state, "rerunning");
        assert!(r.line.contains("never got a runner"));
        let again = [run("Swift", "completed", Some("failure"), "2", 2)];
        assert_eq!(f(&again, &infra).state, "red");
    }

    #[test]
    fn no_runs_is_unknown_and_no_ci_is_none() {
        assert_eq!(f(&[], &BTreeMap::new()).state, "unknown");
        let n = present(false, None, 1000, 20);
        assert_eq!(
            (n.state.as_str(), n.line.as_str()),
            ("none", "No CI configured")
        );
        assert_eq!(present(true, None, 1000, 20).state, "unknown");
    }

    #[test]
    fn has_workflow_counts_pushes_to_the_base_and_pull_requests_only() {
        let has = |on: &str| {
            let text = format!("name: x\n{on}\njobs:\n  t:\n    runs-on: ubuntu-latest\n");
            has_workflow(&[text], "main")
        };
        for on in [
            "on: push",
            "on: [workflow_dispatch, push]",
            "on:\n  push:\n    branches: [main]",
            "on:\n  push:\n    branches:\n      - 'release/*'\n      - main # the base",
            "on:\n  push:\n    branches:\n    - '**'\n    tags: ['v*']",
            "on:\n  push:\n    paths: ['src/**']",
            "on:\n  push:\n    branches-ignore: [gh-pages]",
            "on:\n  pull_request:",
            "on:\n- pull_request",
            "\"on\": {pull_request: {branches: [main]}}",
        ] {
            assert!(has(on), "{on}");
        }
        for on in [
            "on:\n  push:\n    tags: ['v*']",
            "on:\n  push:\n    branches: ['release/*']",
            "on:\n  push:\n    branches: ['**', '!main']",
            "on:\n  push:\n    branches-ignore: [main]",
            "on:\n  pull_request:\n    branches: ['release/**']",
            "on: workflow_dispatch",
            "on:\n  workflow_dispatch:\n    inputs:\n      push:\n        type: boolean",
            "on:\n  release:\n    types: [published]\n# on: push",
            "",
        ] {
            assert!(!has(on), "{on}");
        }
        assert!(!has_workflow(&[], "main"));
    }

    #[test]
    fn a_stale_reading_is_unknown_with_its_age() {
        let r = fold(
            SHA,
            &[run("CI", "completed", Some("success"), "1", 1)],
            &Which::default(),
            &BTreeMap::new(),
            0,
            1_000,
        );
        let fresh = present(true, Some(&r), 1_000 + 60_000, 20);
        assert_eq!(fresh.state, "green");
        let stale = present(true, Some(&r), 1_000 + 61_000, 20);
        assert_eq!(stale.state, "unknown");
        assert_eq!(stale.line, "CI reading is 1 min old");
    }
}
