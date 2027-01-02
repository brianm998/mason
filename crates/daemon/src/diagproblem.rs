// SPDX-License-Identifier: GPL-3.0-or-later

//! A strong-tier diagnosis for every red problem of a project (task 3292, decision 3133).
//!
//! `diagcause.rs` diagnoses what several tasks share; failed and stuck tasks have their own
//! recovery. A project-level problem (a failed release build, a red base, a develop freeze, a
//! red landing batch) had nobody looking at it. Here one read-only session per problem **key**
//! (`release:<p>:<build>`, `base:<p>:<sig>`, `freeze:<p>:<id>`, `batch:<p>:<id>`; the keys of
//! `mason_core::project_health`) starts on its own ([`pass`]) or when the owner presses Fix
//! ([`start`]), with the facts gathered beforehand ([`gather`]), and ends in a decision card.
//!
//! The card has no task: it is stored on a diagnosis row of task 0 with `args.kind = "problem"`
//! and `args.key`. Its options are actions without code (`wait_for`, `open_session`, `land_now`,
//! `rebuild_release`, `rerun_ci`, `dismiss`, `file_task`) and `fix`, a code change in 1 to 4
//! parts that the owner carries out by one of three routes ([`Route`]): `tasks` (explored tasks
//! in the develop queue), `deep` or `strong` (the same tasks, their develop step started at
//! once in a session of that tier; every later step runs as for any task). [`answer`] applies
//! the owner's pick. The one exception is a red base: its recommended rerun, code fix or dismissal
//! is applied without asking ([`settle`], task 3815, decisions 3510 and 4195; a dismissal only
//! after its failing names pass on the tip, `diagfollow.rs`).
//!
//! The session runs at the `strong` tier of the account's provider ([`crate::tiermap`] resolves
//! it through `builtin_diagnose`), never named here. Automatic starts are capped per project per
//! day ([`PROBLEMS_PER_DAY`], `[diagnose] problems_per_day` in `daemon.toml`), counted apart from
//! `diagcause::CAUSE_PER_DAY`; the owner's Fix passes the cap.

use crate::ci_watch::Source;
use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::StepKind;
use mason_adapters::github::ActionsRun;
use mason_adapters::runner::{RunnerConfig, StepEnd, StepRunner};
use mason_core::*;
use mason_definition::tiers::{Entry, Level, Mapping, Tier};
use mason_store::DiagnosisRow;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// Automatic diagnoses per project per day.
pub const PROBLEMS_PER_DAY: usize = 6;
/// Diagnoses of one red base's cause; after them it is the owner's (task 3816).
pub const PER_KEY: usize = 3;
/// What the card says then.
pub const SPENT: &str = "3 fixes did not clear it";
/// Parts a deep or strong fix runs at the same time.
pub const FIX_PARALLEL: usize = 2;
const DAY_MS: u64 = 86_400_000;
/// The kinds of project problem (the first word of their keys).
pub const KINDS: [&str; 4] = ["release", "base", "freeze", "batch"];

// ---- pure: keys, budget, parts ---------------------------------------------------------------

/// The kind of a project problem key: `release`, `base`, `freeze` or `batch`.
pub fn kind_of(key: &str) -> Option<&'static str> {
    let first = key.split(':').next()?;
    KINDS.iter().copied().find(|k| *k == first)
}

/// The project a problem key names (its second part).
pub fn project_of(key: &str) -> Option<String> {
    key.split(':')
        .nth(1)
        .filter(|p| !p.is_empty())
        .map(String::from)
}

/// The last part of a key: the build, signature, freeze or batch.
pub fn id_of(key: &str) -> String {
    key.splitn(3, ':').nth(2).unwrap_or("").to_string()
}

/// How the owner asked for a code change to be carried out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Tasks,
    Deep,
    Strong,
}

impl Route {
    pub fn parse(s: &str) -> Option<Route> {
        match s {
            "tasks" => Some(Route::Tasks),
            "deep" => Some(Route::Deep),
            "strong" => Some(Route::Strong),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Route::Tasks => "tasks",
            Route::Deep => "deep",
            Route::Strong => "strong",
        }
    }
    /// The tier a fix-now route runs at; `None` for the queue.
    pub fn tier(self) -> Option<Tier> {
        match self {
            Route::Tasks => None,
            Route::Deep => Some(Tier::Deep),
            Route::Strong => Some(Tier::Strong),
        }
    }
}

/// One part of a `fix`: a change that is one task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub title: String,
    pub plan: String,
    pub files: Vec<String>,
    pub tests: Vec<String>,
    /// Indexes of the parts that must land first.
    pub after: Vec<usize>,
}

/// The parts of a `fix` action, refused when the contract's rules do not hold: 1 to 4 parts, and
/// two parts never touch the same file.
pub fn parse_parts(act: &Value) -> Result<Vec<Part>, String> {
    let problems = mason_adapter_api::contract::fix_problems(act);
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let strs = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(String::from))
            .collect()
    };
    Ok(act["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| Part {
            title: p["title"].as_str().unwrap_or_default().trim().to_string(),
            plan: p["plan"].as_str().unwrap_or_default().to_string(),
            files: strs(&p["files"]),
            tests: strs(&p["tests"]),
            after: p["after"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| n.as_u64().map(|n| n as usize))
                .collect(),
        })
        .collect())
}

/// The key a problem row is about, when it is one.
pub fn key_of_row(r: &DiagnosisRow) -> Option<String> {
    let a: Value = serde_json::from_str(&r.args).ok()?;
    (a["kind"] == "problem")
        .then(|| a["key"].as_str().map(String::from))
        .flatten()
}

/// Automatic diagnoses of `project` started in the last day. The owner's Fix is not counted.
pub fn spent_today(rows: &[DiagnosisRow], project: &str, now: u64) -> usize {
    rows.iter()
        .filter(|r| now.saturating_sub(r.at_ms) < DAY_MS)
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok())
        .filter(|a| {
            a["kind"] == "problem"
                && a["project"].as_str() == Some(project)
                && a["owner"].as_bool() != Some(true)
        })
        .count()
}

/// What the earlier diagnoses of a key leave to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Past {
    /// None yet.
    Fresh,
    /// The last one did not do it: another may start.
    Again,
    /// The last one did not do it, and there were [`PER_KEY`].
    Spent,
    /// A diagnosis is running, waits, or stands.
    Held,
}

/// Whether a row's dismissal was proved wrong: its failing names are still red on the tip.
pub(crate) fn refuted(r: &DiagnosisRow) -> bool {
    serde_json::from_str::<Value>(&r.args).is_ok_and(|a| a["refuted"].is_string())
}

/// A key has one diagnosis. A red base's gets another when the last ended with no verdict, or was
/// applied and `unhelped` says its fixes did not clear the red. A key whose first dismissal was
/// refuted gets one more.
pub fn past_of(rows: &[DiagnosisRow], key: &str, unhelped: &dyn Fn(&DiagnosisRow) -> bool) -> Past {
    let mine: Vec<&DiagnosisRow> = rows
        .iter()
        .filter(|r| key_of_row(r).as_deref() == Some(key))
        .collect();
    let Some(last) = mine.iter().max_by_key(|r| r.id) else {
        return Past::Fresh;
    };
    let failed = (refuted(last) && mine.iter().filter(|r| refuted(r)).count() == 1)
        || (kind_of(key) == Some("base")
            && (last.status == "none" || (last.status == "applied" && unhelped(last))));
    match failed {
        false => Past::Held,
        true if mine.len() >= PER_KEY => Past::Spent,
        true => Past::Again,
    }
}

/// Whether the red base `key` has had all the diagnoses it gets.
pub fn is_spent(d: &Daemon, key: &str) -> bool {
    let rows = d.store.diagnoses(Some(0)).unwrap_or_default();
    past_of(&rows, key, &|r| crate::basecause::unhelped(d, r)) == Past::Spent
}

/// Whether a diagnosis of `key` may start. An automatic one needs [`past_of`] to leave one and a
/// day budget left; the owner's Fix passes both.
pub fn may_start(
    rows: &[DiagnosisRow],
    project: &str,
    key: &str,
    now: u64,
    cap: usize,
    owner: bool,
) -> Result<(), String> {
    may_start_after(rows, project, key, now, cap, owner, &|_| false)
}

fn may_start_after(
    rows: &[DiagnosisRow],
    project: &str,
    key: &str,
    now: u64,
    cap: usize,
    owner: bool,
    unhelped: &dyn Fn(&DiagnosisRow) -> bool,
) -> Result<(), String> {
    if owner {
        return Ok(());
    }
    match past_of(rows, key, unhelped) {
        Past::Held => return Err("this problem has been diagnosed already".into()),
        Past::Spent => return Err(SPENT.into()),
        Past::Fresh | Past::Again => {}
    }
    let n = spent_today(rows, project, now);
    if n >= cap {
        return Err(format!(
            "{n} problems of {project} were diagnosed in the last day, the most there are"
        ));
    }
    Ok(())
}

/// A problem as the pass sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cand {
    pub key: String,
    pub kind: String,
    pub fix_state: String,
}

/// The keys of `project` to start a diagnosis for now: a project-level problem nobody is on
/// (`fix_state` none: an open fix task makes it `fixing`) whose key may have a diagnosis
/// ([`past_of`]), as many as the day's budget leaves. A key that changed is a new problem.
pub fn to_start(
    cands: &[Cand],
    rows: &[DiagnosisRow],
    project: &str,
    now: u64,
    cap: usize,
) -> Vec<String> {
    to_start_after(cands, rows, project, now, cap, &|_| false)
}

fn to_start_after(
    cands: &[Cand],
    rows: &[DiagnosisRow],
    project: &str,
    now: u64,
    cap: usize,
    unhelped: &dyn Fn(&DiagnosisRow) -> bool,
) -> Vec<String> {
    let mut left = cap.saturating_sub(spent_today(rows, project, now));
    let mut out = vec![];
    for c in cands {
        if left == 0 {
            break;
        }
        if kind_of(&c.key).is_none()
            || c.fix_state != "none"
            || !matches!(past_of(rows, &c.key, unhelped), Past::Fresh | Past::Again)
        {
            continue;
        }
        if !out.contains(&c.key) {
            out.push(c.key.clone());
            left -= 1;
        }
    }
    out
}

/// The model and effort a diagnosis session runs on when nothing overrides: the `strong` tier of
/// the provider's mapping (see `builtin_diagnose`), then the project's pair.
pub fn diagnosis_entry(
    provider: &str,
    mapping: &Mapping,
    project: (Option<String>, Option<String>),
) -> Entry {
    let (e, _) = mason_definition::tiers::resolve_diagnose(
        mason_definition::tiers::builtin_diagnose(provider, mapping),
        None,
        Entry {
            model: project.0,
            effort: project.1,
        },
    );
    e
}

/// The model and effort of a fix-now route on a provider: its tier's entry at the default level.
pub fn route_entry(mapping: &Mapping, route: Route) -> Option<Entry> {
    route.tier().map(|t| mapping.entry(t, Level::default()))
}

/// How a model reads for the monitor: `model, effort`.
pub fn entry_text(e: &Entry) -> String {
    match (&e.model, &e.effort) {
        (Some(m), Some(f)) => format!("{m}, {f}"),
        (Some(m), None) => m.clone(),
        (None, Some(f)) => format!("default model, {f}"),
        (None, None) => "default model".into(),
    }
}

