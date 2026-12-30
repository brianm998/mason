// SPDX-License-Identifier: GPL-3.0-or-later

use super::{draft, problem_seeds, provider_of, render_transcript, target, KIND_PROBLEM};
use crate::daemon::Daemon;
use mason_core::TaskId;
use mason_landing::git;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The refusal that asks for `confirm`.
pub const STEP_RUNNING: &str =
    "the task's step is running; opening a session beside it needs a confirm";

/// Refuse the kinds whose agent needs MASON's own tools.
pub(super) fn stays_in_mason(kind: &str) -> Result<(), (u16, String)> {
    if matches!(
        kind,
        crate::newproject::KIND
            | crate::newproject_plan::KIND
            | crate::release_setup::KIND
            | crate::ci_setup::KIND
            | crate::ownersteps::KIND
    ) {
        return Err((
            409,
            "This session needs MASON's own tools and must stay in MASON.".into(),
        ));
    }
    Ok(())
}

/// What to open in the app for a session. Nothing is marked: the caller does that with
/// [`super::handed_off`] once the app opened. Beside a running step of its task it asks first
/// (`Err` with `step_running`) unless `confirm`.
pub fn handoff(d: &Arc<Daemon>, id: u64, confirm: bool) -> Result<Value, (u16, String)> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| (500, e.to_string()))?
        .ok_or_else(|| (404, format!("No session #{id}.")))?;
    stays_in_mason(&s.kind)?;
    match s.state.as_str() {
        "ended" => return Err((409, "The session has ended; reopen it first.".into())),
        "working" => return Err((409, "The agent is still replying.".into())),
        _ => {}
    }
    if let Some(task) = s.task.map(TaskId) {
        let w = d.world().map_err(|e| (500, e.to_string()))?;
        if !confirm && s.handoff().is_none() && w.open_run(task).is_some_and(|r| d.has_job(r)) {
            return Err((409, STEP_RUNNING.into()));
        }
    }
    let (project, folder, session) = target(d, &s, u64::MAX).ok_or_else(|| {
        (
            409,
            "The session's project or checkout is unavailable.".to_string(),
        )
    })?;
    let provider = crate::adapter_registry::desc(provider_of(d, &s.account, &project)).name;
    let host = mason_platform::host::name()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| (500, "Cannot identify the host of this folder.".to_string()))?;
    let rows = d
        .store
        .owner_messages(id, 0)
        .map_err(|e| (500, e.to_string()))?;
    let seed = match s.kind.as_str() {
        KIND_PROBLEM => problem_seeds(d, id)
            .into_iter()
            .map(|(_, m)| m.text)
            .collect::<Vec<_>>()
            .join("\n\n"),
        crate::owneraction_help::KIND => {
            crate::owneraction_help::seed_for_session(d, id).unwrap_or_default()
        }
        crate::health::KIND => d
            .store
            .health_since(&["evidence"], s.opened_ms)
            .map_err(|e| (500, e.to_string()))?
            .into_iter()
            .filter(|r| r.session == Some(id))
            .map(|r| r.detail)
            .collect::<Vec<_>>()
            .join("\n\n"),
        // The pipeline's figures a turn in MASON would be given.
        crate::reviewchat::KIND => crate::reviewchat::data_block(d, crate::daemon::now_ms()),
        _ => match s.task {
            Some(t) => match crate::ownersteps::help_seed(d, id) {
                Some(seed) => seed,
                None => draft(d, TaskId(t)).map_err(|e| (409, e))?,
            },
            None => String::new(),
        },
    };
    let subject = match s.task {
        Some(t) => format!("task #{t}"),
        None => format!("{} session #{id}", s.kind),
    };
    let transcript = render_transcript(&rows, usize::MAX);
    let brief = format!("# MASON {subject}\n\n{seed}\n\n## Conversation\n\n{transcript}\n\n\
        MASON's session tools are unavailable here. Use `mason task add` to file work or \
        `mason task answer` to answer a pending question. MASON lands work only through its tasks.\n");
    let rules = crate::contentscan::Rules::from_files([]);
    let brief_file = write_brief(&folder, &rules.redact_secrets(&brief).0)
        .map_err(|e| (500, format!("Cannot save a private handoff brief: {e}")))?;
    let name = brief_file.file_name().unwrap().to_string_lossy();
    let prompt = format!("Read {name} in this folder and continue MASON {subject}.");
    Ok(
        json!({"provider": provider, "account": s.account, "folder": folder,
        "session": session, "mode": if session.is_some() {"resume"} else {"new"},
        "host": host, "brief_file": brief_file, "prompt": rules.redact_secrets(&prompt).0}),
    )
}

fn write_brief(folder: &Path, text: &str) -> Result<PathBuf, String> {
    let rel = git::run(folder, &["rev-parse", "--git-path", "info/exclude"])
        .map_err(|e| e.to_string())?;
    let exclude = folder.join(rel.trim());
    const RULE: &str = "/.mason-handoff-*.md";
    let io = |e: std::io::Error| e.to_string();
    if !std::fs::read_to_string(&exclude)
        .unwrap_or_default()
        .lines()
        .any(|l| l == RULE)
    {
        if let Some(dir) = exclude.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(exclude)
            .map_err(io)?;
        writeln!(file, "\n{RULE}").map_err(io)?;
    }
    // Exclusive creation avoids overwriting existing files or following a checkout symlink.
    // Check Git's effective rules (including tracked paths and .gitignore overrides) before writing.
    let mut file = tempfile::Builder::new()
        .prefix(".mason-handoff-")
        .suffix(".md")
        .tempfile_in(folder)
        .map_err(io)?;
    let name = file.path().file_name().unwrap().to_string_lossy();
    if !git::ok(folder, &["check-ignore", "-q", "--", &name]) {
        return Err("Git would include the brief in this checkout.".into());
    }
    file.write_all(text.as_bytes()).map_err(io)?;
    file.keep().map(|(_, path)| path).map_err(|e| e.to_string())
}
