// SPDX-License-Identifier: GPL-3.0-or-later

//! What happens when the last allowed review round still asks for changes (task 1381). The
//! task does not fail. The findings that survived validation are sorted by severity:
//!
//! * none blocking: the review counts as passed, each finding is filed as a proposal linked to
//!   the task, and the task goes on;
//! * any blocking: the owner gets a decision card (land with a follow-up, one more round with
//!   these findings, or cancel) and the task waits.
//!
//! Each such round is kept in `review-cap.json` in the task's folder: the findings, their
//! severity and what was decided. Whether the final diff addressed a finding is read from it
//! and from the later rounds' answers ([`addressed`]), and counted per review prompt pack.

use crate::daemon::Daemon;
use crate::jobs::Ctx;
use mason_adapter_api::card::{self, Card, CardOption, Origin};
use mason_core::*;
use mason_definition::graph::{after, Outcome, Transition};
use mason_definition::Definition;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

/// The card's key. Only a card this module raised (its hash is on record) is routed here.
pub const KEY: &str = "review-cap";

pub const LAND: &str = "Land it now: file the findings as a follow-up proposal";
pub const ROUND: &str = "One more round: send it back to develop with these findings";
pub const CANCEL: &str = "Cancel the task (its branch is kept)";

/// The options' places on the card. Any other answer, free words included, is one more round.
pub const LAND_OPTION: usize = 0;
pub const CANCEL_OPTION: usize = 2;
/// The place of "one more round" (the recommended option).
pub const ROUND_OPTION: usize = 1;

const FILE: &str = "review-cap.json";
/// The prompt pack the latest review session was given.
const PACK_FILE: &str = "review-pack.txt";
const BUILT_IN: &str = "built-in";
/// One `<project> <task>` line per task that has a record, so the per-pack counts need not
/// look into every task's folder.
const INDEX: &str = "review-cap-tasks";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapDecision {
    /// No blocking finding: filed as proposals, the task went on.
    Proposed,
    /// The card is waiting for the owner.
    Pending,
    Land,
    Round,
    Cancel,
}

impl CapDecision {
    pub fn name(self) -> &'static str {
        match self {
            CapDecision::Proposed => "proposed",
            CapDecision::Pending => "pending",
            CapDecision::Land => "land",
            CapDecision::Round => "round",
            CapDecision::Cancel => "cancel",
        }
    }

    fn parse(s: &str) -> Option<CapDecision> {
        use CapDecision::*;
        [Proposed, Pending, Land, Round, Cancel]
            .into_iter()
            .find(|d| d.name() == s)
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    /// Its place in its review round, from 0.
    pub index: u64,
    pub severity: String,
    pub issue: String,
    pub file: String,
    pub line: Option<u64>,
    pub quote: String,
    /// The proposal filed for it, if one was.
    pub proposal: Option<u64>,
}

/// One review round that reached the cap.
#[derive(Clone, Debug)]
pub struct Capped {
    pub run: u64,
    /// The round's number in `review-rounds.json`.
    pub review_round: u64,
    /// The review step.
    pub step: String,
    pub pack: String,
    pub decision: CapDecision,
    /// The hash of the card raised for it; empty when none was.
    pub card: String,
    /// The reviewer's `removes`, declared as the task's if the owner lands it.
    pub removes: Value,
    pub findings: Vec<Finding>,
}

impl Finding {
    fn to_json(&self) -> Value {
        json!({"index": self.index, "severity": self.severity, "issue": self.issue,
            "file": self.file, "line": self.line, "quote": self.quote, "proposal": self.proposal})
    }

    fn from_json(v: &Value) -> Option<Finding> {
        let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Some(Finding {
            index: v["index"].as_u64()?,
            severity: text("severity"),
            issue: text("issue"),
            file: text("file"),
            line: v["line"].as_u64(),
            quote: text("quote"),
            proposal: v["proposal"].as_u64(),
        })
    }
}

impl Capped {
    fn to_json(&self) -> Value {
        json!({"run": self.run, "review_round": self.review_round, "step": self.step,
            "pack": self.pack, "decision": self.decision.name(), "card": self.card,
            "removes": self.removes,
            "findings": self.findings.iter().map(Finding::to_json).collect::<Vec<_>>()})
    }

