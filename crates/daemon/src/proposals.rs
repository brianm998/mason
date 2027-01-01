// SPDX-License-Identifier: GPL-3.0-or-later

//! Proposals (Part 13). An agent that notices a problem outside its task files it
//! instead of fixing it; the daemon refuses duplicates and filings without evidence,
//! caps them, routes them to the project or to MASON's own repository, and lets the
//! policy decide whether the owner must look first. A proposal is a task plus a row
//! in the `proposals` table (the evidence, the route, the dedupe key); the rules are
//! pure functions in `mason_core::proposal`, applied here.
//!
//! Trust is inherited: a filing from an agent whose task, or any task above it through
//! `ProposalRow.filed_by`, has `Outside` trust becomes an `Outside` task, always proposed
//! (whatever `[proposals]` says, `blocks_task` included), with source `outside` and the
//! outside filing limits. Otherwise it is `OwnerAgent` as before (task 2414).

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_core::proposal::*;
use mason_core::*;
use mason_store::ProposalRow;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use toml_edit::DocumentMut;

const DAY_MS: u64 = 24 * 3_600_000;
/// A proposal the owner rejected is not filed again for this long.
const REJECTED_MEMORY_MS: u64 = 7 * DAY_MS;

// ---- configuration -----------------------------------------------------------------------

/// How the owner reaches MASON's upstream repository.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    /// Can push to the repository: improvements land by the project's configured mode.
    #[default]
    Write,
    /// Cannot: improvements go to a branch on the owner's fork.
    Fork,
}

/// `[proposals]` and the access keys of `[self]`, read from the project file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cfg {
    pub policy: Policy,
    pub caps: Caps,
    pub access: Access,
    /// A git remote name or URL of the owner's fork (access = "fork").
    pub fork: Option<String>,
    /// The fork owner's name on the host, the prefix of a pull request's head (`owner:branch`).
    pub fork_owner: Option<String>,
    /// `takeover` (the default): switching to the branch replaces the running daemon, as an
    /// update does. `check`: build and test the branch but do not take over.
    pub switch_takes_over: bool,
}

pub fn parse_cfg(id: &str, doc: &DocumentMut) -> Result<Cfg, String> {
    let mut policy = Policy::default();
    let mut caps = Caps::default();
    if let Some(t) = doc.get("proposals").and_then(|v| v.as_table_like()) {
        for (k, v) in t.iter() {
            let disp = |v: &toml_edit::Item| {
                v.as_str().and_then(parse_disposition).ok_or_else(|| {
                    format!("{id}: `[proposals] {k}` must be \"proposed\" or \"queued\"")
                })
            };
            let num = |v: &toml_edit::Item| {
                v.as_integer()
                    .filter(|n| *n >= 1)
                    .map(|n| n as u32)
                    .ok_or_else(|| format!("{id}: `[proposals] {k}` must be a whole number from 1"))
            };
            if k == "introspection" {
                let Some(sub) = v.as_table_like() else {
                    return Err(format!("{id}: `[proposals] introspection` must be a table"));
                };
                for (ik, iv) in sub.iter() {
                    let d = iv.as_str().and_then(parse_disposition).ok_or_else(|| {
                        format!(
                            "{id}: `[proposals.introspection] {ik}` must be \"proposed\" or \"queued\""
                        )
                    })?;
                    if !policy.introspection.set(ik, d) {
                        return Err(format!(
                            "{id}: unknown key `[proposals.introspection] {ik}`; use low_small, low_large, high_small or high_large"
                        ));
                    }
                }
                continue;
            }
            match k {
                "agent_normal" => policy.agent_normal = disp(v)?,
                "agent_blocks" => policy.agent_blocks = disp(v)?,
                "outside_normal" => policy.outside_normal = disp(v)?,
                "outside_blocks" => policy.outside_blocks = disp(v)?,
                "per_task" => caps.per_task = num(v)?,
                "per_day" => caps.per_day = num(v)?,
                other => return Err(format!("{id}: unknown key `[proposals] {other}`")),
            }
        }
    }
    let s = doc.get("self").and_then(|v| v.as_table_like());
    let text = |k: &str| {
        s.and_then(|t| t.get(k))
            .and_then(|v| v.as_str())
            .map(String::from)
    };
    let access = match text("access").as_deref() {
        None | Some("write") => Access::Write,
        Some("fork") => Access::Fork,
        Some(o) => {
            return Err(format!(
                "{id}: `[self] access` must be \"write\" or \"fork\", not {o:?}"
            ))
        }
    };
    let fork = text("fork").filter(|f| !f.trim().is_empty());
    if access == Access::Fork && fork.is_none() {
        return Err(format!(
            "{id}: `[self] access = \"fork\"` needs `fork = \"<remote name or url>\"`"
        ));
    }
    let switch_takes_over = match text("switch").as_deref() {
        None | Some("takeover") => true,
        Some("check") => false,
        Some(o) => {
            return Err(format!(
                "{id}: `[self] switch` must be \"takeover\" or \"check\", not {o:?}"
            ))
        }
    };
    Ok(Cfg {
        policy,
        caps,
        access,
        fork,
        fork_owner: text("fork_owner"),
        switch_takes_over,
    })
}

impl ProjectCfg {
    /// The proposal settings (validated when the project loaded).
    pub fn proposals(&self) -> Cfg {
        self.overlay_text
            .parse::<DocumentMut>()
            .ok()
            .and_then(|d| parse_cfg(&self.id, &d).ok())
            .unwrap_or_else(|| Cfg {
                policy: Policy::default(),
                caps: Caps::default(),
                access: Access::Write,
                fork: None,
                fork_owner: None,
                switch_takes_over: true,
            })
    }
}

// ---- filing --------------------------------------------------------------------------------

/// What an agent (or the owner's command, for tests) asks to file.
#[derive(Clone)]
pub struct Filing {
    /// The task whose agent noticed it.
    pub from_task: Option<TaskId>,
    /// The project that task works in.
    pub project: ProjectId,
    pub title: String,
    pub body: String,
    pub evidence: String,
    pub blocks_task: bool,
    pub explored: bool,
    /// For an introspection finding: its estimated impact and cost. The owner's
    /// `[proposals.introspection]` table then decides proposed or queued.
    pub estimate: Option<(Impact, Cost)>,
    /// How far back a duplicate is looked for. `None` is the usual rule: open proposals,
    /// and those landed, closed or rejected in the last 7 days.
    pub lookback: Option<Lookback>,
}

