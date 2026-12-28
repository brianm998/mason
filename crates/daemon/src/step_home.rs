// SPDX-License-Identifier: GPL-3.0-or-later

//! One home host for a task's checks and suites (#3155).
//!
//! Placement used to be decided per suite when it queued, so one step's checks bounced between a
//! node and GitHub: each move paid a cold checkout and build, and sometimes a wait in GitHub's
//! queue while the node had room. Now a task picks a home at its first check or suite: a node
//! with room, else GitHub. Later checks and suites go to the home. They leave it only when
//! * the home cannot run the suite at all (the suite is off GitHub, or the node does not cover
//!   it): that one run goes elsewhere and the home stays;
//! * the home is unusable (a node that is lost, GitHub with a failed setup);
//! * the home node has been full for longer than `[nodes] home_wait` (default 300 s).
//!
//! The last two move the home for the rest of the step, not suite by suite, and are recorded
//! with their reasons ([`switches`]). [`decide`] is pure: the clock and what the nodes report are
//! given.

use crate::place::{best_node, shared_stay, Facts, NodeRoom, Place, Source};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// How long a home stands without a placement asking for it. A task that is quiet for this long
/// starts a new step, which picks its home afresh.
pub const IDLE_MS: u64 = 1_800_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host {
    Node { nid: String, name: String },
    GitHub,
}

impl Host {
    pub fn text(&self) -> String {
        match self {
            Host::Node { name, .. } => format!("node {name}"),
            Host::GitHub => "GitHub".into(),
        }
    }
}

/// A task's home and what it has cost so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home {
    pub host: Host,
    /// When a placement last used it.
    pub last_ms: u64,
    /// Since when the home node has had no free unit; `None` while it has room.
    pub full_since: Option<u64>,
    /// Why the home moved, oldest first.
    pub switches: Vec<String>,
}

/// What the home rule reads besides [`Facts`]: the nodes that are up whatever the suite, and the
/// ones that could run the suite but have no free unit.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub usable: Vec<String>,
    pub full: Vec<NodeRoom>,
    pub wait_ms: u64,
    /// MASON's runner queue holds a request of this task that has no unit yet (GitHub is full for
    /// it). False once a runner is granted or the run is dispatched: that run is never moved.
    pub github_queued: bool,
}

fn github_usable(f: &Facts) -> bool {
    f.project_runs_on.is_some() && f.setup_failed.is_none()
}

fn github_for_suite(f: &Facts) -> bool {
    github_usable(f) && f.suite_github && !f.workflow_edit_unapproved
}

fn node_place(n: &Host, from: Source, why: String) -> Place {
    match n {
        Host::Node { nid, name } => Place::Node {
            nid: nid.clone(),
            name: name.clone(),
            from,
            why,
        },
        Host::GitHub => unreachable!("a node host"),
    }
}

/// The home to pick now: a node with room (unless `prefer = "github"` and GitHub can run it),
/// else GitHub, else a node that could run the suite but is full. `skip` is a node left out.
fn pick(f: &Facts, v: &View, skip: Option<&str>) -> Option<Host> {
    let room: Vec<NodeRoom> = f
        .nodes
        .iter()
        .filter(|n| Some(n.nid.as_str()) != skip)
        .cloned()
        .collect();
    let gh = github_for_suite(f);
    if !(f.prefer_github && gh) {
        if let Some(n) = best_node(&room) {
            return Some(Host::Node {
                nid: n.nid.clone(),
                name: n.name.clone(),
            });
        }
    }
    if gh {
        return Some(Host::GitHub);
    }
    let full: Vec<NodeRoom> = v
        .full
        .iter()
        .filter(|n| Some(n.nid.as_str()) != skip)
        .cloned()
        .collect();
    best_node(&full).map(|n| Host::Node {
        nid: n.nid.clone(),
        name: n.name.clone(),
    })
}