    fn from_json(v: &Value) -> Option<Capped> {
        let text = |k: &str| v[k].as_str().map(String::from);
        Some(Capped {
            run: v["run"].as_u64()?,
            review_round: v["review_round"].as_u64()?,
            step: text("step")?,
            pack: text("pack")?,
            decision: CapDecision::parse(v["decision"].as_str()?)?,
            card: text("card").unwrap_or_default(),
            removes: v["removes"].clone(),
            findings: v["findings"]
                .as_array()?
                .iter()
                .filter_map(Finding::from_json)
                .collect(),
        })
    }

    /// The developing step "one more round" goes back to.
    pub fn back_to(&self, def: &Definition) -> Option<String> {
        def.step(&self.step)?.on_red.clone()
    }
}

/// Is this review run on its step's last allowed round, with a way back it may no longer take?
pub fn at_cap(c: &Ctx) -> bool {
    if c.state != State::Review || c.step.on_red.is_none() {
        return false;
    }
    let limit = c
        .res
        .max_rounds
        .as_ref()
        .map(|a| a.value)
        .or(c.step.max_rounds)
        .unwrap_or(1);
    c.round() >= limit
}

/// Remember which review prompt the session being started is given: the pack's file and a
/// short hash of its text, or the built-in prompt.
pub(crate) fn note_pack(dir: &Path, used: Option<&(String, String)>) {
    let label = used.map_or_else(
        || BUILT_IN.to_string(),
        |(name, hash)| format!("{name}@{}", hash.chars().take(8).collect::<String>()),
    );
    if let Err(e) = std::fs::write(dir.join(PACK_FILE), label) {
        tracing::warn!(dir = %dir.display(), "the review pack could not be noted: {e}");
    }
}

/// Every capped round of the task whose folder is `dir`, oldest first.
pub fn records(dir: &Path) -> Vec<Capped> {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
        .iter()
        .filter_map(Capped::from_json)
        .collect()
}

/// Keep a record, in place of an earlier one of the same run.
fn put(dir: &Path, record: &Capped) -> std::io::Result<()> {
    let mut all = records(dir);
    match all.iter_mut().find(|r| r.run == record.run) {
        Some(r) => *r = record.clone(),
        None => all.push(record.clone()),
    }
    let text = Value::Array(all.iter().map(Capped::to_json).collect()).to_string();
    std::fs::create_dir_all(dir)?;
    // Whole or not at all: a half-written file would lose the card's routing.
    let part = dir.join(format!("{FILE}.part"));
    std::fs::write(&part, text)?;
    std::fs::rename(part, dir.join(FILE))
}

fn index(d: &Daemon, project: &str, task: TaskId) {
    let line = format!("{project} {}", task.0);
    let path = d.cfg.data_dir.join(INDEX);
    let seen = std::fs::read_to_string(&path).unwrap_or_default();
    if seen.lines().any(|l| l == line) {
        return;
    }
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(e) = written {
        tracing::warn!(
            task = task.0,
            "the review-cap index could not be written: {e}"
        );
    }
}

fn record_of(c: &Ctx, dir: &Path, submission: &Value, decision: CapDecision) -> Capped {
    let review_round = crate::reviewrounds::rounds(dir)
        .iter()
        .find(|r| r["run"] == c.run.0)
        .and_then(|r| r["round"].as_u64())
        .unwrap_or(0);
    let text = |f: &Value, k: &str| f[k].as_str().unwrap_or("").trim().to_string();
    let findings = submission["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, f)| Finding {
            index: i as u64,
            severity: text(f, "severity"),
            issue: text(f, "issue"),
            file: text(f, "file"),
            line: f["line"].as_u64(),
            quote: text(f, "quote"),
            proposal: None,
        })
        .collect();
    Capped {
        run: c.run.0,
        review_round,
        step: c.step.name.clone(),
        pack: std::fs::read_to_string(dir.join(PACK_FILE)).unwrap_or_else(|_| BUILT_IN.into()),
        decision,
        card: String::new(),
        removes: submission["removes"].clone(),
        findings,
    }
}

