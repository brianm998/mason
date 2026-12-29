// SPDX-License-Identifier: GPL-3.0-or-later

//! Release notes for every build (task 1697, decision 1860). The rules are
//! `mason_releases::notes`; this file gathers what landed, asks an agent, records the answer
//! and puts the body into the draft.
//!
//! - The range is `<last public tag>..<the build's base commit>`, not "since the previous
//!   build": the owner may publish any pending draft, so each draft's notes cover everything
//!   since the last *public* release. The tag comes from the records as they are now, not from
//!   the accounting snapshot, which can lag a publish.
//! - The agent is one light-tier session that reads nothing but the prompt. If it cannot start,
//!   ends without a usable answer, or no account will take it, the notes are the plain list of
//!   task titles ([`mason_releases::notes::fallback`]).
//! - Notes are made after the build is recorded ready. Nothing here can change its outcome.
//! - When a build turns public, the notes of every newer draft are made again from the new
//!   baseline, unless the owner edited them: those are flagged, never rewritten
//!   ([`on_public`]). The owner's regenerate shares [`generate`] with that trigger.

use super::accounting::{commits_range, facts_of, local_tags};
use super::commands::Refusal;
use super::version::config_of;
use crate::Daemon;
use mason_adapter_api::release_provider::ReleaseProvider;
use mason_adapter_api::{AgentEvent, Outcome, SessionSpec, StepKind};
use mason_core::*;
use mason_engine::World;
use mason_releases::accounting as acct;
use mason_releases::notes::{self as rules, task_id, CommitItem, Input, Line, Regen, TaskItem};
use mason_releases::{plan, Train};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Whatever writes the notes: a light-tier session in production, a script in tests.
pub trait NotesAgent: Send + Sync {
    /// The agent's answer to the prompt, or why there is none.
    fn write(&self, d: &Arc<Daemon>, project: ProjectId, prompt: &str) -> Result<String, String>;
}

/// How long the session may run.
const SESSION_DEADLINE: Duration = Duration::from_secs(180);

/// One session on the light tier of the project's provider, in an empty directory, read-only,
/// with no contract tool: the answer is the text it writes.
pub struct SessionAgent;

impl NotesAgent for SessionAgent {
    fn write(&self, d: &Arc<Daemon>, project: ProjectId, prompt: &str) -> Result<String, String> {
        let p = d.project(project).ok_or("the project is gone")?;
        crate::sidepick::run(d, p, true, 0, |p, again| {
            let mut refused = None;
            let said = write_on(d, project, p, prompt, again, &mut refused);
            (said, refused)
        })
    }
}

/// One notes session on `p`'s account; `refused` says why the provider would not run it.
fn write_on(
    d: &Arc<Daemon>,
    project: ProjectId,
    p: &crate::config::ProjectCfg,
    prompt: &str,
    again: &str,
    refused: &mut Option<mason_adapters::runner::HoldReason>,
) -> Result<String, String> {
    let (agent, eff) = crate::jobs::session_agent_for(d, p);
    let entry = crate::tier_uses::entry(&eff, "release-notes");
    let dir = d.cfg.data_dir.join("release-notes");
    std::fs::create_dir_all(&dir).map_err(|e| format!("no directory for the session: {e}"))?;
    let adapter = crate::jobs::adapter_for(d, p, &dir);
    let mut spec = SessionSpec::new(StepKind::Chat, prompt, &dir);
    // Not an owner chat: no owner to offer choices to (task 2263).
    spec.tools = Some(vec![]);
    spec.model = crate::sidepick::account_model(d, &p.account).or(entry.model);
    spec.effort = entry.effort;
    crate::tier_uses::record(
        d,
        "release-notes",
        0,
        agent.provider.name(),
        &spec.model,
        &spec.effort,
    );
    spec.access = Some(mason_adapter_api::Access::ReadOnly);
    spec.env = p.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    spec.tool_timeout = Duration::from_secs(120);
    spec.deadline = Some(SESSION_DEADLINE);
    spec.run_key = Some(format!(
        "relnotes{}x{}{again}",
        project.0,
        crate::daemon::now_ms()
    ));
    let mut h = adapter
        .start(spec)
        .map_err(|e| format!("the agent could not be started: {e}"))?;
    let mut text = String::new();
    while let Some(ev) = h.next_event() {
        match ev {
            AgentEvent::Text(t) => {
                text.push_str(&t);
                text.push('\n');
            }
            AgentEvent::Finished(Outcome::Accepted | Outcome::NoResult) => break,
            AgentEvent::Finished(other) => {
                *refused = crate::holds::hold_reason_of(&other);
                return Err(format!("the session ended without an answer: {other:?}"));
            }
            _ => {}
        }
    }
    if text.trim().is_empty() {
        return Err("the session wrote nothing".into());
    }
    Ok(text)
}