/// What each fix-now route resolves to on the account that would run it, for a project:
/// `{deep: "...", strong: "..."}`. Only tiers, resolved through the provider's mapping.
pub fn route_models(d: &Daemon, project: &str) -> Value {
    let Some(p) = d.project_id_by_name(project).and_then(|pid| d.project(pid)) else {
        return json!({});
    };
    let (_, eff) = crate::jobs::session_agent_for(d, p);
    let mut m = serde_json::Map::new();
    for r in [Route::Deep, Route::Strong] {
        if let Some(e) = route_entry(&eff.mapping, r) {
            m.insert(r.name().into(), json!(entry_text(&e)));
        }
    }
    Value::Object(m)
}

// ---- pure: facts ----------------------------------------------------------------------------

/// What a failed release build's session is told.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseFacts {
    pub train: String,
    pub build: u64,
    pub version: String,
    pub tag: String,
    pub trigger: String,
    pub outcome: String,
    pub failing_step: Option<String>,
    pub class: String,
    pub reason: String,
    pub gate_refusals: Vec<String>,
    pub log_tail: String,
    pub last_green: Option<(u64, String)>,
    pub diffstat: String,
    pub ci_override: String,
}

/// The facts of a build record. The log tail and the diff come from outside the record.
pub fn release_facts(
    r: &BuildRecord,
    log_tail: &str,
    last_green: Option<&BuildRecord>,
    diffstat: &str,
) -> ReleaseFacts {
    let (step, reason) = crate::releases::alerts::failure_text(r);
    let class = crate::releases::alerts::class_of(r).map_or("none", |c| c.name());
    ReleaseFacts {
        train: r.train.clone(),
        build: r.build,
        version: r.version.clone(),
        tag: r.tag.clone(),
        trigger: r.trigger.clone(),
        outcome: r.outcome.map_or("", |o| o.name()).to_string(),
        failing_step: step.map(String::from),
        class: class.to_string(),
        gate_refusals: if class == "gate-refused" {
            r.errors.clone()
        } else {
            vec![]
        },
        reason,
        log_tail: log_tail.to_string(),
        last_green: last_green.map(|g| (g.build, g.base_sha.clone())),
        diffstat: diffstat.to_string(),
        ci_override: r.ci_override.clone(),
    }
}

/// The facts as the prompt shows them. Pure.
pub fn render_release(f: &ReleaseFacts) -> String {
    let mut s = format!(
        "# The failed release build\ntrain `{}`, build {}, version {}, tag {}, trigger `{}`, outcome {}\n",
        f.train, f.build, f.version, f.tag, f.trigger, f.outcome
    );
    s.push_str(&format!(
        "failing step: {}\nfailure class: {}\nreason: {}\n",
        f.failing_step.as_deref().unwrap_or("(none)"),
        f.class,
        if f.reason.is_empty() {
            "(none given)"
        } else {
            &f.reason
        }
    ));
    if !f.ci_override.is_empty() {
        s.push_str(&format!(
            "started over a red CI by the owner: {}\n",
            f.ci_override
        ));
    }
    s.push_str("\n# Gate refusals\n");
    if f.gate_refusals.is_empty() {
        s.push_str("(none)\n");
    }
    for g in &f.gate_refusals {
        s.push_str(&format!("- {g}\n"));
    }
    s.push_str("\n# The step log (tail)\n");
    s.push_str(if f.log_tail.trim().is_empty() {
        "(no log)\n"
    } else {
        &f.log_tail
    });
    s.push_str("\n# The last green build\n");
    match &f.last_green {
        Some((b, sha)) => s.push_str(&format!("build {b} at {sha}\n")),
        None => s.push_str("(none)\n"),
    }
    s.push_str("\n# What changed since it (diff stat)\n");
    s.push_str(if f.diffstat.trim().is_empty() {
        "(not available)\n"
    } else {
        &f.diffstat
    });
    s
}

// ---- the registry of running sessions -------------------------------------------------------

struct Live {
    scope: String,
    key: String,
    id: u64,
    started: u64,
    ran_on: String,
}

static LIVE: Mutex<Vec<Live>> = Mutex::new(Vec::new());
pub(crate) static GATE: Mutex<()> = Mutex::new(());
/// Held while a card is carried out, so the owner's answer and MASON's own never both do it.
pub(crate) static APPLY: Mutex<()> = Mutex::new(());

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn scope(d: &Daemon) -> String {
    d.cfg.data_dir.display().to_string()
}

struct LiveGuard {
    scope: String,
    key: String,
}

impl LiveGuard {
    fn ran_on(&self, text: &str) {
        if let Some(l) = lock(&LIVE)
            .iter_mut()
            .find(|l| l.scope == self.scope && l.key == self.key)
        {
            l.ran_on = text.to_string();
        }
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        lock(&LIVE).retain(|l| !(l.scope == self.scope && l.key == self.key));
    }
}

/// A session running for `key`: (diagnosis id, started ms, model and effort).
pub fn running_of(d: &Daemon, key: &str) -> Option<(u64, u64, String)> {
    let sc = scope(d);
    lock(&LIVE)
        .iter()
        .find(|l| l.scope == sc && l.key == key)
        .map(|l| (l.id, l.started, l.ran_on.clone()))
}

// ---- the problems of a project --------------------------------------------------------------

/// The red problems of `project` as the card shows them now.
pub fn current(d: &Daemon, project: &str) -> Vec<mason_protocol::ProjectProblem> {
    let Ok(w) = d.world() else { return vec![] };
    let ctx = crate::views::Ctx::new(d, &w);
    let mut v = crate::projects_view::cards(&ctx, false);
    v.cards
        .iter_mut()
        .find(|c| c.project == project)
        .and_then(|c| c.health.take())
        .filter(|h| h.level == "error")
        .map(|h| h.problems)
        .unwrap_or_default()
}

/// What the machinery says about a problem key from its diagnosis rows: a session running, a card
/// waiting, or an applied card whose fix tasks are still open. `None`: nothing of ours.
pub fn state_of(d: &Daemon, w: &mason_engine::World, key: &str) -> Option<crate::problems::Fix> {
    use crate::problems::Fix;
    if let Some((id, started, on)) = running_of(d, key) {
        let line = if on.is_empty() {
            "An agent is diagnosing it".to_string()
        } else {
            format!("An agent is diagnosing it on {on}")
        };
        return Some(Fix {
            state: "diagnosing",
            line,
            diagnosis: id,
            started_ms: started,
            ..Fix::default()
        });
    }
    let rows = d.store.diagnoses(Some(0)).ok()?;
    let mine: Vec<&DiagnosisRow> = rows
        .iter()
        .filter(|r| key_of_row(r).as_deref() == Some(key))
        .collect();
    if let Some(r) = mine.iter().rev().find(|r| r.status == "pending") {
        let ask = serde_json::from_str::<Value>(&r.card)
            .ok()
            .and_then(|c| c["ask"].as_str().map(String::from))
            .unwrap_or_default();
        return Some(Fix {
            state: "ready",
            line: ask,
            diagnosis: r.id,
            ..Fix::default()
        });
    }
    for r in mine.iter().rev() {
        let a: Value = serde_json::from_str(&r.args).unwrap_or_default();
        let open = a["fixed"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .find(|t| {
                w.tasks
                    .get(&TaskId(*t))
                    .is_some_and(|t| !t.state.is_terminal() && t.state != State::Failed)
            });
        if let Some(t) = open {
            return Some(Fix {
                state: "fixing",
                line: format!("Task {t} is the fix"),
                task: t,
                diagnosis: r.id,
                ..Fix::default()
            });
        }
    }
    None
}

/// `[diagnose] problems_per_day` and `fix_parallel` of `daemon.toml`; the defaults when absent
/// or wrong.
pub fn limits(d: &Daemon) -> (usize, usize) {
    match std::fs::read_to_string(d.cfg.config_dir.join("daemon.toml")) {
        Ok(t) => parse_limits(&t).unwrap_or((PROBLEMS_PER_DAY, FIX_PARALLEL)),
        Err(_) => (PROBLEMS_PER_DAY, FIX_PARALLEL),
    }
}

/// Read the `[diagnose]` table's two limits.
pub fn parse_limits(text: &str) -> Result<(usize, usize), String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("daemon.toml: {e}"))?;
    let mut out = (PROBLEMS_PER_DAY, FIX_PARALLEL);
    let Some(t) = doc.get("diagnose") else {
        return Ok(out);
    };
    let t = t
        .as_table_like()
        .ok_or("daemon.toml: [diagnose] must be a table")?;
    for (k, v) in t.iter() {
        // The switch is read by `config::DiagnoseSwitch`.
        if k == "apply_base_fixes" {
            v.as_bool()
                .ok_or("daemon.toml: diagnose.apply_base_fixes must be true or false")?;
            continue;
        }
        let n = v
            .as_integer()
            .filter(|n| *n >= 1)
            .ok_or_else(|| format!("daemon.toml: diagnose.{k} must be a whole number from 1"))?
            as usize;
        match k {
            "problems_per_day" => out.0 = n,
            "fix_parallel" => out.1 = n,
            other => return Err(format!("daemon.toml: diagnose.{other} is not a known key")),
        }
    }
    Ok(out)
}

// ---- gathering ------------------------------------------------------------------------------

fn git(p: &crate::config::ProjectCfg, args: &[&str]) -> String {
    mason_landing::git::run(&p.path, args).unwrap_or_default()
}

/// The facts of a problem, gathered before the session starts. Reads the world, git and (through
/// `src`) the CI.
pub fn gather(d: &Arc<Daemon>, key: &str, src: Option<&dyn Source>) -> String {
    let Some(project) = project_of(key) else {
        return String::new();
    };
    let Some(pid) = d.project_id_by_name(&project) else {
        return String::new();
    };
    let Some(p) = d.project(pid) else {
        return String::new();
    };
    let Ok(w) = d.world() else {
        return String::new();
    };
    let id = id_of(key);
    match kind_of(key) {
        Some("release") => {
            let Some(r) = id
                .parse::<u64>()
                .ok()
                .and_then(|n| w.releases.get(&ReleaseId(n)))
            else {
                return format!("(no release record {id})");
            };
            let log = std::fs::read_to_string(&r.log_path).unwrap_or_default();
            let green = w
                .releases
                .values()
                .filter(|x| {
                    x.project == r.project
                        && x.train == r.train
                        && x.build < r.build
                        && x.outcome == Some(ReleaseOutcome::Ready)
                })
                .max_by_key(|x| x.build);
            let diff = green
                .map(|g| {
                    git(
                        p,
                        &["diff", "--stat", &format!("{}..{}", g.base_sha, r.base_sha)],
                    )
                })
                .unwrap_or_default();
            let mut s = render_release(&release_facts(
                r,
                &crate::jobs::tail(&log, 80),
                green,
                &diff,
            ));
            s.push_str(&format!("\n# The train\n{}\n", r.train));
            s
        }
        Some("base") => gather_base(d, p, key, src),
        // A red base's freeze also tells what was said of it before.
        Some("freeze") => {
            let before = crate::basecause::earlier(d, key);
            let f = d
                .store
                .freezes()
                .unwrap_or_default()
                .into_iter()
                .find(|f| f.project == project && f.source != "ci");
            match f {
                Some(f) => format!(
                    "# The develop freeze\nsource: {}\nreason: {}\nsince: {}\nfix task: {}\n{before}",
                    f.source,
                    f.reason,
                    f.since,
                    f.fix_task.map_or("none".to_string(), |t| format!("#{t}"))
                ),
                None => "(the freeze has lifted since)".into(),
            }
        }
        Some("batch") => {
            let batch: u64 = id.parse().unwrap_or(0);
            let tasks: Vec<u64> = d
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
            let g = crate::diagcause::gather(d, pid, &tasks, Some(batch), src);
            crate::diagcause::render(&g)
        }
        _ => String::new(),
    }
}

