// SPDX-License-Identifier: GPL-3.0-or-later

//! Diagnosing a cause outside a task's code (s1176, decision 1166).
//!
//! `diagnose.rs` (s250, s1048) looks at one failed task. This module looks at what several tasks
//! share when the cause is not their code: a landing batch waiting on CI that a job on the base
//! branch hangs, a burst of lost hosts. One read-only session per **cause** is started, with the
//! facts MASON already has gathered before it begins ([`gather`]), and it ends in the same decision
//! card as #1044's, whose options may now also file the ticket for the cause, land now, wait for an
//! open task or open an owner session. A fix-now action and a fix-later action always come as a
//! pair when the cause is outside the code (the contract checks it).
//!
//! Triggers (each starts at most one diagnosis per cause, see [`start_cause`]):
//!
//! * a landing step failed, of any class ([`on_step_failed`]); its automatic retry is held;
//! * a second outside failure of a task with the same `health::signature`;
//! * a `ci-stuck` alert of a batch that is still waiting ([`pass`]); not `ci-stuck-outside`,
//!   a run that got no runner even after its re-dispatch (s1470);
//! * an `autoretry::bursts` group ([`pass`]).
//!
//! A cause is keyed by `sig:<project>:<signature>`, `batch:<project>:<id>` or `burst:...`. While
//! a session runs or its card is open, later failures with that key join the card instead of
//! starting another session. The card is stored on one diagnosis row (`args.kind = "cause"`,
//! `args.tasks` the tasks it speaks for) and acts on every task it lists, except that an action
//! with its own `tasks` list acts only on those (task 5016). At most
//! [`CAUSE_PER_DAY`] cause-keyed diagnoses per project per day, a session without a verdict counted,
//! and each challenge of a card (`crate::challenge`, task 2272) counted with them.
//!
//! A fifth kind, `slow:<project>:<series>:<key>` (task 2270), has no failed task: the slowdown
//! detector's finding starts a session with the playbook and facts of `diagslow.rs`
//! ([`start_slowdown`]); the card is anchored to the finding's proposal task, and its `close`
//! option closes the finding as a false alarm. `facts.json` and `answer.json` are kept under
//! `<data dir>/diagnoses/<diagnosis id>/`.
//!
//! A `land_now` from a card is the owner's Land now with its debt, applied only after the owner
//! chose it; nothing here lands anything by itself.

use crate::ci_watch::Source;
use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::*;
use mason_store::owner_sessions::OwnerSessionRow;
use mason_store::DiagnosisRow;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// Cause-keyed diagnoses per project per day, on top of the per-failure budget.
pub const CAUSE_PER_DAY: usize = 4;
const DAY_MS: u64 = 86_400_000;
/// The session's deadline; the auto-retry hold lapses with it.
pub const SESSION_DEADLINE_S: u64 = 900;
/// Lines of a CI job's log put in the facts.
const JOB_LOG_LINES: usize = 80;
/// Newest base runs read per workflow.
const BASE_RUNS: usize = 3;

// ---- pure: keys, budget, rules --------------------------------------------------------------

/// The cause key of a task failure: the project and the failure's signature.
pub fn key_for_failure(project: &str, failure: &str) -> String {
    format!("sig:{project}:{}", crate::health::signature(failure))
}

/// The cause key of a stuck batch.
pub fn key_for_batch(project: &str, batch: u64) -> String {
    format!("batch:{project}:{batch}")
}

/// The cause key of a burst of failures with one normalised reason.
pub fn key_for_burst(project: &str, reason: &str) -> String {
    format!(
        "burst:{project}:{}",
        reason.chars().take(100).collect::<String>()
    )
}

/// The cause key of a slowdown: the project, the series and its key (task 2270).
pub fn key_for_slowdown(project: &str, series: &str, key: &str) -> String {
    format!("slow:{project}:{series}:{key}")
}

/// Whether another cause-keyed diagnosis may start today, given how many the project had.
pub fn day_budget(today: usize) -> Result<(), String> {
    if today >= CAUSE_PER_DAY {
        return Err(format!(
            "the project has had {CAUSE_PER_DAY} cause diagnoses in the last day, the most there are"
        ));
    }
    Ok(())
}

/// A cause already diagnosed for the failure that began at `failed_at`: a row of the same key
/// written since.
pub fn covered(rows: &[(String, u64)], key: &str, failed_at: u64) -> bool {
    rows.iter().any(|(k, at)| k == key && *at >= failed_at)
}

/// Land now is allowed only when every one of the task's own suites is green, or red the same way
/// on the base. `own_red`: the suites that are red for the task; `same_on_base`: names red there.
pub fn land_now_ok(own_red: &[String], same_on_base: &[String]) -> Result<(), String> {
    let bad: Vec<&String> = own_red
        .iter()
        .filter(|s| !same_on_base.contains(s))
        .collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Land now is refused: {} red for the task and not red on the base",
            bad.iter()
                .map(|s| format!("`{s}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

/// The first sentence of a text (up to a full stop followed by a space, or a line break), cut to
/// `max` words. A dot inside `tests/scan.rs` ends nothing.
pub fn cause_words(summary: &str, max: usize) -> String {
    let t = summary.trim();
    let end = [t.find(". "), t.find('\n')]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(t.len());
    let words: Vec<&str> = t[..end].split_whitespace().collect();
    words[..words.len().min(max)].join(" ")
}

/// The one line spoken or pushed: `#<task>: <cause in at most 12 words>. Recommended: <label>.`
/// With several tasks the first is named and the rest counted.
pub fn notice_line(tasks: &[u64], summary: &str, label: &str) -> String {
    let who = match tasks {
        [] => "#?".to_string(),
        [one] => format!("#{one}"),
        [first, rest @ ..] => format!("#{first} and {} more", rest.len()),
    };
    format!(
        "{who}: {}. Recommended: {}.",
        cause_words(summary, 12),
        label.trim().trim_end_matches('.')
    )
}

/// What the cause is made of, as the prompt's opening says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// A landing step failed.
    Landing,
    /// The same outside failure a second time.
    Repeat,
    /// The batch's CI has not changed for the `[ci] stuck_after_s`.
    Stuck { batch: u64 },
    /// Several tasks failed outside the code with one reason.
    Burst { reason: String },
    /// The slowdown detector filed this finding (task 2270).
    Slowdown { finding: u64 },
}

impl Trigger {
    pub fn text(&self) -> String {
        match self {
            Trigger::Landing => "a landing step failed".into(),
            Trigger::Repeat => "the same failure outside the code came a second time".into(),
            Trigger::Stuck { batch } => format!(
                "the CI of landing batch #{batch} has not changed for the stuck-after time, and the batch is still waiting"
            ),
            Trigger::Burst { reason } => {
                format!("several tasks failed outside the code with one reason: {reason}")
            }
            Trigger::Slowdown { finding } => {
                format!("the slowdown detector reported finding #{finding}: a timing series got slower")
            }
        }
    }
}

// ---- pure: CI facts -------------------------------------------------------------------------

/// A job's state as one word: `green`, `red`, `cancelled`, `timed_out`, `running`, `queued` or
/// the conclusion as GitHub spells it.
pub fn job_state(status: &str, conclusion: Option<&str>) -> String {
    if status != "completed" {
        return match status {
            "in_progress" => "running".into(),
            "queued" | "waiting" | "pending" | "requested" => "queued".into(),
            other => other.to_string(),
        };
    }
    match conclusion {
        Some("success" | "neutral" | "skipped") => "green".into(),
        Some("failure") => "red".into(),
        Some(other) => other.to_string(),
        None => "unfinished".into(),
    }
}

/// A job of the batch's own CI run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobFact {
    pub workflow: String,
    pub name: String,
    pub state: String,
    pub log: String,
    /// `log` holds the error lines of the failed step, not the end of the log.
    pub error_lines: bool,
    pub annotations: String,
    pub url: String,
}

impl JobFact {
    /// What `log` holds, as the facts name it.
    pub fn log_label(&self) -> &'static str {
        if self.error_lines {
            "error lines from the failed step"
        } else {
            "log tail"
        }
    }
}

/// A job in one of the base branch's runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseFact {
    pub workflow: String,
    pub job: String,
    pub run: u64,
    pub sha: String,
    pub state: String,
    pub url: String,
}

/// Whether the base's runs of `job` (newest first) are red, cancelled at the time limit or
/// unfinished: the newest run that has the job says.
pub fn same_on_base(base: &[BaseFact], job: &str) -> bool {
    base.iter().find(|b| b.job == job).is_some_and(|b| {
        matches!(
            b.state.as_str(),
            "red" | "timed_out" | "running" | "queued" | "unfinished"
        )
    })
}

/// The sha of the newest base run in which `job` was green.
pub fn last_green(base: &[BaseFact], job: &str) -> Option<String> {
    base.iter()
        .find(|b| b.job == job && b.state == "green")
        .map(|b| b.sha.clone())
}

/// What was read of the CI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiFacts {
    pub ci_ref: String,
    pub jobs: Vec<JobFact>,
    pub base: Vec<BaseFact>,
    /// Names of the batch's jobs that are not green and are the same on the base.
    pub same_on_base: Vec<String>,
    /// `(job, sha)`: where each such job was last green on the base.
    pub last_green: Vec<(String, String)>,
    pub notes: Vec<String>,
}

/// The part of a job's log for the facts: the excerpt up to the first `##[error]` line, since a
/// job that goes on after a failed step ends in passing lines; the tail when it has no such line.
/// The flag says the excerpt was taken.
fn job_log(log: &str) -> (String, bool) {
    if log.contains("##[error]") {
        (
            mason_core::ci_watch::error_excerpt(log, JOB_LOG_LINES),
            true,
        )
    } else {
        (crate::jobs::tail(log, JOB_LOG_LINES), false)
    }
}

/// Read the batch's CI runs on `ci_ref` and the base branch's runs of the same workflows.
pub fn gather_ci(src: &dyn Source, ci_ref: &str, base: &str) -> CiFacts {
    let mut out = CiFacts {
        ci_ref: ci_ref.to_string(),
        ..Default::default()
    };
    let runs: Vec<ActionsRun> = match src.runs(ci_ref) {
        Ok(r) => r,
        Err(e) => {
            out.notes
                .push(format!("the batch's CI runs could not be read: {e}"));
            vec![]
        }
    };
    let mut workflows: Vec<String> = vec![];
    for r in &runs {
        if !workflows.contains(&r.workflow) {
            workflows.push(r.workflow.clone());
        }
        let jobs: Vec<ActionsJob> = match src.jobs(r.id) {
            Ok(j) => j,
            Err(e) => {
                out.notes
                    .push(format!("the jobs of run {} could not be read: {e}", r.id));
                continue;
            }
        };
        for j in jobs {
            let ann = || src.annotations(j.id);
            let concluded = crate::ci_watch::job_conclusion(
                r.conclusion.as_deref(),
                j.conclusion.as_deref(),
                ann,
            );
            let state = job_state(&j.status, concluded.as_deref());
            let ((log, error_lines), annotations) = if state == "green" {
                Default::default()
            } else {
                (
                    src.log_long(j.id).map(|l| job_log(&l)).unwrap_or_default(),
                    src.annotations(j.id).unwrap_or_default(),
                )
            };
            out.jobs.push(JobFact {
                workflow: r.workflow.clone(),
                name: j.name.clone(),
                state,
                log,
                error_lines,
                annotations,
                url: r.url.clone(),
            });
        }
    }
    match src.runs(base) {
        Err(e) => out
            .notes
            .push(format!("the base branch's runs could not be read: {e}")),
        Ok(base_runs) => {
            for w in &workflows {
                for r in base_runs
                    .iter()
                    .filter(|r| &r.workflow == w)
                    .take(BASE_RUNS)
                {
                    let Ok(jobs) = src.jobs(r.id) else { continue };
                    for j in jobs {
                        let concluded = crate::ci_watch::job_conclusion(
                            r.conclusion.as_deref(),
                            j.conclusion.as_deref(),
                            || src.annotations(j.id),
                        );
                        out.base.push(BaseFact {
                            workflow: r.workflow.clone(),
                            job: j.name.clone(),
                            run: r.id,
                            sha: r.sha.clone(),
                            state: job_state(&j.status, concluded.as_deref()),
                            url: r.url.clone(),
                        });
                    }
                }
            }
        }
    }
    for j in out.jobs.iter().filter(|j| j.state != "green") {
        if same_on_base(&out.base, &j.name) && !out.same_on_base.contains(&j.name) {
            out.same_on_base.push(j.name.clone());
            if let Some(sha) = last_green(&out.base, &j.name) {
                out.last_green.push((j.name.clone(), sha));
            }
        }
    }
    out
}

/// A commit on the base since the job was last green there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspect {
    pub sha: String,
    pub subject: String,
    /// The task whose merge it is (`mason/<project>/tN`).
    pub task: Option<u64>,
}

/// The suspects in `git log --first-parent --format=%H%x09%s` lines.
pub fn suspects(log: &str, project: &str) -> Vec<Suspect> {
    let needle = format!("mason/{project}/t");
    log.lines()
        .filter_map(|l| {
            let (sha, subject) = l.split_once('\t')?;
            let task = subject.find(&needle).and_then(|i| {
                let rest = &subject[i + needle.len()..];
                let n: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                n.parse().ok()
            });
            Some(Suspect {
                sha: sha.chars().take(12).collect(),
                subject: subject.chars().take(120).collect(),
                task,
            })
        })
        .collect()
}

/// Open tasks, and ones landed in the last 14 days (their title starts `(landed)`), whose title or body names one of `needles` (job or test names): `(number, title)`.
pub fn related(
    tasks: &[(u64, String, String)],
    needles: &[String],
    exclude: &[u64],
) -> Vec<(u64, String)> {
    let needles: Vec<String> = needles
        .iter()
        .map(|n| n.to_lowercase())
        .filter(|n| n.chars().count() >= 4)
        .collect();
    tasks
        .iter()
        .filter(|(n, _, _)| !exclude.contains(n))
        .filter(|(_, title, body)| {
            let hay = format!("{title}\n{body}").to_lowercase();
            needles.iter().any(|n| hay.contains(n.as_str()))
        })
        .take(8)
        .map(|(n, t, _)| (*n, t.clone()))
        .collect()
}

// ---- gathering ------------------------------------------------------------------------------

/// Everything the session is given beyond the tasks' own logs.
#[derive(Clone, Debug, Default)]
pub struct Gathered {
    pub batch: Option<u64>,
    pub ci: Option<CiFacts>,
    pub suspects: Vec<Suspect>,
    pub project_red: Vec<String>,
    pub retry_schedule: Vec<String>,
    pub alerts: Vec<String>,
    pub related: Vec<(u64, String, String)>,
    pub tasks_text: Vec<String>,
}

/// The facts as the prompt shows them. Pure.
pub fn render(g: &Gathered) -> String {
    let mut s = String::new();
    s.push_str("# The tasks\n");
    s.push_str(&g.tasks_text.join("\n\n"));
    s.push_str("\n\n# The batch and its CI\n");
    match (&g.batch, &g.ci) {
        (None, _) => s.push_str("(the tasks are in no landing batch)\n"),
        (Some(b), None) => s.push_str(&format!(
            "batch #{b}: no CI record (CI never started, or the daemon restarted since)\n"
        )),
        (Some(b), Some(ci)) => {
            s.push_str(&format!("batch #{b}, CI ref {}\n", ci.ci_ref));
            for n in &ci.notes {
                s.push_str(&format!("note: {n}\n"));
            }
            for j in &ci.jobs {
                let mark = if ci.same_on_base.contains(&j.name) {
                    " [same on the base]"
                } else {
                    ""
                };
                s.push_str(&format!(
                    "- {} / {}: {}{mark} {}\n",
                    j.workflow, j.name, j.state, j.url
                ));
                if !j.annotations.trim().is_empty() {
                    s.push_str(&format!("  annotations: {}\n", j.annotations.trim()));
                }
                if !j.log.trim().is_empty() {
                    s.push_str(&format!("  {} of {}:\n{}\n", j.log_label(), j.name, j.log));
                }
            }
            s.push_str("\n# The base branch's runs of the same workflows (newest first)\n");
            for b in &ci.base {
                s.push_str(&format!(
                    "- {} / {} run {} at {}: {}\n",
                    b.workflow, b.job, b.run, b.sha, b.state
                ));
            }
            for (job, sha) in &ci.last_green {
                s.push_str(&format!("`{job}` was last green on the base at {sha}\n"));
            }
        }
    }
    s.push_str("\n# Suspects: commits on the base since the job was last green\n");
    if g.suspects.is_empty() {
        s.push_str("(none found)\n");
    }
    for x in &g.suspects {
        s.push_str(&format!(
            "- {} {}{}\n",
            x.sha,
            x.subject,
            x.task.map_or(String::new(), |t| format!(" (task #{t})"))
        ));
    }
    s.push_str("\n# base_red and persistent_red rows of the project\n");
    if g.project_red.is_empty() {
        s.push_str("(none)\n");
    }
    for r in &g.project_red {
        s.push_str(&format!("- {r}\n"));
    }
    s.push_str("\n# The automatic retry schedule\n");
    for r in &g.retry_schedule {
        s.push_str(&format!("- {r}\n"));
    }
    s.push_str("\n# Open alerts for the project\n");
    if g.alerts.is_empty() {
        s.push_str("(none)\n");
    }
    for a in &g.alerts {
        s.push_str(&format!("- {a}\n"));
    }
    s.push_str("\n# Open or recently landed (marked landed) tasks that name the same job or test (point to one instead of filing a duplicate)\n");
    if g.related.is_empty() {
        s.push_str("(none)\n");
    }
    for (n, p, t) in &g.related {
        s.push_str(&format!("- #{n} [{p}] {t}\n"));
    }
    s
}

