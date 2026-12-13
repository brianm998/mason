// SPDX-License-Identifier: GPL-3.0-or-later

//! A clickable GitHub link for every live GitHub run of a landing batch or a task (#2663).
//!
//! Display only: nothing here decides a verdict or a placement. A piece that is on GitHub gets
//! the most exact page there is: the one running job's page, else the run's page; before the
//! run exists, the Actions list of its branch; while it waits for a MASON runner unit, the
//! repository's runners page (the pool counts the account's other running jobs, so that page
//! shows what holds them). A project that is not on GitHub has no web base and gets no link.
//! Only http(s) addresses are sent ([`crate::batch_ci::safe_url`]).

use crate::config::{HostCfg, ServicesCfg};
use crate::daemon::Daemon;
use crate::remote_runs::{Job, Seen};
use mason_protocol::{BatchLine, BatchSuiteProgress, CiLink, TaskRow};
use std::collections::BTreeSet;
use std::sync::Mutex;

/// What a link points at, as `CiLink.kind` and `BatchCi.url_kind` say it.
pub const RUN: &str = "run";
pub const JOB: &str = "job";
pub const ACTIONS: &str = "actions";
pub const RUNNERS: &str = "runners";

/// The web address of a GitHub API address: `https://api.github.com` is `https://github.com`;
/// an Enterprise `https://host/api/v3` is `https://host`; any other address (a fake host in a
/// test) is its own web side.
fn web_of_api(api: &str) -> String {
    let api = api.trim_end_matches('/');
    if api == "https://api.github.com" {
        return "https://github.com".into();
    }
    if let Some(host) = api.strip_suffix("/api/v3") {
        return host.to_string();
    }
    api.to_string()
}

/// A project's GitHub web base, `https://github.com/<owner>/<repo>`, from the repository host
/// the GitHub adapter uses: `[remote_runs]`, else the repository host, else the tracker (when it is
/// GitHub's). Empty for a project that is
/// not on GitHub.
pub fn base_of(s: &ServicesCfg) -> String {
    // The repository the remote runs go to is the one GitHub Actions runs in.
    if let Some(r) = &s.remote {
        if !r.repo.is_empty() && crate::batch_ci::safe_url(&r.api) == r.api {
            return format!("{}/{}", web_of_api(&r.api), r.repo.trim_matches('/'));
        }
    }
    if let Some(HostCfg::Github { api, repo, .. }) = &s.host {
        if !repo.is_empty() && crate::batch_ci::safe_url(api) == *api {
            return format!("{}/{}", web_of_api(api), repo.trim_matches('/'));
        }
    }
    s.tracker
        .as_ref()
        .filter(|t| t.plugin.is_none() && !t.repo.is_empty())
        .filter(|t| t.api.trim_end_matches('/') == "https://api.github.com")
        .map(|t| format!("https://github.com/{}", t.repo.trim_matches('/')))
        .unwrap_or_default()
}

/// The web base of the project named `project` (empty when it is not on GitHub).
pub fn base_for(d: &Daemon, project: &str) -> String {
    d.projects()
        .values()
        .find(|p| p.id == project)
        .map(|p| base_of(&p.services))
        .unwrap_or_default()
}

/// Percent-encode everything but unreserved characters.
fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The Actions list filtered to a branch or ref (the whole list without one).
pub fn actions_url(base: &str, ref_name: &str) -> String {
    if base.is_empty() {
        return String::new();
    }
    let r = ref_name.strip_prefix("refs/heads/").unwrap_or(ref_name);
    if r.is_empty() {
        format!("{base}/actions")
    } else {
        format!("{base}/actions?query=branch%3A{}", pct(r))
    }
}

/// The repository's runners page.
pub fn runners_url(base: &str) -> String {
    if base.is_empty() {
        String::new()
    } else {
        format!("{base}/actions/runners")
    }
}

/// The pool's `(used, limit)`, read (one broker lock) only when `needed`: a run waiting for a
/// unit is the one place it is said.
pub fn pool_of(d: &Daemon, needed: bool) -> (u32, u32) {
    if !needed {
        return (0, 0);
    }
    (
        d.broker.used(mason_scheduler::GHA),
        d.broker.limit(mason_scheduler::GHA).unwrap_or(0),
    )
}

/// The page that shows one GitHub piece, and the words for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub url: String,
    pub kind: &'static str,
    pub label: String,
}