/// The last round's verdict has no blocking finding left: file what it has as proposals. The
/// caller lets the task go on.
pub(crate) fn minor_only(c: &Ctx, dir: &Path, submission: &Value) {
    let mut record = record_of(c, dir, submission, CapDecision::Proposed);
    if record.findings.is_empty() {
        return;
    }
    file_findings(&c.d, c.task, c.project_id, dir, &mut record);
    if let Err(e) = put(dir, &record) {
        tracing::warn!(task = c.task.0, "the capped review could not be kept: {e}");
    }
    index(&c.d, &c.project.id, c.task);
}

/// The last round still has a blocking finding: ask the owner.
pub(crate) fn raise(c: &Ctx, dir: &Path, submission: &Value, reason: &str, feedback: &str) {
    c.record_attempt(Outcome::Red, reason);
    // As for any send-back: "one more round" reads this, and so does a retry.
    crate::jobs::save_feedback(dir, c.run, &c.step.name, reason, feedback, "fix");
    let mut record = record_of(c, dir, submission, CapDecision::Pending);
    let text = card(c.task.0, c.round(), &record.findings).to_text();
    record.card = card::hash(&text);
    // Written first: the answer is routed by this record.
    if let Err(e) = put(dir, &record) {
        return c.fail(format!("the capped review could not be recorded: {e}"));
    }
    index(&c.d, &c.project.id, c.task);
    c.d.crash.point(&format!("before_event:{:?}", c.state));
    c.emit(EventKind::ReviewCapped {
        task: c.task,
        question: text,
    });
    // Triage may recommend one more round, or leave it to the owner; it may not land (task 2096).
    if c.project.introspect().triage.answer {
        crate::triage::on_question(&c.d, c.task);
    }
}

fn one_line(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        s
    } else {
        let cut: String = s.chars().take(max.saturating_sub(3)).collect();
        format!("{cut}...")
    }
}

/// The decision card for a capped round with blocking findings.
fn card(task: u64, rounds: u32, findings: &[Finding]) -> Card {
    let blocking: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.severity == "blocking")
        .collect();
    let n = blocking.len();
    let mut evidence: Vec<String> = blocking
        .iter()
        .map(|f| {
            let at = if f.file.is_empty() {
                String::new()
            } else {
                format!(" ({})", f.file)
            };
            one_line(&format!("{}{at}", f.issue), card::EVIDENCE_LINE_MAX)
        })
        .collect();
    if evidence.len() > card::EVIDENCE_LINES {
        let more = evidence.len() - (card::EVIDENCE_LINES - 1);
        evidence.truncate(card::EVIDENCE_LINES - 1);
        evidence.push(format!("and {more} more: see `mason task show {task}`"));
    }
    let option = |label: &str, recommended| CardOption {
        label: label.into(),
        recommended,
        owner_steps: vec![],
    };
    Card {
        ask: format!(
            "Task #{task}: review round {rounds} was the last, and it still has {n} blocking finding{}. What now?",
            if n == 1 { "" } else { "s" }
        ),
        why: "The review step has no rounds left. Landing with a known blocking finding, spending another round, or dropping the task is the owner's call.".into(),
        options: vec![option(LAND, false), option(ROUND, true), option(CANCEL, false)],
        evidence,
        links: vec![],
        key: KEY.into(),
        origin: Origin::Agent,
        problems: vec![],
        multi_select: false,
    }
}