/// What a regeneration recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub build: u64,
    pub source: String,
    pub body: String,
    /// The draft's body could not be updated; the record has the notes all the same.
    pub warning: Option<String>,
}

impl Done {
    pub fn json(&self) -> Value {
        json!({
            "ok": true, "build": self.build, "state": "recorded", "source": self.source,
            "body": self.body, "warning": self.warning,
        })
    }
}

/// Notes are made one at a time: a regeneration the owner asks for and one a publish triggers
/// never write the same record at once.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn provider_of(d: &Arc<Daemon>, pid: ProjectId) -> Result<Arc<dyn ReleaseProvider>, String> {
    if let Some(k) = d.release_cmds.kit() {
        return Ok(k.provider);
    }
    let p = d.project(pid).ok_or("the project is gone")?;
    crate::services::release(p, &d.cfg.data_dir)?
        .ok_or_else(|| "the project has no [release] provider".to_string())
}

/// The first paragraph of a task's body, on one line.
fn summary_of(body: &str) -> String {
    body.split("\n\n")
        .map(str::trim)
        .find(|p| !p.is_empty())
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn short(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// What the notes of build `r` are made from, and the ids of what landed since the previous
/// build (for the monitor-only list).
struct Facts {
    input: Input,
    since_ids: Vec<String>,
}

fn landed_in(train: &Train, commits: &[acct::Commit]) -> (Vec<u64>, Vec<(String, String)>) {
    let l = acct::landed(train, commits);
    let untasked = commits
        .iter()
        .filter(|c| {
            c.task.is_none() && acct::touches(train, &c.files) && !acct::is_bump(train, &c.files)
        })
        .map(|c| (short(&c.sha), c.subject.clone()))
        .collect();
    (l.tasks, untasked)
}

fn gather(d: &Daemon, w: &World, r: &BuildRecord, train: &Train) -> Result<Facts, String> {
    let p = d.project(r.project).ok_or("the project is gone")?;
    let tags = local_tags(p)?;
    let records: Vec<&BuildRecord> = w
        .releases
        .values()
        .filter(|x| x.project == r.project && x.train == r.train)
        .collect();
    let baseline = plan(train, &facts_of(&records, &tags))
        .last_public
        .map(|e| e.tag);
    let commits = commits_range(p, baseline.as_deref(), &r.base_sha)?;
    let (task_nums, untasked) = landed_in(train, &commits);
    let tasks = task_nums
        .iter()
        .map(|n| match w.tasks.get(&TaskId(*n)) {
            Some(t) => TaskItem {
                id: *n,
                title: t.title.clone(),
                summary: summary_of(&t.body),
            },
            None => TaskItem {
                id: *n,
                title: format!("task #{n}"),
                summary: String::new(),
            },
        })
        .collect();
    let previous_notes = records
        .iter()
        .filter(|x| x.visibility == ReleaseVisibility::Public)
        .max_by_key(|x| x.build)
        .map(|x| x.notes.clone())
        .unwrap_or_default();
    // What landed after the previous build, for "new since build N". Without a previous build
    // there is nothing to compare with.
    let since_ids = match r
        .previous_build
        .and_then(|b| records.iter().find(|x| x.build == b))
    {
        Some(prev) => {
            let c = commits_range(p, Some(&prev.base_sha), &r.base_sha)?;
            let (tasks, untasked) = landed_in(train, &c);
            tasks
                .into_iter()
                .map(task_id)
                .chain(untasked.into_iter().map(|(sha, _)| sha))
                .collect()
        }
        None => vec![],
    };
    Ok(Facts {
        input: Input {
            train: r.train.clone(),
            style: train.notes,
            baseline,
            tasks,
            commits: untasked
                .into_iter()
                .map(|(sha, subject)| CommitItem { sha, subject })
                .collect(),
            previous_notes,
        },
        since_ids,
    })
}

fn find(w: &World, id: ReleaseId) -> Result<BuildRecord, String> {
    w.releases
        .get(&id)
        .cloned()
        .ok_or_else(|| format!("no build #{}", id.0))
}

/// Make the notes of build `id` again from what landed since the last public release, and
/// record them. An edited body is left alone unless `force`. The agent is asked once; if it
/// fails the notes are the plain list of titles. The body goes into the draft when the provider
/// can; if it cannot, the record has it and `warning` says so.
pub fn generate(d: &Arc<Daemon>, id: ReleaseId, force: bool) -> Result<Done, Refusal> {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let w = d.world().map_err(|e| Refusal::new(500, e.to_string()))?;
    let r = find(&w, id).map_err(|e| Refusal::new(404, e))?;
    if r.visibility != ReleaseVisibility::Draft {
        return Err(Refusal::conflict(format!(
            "build {} is {}: only a draft's notes are written",
            r.build,
            r.visibility.name()
        )));
    }
    if r.notes_edited && !force {
        return Err(Refusal::conflict(
            "the notes were edited by the owner: regenerating would overwrite them (use force)",
        ));
    }
    let p = d
        .project(r.project)
        .ok_or_else(|| Refusal::new(404, "the project is gone"))?;
    let conf = config_of(p).map_err(Refusal::conflict)?;
    let train = conf
        .train(&r.train)
        .ok_or_else(|| Refusal::new(404, format!("no train {:?}", r.train)))?;
    let f = gather(d, &w, &r, train).map_err(Refusal::conflict)?;
    let known = f.input.known_ids();
    let agent = d.release_cmds.notes_agent().or_else(|| {
        // A test kit stands for the whole outside world: without a scripted agent it gets
        // the fallback, never a real session.
        d.release_cmds
            .kit()
            .is_none()
            .then(|| Arc::new(SessionAgent) as Arc<dyn NotesAgent>)
    });
    let from_agent: Option<Vec<Line>> = if f.input.is_empty() {
        None
    } else {
        agent.and_then(|a| {
            let prompt = crate::prompts::release_notes_prompt(&f.input);
            match a.write(d, r.project, &prompt) {
                Ok(text) => Some(rules::parse(&text, &known)).filter(|l| !l.is_empty()),
                Err(e) => {
                    tracing::info!(build = r.build, "release notes: no agent answer: {e}");
                    None
                }
            }
        })
    };
    let (source, lines, body) = match from_agent {
        Some(lines) => {
            let body = rules::render(f.input.style, &lines, false);
            ("agent", lines, body)
        }
        None => {
            let (lines, body) = rules::fallback(&f.input);
            ("fallback", lines, body)
        }
    };
    let since_build = rules::new_since(&lines, &f.since_ids);
    // The owner may have edited while the agent wrote.
    let now = d.world().map_err(|e| Refusal::new(500, e.to_string()))?;
    if let Some(cur) = now.releases.get(&id) {
        if cur.notes_edited && !force {
            return Err(Refusal::conflict(
                "the owner edited the notes while they were being written; they are kept",
            ));
        }
    }
    d.emit(EventKind::ReleaseNotesRecorded {
        project: r.project,
        train: r.train.clone(),
        build: r.build,
        body: body.clone(),
        lines: lines
            .iter()
            .map(|l| NoteLine {
                section: l.section.name().into(),
                text: l.text.clone(),
                ids: l.ids.clone(),
            })
            .collect(),
        since_build,
        source: source.into(),
        baseline: f.input.baseline.clone().unwrap_or_default(),
    })
    .map_err(|e| Refusal::new(500, e.to_string()))?;
    let full = rules::with_footer(&body, footer_of(d, &r)?.as_deref());
    let warning = put_in_draft(d, &r, &full);
    Ok(Done {
        build: r.build,
        source: source.into(),
        body,
        warning,
    })
}

/// The train's footer for build `r`, read from the build's base commit and filled in.
fn footer_of(d: &Arc<Daemon>, r: &BuildRecord) -> Result<Option<String>, Refusal> {
    let p = d
        .project(r.project)
        .ok_or_else(|| Refusal::new(404, "the project is gone"))?;
    let conf = config_of(p).map_err(Refusal::conflict)?;
    let Some(path) = conf.train(&r.train).and_then(|t| t.notes_footer.clone()) else {
        return Ok(None);
    };
    let text = mason_landing::git::run(&p.path, &["show", &format!("{}:{path}", r.base_sha)])
        .map_err(|e| Refusal::conflict(format!("the notes footer {path} cannot be read: {e}")))?;
    Ok(Some(rules::fill_footer(&text, &r.version, r.build, &r.tag)))
}

/// The body into the draft. `None` when it went in, or there was nothing to put.
fn put_in_draft(d: &Arc<Daemon>, r: &BuildRecord, body: &str) -> Option<String> {
    if body.trim().is_empty() {
        return None;
    }
    let set = provider_of(d, r.project)
        .and_then(|p| p.set_notes(&r.tag, body).map_err(|e| e.to_string()));
    match set {
        Ok(()) => None,
        Err(e) => {
            tracing::warn!(
                build = r.build,
                "release notes: the draft's body was not set: {e}"
            );
            Some(format!(
                "the notes are in the record; the draft's body was not set: {e}"
            ))
        }
    }
}

/// After a build is recorded ready: write its notes. Never changes the build; any trouble is
/// logged and the build stays as it is.
pub fn after_ready(d: &Arc<Daemon>, project: ProjectId, train: &str, build: u64) {
    let id = d.world().ok().and_then(|w| {
        w.releases
            .values()
            .find(|r| r.project == project && r.train == train && r.build == build)
            .map(|r| r.id)
    });
    let Some(id) = id else { return };
    if let Err(e) = generate(d, id, false) {
        tracing::info!(build, "release notes were not made: {}", e.reason);
    }
}

/// What happened to one newer draft when `public` turned public.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handled {
    pub build: u64,
    pub did: &'static str,
}

/// Build `public` of `train` turned public: the notes of every newer draft are written again
/// from the new baseline, and those the owner edited are flagged "may repeat what build
/// `public` shipped" and left as they are.
pub fn on_public(d: &Arc<Daemon>, project: ProjectId, train: &str, public: u64) -> Vec<Handled> {
    let Ok(w) = d.world() else { return vec![] };
    let mut newer: Vec<BuildRecord> = w
        .releases
        .values()
        .filter(|r| {
            r.project == project
                && r.train == train
                && r.visibility == ReleaseVisibility::Draft
                && r.outcome == Some(ReleaseOutcome::Ready)
        })
        .cloned()
        .collect();
    newer.sort_by_key(|r| r.build);
    let mut out = vec![];
    for r in newer {
        match rules::decide(r.build, r.notes_edited, public) {
            Regen::Keep => {}
            Regen::Flag => {
                if r.stale_for != Some(public) {
                    let _ = d.emit(EventKind::ReleaseNotesStale {
                        project,
                        train: train.to_string(),
                        build: r.build,
                        public_build: public,
                    });
                }
                out.push(Handled {
                    build: r.build,
                    did: "flagged",
                });
            }
            Regen::Regenerate => {
                let did = match generate(d, r.id, false) {
                    Ok(_) => "regenerated",
                    Err(e) => {
                        tracing::info!(
                            build = r.build,
                            "release notes were not made again: {}",
                            e.reason
                        );
                        "failed"
                    }
                };
                out.push(Handled {
                    build: r.build,
                    did,
                });
            }
        }
    }
    out
}

/// `notes-edit`: the owner's own words for a draft's notes. Regenerate keeps them unless forced.
pub fn edit(d: &Arc<Daemon>, id: ReleaseId, text: &str) -> Result<Done, Refusal> {
    let w = d.world().map_err(|e| Refusal::new(500, e.to_string()))?;
    let r = find(&w, id).map_err(|e| Refusal::new(404, e))?;
    if r.visibility != ReleaseVisibility::Draft {
        return Err(Refusal::conflict(format!(
            "build {} is {}: only a draft's notes are edited",
            r.build,
            r.visibility.name()
        )));
    }
    if text.trim().is_empty() {
        return Err(Refusal::new(400, "the notes are empty"));
    }
    d.emit(EventKind::ReleaseNotesEdited {
        project: r.project,
        train: r.train.clone(),
        build: r.build,
        text: text.to_string(),
    })
    .map_err(|e| Refusal::new(500, e.to_string()))?;
    let full = rules::with_footer(text, footer_of(d, &r)?.as_deref());
    let warning = put_in_draft(d, &r, &full);
    Ok(Done {
        build: r.build,
        source: "owner".into(),
        body: text.to_string(),
        warning,
    })
}