fn gather_base(
    d: &Arc<Daemon>,
    p: &crate::config::ProjectCfg,
    key: &str,
    src: Option<&dyn Source>,
) -> String {
    let mut s = format!("# The red base branch `{}` (problem {key})\n", p.base);
    s.push_str(&crate::basecause::facts(d, &p.id, &id_of(key)));
    s.push_str(&crate::basecause::earlier(d, key));
    if let Some(src) = src {
        let ci = crate::diagcause::gather_ci(src, &p.base, &p.base);
        for n in &ci.notes {
            s.push_str(&format!("note: {n}\n"));
        }
        s.push_str("\n# Jobs that are not green, with their logs\n");
        let mut any = false;
        for j in ci.jobs.iter().filter(|j| j.state != "green") {
            any = true;
            s.push_str(&format!(
                "- {} / {}: {} {}\n",
                j.workflow, j.name, j.state, j.url
            ));
            if !j.annotations.trim().is_empty() {
                s.push_str(&format!("  annotations: {}\n", j.annotations.trim()));
            }
            if !j.log.trim().is_empty() {
                s.push_str(&format!("  {}:\n{}\n", j.log_label(), j.log));
            }
        }
        if !any {
            s.push_str("(none read)\n");
        }
        s.push_str("\n# Runs of the base branch (newest first)\n");
        for b in &ci.base {
            s.push_str(&format!(
                "- {} / {} at {}: {}\n",
                b.workflow, b.job, b.sha, b.state
            ));
        }
        let first_red = ci
            .base
            .iter()
            .rev()
            .find(|b| b.state != "green")
            .map(|b| b.sha.clone());
        s.push_str(&format!(
            "\nfirst red sha: {}\n",
            first_red.as_deref().unwrap_or("(not found)")
        ));
        if let Some((job, sha)) = ci.last_green.first() {
            s.push_str(&format!("`{job}` was last green at {sha}\n"));
            s.push_str("\n# Commits since green\n");
            s.push_str(&git(
                p,
                &[
                    "log",
                    "--first-parent",
                    "--format=%h %s",
                    &format!("{sha}..{}", p.base_ref()),
                ],
            ));
        }
    } else {
        s.push_str("(the CI could not be read)\n");
    }
    let state = crate::ci_watch::load(d, &p.id).state;
    s.push_str("\n# Fix tasks the CI watch filed\n");
    for f in state.filed.iter().rev().take(5) {
        if let Some(t) = f.task {
            s.push_str(&format!("- #{t}\n"));
        }
    }
    s
}

/// The prompt: what the problem is, the facts, and what the card must hold. Pure.
pub fn prompt(key: &str, line: &str, facts: &str) -> String {
    format!(
        "A red problem of a project has nobody on it: {line} (`{key}`). You are its diagnosis: \
         you may not change any file, you have no network and no `gh`; everything MASON knows is \
         below. Put the owner's choice to them as a decision card. End with exactly one call of \
         `submit_diagnosis`: a `summary`, 2 to 4 `options`, exactly one `recommended`, a `cause`, \
         `quote` and `evidence_lines`. {causes}\n\n\
         The `summary` is the plan in short numbered steps: what is wrong, then what each option \
         will do. An option has an `action`, or `actions` (applied in order): `rebuild_release` \
         (start one new build of the train; the gate is checked again), `rerun_ci` (run the failed \
         base jobs again, once), `wait_for` (`task`: an open task that covers it), `land_now`, \
         `open_session` (`where`, `brief`; the owner does the work), `file_task`, `dismiss` \
         (`reason`: the problem stays on the card until it clears) or `fix`. A `fix` is a code \
         change in 1 to 4 `parts`, each with `title`, `plan` (complete enough to carry out), \
         `files` and `tests`; parts that touch the same files must be one part; `after` lists \
         the earlier parts a part needs. Give `route_hint` (`tasks`: explored tasks that wait in \
         the develop queue; `deep` or `strong`: start now with an agent of that tier) and \
         `route_why` (one line); the owner chooses the route. When the cause is outside the code, \
         give a fix-now and a fix-later option as a pair.\n\n\
         # The facts\n{facts}",
        causes = crate::diagnose::CAUSE_ASK,
    )
}

// ---- starting a session ---------------------------------------------------------------------

/// Why a diagnosis was not started: an HTTP status, the words and, for a 409, the running
/// diagnosis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub status: u16,
    pub why: String,
    pub running: Option<u64>,
}

impl Refused {
    fn new(status: u16, why: impl Into<String>) -> Refused {
        Refused {
            status,
            why: why.into(),
            running: None,
        }
    }
}

pub(crate) fn account_held(d: &Daemon, project: &str) -> bool {
    let Some(p) = d.project_id_by_name(project).and_then(|i| d.project(i)) else {
        return false;
    };
    // Held only when no other account would take the session either (task 4593).
    let on = crate::sidepick::pick(d, p, true);
    d.store
        .account_holds()
        .unwrap_or_default()
        .iter()
        .any(|h| h.account == on.account)
}

/// Record what a person or the daemon did about a problem, with its key, for the health check.
pub fn log(d: &Daemon, kind: &str, project: &str, who: &str, key: &str, detail: &str) {
    let _ = d.store.record_intervention(
        kind,
        None,
        project,
        who,
        &format!("{key}: {detail}"),
        "",
        now_ms(),
    );
}

/// Start the diagnosis of a problem key. `owner`: the Fix button, which passes the day's cap and
/// an earlier diagnosis of the key. Returns the diagnosis row's id; the session runs on a thread.
pub fn start(d: &Arc<Daemon>, key: &str, owner: bool) -> Result<u64, Refused> {
    let project = project_of(key).ok_or_else(|| Refused::new(400, "not a problem key"))?;
    if kind_of(key).is_none() {
        return Err(Refused::new(400, format!("{key}: not a project problem")));
    }
    let pid = d
        .project_id_by_name(&project)
        .ok_or_else(|| Refused::new(404, format!("no project {project}")))?;
    let line = current(d, &project)
        .into_iter()
        .find(|p| p.key == key)
        .map(|p| p.line)
        .ok_or_else(|| Refused::new(404, format!("{key} is not a red problem of {project}")))?;
    let _gate = lock(&GATE);
    if let Some((id, _, _)) = running_of(d, key) {
        return Err(Refused {
            status: 409,
            why: format!("a diagnosis of this problem is running (#{id})"),
            running: Some(id),
        });
    }
    let now = now_ms();
    let rows = d
        .store
        .diagnoses(Some(0))
        .map_err(|e| Refused::new(500, e.to_string()))?;
    let (cap, _) = limits(d);
    may_start_after(&rows, &project, key, now, cap, owner, &|r| {
        crate::basecause::unhelped(d, r)
    })
    .map_err(|e| Refused::new(429, e))?;
    let red_base = is_red_base(d, key);
    if !owner && red_base {
        let other = d.world().ok().and_then(|w| {
            crate::problems::base_work(d, &w, &project, key)
                .open
                .first()
                .copied()
        });
        if let Some(t) = other {
            return Err(Refused::new(409, format!("#{t} is fixing the red base")));
        }
    }
    if !owner && account_held(d, &project) {
        return Err(Refused::new(503, "the provider account is held for usage"));
    }
    if crate::agentbin::check(d, pid) {
        return Err(Refused::new(
            503,
            "the project's agent CLI cannot be started",
        ));
    }
    let base = json!({"kind": "problem", "key": key, "project": project, "owner": owner,
                      "problem_line": line, "tasks": [], "red_base": red_base});
    let id = d
        .store
        .add_diagnosis(0, "problem", &base.to_string(), "running", now, 0)
        .map_err(|e| Refused::new(500, e.to_string()))?;
    let sc = scope(d);
    lock(&LIVE).push(Live {
        scope: sc.clone(),
        key: key.to_string(),
        id,
        started: now,
        ran_on: String::new(),
    });
    let guard = LiveGuard {
        scope: sc,
        key: key.to_string(),
    };
    log(
        d,
        "problem_diagnosis_started",
        &project,
        if owner { "owner" } else { "daemon" },
        key,
        &format!("diagnosis #{id}"),
    );
    let (d2, key2, base2) = (d.clone(), key.to_string(), base);
    let spawned = std::thread::Builder::new()
        .name(format!("diagnose-problem-{id}"))
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(&d2, id, &key2, pid, &base2, &guard)
            }));
            // The session is over before its card is looked at.
            drop(guard);
            if r.is_err() {
                tracing::error!(key = key2, "the problem diagnosis panicked");
                let _ = d2.store.set_diagnosis_status(id, "none", now_ms());
            } else {
                settle(&d2, id);
            }
        });
    match spawned {
        Ok(_) => Ok(id),
        Err(e) => Err(Refused::new(500, e.to_string())),
    }
}

/// A pass (called from `diagcause::pass`): start a diagnosis for every error-level problem of
/// every project that nobody is on and that has had none, within the day's budget.
pub fn pass(d: &Arc<Daemon>) {
    drop_dead_sessions(d);
    crate::basecause::rekey_old_rows(d);
    // Cards that waited before anything looked at them (task 3815).
    for r in d.store.diagnoses(Some(0)).unwrap_or_default() {
        if r.status == "pending" && key_of_row(&r).is_some() {
            settle(d, r.id);
        }
    }
    crate::diagfollow::escalate_at(d, now_ms());
    let (cap, _) = limits(d);
    let names: Vec<String> = d
        .projects()
        .values()
        .filter(|p| p.diagnose)
        .map(|p| p.id.clone())
        .collect();
    for name in names {
        if account_held(d, &name) {
            continue;
        }
        let cands: Vec<Cand> = current(d, &name)
            .into_iter()
            .map(|p| Cand {
                key: p.key,
                kind: p.kind,
                fix_state: p.fix_state,
            })
            .collect();
        if cands.is_empty() {
            continue;
        }
        let rows = d.store.diagnoses(Some(0)).unwrap_or_default();
        let unhelped = |r: &DiagnosisRow| crate::basecause::unhelped(d, r);
        for key in to_start_after(&cands, &rows, &name, now_ms(), cap, &unhelped) {
            if let Err(e) = start(d, &key, false) {
                tracing::debug!(key, "no problem diagnosis: {}", e.why);
            }
        }
    }
}

/// A row that reads `running` with no live session (the daemon restarted) becomes `none`.
fn drop_dead_sessions(d: &Daemon) {
    let _gate = lock(&GATE);
    for r in d.store.diagnoses(Some(0)).unwrap_or_default() {
        let Some(key) = key_of_row(&r) else { continue };
        if r.status == "running" && running_of(d, &key).is_none_or(|(id, _, _)| id != r.id) {
            let _ = d.store.set_diagnosis_status(r.id, "none", now_ms());
        }
    }
}

