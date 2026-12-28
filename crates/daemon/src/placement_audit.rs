// SPDX-License-Identifier: GPL-3.0-or-later

//! The placement audit (#3460): for every suite of a project, where placement puts it when one
//! node has unlimited room and the host is a Mac, and why a suite still goes to GitHub.
//!
//! It runs [`crate::place::decide`] on [`Facts`] built with a stand-in node, so the answer is the
//! real decision, not a copy of it. It reads the suite definition and the project's `[remote_runs]`
//! and nothing else: no node is asked, no GitHub is called, no run is recorded. Beside them it
//! lists, per suite and host, how many of the latest first runs were red (#3877).
//!
//! Assumed: mode `remote` (`mason remote on`, the mode a project uses when it wants its runs off
//! the Mac), `[nodes] prefer = "nodes"`, no task choice, no failed setup check, no run-time
//! comparison against GitHub (`slower_max`), and no unapproved workflow edit.

use crate::nodes::Os;
use crate::place::{decide, Facts, Mode, NodeRoom, Place};
use serde_json::{json, Value};

/// The name of the stand-in node.
pub const STAND_IN: &str = "audit-node";

/// The facts for `suite` with one node that has room and a macOS host. `device` is whether its
/// environment leases a device, simulator or emulator.
pub fn facts_for_suite(
    suite: &mason_testing::Suite,
    project_runs_on: Option<&str>,
    device: bool,
    coordinator_only: bool,
) -> Facts {
    Facts {
        project_runs_on: project_runs_on.map(String::from),
        suite_remote: suite.remote,
        suite_github: suite.github,
        suite_github_only: suite.github_only,
        suite_runs_on: suite.runs_on.clone(),
        device,
        exclusive: suite.uses.get("exclusive").is_some_and(|n| *n > 0),
        nodes: vec![NodeRoom {
            nid: STAND_IN.into(),
            name: STAND_IN.into(),
            free: u32::MAX,
            warm: false,
            die_c: None,
            ..Default::default()
        }],
        coordinator_only,
        host_os: Os::Macos,
        ..Facts::plain(Mode::Remote)
    }
}

/// How a suite that goes to GitHub could be moved: by the owner's config alone, by code, or not
/// at all with a Mac node.
fn fix_of(f: &Facts) -> &'static str {
    if f.suite_github_only {
        return "config: the suite says github_only; the owner removes it from the suite definition";
    }
    let runner = f.suite_runs_on.as_deref().or(f.project_runs_on.as_deref());
    match runner.and_then(crate::nodes::os_of) {
        Some(Os::Windows) => "needs a Windows node, which a Mac cannot be",
        Some(Os::Linux) => "code: a Linux-only suite needs a node that runs Linux, or placement that reads the suite's own runner",
        _ => "config: look at the reason",
    }
}

/// One row per suite: where it goes with a node free, the reason, and for a GitHub row what would
/// move it. `places` pairs each suite with its facts' device flag.
pub fn audit(
    project: &str,
    project_runs_on: Option<&str>,
    coordinator_only: bool,
    suites: &[(mason_testing::Suite, bool)],
) -> Value {
    let rows: Vec<Value> = suites
        .iter()
        .map(|(s, device)| {
            let f = facts_for_suite(s, project_runs_on, *device, coordinator_only);
            let p = decide(&f);
            let (kind, runs_on) = match &p {
                Place::GitHub { runs_on, .. } => ("github", Some(runs_on.clone())),
                Place::Node { .. } => ("node", None),
                Place::Local { .. } => ("here", None),
            };
            let github = kind == "github";
            json!({
                "suite": s.name,
                "where": kind,
                "runs_on": runs_on,
                "text": p.text(),
                "stays_on_github": github,
                "fix": github.then(|| fix_of(&f)),
            })
        })
        .collect();
    json!({
        "project": project,
        "assumes": "mode remote, one macOS node with unlimited room, prefer = \"nodes\", no run-time comparison",
        "has_remote_runs": project_runs_on.is_some(),
        "rows": rows,
    })
}

