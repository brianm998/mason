// SPDX-License-Identifier: GPL-3.0-or-later

//! The rehearsal of the release setup session on a project's known gaps (docs/releases/pilots).
//!
//! The setup session is an LLM agent, so nothing here runs it. This is the deterministic
//! stand-in: a snapshot is a small text file listing facts about a project's release files
//! (what the bump touches, how build numbers are made, what the workflows attach, and the
//! open tasks). `check` turns it into one finding per hand-list item, and links a finding to
//! an open task that already covers it, so a session would not file a duplicate.
//!
//! Snapshot lines are `key: value`; `#` starts a comment; a key may repeat.
//!
//! ```text
//! bump.skips: core/Cargo.lock
//! task: reelvault 1680 covers=R1,R2
//! ```

use std::collections::BTreeMap;

/// An open task that covers some hand-list items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTask {
    pub project: String,
    pub id: u64,
    pub covers: Vec<String>,
}

/// The parsed facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub facts: BTreeMap<String, Vec<String>>,
    pub tasks: Vec<OpenTask>,
}

/// One gap the session finds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// `R1`..`R13`.
    pub id: &'static str,
    pub title: &'static str,
    pub evidence: String,
    /// The open task that already covers it.
    pub linked_task: Option<u64>,
    /// Would the session file a new task for it?
    pub new: bool,
}

/// Parse a snapshot. A line that is not `key: value` is a problem naming its number.
pub fn parse_snapshot(text: &str) -> Result<Snapshot, String> {
    let mut s = Snapshot::default();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            return Err(format!("line {}: expected `key: value`", i + 1));
        };
        let (k, v) = (k.trim(), v.trim());
        if k == "task" {
            let mut parts = v.split_whitespace();
            let (Some(project), Some(id), Some(covers)) = (
                parts.next(),
                parts.next().and_then(|n| n.parse::<u64>().ok()),
                parts.next().and_then(|c| c.strip_prefix("covers=")),
            ) else {
                return Err(format!(
                    "line {}: task wants `<project> <id> covers=R1,R2`",
                    i + 1
                ));
            };
            s.tasks.push(OpenTask {
                project: project.to_string(),
                id,
                covers: covers.split(',').map(|c| c.trim().to_string()).collect(),
            });
        } else {
            s.facts
                .entry(k.to_string())
                .or_default()
                .push(v.to_string());
        }
    }
    Ok(s)
}

impl Snapshot {
    fn all(&self, key: &str) -> Vec<&str> {
        self.facts
            .get(key)
            .map(|v| {
                v.iter()
                    .map(String::as_str)
                    .filter(|x| *x != "none")
                    .collect()
            })
            .unwrap_or_default()
    }

    fn one(&self, key: &str) -> Option<&str> {
        self.all(key).first().copied()
    }

    fn link(&self, id: &str) -> Option<u64> {
        self.tasks
            .iter()
            .find(|t| t.covers.iter().any(|c| c == id))
            .map(|t| t.id)
    }
}

fn finding(s: &Snapshot, id: &'static str, title: &'static str, evidence: String) -> Finding {
    let linked_task = s.link(id);
    Finding {
        id,
        title,
        evidence,
        linked_task,
        new: linked_task.is_none(),
    }
}

/// Every gap the snapshot shows, in item order.
pub fn check(s: &Snapshot) -> Vec<Finding> {
    let mut out = vec![];
    let mut add = |id, title, evidence: Option<String>| {
        if let Some(e) = evidence {
            out.push(finding(s, id, title, e));
        }
    };
    let list = |key: &str, what: &str| {
        let v = s.all(key);
        (!v.is_empty()).then(|| format!("{what}: {}", v.join(", ")))
    };
    let skipped = |name: &str| {
        s.all("bump.skips")
            .iter()
            .any(|f| f.ends_with(name))
            .then(|| format!("the bump script does not write {name}"))
    };
    add(
        "R1",
        "bump skips core/Cargo.lock; the next CI --locked fails",
        skipped("Cargo.lock"),
    );
    add(
        "R2",
        "bump skips AppVersion.swift (stale version, wrong repository)",
        skipped("AppVersion.swift"),
    );
    add(
        "R3",
        "iOS build number is fixed",
        s.one("ios.build_number")
            .filter(|v| v.starts_with("fixed"))
            .map(|v| format!("ios.build_number: {v}")),
    );
    add(
        "R4",
        "Android versionCode is computed from the version; a second build of one version cannot upload",
        s.one("android.version_code").filter(|v| v.starts_with("from-version")).map(|v| format!("android.version_code: {v}")),
    );
    add(
        "R5",
        "tags carry no build number",
        s.one("tag.pattern")
            .filter(|p| !p.contains("{build}"))
            .map(|p| format!("tag.pattern: {p}")),
    );
    let red = s
        .one("play.red_runs")
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(0);
    add(
        "R6",
        "the Play upload is red and nobody was told",
        (red > 0 && s.one("play.notified") != Some("yes"))
            .then(|| format!("{red} red Play runs, no notice")),
    );
    add(
        "R7",
        "each workflow reruns CI",
        list("workflow.reruns_ci", "workflows"),
    );
    add(
        "R8",
        "unsigned macOS packages can be attached",
        list("asset.unsigned", "unsigned assets"),
    );
    add(
        "R9",
        "the .ipa and .aab are not attached",
        list("asset.missing", "not attached"),
    );
    let no_sums = s.one("checksums").is_none();
    let no_check = s.one("asset_check").is_none();
    add(
        "R10",
        "no checksums and no asset check",
        (no_sums || no_check).then(|| {
            format!(
                "checksums: {}; asset check: {}",
                if no_sums { "none" } else { "yes" },
                if no_check { "none" } else { "yes" }
            )
        }),
    );
    add(
        "R11",
        "the draft's privacy link points at a branch that does not exist",
        s.one("draft.privacy_branch")
            .filter(|b| s.all("repo.branches").iter().all(|r| r != b))
            .map(|b| format!("privacy link uses branch {b}")),
    );
    add(
        "R12",
        "a manual dispatch uploads to both stores",
        (s.all("dispatch.uploads").len() > 1).then(|| {
            format!(
                "dispatch uploads to {}",
                s.all("dispatch.uploads").join(", ")
            )
        }),
    );
    add(
        "R13",
        "generated notes are empty",
        (s.one("notes") == Some("empty")).then(|| "generated notes: empty".to_string()),
    );
    out
}