fn run(d: &Arc<Daemon>, id: u64, key: &str, pid: ProjectId, base: &Value, guard: &LiveGuard) {
    let Some(project) = d.project(pid).cloned() else {
        let _ = d.store.set_diagnosis_status(id, "none", now_ms());
        return;
    };
    let now = now_ms();
    // The session's lease is held under a number no task has.
    let lease = TaskId((1 << 62) | id);
    let facts = crate::diagcause::with_source(d, pid, |src| gather(d, key, src));
    let text = prompt(key, base["problem_line"].as_str().unwrap_or(""), &facts);
    // The CI run the problem is about, as it is now: the one a `rerun_ci` answer reruns.
    let named = (base["red_base"] == true)
        .then(|| run_of(d, pid, key))
        .flatten();
    let checkout = crate::diagcause::make_checkout(d, id, &project);
    // The account (task 4593): the project's while it accepts.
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
    let finish_none = |why: &str| {
        tracing::info!(key, "the problem diagnosis ended without a card: {why}");
        let _ = d.store.set_diagnosis_status(id, "none", now_ms());
        d.poke();
    };
    let rec = crate::diagview::Recorder::begin(d, 0, "problem", key, &ran_on);
    let materials = vec![("the facts it was given".to_string(), facts.clone())];
    let report = crate::sidepick::run_from(d, &project, first, true, 0, |p, again| {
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
        crate::statetools::attach(&contract, d);
        let sock = format!("prob{id}-{now}{again}");
        if contract
            .serve_session(d, &d.cfg.sockets_dir().join(format!("{sock}.sock")))
            .is_err()
        {
            return (Err("the contract could not be served"), None);
        }
        spec.env = p.agent_env.clone();
        spec.env.retain(|(k, _)| k != "MASON_TASK");
        spec.env.push(("MASON_TASK".into(), "0".into()));
        spec.tool_timeout = std::time::Duration::from_secs(120);
        spec.deadline = Some(std::time::Duration::from_secs(
            crate::diagcause::SESSION_DEADLINE_S,
        ));
        spec.run_key = Some(sock);
        spec.on_agent_event = Some(rec.hook());
        let needs = crate::sched::needs_of(&std::collections::BTreeMap::new(), Some(&p.account));
        let rank = mason_scheduler::Rank::new(false, 0, 3, now, lease.0, false).debt();
        let slot = d.broker.acquire(
            lease,
            &format!("problem {key}"),
            rank,
            needs,
            &|| true,
            &mut |_why| {},
        );
        let Ok(slot) = slot else {
            contract.shutdown();
            return (Err("no session slot"), None);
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
        (Ok(report), refused)
    });
    let report = match report {
        Ok(r) => r,
        Err(why) => {
            crate::diagcause::remove_checkout(&project, Some(&checkout));
            return finish_none(why);
        }
    };
    crate::diagcause::remove_checkout(&project, Some(&checkout));
    if let Some(said) = crate::agentbin::could_not_start(&report.end) {
        crate::agentbin::launch_failed(d, pid, said);
        return finish_none("the agent could not start");
    }
    let StepEnd::Accepted { submission, .. } = report.end else {
        return finish_none("no verdict");
    };
    let mut a = submission;
    if let (Some(o), Some(b)) = (a.as_object_mut(), base.as_object()) {
        for (k, v) in b {
            o.insert(k.clone(), v.clone());
        }
        o.insert("ran_on".into(), json!(ran_on));
        if let Some(run) = named {
            o.insert("run".into(), json!(run));
        }
        o.insert(
            "facts".into(),
            json!(facts.chars().take(30_000).collect::<String>()),
        );
    }
    record(d, id, a, &facts);
}

/// Store a submitted card on the problem's row: the answer, the card, the status `pending`.
fn record(d: &Arc<Daemon>, id: u64, mut a: Value, facts: &str) {
    let card = crate::diagnose::build_card(id, 0, &a).map(|c| c.to_string());
    let dir = crate::diagcause::diagnosis_dir(d, id);
    crate::diagcause::save_json(&dir, "facts.json", &json!({"facts": facts}));
    if let Some(o) = a.as_object_mut() {
        o.remove("facts");
    }
    crate::diagcause::save_json(&dir, "answer.json", &a);
    let _ = d.store.set_diagnosis_args(id, &a.to_string());
    match card {
        Some(c) => {
            let _ = d.store.set_diagnosis_card(id, &c);
            let _ = d.store.set_diagnosis_status(id, "pending", 0);
        }
        None => {
            let _ = d.store.set_diagnosis_status(id, "none", now_ms());
        }
    }
    d.poke();
}

// ---- the owner's answer ---------------------------------------------------------------------

/// The pending card of a problem key.
pub fn pending_row(d: &Daemon, key: &str) -> Option<DiagnosisRow> {
    d.store
        .diagnoses(Some(0))
        .ok()?
        .into_iter()
        .rfind(|r| r.status == "pending" && key_of_row(r).as_deref() == Some(key))
}

/// The card of a problem key the pipeline applied that the owner may still change.
fn offered_row(d: &Daemon, key: &str) -> Option<DiagnosisRow> {
    d.store
        .diagnoses(Some(0))
        .ok()?
        .into_iter()
        .rfind(|r| key_of_row(r).as_deref() == Some(key))
        .filter(|r| {
            let a: Value = serde_json::from_str(&r.args).unwrap_or_default();
            crate::owner_wait::offered(r, &a, now_ms())
        })
}

/// Whether the project's red problem `key` is there now.
pub(crate) fn still_stands(d: &Daemon, project: &str, key: &str) -> bool {
    current_keys(d, project).is_some_and(|k| k.contains(&key.to_string()))
}

/// Apply the recommended option of the pending problem card `id`, when it need not wait
/// (decision 4803): a `batch:` problem that still stands and passes the screen. Returns whether
/// it did.
pub(crate) fn apply_at_once(d: &Arc<Daemon>, id: u64, stands: &dyn Fn(&str, &str) -> bool) -> bool {
    if !switched_on(d) {
        return false;
    }
    let _apply = lock(&APPLY);
    let Some(row) = d
        .store
        .diagnoses(Some(0))
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.id == id && r.status == "pending")
    else {
        return false;
    };
    let a: Value = serde_json::from_str(&row.args).unwrap_or_default();
    let Some(key) = key_of_row(&row).filter(|k| k.starts_with("batch:")) else {
        return false;
    };
    let Some(project) = project_of(&key) else {
        return false;
    };
    if !a["at_once"].is_null() || crate::challenge::keeps_for_owner(&a) || !stands(&project, &key) {
        return false;
    }
    let Some((card, _)) = crate::diagnose::row_card(&row) else {
        return false;
    };
    let stored: Value = serde_json::from_str(&row.card).unwrap_or_default();
    let Some(i) = crate::owner_wait::at_once(&card, &stored, Some(&key)) else {
        return false;
    };
    let o = a["options"][i].clone();
    let label = card.options[i].label.clone();
    let note = plan_texts(&o)
        .iter()
        .any(|t| loosens(t))
        .then_some(NO_WEAKENING);
    let ask = Ask {
        project: &project,
        key: &key,
        route: None,
        context: "",
        filing: Filing {
            priority: Priority::Normal,
            // The text comes from a session that read CI logs.
            trust: TrustSource::OwnerAgent,
            mark: None,
            note,
        },
    };
    let mut done = Done::default();
    if let Err((_, why)) = carry_out(d, &row, &a, &o, &ask, &mut done) {
        tracing::warn!(key, "the recommended option was not applied: {why}");
        crate::owner_wait::set_arg(d, id, "at_once", json!({"failed": why}));
        return false;
    }
    let said = done.said.join(" | ");
    let mut a2 = a.clone();
    a2["answered"] = json!({"by": "mason", "option": label, "at": now_ms()});
    let dismissed = done.dismissed;
    store_answer(d, id, a2, &done);
    if !dismissed {
        crate::owner_wait::mark_applied(d, &row, i, &label, &said);
    }
    log(
        d,
        "problem_answered",
        &project,
        "daemon",
        &key,
        &format!("option {label:?}: {said}"),
    );
    d.poke();
    true
}

/// The option the owner picked: a 1-based number or a label.
fn pick<'a>(a: &'a Value, option: &str) -> Option<&'a Value> {
    let opts = a["options"].as_array()?;
    match option.trim().parse::<usize>() {
        Ok(n) if (1..=opts.len()).contains(&n) => opts.get(n - 1),
        _ => opts
            .iter()
            .find(|o| o["label"].as_str() == Some(option.trim())),
    }
}

fn actions_of(o: &Value) -> Vec<Value> {
    match o["actions"].as_array().filter(|l| !l.is_empty()) {
        Some(l) => l.clone(),
        None => vec![o.clone()],
    }
}

/// Carry out the option the owner picked on a problem's card. A task problem (`task:<id>:<at>`)
/// is the failed task's: its `tasks` route is the card's own answer, `deep` and `strong` are a
/// repair at that tier. `Err` is a status and the words.
pub fn answer(
    d: &Arc<Daemon>,
    key: &str,
    option: &str,
    route: Option<Route>,
    context: &str,
) -> Result<Answered, (u16, String)> {
    if let Some(task) = key
        .strip_prefix("task:")
        .and_then(|r| r.split(':').next())
        .and_then(|n| n.parse::<u64>().ok())
    {
        let said = answer_task(d, task, key, option, route, context)?;
        return Ok(Answered {
            said,
            session: None,
        });
    }
    let project = project_of(key).ok_or((400, "not a problem key".to_string()))?;
    let _apply = lock(&APPLY);
    let row = pending_row(d, key)
        .or_else(|| offered_row(d, key))
        .ok_or((404, "no card waits for this problem".to_string()))?;
    let a: Value = serde_json::from_str(&row.args).unwrap_or_default();
    let o = pick(&a, option)
        .ok_or((400, format!("no option {option:?} on the card")))?
        .clone();
    // Everything is checked before anything is done.
    for act in &actions_of(&o) {
        if act["action"] == "fix" {
            parse_parts(act).map_err(|e| (400, e))?;
            if route.is_none() {
                return Err((
                    400,
                    "pick a route for the fix: tasks, deep or strong".into(),
                ));
            }
        }
    }
    let mut done = Done::default();
    let ask = Ask {
        project: &project,
        key,
        route,
        context,
        filing: Filing::owner(),
    };
    // Another option than the one the pipeline applied (decision 4803).
    if row.status == "applied" {
        if a["applied"]["label"] == o["label"] {
            return Err((409, "that option is already applied by the pipeline".into()));
        }
        let keep: Vec<String> = actions_of(&o)
            .iter()
            .filter_map(|x| x["title"].as_str().map(String::from))
            .collect();
        let said = a["applied"]["said"].as_str().unwrap_or_default();
        done.said = crate::owner_wait::undo(d, &[], said, &keep);
    }
    carry_out(d, &row, &a, &o, &ask, &mut done)?;
    let mut a2 = a.clone();
    if row.status == "applied" {
        a2["applied_by"] = json!("owner");
    }
    a2["answered"] = json!({"option": o["label"], "route": route.map(Route::name), "context": context, "at": now_ms()});
    store_answer(d, row.id, a2, &done);
    log(
        d,
        "problem_answered",
        &project,
        "owner",
        key,
        &format!(
            "option {:?}{}",
            o["label"].as_str().unwrap_or(""),
            route.map_or(String::new(), |r| format!(", route {}", r.name()))
        ),
    );
    d.poke();
    Ok(Answered {
        said: done.said.join(" | "),
        session: done.session,
    })
}