/// A wider duplicate search than the usual one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookback {
    /// Every task of the target project, in every state, with no time limit, whether or not
    /// it was filed as a proposal. For the pipeline review: what it files always waits for
    /// the owner, whatever the policy says, and is capped by the review (not by `[proposals]
    /// per_task` or `per_day`).
    All,
}

/// How a duplicate refusal starts; the number of the task it duplicates follows.
/// The start of the `decided_by` rule of a blocking filing the weekly cap sent to the owner.
pub const CAP_PROPOSED: &str = "blocks_task: self-task cap spent, proposed instead of held";

pub const DUPLICATE_OF: &str = "duplicate of #";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filed {
    pub task: TaskId,
    pub route: &'static str,
    pub proposed: bool,
    pub project: String,
}

/// A path cited as evidence, if it is safe to look for inside a repository.
fn relative(p: &str) -> Option<&str> {
    let ok = !p.is_empty()
        && !p.starts_with('/')
        && !p.starts_with('~')
        && !p.split('/').any(|c| c == "..");
    ok.then_some(p)
}

fn exists_in(root: &Path, p: &str) -> bool {
    relative(p).is_some_and(|p| root.join(p).exists())
}

/// Whether a repository has the file: on its base branch, or in its checkout.
fn in_repo(p: &ProjectCfg, file: &str) -> bool {
    relative(file).is_some_and(|f| {
        mason_landing::git::ok(
            &p.path,
            &["cat-file", "-e", &format!("{}:{f}", p.base_ref())],
        ) || exists_in(&p.path, f)
    })
}

/// MASON's own project, if one is registered.
pub fn self_project(d: &Daemon) -> Option<(ProjectId, &ProjectCfg)> {
    d.projects().into_iter().find(|(_, p)| p.self_cfg.is_some())
}

/// The body of the task a proposal becomes: the text, then the evidence.
pub fn compose_body(body: &str, evidence: &str, from: Option<TaskId>) -> String {
    let by = from.map_or(String::new(), |t| {
        format!("\n\n_Filed by the agent of task #{}._", t.0)
    });
    if evidence.trim().is_empty() {
        return body.trim().to_string();
    }
    format!("{}\n\n## Evidence\n{}{by}", body.trim(), evidence.trim())
}

/// Apply every rule and, if the proposal passes, file it. `Err` is the reason it was
/// refused, in words the agent can act on; nothing is filed then.
pub fn file(d: &Arc<Daemon>, f: &Filing) -> Result<Filed, String> {
    file_as(d, f, Filer::Agent, None)
}

/// [`file`] for the review's filing of a held item (task 4975): text that an outside-descended
/// task reported stays outside, although the review's own task is not.
pub(crate) fn file_from_held(
    d: &Arc<Daemon>,
    f: &Filing,
    item: &mason_store::HeldProposal,
) -> Result<Filed, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let outside = item
        .reporters
        .iter()
        .map(|t| TaskId(*t))
        .find(|t| inherited_trust(d, &w, Some(*t)) == Some(TrustSource::Outside));
    file_as(d, f, Filer::Agent, outside)
}

/// [`file`] for a ticket the owner chose on a decision card: it is the owner's filing, so the
/// self-task caps neither count nor hold it. The duplicate checks, the per-task and per-day
/// proposal caps and the rollback cooldown still apply.
pub fn file_for_owner(d: &Arc<Daemon>, f: &Filing) -> Result<Filed, String> {
    file_as(d, f, Filer::Owner, None)
}

/// How far up the filing chain [`inherited_trust`] looks.
const TRUST_WALK_LIMIT: usize = 32;

fn trust_rank(t: TrustSource) -> u8 {
    match t {
        TrustSource::Outside => 0,
        TrustSource::OwnerAgent => 1,
        TrustSource::Owner => 2,
    }
}

/// The lowest trust (`Outside < OwnerAgent < Owner`) among `from` and every task above it,
/// following `parent_of` (the filing task of a proposal). The walk is bounded and keeps a
/// visited set, so a cycle or a very long chain ends it. `None` when `trust_of` knows no task.
pub fn lowest_trust(
    from: Option<TaskId>,
    trust_of: impl Fn(TaskId) -> Option<TrustSource>,
    parent_of: impl Fn(TaskId) -> Option<TaskId>,
) -> Option<TrustSource> {
    let mut seen = std::collections::HashSet::new();
    let mut cur = from;
    let mut low: Option<TrustSource> = None;
    for _ in 0..TRUST_WALK_LIMIT {
        let Some(t) = cur else { break };
        if !seen.insert(t) {
            break;
        }
        if let Some(tr) = trust_of(t) {
            if low.is_none_or(|l| trust_rank(tr) < trust_rank(l)) {
                low = Some(tr);
            }
        }
        cur = parent_of(t);
    }
    low
}

