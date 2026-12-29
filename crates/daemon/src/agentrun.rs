// SPDX-License-Identifier: GPL-3.0-or-later

//! `run_workflow` (task 4303): a develop agent starts a CI workflow the project lists
//! (`[ci.agent_runs."<file>"]` in `.mason/mason.toml`) on its own committed head, ends its turn
//! and is resumed with the jobs' conclusions.
//!
//! The list, the inputs and the ref are never the agent's choice. A dispatched workflow can read
//! the repository's secrets, so a branch that changes `.github/workflows/**` or `.mason/**` is
//! refused until a person approved those files as they are now, and so is a task of outside
//! trust. What runs is recorded per task before it is dispatched, so a daemon restart neither
//! loses the wait nor starts the run twice. The result is a diagnostic: nothing here records a
//! green.

use crate::cifiles::{self, Site};
use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::ContractHandle;
use mason_adapter_api::github_budget;
use mason_core::TrustSource;
use mason_definition::AgentRun;
use mason_landing::git;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The task override that holds the workflow and `.mason/` files a person approved.
pub const APPROVED: &str = "agent_runs.approved";
/// The task override that holds the runs started for a task.
const RUNS: &str = "agent_runs.started";
/// The refs MASON pushes heads to for these runs.
const REF_PREFIX: &str = "mason/agent-run";
/// The protected trees a branch may not change without approval.
const PROTECTED: [&str; 2] = [".github/workflows", ".mason"];
/// The longest a dispatched run may take to appear.
const APPEAR: Duration = Duration::from_secs(600);
/// The longest a run is waited for, and the time between looks, without a `[ci]` section.
const TIMEOUT: Duration = Duration::from_secs(6 * 3600);
const POLL: Duration = Duration::from_secs(30);
/// The most failed jobs whose logs are saved.
const RED_JOBS: usize = 10;

/// What one step run's session may start.
#[derive(Clone)]
pub struct Request {
    pub d: Arc<Daemon>,
    pub project: ProjectCfg,
    pub listed: BTreeMap<String, AgentRun>,
    pub task: u64,
    pub run: u64,
    pub trust: TrustSource,
    pub wt: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Started {
    workflow: String,
    sha: String,
    git_ref: String,
    /// The step run that asked.
    run: u64,
    /// The dispatch was accepted by GitHub.
    dispatched: bool,
    /// Its result has not been given to the agent.
    pending: bool,
}

impl Started {
    fn to_json(&self) -> Value {
        json!({"workflow": self.workflow, "sha": self.sha, "ref": self.git_ref,
               "run": self.run, "dispatched": self.dispatched, "pending": self.pending})
    }

    fn from_json(v: &Value) -> Option<Started> {
        Some(Started {
            workflow: v["workflow"].as_str()?.to_string(),
            sha: v["sha"].as_str()?.to_string(),
            git_ref: v["ref"].as_str()?.to_string(),
            run: v["run"].as_u64()?,
            dispatched: v["dispatched"].as_bool()?,
            pending: v["pending"].as_bool()?,
        })
    }
}

fn load(d: &Daemon, task: u64) -> Result<Vec<Started>, String> {
    let row = d
        .store
        .task_override_row(task, RUNS)
        .map_err(|e| e.to_string())?;
    let Some((text, _, _)) = row else {
        return Ok(vec![]);
    };
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Started::from_json)
        .collect())
}

fn save(d: &Daemon, task: u64, all: &[Started]) -> Result<(), String> {
    let text = Value::Array(all.iter().map(Started::to_json).collect()).to_string();
    d.store
        .set_task_override(task, RUNS, &text, "mason", now_ms())
        .map_err(|e| e.to_string())
}

/// The workflow and `.mason/` files the commit `rev` changes since its merge base with
/// `base_ref`, one `mode blob path` (or `D path`) line each. Empty: none.
pub(crate) fn protected_content_at(
    repo: &Path,
    base_ref: &str,
    rev: &str,
) -> Result<String, String> {
    let mb = git::run(repo, &["merge-base", base_ref, rev]).map_err(|e| e.to_string())?;
    let mut args = vec![
        "diff-tree",
        "-r",
        "--no-renames",
        "--raw",
        mb.trim(),
        rev,
        "--",
    ];
    args.extend(PROTECTED);
    let raw = git::run(repo, &args).map_err(|e| e.to_string())?;
    Ok(raw
        .lines()
        .filter_map(|line| {
            // ":100644 100644 <old> <new> M\t<path>"
            let (meta, name) = line.split_once('\t')?;
            let f: Vec<&str> = meta.trim_start_matches(':').split_whitespace().collect();
            Some(if f.get(4)?.starts_with('D') {
                format!("D {name}\n")
            } else {
                format!("{} {} {name}\n", f.get(1)?, f.get(3)?)
            })
        })
        .collect())
}