/// What a piece on GitHub links to. `run_url` is the run's page (empty while GitHub has not made
/// it), `waiting` is a request still waiting for a pool unit. `None` when nothing is known: no
/// web base and no run address.
pub fn pick(
    base: &str,
    run_url: &str,
    jobs: &[Job],
    waiting: bool,
    ref_name: &str,
    pool: (u32, u32),
) -> Option<Pick> {
    if waiting {
        let url = runners_url(base);
        return (!url.is_empty()).then(|| Pick {
            url,
            kind: RUNNERS,
            label: format!("waiting for a runner unit ({}/{})", pool.0, pool.1),
        });
    }
    if !run_url.is_empty() {
        let running: Vec<&Job> = jobs
            .iter()
            .filter(|j| j.state == "running" && !j.url.is_empty())
            .collect();
        return Some(match running.as_slice() {
            [one] => Pick {
                url: one.url.clone(),
                kind: JOB,
                label: format!("job {}", one.name),
            },
            _ => Pick {
                url: run_url.to_string(),
                kind: RUN,
                label: "run".into(),
            },
        });
    }
    let url = actions_url(base, ref_name);
    (!url.is_empty()).then(|| Pick {
        url,
        kind: ACTIONS,
        label: "queued on GitHub".into(),
    })
}

/// The kind a link's address shows, for a client that was only given the address.
pub fn kind_of_url(u: &str) -> &'static str {
    if u.ends_with("/actions/runners") {
        RUNNERS
    } else if u.contains("/actions?query=") || u.ends_with("/actions") {
        ACTIONS
    } else if u.contains("/job/") {
        JOB
    } else {
        RUN
    }
}

/// Put `name`'s link on a landing suite placed on GitHub.
pub fn decorate_suite(
    s: &mut BatchSuiteProgress,
    base: &str,
    seen: Option<&Seen>,
    pool: (u32, u32),
) {
    let p = match seen {
        Some(r) => pick(base, &r.url, &r.jobs, r.waiting, &r.ref_name, pool),
        // Not in the registry yet: the run is not made, and nothing says it waits for a unit.
        None => pick(base, "", &[], false, "", pool),
    };
    if let Some(p) = p {
        s.url = p.url;
        s.url_label = p.label;
    }
}

fn link(label: String, url: &str, kind: &str) -> CiLink {
    CiLink {
        label,
        url: url.to_string(),
        kind: kind.to_string(),
    }
}

fn push(out: &mut Vec<CiLink>, l: CiLink) {
    if !crate::batch_ci::safe_url(&l.url).is_empty() && !out.iter().any(|o| o.url == l.url) {
        out.push(l);
    }
}

fn kind_word(kind: &str) -> &'static str {
    match kind {
        JOB => "job",
        ACTIONS => "queued",
        RUNNERS => "runners",
        _ => "run",
    }
}