/// The prompt: the opening, the facts, and what the session is asked to write. Pure.
pub fn prompt(
    key: &str,
    trigger: &Trigger,
    tasks: &[u64],
    facts: &str,
    steps: &[String],
) -> String {
    let list = tasks
        .iter()
        .map(|t| format!("#{t}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Tasks {list} are stuck or failed and no one is watching ({why}). You are the diagnosis of \
         the cause `{key}`: you may not change any file, you have no network and no `gh`; \
         everything MASON knows is below. Put the owner's choice to them as a decision card. End \
         with exactly one call of `submit_diagnosis`: a `summary`, 2 to 4 `options`, exactly one \
         `recommended`, a `cause` and `evidence_lines`. {causes}\n\n\
         An option has an `action`, or `actions` (several, applied in order, so \"file the fix, \
         then land now\" is one choice): `retry` (from one of the steps {steps}, with a `note`), \
         `explore`, `close`, `cancel`, `file_task` (`project`, `title`, `body`, optional `after`: \
         a ticket for the cause, filed by MASON's own proposal rules, so give `evidence` that \
         names the file or log lines), `land_now` (`reason`; the owner's Land now, which records a \
         debt; allowed only when every one of the task's own suites is green or the same on the \
         base), `wait_for` (`task`: an open task that covers the cause) or `open_session` \
         (`where`: `task` or `base`, and a `brief`). An action may carry `tasks` (a list of the \
         card's task numbers, e.g. [12]) and applies only to them; left out, it applies to every \
         task on the card. A number not on the card is refused when you submit. An option that \
         says \"without #N\" must name the other tasks.\n\n\
         In the summary:\n\
         1. name the cause, saying what changed and where, with the evidence lines;\n\
         2. say whether the same failure is on the base (a job marked `[same on the base]` is);\n\
         3. name the suspect task from the suspects list, if there is one;\n\
         4. write the fix-later ticket's body in the target project's own format (for MASON, the \
            format in CLAUDE.md \"Filing tasks\": the problem, **Cause** with file:line, **Change**, \
            **Coordinate**, **Trust**, **Tests**, **Exit test**);\n\
         5. say why the recommended option beats the others;\n\
         6. if an open ticket below covers it, use `wait_for` on it instead of filing a duplicate (only on a queued or started ticket; for a proposed one recommend queuing it, for a landed one `retry`).\n\
         Put the decisive lines that back the cause in `evidence_lines`. Set `no_code_change` \
         only if the code is right and running it again is expected to pass.\n\n\
         # Why this diagnosis started\n{why}\n\n{facts}",
        why = trigger.text(),
        steps = steps.join(", "),
        causes = crate::diagnose::CAUSE_ASK,
    )
}

/// Read the facts for the tasks of a cause. Reads the store, git and, through `src`, the CI.
/// The base_red and persistent_red rows of the tasks in `own_tasks` only: another project's reds
/// are not this project's, and the 20-row cap applies after the filter.
pub fn project_reds(store: &mason_store::Store, own_tasks: &[u64], since_ms: u64) -> Vec<String> {
    let mut out = vec![];
    for r in store.base_reds().unwrap_or_default() {
        if own_tasks.contains(&r.task) {
            out.push(format!(
                "base_red: task #{} waits on `{}` ({}) {}",
                r.task, r.suite, r.kind, r.first_error
            ));
        }
    }
    for (suite, test, task, at) in store
        .persistent_reds_since_for(since_ms, own_tasks)
        .unwrap_or_default()
    {
        out.push(format!(
            "persistent_red: {suite}::{test} (task #{task}) at {at} ms"
        ));
    }
    out
}

pub fn gather(
    d: &Arc<Daemon>,
    pid: ProjectId,
    tasks: &[u64],
    batch: Option<u64>,
    src: Option<&dyn Source>,
) -> Gathered {
    let mut g = Gathered::default();
    let Some(p) = d.project(pid) else { return g };
    let Ok(w) = d.world() else { return g };
    let rows = d.store.batches(Some(&p.id), 60).unwrap_or_default();
    let batch = batch.or_else(|| {
        rows.iter()
            .find(|b| {
                b.tasks
                    .split(',')
                    .filter_map(|x| x.trim().parse::<u64>().ok())
                    .any(|t| tasks.contains(&t))
            })
            .map(|b| b.id)
    });
    g.batch = batch;
    let batch_tasks: Vec<u64> = batch
        .and_then(|b| rows.iter().find(|r| r.id == b))
        .map(|r| {
            r.tasks
                .split(',')
                .filter_map(|x| x.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default();
    let mut names: Vec<String> = vec![];
    // The tasks: failure, history, plan's diffstat is the single-task session's own business.
    for t in tasks {
        let Some(task) = w.tasks.get(&TaskId(*t)) else {
            continue;
        };
        let dir = d.cfg.task_dir(*t);
        let history = std::fs::read_to_string(dir.join("feedback-history.txt")).unwrap_or_default();
        g.tasks_text.push(format!(
            "## #{t} {} ({})\nstate: {}\nfailure: {}\nbody (start):\n{}\nrounds told:\n{}\nlog tails:\n{}",
            task.title,
            p.id,
            mason_store::state_name(task.state),
            task.failure.clone().unwrap_or_default(),
            task.body.chars().take(600).collect::<String>(),
            crate::jobs::tail(&history, 20),
            crate::diagnose::log_tails(&dir, 2, 30),
        ));
        if let Some(r) = task.failure.as_deref().and_then(crate::jobs::red_suite_of) {
            names.push(r);
        }
        g.retry_schedule
            .push(match crate::autoretry::status(d, task) {
                None => format!("#{t}: not a failure outside the code; no automatic retry"),
                Some((done, None)) => {
                    format!("#{t}: {done} automatic retries made, none will be made")
                }
                Some((done, Some(at))) => format!(
                    "#{t}: {done} automatic retries made, the next at {at} ms (now {})",
                    now_ms()
                ),
            });
    }
    if let (Some(b), Some(src)) = (batch, src) {
        match d.landing.ci.get(b) {
            Some(now) => {
                let ci = gather_ci(src, &now.ci_ref, &p.base);
                names.extend(
                    ci.jobs
                        .iter()
                        .filter(|j| j.state != "green")
                        .map(|j| j.name.clone()),
                );
                g.ci = Some(ci);
            }
            None => g.ci = None,
        }
    }
    // Suspects: since the oldest sha any not-green job was last green, else the recent merges.
    let base_ref = p.base_ref();
    let from =
        g.ci.as_ref()
            .and_then(|c| c.last_green.first().map(|(_, sha)| sha.clone()));
    let log = from
        .as_ref()
        .and_then(|sha| {
            mason_landing::git::run(
                &p.path,
                &[
                    "log",
                    "--first-parent",
                    "--format=%H%x09%s",
                    &format!("{sha}..{base_ref}"),
                ],
            )
            .ok()
        })
        .filter(|l| !l.trim().is_empty())
        .or_else(|| {
            mason_landing::git::run(
                &p.path,
                &[
                    "log",
                    "--first-parent",
                    "-n",
                    "30",
                    "--format=%H%x09%s",
                    &base_ref,
                ],
            )
            .ok()
        })
        .unwrap_or_default();
    g.suspects = suspects(&log, &p.id)
        .into_iter()
        .filter(|s| s.task.is_some())
        .collect();
    let own_tasks: Vec<u64> = w
        .tasks
        .values()
        .filter(|t| t.project == pid)
        .map(|t| t.id.0)
        .collect();
    g.project_red = project_reds(&d.store, &own_tasks, now_ms().saturating_sub(7 * DAY_MS));
    g.alerts = crate::attention::alerts_now(d)
        .into_iter()
        .filter(|a| a.2.contains(&format!("{}:", p.id)) || a.0.contains(&format!(":{}:", pid.0)))
        .take(10)
        .map(|a| {
            format!(
                "{} [{}] {}",
                a.0,
                a.1,
                a.2.chars().take(200).collect::<String>()
            )
        })
        .collect();
    let own = crate::proposals::self_project(d).map(|(id, _)| id);
    let open: Vec<(u64, String, String, String)> = w
        .tasks
        .values()
        .filter(|t| match t.state {
            State::Canceled => false,
            // Landed in the last 14 days: a fix that already exists (#1656).
            State::Landed => t.state_entered_at.0 >= now_ms().saturating_sub(14 * DAY_MS),
            _ => true,
        })
        .filter(|t| t.project == pid || Some(t.project) == own)
        .filter(|t| !tasks.contains(&t.id.0) && !batch_tasks.contains(&t.id.0))
        .map(|t| {
            let title = if matches!(t.state, State::Landed) {
                format!("(landed) {}", t.title)
            } else {
                t.title.clone()
            };
            (
                t.id.0,
                d.project(t.project).map_or(String::new(), |p| p.id.clone()),
                title,
                t.body.clone(),
            )
        })
        .collect();
    let flat: Vec<(u64, String, String)> = open
        .iter()
        .map(|(n, _, t, b)| (*n, t.clone(), b.clone()))
        .collect();
    g.related = related(&flat, &names, tasks)
        .into_iter()
        .map(|(n, title)| {
            let proj = open
                .iter()
                .find(|o| o.0 == n)
                .map(|o| o.1.clone())
                .unwrap_or_default();
            (n, proj, title)
        })
        .collect();
    g
}

// ---- the CI source --------------------------------------------------------------------------

/// A CI source a test put in place for a daemon (its data directory is the key).
type Shared = Arc<dyn Source + Send + Sync>;
static SOURCES: Mutex<Vec<(String, Shared)>> = Mutex::new(Vec::new());

/// Use `src` instead of GitHub for the facts of daemon `d`. For tests.
pub fn set_source(d: &Daemon, src: Shared) {
    let scope = scope(d);
    let mut v = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    v.retain(|(s, _)| *s != scope);
    v.push((scope, src));
}

struct Delegate(Shared);

impl Source for Delegate {
    fn runs(&self, branch: &str) -> Result<Vec<ActionsRun>, String> {
        self.0.runs(branch)
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        self.0.jobs(run)
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        self.0.log_tail(job)
    }
    fn annotations(&self, job: u64) -> Option<String> {
        self.0.annotations(job)
    }
    fn log_long(&self, job: u64) -> Option<String> {
        self.0.log_long(job)
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        self.0.rerun_failed(run)
    }
}

fn scope(d: &Daemon) -> String {
    d.cfg.data_dir.display().to_string()
}

pub(crate) fn with_source<R>(
    d: &Daemon,
    pid: ProjectId,
    f: impl FnOnce(Option<&dyn Source>) -> R,
) -> R {
    let over = SOURCES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(s, _)| *s == scope(d))
        .map(|(_, s)| s.clone());
    if let Some(s) = over {
        return f(Some(&Delegate(s)));
    }
    match d
        .project(pid)
        .map(|p| crate::ci_watch::source(p, "the diagnosis"))
    {
        Some(Ok((gh, _))) => f(Some(&gh)),
        _ => f(None),
    }
}

// ---- the live causes and the holds ----------------------------------------------------------

struct Live {
    scope: String,
    key: String,
    tasks: Vec<u64>,
    /// Findings that joined while the session ran.
    findings: Vec<u64>,
    started: u64,
    ran_on: String,
}

static LIVE: Mutex<Vec<Live>> = Mutex::new(Vec::new());
/// `(scope, task, until ms)`: tasks whose automatic retry waits for a diagnosis.
static HELD: Mutex<Vec<(String, u64, u64)>> = Mutex::new(Vec::new());
/// Starting a cause (and joining one) is decided under this.
static GATE: Mutex<()> = Mutex::new(());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Gives the live mark and the holds back when dropped.
struct LiveGuard {
    scope: String,
    key: String,
}

impl LiveGuard {
    fn tasks(&self) -> Vec<u64> {
        lock(&LIVE)
            .iter()
            .find(|l| l.scope == self.scope && l.key == self.key)
            .map(|l| l.tasks.clone())
            .unwrap_or_default()
    }
    fn ran_on(&self, text: &str) {
        if let Some(l) = lock(&LIVE)
            .iter_mut()
            .find(|l| l.scope == self.scope && l.key == self.key)
        {
            l.ran_on = text.to_string();
        }
    }
    /// Hold the tasks' automatic retries for another session deadline from now: a challenge
    /// and a second answer run after the first (task 2272).
    fn extend(&self) {
        let now = now_ms();
        for t in self.tasks() {
            hold(&self.scope, t, now);
        }
    }
    /// Let the automatic retries go now: the session is over.
    fn release(&self) {
        let tasks = self.tasks();
        lock(&HELD).retain(|h| !(h.0 == self.scope && tasks.contains(&h.1)));
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        self.release();
        lock(&LIVE).retain(|l| !(l.scope == self.scope && l.key == self.key));
    }
}

/// A cause's session running for `task` of daemon `d`: when it started and on what.
pub fn live_for(d: &Daemon, task: u64) -> Option<(u64, String)> {
    let scope = scope(d);
    lock(&LIVE)
        .iter()
        .find(|l| l.scope == scope && l.tasks.contains(&task))
        .map(|l| (l.started, l.ran_on.clone()))
}

fn hold(scope: &str, task: u64, from: u64) {
    let mut h = lock(&HELD);
    h.retain(|x| !(x.0 == scope && x.1 == task));
    h.push((scope.to_string(), task, from + SESSION_DEADLINE_S * 1000));
}

/// The cause rows (`args.kind = "cause"`) that are pending, with their arguments.
pub fn pending_causes(d: &Daemon) -> Vec<(DiagnosisRow, Value)> {
    causes_in(d.store.diagnoses(None).unwrap_or_default())
}

/// The pending cause rows among `rows` (every diagnosis, in id order), with their arguments.
pub fn causes_in(rows: Vec<DiagnosisRow>) -> Vec<(DiagnosisRow, Value)> {
    rows.into_iter()
        .filter(|r| r.status == "pending" && r.args.contains("\"kind\":\"cause\""))
        .filter_map(|r| {
            let a: Value = serde_json::from_str(&r.args).ok()?;
            (a["kind"] == "cause").then_some((r, a))
        })
        .collect()
}

fn is_cause_row(r: &DiagnosisRow) -> bool {
    crate::diagnose::is_cause(r)
}

/// The tasks a row speaks for: its `tasks`, else its own task.
pub fn tasks_of(r: &DiagnosisRow) -> Vec<u64> {
    serde_json::from_str::<Value>(&r.args)
        .ok()
        .and_then(|a| {
            a["tasks"]
                .as_array()
                .map(|l| l.iter().filter_map(Value::as_u64).collect::<Vec<_>>())
        })
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| vec![r.task])
}

/// Whether a cause card is served on this task: it is failed, or waiting in landing, or it is a
/// slowdown finding's proposal (task 2270), the one task a slowdown card hangs on.
pub fn serves(t: &Task) -> bool {
    matches!(t.state, State::Failed | State::Landing | State::Proposed)
}

/// The open cause card that speaks for `t`, if any.
pub fn open_card_of(d: &Daemon, t: &Task) -> Option<DiagnosisRow> {
    if !serves(t) {
        return None;
    }
    open_card_in(&pending_causes(d), t)
}

/// [`open_card_of`] over cause rows already read ([`causes_in`]), for a build of many rows.
pub fn open_card_in(causes: &[(DiagnosisRow, Value)], t: &Task) -> Option<DiagnosisRow> {
    if !serves(t) {
        return None;
    }
    causes
        .iter()
        .rev()
        .find(|(r, _)| tasks_of(r).contains(&t.id.0))
        .map(|(r, _)| r.clone())
        .filter(|r| crate::diagnose::row_card(r).is_some())
}

/// Whether the automatic retry of a task waits: for a diagnosis that is running (until its
/// deadline), for a card that is open and does not recommend a retry, or for a task it was
/// told to wait for.
pub fn held(d: &Daemon, task: u64) -> bool {
    let sc = scope(d);
    let now = now_ms();
    if lock(&HELD)
        .iter()
        .any(|h| h.0 == sc && h.1 == task && h.2 > now)
    {
        return true;
    }
    if crate::deferred::held(d, task) {
        return true;
    }
    if d.store
        .diagnosis_waits()
        .unwrap_or_default()
        .iter()
        .any(|(t, _, _)| *t == task)
    {
        return true;
    }
    // A card nobody answered stops holding retries after its TTL (task 2098).
    let ttl = d.cfg.health.cause_hold_ttl_h;
    pending_causes(d).into_iter().any(|(r, a)| {
        tasks_of(&r).contains(&task)
            && (holds_retry(&a) || !recommended_covers(&a, task))
            && crate::owner_wait::cause_holds(r.at_ms, now, ttl)
    })
}

/// Whether an open cause card holds the automatic retry: it does unless its recommended option is
/// a `retry`, or the cause is outside (`environment`) and the option files tickets and retries the
/// failed step (s2278): such a card is left for the owner as information and the loop retries.
pub fn holds_retry(a: &Value) -> bool {
    let (verdict, args) = crate::diagnose::recommended(a);
    if verdict == "retry" {
        return false;
    }
    let outside = a["cause"].as_str() == Some("environment");
    !(outside && verdict == "compound" && crate::diagnose::file_and_retry(&args).is_some())
}

// ---- starting -------------------------------------------------------------------------------

/// What `start_cause` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Started {
    Began,
    /// The task joined a diagnosis that is running or whose card is open.
    Joined(String),
}

fn failed_at(d: &Daemon, task: u64) -> Option<u64> {
    d.world()
        .ok()?
        .tasks
        .get(&TaskId(task))
        .map(|t| t.state_entered_at.0)
}

/// Start a diagnosis of the cause `key`, or join the task to the one that has it.
pub fn start_cause(
    d: &Arc<Daemon>,
    key: String,
    pid: ProjectId,
    tasks: Vec<u64>,
    run: StepRunId,
    trigger: Trigger,
) -> Result<Started, String> {
    let project = d.project(pid).ok_or("no such project")?.id.clone();
    let primary = *tasks.first().ok_or("no task")?;
    let sc = scope(d);
    let _gate = lock(&GATE);
    let now = now_ms();
    // Joins a session that is running.
    {
        let mut live = lock(&LIVE);
        if let Some(l) = live
            .iter_mut()
            .find(|l| l.scope == sc && (l.key == key || l.tasks.iter().any(|t| tasks.contains(t))))
        {
            for t in &tasks {
                if !l.tasks.contains(t) {
                    l.tasks.push(*t);
                }
                hold(&sc, *t, l.started);
            }
            return Ok(Started::Joined(format!(
                "a diagnosis of this cause is running (#{primary})"
            )));
        }
    }
    // Joins a card that is open.
    for (row, mut a) in pending_causes(d) {
        if a["cause_key"].as_str() == Some(key.as_str())
            || tasks_of(&row).iter().any(|t| tasks.contains(t))
        {
            let mut list = tasks_of(&row);
            for t in &tasks {
                if !list.contains(t) {
                    list.push(*t);
                }
            }
            a["tasks"] = json!(list);
            d.store
                .set_diagnosis_args(row.id, &a.to_string())
                .map_err(|e| e.to_string())?;
            // The card names its tasks, so it is written again (and its hash changes: an answer
            // to the card as it was is stale).
            if let Some(card) = crate::diagnose::build_card(row.id, row.task, &a) {
                let _ = d.store.set_diagnosis_card(row.id, &card.to_string());
            }
            d.poke();
            return Ok(Started::Joined(format!(
                "diagnosis #{} has its card open",
                row.id
            )));
        }
    }
    let first_failed = tasks
        .iter()
        .filter_map(|t| failed_at(d, *t))
        .min()
        .unwrap_or(0);
    let all = d.store.diagnoses(None).map_err(|e| e.to_string())?;
    let cause_rows: Vec<(String, u64, String)> = all
        .iter()
        .filter_map(|r| {
            let a: Value = serde_json::from_str(&r.args).ok()?;
            (a["kind"] == "cause").then(|| {
                (
                    a["cause_key"].as_str().unwrap_or("").to_string(),
                    r.at_ms,
                    a["project"].as_str().unwrap_or("").to_string(),
                )
            })
        })
        .collect();
    // A task that a cause diagnosis spoke for since this failure began is not diagnosed again
    // under another key (a landing failure and then the burst it is part of).
    let spoken_for = all.iter().any(|r| {
        is_cause_row(r) && r.at_ms >= first_failed && tasks_of(r).iter().any(|t| tasks.contains(t))
    });
    if spoken_for {
        return Err("a diagnosis has spoken for these tasks since they failed".into());
    }
    let keyed: Vec<(String, u64)> = cause_rows
        .iter()
        .map(|(k, at, _)| (k.clone(), *at))
        .collect();
    if covered(&keyed, &key, first_failed) {
        return Err("this cause has been diagnosed for this failure".into());
    }
    // A challenge of a cause card (task 2272) counts against the same budget.
    day_budget(
        cause_rows
            .iter()
            .filter(|(_, at, p)| *p == project && now.saturating_sub(*at) < DAY_MS)
            .count()
            + crate::challenge::spent(d, &project, now),
    )?;
    // #1044's per-failure budget still applies to the task the session is for.
    let own = d
        .store
        .diagnoses(Some(primary))
        .map_err(|e| e.to_string())?;
    crate::diagnose::budget(&own, failed_at(d, primary).unwrap_or(0))?;
    // No session can start while the project's agent cannot (s1287).
    if crate::agentbin::check(d, pid) {
        return Err("the project's agent CLI cannot be started".into());
    }
    let mark = crate::diagnose::take_mark(d, primary).ok_or("a diagnosis is already running")?;
    for t in &tasks {
        hold(&sc, *t, now);
    }
    lock(&LIVE).push(Live {
        scope: sc.clone(),
        key: key.clone(),
        tasks: tasks.clone(),
        findings: vec![],
        started: now,
        ran_on: String::new(),
    });
    let guard = LiveGuard {
        scope: sc,
        key: key.clone(),
    };
    let d = d.clone();
    std::thread::Builder::new()
        .name(format!("diagnose-cause-{primary}"))
        .spawn(move || {
            let _mark = mark;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_cause(&d, &key, pid, run, trigger, &guard)
            }));
            if r.is_err() {
                tracing::error!(key, "the cause diagnosis panicked");
            }
            // `guard` drops here: the holds go, the live mark goes.
        })
        .map(|_| Started::Began)
        .map_err(|e| e.to_string())
}

