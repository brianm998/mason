// SPDX-License-Identifier: GPL-3.0-or-later

//! Design mode of the New Project session (task 2705). In skeleton mode (the default) the session
//! is the short setup interview. In design mode it is a design conversation whose acceptance
//! criterion is an owner-approved `STARTUP.md` in the draft directory: Create is refused until
//! there is one, unless the owner falls back to a skeleton or cancels.
//!
//! State lives in the session's brief under two keys of MASON's own (`merge_brief` keeps `_` keys
//! out of the agent's reach): `_mode` (`"skeleton"` or `"design"`) and
//! `_spec {hash, state, why?}` with `state` one of `proposed`, `approved` or `blocked`. A
//! stored `proposed` or `approved` state counts only while the file still has the stored hash;
//! otherwise the state is `draft` and is written back as such.
//!
//! Cancel is the ordinary `POST /sessions/{id}/end`, which removes the scratch directory (the
//! draft, `STARTUP.md` included) through `remove_scratch`; nothing here is needed for it.

use crate::daemon::Daemon;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// The file the design conversation produces.
pub const SPEC_FILE: &str = "STARTUP.md";

/// The two modes.
pub const MODES: [&str; 2] = ["skeleton", "design"];

/// The `## ` headings a spec must have, each with a body (Open questions may be empty).
pub const REQUIRED: [&str; 9] = [
    "Problem",
    "Goals",
    "Non-goals",
    "Approach",
    "Decisions",
    "Open questions",
    "Milestones",
    "Acceptance criteria",
    "How to try it",
];

/// The design section of the agent's instructions.
const DESIGN: &str = "\
# Design mode (this session)
This session is in DESIGN mode, which replaces the starter-tasks part above: do not call \
propose_tasks (tasks are planned from the specification after Create). You are the owner's design \
partner. Read their description, then ask about the problem, who it is for, the approach, the \
constraints and every open question, a few at a time, each with your recommended answer and one \
line on why. Record each decision. Still keep the brief (update_brief) and the setup interview \
above: Create needs the brief too. Write the specification as STARTUP.md in your working \
directory, with these `## ` headings: Problem, Goals, Non-goals, Approach (architecture, stack, \
components), Decisions (each open question and the owner's answer), Open questions (it must say \
None before the spec is ready), Milestones (Milestone 1 is the first iteration the owner can test; \
every milestone has an `Acceptance criteria` list), Acceptance criteria, How to try it (what the \
owner does to test Milestone 1). When it is complete call spec_ready; a refusal lists what is \
missing. The owner then reviews and approves it, and you are told. Only after that, summarise the \
brief and call ready_to_create. If a detailed spec cannot be reached (the owner cannot answer, the \
machines cannot build anything that fits, the idea is out of scope) call spec_blocked with the \
reason: the owner may cancel, fall back to a skeleton, or keep talking. If they fall back you are \
told: finish as a skeleton, with the ordinary starter tasks.
";

/// The design section, appended to the instructions of a design-mode session.
pub fn instructions() -> &'static str {
    DESIGN
}

/// The mode a brief names: `design` only when stored so.
pub fn mode_of(brief: &Value) -> &'static str {
    if brief["_mode"] == "design" {
        "design"
    } else {
        "skeleton"
    }
}

/// The mode of a request body, or why not. Absent means skeleton.
pub fn parse_mode(b: &Value) -> Result<&'static str, String> {
    match b.get("mode") {
        None | Some(Value::Null) => Ok("skeleton"),
        Some(Value::String(s)) if s == "skeleton" => Ok("skeleton"),
        Some(Value::String(s)) if s == "design" => Ok("design"),
        Some(_) => Err("mode: must be \"skeleton\" or \"design\"".into()),
    }
}

/// The hash of a spec's text, as stored.
pub fn hash(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// ---- the checker (pure) --------------------------------------------------------------------

/// `(heading, body)` of every `## ` section, in order. Lines inside a code fence never start a
/// section.
fn sections(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if !fenced {
            if let Some(h) = line.strip_prefix("## ") {
                out.push((h.trim().to_string(), String::new()));
                continue;
            }
        }
        if let Some(last) = out.last_mut() {
            last.1.push_str(line);
            last.1.push('\n');
        }
    }
    out
}