/// The trust a filing inherits from the task whose agent filed it and that task's ancestry
/// (task 2414): the lowest trust met on the way up through `ProposalRow.filed_by`.
pub fn inherited_trust(
    d: &Daemon,
    w: &mason_engine::World,
    from: Option<TaskId>,
) -> Option<TrustSource> {
    lowest_trust(
        from,
        |t| w.tasks.get(&t).map(|t| t.trust),
        |t| {
            d.store
                .proposal(t.0)
                .ok()
                .flatten()
                .and_then(|r| r.filed_by)
                .map(TaskId)
        },
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filer {
    Agent,
    Health,
    Owner,
}

/// [`file`] for a health session (source `health`, s1175): a proposal that lands in MASON's
/// own project does not count against `[self] per_week` (the pipeline's findings about itself
/// must not wait out the week); it has its own `[health] health_proposals_per_week` limit.
/// Duplicates are refused as for any filing.
pub fn file_from_health(d: &Arc<Daemon>, f: &Filing) -> Result<Filed, String> {
    file_as(d, f, Filer::Health, None)
}

/// `outside` names an outside-descended task whose text the filing repeats.
fn file_as(
    d: &Arc<Daemon>,
    f: &Filing,
    filer: Filer,
    outside: Option<TaskId>,
) -> Result<Filed, String> {
    let title = f.title.trim().to_string();
    if title.is_empty() || title.chars().count() > 120 {
        return Err("title must be 1 to 120 characters".into());
    }
    if f.body.trim().is_empty() {
        return Err("body must not be empty".into());
    }
    // A file named only in the body counts, and is added to the evidence (#3852).
    let f = &Filing {
        evidence: evidence_with_body(&f.evidence, &f.body)?,
        ..f.clone()
    };
    // Where a task runs is the owner's choice: an agent's filing cannot claim it (#699).
    mason_definition::filing::refuse_run_on_claim(&mason_definition::filing::parse(&f.body))?;
    // The testing level is accepted from an agent's filing; `testing_override` is not (#3302).
    let parsed = mason_definition::filing::parse(&f.body);
    mason_definition::filing::testing_override_claim(&parsed, false)?;
    let level = mason_definition::filing::testing_claim(&parsed)?;
    let w = d.world().map_err(|e| e.to_string())?;
    let working = d.project(f.project).ok_or("no such project")?;
    let cfg_here = working.proposals();

    // Where it goes: MASON's own repository when the evidence only cites its files.
    let mut target = (f.project, working);
    let mut route = Dest::Project;
    if working.self_cfg.is_none() {
        if let Some((sid, sp)) = self_project(d) {
            let cited: Vec<String> = locators(&f.evidence)
                .into_iter()
                .filter(|p| relative(p).is_some())
                .collect();
            let wt = f
                .from_task
                .map(|t| working.worktree(&d.cfg, t.0))
                .filter(|p| p.exists());
            let in_project =
                |p: &str| in_repo(working, p) || wt.as_deref().is_some_and(|w| exists_in(w, p));
            if route_of(&cited, |p| in_repo(sp, p), in_project) == Dest::Pipeline {
                target = (sid, sp);
                route = Dest::Pipeline;
            }
        }
    }
    let (tid, tproj) = target;
    let now = now_ms();

    // Is this a report by a step of a red-fix task? MASON's records say, never the report.
    let red_fix = filer == Filer::Agent
        && f.from_task.is_some_and(|t| {
            w.tasks
                .get(&t)
                .and_then(|t| d.project(t.project))
                .is_some_and(|p| crate::selfguard::is_red_fix_of_record(d, &p.id, t.0))
        });
    // One that names a test of an open incident joins that incident's fix task (task 4755).
    // Outside text is never added to a task that runs.
    if let (true, Some(from)) = (red_fix, f.from_task) {
        if inherited_trust(d, &w, f.from_task) != Some(TrustSource::Outside) {
            let said = format!("{title}\n{}\n{}", f.body.trim(), f.evidence.trim());
            let most = cfg_here.caps.per_task;
            if let Some((n, added)) = crate::incident::add_report(d, &tproj.id, from.0, &said, most)
            {
                let done = if added {
                    "your report was added to it, do not file it again".to_string()
                } else {
                    format!("it already holds {most} of your reports; put the rest in your final summary")
                };
                return Err(format!(
                    "{DUPLICATE_OF}{n}: it names a test of that task's open incident; {done}"
                ));
            }
        }
    }

    // An agent that quotes a compiler error an open task already quotes has found that task's
    // defect, however differently the two are titled, and also when it blocks the agent.
    if filer == Filer::Agent {
        let quoted = compile_errors(&format!("{}\n\n{}", f.body, f.evidence));
        let same = w
            .tasks
            .values()
            .filter(|t| t.project == tid && Some(t.id) != f.from_task)
            .filter(|t| !matches!(t.state, State::Landed | State::Canceled | State::Failed))
            .filter(|t| !quoted.is_disjoint(&compile_errors(&t.body)))
            .min_by_key(|t| t.id.0);
        if let Some(t) = same {
            return Err(format!(
                "{DUPLICATE_OF}{}: {:?}; add to that task instead of filing again",
                t.id.0, t.title
            ));
        }
    }

    let all = f.lookback == Some(Lookback::All);
    if all {
        let mut tasks: Vec<&Task> = w.tasks.values().filter(|t| t.project == tid).collect();
        tasks.sort_by_key(|t| t.id.0);
        if let Some(t) = tasks
            .into_iter()
            .find(|t| similar(&title, &f.body, &t.title, &t.body))
        {
            return Err(format!(
                "{DUPLICATE_OF}{}: {:?} ({}); do not file it again",
                t.id.0,
                t.title,
                mason_store::state_name(t.state)
            ));
        }
    }
    // An agent's filing is also compared with every live task of the target, and those landed or
    // closed in the last 7 days, whoever filed them: a task the owner added with `mason task add`
    // has no proposal row (task 2077).
    if f.from_task.is_some() && !all {
        let mut tasks: Vec<&Task> = w
            .tasks
            .values()
            .filter(|t| t.project == tid && Some(t.id) != f.from_task)
            .collect();
        tasks.sort_by_key(|t| t.id.0);
        for t in tasks {
            // A rejected proposal is answered by the proposal loop below, in the owner-rejected
            // wording (task 2085).
            if d.store
                .proposal(t.id.0)
                .ok()
                .flatten()
                .is_some_and(|r| r.status == "rejected")
            {
                continue;
            }
            let live = !matches!(t.state, State::Landed | State::Canceled | State::Failed);
            let recently_over = matches!(t.state, State::Landed | State::Canceled)
                && now.saturating_sub(t.state_entered_at.0) < REJECTED_MEMORY_MS;
            if (live || recently_over) && similar(&title, &f.body, &t.title, &t.body) {
                return Err(if live {
                    format!(
                        "{DUPLICATE_OF}{}: {:?}; add to that task instead of filing again",
                        t.id.0, t.title
                    )
                } else {
                    format!(
                        "{DUPLICATE_OF}{}: {:?}, which already landed or was closed in the last 7 days; do not file it again",
                        t.id.0, t.title
                    )
                });
            }
        }
    }
    // Duplicates: against what is still open in the target, and what the owner just turned down.
    // (With the wide search, also the proposals' own titles, which an edit may have changed.)
    for row in d.store.proposals_in(&tproj.id).map_err(|e| e.to_string())? {
        let Some(t) = w.tasks.get(&TaskId(row.task)) else {
            continue;
        };
        let live = !matches!(t.state, State::Landed | State::Canceled | State::Failed);
        let recently_rejected =
            row.status == "rejected" && now.saturating_sub(row.at) < REJECTED_MEMORY_MS;
        // A task that landed or was closed within the lookback has already answered it (s551).
        let recently_over = matches!(t.state, State::Landed | State::Canceled)
            && now.saturating_sub(t.state_entered_at.0) < REJECTED_MEMORY_MS;
        if (all || live || recently_rejected || recently_over)
            && similar(&title, &f.body, &row.title, &row.body)
        {
            if all && !(live || recently_rejected || recently_over) {
                return Err(format!(
                    "{DUPLICATE_OF}{}: {:?}; do not file it again",
                    row.task, row.title
                ));
            }
            return Err(if recently_over && !live && !recently_rejected {
                format!(
                    "duplicate of #{}: {:?}, which already landed or was closed in the last 7 days; do not file it again",
                    row.task, row.title
                )
            } else if live {
                format!(
                    "duplicate of #{}: {:?}; add to that task instead of filing again",
                    row.task, row.title
                )
            } else {
                format!(
                    "duplicate of #{}: {:?}, which the owner rejected; do not file it again",
                    row.task, row.title
                )
            });
        }
    }

    // Caps: per task, and per day for the project the proposal lands in.
    let by_task = f
        .from_task
        .map_or(Ok(0), |t| d.store.proposals_by_task(t.0))
        .map_err(|e| e.to_string())?;
    let in_day = d
        .store
        .proposals_since(&tproj.id, now.saturating_sub(DAY_MS))
        .map_err(|e| e.to_string())?;
    if !all {
        cfg_here.caps.check(by_task, in_day)?;
    }

    let severity = if f.blocks_task {
        Severity::Blocks
    } else {
        Severity::Normal
    };
    // A filing from an agent whose task descends from outside text stays outside (task 2414).
    let outside_from = if filer == Filer::Owner {
        None
    } else {
        outside.or_else(|| {
            f.from_task
                .filter(|_| inherited_trust(d, &w, f.from_task) == Some(TrustSource::Outside))
        })
    };
    let (mut disposition, severity_name, mut rule) = match f.estimate {
        Some((impact, cost)) => (
            cfg_here.policy.introspection.decide(impact, cost),
            impact.name(),
            format!(
                "proposals.introspection.{}",
                IntrospectionPolicy::key(impact, cost)
            ),
        ),
        None => (
            cfg_here.policy.decide(Source::Agent, severity),
            severity.name(),
            format!("proposals.agent_{}", severity.name()),
        ),
    };
    if all {
        disposition = Disposition::Proposed;
        rule = "review: always proposed".into();
    }
    if let Some(from) = outside_from {
        // Never queued, whatever `[proposals]` says: the owner approves outside work.
        disposition = Disposition::Proposed;
        rule = format!("inherited outside trust from #{}", from.0);
    }
    let mut proposed = disposition == Disposition::Proposed;
    // Set when the report passes under the red fixes' own weekly limit.
    let mut exempt = false;
    if tproj.self_cfg.is_some() {
        // A review filing only waits for the owner, so it spends none of the self-task
        // limits (decision 0046); the cooldown after a rollback still refuses it.
        if all {
            crate::selfguard::check_filing_proposal(d, tid)?;
        } else if filer == Filer::Owner {
            // The owner chose this filing: only the rollback cooldown refuses it.
            crate::selfguard::check_filing_as(d, tid, TrustSource::Owner)?;
        } else if filer == Filer::Health {
            let week = d
                .store
                .health_since(&["proposal"], now.saturating_sub(7 * DAY_MS))
                .map_err(|e| e.to_string())?
                .len() as u32;
            let max = d.cfg.health.health_proposals_per_week;
            let to = Held {
                pid: tid,
                project: &tproj.id,
                source: "health",
                route,
            };
            if week >= max {
                let why = format!(
                    "the health session filed {week} proposals this week and the limit is {max}"
                );
                return hold(d, f, to, why, now);
            }
            if let Err(e) = crate::selfguard::check_filing_health(d, tid) {
                return hold(d, f, to, e, now);
            }
        } else {
            let limit_trust = if outside_from.is_some() {
                TrustSource::Outside
            } else {
                TrustSource::OwnerAgent
            };
            let checked = if red_fix {
                exempt = crate::selfguard::check_filing_red_fix(d, tid, limit_trust).is_ok();
                if exempt {
                    Ok(())
                } else {
                    crate::selfguard::check_filing_as(d, tid, limit_trust)
                }
            } else {
                crate::selfguard::check_filing_as(d, tid, limit_trust)
            };
            if let Err(e) = checked {
                // A blocking filing the cap refuses waits for the owner instead of being held
                // (#1721): it spends no limit, the rollback cooldown still refuses it, and the
                // filer is retried when it lands (`resume_filers`).
                if f.blocks_task && f.from_task.is_some() && !proposed {
                    crate::selfguard::check_filing_proposal(d, tid)?;
                    proposed = true;
                    rule = format!("{CAP_PROPOSED}: {e}");
                } else {
                    let to = Held {
                        pid: tid,
                        project: &tproj.id,
                        source: "agent",
                        route,
                    };
                    return hold(d, f, to, e, now);
                }
            }
        }
    }
    let appended = d
        .emit(EventKind::TaskFiled {
            project: tid,
            title: title.clone(),
            body: compose_body(&f.body, &f.evidence, f.from_task),
            priority: Priority::Normal,
            trust: if filer == Filer::Owner {
                TrustSource::Owner
            } else if outside_from.is_some() {
                TrustSource::Outside
            } else {
                TrustSource::OwnerAgent
            },
            explored: f.explored,
            proposed,
            blockers: vec![],
            not_before: None,
        })
        .map_err(|e| e.to_string())?;
    let task = appended
        .effects
        .iter()
        .find_map(|e| {
            if let Effect::TaskCreated { task } = e {
                Some(*task)
            } else {
                None
            }
        })
        .ok_or("the task was not created")?;
    if exempt {
        crate::selfguard::note_weekly_exempt(
            d,
            &tproj.id,
            task.0,
            crate::selfguard::Exempt::Report,
            now,
        );
    }
    let _ = crate::http::record_testing(d, task.0, level, false, "agent");
    d.store
        .put_proposal(&ProposalRow {
            task: task.0,
            project: tproj.id.clone(),
            source: if outside_from.is_some() {
                Source::Outside.name()
            } else {
                Source::Agent.name()
            }
            .into(),
            severity: severity_name.into(),
            route: route.name().into(),
            filed_by: f.from_task.map(|t| t.0),
            title,
            body: f.body.trim().to_string(),
            evidence: f.evidence.trim().to_string(),
            key: normalise(&f.title),
            status: "open".into(),
            reject_reason: String::new(),
            publish_state: "local".into(),
            access: String::new(),
            branch: String::new(),
            pr: None,
            pr_state: String::new(),
            at: now,
            decided_by: rule,
        })
        .map_err(|e| e.to_string())?;
    Ok(Filed {
        task,
        route: route.name(),
        proposed,
        project: tproj.id.clone(),
    })
}

/// A task that failed waiting on a blocking proposal the cap sent to the owner (#1721) is retried
/// from its failed step once that proposal has landed, as a task held behind a blocker resumes.
/// Returns the tasks retried.
pub fn resume_filers(d: &Arc<Daemon>, w: &mason_engine::World) -> Vec<u64> {
    let mut out = vec![];
    let rows: Vec<ProposalRow> = d
        .store
        .proposals()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.decided_by.starts_with(CAP_PROPOSED) && r.filed_by.is_some())
        .collect();
    if rows.is_empty() {
        return out;
    }
    for t in w.tasks.values().filter(|t| t.state == State::Failed) {
        let landed = rows.iter().any(|r| {
            r.filed_by == Some(t.id.0)
                && w.tasks.get(&TaskId(r.task)).is_some_and(|p| {
                    p.state == State::Landed && p.state_entered_at.0 >= t.state_entered_at.0
                })
        });
        if !landed {
            continue;
        }
        let ask = crate::http::RetryAsk {
            seen: Some(crate::http::latest_run(w, t.id)),
            auto: true,
            ..Default::default()
        };
        if crate::http::retry_task(d, t.id.0, ask).is_ok() {
            out.push(t.id.0);
        }
    }
    out
}

/// Where a refused filing would have gone.
struct Held<'a> {
    pid: ProjectId,
    project: &'a str,
    source: &'a str,
    route: Dest,
}