/// Start the investigation of a slowdown finding (task 2270), or join it to the one that has its
/// key: a session running, or a card still open. At most one session per key; it counts in the
/// project's daily cause budget. The card is anchored to the finding's proposal task.
pub fn start_slowdown(d: &Arc<Daemon>, f: &mason_store::FindingRow) -> Result<Started, String> {
    let (series, fkey) =
        crate::diagslow::split_subject(&f.subject).ok_or("no series in the subject")?;
    let key = key_for_slowdown(&f.project, series, fkey);
    let pid = d.project_id_by_name(&f.project).ok_or("no such project")?;
    let project = d.project(pid).ok_or("no such project")?.id.clone();
    let sc = scope(d);
    let _gate = lock(&GATE);
    // A session that is running takes the finding in.
    {
        let mut live = lock(&LIVE);
        if let Some(l) = live.iter_mut().find(|l| l.scope == sc && l.key == key) {
            if !l.tasks.contains(&f.task) {
                l.tasks.push(f.task);
            }
            if !l.findings.contains(&f.id) {
                l.findings.push(f.id);
            }
            return Ok(Started::Joined(format!(
                "an investigation of this slowdown is running (finding #{})",
                f.id
            )));
        }
    }
    // A card that is open takes it in too: closing it as a false alarm closes both findings.
    for (row, mut a) in pending_causes(d) {
        if a["cause_key"].as_str() == Some(key.as_str()) {
            if let Some(s) = a["slowdown"].as_object_mut() {
                let mut also: Vec<Value> = s
                    .get("also")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !also.contains(&json!(f.id)) && s.get("finding") != Some(&json!(f.id)) {
                    also.push(json!(f.id));
                }
                s.insert("also".into(), Value::Array(also));
            }
            d.store
                .set_diagnosis_args(row.id, &a.to_string())
                .map_err(|e| e.to_string())?;
            d.poke();
            return Ok(Started::Joined(format!(
                "diagnosis #{} has its card open",
                row.id
            )));
        }
    }
    let now = now_ms();
    let all = d.store.diagnoses(None).map_err(|e| e.to_string())?;
    let today = all
        .iter()
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok().map(|a| (r, a)))
        .filter(|(r, a)| {
            a["kind"] == "cause"
                && a["project"].as_str() == Some(project.as_str())
                && now.saturating_sub(r.at_ms) < DAY_MS
        })
        .count();
    day_budget(today + crate::challenge::spent(d, &project, now))?;
    if crate::agentbin::check(d, pid) {
        return Err("the project's agent CLI cannot be started".into());
    }
    let mark = crate::diagnose::take_mark(d, f.task).ok_or("a diagnosis is already running")?;
    lock(&LIVE).push(Live {
        scope: sc.clone(),
        key: key.clone(),
        tasks: vec![f.task],
        findings: vec![],
        started: now,
        ran_on: String::new(),
    });
    let guard = LiveGuard {
        scope: sc,
        key: key.clone(),
    };
    let (d, f) = (d.clone(), f.clone());
    std::thread::Builder::new()
        .name(format!("diagnose-slowdown-{}", f.id))
        .spawn(move || {
            let _mark = mark;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_slowdown(&d, &key, pid, &f, &guard)
            }));
            if r.is_err() {
                tracing::error!(key, "the slowdown investigation panicked");
            }
        })
        .map(|_| Started::Began)
        .map_err(|e| e.to_string())
}

/// The folder a diagnosis keeps its `facts.json` and `answer.json` in.
pub fn diagnosis_dir(d: &Daemon, id: u64) -> std::path::PathBuf {
    d.cfg.data_dir.join("diagnoses").join(id.to_string())
}

pub(crate) fn save_json(dir: &std::path::Path, name: &str, v: &Value) {
    let _ = std::fs::create_dir_all(dir);
    let text = serde_json::to_string_pretty(v).unwrap_or_default();
    if let Err(e) = std::fs::write(dir.join(name), text) {
        tracing::warn!(dir = %dir.display(), name, "could not save: {e}");
    }
}

fn run_slowdown(
    d: &Arc<Daemon>,
    key: &str,
    pid: ProjectId,
    f: &mason_store::FindingRow,
    guard: &LiveGuard,
) {
    use mason_adapter_api::contract::{ContractHandle, NoChecks};
    use mason_adapter_api::StepKind;
    use mason_adapters::runner::{RunnerConfig, StepEnd, StepRunner};
    let Some(mut project) = d.project(pid).cloned() else {
        return;
    };
    if let Some(t) = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(f.task)).cloned())
    {
        project.account = d.account_of_task(&t);
    }
    let now = now_ms();
    let gathered = crate::diagslow::gather(d, f, now);
    let facts = crate::diagslow::render(&gathered);
    let trigger = Trigger::Slowdown { finding: f.id };
    let text = crate::diagslow::prompt(key, &trigger.text(), &facts);
    let checkout = make_checkout(d, f.task, &project);
    // The account (task 4593): the task's recorded one while it accepts.
    let first = crate::sidepick::pick(d, &project, true);
    let spec_for = |p: &crate::config::ProjectCfg| {
        let (agent, eff) = crate::jobs::session_agent_for(d, p);
        let (mut spec, ran_on) =
            crate::diagnose::session_spec(&text, &checkout, p, &eff, agent.provider);
        spec.model = crate::sidepick::account_model(d, &p.account).or(spec.model);
        (spec, ran_on)
    };
    let mut ran_on = spec_for(&first).1;
    guard.ran_on(&ran_on);
    let rec = crate::diagview::Recorder::begin(d, f.task, "slowdown", key, &ran_on);
    let materials = vec![("the facts it was given".to_string(), facts.clone())];
    let report = crate::sidepick::run_from(d, &project, first, true, f.task, |p, again| {
        let (mut spec, on) = spec_for(p);
        ran_on = on;
        let materials = materials.clone();
        let validator: mason_adapter_api::contract::Validator =
            Box::new(move |tool, args| match (tool, args["quote"].as_str()) {
                ("submit_diagnosis", Some(q)) => {
                    mason_adapter_api::contract::check_quote(q, &materials)
                        .map_err(|why| vec![format!("quote: {why}")])
                }
                _ => Ok(()),
            });
        let contract =
            ContractHandle::with_validator(StepKind::Diagnose, Box::new(NoChecks), Some(validator));
        contract.set_task_less();
        contract.set_card_tasks(vec![f.task]);
        crate::statetools::attach(&contract, d);
        let sock = format!("slow{}-{now}{again}", f.id);
        if contract
            .serve_session(d, &d.cfg.sockets_dir().join(format!("{sock}.sock")))
            .is_err()
        {
            return (None, None);
        }
        spec.env = p.agent_env.clone();
        spec.env.retain(|(k, _)| k != "MASON_TASK");
        spec.env.push(("MASON_TASK".into(), f.task.to_string()));
        spec.tool_timeout = std::time::Duration::from_secs(120);
        spec.deadline = Some(std::time::Duration::from_secs(SESSION_DEADLINE_S));
        spec.run_key = Some(sock);
        spec.on_agent_event = Some(rec.hook());
        let needs = crate::sched::needs_of(&std::collections::BTreeMap::new(), Some(&p.account));
        let rank = mason_scheduler::Rank::new(false, 0, 3, now, f.task, false).debt();
        let slot = d.broker.acquire(
            TaskId(f.task),
            &format!("#{} slowdown", f.task),
            rank,
            needs,
            &|| true,
            &mut |_why| {},
        );
        let Ok(slot) = slot else {
            contract.shutdown();
            return (None, None);
        };
        let adapter = crate::jobs::adapter_for(d, p, &checkout);
        let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
        let report = runner.run(spec, &contract);
        drop(slot);
        contract.shutdown();
        if let Some(u) = &report.usage {
            crate::usage::record_snapshot(d, &p.account, u);
        }
        let refused = report.hold().cloned();
        (Some(report), refused)
    });
    let Some(report) = report else {
        remove_checkout(&project, Some(&checkout));
        return;
    };
    remove_checkout(&project, Some(&checkout));
    if let Some(said) = crate::agentbin::could_not_start(&report.end) {
        crate::agentbin::launch_failed(d, pid, said);
        return;
    }
    let facts_json = gathered.to_json();
    let base = json!({"kind": "cause", "cause_key": key, "project": project.id,
                      "tasks": [f.task], "ran_on": ran_on, "trigger": trigger.text(),
                      "slowdown": {"finding": f.id, "series": gathered.series,
                                   "key": gathered.key, "start": gathered.start, "also": []}});
    let StepEnd::Accepted { submission, .. } = report.end else {
        tracing::info!(key, "the slowdown investigation ended without a verdict");
        // Counted all the same, so a session that never answers cannot start again at once.
        if let Ok(id) =
            d.store
                .add_diagnosis(f.task, "none", &base.to_string(), "none", now_ms(), f.at)
        {
            save_json(&diagnosis_dir(d, id), "facts.json", &facts_json);
        }
        return;
    };
    let mut a = submission;
    if let (Some(o), Some(b)) = (a.as_object_mut(), base.as_object()) {
        for (k, v) in b {
            o.insert(k.clone(), v.clone());
        }
        o.insert(
            "facts".into(),
            json!(facts.chars().take(30_000).collect::<String>()),
        );
    }
    // Storing the card and ending the live mark are one step under the gate, so a finding
    // either joins the session (and is put on the card here) or finds the card.
    let _gate = lock(&GATE);
    let joined: Vec<u64> = lock(&LIVE)
        .iter()
        .find(|l| l.scope == guard.scope && l.key == guard.key)
        .map(|l| l.findings.clone())
        .unwrap_or_default();
    if let Some(s) = a["slowdown"].as_object_mut() {
        let also: Vec<Value> = joined
            .iter()
            .filter(|i| **i != f.id)
            .map(|i| json!(i))
            .collect();
        s.insert("also".into(), Value::Array(also));
    }
    record_slowdown(d, f, a, &facts_json);
    guard.release();
    lock(&LIVE).retain(|l| !(l.scope == guard.scope && l.key == guard.key));
}

