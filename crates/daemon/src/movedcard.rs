// SPDX-License-Identifier: GPL-3.0-or-later

//! A waiting agent question says when its branch has moved (task 4638, decision 4328).
//!
//! The branch head is kept with the question as it is recorded. While the card waits, the served
//! card (never the stored one, so its hash and option numbers stay) says that the head differs
//! and offers to ask afresh. MASON resumes nothing by itself.

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::card::{Card, CardOption, Who};
use mason_core::{Task, TaskId};
use mason_landing::git;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// The task override that holds the head a question was asked at.
const ASKED: &str = "question.asked_head";
/// The added option's label; a stored answer that starts with it is not a real answer.
pub const LOOK_AGAIN: &str = "Look again: ask me afresh from the new commits";
/// How long a head read from git is believed.
const FRESH: Duration = Duration::from_secs(5);
/// The most new commit subjects an agent is told.
const SUBJECTS: usize = 20;

/// The branch head then and now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub old: String,
    pub new: String,
    pub count: u64,
    pub subjects: Vec<String>,
}

pub type Cache = std::collections::HashMap<TaskId, (Instant, String, Option<Moved>)>;

fn short(sha: &str) -> &str {
    sha.get(..10).unwrap_or(sha)
}

/// Keep the branch head with the question whose card hashes to `hash`.
pub fn record(d: &Daemon, task: TaskId, hash: &str) {
    let Some(head) = head(d, task) else { return };
    let text = json!({"hash": hash, "head": head}).to_string();
    if let Err(e) = d
        .store
        .set_task_override(task.0, ASKED, &text, "mason", now_ms())
    {
        tracing::warn!(task = task.0, "cannot record the head of a question: {e}");
    }
}

fn head(d: &Daemon, task: TaskId) -> Option<String> {
    let project = d.world().ok()?.tasks.get(&task)?.project;
    let p = d.project(project)?;
    git::rev_parse(&p.path, &p.branch(task.0))
        .ok()
        .map(|s| s.trim().to_string())
}

/// What moved since the card with `hash` was asked, read from git now.
pub fn now(d: &Daemon, task: TaskId, hash: &str) -> Option<Moved> {
    let (text, _, _) = d.store.task_override_row(task.0, ASKED).ok().flatten()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    if v["hash"].as_str() != Some(hash) {
        return None;
    }
    let old = v["head"].as_str()?.to_string();
    let new = head(d, task)?;
    if old == new {
        return None;
    }
    let project = d.world().ok()?.tasks.get(&task)?.project;
    let repo = d.project(project)?.path.clone();
    let range = format!("{old}..{new}");
    let count = git::run(&repo, &["rev-list", "--count", &range])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let max = format!("--max-count={SUBJECTS}");
    let subjects = git::run(&repo, &["log", "--format=%s", &max, &range])
        .map(|s| s.lines().map(String::from).collect())
        .unwrap_or_default();
    Some(Moved {
        old,
        new,
        count,
        subjects,
    })
}

/// [`now`], read from git at most once per [`FRESH`]: `card_of` is called often.
pub fn cached(d: &Daemon, task: TaskId, hash: &str) -> Option<Moved> {
    let lock = || d.moved_cards.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, h, m)) = lock().get(&task) {
        if h == hash && at.elapsed() < FRESH {
            return m.clone();
        }
    }
    let m = now(d, task, hash);
    lock().insert(task, (Instant::now(), hash.to_string(), m.clone()));
    m
}

/// Say on the served card that the branch moved, and offer to ask afresh.
pub fn mark(d: &Daemon, t: &Task, hash: &str, card: &mut Card) {
    let Some(m) = cached(d, t.id, hash) else {
        return;
    };
    let line = format!(
        "The branch has moved since this was asked: `{}` to `{}`, {} commits. The question may \
         be out of date.",
        short(&m.old),
        short(&m.new),
        m.count
    );
    card.why = format!("{line}\n{}", card.why);
    card.options.push(CardOption {
        label: LOOK_AGAIN.to_string(),
        recommended: false,
        owner_steps: vec![],
        who: Who::Mason,
        wait_for: vec![],
    });
}

/// Is this the offer [`mark`] adds?
pub fn is_look_again(option: &CardOption) -> bool {
    option.label == LOOK_AGAIN && option.who == Who::Mason
}

/// Was the question only put back to the agent, not answered?
pub fn looked_again(answer: &str) -> bool {
    answer.starts_with(LOOK_AGAIN)
}

/// What the resumed agent is told of the move. `look_again`: the owner asked for a new look.
pub fn note(m: &Moved, look_again: bool) -> String {
    let commits: String = m.subjects.iter().map(|s| format!("\n- {s}")).collect();
    let moved = format!(
        "The branch has moved since you asked: {} to {}, {} commits:{commits}",
        m.old, m.new, m.count
    );
    if look_again {
        format!(
            "(This is not an answer to the question. {moved}\nCheck with `fetch_ci` whether the \
             question still stands. Then go on, or ask a new question: it will reach the owner.)"
        )
    } else {
        format!("({moved}\nWork from the new head, not the old commit.)")
    }
}