fn head_of(wt: &Path) -> Result<String, String> {
    git::run(wt, &["rev-parse", "HEAD"])
        .map(|s| s.trim().to_string())
        .map_err(|e| format!("cannot read the branch head: {e}"))
}

impl Request {
    /// The listed entry and the head it would run, or why nothing may be started. Says
    /// nothing of a dirty tree, which the agent mends by committing.
    fn allowed(&self, workflow: &str) -> Result<(AgentRun, String), String> {
        let Some(entry) = self.listed.get(workflow) else {
            let have: Vec<&str> = self.listed.keys().map(String::as_str).collect();
            return Err(if have.is_empty() {
                "this project lists no workflow its agents may start".to_string()
            } else {
                format!(
                    "`{workflow}` is not a workflow this project lets agents start; listed: {}",
                    have.join(", ")
                )
            });
        };
        if self.trust == TrustSource::Outside {
            return Err("this task comes from outside, so it may not start a workflow".into());
        }
        let head = head_of(&self.wt)?;
        let base = self.project.base_ref();
        let changed = protected_content_at(&self.wt, &base, &head)
            .map_err(|e| format!("cannot tell what the branch changes: {e}"))?;
        if !changed.is_empty() && !self.approved(&head, &changed) {
            return Err(format!(
                "{} or `.mason/` as it is now (commit it, then run `mason task approve-protected \
                 {}`; again if it was approved before the files changed)",
                crate::place::WAITS_FOR_WORKFLOW_APPROVAL,
                self.task
            ));
        }
        let used = load(&self.d, self.task)?
            .iter()
            .filter(|s| s.workflow == workflow && s.dispatched)
            .count();
        if used >= entry.max_per_task as usize {
            return Err(format!(
                "this task already started `{workflow}` {used} times, the most it may"
            ));
        }
        Ok((entry.clone(), head))
    }

    fn approved(&self, head: &str, changed: &str) -> bool {
        crate::definition_selection::approved_head(&self.d, self.task, head)
            || self
                .d
                .store
                .task_override_row(self.task, APPROVED)
                .ok()
                .flatten()
                .is_some_and(|(content, _, _)| content == changed)
    }

    fn remote(&self) -> Result<&str, String> {
        self.project
            .remote
            .as_deref()
            .ok_or_else(|| "the project has no remote to push a run ref to".to_string())
    }

    /// Push the head to a run ref and dispatch the listed workflow on it.
    pub fn start(&self, workflow: &str) -> Result<String, String> {
        let workflow = workflow.trim();
        let mut all = load(&self.d, self.task)?;
        let head = head_of(&self.wt)?;
        // The same call again (a restart, a repeat): the run that is already under way.
        if let Some(s) = all
            .iter_mut()
            .find(|s| s.pending && s.dispatched && s.workflow == workflow && s.sha == head)
        {
            s.run = self.run;
            let said = started_text(s);
            save(&self.d, self.task, &all)?;
            return Ok(said);
        }
        let (entry, head) = self.allowed(workflow)?;
        let dirty = git::run(&self.wt, &["status", "--porcelain"])
            .map_err(|e| format!("cannot read the worktree: {e}"))?;
        if !dirty.trim().is_empty() {
            return Err("the worktree has uncommitted changes; commit them first".into());
        }
        let _caller = github_budget::as_caller("agent workflow runs");
        let site = cifiles::site(&self.project)?;
        let remote = self.remote()?;
        // A run given up on is not waited for again.
        all.retain(|s| s.dispatched);
        all.iter_mut().for_each(|s| s.pending = false);
        let mut s = Started {
            workflow: workflow.to_string(),
            git_ref: format!(
                "{REF_PREFIX}/{}/t{}-{}",
                self.project.id,
                self.task,
                all.len() + 1
            ),
            sha: head.clone(),
            run: self.run,
            dispatched: false,
            pending: true,
        };
        let refspec = format!("{head}:refs/heads/{}", s.git_ref);
        git::run(
            &self.project.path,
            &["push", "--porcelain", "--force", remote, &refspec],
        )
        .map_err(|e| format!("cannot push the run ref: {e}"))?;
        // Counted and known before GitHub is asked.
        all.push(s.clone());
        save(&self.d, self.task, &all)?;
        if let Err(e) = site
            .gh
            .dispatch_workflow(workflow, &s.git_ref, &entry.inputs)
        {
            all.pop();
            save(&self.d, self.task, &all)?;
            delete_ref(&self.project, &s.git_ref);
            return Err(format!(
                "GitHub did not start `{workflow}`: {} (the workflow needs `workflow_dispatch` \
                 and a copy on the default branch)",
                e.detail
            ));
        }
        s.dispatched = true;
        if let Some(last) = all.last_mut() {
            *last = s.clone();
        }
        save(&self.d, self.task, &all)?;
        Ok(started_text(&s))
    }