/// What an answer did: the words, and the owner session it opened for the monitor to show.
#[derive(Debug)]
pub struct Answered {
    pub said: String,
    pub session: Option<u64>,
}

/// How the tasks of an answer are filed.
#[derive(Clone, Debug)]
struct Filing {
    pub priority: Priority,
    pub trust: TrustSource,
    /// The red-fix marker line, when the red is the project's gate.
    pub mark: Option<String>,
    /// A line every task of the answer carries.
    pub note: Option<&'static str>,
}

impl Filing {
    /// The owner's own click.
    pub fn owner() -> Filing {
        Filing {
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            mark: None,
            note: None,
        }
    }

    fn body(&self, mut body: String) -> String {
        if let Some(n) = self.note {
            body = format!("{}\n\n{n}\n", body.trim_end());
        }
        if let Some(m) = &self.mark {
            body = format!("{}\n\n{m}\n", body.trim_end());
        }
        body
    }
}

/// What is being answered.
struct Ask<'a> {
    pub project: &'a str,
    pub key: &'a str,
    pub route: Option<Route>,
    pub context: &'a str,
    pub filing: Filing,
}

/// What carrying an option out has done so far.
#[derive(Debug, Default)]
struct Done {
    pub said: Vec<String>,
    /// The tasks that are the fix.
    pub fixed: Vec<u64>,
    pub dismissed: bool,
    /// The CI run that was run again.
    pub reran: Option<u64>,
    /// The owner session `open_session` opened for a problem with no tasks.
    pub session: Option<u64>,
}

/// Store an answered card: what was done, and `applied` or `dismissed`.
fn store_answer(d: &Daemon, id: u64, mut a: Value, done: &Done) {
    a["fixed"] = json!(done.fixed);
    if let Some(run) = done.reran {
        a["reran"] = json!(run);
    }
    let _ = d.store.set_diagnosis_args(id, &a.to_string());
    let status = if done.dismissed {
        "dismissed"
    } else {
        "applied"
    };
    let _ = d.store.set_diagnosis_status(id, status, now_ms());
}