/// Every live GitHub piece of batch `batch`: its suites (as `suites` carries them, when the
/// view has them), the runs the registry has under its id (lint, the post-land tier), its CI,
/// its PR, and the debt payments of its members.
#[allow(clippy::too_many_arguments)]
pub fn batch_links(
    d: &Daemon,
    base: &str,
    batch: u64,
    members: &[u64],
    suites: &[BatchSuiteProgress],
    ci: Option<&mason_protocol::BatchCi>,
    pr: &str,
) -> Vec<CiLink> {
    let scope = d.cfg.hosts_dir();
    let mut out: Vec<CiLink> = vec![];
    let runs = crate::remote_runs::seen(&scope, &format!("b{batch}-"));
    let own: Vec<(u64, Vec<crate::remote_runs::TaskRun>)> = members
        .iter()
        .map(|t| (*t, crate::remote_runs::of_task(&scope, *t)))
        .collect();
    let waiting =
        runs.iter().any(|r| r.waiting) || own.iter().any(|(_, v)| v.iter().any(|r| r.waiting));
    let pool = pool_of(d, waiting);
    for s in suites.iter().filter(|s| s.place == "GitHub") {
        let kind = kind_of_url(&s.url);
        push(
            &mut out,
            link(format!("{} {}", s.name, kind_word(kind)), &s.url, kind),
        );
    }
    for r in runs.iter().filter(|r| !r.node) {
        let name = crate::batch_progress::suite_of(&r.id);
        if suites.iter().any(|s| s.name == name && s.place == "GitHub") {
            continue;
        }
        if let Some(p) = pick(base, &r.url, &r.jobs, r.waiting, &r.ref_name, pool) {
            push(
                &mut out,
                link(format!("{name} {}", kind_word(p.kind)), &p.url, p.kind),
            );
        }
    }
    for (_, mine) in &own {
        for r in mine.iter().filter(|r| !r.node) {
            // A debt payment of a member, or a request of the batch's own waiting for a unit.
            if r.kind != "debt payment" && !r.waiting {
                continue;
            }
            if let Some(p) = pick(base, &r.url, &r.jobs, r.waiting, &r.ref_name, pool) {
                let what = if r.suite.is_empty() {
                    r.kind.clone()
                } else {
                    format!("{} {}", r.kind, r.suite)
                };
                let label = if p.kind == RUNNERS {
                    "runners".to_string()
                } else {
                    format!("{what} {}", kind_word(p.kind))
                };
                push(&mut out, link(label, &p.url, p.kind));
            }
        }
    }
    if let Some(c) = ci.filter(|c| matches!(c.state.as_str(), "queued" | "running")) {
        let name = c
            .workflows
            .first()
            .map(|w| w.workflow.as_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("CI");
        push(
            &mut out,
            link(
                format!("CI: {name}"),
                &c.url,
                if c.url_kind.is_empty() {
                    RUN
                } else {
                    &c.url_kind
                },
            ),
        );
    }
    if !pr.is_empty() {
        let label = members
            .iter()
            .flat_map(|t| crate::landing::ci_links_of(&d.cfg.task_dir(*t)))
            .find(|l| l.url == pr)
            .map_or_else(|| "PR".to_string(), |l| l.label);
        push(&mut out, link(label, pr, "pull_request"));
    }
    out
}

/// The first pull request address among the members' links (PR mode).
pub fn pr_of(d: &Daemon, members: &[u64]) -> String {
    members
        .iter()
        .flat_map(|t| crate::landing::ci_links_of(&d.cfg.task_dir(*t)))
        .find(|l| l.kind == "pull_request")
        .map(|l| crate::batch_ci::safe_url(&l.url))
        .unwrap_or_default()
}

/// The live GitHub runs of `task`'s own step: agent check, test step, debt payment, and a request
/// waiting for a pool unit.
pub fn task_links(d: &Daemon, base: &str, task: u64) -> Vec<CiLink> {
    let mut out = vec![];
    let runs = crate::remote_runs::of_task(&d.cfg.hosts_dir(), task);
    let pool = pool_of(d, runs.iter().any(|r| r.waiting));
    for r in runs.iter().filter(|r| !r.node) {
        let Some(p) = pick(base, &r.url, &r.jobs, r.waiting, &r.ref_name, pool) else {
            continue;
        };
        let what = if r.suite.is_empty() {
            r.kind.clone()
        } else {
            format!("{} {}", r.kind, r.suite)
        };
        let label = if p.kind == RUNNERS {
            format!("{} {}", r.kind, p.label)
        } else {
            format!("{what} {}", kind_word(p.kind))
        };
        push(&mut out, link(label, &p.url, p.kind));
    }
    out
}

/// Does the task have an unfinished GitHub entry in the registry (a request waiting for a unit
/// counts)?
pub fn task_on_github(d: &Daemon, task: u64) -> bool {
    crate::remote_runs::of_task(&d.cfg.hosts_dir(), task)
        .iter()
        .any(|r| !r.node)
}

fn has_link(l: &[CiLink]) -> bool {
    l.iter()
        .any(|l| !crate::batch_ci::safe_url(&l.url).is_empty())
}

/// The rule: when the active part of a batch is on GitHub, `github_links` holds at least one
/// http(s) link. A suite on GitHub, live CI, or a PR the batch waits on is the active part.
pub fn batch_rule_ok(b: &BatchLine) -> bool {
    let live_ci =
        b.ci.as_ref()
            .is_some_and(|c| matches!(c.state.as_str(), "queued" | "running"));
    let on_github = b.suites.iter().any(|s| s.place == "GitHub")
        || (b.running && live_ci)
        || (b.running && !b.pr_url.is_empty());
    !on_github || has_link(&b.github_links)
}

/// The rule for a task: `has_github_run` (an unfinished GitHub entry in the registry, see
/// [`task_on_github`]) needs at least one http(s) link in `active_github`.
pub fn task_rule_ok(row: &TaskRow, has_github_run: bool) -> bool {
    !has_github_run || has_link(&row.active_github)
}

static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Log a WARN once per `key` (never panics).
fn warn_once(key: String, text: &str) {
    let first = WARNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone());
    if first {
        tracing::warn!("{key}: {text}");
    }
}

/// Check the rule at run time for a built batch of a project with a GitHub web base: a WARN,
/// once per batch, when it fails.
pub fn check_batch(base: &str, b: &BatchLine) {
    if !base.is_empty() && !batch_rule_ok(b) {
        warn_once(
            format!("batch {}", b.id),
            "its active part is on GitHub but it sends no GitHub link",
        );
    }
}