/// Store a submitted slowdown card as a pending diagnosis of the finding's proposal task, and
/// keep `facts.json` and `answer.json` of it. Nothing is applied: the owner chooses.
pub fn record_slowdown(
    d: &Arc<Daemon>,
    f: &mason_store::FindingRow,
    mut a: Value,
    facts: &Value,
) -> Option<u64> {
    let (verdict, _) = crate::diagnose::recommended(&a);
    // Findings that joined while the session ran are on the card already; keep any that came
    // in between by reading nothing: the card's own list is the source.
    let now = now_ms();
    let card_args = a.clone();
    let task = f.task;
    // The files are written inside the row's write, so no reader finds the pending card
    // before `facts.json` and `answer.json` are whole.
    let diagnoses = d.cfg.data_dir.join("diagnoses");
    let facts = facts.clone();
    // The row keeps the facts text, which the card's page shows; `answer.json` leaves it to
    // `facts.json`.
    let args = a.to_string();
    if let Some(o) = a.as_object_mut() {
        o.remove("facts");
    }
    let id = d
        .store
        .add_diagnosis_with_card(task, &verdict, &args, "pending", (now, f.at), move |id| {
            let dir = diagnoses.join(id.to_string());
            save_json(&dir, "facts.json", &facts);
            save_json(&dir, "answer.json", &a);
            crate::diagnose::build_card(id, task, &card_args).map(|c| c.to_string())
        })
        .ok()?;
    d.poke();
    Some(id)
}

/// Whether a failure starts a cause diagnosis: a landing failure that is not outside, and an
/// outside failure that came a second time with the same signature (`repeated`). A one-off
/// outside failure (a lost host, a fetch timeout, a job that never got a runner) is only retried.
pub fn trigger_for(state: State, class: FailClass, repeated: bool) -> Option<Trigger> {
    if class == FailClass::Outside {
        // A first outside failure (a job that never got a runner) is the retry loop's.
        repeated.then_some(Trigger::Repeat)
    } else if state == State::Landing {
        Some(Trigger::Landing)
    } else {
        None
    }
}

/// The project and batch a `ci-stuck` alert key names (`landing:<project>:ci-stuck:b<batch>`).
pub fn parse_stuck_key(key: &str) -> Option<(u64, u64)> {
    let (head, batch) = key.rsplit_once(":ci-stuck:b")?;
    let pid = head.strip_prefix("landing:")?.parse().ok()?;
    Some((pid, batch.parse().ok()?))
}

/// A step of a task failed: a landing failure that is not outside starts a cause diagnosis, and so does
/// a second outside failure with the same signature. Anything else is left to the retry loop and
/// to #1044.
pub fn on_step_failed(d: &Arc<Daemon>, task: TaskId, run: StepRunId, state: State) {
    let found = {
        let Ok(w) = d.world() else { return };
        let Some(t) = w.tasks.get(&task) else { return };
        if t.state != State::Failed {
            return;
        }
        let Some(p) = d.project(t.project) else {
            return;
        };
        if !p.diagnose {
            return;
        }
        let failure = t.failure.clone().unwrap_or_default();
        let class = t
            .failure_class
            .unwrap_or_else(|| FailClass::classify(state, &failure));
        let sig = crate::health::signature(&failure);
        let Some(trigger) = trigger_for(state, class, repeats(d, task.0, &sig)) else {
            return;
        };
        (key_for_failure(&p.id, &failure), t.project, trigger)
    };
    let (key, pid, trigger) = found;
    if let Err(why) = start_cause(d, key, pid, vec![task.0], run, trigger) {
        tracing::debug!(task = task.0, "no cause diagnosis: {why}");
    }
}

/// Whether the daemon already retried this task for a failure with this signature, inside the
/// auto-retry window.
fn repeats(d: &Daemon, task: u64, sig: &str) -> bool {
    let since = now_ms().saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    d.store
        .auto_retry_reasons_since(task, since)
        .unwrap_or_default()
        .iter()
        .any(|r| crate::health::signature(r) == sig)
}