/// Whether `heading` is the section `name`: the same words, or the name followed by a
/// parenthesis or colon (`Approach (architecture, stack)`).
fn is_section(heading: &str, name: &str) -> bool {
    let h = heading.trim().to_lowercase();
    let n = name.to_lowercase();
    h == n
        || h.strip_prefix(&n)
            .is_some_and(|r| r.starts_with(" (") || r.starts_with(':'))
}

fn is_list_item(line: &str) -> bool {
    let l = line.trim_start();
    if l.starts_with("- ") || l.starts_with("* ") || l.starts_with("+ ") {
        return !l[2..].trim().is_empty();
    }
    let digits = l.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && (l[digits..].starts_with(". ") || l[digits..].starts_with(") "))
}

/// What the words of an "Open questions" body say: nothing left (`None`, `- None.`, empty).
fn no_open_questions(body: &str) -> bool {
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    match lines.as_slice() {
        [] => true,
        [one] => {
            let l = one
                .trim_start_matches(['-', '*', '+', ' '])
                .trim_matches(['*', '_', ' '])
                .trim_end_matches(['.', '*', '_', ' '])
                .to_lowercase();
            l == "none" || l == "no open questions"
        }
        _ => false,
    }
}

/// The acceptance criteria listed in Milestone 1's block of the Milestones body: list items after
/// a line that says "acceptance criteria", before the next milestone. `Err` says what is wrong.
fn milestone_one_criteria(body: &str) -> Result<usize, String> {
    let lines: Vec<&str> = body.lines().collect();
    let mentions = |l: &str, n: &str| {
        let l = l.to_lowercase();
        l.find("milestone")
            .map(|i| {
                let r = l[i + "milestone".len()..].trim_start_matches([' ', '#']);
                r.starts_with(n) && !r[n.len()..].starts_with(|c: char| c.is_ascii_digit())
            })
            .unwrap_or(false)
    };
    let Some(start) = lines.iter().position(|l| mentions(l, "1")) else {
        return Err("Milestones has no Milestone 1 (name it \"Milestone 1\")".into());
    };
    let mut seen_label = lines[start].to_lowercase().contains("acceptance criteria");
    let mut n = 0;
    for l in &lines[start + 1..] {
        let low = l.to_lowercase();
        if low.contains("milestone")
            && !mentions(l, "1")
            && (2..=99).any(|k| mentions(l, &k.to_string()))
        {
            break;
        }
        if low.contains("acceptance criteria") {
            seen_label = true;
            continue;
        }
        if seen_label && is_list_item(l) {
            n += 1;
        }
    }
    if !seen_label {
        return Err(
            "Milestone 1 has no acceptance criteria: add an \"Acceptance criteria\" list under it"
                .into(),
        );
    }
    if n == 0 {
        return Err("Milestone 1 has an \"Acceptance criteria\" label but no list items".into());
    }
    Ok(n)
}

/// What stops `text` from being a ready spec, in words. Empty when it is ready. Pure.
pub fn check(text: &str) -> Vec<String> {
    let secs = sections(text);
    let mut p = vec![];
    for name in REQUIRED {
        let Some((_, body)) = secs.iter().find(|(h, _)| is_section(h, name)) else {
            p.push(format!("missing section: add a `## {name}` heading"));
            continue;
        };
        match name {
            "Open questions" => {
                if !no_open_questions(body) {
                    p.push(
                        "section `## Open questions` still lists questions: resolve each with the owner, move the answer into Decisions, then write None"
                            .into(),
                    );
                }
            }
            _ if body.trim().is_empty() => {
                p.push(format!("section `## {name}` is empty"));
            }
            "Milestones" => {
                if let Err(e) = milestone_one_criteria(body) {
                    p.push(e);
                }
            }
            _ => {}
        }
    }
    p
}

// ---- the state -----------------------------------------------------------------------------