/// The same for a task's row.
pub fn check_task(base: &str, task: u64, links: &[CiLink], has_github_run: bool) {
    if !base.is_empty() && has_github_run && !has_link(links) {
        warn_once(
            format!("task {task}"),
            "it has a GitHub run but sends no GitHub link",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://github.com/o/r";

    fn job(name: &str, state: &str, url: &str) -> Job {
        Job {
            name: name.into(),
            state: state.into(),
            url: url.into(),
            ..Default::default()
        }
    }

    #[test]
    fn one_running_job_links_its_page_two_link_the_run() {
        let one = [
            job("plan", "done", "https://x/job/1"),
            job("run", "running", "https://x/job/2"),
        ];
        let p = pick(BASE, "https://x/runs/9", &one, false, "r", (1, 4)).unwrap();
        assert_eq!((p.url.as_str(), p.kind), ("https://x/job/2", JOB));
        let two = [
            job("run (1)", "running", "https://x/job/2"),
            job("run (2)", "running", "https://x/job/3"),
        ];
        let p = pick(BASE, "https://x/runs/9", &two, false, "r", (1, 4)).unwrap();
        assert_eq!((p.url.as_str(), p.kind), ("https://x/runs/9", RUN));
    }

    #[test]
    fn before_the_run_exists_the_branch_list_and_waiting_the_runners_page() {
        let p = pick(BASE, "", &[], false, "mason/ci/b1 x", (0, 0)).unwrap();
        assert_eq!(p.kind, ACTIONS);
        assert_eq!(
            p.url,
            "https://github.com/o/r/actions?query=branch%3Amason%2Fci%2Fb1%20x"
        );
        let p = pick(BASE, "", &[], true, "", (3, 4)).unwrap();
        assert_eq!(p.url, "https://github.com/o/r/actions/runners");
        assert_eq!(p.label, "waiting for a runner unit (3/4)");
        assert_eq!(p.kind, RUNNERS);
    }

    #[test]
    fn a_project_not_on_github_gets_no_link() {
        assert_eq!(pick("", "", &[], false, "r", (0, 0)), None);
        assert_eq!(pick("", "", &[], true, "", (0, 0)), None);
        assert_eq!(base_of(&ServicesCfg::default()), "");
    }

    #[test]
    fn the_web_base_comes_from_the_host_config() {
        assert_eq!(web_of_api("https://api.github.com/"), "https://github.com");
        assert_eq!(web_of_api("https://ghe.x/api/v3"), "https://ghe.x");
        assert_eq!(web_of_api("http://127.0.0.1:9"), "http://127.0.0.1:9");
        let s = ServicesCfg {
            host: Some(HostCfg::Github {
                api: "https://api.github.com".into(),
                repo: "o/r".into(),
                token: String::new(),
                required_checks: vec![],
            }),
            ..Default::default()
        };
        assert_eq!(base_of(&s), BASE);
    }

    #[test]
    fn kinds_are_read_back_from_addresses() {
        assert_eq!(
            kind_of_url("https://github.com/o/r/actions/runners"),
            RUNNERS
        );
        assert_eq!(
            kind_of_url("https://github.com/o/r/actions?query=branch%3Ax"),
            ACTIONS
        );
        assert_eq!(
            kind_of_url("https://github.com/o/r/actions/runs/1/job/2"),
            JOB
        );
        assert_eq!(kind_of_url("https://github.com/o/r/actions/runs/1"), RUN);
    }

    #[test]
    fn the_rule_fails_for_a_github_suite_without_a_link() {
        let mut b = BatchLine {
            suites: vec![BatchSuiteProgress {
                name: "cargo-workspace".into(),
                place: "GitHub".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(!batch_rule_ok(&b));
        b.github_links.push(CiLink {
            label: "cargo-workspace run".into(),
            url: "https://github.com/o/r/actions/runs/1".into(),
            kind: RUN.into(),
        });
        assert!(batch_rule_ok(&b));
        // A batch with nothing on GitHub needs no link.
        assert!(batch_rule_ok(&BatchLine::default()));
        // A link that is not http(s) does not count.
        b.github_links[0].url = "file:///x".into();
        assert!(!batch_rule_ok(&b));
    }

    #[test]
    fn the_rule_for_a_task_and_for_live_ci() {
        let mut row = TaskRow::default();
        assert!(task_rule_ok(&row, false));
        assert!(!task_rule_ok(&row, true));
        row.active_github.push(link("x".into(), "https://a/b", RUN));
        assert!(task_rule_ok(&row, true));
        let b = BatchLine {
            running: true,
            ci: Some(mason_protocol::BatchCi {
                state: "queued".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!batch_rule_ok(&b));
    }
}