fn place_at(f: &Facts, h: &Host, why: String) -> Place {
    let from = f.effective().1;
    match h {
        Host::GitHub => Place::GitHub {
            // A node left out for being slower than GitHub is said here too (#2029).
            why: std::iter::once(why)
                .chain(f.slow_notes.iter().cloned())
                .collect::<Vec<_>>()
                .join("; "),
            runs_on: f
                .suite_runs_on
                .clone()
                .or_else(|| f.project_runs_on.clone())
                .unwrap_or_default(),
            from,
        },
        n => node_place(n, from, why),
    }
}

/// Does the home rule apply to this run at all? Not for a run that must stay on this Mac or on
/// GitHub, nor for a project that keeps its runs here.
fn applies(f: &Facts) -> bool {
    if shared_stay(f).is_some() || f.suite_github_only {
        return false;
    }
    use crate::place::Mode;
    // `favor-remote` and `favor-local` balance each run on purpose (GitHub's room against this
    // machine's), so a home would defeat them.
    f.coordinator_only || f.effective().0 == Mode::Remote
}

/// The placement from the task's home and the updated home. `None` for the place: decide as for
/// any run (the rule does not apply, or no host can take it); the home is then unchanged.
pub fn decide(f: &Facts, v: &View, home: Option<&Home>, now: u64) -> (Option<Place>, Option<Home>) {
    if !applies(f) {
        return (None, home.cloned());
    }
    let live = home.filter(|h| now.saturating_sub(h.last_ms) <= IDLE_MS);
    let Some(h) = live else {
        // The first placement of a step: pick the home.
        let Some(host) = pick(f, v, None) else {
            return (None, home.cloned());
        };
        let why = format!("step home: {} was picked for this step", host.text());
        let p = place_at(f, &host, why);
        return (
            Some(p),
            Some(Home {
                host,
                last_ms: now,
                full_since: None,
                switches: vec![],
            }),
        );
    };
    let mut h = h.clone();
    h.last_ms = now;
    match h.host.clone() {
        Host::GitHub => {
            if github_for_suite(f) {
                if !v.github_queued {
                    h.full_since = None;
                } else {
                    let since = *h.full_since.get_or_insert(now);
                    let waited = now.saturating_sub(since);
                    if waited > v.wait_ms && !f.prefer_github {
                        if let Some(n) = best_node(&f.nodes) {
                            let host = Host::Node {
                                nid: n.nid.clone(),
                                name: n.name.clone(),
                            };
                            let reason = format!(
                                "GitHub had no runner for {} s; node {} has room",
                                waited / 1000,
                                n.name
                            );
                            h.switches
                                .push(format!("GitHub -> {}: {reason}", host.text()));
                            h.host = host.clone();
                            h.full_since = None;
                            let why = format!("step home moved to {}: {reason}", host.text());
                            return (Some(place_at(f, &host, why)), Some(h));
                        }
                    }
                }
                let why = "step home: GitHub".to_string();
                return (Some(place_at(f, &Host::GitHub, why)), Some(h));
            }
            if github_usable(f) {
                // This suite cannot run on GitHub: it goes elsewhere, the home stays.
                return (None, Some(h));
            }
            move_home(f, v, h, None, "GitHub is unusable for this project".into())
        }
        Host::Node { nid, name } => {
            if f.nodes.iter().any(|n| n.nid == nid) {
                h.full_since = None;
                let why = format!("step home: node {name}");
                return (Some(place_at(f, &h.host, why)), Some(h));
            }
            if v.full.iter().any(|n| n.nid == nid) {
                let since = *h.full_since.get_or_insert(now);
                let waited = now.saturating_sub(since);
                if waited <= v.wait_ms {
                    let why = format!(
                        "step home: node {name} is full ({} s of {} s)",
                        waited / 1000,
                        v.wait_ms / 1000
                    );
                    return (Some(place_at(f, &h.host, why)), Some(h));
                }
                return move_home(
                    f,
                    v,
                    h,
                    Some(&nid),
                    format!(
                        "node {name} was full for {} s (the wait is {} s)",
                        waited / 1000,
                        v.wait_ms / 1000
                    ),
                );
            }
            if v.usable.contains(&nid) {
                // The node is up but does not take this suite: it goes elsewhere, home stays.
                return (None, Some(h));
            }
            move_home(f, v, h, Some(&nid), format!("node {name} is unusable"))
        }
    }
}