/// A test or variable name that more held items of one project than this carry says nothing
/// about which defect a report is of.
const COMMON_NAME_ITEMS: usize = 5;

/// One filing at a time joins the held list, so that a held item is filed only once.
static HOLDING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Keep a proposal a cap refused (#1494): merge it into an earlier held one with the same
/// title or a similar one (the duplicate check filing uses), or that names the same place
/// (#3852), else add a row. `Err` is the refusal, naming the held item. When this report is
/// the one that brings the item to [`crate::selfguard::REPEAT_REPORTERS`] tasks, the item is
/// filed as a proposed task and returned instead.
fn hold(
    d: &Arc<Daemon>,
    f: &Filing,
    to: Held<'_>,
    reason: String,
    now: u64,
) -> Result<Filed, String> {
    let _one = HOLDING.lock().unwrap_or_else(|e| e.into_inner());
    let title = f.title.trim().to_string();
    let w = d.world().map_err(|e| e.to_string())?;
    // An item filed as a task that has been over for a week no longer takes in reports: the
    // defect is back, and is counted afresh.
    let answered = |h: &mason_store::HeldProposal| {
        h.filed_task.is_some_and(|t| {
            w.tasks.get(&TaskId(t)).is_none_or(|t| {
                matches!(t.state, State::Landed | State::Canceled | State::Failed)
                    && now.saturating_sub(t.state_entered_at.0) >= REJECTED_MEMORY_MS
            })
        })
    };
    let mut held = d.store.held_proposals().unwrap_or_default();
    held.retain(|h| h.project == to.project && !answered(h));
    let text = |title: &str, body: &str, evidence: &str| format!("{title}\n{body}\n{evidence}");
    let mine = text(&title, &f.body, &f.evidence);
    let same = held
        .iter()
        .find(|h| {
            normalise(&h.title) == normalise(&title) || similar(&title, &f.body, &h.title, &h.body)
        })
        .or_else(|| {
            let theirs: Vec<String> = held
                .iter()
                .map(|h| text(&h.title, &h.body, &h.evidence))
                .collect();
            let mut in_items = std::collections::BTreeMap::<String, usize>::new();
            for name in theirs.iter().flat_map(|t| defect_names(t)) {
                *in_items.entry(name).or_default() += 1;
            }
            let common = in_items
                .into_iter()
                .filter(|(_, n)| *n > COMMON_NAME_ITEMS)
                .map(|(name, _)| name)
                .collect();
            held.iter()
                .zip(&theirs)
                .find(|(_, t)| same_place(&mine, t, &common))
                .map(|(h, _)| h)
        });
    let reporter = f.from_task.map(|t| t.0);
    let mut item = match same {
        Some(h) => {
            // A filed item keeps the reason that names its task.
            let why = if h.filed_task.is_some() {
                &h.reason
            } else {
                &reason
            };
            let Ok(n) = d.store.bump_held_proposal(h.id, why, reporter, now) else {
                return Err(reason);
            };
            let mut item = h.clone();
            item.count = n;
            item.reporters
                .extend(reporter.filter(|t| !h.reporters.contains(t)));
            item
        }
        None => {
            let mut item = mason_store::HeldProposal {
                id: 0,
                project: to.project.to_string(),
                source: to.source.to_string(),
                from_task: reporter,
                title,
                body: f.body.trim().to_string(),
                evidence: f.evidence.trim().to_string(),
                reason: reason.clone(),
                count: 1,
                first_at: now,
                last_at: now,
                reporters: reporter.into_iter().collect(),
                filed_task: None,
            };
            let Ok(id) = d.store.add_held_proposal(&item) else {
                return Err(reason);
            };
            item.id = id;
            item
        }
    };
    if let Some(task) = item.filed_task {
        return Err(format!(
            "{DUPLICATE_OF}{task}: {:?}, filed from held item #H{} for the owner; do not file it again",
            item.title, item.id
        ));
    }
    if f.from_task.is_some()
        && crate::selfguard::check_filing_repeated(d, to.pid, item.reporters.len()).is_ok()
    {
        item.reason = reason.clone();
        return file_repeated(d, &w, f, &to, &item, now);
    }
    let n = item.count;
    Err(format!(
        "{reason}; not filed, already held as #H{}, seen {n} time{} (the owner sees it with `mason proposals held`; do not propose it again)",
        item.id,
        if n == 1 { "" } else { "s" }
    ))
}

/// File a held item that enough tasks have reported, as a proposed task listing them.
fn file_repeated(
    d: &Arc<Daemon>,
    w: &mason_engine::World,
    f: &Filing,
    to: &Held<'_>,
    item: &mason_store::HeldProposal,
    now: u64,
) -> Result<Filed, String> {
    let tasks: Vec<String> = item.reporters.iter().map(|t| format!("#{t}")).collect();
    let body = format!(
        "{}\n\nReported by tasks {}. A weekly cap held the reports, so this waits for your approval.",
        item.body,
        tasks.join(", ")
    );
    // One outside reporter makes the whole item outside work (task 2414).
    let outside = item
        .reporters
        .iter()
        .any(|t| inherited_trust(d, w, Some(TaskId(*t))) == Some(TrustSource::Outside));
    let appended = d
        .emit(EventKind::TaskFiled {
            project: to.pid,
            title: item.title.clone(),
            body: compose_body(&body, &item.evidence, None),
            priority: Priority::Normal,
            trust: if outside {
                TrustSource::Outside
            } else {
                TrustSource::OwnerAgent
            },
            explored: false,
            proposed: true,
            blockers: vec![],
            not_before: None,
        })
        .map_err(|e| e.to_string())?;
    let task = appended
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .ok_or("the task was not created")?;
    let rule = format!("repeated report: {} tasks, past the cap", tasks.len());
    let level =
        mason_definition::filing::testing_claim(&mason_definition::filing::parse(&item.body))
            .unwrap_or_default();
    let _ = crate::http::record_testing(d, task.0, level, false, "agent");
    d.store
        .set_held_filed(
            item.id,
            task.0,
            &format!("filed as proposed task #{}; {}", task.0, item.reason),
        )
        .map_err(|e| e.to_string())?;
    d.store
        .put_proposal(&ProposalRow {
            task: task.0,
            project: to.project.to_string(),
            source: if outside {
                Source::Outside.name()
            } else {
                Source::Agent.name()
            }
            .into(),
            severity: Severity::Normal.name().into(),
            route: to.route.name().into(),
            filed_by: f.from_task.map(|t| t.0),
            title: item.title.clone(),
            body,
            evidence: item.evidence.clone(),
            key: normalise(&item.title),
            status: "open".into(),
            reject_reason: String::new(),
            publish_state: "local".into(),
            access: String::new(),
            branch: String::new(),
            pr: None,
            pr_state: String::new(),
            at: now,
            decided_by: rule,
        })
        .map_err(|e| e.to_string())?;
    Ok(Filed {
        task,
        route: to.route.name(),
        proposed: true,
        project: to.project.to_string(),
    })
}

/// The held proposals as JSON, most often seen first.
pub fn held_json(d: &Arc<Daemon>) -> Vec<Value> {
    d.store
        .held_proposals()
        .unwrap_or_default()
        .iter()
        .map(|h| {
            json!({"id": h.id, "project": h.project, "source": h.source, "from_task": h.from_task,
                   "title": h.title, "body": h.body, "evidence": h.evidence, "reason": h.reason,
                   "count": h.count, "first_at": h.first_at, "last_at": h.last_at,
                   "reporters": h.reporters, "filed_task": h.filed_task})
        })
        .collect()
}

/// At most this many held items are shown to one review.
const REVIEW_HELD: usize = 60;
/// A held item last reported longer ago than this is not shown to the review.
const REVIEW_HELD_MS: u64 = 14 * DAY_MS;

/// How the titles of MASON's own metric findings start: the review has their facts elsewhere.
const METRIC_TITLES: [&str; 3] = [
    "Slower ",
    "Agents hit the same tool error ",
    "Revert or replace ",
];

/// Whether the review may file or drop this held item (task 4975): an unfiled defect report,
/// made by a task's agent or a health session, of a project the review covers.
pub(crate) fn held_defect(h: &mason_store::HeldProposal, included: &BTreeSet<String>) -> bool {
    h.filed_task.is_none()
        && included.contains(&h.project)
        && (!h.reporters.is_empty() || h.source == "health")
        && !METRIC_TITLES.iter().any(|p| h.title.starts_with(p))
}

/// The held items the review reads (`held.json`), the last reported first.
pub(crate) fn held_for_review(d: &Daemon, included: &BTreeSet<String>, now: u64) -> Vec<Value> {
    let mut held = d.store.held_proposals().unwrap_or_default();
    held.retain(|h| held_defect(h, included) && now.saturating_sub(h.last_at) <= REVIEW_HELD_MS);
    held.sort_by_key(|h| (std::cmp::Reverse(h.last_at), std::cmp::Reverse(h.id)));
    held.iter()
        .take(REVIEW_HELD)
        .map(|h| {
            json!({"number": h.id, "project": h.project, "title": h.title, "body": h.body,
                   "evidence": h.evidence, "reporters": h.reporters, "count": h.count,
                   "last_at": h.last_at})
        })
        .collect()
}

/// For a health session's prompt: what was refused before, so it cites instead of proposing.
pub fn held_prompt(d: &Arc<Daemon>) -> String {
    let held = d.store.held_proposals().unwrap_or_default();
    if held.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\n# Held proposals (refused by a weekly cap, waiting for the owner)\nDo not propose these again: cite the id in your summary.\n",
    );
    for h in held.iter().take(20) {
        s.push_str(&format!(
            "- #H{} {:?} (seen {} times): {}\n",
            h.id,
            h.title,
            h.count,
            h.evidence.lines().next().unwrap_or("")
        ));
    }
    s
}

