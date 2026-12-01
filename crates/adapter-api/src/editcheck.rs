// SPDX-License-Identifier: GPL-3.0-or-later

//! The per-file check after an edit (s1427, decision 1417): the project's `[edit_check]`
//! tables, and the policy file a session's hooks read them from.

use serde_json::{json, Value};
use std::path::PathBuf;

/// The languages whose compiler errors the check can read. A table is named for one.
pub const LANGUAGES: [&str; 2] = ["rust", "swift"];

/// What a command's argument holds where the file to check goes.
pub const PLACEHOLDER: &str = "{file}";

/// One `[edit_check.<language>]` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditCheck {
    /// Which compiler's error lines the command prints: one of [`LANGUAGES`].
    pub language: String,
    /// Paths in the worktree the check is for (`**` crosses `/`, `*` does not).
    pub globs: Vec<String>,
    /// The parse-only command and its arguments; one holds [`PLACEHOLDER`].
    pub command: Vec<String>,
}

/// What a session's `edit-snapshot` and `edit-check` hooks are given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// The globs are relative to this, and the commands run in it.
    pub worktree: PathBuf,
    pub checks: Vec<EditCheck>,
}

impl Policy {
    pub fn to_json(&self) -> Value {
        let checks: Vec<Value> = self
            .checks
            .iter()
            .map(|c| json!({"language": c.language, "globs": c.globs, "command": c.command}))
            .collect();
        json!({"worktree": self.worktree.display().to_string(), "checks": checks})
    }

    pub fn from_json(v: &Value) -> Option<Policy> {
        let strings = |v: &Value| -> Option<Vec<String>> {
            v.as_array()?
                .iter()
                .map(|s| s.as_str().map(String::from))
                .collect()
        };
        let checks = v["checks"]
            .as_array()?
            .iter()
            .map(|c| {
                Some(EditCheck {
                    language: c["language"].as_str()?.to_string(),
                    globs: strings(&c["globs"])?,
                    command: strings(&c["command"])?,
                })
            })
            .collect::<Option<_>>()?;
        Some(Policy {
            worktree: PathBuf::from(v["worktree"].as_str()?),
            checks,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_policy_round_trips() {
        let p = Policy {
            worktree: "/w".into(),
            checks: vec![EditCheck {
                language: "rust".into(),
                globs: vec!["**/*.rs".into()],
                command: vec!["rustfmt".into(), PLACEHOLDER.into()],
            }],
        };
        assert_eq!(Policy::from_json(&p.to_json()), Some(p));
        assert_eq!(Policy::from_json(&json!({"checks": []})), None);
    }
}