/// The spec as a client sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct SpecView {
    pub state: String,
    pub text: Option<String>,
    pub problems: Vec<String>,
    pub why: Option<String>,
}

fn read_spec(d: &Daemon, id: u64) -> Result<String, String> {
    crate::newproject::read_draft(&crate::newproject::draft_dir(d, id), SPEC_FILE)
}

fn set_spec(d: &Daemon, id: u64, state: &str, h: &str, why: Option<&str>) -> Result<(), String> {
    let (mut brief, files, ready) = crate::newproject::stored(d, id);
    brief["_spec"] = json!({"state": state, "hash": h, "why": why});
    crate::newproject::save(d, id, &brief, &files, ready)
}

/// The state of the session's spec now: a `proposed` or `approved` state whose file changed (or
/// went) is `draft`, and is written back as such.
pub fn view(d: &Daemon, id: u64) -> SpecView {
    let (brief, _, _) = crate::newproject::stored(d, id);
    let stored_state = brief["_spec"]["state"].as_str().unwrap_or("draft");
    let stored_hash = brief["_spec"]["hash"].as_str().unwrap_or_default();
    let why = brief["_spec"]["why"].as_str().map(String::from);
    let file = read_spec(d, id);
    let (text, problems) = match &file {
        Ok(t) => (Some(t.clone()), check(t)),
        Err(e) => (None, vec![e.clone()]),
    };
    let mut state = stored_state.to_string();
    if matches!(state.as_str(), "proposed" | "approved")
        && text.as_deref().map(hash).as_deref() != Some(stored_hash)
    {
        state = "draft".into();
        let _ = set_spec(d, id, "draft", stored_hash, None);
    }
    if !matches!(
        state.as_str(),
        "draft" | "proposed" | "approved" | "blocked"
    ) {
        state = "draft".into();
    }
    SpecView {
        state,
        text,
        problems,
        why: if stored_state == "blocked" { why } else { None },
    }
}

/// `GET /newproject/{id}/spec`.
pub fn show_spec(d: &Daemon, id: u64) -> Result<Value, (u16, String)> {
    crate::newproject::session_of(d, id).map_err(|e| (404, e))?;
    let v = view(d, id);
    Ok(json!({"state": v.state, "text": v.text, "problems": v.problems, "why": v.why}))
}

/// The `spec` of `GET /newproject/{id}`: `null` in skeleton mode.
pub fn summary(d: &Daemon, id: u64, brief: &Value) -> Value {
    if mode_of(brief) != "design" {
        return Value::Null;
    }
    let v = view(d, id);
    json!({"state": v.state, "problems": v.problems, "why": v.why})
}

/// Create's gate: in design mode the spec must be approved and unchanged.
pub fn gate(d: &Daemon, id: u64, brief: &Value) -> Result<(), (u16, Value)> {
    if mode_of(brief) != "design" {
        return Ok(());
    }
    let v = view(d, id);
    if v.state == "approved" {
        return Ok(());
    }
    Err((
        409,
        json!({"error": format!("the spec is not approved (it is {}): the agent writes {SPEC_FILE} and calls spec_ready, then you approve it; or fall back to a skeleton", v.state),
               "code": "spec_not_approved", "state": v.state, "problems": v.problems}),
    ))
}

/// The starter file Create adds in design mode: `STARTUP.md` from the draft.
pub fn startup_file(d: &Daemon, id: u64) -> Result<(String, String), String> {
    read_spec(d, id).map(|t| (SPEC_FILE.to_string(), t))
}

fn design_only(d: &Daemon, id: u64, tool: &str) -> Result<(), String> {
    crate::newproject::open_session(d, id)?;
    let (brief, _, _) = crate::newproject::stored(d, id);
    if mode_of(&brief) != "design" {
        return Err(format!(
            "{tool} is for design mode; this session is a skeleton session. Carry on with the brief"
        ));
    }
    Ok(())
}

// ---- the tools -----------------------------------------------------------------------------