fn route_of(
    cited: &[String],
    pipeline: impl Fn(&str) -> bool,
    project: impl Fn(&str) -> bool,
) -> Dest {
    route(cited, pipeline, project)
}

/// After a step ends: file what its agent proposed. A refusal is recorded (it shows with the
/// owner's interventions) and logged in the step's directory; nothing else is filed for it.
/// Returns, for each proposal in order, the task it became (`None`: refused).
pub fn file_from_report(
    d: &Arc<Daemon>,
    task: TaskId,
    project: ProjectId,
    proposals: &[Value],
    dir: &Path,
) -> Vec<Option<u64>> {
    let mut filed = vec![];
    for p in proposals {
        let text = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let f = Filing {
            from_task: Some(task),
            project,
            title: text("title"),
            body: text("body"),
            evidence: text("evidence"),
            blocks_task: p["blocks_task"].as_bool().unwrap_or(false),
            explored: p["explored"].as_bool().unwrap_or(false),
            estimate: None,
            lookback: None,
        };
        match file(d, &f) {
            Ok(done) => {
                filed.push(Some(done.task.0));
                tracing::info!(
                    task = task.0,
                    filed = done.task.0,
                    route = done.route,
                    "proposal filed"
                )
            }
            Err(why) => {
                filed.push(None);
                tracing::info!(task = task.0, %why, "proposal refused");
                crate::attention::intervene(
                    d,
                    "proposal_refused",
                    Some(task),
                    "pipeline",
                    &f.title,
                    &why,
                );
                use std::io::Write;
                if let Ok(mut out) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("proposals-refused.txt"))
                {
                    let _ = writeln!(out, "{}: {why}", f.title);
                }
            }
        }
    }
    filed
}

