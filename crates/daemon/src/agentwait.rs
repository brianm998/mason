// SPDX-License-Identifier: GPL-3.0-or-later

//! What each waiting agent waits for, as data (#1524): which check, where it runs, how far it
//! is, which queue holds it and who holds the queue, how long it has waited and when anything
//! last came from it. The home page, `mason status` and `mason task show` print the one
//! `summary` and `detail` made here, so the words cannot differ.
//!
//! Pure: [`assemble`] reads facts that the caller collected ([`crate::views`]). Display only:
//! nothing here decides a verdict, and a quiet run is marked as a fact to look at, never called
//! stuck.

use mason_core::checks::dur;
use mason_protocol::AgentSuite;

/// A run quiet for longer than its suite usually takes (or this, with no history) is marked.
pub const QUIET_FALLBACK_MS: u64 = 10 * 60_000;

/// Where a queue the agent waits in is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    /// The scheduler's resource (`gha`, `node:marmot`, `compile`, `llm:claude`).
    pub resource: String,
    /// 1 is next; 0 unknown.
    pub place: u32,
    /// Who holds it now: `#1400 unit`.
    pub holders: Vec<String>,
    /// Units in use and the limit, when known (`18 of 18`).
    pub use_text: String,
    pub since_ms: u64,
}

/// The latest check of the agent's develop record.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Check {
    pub n: u32,
    pub scope: String,
    /// `waiting`, `building`, `running` or `done`.
    pub phase: String,
    /// `green`, `red` or `ended` once done.
    pub result: String,
    pub waited_ms: u64,
    pub ran_ms: u64,
    pub usual_ms: u64,
}

/// Where the check runs, when it is running.
#[derive(Clone, Debug, PartialEq)]
pub enum Where {
    Github { url: String, runs_on: String },
    Node(String),
    Here,
}

/// What the caller found.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub now_ms: u64,
    pub check: Option<Check>,
    /// The agent's wait for an LLM session, if it has one.
    pub llm: Option<Queue>,
    /// Any other wait of its step in the scheduler.
    pub queue: Option<Queue>,
    /// A run of the check is out on GitHub or a node, or on this Mac.
    pub running: Option<Where>,
    /// The check's request for a runner pool unit is not granted.
    pub waits_for_runner: bool,
    /// The check is open but no run, no node job and no waiting request stands behind it (#3297).
    pub nothing_running: Option<u64>,
    /// What GitHub's run says: `3 of 7 shards done`.
    pub activity: String,
    pub suites: Vec<AgentSuite>,
    pub suite_units: std::collections::HashMap<String, String>,
    /// When anything last came from the check (output, a count, a poll); 0 none.
    pub last_output_ms: u64,
}

/// What the home page, status and task page say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wait {
    pub state: &'static str,
    pub place: String,
    pub runs_on: String,
    pub run_url: String,
    pub resource: String,
    pub queue: String,
    pub queue_place: u32,
    pub queue_holders: Vec<String>,
    pub waited_s: u64,
    pub quiet_s: u64,
    pub quiet_long: bool,
    pub check: u32,
    pub scope: String,
    pub suites: Vec<AgentSuite>,
    pub summary: String,
    pub detail: Vec<String>,
}

/// The words for the queue behind a resource.
pub fn queue_name(resource: &str, node_name: &dyn Fn(&str) -> String) -> String {
    if let Some(n) = resource.strip_prefix("node:") {
        return format!("a job slot on node {}", node_name(n));
    }
    if resource.starts_with("llm") {
        return "an LLM session".into();
    }
    match resource {
        "gha" => "a GitHub runner".into(),
        "gha-macos" => "a GitHub macOS runner".into(),
        "" => "a slot".into(),
        r => format!("a local slot ({r})"),
    }
}

fn place_text(q: &Queue) -> String {
    let mut s = String::new();
    if q.place > 0 {
        s += &format!(", {} in line", mason_scheduler::ordinal(q.place as usize));
    }
    s
}