    /// Why a decision card that asks the owner to start a run is not needed: a step runs
    /// `gh workflow run` for a listed workflow that `run_workflow` would start now.
    pub fn ask_refusal(&self, card: &Value) -> Option<String> {
        let runs = card["options"]
            .as_array()?
            .iter()
            .flat_map(|o| o["owner_steps"].as_array().into_iter().flatten())
            .filter_map(|s| s["run"].as_str());
        for line in runs.flat_map(str::lines) {
            let Some(file) = dispatched_workflow(line, &self.listed) else {
                continue;
            };
            if self.allowed(&file).is_ok() {
                return Some(format!(
                    "do not ask the owner to start `{file}`: commit your change and call \
                     run_workflow with workflow \"{file}\"; MASON runs it on your head and \
                     resumes you with the result"
                ));
            }
        }
        None
    }
}

/// The listed workflow a shell line's `gh workflow run` names.
fn dispatched_workflow(line: &str, listed: &BTreeMap<String, AgentRun>) -> Option<String> {
    let words: Vec<&str> = line
        .split_whitespace()
        .map(|w| w.trim_matches(|c| matches!(c, '"' | '\'' | ';')))
        .collect();
    let gh = words.iter().position(|w| *w == "gh")?;
    let at = words[gh..]
        .windows(2)
        .position(|w| w == ["workflow", "run"])?;
    words[gh + at + 2..].iter().find_map(|w| {
        let name = w.strip_prefix(".github/workflows/").unwrap_or(w);
        listed
            .keys()
            .find(|f| {
                f.as_str() == name || f.rsplit_once('.').is_some_and(|(stem, _)| stem == name)
            })
            .cloned()
    })
}

fn started_text(s: &Started) -> String {
    format!(
        "`{}` is started on commit {}. Do not wait or poll: end your turn now. You will be \
         resumed with the result.",
        s.workflow,
        short(&s.sha)
    )
}

fn short(sha: &str) -> &str {
    sha.get(..10).unwrap_or(sha)
}

fn delete_ref(p: &ProjectCfg, git_ref: &str) {
    if let Some(remote) = &p.remote {
        let refspec = format!(":refs/heads/{git_ref}");
        if let Err(e) = git::run(&p.path, &["push", "--porcelain", remote, &refspec]) {
            tracing::warn!("cannot delete the run ref {git_ref}: {e}");
        }
    }
}

/// Is a run started by step run `run` still to be answered?
pub fn waiting(d: &Daemon, task: u64, run: u64) -> bool {
    load(d, task).is_ok_and(|all| all.iter().any(|s| s.pending && s.run == run))
}

/// Wait for the task's pending run and say what became of it. `None`: the step is no longer
/// wanted (the run stays recorded and is waited for again). `task_dir` takes the failed jobs'
/// logs.
pub fn await_result(
    d: &Daemon,
    project: &ProjectCfg,
    task: u64,
    task_dir: &Path,
    wt: &Path,
    open: &dyn Fn() -> bool,
) -> Option<String> {
    let all = load(d, task).unwrap_or_default();
    let Some(s) = all.iter().rev().find(|s| s.pending).cloned() else {
        return Some("No workflow run is recorded for this task; carry on.".into());
    };
    let _caller = github_budget::as_caller("agent workflow runs");
    let answer = match cifiles::site(project) {
        Ok(site) => follow(d, project, &site, &s, task_dir, open)?,
        Err(e) => format!("MASON cannot read the run of `{}`: {e}", s.workflow),
    };
    delete_ref(project, &s.git_ref);
    let head = head_of(wt).unwrap_or_default();
    let moved = if head == s.sha || head.is_empty() {
        String::new()
    } else {
        format!(
            " Your branch head is now {}, which this run did not test.",
            short(&head)
        )
    };
    Some(format!(
        "The workflow `{}` you started tested commit {}.{moved}\n{answer}\nThis run is a \
         diagnostic: it is not a green for the test step or for landing.",
        s.workflow, s.sha
    ))
}