/// The `source` of a proposal filed from a task's `follow_up` (the protected-file edit a landed
/// task says is still to be made).
pub const FOLLOW_UP_SOURCE: &str = "follow_up";

/// When `task` lands: file its submission's `follow_up` (`{project, file, change}`, read from
/// `change.json`) as a proposed task for the named project, linked to `task`. The owner approves
/// it with one click. Once per task: a second call (a re-delivery, a reopened batch) files
/// nothing. A project name this daemon does not know files it in the task's own project, with the
/// name in the title, so the follow-up is never lost. Returns the filed task.
pub fn file_follow_up(d: &Arc<Daemon>, task: TaskId) -> Option<TaskId> {
    let v: Value = std::fs::read_to_string(d.task_dir(task).join("change.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())?;
    let fu = v.get("follow_up").filter(|f| f.is_object())?;
    let get = |k: &str| fu[k].as_str().unwrap_or_default().trim().to_string();
    let (name, file, change) = (get("project"), get("file"), get("change"));
    if name.is_empty() || file.is_empty() || change.is_empty() {
        return None;
    }
    let w = d.world().ok()?;
    let from = w.tasks.get(&task)?;
    let (pid, label) = match d.project_id_by_name(&name) {
        Some(p) => (p, String::new()),
        None => (from.project, format!("[{name}] ")),
    };
    let tproj = d.project(pid)?;
    let already = d
        .store
        .proposals_in(&tproj.id)
        .ok()?
        .into_iter()
        .any(|r| r.filed_by == Some(task.0) && r.source == FOLLOW_UP_SOURCE);
    if already {
        return None;
    }
    let mut title = format!("{label}Edit {file}: {change}");
    if title.chars().count() > 120 {
        title = title.chars().take(117).collect::<String>() + "...";
    }
    let body = format!(
        "Task #{} landed code whose setting only takes effect once `{file}` is edited, and that file is protected, so the edit was left as a second task.\n\n**Change**: in `{file}`: {change}\n\n**Trust**: `{file}` may be protected; this needs the owner's approval.",
        task.0
    );
    let appended = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.clone(),
            body: compose_body(&body, &format!("{file}: {change}"), Some(task)),
            priority: Priority::Normal,
            trust: if inherited_trust(d, &w, Some(task)) == Some(TrustSource::Outside) {
                TrustSource::Outside
            } else {
                TrustSource::OwnerAgent
            },
            explored: true,
            proposed: true,
            blockers: vec![],
            not_before: None,
        })
        .ok()?;
    let new = appended.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(*task),
        _ => None,
    })?;
    let _ = d.store.put_proposal(&ProposalRow {
        task: new.0,
        project: tproj.id.clone(),
        source: FOLLOW_UP_SOURCE.into(),
        severity: Severity::Normal.name().into(),
        route: Dest::Project.name().into(),
        filed_by: Some(task.0),
        title,
        body,
        evidence: format!("{file}: {change}"),
        key: normalise(&format!("follow-up {} {file}", task.0)),
        status: "open".into(),
        reject_reason: String::new(),
        publish_state: "local".into(),
        access: String::new(),
        branch: String::new(),
        pr: None,
        pr_state: String::new(),
        at: now_ms(),
        decided_by: "follow_up: the landed task asked for a protected-file edit".into(),
    });
    Some(new)
}

