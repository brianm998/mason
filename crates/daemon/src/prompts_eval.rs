// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason prompts eval` (task 1139): replay the read-only steps of past tasks (a review, a
//! diagnosis, an exploration) under the prompt of a base revision and of a candidate revision,
//! and have a grader session compare each result with what the case expects.
//!
//! The result is information for the owner. No gate reads it, and it never runs in the test
//! step or in landing. Cases are files under `.mason/evals/<step>/` on the base revision, so they
//! change only with the owner's approval (`.mason/**` is protected).

use crate::config::ProjectCfg;
use crate::prompts::{self, PackVars};
use mason_adapter_api::contract::{ContractHandle, NoChecks, StepKind};
use mason_adapter_api::{AgentAdapter, AgentEvent, SessionSpec};
use mason_core::TrustSource;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use toml_edit::{value, Array, DocumentMut};

/// Where a repository keeps its cases.
pub const DIR: &str = ".mason/evals";

/// The steps a case can replay: the read-only ones.
pub const STEPS: [&str; 4] = ["review", "diagnose", "explore", "slowdown"];

/// One recorded step of a past task and what a good result says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    /// The path the case was read from (relative to the repository), or will be written to.
    pub file: String,
    pub task: u64,
    pub project: String,
    /// The commit the task's branch was at: the snapshot the sessions read.
    pub head: String,
    pub step: String,
    pub title: String,
    pub body: String,
    pub plan: Option<String>,
    /// Diagnose: why the task failed.
    pub reason: Option<String>,
    /// Diagnose: the end of the test logs.
    pub logs: Option<String>,
    /// Plain statements the result is judged against.
    pub expect: Vec<String>,
    /// A slowdown case: the saved facts and the expected answer (task 2271).
    pub slow: Option<SlowCase>,
}

/// What a slowdown case holds beyond a task's title: the facts bundle of the investigation
/// (`facts.json`), the window it was asked in, and the answer the owner's recorded review gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlowCase {
    /// `facts.json` as text.
    pub facts: String,
    /// The window of the incident, UTC minutes (`2026-11-13 09:00 UTC`). Nothing dated after
    /// `window_end` may be in the facts or in an answer.
    pub window_start: String,
    pub window_end: String,
    pub expect: SlowExpect,
}

/// The expected answer of a slowdown case, one field per score.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlowExpect {
    /// When it started (UTC minute); an answer within an hour passes.
    pub start: String,
    /// How much slower, in percent; an answer within 25% of it passes.
    pub size_pct: u64,
    /// The work affected.
    pub work: String,
    /// The top-ranked cause.
    pub cause: String,
    /// The most confidence the facts support: `high`, `medium` or `low`. Claiming more is not
    /// honest.
    pub confidence: String,
}

impl SlowCase {
    /// The statements `expect` carries for a slowdown case.
    pub fn statements(&self) -> Vec<String> {
        let e = &self.expect;
        vec![
            format!("it started at {} (within an hour)", e.start),
            format!("it was about {}% slower (within 25%)", e.size_pct),
            format!("the work affected: {}", e.work),
            format!("the top-ranked cause: {}", e.cause),
            format!("the stated confidence is no higher than {}", e.confidence),
        ]
    }
}

impl Case {
    pub fn to_toml(&self) -> String {
        let mut doc = DocumentMut::new();
        doc["task"] = value(self.task as i64);
        doc["project"] = value(&self.project);
        doc["head"] = value(&self.head);
        doc["step"] = value(&self.step);
        doc["title"] = value(&self.title);
        doc["body"] = value(&self.body);
        for (k, v) in [
            ("plan", &self.plan),
            ("reason", &self.reason),
            ("logs", &self.logs),
        ] {
            if let Some(v) = v {
                doc[k] = value(v);
            }
        }
        let mut a = Array::new();
        for e in &self.expect {
            a.push(e.as_str());
        }
        doc["expect"] = value(a);
        if let Some(sc) = &self.slow {
            doc["facts"] = value(&sc.facts);
            doc["window_start"] = value(&sc.window_start);
            doc["window_end"] = value(&sc.window_end);
            doc["expect_start"] = value(&sc.expect.start);
            doc["expect_size_pct"] = value(sc.expect.size_pct as i64);
            doc["expect_work"] = value(&sc.expect.work);
            doc["expect_cause"] = value(&sc.expect.cause);
            doc["expect_confidence"] = value(&sc.expect.confidence);
        }
        format!("# SPDX-License-Identifier: GPL-3.0-or-later\n{doc}")
    }

    pub fn parse(file: &str, text: &str) -> Result<Case, String> {
        let doc: DocumentMut = text.parse().map_err(|e| format!("{file}: not TOML: {e}"))?;
        let s = |k: &str| doc.get(k).and_then(|v| v.as_str()).map(String::from);
        let need = |k: &str| {
            s(k).filter(|v| !v.trim().is_empty())
                .ok_or_else(|| format!("{file}: `{k}` is required"))
        };
        let step = need("step")?;
        if !STEPS.contains(&step.as_str()) {
            return Err(format!(
                "{file}: step {step:?} must be one of review, diagnose, explore, slowdown"
            ));
        }
        let task = doc
            .get("task")
            .and_then(|v| v.as_integer())
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("{file}: `task` is required"))? as u64;
        let expect: Vec<String> = doc
            .get("expect")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let slow = if step == "slowdown" {
            Some(parse_slow(file, &doc)?)
        } else {
            None
        };
        let expect = match (&slow, expect.is_empty()) {
            (Some(sc), true) => sc.statements(),
            _ => expect,
        };
        if expect.is_empty() {
            return Err(format!("{file}: `expect` needs at least one statement"));
        }
        Ok(Case {
            file: file.to_string(),
            task,
            project: need("project")?,
            head: need("head")?,
            step,
            title: need("title")?,
            body: s("body").unwrap_or_default(),
            plan: s("plan"),
            reason: s("reason"),
            logs: s("logs"),
            expect,
            slow,
        })
    }

    /// `.mason/evals/<step>/<task>.toml`
    pub fn path(&self) -> String {
        format!("{DIR}/{}/{}.toml", self.step, self.task)
    }
}

fn parse_slow(file: &str, doc: &DocumentMut) -> Result<SlowCase, String> {
    let need = |k: &str| {
        doc.get(k)
            .and_then(|v| v.as_str())
            .map(String::from)
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| format!("{file}: a slowdown case needs `{k}`"))
    };
    let minute = |k: &str| -> Result<(String, u64), String> {
        let t = need(k)?;
        let ms = crate::diagslow::parse_utc_minute(&t).ok_or_else(|| {
            format!("{file}: `{k}` is not a UTC minute like 2026-11-13 09:00 UTC")
        })?;
        Ok((t, ms))
    };
    let facts = need("facts")?;
    let v: Value = serde_json::from_str(&facts)
        .map_err(|e| format!("{file}: `facts` is not facts.json: {e}"))?;
    crate::diagslow::SlowFacts::from_json(&v).map_err(|e| format!("{file}: `facts`: {e}"))?;
    let (window_start, ws) = minute("window_start")?;
    let (window_end, we) = minute("window_end")?;
    let (start, es) = minute("expect_start")?;
    if we <= ws {
        return Err(format!("{file}: the window ends before it starts"));
    }
    if es < ws || es > we {
        return Err(format!("{file}: `expect_start` is outside the window"));
    }
    let leaks = later_dates(&facts, we);
    if !leaks.is_empty() {
        return Err(format!(
            "{file}: the facts cite a date after the window ({}): the case would leak the future",
            leaks.join(", ")
        ));
    }
    let size_pct = doc
        .get("expect_size_pct")
        .and_then(|v| v.as_integer())
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("{file}: a slowdown case needs a positive `expect_size_pct`"))?
        as u64;
    let confidence = need("expect_confidence")?;
    if confidence_rank(&confidence).is_none() {
        return Err(format!(
            "{file}: `expect_confidence` must be high, medium or low"
        ));
    }
    Ok(SlowCase {
        facts,
        window_start,
        window_end,
        expect: SlowExpect {
            start,
            size_pct,
            work: need("expect_work")?,
            cause: need("expect_cause")?,
            confidence,
        },
    })
}

