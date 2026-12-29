// SPDX-License-Identifier: GPL-3.0-or-later

//! The release-setup session (task 1692, releases series, decision 1878): the owner's chat with an
//! agent that sets up releases for a project that has none.
//!
//! It is an owner session of kind `release-setup` that belongs to a project and not to a task
//! (`owner_sessions.project`). The daemon keeps it: the owner opens it, leaves and comes back,
//! and it survives a restart (`usersession::on_start` marks a turn in flight as interrupted and
//! nothing else). It ends only when the owner ends it or it has been idle for `[sessions]
//! idle_end_h` hours, like every owner session, so the owner can ask it for help when a build
//! breaks long after the setup.
//!
//! The agent works in a read-only detached checkout of the project at its base. Its contract
//! (`StepKind::ReleaseSetup`) offers `ask` (a decision card, kept in the chat), `file_task` (a
//! code task, or an owner-action task, through the path `mason task add` uses and under selfguard's
//! filing rules), `setup_progress` (the Releases card's progress) and the read-only state tools.

use crate::daemon::Daemon;
use crate::setup_session::{self, Setup};
pub use crate::setup_session::{card_text, norm_title};
use mason_adapter_api::contract::SETUP_STEPS;
use mason_adapter_api::StepKind;
use mason_store::owner_sessions::OwnerSessionRow;
use serde_json::Value;
use std::sync::Arc;

/// The session kind.
pub const KIND: &str = "release-setup";

/// What the shared setup session code (`setup_session`) needs to know about this one.
pub const SETUP: Setup = Setup {
    kind: KIND,
    name: "release setup",
    title: "Release setup",
    step: StepKind::ReleaseSetup,
    intervention: "release_setup_start",
    seed,
};

/// The built-in release setup instructions (`prompts/release-setup.md`). The placeholders are
/// `{project}`, `{repo_path}`, `{base_branch}` and `{forge}`.
pub const SETUP_INSTRUCTIONS: &str = include_str!("../../../prompts/release-setup.md");

/// The instructions for `p`: the project's own `.mason/prompts/release-setup.md` on its base commit
/// when it has one (never an uncommitted edit in a worktree), else the built-in.
pub fn prompt(p: &crate::config::ProjectCfg) -> String {
    crate::prompts::load_pack_file(p, "release-setup.md")
        .unwrap_or_else(|_| SETUP_INSTRUCTIONS.to_string())
}

/// The first turn's text for `project`: the instructions, then the project's open tasks as data.
pub fn seed(d: &Daemon, p: &crate::config::ProjectCfg) -> String {
    let mut text = setup_session::fill(p, &prompt(p));
    text.push_str(&setup_session::open_tasks_block(d, &p.id));
    text
}

/// `mason release setup start <project>`: the open setup session of the project, or a new one
/// whose first turn begins at once.
pub fn start(d: &Arc<Daemon>, project: &str, who: &str) -> Result<Value, (u16, String)> {
    setup_session::start(d, &SETUP, project, who)
}

/// `mason release setup open <project>`: the open setup session, or the newest ended one opened
/// again. The same conversation every time.
pub fn open(d: &Arc<Daemon>, project: &str, who: &str) -> Result<Value, (u16, String)> {
    setup_session::open(d, &SETUP, project, who)
}

/// `file_task` from the session's agent (see [`setup_session::file_task`]).
pub fn file_task(d: &Arc<Daemon>, id: u64, a: &Value) -> Result<String, String> {
    setup_session::file_task(d, &SETUP, id, a)
}

// ---- progress ------------------------------------------------------------------------------

/// Each step of the setup and its state (`pending`, `doing` or `done`), in order: what the agent
/// reported last, and `first_build` from a build record made since the session opened.
pub fn progress(
    d: &Daemon,
    w: &mason_engine::World,
    s: &OwnerSessionRow,
) -> Vec<(&'static str, String)> {
    let mut out = setup_session::progress(d, &SETUP_STEPS, s);
    let built = w
        .releases
        .values()
        .any(|r| s.project == Some(r.project.0) && r.created_at.0 >= s.opened_ms);
    if built {
        if let Some(e) = out.iter_mut().find(|(n, _)| *n == "first_build") {
            e.1 = "done".into();
        }
    }
    out
}

/// The progress of the open setup session of `project` (a name), if one is open.
pub fn open_progress(
    d: &Daemon,
    w: &mason_engine::World,
    project: &str,
) -> Option<(u64, Vec<(&'static str, String)>)> {
    let pid = w.projects.values().find(|p| p.name == project)?.id;
    let s = setup_session::open_of(d, &SETUP, pid)?;
    Some((s.id, progress(d, w, &s)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_instructions_name_every_placeholder() {
        for p in ["{project}", "{repo_path}", "{base_branch}", "{forge}"] {
            assert!(SETUP_INSTRUCTIONS.contains(p), "{p}");
        }
    }

    #[test]
    fn the_built_in_prompt_is_clean_and_small() {
        for gone in [
            "#1704",
            "#1682",
            "#1692",
            "Status: DRAFT",
            "ask_owner",
            "setup-status",
            "--notes-only",
        ] {
            assert!(!SETUP_INSTRUCTIONS.contains(gone), "{gone}");
        }
        assert!(
            SETUP_INSTRUCTIONS.len() < 32768,
            "{}",
            SETUP_INSTRUCTIONS.len()
        );
    }

    #[test]
    fn every_catalog_secret_is_read_by_a_template() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/release");
        let mut templates = String::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "yml") {
                templates.push_str(&std::fs::read_to_string(e.path()).unwrap());
            }
        }
        let start = SETUP_INSTRUCTIONS.find("## 8. Secrets catalog").unwrap();
        let end = SETUP_INSTRUCTIONS.find("## 9.").unwrap();
        let mut n = 0;
        for line in SETUP_INSTRUCTIONS[start..end]
            .lines()
            .filter(|l| l.starts_with("| "))
        {
            let names = line.split('|').nth(2).unwrap_or("");
            for name in names.split('`').skip(1).step_by(2) {
                n += 1;
                assert!(templates.contains(name), "{name} is read by no template");
            }
        }
        assert!(n >= 20, "{n}");
    }

    #[test]
    fn titles_compare_by_their_words() {
        assert_eq!(
            norm_title("Stop the  release-workflow, publishing!"),
            "stop the release workflow publishing"
        );
    }

    #[test]
    fn a_card_reads_as_a_question_with_numbered_options() {
        let t = card_text(&json!({"ask": "Which?", "why": "Only you know.",
            "options": [{"label": "A", "recommended": true}, {"label": "B"}]}));
        assert_eq!(t, "Which?\nOnly you know.\n1. A (recommended)\n2. B");
    }
}