/// Do the actions of option `o`, in order. What was done before a failing one stays in `done`.
fn carry_out(
    d: &Arc<Daemon>,
    row: &DiagnosisRow,
    a: &Value,
    o: &Value,
    ask: &Ask,
    done: &mut Done,
) -> Result<(), (u16, String)> {
    let (project, key) = (ask.project, ask.key);
    for act in &actions_of(o) {
        let name = act["action"].as_str().unwrap_or("none");
        let out = match name {
            "fix" => {
                let parts = parse_parts(act).map_err(|e| (400, e))?;
                let r = ask.route.unwrap_or(Route::Tasks);
                let ids = file_parts_as(d, project, key, &parts, r, ask.context, &ask.filing)
                    .map_err(|e| (409, e))?;
                done.fixed.extend(&ids);
                format!(
                    "fix by {}: {}",
                    r.name(),
                    ids.iter()
                        .map(|t| format!("#{t}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            "rebuild_release" => rebuild_release(d, project, key).map_err(|e| (409, e))?,
            "rerun_ci" => {
                let (said, run) =
                    rerun_ci(d, project, key, a["run"].as_u64()).map_err(|e| (409, e))?;
                done.reran = run.or(done.reran);
                said
            }
            "dismiss" => {
                done.dismissed = true;
                format!("dismissed: {}", act["reason"].as_str().unwrap_or(""))
            }
            "file_task" => {
                let (said, t) = file_task(d, project, act, &ask.filing).map_err(|e| (409, e))?;
                done.fixed.push(t);
                said
            }
            "wait_for" | "land_now" | "open_session" => {
                let tasks: Vec<u64> = a["tasks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .collect();
                if !tasks.is_empty() {
                    let args = json!({"actions": [act]});
                    crate::diagcause::apply_all(d, row, &tasks, "compound", &args, None)
                        .map_err(|e| (409, e))?
                } else if name == "wait_for" {
                    // A problem card has no tasks to make wait: the open task is the fix.
                    let t = act["task"]
                        .as_u64()
                        .ok_or((409, "wait_for names no task".to_string()))?;
                    if !open_task_of(d, project, t) {
                        return Err((409, format!("#{t} is not an open task of {project}")));
                    }
                    done.fixed.push(t);
                    format!("#{t} covers it")
                } else if name == "open_session" {
                    let brief = act["brief"]
                        .as_str()
                        .or_else(|| o["brief"].as_str())
                        .unwrap_or("");
                    let who = d.cfg.owner_names.first().cloned().unwrap_or_default();
                    let s = crate::diagview::open_problem_session(d, row.id, brief, &who)?;
                    done.session = Some(s.id);
                    format!("opened owner session #{}", s.id)
                } else {
                    return Err((
                        409,
                        format!("{name} needs a task, and this problem has none"),
                    ));
                }
            }
            other => {
                return Err((
                    400,
                    format!("action {other:?} cannot be carried out for a project problem"),
                ))
            }
        };
        done.said.push(out);
    }
    Ok(())
}

fn answer_task(
    d: &Arc<Daemon>,
    task: u64,
    key: &str,
    option: &str,
    route: Option<Route>,
    context: &str,
) -> Result<String, (u16, String)> {
    let project = d.task_project_name(TaskId(task)).unwrap_or_default();
    match route.and_then(Route::tier) {
        None => {
            let ctx = (!context.is_empty()).then_some(context);
            let t = d
                .world()
                .ok()
                .and_then(|w| w.tasks.get(&TaskId(task)).cloned())
                .ok_or((404, format!("no task #{task}")))?;
            let (_, hash) = crate::attention::card_of(d, &t)
                .ok_or((404, "no card waits for this task".to_string()))?;
            let said = crate::attention::answer_with(d, TaskId(task), option, &hash, "owner", ctx)
                .map_err(|r| (r.0, r.1))?;
            log(
                d,
                "problem_answered",
                &project,
                "owner",
                key,
                &format!("option {option:?}, route tasks"),
            );
            Ok(said)
        }
        Some(tier) => {
            let summary = {
                let w = d.world().map_err(|e| (500, e.to_string()))?;
                let t = w
                    .tasks
                    .get(&TaskId(task))
                    .ok_or((404, format!("no task #{task}")))?;
                let rows = d.store.diagnoses(Some(task)).unwrap_or_default();
                let card = crate::diagnose::pending_in(&rows, t)
                    .and_then(|r| serde_json::from_str::<Value>(&r.args).ok());
                let picked = card.as_ref().and_then(|a| pick(a, option).cloned());
                picked
                    .as_ref()
                    .and_then(|o| {
                        actions_of(o)
                            .into_iter()
                            .find_map(|x| x["summary"].as_str().map(String::from))
                    })
                    .or_else(|| {
                        card.as_ref()
                            .and_then(|a| a["summary"].as_str().map(String::from))
                    })
                    .unwrap_or_else(|| "make the change the diagnosis found".into())
            };
            let summary = if context.trim().is_empty() {
                summary
            } else {
                format!("{summary}\n\nThe owner adds: {context}")
            };
            let said =
                crate::recovery::repair(d, task, &json!({"summary": summary}), false, Some(tier))
                    .map_err(|e| (409, e))?;
            let route = route.map_or("", Route::name);
            log(
                d,
                "problem_answered",
                &project,
                "owner",
                key,
                &format!("repair at the {route} tier"),
            );
            Ok(format!("{said} (at the {route} tier)"))
        }
    }
}

fn rebuild_release(d: &Arc<Daemon>, project: &str, key: &str) -> Result<String, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let train = id_of(key)
        .parse::<u64>()
        .ok()
        .and_then(|n| w.releases.get(&ReleaseId(n)))
        .map(|r| r.train.clone());
    let req = crate::releases::commands::StartReq {
        project: project.to_string(),
        train,
        allow_empty: true,
        ..Default::default()
    };
    crate::releases::commands::start(d, &req)
        .map(|v| format!("a new build was started: {}", v["build"]))
        .map_err(|r| r.reason)
}

/// Run the failed jobs of the run the problem names, once per problem. A run that has been rerun
/// or replaced is left alone, and said so. Returns the words and the run that was rerun.
fn rerun_ci(
    d: &Arc<Daemon>,
    project: &str,
    key: &str,
    named: Option<u64>,
) -> Result<(String, Option<u64>), String> {
    let rows = d.store.diagnoses(Some(0)).map_err(|e| e.to_string())?;
    let done_before = rows
        .iter()
        .filter(|r| key_of_row(r).as_deref() == Some(key))
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok())
        .find_map(|a| a["reran"].as_u64());
    if let Some(run) = done_before {
        return Ok((
            format!("run {run} was rerun for this problem already: nothing was rerun"),
            None,
        ));
    }
    let pid = d.project_id_by_name(project).ok_or("no such project")?;
    let base = d.project(pid).ok_or("no such project")?.base.clone();
    crate::diagcause::with_source(d, pid, |src| {
        let src = src.ok_or("the CI cannot be read")?;
        let runs = src.runs(&base)?;
        let run = named
            .or_else(|| named_of(d, &runs, key))
            .ok_or("no failed run of the base branch")?;
        if !still_failed(&runs, run) {
            return Ok((
                format!("run {run} has been rerun or replaced: nothing was rerun"),
                None,
            ));
        }
        src.rerun_failed(run)?;
        Ok((format!("the failed jobs of run {run} run again"), Some(run)))
    })
}

/// File one explored task.
fn file_explored(
    d: &Arc<Daemon>,
    pid: ProjectId,
    title: &str,
    body: String,
    blockers: Vec<TaskId>,
    filing: &Filing,
) -> Result<TaskId, String> {
    // A fix of the red base joins the incident of the break it names (task 4320).
    if let Some(sig) = filing
        .mark
        .as_deref()
        .and_then(crate::redfix::signature_of)
        .filter(|_| blockers.is_empty())
    {
        let (suite, at) = sig.rsplit_once('@').unwrap_or((sig, ""));
        let at = at.split('.').next().unwrap_or_default();
        let mut red = crate::incident::Red::new(pid, suite, at);
        red.output = &body;
        red.by_mention = true;
        red.urgent = filing.priority == Priority::Urgent;
        red.evidence = format!("Also diagnosed: {title}");
        return crate::incident::report(
            d,
            &red,
            || None,
            || {
                Some(crate::incident::Filing {
                    title: title.chars().take(120).collect(),
                    body: filing.body(body.clone()),
                    priority: filing.priority,
                    trust: filing.trust,
                    proposed: false,
                    explored: true,
                    blockers,
                })
            },
        )
        .map(TaskId)
        .ok_or_else(|| "the task was not created: fixed on the tip, or refused".to_string());
    }
    let appended = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.chars().take(120).collect(),
            body: filing.body(body),
            priority: filing.priority,
            trust: filing.trust,
            explored: true,
            proposed: false,
            blockers,
            not_before: None,
        })
        .map_err(|e| e.to_string())?;
    appended
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .ok_or_else(|| "the task was not created".to_string())
}

/// A `file_task` option: the diagnosis's ticket, filed as an explored task; the problem then
/// reads `fixing` until it is done.
fn file_task(
    d: &Arc<Daemon>,
    project: &str,
    act: &Value,
    filing: &Filing,
) -> Result<(String, u64), String> {
    let pid = act["project"]
        .as_str()
        .and_then(|n| d.project_id_by_name(n))
        .or_else(|| d.project_id_by_name(project))
        .ok_or("no such project")?;
    let title = act["title"].as_str().unwrap_or_default().trim();
    let body = act["body"].as_str().unwrap_or_default();
    if title.is_empty() || body.trim().is_empty() {
        return Err("the ticket needs a title and a body".into());
    }
    let after: Vec<TaskId> = act["after"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .map(TaskId)
        .collect();
    let t = file_explored(d, pid, title, body.to_string(), after, filing)?;
    Ok((format!("filed #{}", t.0), t.0))
}

/// The body of the task a part becomes.
pub fn part_body(p: &Part, key: &str, context: &str) -> String {
    let mut s = p.plan.trim().to_string();
    s.push_str("\n\nFiles: ");
    s.push_str(&p.files.join(", "));
    s.push_str("\nTests: ");
    s.push_str(&p.tests.join(", "));
    if !context.trim().is_empty() {
        s.push_str(&format!("\n\nThe owner adds: {}", context.trim()));
    }
    s.push_str(&format!(
        "\n\nFiled from the diagnosis of the project problem `{key}`.\n"
    ));
    s
}

/// File each part as an explored task (an `--after` between parts that need each other) and carry
/// the route out: `tasks` leaves them in the develop queue; `deep` and `strong` give their develop
/// step the tier's model and start it at once, outside the develop queue and the in-flight cap,
/// up to `[diagnose] fix_parallel` parts at a time (a part past that waits behind an earlier one).
/// Everything after develop runs as for any task. Returns the task numbers.
pub fn file_parts(
    d: &Arc<Daemon>,
    project: &str,
    key: &str,
    parts: &[Part],
    route: Route,
    context: &str,
) -> Result<Vec<u64>, String> {
    file_parts_as(d, project, key, parts, route, context, &Filing::owner())
}

fn file_parts_as(
    d: &Arc<Daemon>,
    project: &str,
    key: &str,
    parts: &[Part],
    route: Route,
    context: &str,
    filing: &Filing,
) -> Result<Vec<u64>, String> {
    let pid = d.project_id_by_name(project).ok_or("no such project")?;
    let (_, parallel) = limits(d);
    let entry = d.project(pid).and_then(|p| {
        let (_, eff) = crate::jobs::session_agent_for(d, p);
        route_entry(&eff.mapping, route)
    });
    d.with_admission_held(|| {
        let mut ids: Vec<u64> = vec![];
        let mut now_parts: Vec<u64> = vec![];
        for (i, p) in parts.iter().enumerate() {
            let mut blockers: Vec<TaskId> = p
                .after
                .iter()
                .filter_map(|j| ids.get(*j))
                .map(|t| TaskId(*t))
                .collect();
            let waits_on_parts = !blockers.is_empty();
            // Past the parallel limit a part waits behind the earlier ones that run now.
            if route != Route::Tasks && !waits_on_parts && now_parts.len() >= parallel {
                blockers.extend(now_parts.iter().map(|t| TaskId(*t)));
            }
            let start_now = route != Route::Tasks && blockers.is_empty();
            let task = file_explored(
                d,
                pid,
                &p.title,
                part_body(p, key, context),
                blockers,
                filing,
            )
            .map_err(|e| format!("part {} could not be filed: {e}", i + 1))?;
            ids.push(task.0);
            if let Some(e) = &entry {
                set_develop_entry(d, task, e);
            }
            if start_now {
                now_parts.push(task.0);
                d.admit_now(task)?;
            }
        }
        Ok(ids)
    })
}

/// Give the develop step of `task` the model and effort of `e`.
pub(crate) fn set_develop_entry(d: &Daemon, task: TaskId, e: &Entry) {
    for (attr, v) in [("model", &e.model), ("effort", &e.effort)] {
        if let Some(v) = v {
            let _ = d.store.set_task_override(
                task.0,
                &format!("step.develop.{attr}"),
                v,
                "owner",
                now_ms(),
            );
        }
    }
}

// ---- a red base's own answer ------------------------------------------------------------------
//
// Task 3815, decision 3510, which amends 3133. [`settle`] looks once at a waiting card: it
// dismisses one whose problem is gone, applies the recommended option when [`eligible`] allows it,
// and leaves every other card to the owner. `[diagnose] apply_base_fixes = false` in `daemon.toml`
// turns it off.

/// The reason stored on a card whose problem is gone.
pub const GONE: &str = "no longer a problem";

/// The freezes a red base causes: landing's two and the CI watch's.
pub(crate) const RED_FREEZES: [&str; 3] = ["post-land", "base-red", "ci"];

/// Whether the switch is on.
pub(crate) fn switched_on(d: &Daemon) -> bool {
    match std::fs::read_to_string(d.cfg.config_dir.join("daemon.toml")) {
        Ok(t) => crate::config::DiagnoseSwitch::parse(&t).apply_base_fixes,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Whether `key` is a red base of its project: a `base:` problem, or a `freeze:` one that a red
/// base caused.
pub fn is_red_base(d: &Daemon, key: &str) -> bool {
    match kind_of(key) {
        Some("base") => true,
        Some("freeze") => {
            let project = project_of(key).unwrap_or_default();
            let since = id_of(key);
            d.store.freezes().unwrap_or_default().iter().any(|f| {
                f.project == project
                    && f.since.to_string() == since
                    && RED_FREEZES.contains(&f.source.as_str())
            })
        }
        _ => false,
    }
}

/// Whether task `t` is an open task of `project`.
pub fn open_task_of(d: &Daemon, project: &str, t: u64) -> bool {
    let Some(pid) = d.project_id_by_name(project) else {
        return false;
    };
    d.world().is_ok_and(|w| {
        w.tasks
            .get(&TaskId(t))
            .is_some_and(|t| t.project == pid && !t.state.is_terminal() && t.state != State::Failed)
    })
}

/// An open task that an earlier diagnosis of `project`'s red base filed or waits for. While there
/// is one, no other diagnosis of that base starts and nothing more is applied for it.
pub fn open_fix(d: &Daemon, project: &str) -> Option<u64> {
    let rows = d.store.diagnoses(Some(0)).ok()?;
    let w = d.world().ok()?;
    rows.iter()
        .filter_map(|r| serde_json::from_str::<Value>(&r.args).ok())
        .filter(|a| a["kind"] == "problem" && a["project"].as_str() == Some(project))
        .filter(|a| a["red_base"] == true || a["key"].as_str().is_some_and(|k| is_red_base(d, k)))
        .flat_map(|a| a["fixed"].as_array().cloned().unwrap_or_default())
        .filter_map(|t| t.as_u64())
        .find(|t| {
            w.tasks
                .get(&TaskId(*t))
                .is_some_and(|t| !t.state.is_terminal() && t.state != State::Failed)
        })
}

/// Whether a later run of the same workflow replaced `r`.
fn replaced(runs: &[ActionsRun], r: &ActionsRun) -> bool {
    runs.iter()
        .any(|x| x.workflow == r.workflow && (x.created_ms, x.id) > (r.created_ms, r.id))
}

/// Whether run `id` is still the failed run it was: not run again, not replaced.
pub fn still_failed(runs: &[ActionsRun], id: u64) -> bool {
    runs.iter()
        .any(|r| r.id == id && r.conclusion.as_deref() == Some("failure") && !replaced(runs, r))
}

/// The failed run problem `key` is about: at the commit a `base:` key names, else of a workflow
/// its text names, else the newest. Only runs nothing replaced count.
pub fn named_run(runs: &[ActionsRun], key: &str) -> Option<u64> {
    let id = id_of(key);
    let is_base = kind_of(key) == Some("base");
    // A cause's id starts with its commit: `<commit>.<hash>`.
    let commit = id.split('.').next().unwrap_or_default();
    let failed: Vec<&ActionsRun> = runs
        .iter()
        .filter(|r| r.conclusion.as_deref() == Some("failure") && !replaced(runs, r))
        .collect();
    let newest = |v: Vec<&ActionsRun>| v.iter().max_by_key(|r| (r.created_ms, r.id)).map(|r| r.id);
    if is_base && commit.len() >= 7 && commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return newest(
            failed
                .into_iter()
                .filter(|r| {
                    !r.sha.is_empty() && (r.sha.starts_with(commit) || commit.starts_with(&r.sha))
                })
                .collect(),
        );
    }
    let named: Vec<&ActionsRun> = failed
        .iter()
        .copied()
        .filter(|r| is_base && id.contains(&format!("{}/", r.workflow)))
        .collect();
    newest(if named.is_empty() { failed } else { named })
}

/// [`named_run`] over the runs of the project's base branch, as the CI reads now.
pub fn run_of(d: &Daemon, pid: ProjectId, key: &str) -> Option<u64> {
    let base = d.project(pid)?.base.clone();
    crate::diagcause::with_source(d, pid, |src| named_of(d, &src?.runs(&base).ok()?, key))
}

/// [`named_run`], looking first at the commits a red base's cause was last seen red at.
fn named_of(d: &Daemon, runs: &[ActionsRun], key: &str) -> Option<u64> {
    let project = project_of(key)?;
    let latest = (kind_of(key) == Some("base"))
        .then(|| crate::basecause::of_id(d, &project, &id_of(key)))
        .flatten()
        .map(|c| c.runs)
        .unwrap_or_default();
    latest
        .iter()
        .filter_map(|sha| named_run(runs, &format!("base:{project}:{sha}")))
        .max()
        .or_else(|| named_run(runs, key))
}

/// The words of `text` that may be paths.
fn paths_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "`'\"()[]<>,;:=".contains(c))
        .map(|w| w.trim_end_matches('.').trim_start_matches("./"))
        .filter(|w| w.contains('/') || w.contains('.'))
}

/// Whether a plan reads as removing or loosening a test, a limit or a gate: such a verb within a
/// few words of such a thing, in one sentence. It errs towards the owner.
pub fn loosens(text: &str) -> bool {
    const VERBS: [&str; 17] = [
        "remov",
        "delet",
        "drop",
        "disabl",
        "skip",
        "ignor",
        "loosen",
        "relax",
        "rais",
        "increas",
        "lower",
        "weaken",
        "quarantin",
        "bump",
        "extend",
        "widen",
        "allow",
    ];
    const THINGS: [&str; 12] = [
        "test",
        "assert",
        "limit",
        "timeout",
        "gate",
        "budget",
        "threshold",
        "check",
        "lint",
        "deadline",
        "guard",
        "cap",
    ];
    let text = text.to_lowercase();
    if text.contains("#[ignore") || text.contains("#[allow") {
        return true;
    }
    text.split(['\n', ';', '!', '?'])
        .flat_map(|l| l.split(". "))
        .any(|sentence| {
            let words: Vec<&str> = sentence
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|w| !w.is_empty())
                .collect();
            let at = |f: &dyn Fn(&str) -> bool| -> Vec<usize> {
                (0..words.len()).filter(|i| f(words[*i])).collect()
            };
            let verbs = at(&|w| VERBS.iter().any(|v| w.starts_with(v)));
            let things = at(&|w| {
                THINGS
                    .iter()
                    .any(|t| w == *t || w.strip_suffix('s') == Some(*t) || w == format!("{t}ed"))
            });
            verbs
                .iter()
                .any(|v| things.iter().any(|t| v != t && v.abs_diff(*t) <= 6))
        })
}