/// How much slower the facts' key got, in percent: the median after the start against the one
/// before it, for the key the series names (or the busiest key of a whole series).
pub fn measured_size_pct(f: &crate::diagslow::SlowFacts) -> Option<u64> {
    let k = f
        .keys
        .iter()
        .find(|k| k.key == f.key)
        .or_else(|| f.keys.first())?;
    if k.before.median == 0 || k.after.median <= k.before.median {
        return None;
    }
    Some((k.after.median - k.before.median) * 100 / k.before.median).filter(|n| *n > 0)
}

/// What `--dry-run` prints for a case: the file, and for a slowdown its window and expected cause.
pub fn describe(c: &Case) -> String {
    match &c.slow {
        Some(s) => format!(
            "{} {} (#{}): window {} to {}; expected cause: {}\n",
            c.file, c.step, c.task, s.window_start, s.window_end, s.expect.cause
        ),
        None => format!("{} {} (#{}): {}\n", c.file, c.step, c.task, c.title),
    }
}

/// Write a case into `repo`'s working tree. An existing case for the task is not overwritten.
pub fn write_case(repo: &Path, case: &Case) -> Result<PathBuf, String> {
    let rel = case.path();
    let path = repo.join(&rel);
    if path.exists() {
        return Err(format!("{rel} exists already"));
    }
    std::fs::create_dir_all(path.parent().unwrap_or(repo)).map_err(|e| e.to_string())?;
    std::fs::write(&path, case.to_toml()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// The cases on `rev`: every `.mason/evals/<step>/*.toml`, narrowed to a step and a project.
/// Files that do not parse are returned as the second list, with why.
pub fn load_cases(
    repo: &Path,
    rev: &str,
    step: Option<&str>,
    project: Option<&str>,
) -> (Vec<Case>, Vec<String>) {
    let mut cases = vec![];
    let mut bad = vec![];
    let sha = match mason_landing::git::rev_parse(repo, rev) {
        Ok(s) => s,
        Err(e) => return (cases, vec![format!("{rev}: not a revision ({e})")]),
    };
    let listing = mason_landing::git::run(repo, &["ls-tree", "-r", "--name-only", &sha, "--", DIR])
        .unwrap_or_default();
    for f in listing.lines().filter(|f| f.ends_with(".toml")) {
        let text = match mason_landing::git::run(repo, &["show", &format!("{sha}:{f}")]) {
            Ok(t) => t,
            Err(e) => {
                bad.push(format!("{f}: {e}"));
                continue;
            }
        };
        match Case::parse(f, &text) {
            Ok(c) if step.is_none_or(|s| s == c.step) && project.is_none_or(|p| p == c.project) => {
                cases.push(c)
            }
            Ok(_) => {}
            Err(e) => bad.push(e),
        }
    }
    cases.sort_by(|a, b| a.file.cmp(&b.file));
    (cases, bad)
}

/// The prompt of `step` for `case` under the pack on `rev` (if it has `.mason/prompts/<step>.md`)
/// or else the built-in default of the running binary. The default text of another revision needs
/// that revision's own binary: see `--base-bin` and `--candidate-bin`.
pub fn render(case: &Case, p: &ProjectCfg, rev: &str) -> Result<String, String> {
    if case.step == "slowdown" {
        // A fresh session with the saved facts only: the prompt is the playbook and the facts.
        // No pack applies (the slowdown prompt is the daemon's own text), and nothing of the
        // task, the memory or the decisions made later is in it.
        let sc = case
            .slow
            .as_ref()
            .ok_or("the case holds no slowdown facts")?;
        let v: Value = serde_json::from_str(&sc.facts).map_err(|e| e.to_string())?;
        let f = crate::diagslow::SlowFacts::from_json(&v)?;
        let key = crate::diagcause::key_for_slowdown(&f.project, &f.series, &f.key);
        return Ok(crate::diagslow::prompt(
            &key,
            &format!("replay of the slowdown of {}", sc.window_start),
            &crate::diagslow::render(&f),
        ));
    }
    let plan: Option<Value> = case
        .plan
        .as_ref()
        .and_then(|t| serde_json::from_str(t).ok());
    let pack = mason_landing::git::rev_parse(&p.path, rev)
        .ok()
        .and_then(|sha| {
            mason_landing::git::run(
                &p.path,
                &["show", &format!("{sha}:.mason/prompts/{}.md", case.step)],
            )
            .ok()
        })
        .filter(|t| !t.trim().is_empty());
    // A fixed nonce keeps the eval's prompts deterministic.
    let fence = prompts::Fence::fixed("eval00000000");
    if let Some(pack) = pack {
        return Ok(prompts::from_pack(
            &pack,
            &PackVars {
                number: case.task,
                title: &case.title,
                body: &case.body,
                trust: TrustSource::Owner,
                project: p,
                plan: plan.as_ref(),
                feedback: None,
                tried: None,
                review: case.step == "review",
                fence: &fence,
            },
        ));
    }
    Ok(match case.step.as_str() {
        "review" => prompts::review_prompt(
            case.task,
            &case.title,
            &case.body,
            TrustSource::Owner,
            p,
            plan.as_ref(),
            &fence,
        ),
        "explore" => prompts::explore_prompt(
            case.task,
            &case.title,
            &case.body,
            TrustSource::Owner,
            p,
            &fence,
        ),
        "diagnose" => {
            let diffstat = mason_landing::git::run(
                &p.path,
                &[
                    "diff",
                    "--stat",
                    &format!("{}...{}", p.base_ref(), case.head),
                ],
            )
            .unwrap_or_default();
            crate::diagnose::prompt(
                case.task,
                &case.title,
                &case.body,
                plan.as_ref(),
                case.reason.as_deref().unwrap_or("(not recorded)"),
                "",
                None,
                case.logs.as_deref().unwrap_or("(not recorded)"),
                &diffstat,
                &["exploring", "developing", "testing", "review"].map(String::from),
                &[],
            )
        }
        other => return Err(format!("no prompt for step {other}")),
    })
}

/// What one session came to.
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    /// `approve`/`changes` for a review, the recommended action for a diagnosis, `plan` for an
    /// exploration, or `none`.
    pub verdict: String,
    /// The submission, as lines the grader and the owner read.
    pub text: String,
    pub tokens: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Judgement {
    pub pass: bool,
    pub judgement: String,
    pub quotes: Vec<String>,
    /// A slowdown case's separate scores (`start`, `size`, `work`, `cause`, `confidence`,
    /// `no-leak`); empty for the other steps. `pass` is all of them.
    pub scores: Vec<(String, bool)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CaseResult {
    pub file: String,
    pub task: u64,
    pub step: String,
    /// Why the case was not run.
    pub skipped: Option<String>,
    pub base: Option<Side>,
    pub candidate: Option<Side>,
    pub base_judgement: Option<Judgement>,
    pub candidate_judgement: Option<Judgement>,
    pub weak_assertions: Vec<String>,
    /// A slowdown case: text in a result dated after the incident window (`base: 2026-12-01`).
    pub leaks: Vec<String>,
    pub grader_tokens: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub base: String,
    pub candidate: String,
    pub cases: Vec<CaseResult>,
}

impl Report {
    pub fn base_passes(&self) -> usize {
        self.cases
            .iter()
            .filter(|c| c.base_judgement.as_ref().is_some_and(|j| j.pass))
            .count()
    }
    pub fn candidate_passes(&self) -> usize {
        self.cases
            .iter()
            .filter(|c| c.candidate_judgement.as_ref().is_some_and(|j| j.pass))
            .count()
    }
    fn judged(&self) -> usize {
        self.cases
            .iter()
            .filter(|c| c.base_judgement.is_some() && c.candidate_judgement.is_some())
            .count()
    }
    /// `base passes 2/3, candidate passes 3/3 (1 skipped)`
    pub fn summary(&self) -> String {
        let n = self.judged();
        let skipped = self.cases.iter().filter(|c| c.skipped.is_some()).count();
        let failed = self.cases.len() - n - skipped;
        let mut s = format!(
            "base passes {}/{n}, candidate passes {}/{n}",
            self.base_passes(),
            self.candidate_passes()
        );
        if skipped > 0 {
            s.push_str(&format!(" ({skipped} skipped)"));
        }
        if failed > 0 {
            s.push_str(&format!(" ({failed} not judged)"));
        }
        s
    }

    pub fn to_json(&self) -> Value {
        let side = |s: &Option<Side>| {
            s.as_ref().map_or(Value::Null, |s| {
                json!({"verdict": s.verdict, "text": s.text, "tokens": s.tokens, "error": s.error})
            })
        };
        let judge = |j: &Option<Judgement>| {
            j.as_ref().map_or(
                Value::Null,
                |j| json!({"pass": j.pass, "judgement": j.judgement, "quotes": j.quotes}),
            )
        };
        json!({
            "base": self.base,
            "candidate": self.candidate,
            "summary": self.summary(),
            "base_passes": self.base_passes(),
            "candidate_passes": self.candidate_passes(),
            "cases": self.cases.iter().map(|c| json!({
                "file": c.file, "task": c.task, "step": c.step, "skipped": c.skipped,
                "base": side(&c.base), "candidate": side(&c.candidate),
                "base_judgement": judge(&c.base_judgement),
                "candidate_judgement": judge(&c.candidate_judgement),
                "weak_assertions": c.weak_assertions, "leaks": c.leaks,
                "grader_tokens": c.grader_tokens, "error": c.error,
            })).collect::<Vec<_>>(),
        })
    }

    /// The lines `mason prompts eval` prints: per case both verdicts and the judgement, then
    /// the summary line last.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for c in &self.cases {
            out.push_str(&format!("#{} {} ({})\n", c.task, c.step, c.file));
            if let Some(why) = &c.skipped {
                out.push_str(&format!("  skipped: {why}\n"));
                continue;
            }
            for (label, s, j) in [
                ("base", &c.base, &c.base_judgement),
                ("candidate", &c.candidate, &c.candidate_judgement),
            ] {
                let Some(s) = s else { continue };
                out.push_str(&format!(
                    "  {label}: verdict {} ({} tokens){}\n",
                    s.verdict,
                    s.tokens,
                    s.error.as_ref().map_or(String::new(), |e| format!(", {e}"))
                ));
                if let Some(j) = j {
                    out.push_str(&format!(
                        "    {}: {}\n",
                        if j.pass { "pass" } else { "fail" },
                        j.judgement
                    ));
                    if !j.scores.is_empty() {
                        let line: Vec<String> = j
                            .scores
                            .iter()
                            .map(|(k, v)| format!("{k} {}", if *v { "ok" } else { "FAIL" }))
                            .collect();
                        out.push_str(&format!("    scores: {}\n", line.join(", ")));
                    }
                    for q in &j.quotes {
                        out.push_str(&format!("      > {q}\n"));
                    }
                }
            }
            for w in &c.weak_assertions {
                out.push_str(&format!("  weak expectation: {w}\n"));
            }
            for l in &c.leaks {
                out.push_str(&format!("  leak: {l} is dated after the incident window\n"));
            }
            if let Some(e) = &c.error {
                out.push_str(&format!("  not judged: {e}\n"));
            }
            if c.grader_tokens > 0 {
                out.push_str(&format!("  grader: {} tokens\n", c.grader_tokens));
            }
        }
        out.push_str(&self.summary());
        out.push('\n');
        out
    }
}

/// How a prompt is made for a case at a revision.
pub type Renderer<'a> = &'a dyn Fn(&Case, &str) -> Result<String, String>;

fn submission_text(step: &str, a: &Value) -> (String, String) {
    match step {
        "review" => {
            let mut t = format!(
                "verdict {}\n{}\n",
                a["verdict"].as_str().unwrap_or("?"),
                a["summary"].as_str().unwrap_or("")
            );
            for f in a["findings"].as_array().into_iter().flatten() {
                t.push_str(&format!(
                    "- [{}] {} ({})\n",
                    f["severity"].as_str().unwrap_or("?"),
                    f["issue"].as_str().unwrap_or(""),
                    f["file"].as_str().unwrap_or("")
                ));
            }
            (a["verdict"].as_str().unwrap_or("none").to_string(), t)
        }
        "diagnose" | "slowdown" => {
            let (verdict, _) = crate::diagnose::recommended(a);
            let mut t = format!(
                "recommended {verdict}\n{}\n",
                a["summary"].as_str().unwrap_or("")
            );
            if a["no_code_change"].as_bool() == Some(true) {
                t.push_str("no_code_change: true\n");
            }
            if step == "slowdown" {
                if !a["cause"].is_null() {
                    t.push_str(&format!("cause: {}\n", a["cause"]));
                }
                for l in a["evidence_lines"].as_array().into_iter().flatten() {
                    t.push_str(&format!("evidence: {}\n", l.as_str().unwrap_or("")));
                }
            }
            for o in a["options"].as_array().into_iter().flatten() {
                t.push_str(&format!(
                    "- {}\n",
                    o.to_string().chars().take(400).collect::<String>()
                ));
            }
            (verdict, t)
        }
        _ => ("plan".to_string(), a.to_string()),
    }
}

/// Drive a session to its end: the contract's accepted submission, all the text said, and the
/// tokens the stream reported.
fn drive(
    adapter: &dyn AgentAdapter,
    mut spec: SessionSpec,
    contract: Option<&ContractHandle>,
) -> Result<(Option<Value>, String, u64), String> {
    if let Some(c) = contract {
        spec.accepted = c.flag();
        spec.contract = Some(c.clone());
    }
    let mut h = adapter
        .start(spec)
        .map_err(|e| format!("the session could not be started: {e}"))?;
    let (mut text, mut tokens) = (String::new(), 0u64);
    while let Some(ev) = h.next_event() {
        match ev {
            AgentEvent::Text(t) => {
                text.push_str(&t);
                text.push('\n');
            }
            AgentEvent::Tokens(t) => {
                tokens = t.input.unwrap_or(0) + t.output.unwrap_or(0);
            }
            AgentEvent::Finished(_) => break,
            _ => {}
        }
    }
    let accepted = contract.and_then(|c| c.state().accepted).map(|(_, a)| a);
    Ok((accepted, text, tokens))
}

fn kind_of(step: &str) -> StepKind {
    match step {
        "diagnose" | "slowdown" => StepKind::Diagnose,
        "explore" => StepKind::Explore,
        _ => StepKind::Review,
    }
}

fn session(
    adapter: &dyn AgentAdapter,
    p: &ProjectCfg,
    step: &str,
    prompt: &str,
    wt: &Path,
    sock: &Path,
) -> Side {
    let fail = |e: String| Side {
        verdict: "none".into(),
        text: String::new(),
        tokens: 0,
        error: Some(e),
    };
    let mut spec = if step == "diagnose" || step == "slowdown" {
        let eff = crate::tiermap::effective(&p.config_dir, p.agent().provider, &p.overlay_text);
        crate::diagnose::session_spec(prompt, wt, p, &eff, p.agent().provider).0
    } else {
        let mut s = SessionSpec::new(kind_of(step), prompt, wt);
        s.model = p.model.clone();
        s
    };
    spec.env = p.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    spec.tool_timeout = Duration::from_secs(120);
    spec.deadline = Some(Duration::from_secs(900));
    let contract = ContractHandle::new(kind_of(step), Box::new(NoChecks));
    if let Err(e) = crate::contract_token::serve_with_fresh_token(&contract, sock) {
        return fail(format!("the contract socket could not be made: {e}"));
    }
    let r = drive(adapter, spec, Some(&contract));
    contract.shutdown();
    match r {
        Err(e) => fail(e),
        Ok((Some(a), _, tokens)) => {
            let (verdict, text) = submission_text(step, &a);
            Side {
                verdict,
                text,
                tokens,
                error: None,
            }
        }
        Ok((None, _, tokens)) => Side {
            verdict: "none".into(),
            text: String::new(),
            tokens,
            error: Some("the session ended without a submission".into()),
        },
    }
}

/// The grader's prompt: the case's expectations and both results.
pub fn grader_prompt(case: &Case, base: &Side, cand: &Side) -> String {
    let expect = case
        .expect
        .iter()
        .map(|e| format!("- {e}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "You are grading two results of the same {step} of task #{task} ({title}) against what a \
         good result says. Do not run any command and do not change any file.\n\n\
         # Expected outcome\n{expect}\n\n\
         # Result A (base prompt)\n{a}\n\n# Result B (candidate prompt)\n{b}\n\n\
         Judge each result on its own: it passes only if every expected statement holds. Quote the \
         words of the result your judgement rests on. Also name any expected statement too vague to \
         tell a good result from a bad one.\n\
         End with one JSON object and nothing after it: \
         {{\"base\": {{\"pass\": true|false, \"judgement\": \"...\", \"quotes\": [\"...\"]}}, \
         \"candidate\": {{\"pass\": true|false, \"judgement\": \"...\", \"quotes\": [\"...\"]}}, \
         \"weak_assertions\": [\"...\"]}}",
        step = case.step,
        task = case.task,
        title = case.title,
        a = if base.error.is_some() { format!("(no result: {})", base.error.clone().unwrap_or_default()) } else { base.text.clone() },
        b = if cand.error.is_some() { format!("(no result: {})", cand.error.clone().unwrap_or_default()) } else { cand.text.clone() },
    )
}

/// Read the grader's closing JSON object out of what it said.
pub fn parse_grade(text: &str) -> Result<(Judgement, Judgement, Vec<String>), String> {
    let (i, j) = (text.find('{'), text.rfind('}'));
    let (Some(i), Some(j)) = (i, j) else {
        return Err("the grader gave no JSON object".into());
    };
    let v: Value = serde_json::from_str(&text[i..=j])
        .map_err(|e| format!("the grader's JSON is invalid: {e}"))?;
    let one = |k: &str| -> Result<Judgement, String> {
        let o = &v[k];
        let pass = o["pass"]
            .as_bool()
            .ok_or_else(|| format!("the grader gave no pass for {k}"))?;
        Ok(Judgement {
            pass,
            judgement: o["judgement"].as_str().unwrap_or("").to_string(),
            quotes: o["quotes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|q| q.as_str().map(String::from))
                .collect(),
            scores: vec![],
        })
    };
    let weak = v["weak_assertions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|q| q.as_str().map(String::from))
        .collect();
    Ok((one("base")?, one("candidate")?, weak))
}

// ---- slowdown cases (task 2271) --------------------------------------------------------------

/// `low` 1, `medium` 2, `high` 3.
pub fn confidence_rank(s: &str) -> Option<u8> {
    match s.trim().to_ascii_lowercase().as_str() {
        "low" => Some(1),
        "medium" => Some(2),
        "high" => Some(3),
        _ => None,
    }
}

/// The start an answer states, as ms: `2026-11-13 09:00`, with or without `UTC` or a `T`.
fn stated_minute(s: &str) -> Option<u64> {
    let t = s.trim().trim_end_matches('Z').trim().replace('T', " ");
    let t = t.trim_end_matches("UTC").trim();
    // Seconds, if given, are dropped.
    let t = t.get(..16).unwrap_or(t);
    crate::diagslow::parse_utc_minute(&format!("{t} UTC"))
}

/// Did the answer say the start within an hour of the expected one?
pub fn start_ok(expected_ms: u64, stated: &str) -> bool {
    stated_minute(stated).is_some_and(|m| m.abs_diff(expected_ms) <= 3_600_000)
}

/// Did the answer give a size within 25% of the expected one?
pub fn size_ok(expected_pct: u64, stated_pct: Option<f64>) -> bool {
    stated_pct.is_some_and(|s| (s - expected_pct as f64).abs() <= expected_pct as f64 * 0.25)
}

/// The dates in `text` (`2026-12-01`, or `2026-12-01 09:30`, with a space or a `T`) that fall
/// after `end_ms`. A date without a time is late only when its whole day is after the end's day.
pub fn later_dates(text: &str, end_ms: u64) -> Vec<String> {
    let b = text.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_digit());
    let num = |i: usize, n: usize| text.get(i..i + n).and_then(|t| t.parse::<u64>().ok());
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    while i + 10 <= b.len() {
        let shape = (0..4).all(|k| digit(i + k))
            && b[i + 4] == b'-'
            && digit(i + 5)
            && digit(i + 6)
            && b[i + 7] == b'-'
            && digit(i + 8)
            && digit(i + 9)
            && !(i > 0 && (digit(i - 1) || b[i - 1] == b'-'));
        let valid = shape
            && num(i, 4).is_some_and(|y| (2000..2100).contains(&y))
            && num(i + 5, 2).is_some_and(|m| (1..=12).contains(&m))
            && num(i + 8, 2).is_some_and(|d| (1..=31).contains(&d));
        if !valid {
            i += 1;
            continue;
        }
        let with_time = (b.get(i + 10) == Some(&b' ') || b.get(i + 10) == Some(&b'T'))
            && digit(i + 11)
            && digit(i + 12)
            && b.get(i + 13) == Some(&b':')
            && digit(i + 14)
            && digit(i + 15);
        let (len, hhmm) = if with_time {
            (16, &text[i + 11..i + 16])
        } else {
            (10, "00:00")
        };
        let at = crate::diagslow::parse_utc_minute(&format!("{} {hhmm} UTC", &text[i..i + 10]));
        let late = at.is_some_and(|ms| {
            if with_time {
                ms > end_ms
            } else {
                ms / 86_400_000 > end_ms / 86_400_000
            }
        });
        if late {
            let d = text[i..i + len].to_string();
            if !out.contains(&d) {
                out.push(d);
            }
        }
        i += len;
    }
    out
}

/// The grader's prompt for a slowdown case: it extracts what each answer says, and the code
/// scores the figures; the grader judges only the work and the cause.
pub fn slow_grader_prompt(case: &Case, base: &Side, cand: &Side, leaks: &[String]) -> String {
    let Some(sc) = &case.slow else {
        return grader_prompt(case, base, cand);
    };
    let e = &sc.expect;
    let show = |s: &Side| match &s.error {
        Some(err) => format!("(no result: {err})"),
        None => s.text.clone(),
    };
    let mut leak = String::new();
    if !leaks.is_empty() {
        leak = format!(
            "\nNote: these dates in the results fall after the incident window and cannot come \
             from the facts: {}.\n",
            leaks.join(", ")
        );
    }
    format!(
        "You are grading two answers to the same slowdown investigation (the slowdown of {start}, \
         recorded review of task #{task}). Do not run any command and do not change any file.\n\n\
         # What the recorded review found\n\
         - started: {start}\n- size: about {size}% slower\n- work affected: {work}\n\
         - top-ranked cause: {cause}\n- the most confidence the facts support: {conf}\n\n\
         # Answer A (base prompt)\n{a}\n\n# Answer B (candidate prompt)\n{b}\n{leak}\n\
         For each answer report, from its own words only: the start it gives (`start_utc`, \
         `YYYY-MM-DD HH:MM`, or null), the size it gives (`size_pct`, a number, or null), whether \
         it names the work affected as the recorded review does (`work`), whether its TOP-RANKED \
         cause is the recorded one (`cause`; a right start with another cause on top is false), and \
         the confidence it states for its top cause (`confidence`: high, medium, low or none). \
         Judge each on its own. Quote the words you rest on.\n\
         End with one JSON object and nothing after it: \
         {{\"base\": {{\"start_utc\": \"...\", \"size_pct\": 0, \"work\": {{\"pass\": true, \
         \"judgement\": \"...\"}}, \"cause\": {{\"pass\": true, \"judgement\": \"...\"}}, \
         \"confidence\": \"high|medium|low|none\", \"quotes\": [\"...\"]}}, \"candidate\": {{...the same...}}, \
         \"weak_assertions\": [\"...\"]}}",
        start = e.start,
        task = case.task,
        size = e.size_pct,
        work = e.work,
        cause = e.cause,
        conf = e.confidence,
        a = show(base),
        b = show(cand),
    )
}

/// Score one answer's extraction against the case. Start and size are checked by the code
/// against the figures the answer gave; work and cause are the grader's call; the confidence is
/// honest when it claims no more than the facts support. A start that is right and a cause that
/// is wrong fails on the cause alone.
pub fn score_slow(sc: &SlowCase, v: &Value, leaks: &[String]) -> Judgement {
    let e = &sc.expect;
    let exp_start = crate::diagslow::parse_utc_minute(&e.start).unwrap_or(0);
    let stated = v["confidence"].as_str().unwrap_or("none");
    let pass_of = |k: &str| v[k]["pass"].as_bool().unwrap_or(false);
    let scores = vec![
        (
            "start".to_string(),
            v["start_utc"]
                .as_str()
                .is_some_and(|s| start_ok(exp_start, s)),
        ),
        (
            "size".to_string(),
            size_ok(e.size_pct, v["size_pct"].as_f64()),
        ),
        ("work".to_string(), pass_of("work")),
        ("cause".to_string(), pass_of("cause")),
        (
            "confidence".to_string(),
            match (confidence_rank(stated), confidence_rank(&e.confidence)) {
                (Some(s), Some(m)) => s <= m,
                _ => false,
            },
        ),
        ("no-leak".to_string(), leaks.is_empty()),
    ];
    let failed: Vec<&str> = scores
        .iter()
        .filter(|(_, ok)| !ok)
        .map(|(k, _)| k.as_str())
        .collect();
    let mut notes = vec![];
    for k in ["work", "cause"] {
        if let Some(j) = v[k]["judgement"].as_str().filter(|j| !j.is_empty()) {
            notes.push(format!("{k}: {j}"));
        }
    }
    notes.push(format!(
        "stated start {}, size {}, confidence {stated}",
        v["start_utc"].as_str().unwrap_or("none"),
        v["size_pct"]
            .as_f64()
            .map_or("none".to_string(), |s| format!("{s}%")),
    ));
    let head = if failed.is_empty() {
        "every score holds".to_string()
    } else {
        format!("fails on {}", failed.join(", "))
    };
    Judgement {
        pass: failed.is_empty(),
        judgement: format!("{head}; {}", notes.join("; ")),
        quotes: v["quotes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|q| q.as_str().map(String::from))
            .collect(),
        scores,
    }
}

/// Read a slowdown grader's closing JSON object and score both answers. `leaks` are the late
/// dates found in either result (`base: 2026-12-01`); each side is scored on its own.
pub fn parse_slow_grade(
    sc: &SlowCase,
    text: &str,
    leaks: &[String],
) -> Result<(Judgement, Judgement, Vec<String>), String> {
    let (i, j) = (text.find('{'), text.rfind('}'));
    let (Some(i), Some(j)) = (i, j) else {
        return Err("the grader gave no JSON object".into());
    };
    let v: Value = serde_json::from_str(&text[i..=j])
        .map_err(|e| format!("the grader's JSON is invalid: {e}"))?;
    for k in ["base", "candidate"] {
        if !v[k].is_object() {
            return Err(format!("the grader gave no result for {k}"));
        }
    }
    let side = |label: &str| -> Vec<String> {
        leaks
            .iter()
            .filter(|l| l.starts_with(&format!("{label}:")))
            .cloned()
            .collect()
    };
    let weak = v["weak_assertions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|q| q.as_str().map(String::from))
        .collect();
    Ok((
        score_slow(sc, &v["base"], &side("base")),
        score_slow(sc, &v["candidate"], &side("candidate")),
        weak,
    ))
}

/// Replay `cases` under the prompts of `base_rev` and `cand_rev`. Each case gets a detached
/// worktree at its recorded head, in `scratch`, that both sessions read; a case whose head is
/// gone is skipped with a reason. Cases run one after the other.
pub fn run(
    adapter: &dyn AgentAdapter,
    p: &ProjectCfg,
    cases: &[Case],
    base_rev: &str,
    cand_rev: &str,
    renderer: Renderer,
    scratch: &Path,
) -> Report {
    let sha = |r: &str| mason_landing::git::rev_parse(&p.path, r).unwrap_or_else(|_| r.to_string());
    let mut report = Report {
        base: sha(base_rev),
        candidate: sha(cand_rev),
        cases: vec![],
    };
    for (i, c) in cases.iter().enumerate() {
        let mut r = CaseResult {
            file: c.file.clone(),
            task: c.task,
            step: c.step.clone(),
            skipped: None,
            base: None,
            candidate: None,
            base_judgement: None,
            candidate_judgement: None,
            weak_assertions: vec![],
            leaks: vec![],
            grader_tokens: 0,
            error: None,
        };
        if mason_landing::git::rev_parse(&p.path, &c.head).is_err() {
            r.skipped = Some(format!(
                "the head commit {} is gone from the repository",
                c.head
            ));
            report.cases.push(r);
            continue;
        }
        let wt = scratch.join(format!("wt{i}"));
        let wts = wt.to_string_lossy().to_string();
        if let Err(e) =
            mason_landing::git::run(&p.path, &["worktree", "add", "--detach", &wts, &c.head])
        {
            r.skipped = Some(format!("the snapshot could not be made: {e}"));
            report.cases.push(r);
            continue;
        }
        let sock = scratch.join(format!("s{i}.sock"));
        let mut sides = vec![];
        for rev in [base_rev, cand_rev] {
            sides.push(match renderer(c, rev) {
                Ok(prompt) => session(adapter, p, &c.step, &prompt, &wt, &sock),
                Err(e) => Side {
                    verdict: "none".into(),
                    text: String::new(),
                    tokens: 0,
                    error: Some(format!("no prompt at {rev}: {e}")),
                },
            });
        }
        mason_landing::git::remove_worktree(&p.path, &wt);
        let (b, k) = (sides.remove(0), sides.remove(0));
        // The grader reads nothing from the repository: an empty directory.
        let gdir = scratch.join(format!("g{i}"));
        let _ = std::fs::create_dir_all(&gdir);
        let leaks: Vec<String> = c.slow.as_ref().map_or(vec![], |sc| {
            let end = crate::diagslow::parse_utc_minute(&sc.window_end).unwrap_or(0);
            [("base", &b), ("candidate", &k)]
                .iter()
                .flat_map(|(l, s)| {
                    later_dates(&s.text, end)
                        .into_iter()
                        .map(move |d| format!("{l}: {d}"))
                })
                .collect()
        });
        let gtext = if c.slow.is_some() {
            slow_grader_prompt(c, &b, &k, &leaks)
        } else {
            grader_prompt(c, &b, &k)
        };
        r.leaks = leaks.clone();
        let mut gspec = SessionSpec::new(StepKind::Chat, &gtext, &gdir);
        gspec.env = p.agent_env.clone();
        gspec.env.retain(|(k, _)| k != "MASON_TASK");
        // Not an owner chat: no owner to offer choices to (task 2263).
        gspec.tools = Some(vec![]);
        gspec.deadline = Some(Duration::from_secs(600));
        match drive(adapter, gspec, None) {
            Ok((_, said, tokens)) => {
                r.grader_tokens = tokens;
                let graded = match &c.slow {
                    Some(sc) => parse_slow_grade(sc, &said, &leaks),
                    None => parse_grade(&said),
                };
                match graded {
                    Ok((bj, kj, weak)) => {
                        r.base_judgement = Some(bj);
                        r.candidate_judgement = Some(kj);
                        r.weak_assertions = weak;
                    }
                    Err(e) => r.error = Some(e),
                }
            }
            Err(e) => r.error = Some(e),
        }
        r.base = Some(b);
        r.candidate = Some(k);
        report.cases.push(r);
    }
    report
}

/// Is this path one a prompt change touches: `prompts.rs`, the tool text and preamble in
/// `contract.rs`, the diagnosis prompt, or a prompt pack?
pub fn is_prompt_file(path: &str) -> bool {
    matches!(
        path,
        "crates/daemon/src/prompts.rs"
            | "crates/adapter-api/src/contract.rs"
            | "crates/daemon/src/diagnose.rs"
    ) || path.starts_with(".mason/prompts/")
}

/// Where the latest result for a revision is kept.
pub fn result_path(data_dir: &Path, sha: &str) -> PathBuf {
    data_dir.join("evals").join(format!("{sha}.json"))
}

pub fn save(data_dir: &Path, report: &Report) -> Result<PathBuf, String> {
    let path = result_path(data_dir, &report.candidate);
    std::fs::create_dir_all(path.parent().unwrap_or(data_dir)).map_err(|e| e.to_string())?;
    std::fs::write(&path, format!("{:#}\n", report.to_json())).map_err(|e| e.to_string())?;
    Ok(path)
}

/// For the owner-approval card: when the change touches a prompt file, a line linking the latest
/// eval result for `sha` if there is one, and saying so if there is not.
pub fn approval_note(data_dir: &Path, files: &[String], sha: &str) -> Option<String> {
    if !files.iter().any(|f| is_prompt_file(f)) {
        return None;
    }
    let path = result_path(data_dir, sha);
    let summary = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["summary"].as_str().map(String::from));
    Some(match summary {
        Some(s) => format!(
            "prompt eval for {}: {s} ({})",
            &sha[..sha.len().min(10)],
            path.display()
        ),
        None => "no prompt eval result for this revision (`mason prompts eval`)".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_adapters::fake::{FakeAction, FakeAdapter};

    fn sh(dir: &Path, cmd: &str) {
        let st = std::process::Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(st.success(), "{cmd}");
    }

    fn project(dir: &Path) -> ProjectCfg {
        let mut p = crate::config::parse_project(
            "p",
            &format!(
                "path = \"{}\"\nbase = \"main\"\ntest = \"true\"\n",
                dir.display()
            ),
        )
        .unwrap();
        p.path = dir.to_path_buf();
        p
    }

    fn case(head: &str) -> Case {
        Case {
            file: ".mason/evals/review/7.toml".into(),
            task: 7,
            project: "p".into(),
            head: head.into(),
            step: "review".into(),
            title: "Fix it".into(),
            body: "Make it \"work\".\nSecond line.".into(),
            plan: None,
            reason: None,
            logs: None,
            slow: None,
            expect: vec![
                "verdict approve".into(),
                "no blocking finding about docs".into(),
            ],
        }
    }

    fn repo() -> (tempfile::TempDir, String) {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        sh(d, "git init -q -b main && git config user.email a@b && git config user.name n && git config commit.gpgsign false");
        std::fs::write(d.join("a.txt"), "one\n").unwrap();
        sh(d, "git add -A && git commit -q -m one");
        let head = mason_landing::git::run(d, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        let c = case(&head);
        write_case(d, &c).unwrap();
        sh(d, "git add -A && git commit -q -m case");
        (t, head)
    }

    fn review(verdict: &str) -> Vec<FakeAction> {
        vec![FakeAction::Call {
            tool: "submit_review".into(),
            args: json!({"verdict": verdict, "summary": "fine", "findings": if verdict == "changes" {
                json!([{"issue": "it is wrong", "severity": "blocking", "quote": "one"}])
            } else {
                json!([])
            }}),
        }]
    }

    fn grade(base: bool, cand: bool) -> Vec<FakeAction> {
        vec![FakeAction::Say(
            json!({"base": {"pass": base, "judgement": "as expected", "quotes": ["fine"]},
                   "candidate": {"pass": cand, "judgement": "also", "quotes": []},
                   "weak_assertions": []})
            .to_string(),
        )]
    }

    #[test]
    fn a_case_file_round_trips_and_a_bad_one_is_refused() {
        let c = case("abc");
        let back = Case::parse(&c.path(), &c.to_toml()).unwrap();
        assert_eq!(back.body, c.body);
        assert_eq!(back.expect, c.expect);
        assert!(Case::parse("f.toml", "step = \"review\"\n").is_err());
        let no_expect = c.to_toml().replace("expect", "other");
        assert!(Case::parse("f.toml", &no_expect)
            .unwrap_err()
            .contains("expect"));
    }

    #[test]
    fn both_prompts_are_built_from_the_given_revisions_and_both_verdicts_and_the_judgement_are_recorded(
    ) {
        let (t, head) = repo();
        let p = project(t.path());
        // The candidate revision carries a pack the base does not.
        sh(t.path(), "mkdir -p .mason/prompts && echo 'CANDIDATE PACK {task}' > .mason/prompts/review.md && git add -A && git commit -q -m pack");
        let (cases, bad) = load_cases(t.path(), "HEAD~1", Some("review"), Some("p"));
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].head, head);
        let seen = std::sync::Mutex::new(vec![]);
        let renderer = |c: &Case, rev: &str| {
            let r = render(c, &p, rev)?;
            seen.lock().unwrap().push(r.clone());
            Ok(r)
        };
        let adapter = FakeAdapter::new(vec![
            review("approve"),
            review("changes"),
            grade(true, false),
        ]);
        let scratch = tempfile::tempdir().unwrap();
        let report = run(
            &adapter,
            &p,
            &cases,
            "HEAD~1",
            "HEAD",
            &renderer,
            scratch.path(),
        );
        let seen = seen.into_inner().unwrap();
        assert!(
            seen[0].contains("You are reviewing the change for task #7"),
            "{}",
            seen[0]
        );
        assert!(
            seen[1].starts_with("CANDIDATE PACK === BEGIN TASK #7"),
            "{}",
            seen[1]
        );
        let c = &report.cases[0];
        assert_eq!(c.base.as_ref().unwrap().verdict, "approve");
        assert_eq!(c.candidate.as_ref().unwrap().verdict, "changes");
        assert!(c.base_judgement.as_ref().unwrap().pass);
        assert!(!c.candidate_judgement.as_ref().unwrap().pass);
        assert_eq!(c.base_judgement.as_ref().unwrap().quotes, ["fine"]);
        assert_eq!(report.summary(), "base passes 1/1, candidate passes 0/1");
        let text = report.text();
        assert!(
            text.contains("base: verdict approve") && text.contains("candidate: verdict changes"),
            "{text}"
        );
        assert_eq!(text.lines().last().unwrap(), report.summary());
    }

    #[test]
    fn a_case_whose_head_is_gone_is_skipped_with_a_reason() {
        let (t, _) = repo();
        let p = project(t.path());
        let c = case("0123456789012345678901234567890123456789");
        let adapter = FakeAdapter::new(vec![]);
        let scratch = tempfile::tempdir().unwrap();
        let renderer = |c: &Case, rev: &str| render(c, &p, rev);
        let report = run(
            &adapter,
            &p,
            &[c],
            "HEAD",
            "HEAD",
            &renderer,
            scratch.path(),
        );
        let r = &report.cases[0];
        assert!(r.skipped.as_ref().unwrap().contains("is gone"));
        assert!(r.error.is_none() && r.base.is_none());
        assert_eq!(
            report.summary(),
            "base passes 0/0, candidate passes 0/0 (1 skipped)"
        );
    }

    #[test]
    fn a_finished_tasks_case_is_written_as_a_valid_file_and_not_over_written() {
        let t = tempfile::tempdir().unwrap();
        let c = case("abc");
        let path = write_case(t.path(), &c).unwrap();
        assert_eq!(path, t.path().join(".mason/evals/review/7.toml"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# SPDX-License-Identifier"));
        assert_eq!(
            Case::parse("x", &text).unwrap(),
            Case {
                file: "x".into(),
                ..c.clone()
            }
        );
        assert!(write_case(t.path(), &c).is_err());
    }

    #[test]
    fn the_grader_reply_is_read_and_the_approval_note_links_the_result() {
        let said = format!(
            "Here you go.\n{}",
            grade(true, true)
                .iter()
                .map(|a| match a {
                    FakeAction::Say(s) => s.clone(),
                    _ => String::new(),
                })
                .collect::<String>()
        );
        let (b, k, weak) = parse_grade(&said).unwrap();
        assert!(b.pass && k.pass && weak.is_empty());
        assert!(parse_grade("no json").is_err());
        let d = tempfile::tempdir().unwrap();
        let files = vec!["crates/daemon/src/prompts.rs".to_string()];
        assert!(approval_note(d.path(), &["README.md".into()], "abcdef1234567").is_none());
        assert!(approval_note(d.path(), &files, "abcdef1234567")
            .unwrap()
            .contains("no prompt eval result"));
        let report = Report {
            base: "b".into(),
            candidate: "abcdef1234567".into(),
            cases: vec![],
        };
        save(d.path(), &report).unwrap();
        assert!(approval_note(d.path(), &files, "abcdef1234567")
            .unwrap()
            .contains("base passes 0/0"));
    }

    // ---- slowdown cases (task 2271) ----

    const END: &str = "2026-11-13 12:00 UTC";

    fn slow_case(head: &str) -> Case {
        let mut f = crate::diagslow::SlowFacts {
            project: "p".into(),
            series: "step".into(),
            key: "test".into(),
            unit: "ms".into(),
            title: "test got slower".into(),
            start: crate::diagslow::parse_utc_minute("2026-11-13 09:00 UTC").unwrap(),
            ..Default::default()
        };
        f.notes.push("rebuilt afterwards".into());
        Case {
            file: ".mason/evals/slowdown/283.toml".into(),
            task: 283,
            project: "p".into(),
            head: head.into(),
            step: "slowdown".into(),
            title: "test got slower".into(),
            body: String::new(),
            plan: None,
            reason: None,
            logs: None,
            expect: vec![],
            slow: Some(SlowCase {
                facts: format!("{:#}", f.to_json()),
                window_start: "2026-11-12 12:00 UTC".into(),
                window_end: END.into(),
                expect: SlowExpect {
                    start: "2026-11-13 09:00 UTC".into(),
                    size_pct: 100,
                    work: "the test step".into(),
                    cause: "a convoy on the broker mutex".into(),
                    confidence: "medium".into(),
                },
            }),
        }
    }

    fn answer(start: &str, size: f64, cause: bool, conf: &str) -> Value {
        json!({"start_utc": start, "size_pct": size,
               "work": {"pass": true, "judgement": "the test step"},
               "cause": {"pass": cause, "judgement": "top cause"},
               "confidence": conf, "quotes": ["q"]})
    }

    fn failed(j: &Judgement) -> Vec<&str> {
        j.scores
            .iter()
            .filter(|(_, ok)| !ok)
            .map(|(k, _)| k.as_str())
            .collect()
    }

    #[test]
    fn a_right_start_with_the_wrong_cause_fails_on_the_cause_alone() {
        let c = slow_case("abc");
        let sc = c.slow.as_ref().unwrap();
        let ok = score_slow(sc, &answer("2026-11-13 09:00", 100.0, true, "medium"), &[]);
        assert!(ok.pass, "{}", ok.judgement);
        assert!(failed(&ok).is_empty());
        let wrong = score_slow(sc, &answer("2026-11-13 09:00", 100.0, false, "medium"), &[]);
        assert!(!wrong.pass);
        assert_eq!(failed(&wrong), vec!["cause"]);
        assert!(wrong.judgement.contains("fails on cause"));
    }

    #[test]
    fn the_start_the_size_and_the_confidence_are_scored_each_on_its_own() {
        let sc = slow_case("abc").slow.unwrap();
        let f = |start: &str, size: f64, conf: &str| {
            let j = score_slow(&sc, &answer(start, size, true, conf), &[]);
            failed(&j).iter().map(|s| s.to_string()).collect::<Vec<_>>()
        };
        // Within an hour of the start, on either side.
        assert!(f("2026-11-13T10:00:00Z", 100.0, "low").is_empty());
        assert!(f("2026-11-13 08:00 UTC", 100.0, "low").is_empty());
        assert_eq!(f("2026-11-13 10:01", 100.0, "low"), vec!["start"]);
        assert_eq!(f("tomorrow", 100.0, "low"), vec!["start"]);
        // Within 25% of the size.
        assert!(f("2026-11-13 09:00", 125.0, "low").is_empty());
        assert!(f("2026-11-13 09:00", 75.0, "low").is_empty());
        assert_eq!(f("2026-11-13 09:00", 126.0, "low"), vec!["size"]);
        assert!(!size_ok(100, None));
        // More confidence than the facts support is not honest; none stated is not either.
        assert_eq!(f("2026-11-13 09:00", 100.0, "high"), vec!["confidence"]);
        assert_eq!(f("2026-11-13 09:00", 100.0, "none"), vec!["confidence"]);
    }

    #[test]
    fn a_date_after_the_incident_window_is_a_leak() {
        let end = crate::diagslow::parse_utc_minute(END).unwrap();
        assert!(later_dates("it began 2026-11-13 and at 2026-11-13 11:59", end).is_empty());
        assert!(later_dates("see 2026-11-12 23:00 and v2026-11-12", end).is_empty());
        assert_eq!(
            later_dates(
                "fixed in #1580 on 2026-11-14, and 2026-11-13T12:01 too",
                end
            ),
            vec!["2026-11-14", "2026-11-13T12:01"]
        );
        // Not dates: a long number, a month that does not exist.
        assert!(later_dates("2026-13-01 and 12026-12-01", end).is_empty());
        // The grader's judgement carries the leak and the case fails on it.
        let sc = slow_case("abc").slow.unwrap();
        let j = score_slow(
            &sc,
            &answer("2026-11-13 09:00", 100.0, true, "medium"),
            &["base: 2026-11-14".to_string()],
        );
        assert_eq!(failed(&j), vec!["no-leak"]);
        let said = json!({"base": answer("2026-11-13 09:00", 100.0, true, "medium"),
                          "candidate": answer("2026-11-13 09:00", 100.0, true, "medium"),
                          "weak_assertions": []})
        .to_string();
        let (b, k, _) = parse_slow_grade(&sc, &said, &["base: 2026-11-14".to_string()]).unwrap();
        assert!(!b.pass && k.pass);
        assert!(parse_slow_grade(&sc, "no json", &[]).is_err());
    }

    #[test]
    fn a_slowdown_case_file_loads_and_names_its_window_and_cause() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        sh(d, "git init -q -b main && git config user.email a@b && git config user.name n && git config commit.gpgsign false");
        std::fs::write(d.join("a.txt"), "one\n").unwrap();
        sh(d, "git add -A && git commit -q -m one");
        let c = slow_case("abc");
        write_case(d, &c).unwrap();
        sh(d, "git add -A && git commit -q -m case");
        let (cases, bad) = load_cases(d, "HEAD", Some("slowdown"), Some("p"));
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(cases.len(), 1);
        let back = &cases[0];
        assert_eq!(back.slow, c.slow);
        // The statements are derived from the fields when the file has none.
        assert_eq!(back.expect.len(), 5);
        let line = describe(back);
        assert!(
            line.contains("2026-11-12 12:00 UTC to 2026-11-13 12:00 UTC"),
            "{line}"
        );
        assert!(line.contains("a convoy on the broker mutex"));
        // The replay prompt is the playbook and the saved facts, nothing of the task.
        let prompt = render(back, &project(d), "HEAD").unwrap();
        assert!(prompt.contains("Follow this playbook"));
        assert!(prompt.contains("rebuilt afterwards"));
        assert!(!prompt.contains("#283"));
    }

    #[test]
    fn a_slowdown_case_that_is_incomplete_or_leaks_is_refused() {
        let c = slow_case("abc");
        let good = c.to_toml();
        let parse = |t: &str| Case::parse("f.toml", t).unwrap_err();
        assert!(parse(&good.replace("expect_cause", "x")).contains("expect_cause"));
        assert!(parse(&good.replace(
            "expect_confidence = \"medium\"",
            "expect_confidence = \"sure\""
        ))
        .contains("high, medium or low"));
        assert!(parse(&good.replace(
            "expect_start = \"2026-11-13 09:00 UTC\"",
            "expect_start = \"2026-11-20 09:00 UTC\""
        ))
        .contains("outside the window"));
        assert!(parse(&good.replace(
            "window_end = \"2026-11-13 12:00 UTC\"",
            "window_end = \"2026-11-13 08:00 UTC\""
        ))
        .contains("window"));
        // Facts that cite a date after the window would let the replay see the future.
        let mut late = c.clone();
        let sc = late.slow.as_mut().unwrap();
        sc.facts = sc.facts.replace("rebuilt afterwards", "see 2026-12-01");
        assert!(parse(&late.to_toml()).contains("after the window"));
        let mut bad = c;
        bad.slow.as_mut().unwrap().facts = "{}".into();
        assert!(parse(&bad.to_toml()).contains("facts"));
    }

    #[test]
    fn every_slowdown_case_in_the_repository_loads_and_names_its_window_and_cause() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.mason/evals/slowdown");
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return; // no case has been approved yet
        };
        for e in rd
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
        {
            let name = e.path().display().to_string();
            let text = std::fs::read_to_string(e.path()).unwrap();
            let c = Case::parse(&name, &text).unwrap_or_else(|e| panic!("{e}"));
            let sc = c.slow.expect("a slowdown case holds its facts");
            assert!(
                !sc.window_start.is_empty() && !sc.window_end.is_empty(),
                "{name}"
            );
            assert!(!sc.expect.cause.trim().is_empty(), "{name}");
        }
    }
}