fn move_home(
    f: &Facts,
    v: &View,
    mut h: Home,
    skip: Option<&str>,
    reason: String,
) -> (Option<Place>, Option<Home>) {
    let Some(host) = pick(f, v, skip) else {
        // Nowhere else can take it: stay, and wait where it is.
        return (None, Some(h));
    };
    let to = host.text();
    let from = h.host.text();
    h.host = host.clone();
    h.full_since = None;
    h.switches.push(format!("{from} -> {to}: {reason}"));
    let why = format!("step home moved to {to}: {reason}");
    (Some(place_at(f, &host, why)), Some(h))
}

type Key = (String, String, u64);
static HOMES: Mutex<BTreeMap<Key, Home>> = Mutex::new(BTreeMap::new());

fn key(data: &str, project: &str, task: u64) -> Key {
    (data.to_string(), project.to_string(), task)
}

/// The task's home now.
pub fn get(data: &str, project: &str, task: u64) -> Option<Home> {
    HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key(data, project, task))
        .cloned()
}

pub fn put(data: &str, project: &str, task: u64, h: Home) {
    HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key(data, project, task), h);
}

/// Move the task's home to node `nid` for a reason found outside [`decide`] (a check queued on
/// GitHub that a node took). A home already there stays as it is.
pub fn move_to_node(data: &str, project: &str, task: u64, nid: &str, name: &str, reason: &str) {
    let mut m = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    let k = key(data, project, task);
    let to = Host::Node {
        nid: nid.to_string(),
        name: name.to_string(),
    };
    let h = m.entry(k).or_insert_with(|| Home {
        host: to.clone(),
        last_ms: 0,
        full_since: None,
        switches: vec![],
    });
    if h.host != to {
        h.switches
            .push(format!("{} -> {}: {reason}", h.host.text(), to.text()));
        h.host = to;
    }
    h.full_since = None;
    h.last_ms = crate::daemon::now_ms();
}

/// Forget `task`'s home (its worktree is gone).
pub fn forget_task(task: u64) {
    HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(_, _, t), _| *t != task);
}

/// The reasons the task's home moved, for the task view and `mason report`.
pub fn switches(data: &str, project: &str, task: u64) -> Vec<String> {
    get(data, project, task).map_or_else(Vec::new, |h| h.switches)
}

/// The task view's line: the home and its moves.
pub fn view(data: &str, project: &str, task: u64) -> serde_json::Value {
    match get(data, project, task) {
        Some(h) => serde_json::json!({
            "host": h.host.text(),
            "switches": h.switches.len(),
            "reasons": h.switches,
        }),
        None => serde_json::json!({"host": null, "switches": 0, "reasons": []}),
    }
}