/// `spec_ready {summary}`.
pub fn spec_ready(d: &Arc<Daemon>, id: u64, a: &Value) -> Result<String, String> {
    design_only(d, id, "spec_ready")?;
    let text = read_spec(d, id).map_err(|e| {
        format!("{SPEC_FILE} cannot be read: {e}. Write it in your working directory first")
    })?;
    let problems = check(&text);
    if !problems.is_empty() {
        return Err(format!(
            "{SPEC_FILE} is not ready:\n- {}\nFix these, then call spec_ready again.",
            problems.join("\n- ")
        ));
    }
    set_spec(d, id, "proposed", &hash(&text), None)?;
    let (brief, mut files, ready) = crate::newproject::stored(d, id);
    if !files.iter().any(|f| f["path"] == SPEC_FILE) {
        files.push(json!({"path": SPEC_FILE, "reason": "the specification the owner approves"}));
        crate::newproject::save(d, id, &brief, &files, ready)?;
    }
    crate::newproject::stage(
        d,
        id,
        "the spec is ready: review STARTUP.md and approve it",
        json!({"what": "spec", "state": "proposed", "summary": a["summary"], "text": text}),
    );
    Ok("accepted. The owner reviews STARTUP.md and approves it; you will be told. Do not call ready_to_create before that.".into())
}

/// `spec_blocked {why}`: not final, the owner may keep talking.
pub fn spec_blocked(d: &Arc<Daemon>, id: u64, a: &Value) -> Result<String, String> {
    design_only(d, id, "spec_blocked")?;
    let why = a["why"].as_str().unwrap_or_default().trim().to_string();
    let h = read_spec(d, id).map(|t| hash(&t)).unwrap_or_default();
    set_spec(d, id, "blocked", &h, Some(&why))?;
    crate::newproject::stage(
        d,
        id,
        &format!("no detailed spec can be reached: {why}"),
        json!({"what": "spec_blocked", "why": why}),
    );
    Ok("accepted. The owner can cancel, fall back to a skeleton, or keep talking with you.".into())
}

// ---- the owner's endpoints -----------------------------------------------------------------

/// `POST /newproject/{id}/spec/approve`: only a `proposed` spec whose file is unchanged.
pub fn approve(d: &Arc<Daemon>, id: u64, who: &str) -> Result<Value, (u16, Value)> {
    let refuse = |c: u16, code: &str, m: String| (c, json!({"error": m, "code": code}));
    crate::newproject::open_session(d, id).map_err(|e| refuse(409, "session_ended", e))?;
    let (brief, _, _) = crate::newproject::stored(d, id);
    if mode_of(&brief) != "design" {
        return Err(refuse(
            409,
            "not_design_mode",
            "this session is a skeleton session: there is no spec to approve".into(),
        ));
    }
    let v = view(d, id);
    if v.state != "proposed" {
        return Err(refuse(
            409,
            "spec_not_proposed",
            format!(
                "the spec is {}, not proposed: the agent has to call spec_ready on the current {SPEC_FILE} first",
                v.state
            ),
        ));
    }
    let text = v.text.unwrap_or_default();
    set_spec(d, id, "approved", &hash(&text), None).map_err(|e| refuse(500, "store", e))?;
    crate::newproject::stage(
        d,
        id,
        "the owner approved the spec",
        json!({"what": "spec_approved"}),
    );
    let told = crate::usersession::post(
        d,
        id,
        "I approved STARTUP.md. Summarise the brief and call ready_to_create when I confirm it.",
        who,
    );
    Ok(json!({"state": "approved", "sent_to_agent": told.is_ok(), "not_sent": told.err()}))
}