/// The proposal for one finding, or for several that share one.
fn proposal(task: u64, round: u64, findings: &[&Finding]) -> Value {
    let describe = |f: &Finding| {
        format!(
            "[{}] {}{}",
            f.severity,
            f.issue,
            if f.file.is_empty() {
                String::new()
            } else {
                format!(" ({})", f.file)
            }
        )
    };
    let title = match findings {
        // Validation's note is the same words on every finding: left in the title, two
        // different findings would read as duplicates of each other.
        [one] => one_line(
            one.issue
                .split(" [not confirmed by validation:")
                .next()
                .unwrap_or_default(),
            120,
        ),
        many => format!(
            "Task #{task}: {} review findings left at the round cap",
            many.len()
        ),
    };
    let body = format!(
        "{}\n\nOpen when the review of task #{task} reached its round cap.",
        findings
            .iter()
            .map(|f| format!("- {}", describe(f)))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let evidence = findings
        .iter()
        .map(|f| {
            // Evidence names a file: the finding's, else the record of the review.
            let at = match (f.file.as_str(), f.line) {
                ("", _) => format!("review-rounds.json of task #{task}"),
                (file, Some(line)) => format!("{file}:{line}"),
                (file, None) => format!("file `{file}`"),
            };
            format!(
                "Review round {round}, finding {}, at {at}:\n{}",
                f.index,
                f.quote
                    .lines()
                    .map(|l| format!("> {l}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    json!({"title": title, "body": body, "evidence": evidence, "blocks_task": false})
}

/// Which findings (by position in `severities`) share a proposal, given how many more the task
/// may file: one each, blocking first; when there are more than that, the last proposal takes
/// all that are left, so the per-task cap holds and nothing is dropped.
fn groups(severities: &[&str], room: usize) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..severities.len()).collect();
    order.sort_by_key(|i| severities[*i] != "blocking");
    if order.len() <= room || room == 0 {
        return order.into_iter().map(|i| vec![i]).collect();
    }
    let rest = order.split_off(room - 1);
    let mut out: Vec<Vec<usize>> = order.into_iter().map(|i| vec![i]).collect();
    out.push(rest);
    out
}

/// File a record's findings as proposals of its task, and note on each which one it went to.
/// The proposal rules apply as to any agent's filing; a refusal is recorded with the owner's
/// interventions and in `proposals-refused.txt`.
fn file_findings(
    d: &Arc<Daemon>,
    task: TaskId,
    project: ProjectId,
    dir: &Path,
    record: &mut Capped,
) {
    let Some(cfg) = d.project(project) else {
        return;
    };
    let used = d.store.proposals_by_task(task.0).unwrap_or(0);
    let room = cfg.proposals().caps.per_task.saturating_sub(used) as usize;
    let severities: Vec<&str> = record
        .findings
        .iter()
        .map(|f| f.severity.as_str())
        .collect();
    let groups = groups(&severities, room);
    let asks: Vec<Value> = groups
        .iter()
        .map(|g| {
            let of: Vec<&Finding> = g.iter().map(|i| &record.findings[*i]).collect();
            proposal(task.0, record.review_round, &of)
        })
        .collect();
    let filed = crate::proposals::file_from_report(d, task, project, &asks, dir);
    for (group, done) in groups.iter().zip(filed) {
        for i in group {
            record.findings[*i].proposal = done;
        }
    }
}

/// The record whose card, with this key and hash, the task is waiting on.
pub fn pending(d: &Daemon, task: TaskId, key: &str, hash: &str) -> Option<Capped> {
    if key != KEY {
        return None;
    }
    records(&d.cfg.task_dir(task.0))
        .into_iter()
        .rev()
        .find(|r| r.decision == CapDecision::Pending && r.card == hash)
}

/// Note what the owner decided.
pub fn decided(d: &Daemon, task: TaskId, capped: &Capped, decision: CapDecision) {
    let dir = d.cfg.task_dir(task.0);
    let mut record = capped.clone();
    record.decision = decision;
    if let Err(e) = put(&dir, &record) {
        tracing::warn!(task = task.0, "the review decision could not be kept: {e}");
    }
}

fn refused(e: mason_store::StoreError) -> crate::attention::Refusal {
    match e {
        mason_store::StoreError::Rejected(r) => (409, format!("not allowed: {r:?}")),
        other => (500, other.to_string()),
    }
}

/// "Land": the review counts as passed, the task goes to the step after it, and the findings
/// are filed as follow-up proposals.
pub(crate) fn land(
    d: &Arc<Daemon>,
    task: &Task,
    capped: &Capped,
    decision: DecisionId,
    answer: &str,
) -> Result<(), crate::attention::Refusal> {
    let def = d
        .pinned_def(&task.def)
        .ok_or((409, "the task's definition is not in the store".to_string()))?;
    let step = def.step(&capped.step).ok_or((
        409,
        format!("step `{}` is not in the task's definition", capped.step),
    ))?;
    let Transition::Next { step, state } = after(&def, step, Outcome::Green, 1, None) else {
        return Err((409, format!("no step follows `{}`", capped.step)));
    };
    let dir = d.cfg.task_dir(task.id.0);
    // Before the next step can start: landing's audit reads the removals.
    crate::jobs::add_removals(&dir, &capped.removes);
    d.emit(EventKind::ReviewCapAccepted {
        task: task.id,
        decision,
        answer: answer.to_string(),
        next: Next { step, state },
    })
    .map_err(refused)?;
    // The findings are answered: no later develop round gets them as its feedback.
    let _ = std::fs::remove_file(dir.join("feedback.txt"));
    let mut record = capped.clone();
    record.decision = CapDecision::Land;
    file_findings(d, task.id, task.project, &dir, &mut record);
    if let Err(e) = put(&dir, &record) {
        tracing::warn!(
            task = task.id.0,
            "the review decision could not be kept: {e}"
        );
    }
    Ok(())
}

/// "Cancel": as the owner's cancel, keeping the branch.
pub(crate) fn cancel(
    d: &Arc<Daemon>,
    task: TaskId,
    capped: &Capped,
) -> Result<(), crate::attention::Refusal> {
    d.emit(EventKind::Canceled {
        task,
        delete_branch: false,
    })
    .map_err(refused)?;
    decided(d, task, capped, CapDecision::Cancel);
    Ok(())
}

/// Whether the final diff addressed a finding. A task that landed or was let go on did so
/// with the very diff the finding was raised on: no. After one more round the later reviews'
/// answers say. Otherwise (waiting, canceled, or never answered) it is not known.
pub fn addressed(capped: &Capped, rounds: &[Value], index: u64) -> Option<bool> {
    match capped.decision {
        CapDecision::Proposed | CapDecision::Land => Some(false),
        CapDecision::Pending | CapDecision::Cancel => None,
        CapDecision::Round => {
            match crate::reviewrounds::status_of(rounds, capped.review_round, index)?.as_str() {
                "fixed" => Some(true),
                "not_fixed" => Some(false),
                // Withdrawn: the finding was wrong, which says nothing about the diff.
                _ => None,
            }
        }
    }
}

/// `[addressed, not addressed, unknown]` per pack over the tasks in `dirs`.
fn tally<'a>(dirs: impl Iterator<Item = &'a Path>) -> BTreeMap<String, [u64; 3]> {
    let mut packs: BTreeMap<String, [u64; 3]> = BTreeMap::new();
    for dir in dirs {
        let rounds = crate::reviewrounds::rounds(dir);
        for r in records(dir) {
            for f in &r.findings {
                let slot = match addressed(&r, &rounds, f.index) {
                    Some(true) => 0,
                    Some(false) => 1,
                    None => 2,
                };
                packs.entry(r.pack.clone()).or_default()[slot] += 1;
            }
        }
    }
    packs
}

/// The addressed rate of each pack: of the findings whose outcome is known, the share the final
/// diff addressed.
fn rates(packs: BTreeMap<String, [u64; 3]>) -> Vec<Value> {
    packs
        .into_iter()
        .map(|(pack, [yes, no, unknown])| {
            let rate = (yes + no > 0).then(|| yes as f64 / (yes + no) as f64);
            json!({"pack": pack, "findings": yes + no + unknown, "addressed": yes,
                "not_addressed": no, "unknown": unknown, "addressed_rate": rate})
        })
        .collect()
}

/// The task view's `review_cap`: this task's capped findings, and the addressed rate of each
/// review pack over the project's capped findings. Null for a task that never reached the cap.
pub fn view(d: &Daemon, task: &Task) -> Value {
    let dir = d.cfg.task_dir(task.id.0);
    let all = records(&dir);
    if all.is_empty() {
        return Value::Null;
    }
    let rounds = crate::reviewrounds::rounds(&dir);
    let findings: Vec<Value> = all
        .iter()
        .flat_map(|r| {
            r.findings.iter().map(|f| {
                json!({"round": r.review_round, "index": f.index, "severity": f.severity,
                    "issue": f.issue, "file": f.file, "decision": r.decision.name(),
                    "addressed": addressed(r, &rounds, f.index), "proposal": f.proposal,
                    "pack": r.pack})
            })
        })
        .collect();
    let project = d.project(task.project).map(|p| p.id.clone());
    let dirs: Vec<std::path::PathBuf> = std::fs::read_to_string(d.cfg.data_dir.join(INDEX))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.rsplit_once(' '))
        .filter(|(p, _)| Some(*p) == project.as_deref())
        .filter_map(|(_, t)| t.parse().ok())
        .map(|t| d.cfg.task_dir(t))
        .collect();
    let packs = rates(tally(dirs.iter().map(|p| p.as_path())));
    json!({"findings": findings, "packs": packs})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(index: u64, severity: &str) -> Finding {
        Finding {
            index,
            severity: severity.into(),
            issue: format!("issue {index}"),
            file: "a.rs".into(),
            line: None,
            quote: "let x = 1;".into(),
            proposal: None,
        }
    }

    fn capped(run: u64, pack: &str, decision: CapDecision) -> Capped {
        Capped {
            run,
            review_round: 1,
            step: "review".into(),
            pack: pack.into(),
            decision,
            card: String::new(),
            removes: Value::Null,
            findings: vec![
                finding(0, "blocking"),
                finding(1, "blocking"),
                finding(2, "minor"),
            ],
        }
    }

    #[test]
    fn a_round_is_recorded_and_the_rate_counts_what_later_reviews_answered() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(a.path(), &capped(5, "review.md@1", CapDecision::Pending)).unwrap();
        put(a.path(), &capped(5, "review.md@1", CapDecision::Round)).unwrap();
        assert_eq!(records(a.path()).len(), 1, "one record per run");
        crate::reviewrounds::record(a.path(), 5, "h1", &json!({"verdict": "changes"}));
        crate::reviewrounds::record(
            a.path(),
            9,
            "h2",
            &json!({"verdict": "approve", "earlier": [
                {"round": 1, "index": 0, "status": "fixed"},
                {"round": 1, "index": 1, "status": "not_fixed"}]}),
        );
        let r = &records(a.path())[0];
        let rounds = crate::reviewrounds::rounds(a.path());
        assert_eq!(r.findings[2].severity, "minor");
        assert_eq!(r.decision, CapDecision::Round);
        assert_eq!(addressed(r, &rounds, 0), Some(true));
        assert_eq!(addressed(r, &rounds, 1), Some(false));
        assert_eq!(addressed(r, &rounds, 2), None);
        put(b.path(), &capped(3, "built-in", CapDecision::Cancel)).unwrap();
        let v = rates(tally([a.path(), b.path()].into_iter()));
        assert_eq!(v[0]["pack"], "built-in");
        assert_eq!(v[0]["unknown"], 3);
        assert_eq!(v[0]["addressed_rate"], Value::Null);
        assert_eq!(v[1]["pack"], "review.md@1");
        assert_eq!(v[1]["addressed"], 1);
        assert_eq!(v[1]["not_addressed"], 1);
        assert_eq!(v[1]["addressed_rate"], 0.5);
    }

    #[test]
    fn a_landed_finding_was_not_addressed() {
        for d in [CapDecision::Land, CapDecision::Proposed] {
            assert_eq!(addressed(&capped(1, "p", d), &[], 0), Some(false));
        }
        assert_eq!(
            addressed(&capped(1, "p", CapDecision::Pending), &[], 0),
            None
        );
    }

    #[test]
    fn findings_over_the_proposal_cap_share_the_last_proposal_blocking_first() {
        let s = ["minor", "blocking", "minor", "minor"];
        assert_eq!(groups(&s, 4), vec![vec![1], vec![0], vec![2], vec![3]]);
        assert_eq!(groups(&s, 3), vec![vec![1], vec![0], vec![2, 3]]);
        assert_eq!(groups(&s, 1), vec![vec![1, 0, 2, 3]]);
        // No room: each is asked for, so each refusal is recorded.
        assert_eq!(groups(&s, 0).len(), 4);
    }

    #[test]
    fn the_card_has_three_options_and_fits() {
        let many: Vec<Finding> = (0..14).map(|i| finding(i, "blocking")).collect();
        let c = card(7, 3, &many);
        assert_eq!(c.key, KEY);
        assert_eq!(c.options.len(), 3);
        assert_eq!(c.options.iter().filter(|o| o.recommended).count(), 1);
        assert_eq!(c.options[LAND_OPTION].label, LAND);
        assert_eq!(c.options[CANCEL_OPTION].label, CANCEL);
        assert!(c.ask.chars().count() <= card::ASK_MAX);
        assert!(c.why.chars().count() <= card::WHY_MAX);
        assert_eq!(c.evidence.len(), card::EVIDENCE_LINES);
        assert!(c.options.iter().all(|o| o.label.len() <= card::OPTION_MAX));
    }
}