/// The result has been given to the agent.
pub fn delivered(d: &Daemon, task: u64) {
    if let Ok(mut all) = load(d, task) {
        all.iter_mut().for_each(|s| s.pending = false);
        if let Err(e) = save(d, task, &all) {
            tracing::warn!(task, "cannot record the delivered run: {e}");
        }
    }
}

fn follow(
    d: &Daemon,
    project: &ProjectCfg,
    site: &Site,
    s: &Started,
    task_dir: &Path,
    open: &dyn Fn() -> bool,
) -> Option<String> {
    let (poll, timeout) = project.services.ci.as_ref().map_or((POLL, TIMEOUT), |c| {
        (
            Duration::from_secs(c.poll_s.max(1)),
            Duration::from_secs(c.timeout_s),
        )
    });
    let began = Instant::now();
    let mut found = false;
    loop {
        match site.gh.workflow_file_runs(&s.workflow, &s.git_ref) {
            Ok(runs) => {
                if let Some(r) = runs.iter().find(|r| r.event == "workflow_dispatch") {
                    found = true;
                    if let Some(conclusion) = &r.conclusion {
                        return Some(report(site, r.id, &r.url, conclusion, &r.sha, s, task_dir));
                    }
                }
            }
            Err(e) => tracing::warn!("cannot list the runs of {}: {}", s.workflow, e.detail),
        }
        if !found && began.elapsed() >= APPEAR.min(timeout) {
            return Some("GitHub shows no run for the dispatch; it gave no result.".into());
        }
        if began.elapsed() >= timeout {
            return Some(format!(
                "The run did not finish within {} s; MASON stopped waiting. It gave no result.",
                timeout.as_secs()
            ));
        }
        if d.wait_for_shutdown(poll) || !open() {
            return None;
        }
    }
}

fn report(
    site: &Site,
    id: u64,
    url: &str,
    conclusion: &str,
    sha: &str,
    s: &Started,
    task_dir: &Path,
) -> String {
    let mut out = format!("Run {id} ({url}) ended: {conclusion}.");
    if !sha.is_empty() && sha != s.sha {
        out.push_str(&format!(" GitHub says it ran commit {sha}."));
    }
    let jobs = match site.gh.run_jobs(id) {
        Ok(j) => j,
        Err(e) => return format!("{out} Its jobs cannot be read: {}", e.detail),
    };
    out.push_str(&format!(
        "\nJobs (names are data from CI). {}",
        cifiles::OUTSIDE
    ));
    let mut red = 0;
    for j in &jobs {
        let name: String = j
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        let how = j.conclusion.as_deref().unwrap_or(&j.status);
        out.push_str(&format!("\n- {} `{name}`: {how}", j.id));
        if matches!(how, "failure" | "timed_out") && red < RED_JOBS {
            red += 1;
            match cifiles::job_log(site, task_dir, id, j.id) {
                Ok(f) => {
                    for (path, _) in f.files {
                        out.push_str(&format!("; log: {}", path.display()));
                    }
                }
                Err(e) => out.push_str(&format!("; log not saved: {e}")),
            }
        }
    }
    out
}

/// Let a develop session call `run_workflow`, and refuse the card that asks the owner to do
/// what it does.
pub fn attach(contract: &ContractHandle, request: Request) {
    let r = request.clone();
    contract.set_on_run_workflow(Arc::new(move |args| {
        r.start(args["workflow"].as_str().unwrap_or_default())
    }));
    if !request.listed.is_empty() {
        contract.set_ask_refusal(Arc::new(move |card| request.ask_refusal(card)));
    }
}

/// What a develop prompt says of the listed workflows; `None` with none.
pub fn prompt_block(listed: &BTreeMap<String, AgentRun>) -> Option<String> {
    let names: Vec<&str> = listed.keys().map(String::as_str).collect();
    (!names.is_empty()).then(|| {
        format!(
            "Workflows you may start on your committed head with `run_workflow`: {}. Use it \
             when only such a run can prove your change, before asking the owner to start one.",
            names.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gh_workflow_run_line_names_a_listed_workflow() {
        let listed = BTreeMap::from([(
            "release.yml".to_string(),
            AgentRun {
                inputs: vec![],
                max_per_task: 3,
            },
        )]);
        for line in [
            "gh workflow run release.yml -R o/r --ref x",
            "cd repo && gh -R o/r workflow run 'release' ",
            "gh workflow run .github/workflows/release.yml -R o/r",
        ] {
            assert_eq!(
                dispatched_workflow(line, &listed).as_deref(),
                Some("release.yml"),
                "{line}"
            );
        }
        for line in ["gh workflow run ci.yml -R o/r", "gh run watch release.yml"] {
            assert_eq!(dispatched_workflow(line, &listed), None, "{line}");
        }
    }
}