// ---- the owner's actions -------------------------------------------------------------------

/// Record that the owner decided, whichever way they reached the task.
pub fn note_decision(d: &Arc<Daemon>, task: u64, approved: bool, reason: &str) {
    let _ = d.store.update_proposal(task, |p| {
        if p.status == "open" {
            p.status = if approved { "approved" } else { "rejected" }.into();
            p.reject_reason = if approved {
                String::new()
            } else {
                reason.to_string()
            };
            if !approved {
                p.at = now_ms();
            }
        }
    });
    crate::improve::carry_decided(d, task, approved);
}

/// Change a proposal's title, body or evidence while it waits for the owner. Nothing else
/// changes, and it is refused once the task has left `proposed`.
pub fn edit(
    d: &Arc<Daemon>,
    task: u64,
    title: Option<&str>,
    body: Option<&str>,
    evidence: Option<&str>,
) -> Result<(), (u16, String)> {
    let row = d.store.proposal(task).ok().flatten();
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = w
        .tasks
        .get(&TaskId(task))
        .ok_or((404, format!("no task #{task}")))?;
    if t.state != State::Proposed {
        return Err((409, format!("task #{task} has started or is decided ({:?}); only a task waiting for you can be edited", t.state)));
    }
    let changing = title.is_some();
    let title = title.map_or_else(|| t.title.clone(), |s| s.trim().to_string());
    if title.is_empty() || (changing && title.chars().count() > 120) {
        return Err((400, "title must be 1 to 120 characters".into()));
    }
    let Some(row) = row else {
        // Not a proposal (the owner filed it as proposed): only its text can change.
        if evidence.is_some() {
            return Err((400, format!("task #{task} has no evidence to edit")));
        }
        let body = body.map_or_else(|| t.body.clone(), |s| s.trim().to_string());
        d.emit(EventKind::TrackerEdited {
            task: TaskId(task),
            title,
            body,
            priority: t.priority,
        })
        .map_err(|e| (409, e.to_string()))?;
        return Ok(());
    };
    let body = body.map_or(row.body.clone(), |s| s.trim().to_string());
    let evidence = evidence.map_or(row.evidence.clone(), |s| s.trim().to_string());
    if body.is_empty() {
        return Err((400, "body must not be empty".into()));
    }
    if row.source != Source::Owner.name() {
        evidence_ok(&evidence).map_err(|e| (400, e))?;
    }
    d.emit(EventKind::TrackerEdited {
        task: TaskId(task),
        title: title.clone(),
        body: compose_body(&body, &evidence, row.filed_by.map(TaskId)),
        priority: t.priority,
    })
    .map_err(|e| (409, e.to_string()))?;
    let _ = d.store.update_proposal(task, |p| {
        p.key = normalise(&title);
        p.title = title;
        p.body = body;
        p.evidence = evidence;
        // What the owner previewed is no longer what would be sent.
        if p.publish_state == "previewed" {
            p.publish_state = "local".into();
        }
    });
    Ok(())
}