/// `POST /newproject/{id}/fallback`: the session becomes a skeleton session. The brief and the
/// draft files stay; `STARTUP.md` is a plain draft file and no gate.
pub fn fallback(d: &Arc<Daemon>, id: u64, who: &str) -> Result<Value, (u16, Value)> {
    let refuse = |c: u16, code: &str, m: String| (c, json!({"error": m, "code": code}));
    crate::newproject::open_session(d, id).map_err(|e| refuse(409, "session_ended", e))?;
    let (mut brief, files, ready) = crate::newproject::stored(d, id);
    if mode_of(&brief) != "design" {
        return Err(refuse(
            409,
            "not_design_mode",
            "this session is already a skeleton session".into(),
        ));
    }
    brief["_mode"] = json!("skeleton");
    crate::newproject::save(d, id, &brief, &files, ready).map_err(|e| refuse(500, "store", e))?;
    crate::newproject::stage(
        d,
        id,
        "fell back to a skeleton: STARTUP.md is no longer required",
        json!({"what": "fallback", "mode": "skeleton"}),
    );
    let told = crate::usersession::post(
        d,
        id,
        "Let's fall back to a skeleton: STARTUP.md is no longer required. Finish the brief as a \
         skeleton project and propose the ordinary starter tasks.",
        who,
    );
    Ok(json!({"mode": "skeleton", "sent_to_agent": told.is_ok(), "not_sent": told.err()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> String {
        "# Thing\n\n## Problem\nIt is slow.\n\n## Goals\n- fast\n\n## Non-goals\n- polish\n\n\
         ## Approach (architecture, stack)\nA CLI in Rust.\n\n## Decisions\n- Q: lang? A: Rust\n\n\
         ## Open questions\nNone\n\n## Milestones\n### Milestone 1: the CLI\nAcceptance criteria:\n\
         - it runs\n- it prints\n\n### Milestone 2: more\nAcceptance criteria:\n- later\n\n\
         ## Acceptance criteria\n- builds\n\n## How to try it\nRun `cargo run`.\n"
            .to_string()
    }

    #[test]
    fn a_good_spec_has_no_problems() {
        assert_eq!(check(&good()), Vec::<String>::new());
    }

    #[test]
    fn a_missing_heading_is_named() {
        let t = good().replace("## Non-goals\n- polish\n\n", "");
        assert_eq!(
            check(&t),
            vec!["missing section: add a `## Non-goals` heading"]
        );
    }

    #[test]
    fn an_empty_section_is_named() {
        let t = good().replace("## Goals\n- fast\n", "## Goals\n");
        assert_eq!(check(&t), vec!["section `## Goals` is empty"]);
    }

    #[test]
    fn an_open_question_left_is_refused_and_none_forms_pass() {
        let t = good().replace("## Open questions\nNone", "## Open questions\n- which db?");
        let p = check(&t);
        assert_eq!(p.len(), 1);
        assert!(
            p[0].contains("Open questions") && p[0].contains("write None"),
            "{p:?}"
        );
        for ok in ["None", "- None.", "**None**", ""] {
            let t = good().replace(
                "## Open questions\nNone",
                &format!("## Open questions\n{ok}"),
            );
            assert!(check(&t).is_empty(), "{ok:?}");
        }
    }

    #[test]
    fn milestone_one_needs_acceptance_criteria() {
        let t = good().replace(
            "Acceptance criteria:\n- it runs\n- it prints\n",
            "It runs.\n",
        );
        let p = check(&t);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(
            p[0].contains("Milestone 1 has no acceptance criteria"),
            "{p:?}"
        );
        // Milestone 2's list does not count for Milestone 1.
        let t = good().replace("- it runs\n- it prints\n", "");
        let p = check(&t);
        assert!(p[0].contains("no list items"), "{p:?}");
        let t = good().replace("### Milestone 1: the CLI", "### First step");
        assert!(check(&t)[0].contains("no Milestone 1"));
    }

    #[test]
    fn a_heading_in_a_code_fence_is_not_a_section() {
        let t = format!(
            "```\n## Problem\nx\n```\n{}",
            good().replace("## Problem\nIt is slow.\n", "")
        );
        assert!(check(&t)[0].contains("`## Problem`"));
    }

    #[test]
    fn the_mode_of_a_request_defaults_to_skeleton_and_refuses_anything_else() {
        assert_eq!(parse_mode(&json!({})), Ok("skeleton"));
        assert_eq!(parse_mode(&json!({"mode": "design"})), Ok("design"));
        assert!(parse_mode(&json!({"mode": "plan"}))
            .unwrap_err()
            .contains("skeleton"));
        assert!(parse_mode(&json!({"mode": 3})).is_err());
    }
}