fn held_text(q: &Queue) -> String {
    let mut parts = vec![];
    if !q.use_text.is_empty() {
        parts.push(format!("{} in use", q.use_text));
    }
    if !q.holders.is_empty() {
        let shown: Vec<&str> = q.holders.iter().take(3).map(String::as_str).collect();
        let more = q.holders.len().saturating_sub(3);
        let mut h = format!("held by {}", shown.join(", "));
        if more > 0 {
            h += &format!(" and {more} more");
        }
        parts.push(h);
    }
    parts.join("; ")
}

fn suites_text(i: &Inputs, scope: &str) -> String {
    let suites = &i.suites;
    if suites.is_empty() {
        return scope.to_string();
    }
    suites
        .iter()
        .map(|s| {
            let unit = i.suite_units.get(&s.name).map_or("tests", String::as_str);
            let counts = match (s.done, s.total) {
                (0, _) => String::new(),
                (d, 0) => format!(" {d} {unit}"),
                (d, t) => format!(" {d}/{t} {unit}"),
            };
            format!("{} {}{counts}", s.name, s.state)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Put together what one waiting agent waits for. `None`: it waits for nothing known (the
/// caller leaves its old answer).
pub fn assemble(i: &Inputs, node_name: &dyn Fn(&str) -> String) -> Option<Wait> {
    let (n, scope) = i
        .check
        .as_ref()
        .map_or((0, String::new()), |c| (c.n, c.scope.clone()));
    let head = if n > 0 {
        format!("check {n}")
    } else {
        "check".into()
    };
    // An agent that waits for its session: its check, if any, is over.
    if let Some(q) = &i.llm {
        let name = queue_name(&q.resource, node_name);
        let waited = i.now_ms.saturating_sub(q.since_ms);
        let finished = i
            .check
            .as_ref()
            .filter(|c| c.phase == "done" || i.running.is_none())
            .map(|c| {
                if c.phase == "done" && !c.result.is_empty() {
                    format!("{head} finished ({}); ", c.result)
                } else {
                    format!("{head} finished; ")
                }
            })
            .unwrap_or_default();
        let mut summary = format!(
            "{finished}waiting for {name}{}, {}",
            place_text(q),
            dur(waited)
        );
        let held = held_text(q);
        if !held.is_empty() {
            summary += &format!("; {held}");
        }
        let mut detail = vec![summary.clone()];
        if !q.holders.is_empty() {
            detail.push(format!("session held by {}", q.holders.join(", ")));
        }
        return Some(Wait {
            state: "waiting_slot",
            resource: q.resource.clone(),
            queue: name,
            queue_place: q.place,
            queue_holders: q.holders.clone(),
            waited_s: waited / 1000,
            check: n,
            scope,
            summary,
            detail,
            ..Default::default()
        });
    }
    // A run out on GitHub or a node needs no record of the check to be named.
    let fallback = Check::default();
    let c = i.check.as_ref().unwrap_or(&fallback);
    // Queued: a broker wait, or the request for a runner unit.
    let queued: Option<Queue> = i.queue.clone().or_else(|| {
        i.waits_for_runner.then(|| Queue {
            resource: "gha".into(),
            ..Default::default()
        })
    });
    if let (true, true, Some(since)) = (i.running.is_none(), queued.is_none(), i.nothing_running) {
        let waited = c.waited_ms + i.now_ms.saturating_sub(since);
        let summary = format!(
            "{head} ({}) nothing is running this step: no live run, no waiting request, no node job, {}",
            suites_text(i, &scope),
            dur(waited)
        );
        return Some(Wait {
            state: "waiting_check",
            waited_s: waited / 1000,
            check: n,
            scope,
            suites: i.suites.clone(),
            detail: vec![summary.clone()],
            summary,
            ..Default::default()
        });
    }
    if i.running.is_none() {
        let q = queued?;
        let name = queue_name(&q.resource, node_name);
        let waited = c.waited_ms
            + if q.since_ms > 0 {
                i.now_ms.saturating_sub(q.since_ms)
            } else {
                0
            };
        let place = if let Some(node) = q.resource.strip_prefix("node:") {
            format!("node:{}", node_name(node))
        } else if q.resource.starts_with("gha") {
            "github".into()
        } else {
            "queued".into()
        };
        let mut summary = format!(
            "{head} ({}) queued for {name}{}, {}",
            suites_text(i, &scope),
            place_text(&q),
            dur(waited)
        );
        let held = held_text(&q);
        if !held.is_empty() {
            summary += &format!("; {held}");
        }
        let mut detail = vec![summary.clone()];
        for s in &i.suites {
            detail.push(format!("{}: {}", s.name, s.state));
        }
        return Some(Wait {
            state: "waiting_check",
            place,
            resource: q.resource.clone(),
            queue: name,
            queue_place: q.place,
            queue_holders: q.holders.clone(),
            waited_s: waited / 1000,
            check: n,
            scope,
            suites: i.suites.clone(),
            summary,
            detail,
            ..Default::default()
        });
    }
    // Running somewhere.
    let at = i.running.clone()?;
    let (place, runs_on, run_url, words) = match &at {
        Where::Github { url, runs_on } => (
            "github".to_string(),
            runs_on.clone(),
            url.clone(),
            "on GitHub".to_string(),
        ),
        Where::Node(name) => (format!("node:{name}"), String::new(), String::new(), {
            format!("on node {name}")
        }),
        Where::Here => (
            "here".to_string(),
            String::new(),
            String::new(),
            "on this Mac".into(),
        ),
    };
    let ran = c.ran_ms;
    let quiet_ms = if i.last_output_ms > 0 {
        i.now_ms.saturating_sub(i.last_output_ms)
    } else {
        0
    };
    let limit = if c.usual_ms > 0 {
        c.usual_ms
    } else {
        QUIET_FALLBACK_MS
    };
    let quiet_long = quiet_ms > limit;
    let mut summary = format!("{head} ({}) running {words}", suites_text(i, &scope));
    if !i.activity.is_empty() {
        summary += &format!(": {}", i.activity);
    }
    summary += &format!(", {}", dur(ran));
    if quiet_long {
        summary += &format!(
            "; no output for {}, longer than the usual {}",
            dur(quiet_ms),
            dur(limit)
        );
    }
    let mut detail = vec![summary.clone()];
    if !run_url.is_empty() {
        detail.push(format!("run: {run_url}"));
    }
    if i.last_output_ms > 0 {
        detail.push(format!("last output {} ago", dur(quiet_ms)));
    }
    Some(Wait {
        state: "waiting_check",
        place,
        runs_on,
        run_url,
        waited_s: c.waited_ms / 1000,
        quiet_s: quiet_ms / 1000,
        quiet_long,
        check: n,
        scope,
        suites: i.suites.clone(),
        summary,
        detail,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    fn name(n: &str) -> String {
        n.to_string()
    }

    fn check(phase: &str) -> Check {
        Check {
            n: 2,
            scope: "full".into(),
            phase: phase.into(),
            ..Default::default()
        }
    }

    fn suite(name: &str, state: &str) -> AgentSuite {
        AgentSuite {
            name: name.into(),
            state: state.into(),
            ..Default::default()
        }
    }

    fn base() -> Inputs {
        Inputs {
            now_ms: 100 * MIN,
            check: Some(check("waiting")),
            ..Default::default()
        }
    }

    #[test]
    fn a_step_with_no_run_and_no_wait_says_nothing_is_running() {
        let mut i = base();
        i.nothing_running = Some(0);
        let w = assemble(&i, &name).unwrap();
        assert!(
            w.summary.contains("nothing is running this step"),
            "{}",
            w.summary
        );
        assert!(!w.summary.contains("queued"));
        i.nothing_running = None;
        assert!(assemble(&i, &name).is_none());
    }

    #[test]
    fn a_check_queued_for_a_runner_names_the_queue_and_the_place_and_is_never_here() {
        let mut i = base();
        i.queue = Some(Queue {
            resource: "gha".into(),
            place: 3,
            holders: vec!["#1400 unit".into(), "#1401 unit".into()],
            use_text: "18 of 18".into(),
            since_ms: 100 * MIN - 69 * MIN,
        });
        i.suites = vec![suite("unit", "queued")];
        let w = assemble(&i, &name).unwrap();
        assert_eq!(w.state, "waiting_check");
        assert_eq!(w.place, "github");
        assert_eq!(w.queue, "a GitHub runner");
        assert_eq!(w.queue_place, 3);
        assert_eq!(
            w.summary,
            "check 2 (unit queued) queued for a GitHub runner, 3rd in line, 1 h 9 min; 18 of 18 in use; held by #1400 unit, #1401 unit"
        );
        assert_ne!(w.place, "here");
    }

    #[test]
    fn a_check_queued_for_a_node_names_the_node() {
        let mut i = base();
        i.queue = Some(Queue {
            resource: "node:n1".into(),
            place: 1,
            since_ms: 100 * MIN - 5 * MIN,
            ..Default::default()
        });
        let w = assemble(&i, &|_| "marmot".into()).unwrap();
        assert_eq!(w.place, "node:marmot");
        assert_eq!(w.queue, "a job slot on node marmot");
        assert!(w
            .summary
            .contains("queued for a job slot on node marmot, 1st in line, 5 min"));
    }

    #[test]
    fn a_check_queued_locally_is_queued_not_here() {
        let mut i = base();
        i.queue = Some(Queue {
            resource: "compile".into(),
            ..Default::default()
        });
        let w = assemble(&i, &name).unwrap();
        assert_eq!(w.place, "queued");
        assert_eq!(w.queue, "a local slot (compile)");
    }

    #[test]
    fn a_check_running_on_github_names_the_run_and_its_progress() {
        let mut i = base();
        i.check = Some(Check {
            ran_ms: 12 * MIN,
            ..check("running")
        });
        i.running = Some(Where::Github {
            url: "https://github.com/x/y/actions/runs/1".into(),
            runs_on: "ubuntu-latest".into(),
        });
        i.activity = "3 of 7 shards done".into();
        i.suites = vec![suite("unit", "running")];
        i.last_output_ms = 100 * MIN - MIN;
        let w = assemble(&i, &name).unwrap();
        assert_eq!(w.place, "github");
        assert_eq!(w.run_url, "https://github.com/x/y/actions/runs/1");
        assert!(!w.quiet_long);
        assert_eq!(
            w.summary,
            "check 2 (unit running) running on GitHub: 3 of 7 shards done, 12 min"
        );
    }

    #[test]
    fn a_check_running_here_is_the_only_one_that_says_here() {
        let mut i = base();
        i.check = Some(check("running"));
        i.running = Some(Where::Here);
        let w = assemble(&i, &name).unwrap();
        assert_eq!(w.place, "here");
        assert!(w.summary.contains("on this Mac"));
    }

    #[test]
    fn a_quiet_run_is_marked_as_a_fact_and_not_called_stuck() {
        let mut i = base();
        i.check = Some(Check {
            ran_ms: 30 * MIN,
            usual_ms: 10 * MIN,
            ..check("running")
        });
        i.running = Some(Where::Node("marmot".into()));
        i.last_output_ms = 100 * MIN - 14 * MIN;
        let w = assemble(&i, &name).unwrap();
        assert!(w.quiet_long);
        assert!(w
            .summary
            .contains("no output for 14 min, longer than the usual 10 min"));
        assert!(!w.summary.contains("stuck"));
    }

    #[test]
    fn an_agent_queued_for_its_session_says_its_check_finished() {
        let mut i = base();
        i.check = Some(Check {
            result: "green".into(),
            ..check("done")
        });
        i.llm = Some(Queue {
            resource: "llm:claude".into(),
            place: 2,
            holders: vec!["#1111".into()],
            since_ms: 100 * MIN - 31 * MIN,
            ..Default::default()
        });
        let w = assemble(&i, &name).unwrap();
        assert_eq!(w.state, "waiting_slot");
        assert_eq!(w.queue, "an LLM session");
        assert_eq!(
            w.summary,
            "check 2 finished (green); waiting for an LLM session, 2nd in line, 31 min; held by #1111"
        );
    }
}