/// One pass (the auto-retry loop calls it): start a diagnosis for a batch whose CI is stuck and
/// for a burst of failures, and keep the tasks told to wait for another.
pub fn pass(d: &Arc<Daemon>) {
    pass_waits(d);
    // Every red problem of a project that nobody is on (task 3292).
    crate::diagproblem::pass(d);
    // A machine problem of a suite whose cause is gone releases its holds (decision 4648).
    crate::suiteproblem::pass(d);
    let Ok(w) = d.world() else { return };
    // A batch whose CI has not changed: the `ci-stuck` alert of landing.
    for (key, _kind, text) in d.landing.attention() {
        let Some((pid, batch)) = parse_stuck_key(&key) else {
            continue;
        };
        let pid = ProjectId(pid);
        let Some(p) = d.project(pid) else { continue };
        if !p.diagnose {
            continue;
        }
        let members: Vec<u64> = d
            .store
            .batches(Some(&p.id), 60)
            .unwrap_or_default()
            .into_iter()
            .find(|b| b.id == batch)
            .map(|b| {
                b.tasks
                    .split(',')
                    .filter_map(|x| x.trim().parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        let waiting: Vec<u64> = members
            .into_iter()
            .filter(|t| {
                w.tasks
                    .get(&TaskId(*t))
                    .is_some_and(|t| t.state == State::Landing)
            })
            .collect();
        if waiting.is_empty() {
            continue;
        }
        let _ = text;
        let run = StepRunId(crate::http::latest_run(&w, TaskId(waiting[0])));
        let _ = start_cause(
            d,
            key_for_batch(&p.id, batch),
            pid,
            waiting,
            run,
            Trigger::Stuck { batch },
        );
    }
    // A burst of failures outside the code: once for the group.
    for b in crate::autoretry::current_bursts(d, &w) {
        let Some(first) = b.tasks.first().and_then(|t| w.tasks.get(&TaskId(*t))) else {
            continue;
        };
        let pid = first.project;
        let Some(p) = d.project(pid) else { continue };
        if !p.diagnose {
            continue;
        }
        let tasks: Vec<u64> = b
            .tasks
            .iter()
            .copied()
            .filter(|t| w.tasks.get(&TaskId(*t)).is_some_and(|t| t.project == pid))
            .collect();
        let run = StepRunId(crate::http::latest_run(&w, TaskId(tasks[0])));
        let _ = start_cause(
            d,
            key_for_burst(&p.id, &b.reason),
            pid,
            tasks,
            run,
            Trigger::Burst {
                reason: b.reason.clone(),
            },
        );
    }
}

/// Tasks told to wait for another task (`wait_for`): retried when it lands, released when it is
/// canceled, forgotten when they have moved on.
pub fn pass_waits(d: &Arc<Daemon>) {
    crate::deferred::pass(d);
    crate::diagnose::refresh_pending_cards(d);
    let Ok(w) = d.world() else { return };
    for (task, blocker, then) in d.store.diagnosis_waits().unwrap_or_default() {
        let Some(t) = w.tasks.get(&TaskId(task)) else {
            let _ = d.store.clear_diagnosis_wait(task);
            continue;
        };
        if t.state != State::Failed {
            let _ = d.store.clear_diagnosis_wait(task);
            continue;
        }
        match w.tasks.get(&TaskId(blocker)).map(|b| b.state) {
            Some(State::Landed) => {
                let _ = d.store.clear_diagnosis_wait(task);
                retry_after_wait(d, &w, task, blocker, then.as_deref(), None);
            }
            // The task it waits for will not land by itself: the wait ends, and recovery decides.
            Some(State::Canceled | State::Failed)
                if cancelled_fix_outcome(d, &w, task, blocker) != WaitEnd::Recover =>
            {
                let _ = d.store.clear_diagnosis_wait(task);
                match cancelled_fix_outcome(d, &w, task, blocker) {
                    WaitEnd::MoveTo(fix) => {
                        let _ = d.store.add_diagnosis_wait(
                            task,
                            fix,
                            0,
                            crate::daemon::now_ms(),
                            then.as_deref(),
                        );
                        tracing::info!(
                            task,
                            blocker,
                            fix,
                            "the fix it waited for was cancelled; the ledger names another open fix: it waits for that"
                        );
                    }
                    _ => {
                        let msg = format!(
                            "the fix it waited for (#{blocker}) was cancelled; the tests are green at the base"
                        );
                        retry_after_wait(d, &w, task, blocker, then.as_deref(), Some(msg));
                    }
                }
            }
            // The task it waits for will not land by itself: the wait ends, and recovery decides.
            Some(State::Canceled | State::Deferred | State::Failed) | None => {
                let _ = d.store.clear_diagnosis_wait(task);
                tracing::info!(
                    task,
                    blocker,
                    "the task it waited for will not land; the wait ends"
                );
                crate::recovery::on_stuck(d, TaskId(task), crate::recovery::Cause::GaveUp);
            }
            _ => {}
        }
    }
}

/// What a wait on a cancelled or failed fix task turns into.
#[derive(Debug, PartialEq, Eq)]
enum WaitEnd {
    /// The red tests are no longer held by the known-red ledger: retry.
    Retry,
    /// The ledger names another open fix task for them: wait for that one.
    MoveTo(u64),
    /// Still red with no open fix, or unknown: recovery decides.
    Recover,
}

fn cancelled_fix_outcome(
    d: &Arc<Daemon>,
    w: &mason_engine::World,
    task: u64,
    blocker: u64,
) -> WaitEnd {
    let Some(t) = w.tasks.get(&TaskId(task)) else {
        return WaitEnd::Recover;
    };
    let tests = crate::repay::failing_tests(t.failure.as_deref().unwrap_or(""));
    if tests.is_empty() {
        return WaitEnd::Recover;
    }
    let Some(project) = d.project(t.project).map(|p| p.id.clone()) else {
        return WaitEnd::Recover;
    };
    let Ok(rows) = d.store.ledger() else {
        return WaitEnd::Recover;
    };
    let now = crate::daemon::now_ms();
    let mut moved = None;
    for test in &tests {
        let held: Vec<_> = rows
            .iter()
            .filter(|r| {
                r.test == *test
                    && r.expires_at > now
                    && (r.project.is_empty() || r.project == project)
            })
            .collect();
        if held.is_empty() {
            continue;
        }
        let fix = held
            .iter()
            .filter(|r| r.source != "owner" && r.source != "flaky")
            .filter_map(|r| r.fix_task)
            .find(|n| {
                *n != task
                    && *n != blocker
                    && w.tasks.get(&TaskId(*n)).is_some_and(|x| {
                        !matches!(x.state, State::Landed | State::Canceled | State::Failed)
                    })
            });
        match fix {
            Some(n) => {
                moved.get_or_insert(n);
            }
            None => return WaitEnd::Recover,
        }
    }
    moved.map_or(WaitEnd::Retry, WaitEnd::MoveTo)
}

/// Retry a waiting task as its `then` says; a refused retry goes to recovery.
fn retry_after_wait(
    d: &Arc<Daemon>,
    w: &mason_engine::World,
    task: u64,
    blocker: u64,
    then: Option<&str>,
    message: Option<String>,
) {
    let latest = crate::http::latest_run(w, TaskId(task));
    let then: Value = then
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or(Value::Null);
    let to = match then["action"].as_str() {
        Some("explore") => w
            .tasks
            .get(&TaskId(task))
            .and_then(|t| crate::jobs::first_step_in(d, t, State::Exploring)),
        Some("retry") => then["step"].as_str().map(String::from),
        _ => None,
    };
    // The stored note is the owner's when the owner's answer set the wait; a message made here
    // is not.
    let decided = message.is_none() && then["owner"] == true;
    let message = message.or_else(|| {
        then["note"]
            .as_str()
            .or(then["reason"].as_str())
            .map(String::from)
    });
    let ask = crate::http::RetryAsk {
        to,
        message,
        seen: Some(latest),
        forget_red: true,
        auto: false,
        decided,
        ..Default::default()
    };
    match crate::http::retry_task(d, task, ask) {
        Ok((_, step)) => {
            tracing::info!(task, blocker, %step, "retried: the task it waited for is settled")
        }
        Err(_) => {
            tracing::info!(task, blocker, "the wait ended; the retry was refused");
            // Nobody else will look at it now: recovery decides.
            crate::recovery::on_stuck(d, TaskId(task), crate::recovery::Cause::GaveUp);
        }
    }
}

// ---- the session ----------------------------------------------------------------------------

fn run_cause(
    d: &Arc<Daemon>,
    key: &str,
    pid: ProjectId,
    run: StepRunId,
    trigger: Trigger,
    guard: &LiveGuard,
) {
    use mason_adapter_api::contract::{ContractHandle, NoChecks};
    use mason_adapter_api::StepKind;
    use mason_adapters::runner::{RunnerConfig, StepEnd, StepRunner};
    let tasks = guard.tasks();
    let Some(&primary) = tasks.first() else {
        return;
    };
    let Ok(c) = crate::jobs::ctx(d, TaskId(primary), run) else {
        return;
    };
    let so_far = d
        .store
        .diagnoses(Some(primary))
        .map_or(crate::diagnose::MAX_PER_TASK, |v| v.len());
    let batch = match &trigger {
        Trigger::Stuck { batch } => Some(*batch),
        _ => None,
    };
    let gathered = with_source(d, pid, |src| gather(d, pid, &tasks, batch, src));
    let facts = render(&gathered);
    let steps: Vec<String> = crate::jobs::task_step_names(d, TaskId(primary));
    let text = prompt(key, &trigger, &tasks, &facts, &steps);
    // A single task is looked at in its own worktree; several, in a read-only checkout at the base.
    let single_wt = (tasks.len() == 1 && c.wt.exists()).then(|| c.wt.clone());
    let checkout = single_wt
        .is_none()
        .then(|| make_checkout(d, primary, &c.project));
    let wt = single_wt
        .clone()
        .or(checkout.clone())
        .unwrap_or_else(|| c.wt.clone());
    // The account (task 4593): the task's recorded one while it accepts.
    let on = crate::sidepick::pick(d, &c.project, true);
    let (agent, eff) = crate::jobs::session_agent_for(d, &on);
    let (_, ran_on) = crate::diagnose::session_spec(&text, &wt, &on, &eff, agent.provider);
    guard.ran_on(&ran_on);
    let rec = crate::diagview::Recorder::begin(d, primary, "cause", key, &ran_on);
    // The quote must be in what the agent was given or can read: the facts of the prompt, the
    // tasks' text and whole logs.
    let materials = {
        let mut m = vec![("the facts it was given".to_string(), facts.clone())];
        for t in &tasks {
            let dir = d.cfg.task_dir(*t);
            m.push((
                format!("task #{t}'s logs"),
                crate::diagnose::log_tails(&dir, 20, 200_000),
            ));
            if let Some(task) = d
                .world()
                .ok()
                .and_then(|w| w.tasks.get(&TaskId(*t)).cloned())
            {
                m.push((
                    format!("task #{t}'s text and failure"),
                    format!(
                        "{}\n{}\n{}",
                        task.title,
                        task.body,
                        task.failure.unwrap_or_default()
                    ),
                ));
            }
        }
        m
    };
    // One session of the cause; run again (`n` 1) when an active challenge refuted the first
    // answer. `None`: it could not be started.
    let session = |text: &str, n: u32| -> Option<StepEnd> {
        crate::sidepick::run(d, &c.project, true, primary, |p, moved| {
            let materials = materials.clone();
            let validator: mason_adapter_api::contract::Validator =
                Box::new(move |tool, args| match (tool, args["quote"].as_str()) {
                    ("submit_diagnosis", Some(q)) => {
                        mason_adapter_api::contract::check_quote(q, &materials)
                            .map_err(|why| vec![format!("quote: {why}")])
                    }
                    _ => Ok(()),
                });
            let contract = ContractHandle::with_validator(
                StepKind::Diagnose,
                Box::new(NoChecks),
                Some(validator),
            );
            contract.set_card_tasks(tasks.clone());
            crate::statetools::attach(&contract, d);
            let again = if n == 0 {
                String::new()
            } else {
                format!("b{n}")
            };
            let sock = format!("t{primary}r{}cause{so_far}{again}{moved}", run.0);
            if contract
                .serve_session(d, &d.cfg.sockets_dir().join(format!("{sock}.sock")))
                .is_err()
            {
                return (None, None);
            }
            // A spec of its own each time: a spec carries its session's acceptance flag.
            let (agent, eff) = crate::jobs::session_agent_for(d, p);
            let (mut spec, _) = crate::diagnose::session_spec(text, &wt, p, &eff, agent.provider);
            spec.model = crate::sidepick::account_model(d, &p.account).or(spec.model);
            spec.env = p.agent_env.clone();
            spec.env.retain(|(k, _)| k != "MASON_TASK");
            spec.env.push(("MASON_TASK".into(), primary.to_string()));
            spec.tool_timeout = std::time::Duration::from_secs(120);
            spec.deadline = Some(std::time::Duration::from_secs(SESSION_DEADLINE_S));
            spec.run_key = Some(sock);
            spec.on_agent_event = Some(rec.hook());
            if n > 0 {
                rec.push(
                    "status",
                    "a second answer was asked for after the challenge",
                );
            }
            let Ok(slot) = crate::jobs::acquire_llm_on(&c, &p.account) else {
                contract.shutdown();
                return (None, None);
            };
            let adapter = crate::jobs::adapter_for(d, p, &wt);
            let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
            let report = runner.run(spec, &contract);
            drop(slot);
            contract.shutdown();
            let refused = report.hold().cloned();
            (Some(report.end), refused)
        })
    };
    let Some(end) = session(&text, 0) else {
        remove_checkout(&c.project, checkout.as_deref());
        return;
    };
    let sees = same_names(&gathered);
    // Never started: no row, so the budget is not spent (s1287).
    if let Some(said) = crate::agentbin::could_not_start(&end) {
        remove_checkout(&c.project, checkout.as_deref());
        crate::agentbin::launch_failed(d, c.project_id, said);
        return;
    }
    let StepEnd::Accepted { submission, .. } = end else {
        remove_checkout(&c.project, checkout.as_deref());
        let tasks = guard.tasks();
        tracing::info!(key, "the cause diagnosis ended without a verdict");
        // Counted all the same; the automatic retries go when `guard` drops.
        let failed_at = failed_at(d, primary).unwrap_or(0);
        let args = json!({"kind": "cause", "cause_key": key, "project": c.project.id,
                          "tasks": tasks, "ran_on": ran_on});
        let _ = d.store.add_diagnosis(
            primary,
            "none",
            &args.to_string(),
            "none",
            now_ms(),
            failed_at,
        );
        return;
    };
    let finish = |mut a: Value| -> Value {
        if let Some(o) = a.as_object_mut() {
            o.insert("kind".into(), json!("cause"));
            o.insert("cause_key".into(), json!(key));
            o.insert("project".into(), json!(c.project.id));
            o.insert("tasks".into(), json!(guard.tasks()));
            o.insert("ran_on".into(), json!(ran_on));
            o.insert("trigger".into(), json!(trigger.text()));
            o.insert("same_on_base".into(), json!(sees));
            o.insert(
                "facts".into(),
                json!(facts.chars().take(30_000).collect::<String>()),
            );
        }
        a
    };
    let mut a = finish(submission);
    // The challenger (task 2272).
    let mode = c.project.challenge_mode();
    let budget = crate::challenge::budget(d, &c.project.id, now_ms());
    if let Err(why) = &budget {
        if mode != crate::challenge::Mode::Off {
            tracing::info!(key, "no challenge of the cause card: {why}");
        }
    }
    match mode {
        crate::challenge::Mode::Active if budget.is_ok() => {
            // The tasks stay held while the challenge and a second answer run.
            guard.extend();
            let ch = crate::challenge::run(
                d,
                &c.project,
                &wt,
                Some(TaskId(primary)),
                &format!("cause{primary}"),
                &crate::challenge::prompt("a cause several tasks may share", &facts, &a),
            );
            let mut first = None;
            if crate::challenge::next(mode, &ch, false) == crate::challenge::Next::Reask {
                guard.extend();
                let again = format!("{text}\n\n{}", crate::challenge::reask_block(&ch));
                first = Some(a.clone());
                match session(&again, 1) {
                    Some(StepEnd::Accepted { submission, .. }) => a = finish(submission),
                    _ => tracing::info!(
                        key,
                        "the re-asked cause session gave no answer; the first is posted"
                    ),
                }
            }
            crate::challenge::attach(&mut a, &ch, mode, first.as_ref(), now_ms());
            remove_checkout(&c.project, checkout.as_deref());
            record_cause(d, TaskId(primary), a);
        }
        crate::challenge::Mode::Shadow if budget.is_ok() => {
            // Posted as it would be, then challenged on its own thread with its own checkout, so
            // nothing about the card, its holds or its timing changes.
            remove_checkout(&c.project, checkout.as_deref());
            let challenged = a.clone();
            let Some(id) = record_cause(d, TaskId(primary), a) else {
                return;
            };
            shadow_challenge(d, &c.project, primary, single_wt, facts, challenged, id);
        }
        _ => {
            remove_checkout(&c.project, checkout.as_deref());
            record_cause(d, TaskId(primary), a);
        }
    }
}

/// Challenge a posted cause card in shadow mode and store the challenge on its row.
fn shadow_challenge(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    primary: u64,
    wt: Option<std::path::PathBuf>,
    facts: String,
    a: Value,
    id: u64,
) {
    let (d, p) = (d.clone(), p.clone());
    let _ = std::thread::Builder::new()
        .name(format!("challenge-cause-{primary}"))
        .spawn(move || {
            let own = wt.is_none().then(|| make_checkout(&d, primary, &p));
            let dir = wt.or(own.clone()).unwrap_or_else(|| p.path.clone());
            let ch = crate::challenge::run(
                &d,
                &p,
                &dir,
                Some(TaskId(primary)),
                &format!("cause{primary}"),
                &crate::challenge::prompt("a cause several tasks may share", &facts, &a),
            );
            remove_checkout(&p, own.as_deref());
            crate::challenge::store_on_row(&d, id, &ch, crate::challenge::Mode::Shadow);
            d.poke();
        });
}

fn same_names(g: &Gathered) -> Vec<String> {
    g.ci.as_ref()
        .map(|c| c.same_on_base.clone())
        .unwrap_or_default()
}

/// A detached worktree at the project's base, for a session with no task worktree to read: one
/// about several tasks, or about a task that failed before its worktree was made.
pub(crate) fn make_checkout(
    d: &Daemon,
    task: u64,
    p: &crate::config::ProjectCfg,
) -> std::path::PathBuf {
    let dir = d
        .cfg
        .data_dir
        .join("diag")
        .join(format!("{}-{task}-{}", p.id, now_ms()));
    let _ = std::fs::create_dir_all(dir.parent().unwrap_or(&dir));
    let ok = mason_landing::git::ok(
        &p.path,
        &[
            "worktree",
            "add",
            "--detach",
            &dir.to_string_lossy(),
            &p.base_ref(),
        ],
    );
    if ok {
        dir
    } else {
        p.path.clone()
    }
}

pub(crate) fn remove_checkout(p: &crate::config::ProjectCfg, dir: Option<&std::path::Path>) {
    let Some(dir) = dir else { return };
    if dir == p.path {
        return;
    }
    let _ = mason_landing::git::run(
        &p.path,
        &["worktree", "remove", "--force", &dir.to_string_lossy()],
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Store a submitted cause diagnosis (`a` has `kind`, `cause_key` and `tasks`) and apply its
/// recommended option or leave the card pending. Only a lone `retry` is applied by itself.
pub fn record_cause(d: &Arc<Daemon>, primary: TaskId, mut a: Value) -> Option<u64> {
    let (verdict, rec_args) = crate::diagnose::recommended(&a);
    let now = now_ms();
    let tasks: Vec<u64> = a["tasks"]
        .as_array()
        .map(|l| l.iter().filter_map(Value::as_u64).collect())
        .filter(|l: &Vec<u64>| !l.is_empty())
        .unwrap_or_else(|| vec![primary.0]);
    // Land now would be refused on the card for a task whose own suite is red and not red on the
    // base: say so on the card, so the owner does not pick it.
    let same: Vec<String> = a["same_on_base"]
        .as_array()
        .map(|l| {
            l.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let mut refused = vec![];
    for t in land_now_targets(&a, &tasks) {
        if let Err(e) = land_now_check(d, t, &same) {
            refused.push(format!("#{t}: {e}"));
        }
    }
    if !refused.is_empty() {
        let mut lines = a["evidence_lines"].as_array().cloned().unwrap_or_default();
        lines.push(json!(refused.join("; ")));
        a["evidence_lines"] = json!(lines);
    }
    // A red base: the fix is filed and the task waits for it without asking; `land_now` stays
    // the owner's, as a card of its own (task 1713, behind `[recovery] second_stage`).
    // An answer an active challenge refuted goes to the owner as it is (task 2272).
    let challenged = crate::challenge::keeps_for_owner(&a);
    let plan = if d.cfg.second_stage && !challenged {
        crate::diagnose::red_base_plan(&a)
    } else {
        crate::diagnose::RedBase::No
    };
    let mut split_safe: Option<Vec<Value>> = None;
    if let crate::diagnose::RedBase::Split { safe, card } = &plan {
        split_safe = Some(safe.clone());
        let mut lines = card["evidence_lines"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        lines.push(json!(
            "the fix was filed and this task waits for it; only landing now is left to you"
        ));
        a = card.clone();
        a["evidence_lines"] = json!(lines);
    }
    let Ok(w) = d.world() else { return None };
    let t = w.tasks.get(&primary)?;
    let failed_at = t.state_entered_at.0;
    let signature = crate::health::signature(t.failure.as_deref().unwrap_or(""));
    let recent = d
        .store
        .diagnoses(Some(primary.0))
        .unwrap_or_default()
        .iter()
        .any(|r| {
            r.status == "applied"
                && now.saturating_sub(r.decided_ms) < crate::diagnose::AUTO_WINDOW_MS
        });
    let action = crate::diagnose::decide(crate::diagnose::Facts {
        is_self: d.project(t.project).is_some_and(|p| p.self_cfg.is_some()),
        class: t.failure_class.unwrap_or(FailClass::Code),
        verdict: &verdict,
        no_code_change: rec_args["no_code_change"].as_bool().unwrap_or(false),
        applied_recently: recent,
        auto_retry_pending: crate::autoretry::pending(d, t),
        // An option the owner acts on is never applied by itself (task 2511), nor one that
        // leaves a task of the card out: that task would lose its card with nothing done.
        card_only: challenged
            || crate::diagnose::recommended_who(&a).owner_acts()
            || !tasks.iter().all(|t| recommended_covers(&a, *t)),
        // A cause speaks for several tasks: a repair of one branch is for the task's own session.
        repaired_before: true,
        red_base_safe: plan == crate::diagnose::RedBase::Whole,
        signature_retried: crate::diagnose::retried_signature(
            &d.store.diagnoses(Some(primary.0)).unwrap_or_default(),
            &signature,
        ),
    });
    drop(w);
    a["signature"] = json!(signature);
    // A card is handed to triage before the pipeline may take it (decision 4803).
    let gate = crate::diagnose::decide_gate();
    let status = if action == crate::diagnose::Action::Apply {
        "applied"
    } else {
        "pending"
    };
    let (card_args, card_task) = (a.clone(), primary.0);
    let Ok(id) = d.store.add_diagnosis_with_card(
        primary.0,
        &verdict,
        &a.to_string(),
        status,
        (now, failed_at),
        move |id| crate::diagnose::build_card(id, card_task, &card_args).map(|c| c.to_string()),
    ) else {
        return None;
    };
    // A cause card left for the owner is read by triage first (task 2096).
    if action != crate::diagnose::Action::Apply {
        crate::triage::on_failure_card(d, primary);
    }
    drop(gate);
    if let Some(safe) = split_safe {
        let row = d
            .store
            .diagnoses(Some(primary.0))
            .unwrap_or_default()
            .into_iter()
            .find(|r| r.id == id);
        if let Some(row) = row {
            let args = json!({"actions": safe, "diagnosis": id});
            match apply_all(d, &row, &tasks, "compound", &args, None) {
                Ok(what) => tracing::info!("red base: #{id} applied its safe part: {what}"),
                Err(e) => tracing::warn!("red base: the safe part could not be applied: {e}"),
            }
        }
    }
    if action == crate::diagnose::Action::Apply {
        let _ = d.store.set_diagnosis_status(id, "applied", now);
        let row = d
            .store
            .diagnoses(Some(primary.0))
            .unwrap_or_default()
            .into_iter()
            .find(|r| r.id == id);
        if let Some(row) = row {
            let mut args = rec_args.clone();
            args["diagnosis"] = json!(id);
            match apply_all(d, &row, &tasks, &verdict, &args, None) {
                Ok(what) => tracing::info!("cause diagnosis #{id} applied by itself: {what}"),
                Err(e) => {
                    tracing::warn!("the cause diagnosis could not be applied: {e}");
                    let _ = d.store.set_diagnosis_status(id, "pending", 0);
                }
            }
        }
    }
    d.poke();
    Some(id)
}

/// The tasks of `tasks` an action applies to: those its `tasks` names, or all of them when it
/// names none.
pub fn action_tasks(act: &Value, tasks: &[u64]) -> Vec<u64> {
    match act["tasks"].as_array().filter(|l| !l.is_empty()) {
        Some(named) => tasks
            .iter()
            .copied()
            .filter(|t| named.iter().any(|n| n.as_u64() == Some(*t)))
            .collect(),
        None => tasks.to_vec(),
    }
}

/// The tasks that a `land_now` of any option of the card would apply to.
fn land_now_targets(a: &Value, tasks: &[u64]) -> Vec<u64> {
    let acts: Vec<&Value> = a["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|o| match o["actions"].as_array() {
            Some(l) => l.iter().collect(),
            None => vec![o],
        })
        .filter(|x| x["action"] == "land_now")
        .collect();
    tasks
        .iter()
        .copied()
        .filter(|t| acts.iter().any(|x| action_tasks(x, &[*t]) == [*t]))
        .collect()
}

/// Whether any action of the card's recommended option applies to `task`.
pub(crate) fn recommended_covers(a: &Value, task: u64) -> bool {
    let (verdict, args) = crate::diagnose::recommended(a);
    actions_of(&verdict, &args)
        .iter()
        .any(|x| action_tasks(x, &[task]) == [task])
}

/// The suites that are red for a task by its own failure.
fn own_red(d: &Daemon, task: u64) -> Vec<String> {
    d.world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(task)).and_then(|t| t.failure.clone()))
        .and_then(|f| crate::jobs::red_suite_of(&f))
        .into_iter()
        .collect()
}

/// Whether Land now may be chosen for the task, given the names that are the same on the base.
pub fn land_now_check(d: &Daemon, task: u64, same: &[String]) -> Result<(), String> {
    let mut same = same.to_vec();
    if let Ok(Some(b)) = d.store.base_red(task) {
        same.push(b.suite);
    }
    land_now_ok(&own_red(d, task), &same)
}

// ---- applying -------------------------------------------------------------------------------

/// The action objects of a stored option action: a compound's list, else the action itself.
fn actions_of(verdict: &str, args: &Value) -> Vec<Value> {
    if verdict == "compound" {
        return args["actions"].as_array().cloned().unwrap_or_default();
    }
    let mut a = args.clone();
    a["action"] = json!(verdict);
    vec![a]
}

/// Do what a cause card says. Each action applies to the tasks its `tasks` names, else to every
/// task the card lists; `file_task` and `open_session` happen once. Land now is checked for every
/// task it applies to before anything is done, so a refusal changes nothing. A `file_task` that
/// duplicates an open ticket files nothing: its tasks wait for that ticket, and a later `retry` or
/// `explore` of theirs is held until it lands (task 5016). A task that a later `land_now` lands
/// does not wait.
pub fn apply_all(
    d: &Arc<Daemon>,
    row: &DiagnosisRow,
    tasks: &[u64],
    verdict: &str,
    args: &Value,
    by: Option<crate::attention::Actor>,
) -> Result<String, String> {
    let acts = actions_of(verdict, args);
    if acts.is_empty() {
        return Err("this diagnosis has nothing to apply: decide yourself, or dismiss it".into());
    }
    let a: Value = serde_json::from_str(&row.args).unwrap_or(json!({}));
    let same: Vec<String> = a["same_on_base"]
        .as_array()
        .map(|l| {
            l.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let targets: Vec<Vec<u64>> = acts.iter().map(|x| action_tasks(x, tasks)).collect();
    let name_of = |i: usize| acts[i]["action"].as_str().unwrap_or("none");
    for (i, of) in targets.iter().enumerate() {
        if name_of(i) == "land_now" {
            for t in of {
                land_now_check(d, *t, &same).map_err(|e| format!("#{t}: {e}"))?;
            }
        }
    }
    // The retry after a `wait_for` is stored with the wait, not applied now (#2744): which
    // action of which task is held, and what the task's wait carries.
    let mut skip: Vec<(u64, usize)> = vec![];
    let mut thens: Vec<(u64, Value)> = vec![];
    for t in tasks {
        let mine: Vec<usize> = (0..acts.len())
            .filter(|i| targets[*i].contains(t))
            .collect();
        let list: Vec<Value> = mine.iter().map(|i| acts[*i].clone()).collect();
        if let Some((j, then)) = held_after_wait(&list) {
            skip.push((*t, mine[j]));
            thens.push((*t, then));
        }
    }
    let mut said: Vec<String> = vec![];
    let mut filed: Option<u64> = None;
    for (i, act) in acts.iter().enumerate() {
        let name = name_of(i).to_string();
        let mut act = act.clone();
        act["diagnosis"] = json!(row.id);
        // On a slowdown card `close` is the false alarm: it closes the finding, not a task.
        if name == "close" && a["slowdown"].is_object() {
            said.push(close_slowdown(d, &a, &act).map_err(|why| partial(&said, &acts, i, &why))?);
            continue;
        }
        if targets[i].is_empty() {
            let why = format!("{name} names no task of this card");
            return Err(partial(&said, &acts, i, &why));
        }
        // A wait that names no task waits for the task filed just before it.
        if name == "wait_for" && act["task"].is_null() {
            act["task"] = json!(filed);
        }
        if name == "open_session" {
            let out = crate::diagnose::apply_args_by(d, targets[i][0], &name, &act, by)
                .map_err(|why| partial(&said, &acts, i, &why))?;
            said.push(out);
            continue;
        }
        if name == "file_task" {
            // A fix the same option waits on blocks the waiting task: it is filed as a blocker,
            // not as an ordinary proposal that waits for the owner unseen.
            if acts
                .iter()
                .any(|x| x["action"] == "wait_for" && x["task"].is_null())
            {
                act["blocks_task"] = json!(true);
            }
            let owner = by == Some(crate::attention::Actor::Owner);
            let why = match file_task(d, targets[i][0], &act, owner) {
                Ok(out) => {
                    filed = filed_number(&out);
                    said.push(out);
                    continue;
                }
                Err(why) => why,
            };
            let Some(n) = crate::diagnose::duplicate_in(&why) else {
                return Err(partial(&said, &acts, i, &why));
            };
            filed = Some(n);
            let mut oks = vec![];
            let mut errs = vec![];
            for t in &targets[i] {
                let later = |names: &[&str]| {
                    (i + 1..acts.len())
                        .find(|j| targets[*j].contains(t) && names.contains(&name_of(*j)))
                };
                if later(&["land_now"]).is_some() {
                    oks.push(format!("#{t}: lands now, so it does not wait"));
                    continue;
                }
                let stored = thens.iter().find(|x| x.0 == *t).map(|x| x.1.clone());
                let next = later(&["retry", "explore"]).filter(|_| stored.is_none());
                let mut wait = json!({"task": n, "diagnosis": row.id});
                if let Some(then) = stored.or_else(|| next.map(|j| then_of(&acts[j]))) {
                    wait["then"] = then;
                }
                match wait_for_by(d, *t, &wait, by) {
                    Ok(out) => {
                        oks.push(format!("#{t}: {out}"));
                        skip.extend(next.map(|j| (*t, j)));
                    }
                    Err(e) => errs.push(format!("#{t}: waiting on #{n} failed: {e}")),
                }
            }
            if oks.is_empty() {
                let why = format!("{why}; {}", errs.join("; "));
                return Err(partial(&said, &acts, i, &why));
            }
            said.push(format!(
                "#{n} already covers it; not filed ({})",
                oks.join("; ")
            ));
            if !errs.is_empty() {
                said.push(format!("not done: {}", errs.join("; ")));
            }
            continue;
        }
        let mut oks = vec![];
        let mut errs = vec![];
        for t in &targets[i] {
            if skip.contains(&(*t, i)) {
                continue;
            }
            let mut act = act.clone();
            if name == "wait_for" {
                if let Some((_, then)) = thens.iter().find(|x| x.0 == *t) {
                    act["then"] = then.clone();
                }
            }
            match crate::diagnose::apply_args_by(d, *t, &name, &act, by) {
                Ok(s) => oks.push(format!("#{t}: {s}")),
                Err(e) => errs.push(format!("#{t}: {e}")),
            }
        }
        // Held for every task it applies to: nothing ran, and nothing failed.
        if oks.is_empty() && errs.is_empty() {
            continue;
        }
        if oks.is_empty() {
            return Err(partial(&said, &acts, i, &errs.join("; ")));
        }
        said.push(format!("{name}: {}", oks.join("; ")));
        if !errs.is_empty() {
            said.push(format!("not done: {}", errs.join("; ")));
        }
    }
    Ok(said.join(" | "))
}

/// The refusal when action `i` of a cause card's option failed: what ran and what did not.
fn partial(said: &[String], acts: &[Value], i: usize, why: &str) -> String {
    let names: Vec<String> = acts[i..]
        .iter()
        .map(|x| x["action"].as_str().unwrap_or("none").to_string())
        .collect();
    crate::diagnose::compound_refusal(said, &names, why)
}

/// A slowdown card's `close`: the finding (and the findings that joined the card) is closed with
/// the verdict `false_alarm` and the option's reason, and its proposal is canceled. Nothing else
/// is done; no task failed.
fn close_slowdown(d: &Arc<Daemon>, card: &Value, act: &Value) -> Result<String, String> {
    let s = &card["slowdown"];
    let mut ids: Vec<u64> = s["finding"].as_u64().into_iter().collect();
    ids.extend(
        s["also"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64),
    );
    let reason = s_of(act, "evidence").unwrap_or_else(|| "marked a false alarm".into());
    let reason = reason
        .strip_prefix("false alarm:")
        .map_or(reason.clone(), |r| r.trim().to_string());
    let rows = d.store.findings().map_err(|e| e.to_string())?;
    let mut closed = vec![];
    for id in ids {
        let ok = d
            .store
            .close_finding(id, "false_alarm", &reason, (0.0, 0.0, 0), 0, now_ms())
            .map_err(|e| e.to_string())?;
        if ok {
            closed.push(id);
            // Its proposal has nothing left to propose.
            if let Some(task) = rows.iter().find(|r| r.id == id).map(|r| r.task) {
                let proposed = d
                    .world()
                    .ok()
                    .and_then(|w| {
                        w.tasks
                            .get(&TaskId(task))
                            .map(|t| t.state == State::Proposed)
                    })
                    .unwrap_or(false);
                if proposed {
                    let _ = d.emit(EventKind::Canceled {
                        task: TaskId(task),
                        delete_branch: false,
                    });
                }
            }
        }
    }
    if closed.is_empty() {
        return Err("the finding is closed already".into());
    }
    Ok(format!(
        "closed finding {} as a false alarm: {reason}",
        closed
            .iter()
            .map(|i| format!("#{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

fn s_of(a: &Value, k: &str) -> Option<String> {
    a[k].as_str()
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(String::from)
}

/// The task number in what `file_task` said ("filed #12 in project").
pub fn filed_number(said: &str) -> Option<u64> {
    let rest = said.strip_prefix("filed #")?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// `file_task`: through `proposals::file`, with its dedupe, caps and evidence rule.
/// `owner`: the ticket is the owner's choice on a card, not an agent's filing.
pub fn file_task(d: &Arc<Daemon>, task: u64, a: &Value, owner: bool) -> Result<String, String> {
    let name = s_of(a, "project").ok_or("file_task needs a project")?;
    let pid = d
        .project_id_by_name(&name)
        .ok_or_else(|| format!("no project {name:?}"))?;
    let diag = a["diagnosis"].as_u64();
    let evidence = s_of(a, "evidence").unwrap_or_else(|| {
        // The facts the option cites: the card's own evidence lines.
        diag.and_then(|id| {
            d.store
                .diagnoses(None)
                .ok()?
                .into_iter()
                .find(|r| r.id == id)
        })
        .and_then(|r| serde_json::from_str::<Value>(&r.card).ok())
        .map(|c| {
            c["evidence"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
    });
    let f = crate::proposals::Filing {
        from_task: Some(TaskId(task)),
        project: pid,
        title: s_of(a, "title").unwrap_or_default(),
        body: {
            let body = s_of(a, "body").unwrap_or_default();
            if a["blocks_task"].as_bool().unwrap_or(false) {
                format!("{body}\n\nFailed task #{task} waits for this fix to land.")
            } else {
                body
            }
        },
        evidence,
        blocks_task: a["blocks_task"].as_bool().unwrap_or(false),
        explored: false,
        estimate: None,
        lookback: None,
    };
    let filed = if owner {
        crate::proposals::file_for_owner(d, &f)
    } else {
        crate::proposals::file(d, &f)
    }
    .map_err(|why| format!("the ticket was refused: {why}"))?;
    let said = format!(
        "{}\n{}",
        s_of(a, "title").unwrap_or_default(),
        s_of(a, "body").unwrap_or_default()
    );
    crate::fix_cause::diagnosed(d, diag, task, filed.task.0, &said);
    for blocker in a["after"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
    {
        let _ = d.emit(EventKind::BlockerAdded {
            task: filed.task,
            blocker: TaskId(blocker),
        });
    }
    Ok(format!(
        "filed #{} in {}{}",
        filed.task.0,
        filed.project,
        if filed.proposed { " (proposed)" } else { "" }
    ))
}

/// `land_now`: the owner's Land now with its debt. A failed task is then retried so the mark
/// takes effect.
pub fn land_now(
    d: &Arc<Daemon>,
    task: u64,
    a: &Value,
    by: Option<crate::attention::Actor>,
) -> Result<String, String> {
    let who = d.cfg.owner_names.first().cloned().unwrap_or_default();
    let reason = s_of(a, "reason").unwrap_or_else(|| "chosen on a diagnosis card".into());
    let crate::http::LandOverride { debt, in_batch, .. } =
        crate::http::mark_land_override(d, task, "land-now", &who, &reason).map_err(|(_, e)| e)?;
    let failed = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(task)).map(|t| t.state == State::Failed))
        .unwrap_or(false);
    let mut out = match debt {
        Some(n) => format!("Land now recorded, debt #{n}"),
        None if in_batch => "Land now marked on the running batch".to_string(),
        None => "Land now recorded".to_string(),
    };
    if failed {
        let latest = d
            .world()
            .map(|w| crate::http::latest_run(&w, TaskId(task)))
            .unwrap_or(0);
        crate::http::retry_task(
            d,
            task,
            crate::http::RetryAsk {
                seen: Some(latest),
                forget_red: true,
                auto: false,
                decided: by == Some(crate::attention::Actor::Owner),
                message: Some("Land now was chosen on a diagnosis card.".into()),
                ..Default::default()
            },
        )
        .map_err(|(_, e)| e.0["error"].as_str().unwrap_or("refused").to_string())?;
        out.push_str(", retried from the failed step");
    }
    Ok(out)
}

/// `wait_for`: the task waits behind another open task; its automatic retry is held, and it is
/// retried when that task lands.
pub fn wait_for(d: &Arc<Daemon>, task: u64, a: &Value) -> Result<String, String> {
    wait_for_by(d, task, a, None)
}

/// [`wait_for`] for an answer by `by`. An action marked `queue` first moves a proposed blocker to
/// queued; only the owner's answer does that (task 2725).
pub fn wait_for_by(
    d: &Arc<Daemon>,
    task: u64,
    a: &Value,
    by: Option<crate::attention::Actor>,
) -> Result<String, String> {
    let blocker = a["task"].as_u64().ok_or("wait_for needs a task")?;
    if a["queue"] == true {
        queue_blocker(d, blocker, by)?;
    }
    let w = d.world().map_err(|e| e.to_string())?;
    let me = w.tasks.get(&TaskId(task)).ok_or("no such task")?;
    if me.state != State::Failed {
        return Err("only a failed task can wait for another".into());
    }
    let other = w
        .tasks
        .get(&TaskId(blocker))
        .ok_or_else(|| format!("no task #{blocker}"))?;
    if matches!(other.state, State::Landed | State::Canceled | State::Failed) || blocker == task {
        return Err(format!("#{blocker} is not an open task to wait for"));
    }
    // Nothing moves a proposed or deferred task by itself: waiting for it never ends.
    if matches!(other.state, State::Proposed | State::Deferred) {
        return Err(format!(
            "#{blocker} is {:?}: it waits for the owner, so waiting for it would never end",
            other.state
        ));
    }
    drop(w);
    // Who set the wait goes with its stored action; the daemon writes it, never the diagnosis.
    let then = a["then"].is_object().then(|| {
        let mut then = a["then"].clone();
        then["owner"] = json!(by == Some(crate::attention::Actor::Owner));
        then.to_string()
    });
    d.store
        .add_diagnosis_wait(
            task,
            blocker,
            a["diagnosis"].as_u64().unwrap_or(0),
            now_ms(),
            then.as_deref(),
        )
        .map_err(|e| e.to_string())?;
    d.poke();
    Ok(format!(
        "waits for #{blocker} to land{}",
        then_words(&a["then"])
    ))
}

/// The `retry` or `explore` that an option lists after its `wait_for`: it must not run until the
/// task waited for lands (#2744). Says the index of that action, which the loops skip, and the
/// action itself, which `wait_for` stores. Only the first one after a `wait_for` is held; a
/// `wait_for` after it is not looked for.
pub fn held_after_wait(acts: &[Value]) -> Option<(usize, Value)> {
    let name = |x: &Value| x["action"].as_str().unwrap_or("").to_string();
    let w = acts.iter().position(|x| name(x) == "wait_for")?;
    let i = w
        + 1
        + acts[w + 1..]
            .iter()
            .position(|x| matches!(name(x).as_str(), "retry" | "explore"))?;
    Some((i, then_of(&acts[i])))
}

/// What a wait stores of the `retry` or `explore` it holds.
fn then_of(act: &Value) -> Value {
    let mut then = json!({"action": act["action"].as_str().unwrap_or("")});
    for k in ["step", "note", "reason"] {
        if let Some(v) = act[k].as_str().filter(|v| !v.trim().is_empty()) {
            then[k] = json!(v);
        }
    }
    then
}

/// ", then retries from <step> with the note" for a stored `then` (empty without one).
pub fn then_words(then: &Value) -> String {
    if !then.is_object() {
        return String::new();
    }
    let from = match then["action"].as_str() {
        Some("explore") => "explore".to_string(),
        _ => then["step"]
            .as_str()
            .unwrap_or("the failed step")
            .to_string(),
    };
    let note = then["note"].as_str().or(then["reason"].as_str());
    format!(
        ", then retries from {from}{}",
        if note.is_some() { " with the note" } else { "" }
    )
}

/// Move a proposed task to queued for a `wait_for` that asked for it. Only the owner's answer
/// may; a task of the pipeline itself is approved by the owner's identity elsewhere, never here.
fn queue_blocker(
    d: &Arc<Daemon>,
    blocker: u64,
    by: Option<crate::attention::Actor>,
) -> Result<(), String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let Some(t) = w.tasks.get(&TaskId(blocker)) else {
        return Err(format!("no task #{blocker}"));
    };
    if t.state != State::Proposed {
        // It moved on since the card was written: the wait decides.
        return Ok(());
    }
    if by != Some(crate::attention::Actor::Owner) {
        return Err(format!("queuing #{blocker} needs the owner's answer"));
    }
    if !can_queue(d, t) {
        return Err(format!("#{blocker} cannot be queued from a card"));
    }
    drop(w);
    let dir = d.task_dir(TaskId(blocker));
    let kind = match crate::refine::approval(&dir) {
        crate::refine::Approval::Stale => {
            return Err(format!(
                "the brief on #{blocker} is out of date: approve it by hand"
            ))
        }
        crate::refine::Approval::Refined => {
            crate::refine::write_plan(&dir)?;
            EventKind::ApprovedRefined {
                task: TaskId(blocker),
            }
        }
        crate::refine::Approval::Plain => EventKind::Approved {
            task: TaskId(blocker),
        },
    };
    d.emit(kind).map_err(|e| e.to_string())?;
    Ok(())
}

/// Whether a card may queue the proposed task `t`: not a change to the pipeline itself.
pub fn can_queue(d: &Daemon, t: &Task) -> bool {
    d.project(t.project).is_none_or(|p| p.self_cfg.is_none())
}

/// The numbers a `wait_for` of an option names.
pub fn waits_of(o: &Value) -> Vec<u64> {
    let list: Vec<&Value> = match o["actions"].as_array().filter(|l| !l.is_empty()) {
        Some(l) => l.iter().collect(),
        None => vec![o],
    };
    list.into_iter()
        .filter(|a| a["action"] == "wait_for")
        .filter_map(|a| a["task"].as_u64())
        .collect()
}

/// The `tasks` of the option's waits for `on`; `None` when one of them names none.
fn waited_for(o: &Value, on: &[u64]) -> Option<Value> {
    let waits: Vec<&Value> = match o["actions"].as_array().filter(|l| !l.is_empty()) {
        Some(l) => l.iter().collect(),
        None => vec![o],
    };
    let mut out: Vec<Value> = vec![];
    for w in waits.iter().filter(|a| {
        a["action"] == "wait_for" && a["task"].as_u64().is_some_and(|n| on.contains(&n))
    }) {
        out.extend(w["tasks"].as_array().filter(|l| !l.is_empty())?.clone());
    }
    Some(json!(out))
}

/// An option of a diagnosis card with each `wait_for` made right for its target's state now
/// (task 2725). `None`: the option cannot be offered and is dropped.
/// - landed: the wait goes; an option left without `retry`, `land_now` or `cancel` gets a `retry`
///   from the step it names, or the failed step;
/// - proposed: the wait stays and is marked `queue`, so the owner's answer queues the target
///   first (dropped when `can_queue` says no); deferred: dropped, the owner deferred it;
/// - canceled or failed: the wait goes, the other actions stay (dropped if none is left).
///
/// An action `land_now` stays and stays owner-only.
pub fn fix_waits(
    task: u64,
    o: &Value,
    w: &mason_engine::World,
    can_queue: &dyn Fn(&Task) -> bool,
) -> Option<Value> {
    if waits_of(o).is_empty() {
        return Some(o.clone());
    }
    let flat = o["actions"].as_array().is_none_or(|l| l.is_empty());
    let mut acts: Vec<Value> = if flat {
        vec![o.clone()]
    } else {
        o["actions"].as_array().cloned().unwrap_or_default()
    };
    let (mut landed, mut gone, mut queued): (Vec<u64>, Vec<(u64, &str)>, Vec<u64>) =
        (vec![], vec![], vec![]);
    let mut kept: Vec<Value> = vec![];
    for mut act in acts.drain(..) {
        let Some(n) = act["task"]
            .as_u64()
            .filter(|n| act["action"] == "wait_for" && *n != task)
        else {
            kept.push(act);
            continue;
        };
        match w.tasks.get(&TaskId(n)) {
            Some(t) if t.state == State::Landed => landed.push(n),
            Some(t) if matches!(t.state, State::Canceled | State::Failed) => gone.push((
                n,
                if t.state == State::Canceled {
                    "canceled"
                } else {
                    "failed"
                },
            )),
            // A task that does not exist is for the refusal to say.
            None => kept.push(act),
            Some(t) if t.state == State::Proposed => {
                if !can_queue(t) {
                    tracing::info!(
                        task = n,
                        "a card option waits for a task it cannot queue; dropped"
                    );
                    return None;
                }
                if act["queue"] != true {
                    act["queue"] = json!(true);
                    queued.push(n);
                }
                kept.push(act);
            }
            Some(t) if t.state == State::Deferred => {
                tracing::info!(task = n, "a card option waits for a deferred task; dropped");
                return None;
            }
            Some(_) => kept.push(act),
        }
    }
    if landed.is_empty() && gone.is_empty() && queued.is_empty() {
        return Some(o.clone());
    }
    let mut label = o["label"].as_str().unwrap_or("").trim().to_string();
    let list = |v: &[u64]| {
        v.iter()
            .map(|n| format!("#{n}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out = o.clone();
    let step = kept
        .iter()
        .find_map(|a| a["step"].as_str().map(String::from))
        .or_else(|| o["step"].as_str().map(String::from));
    let mut retried = false;
    if !landed.is_empty() {
        let has_fix = kept
            .iter()
            .any(|a| matches!(a["action"].as_str(), Some("retry" | "land_now" | "cancel")));
        if !has_fix {
            let mut r = json!({
                "action": "retry",
                "note": format!("{} landed; retrying on develop with its fix", list(&landed)),
            });
            if let Some(s) = &step {
                r["step"] = json!(s);
            }
            if let Some(tasks) = waited_for(o, &landed) {
                r["tasks"] = tasks;
            }
            kept.push(r);
            retried = true;
        }
        label = if flat && retried {
            format!(
                "{} has landed: retry from the {} step",
                list(&landed),
                step.as_deref().unwrap_or("failed")
            )
        } else {
            format!("{} has landed, so no wait: {label}", list(&landed))
        };
    }
    for (n, what) in &gone {
        label = format!("{label} (#{n} is {what}, so no wait)");
    }
    if !queued.is_empty() {
        label = format!("Queue {} and wait for it, then: {label}", list(&queued));
    }
    if kept.is_empty() {
        return None;
    }
    if flat {
        let mut one = kept.remove(0);
        // Keep what the option carried besides its action: label, recommendation, owner steps.
        if let (Some(m), Some(src)) = (one.as_object_mut(), o.as_object()) {
            for (k, v) in src {
                if !matches!(k.as_str(), "action" | "task" | "queue") && !m.contains_key(k) {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
        out = one;
    } else {
        out["actions"] = json!(kept);
    }
    out["label"] = json!(label);
    Some(out)
}

/// A submission's options through [`fix_waits`]; a recommendation that was dropped is gone.
/// Returns the submission and whether it changed.
pub fn fix_options(
    task: u64,
    a: &Value,
    w: &mason_engine::World,
    can_queue: &dyn Fn(&Task) -> bool,
) -> (Value, bool) {
    let Some(opts) = a["options"].as_array() else {
        return (a.clone(), false);
    };
    let fixed: Vec<Value> = opts
        .iter()
        .filter_map(|o| fix_waits(task, o, w, can_queue))
        .collect();
    if fixed.is_empty() || fixed == *opts {
        return (a.clone(), false);
    }
    let mut out = a.clone();
    out["options"] = json!(fixed);
    (out, true)
}

/// Where the fresh base worktree of a diagnosis' `open_session` is.
pub fn diag_worktree(d: &Daemon, id: u64) -> std::path::PathBuf {
    d.cfg.data_dir.join("diag-wt").join(format!("diag-{id}"))
}

/// The worktree at the project's base on `claude/diag-<id>`, made once, and its branch. It is
/// never removed here: it may hold work that is not committed or landed.
pub(crate) fn make_diag_worktree(
    d: &Daemon,
    id: u64,
    p: &crate::config::ProjectCfg,
) -> Result<(std::path::PathBuf, String), String> {
    let wt = diag_worktree(d, id);
    let branch = format!("claude/diag-{id}");
    if !wt.exists() {
        let _ = std::fs::create_dir_all(wt.parent().unwrap_or(&wt));
        let dir = wt.to_string_lossy();
        let base = p.base_ref();
        // A branch left by an earlier worktree keeps its commits: check it out again.
        let there = mason_landing::git::ok(
            &p.path,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ],
        );
        let args: &[&str] = if there {
            &["worktree", "add", &dir, &branch]
        } else {
            &["worktree", "add", "-b", &branch, &dir, &base]
        };
        mason_landing::git::run(&p.path, args)
            .map_err(|e| format!("the worktree could not be made: {e}"))?;
    }
    Ok((wt, branch))
}

/// The seed of an `open_session` action and the place it works in. For `where: base` the fresh
/// worktree at the project's base on `claude/diag-<id>` is made first (once).
fn seed_and_place(d: &Arc<Daemon>, task: u64, a: &Value) -> Result<(String, String), String> {
    let id = a["diagnosis"].as_u64().unwrap_or(0);
    let brief = s_of(a, "brief").unwrap_or_default();
    let facts = d
        .store
        .diagnoses(None)
        .ok()
        .and_then(|rows| rows.into_iter().find(|r| r.id == id))
        .and_then(|r| serde_json::from_str::<Value>(&r.args).ok())
        .and_then(|v| v["facts"].as_str().map(String::from))
        .unwrap_or_default();
    let mut seed = format!("Diagnosis #{id}: {brief}");
    let mut place = "the task's worktree".to_string();
    if a["where"].as_str() == Some("base") {
        let p = {
            let w = d.world().map_err(|e| e.to_string())?;
            let t = w.tasks.get(&TaskId(task)).ok_or("no such task")?;
            d.project(t.project).ok_or("no such project")?.clone()
        };
        let (wt, branch) = make_diag_worktree(d, id, &p)?;
        seed.push_str(&format!(
            "\n\nA fresh worktree of the project at its base is at {} on branch {branch}. Nothing is pushed or landed from it by itself.",
            wt.display()
        ));
        place = format!("{} on {branch}", wt.display());
    }
    if !facts.is_empty() {
        seed.push_str(&format!("\n\n{facts}"));
    }
    Ok((seed, place))
}

/// `open_session`: an owner session about the task, seeded with the diagnosis and its facts. In
/// the task's worktree (`task`), or after a fresh worktree of the project at its base on
/// `claude/diag-<id>` has been made for it (`base`). It pushes and lands nothing. When the
/// owner's Instructions dialog has opened that session already (task 2514), it is not opened
/// again.
pub fn open_session(d: &Arc<Daemon>, task: u64, a: &Value) -> Result<String, String> {
    let id = a["diagnosis"].as_u64().unwrap_or(0);
    let base = a["where"].as_str() == Some("base");
    if let Some(s) = crate::ownersteps::help_session(d, TaskId(task), id, None, Some(base)) {
        return Ok(format!("help chat #{} is already open", s.id));
    }
    let who = d.cfg.owner_names.first().cloned().unwrap_or_default();
    let (seed, place) = seed_and_place(d, task, a)?;
    let opened =
        crate::usersession::open_for_task(d, TaskId(task), &who, true).map_err(|e| match e {
            crate::usersession::OpenError::StepRunning => "the task's step is running".to_string(),
            crate::usersession::OpenError::Other(e) => e,
        })?;
    let _ = d
        .store
        .add_owner_message(opened.session.id, "tool", &seed, now_ms());
    d.poke();
    Ok(format!(
        "opened owner session #{} in {place}",
        opened.session.id
    ))
}

/// The help chat of an option that has `open_session` and `owner_steps` (task 2514): the same
/// session `open_session` opens, opened when the owner opens the Instructions dialog, seeded
/// with the brief, the facts and the steps, with write access. Returns the session and whether
/// it was made now.
#[allow(clippy::too_many_arguments)]
pub fn open_help(
    d: &Arc<Daemon>,
    task: TaskId,
    a: &Value,
    diagnosis: u64,
    option: usize,
    hash: &str,
    card: &mason_adapter_api::card::Card,
    cur: &crate::ownersteps::Current,
    who: &str,
) -> Result<(OwnerSessionRow, bool), (u16, String)> {
    let base = a["where"].as_str() == Some("base");
    if let Some(s) = crate::ownersteps::help_session(d, task, diagnosis, Some(option), Some(base)) {
        return Ok((s, false));
    }
    let mut act = a.clone();
    act["diagnosis"] = json!(diagnosis);
    let (seed, _) = seed_and_place(d, task.0, &act).map_err(|e| (500, e))?;
    let prompt =
        crate::ownersteps::help_prompt(&seed, task.0, card, option, cur.version, &cur.steps);
    let write = crate::usersession::Settings {
        access: Some("write".into()),
        ..Default::default()
    };
    let opened = crate::usersession::open_for_task_with(d, task, who, true, &write).map_err(
        |e| match e {
            crate::usersession::OpenError::StepRunning => {
                (409, "the task's step is running".to_string())
            }
            crate::usersession::OpenError::Other(e) => (500, e),
        },
    )?;
    let marker = crate::ownersteps::help_marker(option, hash, diagnosis, base);
    let _ = d.store.add_owner_message(
        opened.session.id,
        "tool",
        &format!("{marker}\n{prompt}"),
        now_ms(),
    );
    crate::attention::intervene(
        d,
        "open_help_session",
        Some(task),
        who,
        &option.to_string(),
        "",
    );
    d.poke();
    let s = d
        .store
        .owner_session(opened.session.id)
        .ok()
        .flatten()
        .ok_or((500, "the session was not stored".to_string()))?;
    Ok((s, true))
}

// ---- reading --------------------------------------------------------------------------------

/// A cause row's one-line notice, or `None` for any other row.
pub fn row_notice(r: &DiagnosisRow) -> Option<String> {
    let a: Value = serde_json::from_str(&r.args).ok()?;
    if a["kind"] != "cause" {
        return None;
    }
    let (_, rec) = crate::diagnose::recommended(&a);
    let label = a["options"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["recommended"].as_bool() == Some(true))
        .and_then(|o| o["label"].as_str())
        .unwrap_or_else(|| rec["label"].as_str().unwrap_or(""));
    Some(notice_line(
        &tasks_of(r),
        a["summary"].as_str().unwrap_or(""),
        label,
    ))
}

/// The alerts for pending cause cards: kind `diagnosis`, text the one line. A card stays while
/// any task it lists is still failed or waiting in landing.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let Ok(w) = d.world() else { return vec![] };
    pending_causes(d)
        .into_iter()
        .filter(|(r, _)| {
            tasks_of(r)
                .iter()
                .any(|t| w.tasks.get(&TaskId(*t)).is_some_and(serves))
        })
        .filter_map(|(r, _)| {
            row_notice(&r)
                .map(|line| (format!("diagnosis:{}", r.id), "diagnosis".to_string(), line))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cause_session_keeps_a_transcript() {
        use crate::diagview::{read_lines, sink, Writer};
        use mason_adapter_api::AgentEvent;
        let dir = tempfile::tempdir().unwrap();
        // The first session of the cause, then the one the challenge asks for: one transcript.
        for (round, said) in [(0, "the CI hung"), (1, "the retry hung too")] {
            let w = std::sync::Arc::new(Mutex::new(Writer::new(dir.path())));
            let hook = sink(w.clone(), std::sync::Arc::new(|_| {}));
            w.lock()
                .unwrap()
                .push("status", &format!("session {round}"));
            hook(&AgentEvent::Text(said.into()));
            hook(&AgentEvent::ToolCall {
                name: "submit_diagnosis".into(),
                summary: String::new(),
            });
        }
        let lines = read_lines(dir.path());
        let got: Vec<(u64, &str, &str)> = lines
            .iter()
            .map(|l| (l.id, l.kind.as_str(), l.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (1, "status", "session 0"),
                (2, "agent", "the CI hung"),
                (3, "tool", "submit_diagnosis"),
                (4, "status", "session 1"),
                (5, "agent", "the retry hung too"),
                (6, "tool", "submit_diagnosis"),
            ]
        );
    }

    fn wtask(id: u64, state: State) -> Task {
        Task {
            id: TaskId(id),
            project: ProjectId(1),
            title: String::new(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            enqueued_at: Timestamp(0),
            state_entered_at: Timestamp(0),
            state,
            activity: Activity::Idle,
            landed: None,
            explored: false,
            blockers: Default::default(),
            needed: Default::default(),
            not_before: None,
            paused: false,
            failures: 0,
            attempts: Default::default(),
            decision: None,
            cancel_keeps_branch: false,
            failure: None,
            failure_class: None,
            failure_cause: None,
            def: String::new(),
            step: String::new(),
            step_attempts: Default::default(),
            route: None,
            explore_returns: 0,
            approved: false,
            approved_text: None,
            force_explore: false,
            refine: None,
            split_into: vec![],
            started_at: None,
            state_log: vec![],
        }
    }

    fn world_with(state: State) -> mason_engine::World {
        let mut w = mason_engine::World::new();
        w.tasks.insert(TaskId(9), wtask(9, state));
        w
    }

    fn fix(o: &Value, state: State) -> Option<Value> {
        fix_waits(1, o, &world_with(state), &|_| true)
    }

    fn compound(label: &str) -> Value {
        json!({"label": label, "recommended": true, "actions": [
            {"action": "wait_for", "task": 9}, {"action": "retry", "step": "test", "note": "n"}]})
    }

    #[test]
    fn a_wait_for_a_landed_task_becomes_a_retry() {
        let o = json!({"label": "wait_for #9", "recommended": true, "action": "wait_for",
                       "task": 9, "step": "test"});
        let f = fix(&o, State::Landed).unwrap();
        assert_eq!(f["action"], "retry");
        assert_eq!(f["step"], "test");
        assert!(f["task"].is_null());
        assert_eq!(f["recommended"], true);
        assert_eq!(f["label"], "#9 has landed: retry from the test step");
        assert!(f["note"].as_str().unwrap().contains("#9 landed"));
        // Applying it again changes nothing.
        assert_eq!(fix(&f, State::Landed).unwrap(), f);
    }

    #[test]
    fn a_landed_wait_in_a_compound_keeps_land_now_and_drops_the_wait() {
        let o = json!({"label": "Wait for #9, then land", "actions": [
            {"action": "wait_for", "task": 9}, {"action": "land_now"}]});
        let f = fix(&o, State::Landed).unwrap();
        let acts = f["actions"].as_array().unwrap();
        assert_eq!(acts.len(), 1);
        assert_eq!(acts[0]["action"], "land_now");
        assert!(f["label"].as_str().unwrap().starts_with("#9 has landed"));
        // A compound with its own retry gets none added.
        let f = fix(&compound("wait, then retry"), State::Landed).unwrap();
        assert_eq!(f["actions"].as_array().unwrap().len(), 1);
        assert_eq!(f["actions"][0]["action"], "retry");
    }

    #[test]
    fn a_wait_for_a_proposed_task_queues_it_first() {
        let f = fix(&compound("Wait for #9"), State::Proposed).unwrap();
        assert_eq!(f["actions"][0]["queue"], true);
        assert!(f["label"]
            .as_str()
            .unwrap()
            .starts_with("Queue #9 and wait for it"));
        assert_eq!(fix(&f, State::Proposed).unwrap(), f);
        // Not from a card that may not queue: the option is dropped.
        assert!(fix_waits(1, &compound("x"), &world_with(State::Proposed), &|_| false).is_none());
        assert!(fix(&compound("x"), State::Deferred).is_none());
    }

    #[test]
    fn a_wait_for_a_canceled_task_is_dropped() {
        let f = fix(&compound("Wait for #9, retry"), State::Canceled).unwrap();
        assert_eq!(f["actions"].as_array().unwrap().len(), 1);
        assert!(f["label"].as_str().unwrap().contains("#9 is canceled"));
        let alone = json!({"label": "wait", "action": "wait_for", "task": 9});
        assert!(fix(&alone, State::Canceled).is_none());
    }

    #[test]
    fn a_wait_for_an_open_task_is_unchanged() {
        for st in [State::Queued, State::Developing] {
            let o = compound("Wait for #9");
            assert_eq!(fix(&o, st).unwrap(), o);
        }
    }

    #[test]
    fn a_cause_is_keyed_by_project_and_signature_or_by_batch() {
        let a = key_for_failure("trd", "landing failed: CI: still not finished after 7200 s");
        let b = key_for_failure("trd", "landing failed: CI: still not finished after 3600 s");
        assert_eq!(a, b);
        assert_ne!(
            a,
            key_for_failure(
                "star",
                "landing failed: CI: still not finished after 7200 s"
            )
        );
        assert_eq!(key_for_batch("trd", 9), "batch:trd:9");
    }

    #[test]
    fn a_slowdown_is_keyed_by_project_series_and_key() {
        assert_eq!(
            key_for_slowdown("mason", "suite_run", "unit@marmot"),
            "slow:mason:suite_run:unit@marmot"
        );
        assert_ne!(
            key_for_slowdown("mason", "step", "test"),
            key_for_slowdown("star", "step", "test")
        );
        assert_ne!(
            key_for_slowdown("mason", "step", "test"),
            key_for_slowdown("mason", "step", "develop")
        );
        let t = Trigger::Slowdown { finding: 12 };
        assert!(t.text().contains("finding #12"), "{}", t.text());
    }

    #[test]
    fn slowdown_sessions_count_in_the_daily_cause_budget() {
        // The same budget as every cause: the fifth in a day is refused.
        assert!(day_budget(CAUSE_PER_DAY - 1).is_ok());
        assert!(day_budget(CAUSE_PER_DAY).is_err());
    }

    #[test]
    fn red_rows_are_the_projects_own_and_the_cap_applies_after_the_filter() {
        let dir = tempfile::tempdir().unwrap();
        let store = mason_store::Store::open(dir.path().join("s.db")).unwrap();
        // Project A owns tasks 1 and 2; project B owns 100..125, all newer.
        store
            .record_persistent_red("unit", "a_red", 1, 1000)
            .unwrap();
        for t in 100..125u64 {
            let name = format!("b_red_{t}");
            store
                .record_persistent_red("exit-scripts", &name, t, 2000 + t)
                .unwrap();
        }
        let wait = |task: u64, suite: &str| mason_store::BaseRedWait {
            task,
            suite: suite.into(),
            kind: "build".into(),
            first_error: "boom".into(),
            base: "abc".into(),
            text: String::new(),
            at_ms: 5,
        };
        store.put_base_red(&wait(2, "unit")).unwrap();
        store.put_base_red(&wait(100, "exit-scripts")).unwrap();
        let a = project_reds(&store, &[1, 2], 0);
        assert_eq!(a.len(), 2, "{a:?}");
        assert!(a.iter().any(|l| l.contains("task #2 waits on `unit`")));
        assert!(a.iter().any(|l| l.contains("unit::a_red (task #1)")));
        assert!(!a.iter().any(|l| l.contains("exit-scripts")), "{a:?}");
        let tasks: Vec<u64> = (100..125).collect();
        let b = project_reds(&store, &tasks, 0);
        assert_eq!(b.len(), 21, "one base_red and the 20-row cap: {b:?}");
        assert!(!b
            .iter()
            .any(|l| l.contains("a_red") || l.contains("`unit`")));
        assert!(project_reds(&store, &[], 0).is_empty());
    }

    #[test]
    fn four_cause_diagnoses_a_day_per_project_and_no_fifth() {
        assert!(day_budget(3).is_ok());
        assert!(day_budget(4).is_err());
    }

    #[test]
    fn a_cause_already_diagnosed_for_this_failure_is_not_diagnosed_again() {
        let rows = vec![("k".to_string(), 100)];
        assert!(covered(&rows, "k", 90));
        assert!(
            !covered(&rows, "k", 110),
            "a newer failure is a new diagnosis"
        );
        assert!(!covered(&rows, "other", 0));
    }

    #[test]
    fn land_now_needs_every_own_suite_green_or_the_same_on_the_base() {
        assert!(land_now_ok(&[], &[]).is_ok());
        assert!(land_now_ok(&["unit".into()], &["unit".into()]).is_ok());
        let e = land_now_ok(&["unit".into(), "e2e".into()], &["unit".into()]).unwrap_err();
        assert!(e.contains("`e2e`") && !e.contains("`unit`"), "{e}");
    }

    #[test]
    fn the_notice_is_the_task_the_cause_in_twelve_words_and_the_recommendation() {
        let s = "The trd windows job hangs in tests/scan.rs on develop too since the last landing change. More text.";
        let line = notice_line(&[1003], s, "File the fix and land now.");
        assert_eq!(
            line,
            "#1003: The trd windows job hangs in tests/scan.rs on develop too since the. Recommended: File the fix and land now."
        );
        assert!(notice_line(&[1003, 1004, 1005], s, "x").starts_with("#1003 and 2 more: "));
        assert_eq!(
            cause_words("a b c d e f g h i j k l m n", 12)
                .split(' ')
                .count(),
            12
        );
    }

    #[test]
    fn a_stuck_alert_key_names_its_project_and_batch() {
        assert_eq!(parse_stuck_key("landing:3:ci-stuck:b17"), Some((3, 17)));
        assert_eq!(parse_stuck_key("landing:3:other:b17"), None);
        // A run with no runner after its re-dispatch is not diagnosed (s1470).
        assert_eq!(parse_stuck_key("landing:3:ci-stuck-outside:b17"), None);
        assert_eq!(parse_stuck_key("ci-stuck:b17"), None);
    }

    #[test]
    fn a_landing_failure_of_any_class_and_a_repeated_outside_failure_are_diagnosed() {
        use FailClass::*;
        assert_eq!(
            trigger_for(State::Landing, Code, false),
            Some(Trigger::Landing)
        );
        assert_eq!(trigger_for(State::Landing, Outside, false), None);
        assert_eq!(
            trigger_for(State::Landing, Outside, true),
            Some(Trigger::Repeat)
        );
        assert_eq!(
            trigger_for(State::Landing, Code, true),
            Some(Trigger::Landing)
        );
        assert_eq!(
            trigger_for(State::Developing, Outside, true),
            Some(Trigger::Repeat)
        );
        // A one-off lost host outside landing is only retried.
        assert_eq!(trigger_for(State::Developing, Outside, false), None);
        assert_eq!(trigger_for(State::Developing, Code, true), None);
    }

    #[test]
    fn an_outside_card_that_files_a_ticket_and_retries_does_not_hold_the_retry() {
        let card = |cause: &str, actions: Value| {
            json!({"kind": "cause", "cause": cause,
                   "options": [{"label": "x", "recommended": true, "actions": actions}]})
        };
        let file_retry = json!([{"action": "file_task", "title": "t"}, {"action": "retry"}]);
        assert!(!holds_retry(&card("environment", file_retry.clone())));
        // The same option on the task's own cause still waits for the owner.
        assert!(holds_retry(&card("code_defect", file_retry)));
        assert!(!holds_retry(&card(
            "code_defect",
            json!([{"action": "retry"}])
        )));
        // An outside card that does not retry holds.
        assert!(holds_retry(&card(
            "environment",
            json!([{"action": "file_task", "title": "t"}, {"action": "wait_for", "task": 3}])
        )));
    }

    fn base(job: &str, run: u64, sha: &str, state: &str) -> BaseFact {
        BaseFact {
            workflow: "v3-gate".into(),
            job: job.into(),
            run,
            sha: sha.into(),
            state: state.into(),
            url: String::new(),
        }
    }

    #[test]
    fn a_job_is_the_same_on_the_base_when_its_newest_base_run_is_red_timed_out_or_unfinished() {
        let runs = vec![
            base("a", 3, "c3", "timed_out"),
            base("a", 2, "c2", "green"),
            base("b", 3, "c3", "green"),
            base("c", 3, "c3", "running"),
            base("d", 3, "c3", "cancelled"),
        ];
        assert!(same_on_base(&runs, "a"));
        assert!(!same_on_base(&runs, "b"));
        assert!(same_on_base(&runs, "c"));
        assert!(!same_on_base(&runs, "d"), "superseded is not the same");
        assert!(!same_on_base(&runs, "missing"));
        assert_eq!(last_green(&runs, "a").as_deref(), Some("c2"));
        assert_eq!(last_green(&runs, "c"), None);
    }

    #[test]
    fn suspects_are_the_merges_of_tasks_named_in_the_log() {
        let log = "aaaaaaaaaaaaaaaa\tMerge branch 'mason/trd/t1000'\nbbbbbbbbbbbbbbbb\tfix typo\ncccccccccccccccc\tMerge branch 'mason/other/t7'";
        let s = suspects(log, "trd");
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].task, Some(1000));
        assert_eq!(s[1].task, None);
        assert_eq!(s[2].task, None);
    }

    #[test]
    fn open_tasks_that_name_the_job_are_pointed_at() {
        let tasks = vec![
            (
                1104,
                "Fix the scan tests".to_string(),
                "trd (windows-2022) hangs".to_string(),
            ),
            (9, "Unrelated".to_string(), "nothing".to_string()),
        ];
        let r = related(&tasks, &["trd (windows-2022)".into(), "x".into()], &[]);
        assert_eq!(r, vec![(1104, "Fix the scan tests".to_string())]);
        assert!(related(&tasks, &["trd (windows-2022)".into()], &[1104]).is_empty());
    }

    #[test]
    fn the_rendered_facts_mark_the_job_the_base_has_too() {
        let g = Gathered {
            batch: Some(7),
            ci: Some(CiFacts {
                ci_ref: "mason/ci/trd-b7-1".into(),
                jobs: vec![JobFact {
                    workflow: "v3-gate".into(),
                    name: "trd (windows-2022)".into(),
                    state: "running".into(),
                    log: "test scan_works ... running".into(),
                    error_lines: false,
                    annotations: String::new(),
                    url: String::new(),
                }],
                same_on_base: vec!["trd (windows-2022)".into()],
                ..Default::default()
            }),
            suspects: vec![Suspect {
                sha: "abc".into(),
                subject: "Merge branch 'mason/trd/t1000'".into(),
                task: Some(1000),
            }],
            ..Default::default()
        };
        let text = render(&g);
        assert!(text.contains("[same on the base]"));
        assert!(text.contains("test scan_works ... running"));
        assert!(text.contains("(task #1000)"));
    }

    /// One red job of one run, with this log.
    struct OneRedJob(String);

    impl Source for OneRedJob {
        fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
            Ok(vec![ActionsRun {
                id: 1,
                workflow: "CI".into(),
                sha: "abc".into(),
                url: String::new(),
                created_ms: 0,
                conclusion: Some("failure".into()),
                event: "push".into(),
            }])
        }
        fn jobs(&self, _: u64) -> Result<Vec<ActionsJob>, String> {
            Ok(vec![ActionsJob {
                id: 2,
                name: "lint".into(),
                conclusion: Some("failure".into()),
                status: "completed".into(),
            }])
        }
        fn log_tail(&self, _: u64) -> Option<String> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn a_job_that_runs_on_after_a_failure_shows_the_failing_step() {
        let later: String = (0..200).map(|i| format!("later step {i} ok\n")).collect();
        let log = format!(
            "##[group]Run scripts/check-spdx.sh\nmissing SPDX line: a.rs\n\
             ##[error]Process completed with exit code 1.\n{later}"
        );
        let ci = gather_ci(&OneRedJob(log), "develop", "develop");
        let job = &ci.jobs[0];
        assert!(job.log.contains("missing SPDX line: a.rs"), "{}", job.log);
        assert!(job.log.contains("##[error]"), "{}", job.log);
        assert!(!job.log.contains("later step"), "{}", job.log);
        assert_eq!(job.log_label(), "error lines from the failed step");

        // With no error line, the end of the log.
        let ci = gather_ci(&OneRedJob(later), "develop", "develop");
        let job = &ci.jobs[0];
        assert!(job.log.ends_with("later step 199 ok"), "{}", job.log);
        assert_eq!(job.log.lines().count(), JOB_LOG_LINES);
        assert_eq!(job.log_label(), "log tail");
    }
}