/// The audit of a registered project, read from its current definition. Starts nothing.
pub fn audit_view(d: &crate::Daemon, project: &str) -> Option<Value> {
    let pid = d.project_id_by_name(project)?;
    let def = d.current_def(pid);
    let runs_on = d
        .project(pid)
        .and_then(|p| p.services.remote.as_ref().map(|r| r.runs_on.clone()));
    let suites: Vec<(mason_testing::Suite, bool)> = def
        .testing
        .suites
        .iter()
        .map(|s| {
            let device = def
                .testing
                .environment(&s.env)
                .is_some_and(|e| mason_testing::env::device_of(e).is_some());
            (s.clone(), device)
        })
        .collect();
    let mut report = audit(
        project,
        runs_on.as_deref(),
        crate::place::coordinator_only(d),
        &suites,
    );
    let window = d.nodes.cfg(&d.cfg.config_dir).red_window;
    report["first_runs"] = json!(first_runs_of(d, Some(project), None, window));
    Some(report)
}

/// Per suite and host, the red count of the latest `window` first runs (all kept when `window`
/// is 0), of one `project` and, with `node`, only the suites that ran on that node (their
/// figures on the other hosts too).
pub fn first_runs_of(
    d: &crate::Daemon,
    project: Option<&str>,
    node: Option<&str>,
    window: usize,
) -> Vec<Value> {
    let window = if window == 0 {
        mason_store::FIRST_RUNS_KEPT as usize
    } else {
        window
    };
    let keys = d.store.first_run_keys().unwrap_or_default();
    let names: std::collections::HashMap<String, String> = d
        .store
        .list_nodes()
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.nid, r.name))
        .collect();
    keys.iter()
        .filter(|(p, s, _)| {
            project.is_none_or(|x| x == p)
                && node.is_none_or(|n| keys.iter().any(|(a, b, h)| a == p && b == s && h == n))
        })
        .map(|(p, s, h)| {
            let runs = crate::placetimes::first_runs(d, p, s, h);
            let r = crate::placetimes::reds(&runs, window);
            json!({
                "project": p,
                "suite": s,
                "host": names.get(h).unwrap_or(h),
                "red": r.red,
                "n": r.n,
            })
        })
        .collect()
}

/// The text line of one [`first_runs_of`] row.
pub fn first_run_line(r: &Value) -> String {
    format!(
        "  {} {} on {}: {} of the last {} red on the first run",
        r["project"].as_str().unwrap_or("?"),
        r["suite"].as_str().unwrap_or("?"),
        r["host"].as_str().unwrap_or("?"),
        r["red"],
        r["n"]
    )
}

/// The report as text lines: what stays on GitHub with its reason first, then what a node takes.
pub fn report_lines(report: &Value) -> Vec<String> {
    let rows = report["rows"].as_array().cloned().unwrap_or_default();
    let mut out = vec![format!(
        "placement audit of {} ({})",
        report["project"].as_str().unwrap_or("?"),
        report["assumes"].as_str().unwrap_or("")
    )];
    let github: Vec<&Value> = rows
        .iter()
        .filter(|r| r["stays_on_github"] == true)
        .collect();
    out.push(format!(
        "{} of {} suites still go to GitHub with a node free:",
        github.len(),
        rows.len()
    ));
    for r in &github {
        out.push(format!(
            "  {:<24} {}\n  {:<24}   fix: {}",
            r["suite"].as_str().unwrap_or("?"),
            r["text"].as_str().unwrap_or("?"),
            "",
            r["fix"].as_str().unwrap_or("?")
        ));
    }
    out.push("the rest:".into());
    for r in rows.iter().filter(|r| r["stays_on_github"] != true) {
        out.push(format!(
            "  {:<24} {}: {}",
            r["suite"].as_str().unwrap_or("?"),
            r["where"].as_str().unwrap_or("?"),
            r["text"].as_str().unwrap_or("?")
        ));
    }
    if let Some(runs) = report["first_runs"].as_array().filter(|a| !a.is_empty()) {
        out.push("first runs:".into());
        out.extend(runs.iter().map(first_run_line));
    }
    out
}