/// Every task home of this daemon that has moved, for `mason report`: `{task, project, host,
/// count, reasons}`, the most moves first.
pub fn report(data: &str) -> serde_json::Value {
    let m = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    let mut v: Vec<(usize, serde_json::Value)> = m
        .iter()
        .filter(|((d, _, _), h)| d == data && !h.switches.is_empty())
        .map(|((_, p, t), h)| {
            (
                h.switches.len(),
                serde_json::json!({
                    "task": t, "project": p, "host": h.host.text(),
                    "count": h.switches.len(), "reasons": h.switches,
                }),
            )
        })
        .collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    serde_json::json!({
        "switches": v.iter().map(|x| x.0).sum::<usize>(),
        "tasks": v.into_iter().map(|x| x.1).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::Mode;

    const WAIT: u64 = 300_000;

    fn room() -> NodeRoom {
        NodeRoom {
            nid: "n1".into(),
            name: "marmot".into(),
            free: 2,
            warm: false,
            die_c: None,
            ..Default::default()
        }
    }

    fn facts(with_room: bool) -> Facts {
        Facts {
            nodes: if with_room { vec![room()] } else { vec![] },
            ..Facts::plain(Mode::Remote)
        }
    }

    fn view(queued: bool) -> View {
        View {
            usable: vec!["n1".into()],
            full: vec![],
            wait_ms: WAIT,
            github_queued: queued,
        }
    }

    fn github_home(full_since: Option<u64>) -> Home {
        Home {
            host: Host::GitHub,
            last_ms: 0,
            full_since,
            switches: vec![],
        }
    }

    #[test]
    fn a_github_home_with_no_runner_past_the_wait_moves_to_a_node_with_room() {
        let f = facts(true);
        let v = view(true);
        // First look at the empty queue starts the clock; the home stays.
        let (p, h) = decide(&f, &v, Some(&github_home(None)), 1_000);
        assert!(matches!(p, Some(Place::GitHub { .. })), "{p:?}");
        let h = h.unwrap();
        assert_eq!(h.full_since, Some(1_000));
        // Past the wait: it moves, with the reason.
        let (p, h) = decide(&f, &v, Some(&h), 1_001 + WAIT);
        assert!(matches!(p, Some(Place::Node { .. })), "{p:?}");
        let h = h.unwrap();
        assert_eq!(h.host.text(), "node marmot");
        assert_eq!(h.switches.len(), 1);
        assert!(
            h.switches[0].contains("GitHub had no runner for 300 s; node marmot has room"),
            "{:?}",
            h.switches
        );
    }

    #[test]
    fn a_github_home_says_why_a_slow_node_was_left_out() {
        let note =
            "plain takes 28 min on marmot (median of 10) and 3 min on GitHub: waiting for GitHub";
        let mut f = facts(false);
        f.slow_notes = vec![note.into()];
        // The home's first pick and every later use of it.
        for home in [None, Some(github_home(None))] {
            let (p, _) = decide(&f, &view(false), home.as_ref(), 1_000);
            match p {
                Some(Place::GitHub { why, .. }) => {
                    assert!(why.contains("step home") && why.ends_with(note), "{why}")
                }
                p => panic!("{p:?}"),
            }
        }
    }

    #[test]
    fn a_github_home_stays_when_no_node_has_room() {
        let (p, h) = decide(
            &facts(false),
            &view(true),
            Some(&github_home(Some(0))),
            5 * WAIT,
        );
        assert!(matches!(p, Some(Place::GitHub { .. })), "{p:?}");
        let h = h.unwrap();
        assert_eq!(h.host, Host::GitHub);
        assert!(h.switches.is_empty());
    }

    #[test]
    fn a_github_home_stays_inside_the_wait() {
        let (p, h) = decide(&facts(true), &view(true), Some(&github_home(Some(0))), WAIT);
        assert!(matches!(p, Some(Place::GitHub { .. })), "{p:?}");
        let h = h.unwrap();
        assert_eq!(h.host, Host::GitHub);
        assert!(h.switches.is_empty());
    }

    #[test]
    fn a_dispatched_github_run_is_never_moved() {
        // The task has no request waiting for a runner: a runner was granted or the run started.
        let (p, h) = decide(
            &facts(true),
            &view(false),
            Some(&github_home(Some(0))),
            5 * WAIT,
        );
        assert!(matches!(p, Some(Place::GitHub { .. })), "{p:?}");
        let h = h.unwrap();
        assert_eq!(h.host, Host::GitHub);
        assert_eq!(h.full_since, None);
        assert!(h.switches.is_empty());
    }
}