/// Why a plan stays with the owner: a protected path, or a looser test, limit or gate.
fn plan_is_the_owners(files: &[String], text: &str, protect: &[String]) -> Result<(), String> {
    for p in files.iter().map(String::as_str).chain(paths_in(text)) {
        if let Some(why) = crate::protect::protected_because(p, protect) {
            return Err(format!("`{p}` is protected ({why})"));
        }
    }
    if loosens(text) {
        return Err("the plan removes or loosens a test, a limit or a gate".into());
    }
    Ok(())
}

/// Whether the project lets a change to its rules land on review alone (`[self] holds`).
fn under_review(d: &Daemon, project: &str) -> bool {
    d.project_id_by_name(project)
        .and_then(|i| d.project(i))
        .and_then(|p| p.self_cfg.as_ref())
        .is_some_and(|c| c.holds == crate::config::Holds::Review)
}

/// The words of every plan and ticket option `o` would file.
fn plan_texts(o: &Value) -> Vec<String> {
    let mut out = vec![];
    for act in actions_of(o) {
        match act["action"].as_str().unwrap_or("none") {
            "fix" => out.extend(
                parse_parts(&act)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| format!("{}\n{}", p.title, p.plan)),
            ),
            "file_task" => out.push(format!(
                "{}\n{}",
                act["title"].as_str().unwrap_or(""),
                act["body"].as_str().unwrap_or("")
            )),
            _ => {}
        }
    }
    out
}

/// What a task filed from a plan that reads as loosening something is told.
pub const NO_WEAKENING: &str = "No test, limit or gate may be weakened to make this pass.";

/// The option of card `a` that MASON applies by itself, or why the card stays the owner's.
fn eligible(d: &Daemon, project: &str, key: &str, a: &Value) -> Result<Value, String> {
    if !(a["red_base"] == true || is_red_base(d, key)) {
        return Err("it is not a red base".into());
    }
    if crate::challenge::keeps_for_owner(a) {
        return Err("a challenge refuted the diagnosis".into());
    }
    if crate::diagnose::recommended_who(a).owner_acts() {
        return Err("the owner acts on the recommended option".into());
    }
    let o = a["options"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["recommended"].as_bool() == Some(true))
        .ok_or("no option is recommended")?;
    let protect = d
        .project_id_by_name(project)
        .and_then(|i| d.project(i))
        .and_then(|p| p.self_cfg.as_ref().map(|c| c.protect.clone()))
        .unwrap_or_default();
    // Under `holds = "review"` a change is judged as it is, at `submit_change`, not by its plan.
    let review = under_review(d, project);
    let dismissal = actions_of(o).iter().all(|x| x["action"] == "dismiss");
    for act in actions_of(o) {
        match act["action"].as_str().unwrap_or("none") {
            "rerun_ci" => {}
            "dismiss" if dismissal => {}
            "fix" => {
                for p in parse_parts(&act)? {
                    let text = format!("{}\n{}", p.title, p.plan);
                    if !review {
                        plan_is_the_owners(&p.files, &text, &protect)?;
                    }
                }
            }
            "file_task" => {
                if act["project"].as_str().is_some_and(|p| p != project) {
                    return Err("the ticket is for another project".into());
                }
                let text = format!(
                    "{}\n{}",
                    act["title"].as_str().unwrap_or(""),
                    act["body"].as_str().unwrap_or("")
                );
                if !review {
                    plan_is_the_owners(&[], &text, &protect)?;
                }
            }
            "wait_for" => {
                if !act["task"]
                    .as_u64()
                    .is_some_and(|t| open_task_of(d, project, t))
                {
                    return Err(format!("it waits for no open task of {project}"));
                }
            }
            other => return Err(format!("`{other}` is the owner's to choose")),
        }
    }
    // A second fix is never filed beside one, however the first was filed.
    let files = actions_of(o)
        .iter()
        .any(|x| x["action"] == "fix" || x["action"] == "file_task");
    let filed = files.then(|| d.world().ok()).flatten().and_then(|w| {
        crate::problems::base_work(d, &w, project, key)
            .open
            .first()
            .copied()
    });
    if let Some(t) = open_fix(d, project).or(filed) {
        return Err(format!("#{t} is fixing the red base"));
    }
    Ok(o.clone())
}

/// The red-fix marker of a fix for `key`, when the red is the project's gate.
fn red_mark(d: &Daemon, project: &str, key: &str, run: Option<u64>) -> Option<String> {
    let pid = d.project_id_by_name(project)?;
    let frozen = d
        .store
        .freezes()
        .unwrap_or_default()
        .iter()
        .any(|f| f.project == project && RED_FREEZES.contains(&f.source.as_str()));
    let gate_job = crate::ci_watch::load(d, &d.project(pid)?.id)
        .state
        .workflows
        .values()
        .flat_map(|w| w.jobs.values())
        .any(|j| j.red && j.freeze);
    if !(frozen || gate_job) {
        return None;
    }
    let base = d.project(pid)?.base.clone();
    let workflow = run.and_then(|id| {
        crate::diagcause::with_source(d, pid, |src| {
            let runs = src?.runs(&base).ok()?;
            runs.into_iter().find(|r| r.id == id).map(|r| r.workflow)
        })
    });
    Some(crate::redfix::mark_line(&crate::redfix::signature(
        workflow.as_deref().unwrap_or("base"),
        &id_of(key),
    )))
}

/// The keys of the project's red problems now; `None` when they cannot be read.
fn current_keys(d: &Daemon, project: &str) -> Option<Vec<String>> {
    d.world().ok()?;
    Some(current(d, project).into_iter().map(|p| p.key).collect())
}

/// Look once at the waiting card of diagnosis `id`: dismiss it when its problem is gone, apply its
/// recommended option when that is MASON's to do, else leave it to the owner. A card that was
/// looked at carries `auto` and is not looked at again.
pub fn settle(d: &Arc<Daemon>, id: u64) {
    if !switched_on(d) {
        return;
    }
    let _apply = lock(&APPLY);
    let Some(row) = d
        .store
        .diagnoses(Some(0))
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.id == id && r.status == "pending")
    else {
        return;
    };
    let mut a: Value = serde_json::from_str(&row.args).unwrap_or_default();
    if !a["auto"].is_null() {
        return;
    }
    let Some(key) = key_of_row(&row) else {
        return;
    };
    let Some(project) = project_of(&key) else {
        return;
    };
    let Some(keys) = current_keys(d, &project) else {
        return;
    };
    if !keys.contains(&key) {
        // The red still stands while the newest commit's runs go on: the card keeps waiting.
        if kind_of(&key) == Some("base") && crate::basecause::standing(d, &project, &id_of(&key)) {
            return;
        }
        a["auto"] = json!({"left": GONE});
        a["reason"] = json!(GONE);
        let _ = d.store.set_diagnosis_args(id, &a.to_string());
        let _ = d.store.set_diagnosis_status(id, "dismissed", now_ms());
        log(
            d,
            "problem_answered",
            &project,
            "daemon",
            &key,
            &format!("dismissed: {GONE}"),
        );
        d.poke();
        return;
    }
    let o = match eligible(d, &project, &key, &a) {
        Ok(o) => o,
        Err(why) => {
            a["auto"] = json!({"left": why});
            let _ = d.store.set_diagnosis_args(id, &a.to_string());
            return;
        }
    };
    if actions_of(&o).iter().all(|x| x["action"] == "dismiss") {
        crate::diagfollow::check_dismissal(d, id, o);
        return;
    }
    let files = actions_of(&o)
        .iter()
        .any(|x| x["action"] == "fix" || x["action"] == "file_task");
    let note = plan_texts(&o)
        .iter()
        .any(|t| loosens(t))
        .then_some(NO_WEAKENING);
    let mark = files
        .then(|| red_mark(d, &project, &key, a["run"].as_u64()))
        .flatten();
    let ask = Ask {
        project: &project,
        key: &key,
        route: Some(Route::Tasks),
        context: "",
        filing: Filing {
            priority: Priority::Urgent,
            // The text comes from a session that read CI logs.
            trust: TrustSource::OwnerAgent,
            mark,
            note,
        },
    };
    let mut done = Done::default();
    let label = o["label"].as_str().unwrap_or("").to_string();
    match carry_out(d, &row, &a, &o, &ask, &mut done) {
        Ok(()) => {
            a["auto"] = json!({"applied": true});
            a["answered"] = json!({"by": "mason", "option": label, "at": now_ms()});
            let said = done.said.join(" | ");
            store_answer(d, id, a, &done);
            log(
                d,
                "problem_answered",
                &project,
                "daemon",
                &key,
                &format!("option {label:?}: {said}"),
            );
        }
        Err((_, why)) => {
            tracing::warn!(
                key,
                "a red base's recommended option could not be applied: {why}"
            );
            a["auto"] = json!({"failed": why});
            a["fixed"] = json!(done.fixed);
            if let Some(run) = done.reran {
                a["reran"] = json!(run);
            }
            let mut lines = vec![json!(format!("MASON could not apply it: {why}"))];
            lines.extend(a["evidence_lines"].as_array().cloned().unwrap_or_default());
            a["evidence_lines"] = json!(lines);
            let _ = d.store.set_diagnosis_args(id, &a.to_string());
            if let Some(card) = crate::diagnose::build_card(id, 0, &a) {
                let _ = d.store.set_diagnosis_card(id, &card.to_string());
            }
        }
    }
    d.poke();
}

// ---- alerts: only when MASON is stuck on a red base (task 3817) ------------------------------

/// Why MASON is stuck on the red base `key`, and what the owner should do; `None` while it is not.
fn stuck_on(d: &Daemon, w: &mason_engine::World, project: &str, key: &str) -> Option<String> {
    let work = crate::problems::base_work(d, w, project, key);
    if !work.open.is_empty() || work.rerun.is_some() || running_of(d, key).is_some() {
        return None;
    }
    if let Some(row) = pending_row(d, key) {
        let a: Value = serde_json::from_str(&row.args).unwrap_or_default();
        // One MASON has not looked at yet may still be applied.
        let why = a["auto"]["left"]
            .as_str()
            .or_else(|| a["auto"]["failed"].as_str())
            .or_else(|| (!switched_on(d)).then_some("automatic fixes are off"))?;
        return Some(format!(
            "a card waits that MASON may not apply ({why}). Answer it on the project card"
        ));
    }
    // A fix that failed or asks has its own alert: no second one.
    if !work.stopped.is_empty() {
        return None;
    }
    if is_spent(d, key) {
        return Some(format!(
            "{SPENT}. Press Fix on the project card, or fix it by hand"
        ));
    }
    let rows = d.store.diagnoses(Some(0)).unwrap_or_default();
    let (cap, _) = limits(d);
    let unhelped = |r: &DiagnosisRow| crate::basecause::unhelped(d, r);
    let due = matches!(past_of(&rows, key, &unhelped), Past::Fresh | Past::Again);
    let diagnoses = d
        .project_id_by_name(project)
        .and_then(|i| d.project(i))
        .is_some_and(|p| p.diagnose);
    (diagnoses && due && spent_today(&rows, project, now_ms()) >= cap).then(|| {
        format!(
            "the {cap} diagnoses of the last day are used up and nobody is on it. Press Fix on the project card"
        )
    })
}