/// The proposals as the API shows them, newest first.
pub fn list_json(d: &Daemon, open_only: bool) -> Vec<Value> {
    let Ok(w) = d.world() else { return vec![] };
    let mut rows = d.store.proposals().unwrap_or_default();
    rows.reverse();
    rows.iter()
        .filter(|r| !open_only || r.status == "open")
        .map(|r| row_json(&w, r))
        .collect()
}

pub fn row_json(w: &mason_engine::World, r: &ProposalRow) -> Value {
    let state = w
        .tasks
        .get(&TaskId(r.task))
        .map_or("unknown".to_string(), |t| {
            mason_store::state_name(t.state).to_string()
        });
    json!({
        "task": r.task, "project": r.project, "source": r.source, "severity": r.severity,
        "route": r.route, "filed_by": r.filed_by, "title": r.title, "body": r.body,
        "evidence": r.evidence, "status": r.status, "reject_reason": r.reject_reason,
        "publish_state": r.publish_state, "access": r.access, "branch": r.branch,
        "pr": r.pr, "pr_state": r.pr_state, "decided_by": r.decided_by, "state": state, "at": r.at,
    })
}

/// A short tag for a task row: `agent · blocks · pipeline`.
pub fn tag(r: &ProposalRow) -> String {
    format!("{} · {} · {}", r.source, r.severity, r.route)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(from: u64, chain: &[(u64, TrustSource, Option<u64>)]) -> Option<TrustSource> {
        lowest_trust(
            Some(TaskId(from)),
            |t| chain.iter().find(|c| c.0 == t.0).map(|c| c.1),
            |t| {
                chain
                    .iter()
                    .find(|c| c.0 == t.0)
                    .and_then(|c| c.2)
                    .map(TaskId)
            },
        )
    }

    #[test]
    fn inherited_trust_is_the_lowest_in_the_chain() {
        use TrustSource::*;
        assert_eq!(walk(1, &[(1, Owner, None)]), Some(Owner));
        let c = [
            (1, Owner, None),
            (2, OwnerAgent, Some(1)),
            (3, OwnerAgent, Some(2)),
        ];
        assert_eq!(walk(3, &c), Some(OwnerAgent));
        let c = [
            (1, Outside, None),
            (2, OwnerAgent, Some(1)),
            (3, OwnerAgent, Some(2)),
        ];
        assert_eq!(walk(3, &c), Some(Outside));
        assert_eq!(walk(9, &c), None);
    }

    #[test]
    fn inherited_trust_walk_ends_on_a_cycle_and_at_the_depth_bound() {
        use TrustSource::*;
        let c = [(1, OwnerAgent, Some(2)), (2, Owner, Some(1))];
        assert_eq!(walk(1, &c), Some(OwnerAgent));
        // An outside task beyond the bound is not seen.
        let mut long: Vec<(u64, TrustSource, Option<u64>)> =
            (1..=40).map(|i| (i, OwnerAgent, Some(i + 1))).collect();
        long.push((41, Outside, None));
        assert_eq!(walk(1, &long), Some(OwnerAgent));
        assert_eq!(walk(20, &long), Some(Outside));
    }

    fn cfg(text: &str) -> Result<Cfg, String> {
        parse_cfg("p", &text.parse::<DocumentMut>().unwrap())
    }

    #[test]
    fn the_introspection_table_is_read_and_bad_entries_are_load_errors() {
        let c = cfg("[proposals.introspection]\nlow_small = \"queued\"\n").unwrap();
        let i = c.policy.introspection;
        assert_eq!(i.decide(Impact::Low, Cost::Small), Disposition::Queued);
        assert_eq!(i.decide(Impact::High, Cost::Large), Disposition::Proposed);
        assert_eq!(
            cfg("").unwrap().policy.introspection,
            IntrospectionPolicy::default()
        );
        let e = cfg("[proposals.introspection]\nmedium_small = \"queued\"\n").unwrap_err();
        assert!(e.contains("medium_small"), "{e}");
        let e = cfg("[proposals.introspection]\nlow_small = \"now\"\n").unwrap_err();
        assert!(e.contains("low_small"), "{e}");
        assert!(cfg("[proposals]\nintrospection = \"queued\"\n").is_err());
    }
}