/// One alert for each red base problem MASON is stuck on, while it is.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let Ok(w) = d.world() else { return vec![] };
    let freezes = d.store.freezes().unwrap_or_default();
    let mut out = vec![];
    for p in d.projects().values() {
        for (key, cause) in crate::projects_view::red_base_problems(d, p, &freezes) {
            if let Some(why) = stuck_on(d, &w, &p.id, &key) {
                out.push((
                    format!("red-stuck:{key}"),
                    "needs_you".to_string(),
                    format!("{}: {cause}. MASON is stuck: {why}.", p.id),
                ));
            }
        }
    }
    out.extend(crate::diagfollow::alerts(d));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_that_loosens_something_is_seen() {
        for text in [
            "Raise the step timeout to 900 s.",
            "Delete the flaky test",
            "mark it #[ignore]",
            "Skip these checks on macOS",
        ] {
            assert!(loosens(text), "{text}");
        }
        for text in [
            "change x.rs so the build passes",
            "Fix the parser. Add a test for it.",
            "Remove the unused import in the module that the compiler names, then run the test",
        ] {
            assert!(!loosens(text), "{text}");
        }
    }

    fn row(id: u64, at: u64, args: Value, status: &str) -> DiagnosisRow {
        DiagnosisRow {
            id,
            task: 0,
            at_ms: at,
            verdict: "problem".into(),
            args: args.to_string(),
            status: status.into(),
            decided_ms: 0,
            card: String::new(),
            failed_at: 0,
        }
    }

    fn prow(id: u64, at: u64, project: &str, key: &str, owner: bool) -> DiagnosisRow {
        row(
            id,
            at,
            json!({"kind": "problem", "key": key, "project": project, "owner": owner}),
            "pending",
        )
    }

    fn cand(key: &str, state: &str) -> Cand {
        Cand {
            key: key.into(),
            kind: "x".into(),
            fix_state: state.into(),
        }
    }

    const NOW: u64 = 10 * DAY_MS;

    #[test]
    fn a_failed_release_starts_one_diagnosis_per_build() {
        let c = [cand("release:app:31", "none")];
        assert_eq!(to_start(&c, &[], "app", NOW, 6), vec!["release:app:31"]);
        // The same build again, with its diagnosis stored: nothing.
        let rows = [prow(1, NOW - 10, "app", "release:app:31", false)];
        assert!(to_start(&c, &rows, "app", NOW, 6).is_empty());
        // Listed twice in one pass: one.
        let two = [c[0].clone(), c[0].clone()];
        assert_eq!(to_start(&two, &[], "app", NOW, 6).len(), 1);
    }

    #[test]
    fn a_red_base_with_an_open_fix_task_starts_none() {
        // An open fix task makes the state `fixing`; so does a card that waits, or a session.
        for state in ["fixing", "ready", "diagnosing"] {
            let c = [cand("base:app:abc", state)];
            assert!(to_start(&c, &[], "app", NOW, 6).is_empty(), "{state}");
        }
        // Not a project problem key (a task's own row): not ours.
        let c = [cand("task:5:100", "none")];
        assert!(to_start(&c, &[], "app", NOW, 6).is_empty());
    }

    #[test]
    fn a_new_signature_is_a_new_problem() {
        let rows = [prow(1, NOW - 10, "app", "base:app:sigA", false)];
        let c = [cand("base:app:sigA", "none"), cand("base:app:sigB", "none")];
        assert_eq!(to_start(&c, &rows, "app", NOW, 6), vec!["base:app:sigB"]);
    }

    #[test]
    fn daily_cap_stops_the_seventh_auto_start() {
        let rows: Vec<DiagnosisRow> = (0..6)
            .map(|i| prow(i + 1, NOW - 1000, "app", &format!("base:app:s{i}"), false))
            .collect();
        let c = [cand("base:app:s6", "none")];
        assert!(to_start(&c, &rows, "app", NOW, 6).is_empty());
        assert!(may_start(&rows, "app", "base:app:s6", NOW, 6, false).is_err());
        // Another project's budget is its own, and yesterday's does not count.
        assert_eq!(
            to_start(&[cand("base:web:s6", "none")], &rows, "web", NOW, 6).len(),
            1
        );
        let old: Vec<DiagnosisRow> = rows
            .iter()
            .cloned()
            .map(|mut r| {
                r.at_ms = NOW - DAY_MS - 1;
                r
            })
            .collect();
        assert_eq!(to_start(&c, &old, "app", NOW, 6).len(), 1);
        // Five of six used: exactly one more.
        let five = &rows[..5];
        let many = [cand("base:app:x", "none"), cand("base:app:y", "none")];
        assert_eq!(to_start(&many, five, "app", NOW, 6).len(), 1);
    }

    #[test]
    fn owner_fix_passes_the_daily_cap() {
        let rows: Vec<DiagnosisRow> = (0..6)
            .map(|i| prow(i + 1, NOW - 1000, "app", &format!("base:app:s{i}"), false))
            .collect();
        assert!(may_start(&rows, "app", "base:app:s7", NOW, 6, false).is_err());
        assert!(may_start(&rows, "app", "base:app:s7", NOW, 6, true).is_ok());
        // Even for a key that was diagnosed before.
        assert!(may_start(&rows, "app", "base:app:s0", NOW, 6, true).is_ok());
        // And the owner's own starts are not counted against the automatic budget.
        let owners: Vec<DiagnosisRow> = (0..6)
            .map(|i| prow(i + 1, NOW - 1000, "app", &format!("base:app:o{i}"), true))
            .collect();
        assert!(may_start(&owners, "app", "base:app:new", NOW, 6, false).is_ok());
    }

    fn record_of(
        step: &str,
        reason: &str,
        errors: &[&str],
        outcome: ReleaseOutcome,
    ) -> BuildRecord {
        BuildRecord {
            id: ReleaseId(7),
            project: ProjectId(1),
            train: "app".into(),
            build: 31,
            version: "1.2.0".into(),
            tag: "v1.2.0-31".into(),
            base_sha: "abc123".into(),
            trigger: "owner".into(),
            previous_build: None,
            last_public: None,
            landed: 0,
            incoming: 0,
            log_path: String::new(),
            ci_override: String::new(),
            created_at: Timestamp(0),
            steps: vec![ReleaseStep {
                name: step.into(),
                state: ReleaseStepState::Failed,
                started_at: Timestamp(0),
                ended_at: None,
                reason: reason.into(),
            }],
            runs: vec![],
            artifacts: vec![],
            notes: String::new(),
            notes_edited: false,
            notes_lines: vec![],
            since_build: vec![],
            notes_source: String::new(),
            notes_baseline: String::new(),
            stale_for: None,
            outcome: Some(outcome),
            errors: errors.iter().map(|s| s.to_string()).collect(),
            cancel_reason: String::new(),
            visibility: ReleaseVisibility::Draft,
            observed: String::new(),
        }
    }

    #[test]
    fn release_facts_name_the_failing_step_and_class() {
        let r = record_of(
            "gate",
            "CI is red",
            &["the base is red"],
            ReleaseOutcome::FailedBeforeUpload,
        );
        let f = release_facts(&r, "log line one\nlog line two", None, "a.rs | 2 +-");
        assert_eq!(f.failing_step.as_deref(), Some("gate"));
        assert_eq!(f.class, "gate-refused");
        assert_eq!(f.gate_refusals, vec!["the base is red"]);
        let text = render_release(&f);
        assert!(text.contains("failing step: gate"), "{text}");
        assert!(text.contains("failure class: gate-refused"), "{text}");
        assert!(
            text.contains("the base is red") && text.contains("log line two"),
            "{text}"
        );
        assert!(text.contains("a.rs | 2 +-"), "{text}");
        // A build that went red in its own steps is build-red, with no gate refusal.
        let r = record_of(
            "build",
            "compile error",
            &[],
            ReleaseOutcome::FailedBeforeUpload,
        );
        let f = release_facts(&r, "", None, "");
        assert_eq!(
            (f.class.as_str(), f.failing_step.as_deref()),
            ("build-red", Some("build"))
        );
        assert!(f.gate_refusals.is_empty());
    }

    #[test]
    fn diagnosis_runs_at_the_strong_tier() {
        let none = (None, None);
        let c = Mapping::builtin("claude");
        let e = diagnosis_entry("claude", &c, none.clone());
        assert_eq!(
            (e.model.as_deref(), e.effort.as_deref()),
            (Some("opus"), Some("medium"))
        );
        // Another provider's mapping decides by its strong tier, whatever its names.
        let mut m = Mapping::default();
        m.set(
            Tier::Strong,
            Level::Medium,
            Entry {
                model: Some("big-one".into()),
                effort: Some("high".into()),
            },
            mason_definition::tiers::MapSource::ProviderFile,
        );
        let e = diagnosis_entry("other", &m, none.clone());
        assert_eq!(e.model.as_deref(), Some("big-one"));
        // The project's pair still overrides.
        let e = diagnosis_entry("other", &m, (Some("mine".into()), None));
        assert_eq!(
            (e.model.as_deref(), e.effort.as_deref()),
            (Some("mine"), Some("high"))
        );
        // The routes resolve through the same mapping.
        let deep = route_entry(&c, Route::Deep).unwrap();
        let strong = route_entry(&c, Route::Strong).unwrap();
        assert_eq!(deep, c.entry(Tier::Deep, Level::Medium));
        assert_eq!(strong, c.entry(Tier::Strong, Level::Medium));
        assert!(route_entry(&c, Route::Tasks).is_none());
    }

    #[test]
    fn fix_parts_on_the_same_files_are_refused_as_two() {
        let part =
            |t: &str, f: &[&str]| json!({"title": t, "plan": "do it", "files": f, "tests": ["t"]});
        let ok = json!({"action": "fix", "route_hint": "deep",
            "parts": [part("a", &["x.rs"]), part("b", &["y.rs"])]});
        assert_eq!(parse_parts(&ok).unwrap().len(), 2);
        let same = json!({"action": "fix", "route_hint": "deep",
            "parts": [part("a", &["x.rs", "z.rs"]), part("b", &["z.rs"])]});
        let e = parse_parts(&same).unwrap_err();
        assert!(e.contains("same files must be one part"), "{e}");
        let five = json!({"action": "fix", "route_hint": "tasks",
            "parts": (0..5).map(|i| part("p", &[&format!("f{i}.rs")])).collect::<Vec<_>>()});
        assert!(parse_parts(&five).is_err());
        let no_route = json!({"action": "fix", "parts": [part("a", &["x.rs"])]});
        assert!(parse_parts(&no_route).unwrap_err().contains("route_hint"));
    }

    #[test]
    fn keys_and_limits_read() {
        assert_eq!(kind_of("release:app:31"), Some("release"));
        assert_eq!(kind_of("task:5:1"), None);
        assert_eq!(project_of("base:app:a:b"), Some("app".into()));
        assert_eq!(id_of("base:app:a:b"), "a:b");
        assert_eq!(parse_limits("").unwrap(), (6, 2));
        assert_eq!(
            parse_limits("[diagnose]\nproblems_per_day = 9\nfix_parallel = 3\n").unwrap(),
            (9, 3)
        );
        assert!(parse_limits("[diagnose]\nbogus = 1\n").is_err());
    }
}
