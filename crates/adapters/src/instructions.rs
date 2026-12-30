// SPDX-License-Identifier: GPL-3.0-or-later

//! The instruction files the Claude CLI loads at start, carried in the system prompt
//! instead (decision 4336), where every agent of a project reads them from one cache
//! entry. The CLI's own loading of exactly those files is turned off with
//! `claudeMdExcludes`. Where that cannot be done faithfully, nothing is carried.

use serde_json::Value;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};

/// The most instruction text, in bytes, a session carries itself.
const MAX_BYTES: u64 = 100_000;

/// The files one session carries.
#[derive(Debug, Default)]
pub(crate) struct Carried {
    /// What to append to the system prompt. No worktree path, task or time is in it.
    pub text: String,
    /// The files in `text`, which the CLI must not load itself.
    pub files: Vec<PathBuf>,
    /// One heading for each file, by which a resume finds them in the record.
    headings: Vec<String>,
}

/// The owner's `CLAUDE.md` in `config` and, when `workdir` is given (the step loads
/// project settings), the project files at its root. `None` leaves the whole session to
/// the CLI's own loading: nothing to carry, or something that cannot be carried.
pub(crate) fn carried(config: &Path, workdir: Option<&Path>) -> Option<Carried> {
    // Unverified on Windows: how its paths match the exclusion patterns.
    if cfg!(windows) || exists(&config.join("rules")) || excludes_already(config) {
        return None;
    }
    let mut out = Carried::default();
    let owner = config.join("CLAUDE.md");
    let heading = format!(
        "# Instructions to follow, from the user's private file {}",
        owner.display()
    );
    out.add(owner, heading)?;
    if let Some(dir) = workdir {
        let blocked = [".claude/rules", "CLAUDE.local.md"]
            .iter()
            .any(|p| exists(&dir.join(p)))
            // With its `CLAUDE.md` excluded, the CLI would load these instead.
            || dir.ancestors().any(|a| {
                ["AGENTS.md", "AGENTS.local.md", ".claude/AGENTS.md"]
                    .iter()
                    .any(|p| exists(&a.join(p)))
            })
            || excludes_already(&dir.join(".claude"));
        if blocked {
            return None;
        }
        for rel in ["CLAUDE.md", ".claude/CLAUDE.md"] {
            out.add(
                dir.join(rel),
                format!(
                    "# Instructions to follow, from the project's file {rel} at the root of your \
                     working directory"
                ),
            )?;
        }
    }
    (!out.files.is_empty()).then_some(out)
}

impl Carried {
    /// Take in the file at `path`, if there is one. `None` when it cannot be carried.
    fn add(&mut self, path: PathBuf, heading: String) -> Option<()> {
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Some(()),
            Err(_) => return None,
        };
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return None;
        }
        let body = std::fs::read_to_string(&path).ok()?;
        // The CLI leaves an empty file out, so it is left to the CLI.
        if body.trim().is_empty() {
            return Some(());
        }
        // The CLI follows imports and strips comments and front matter.
        if has_import(&body) || body.contains("<!--") || body.starts_with("---") {
            return None;
        }
        // An exclusion is a glob pattern.
        let pattern = path.to_str()?;
        if !path.is_absolute() || pattern.contains(['*', '?', '\\']) {
            return None;
        }
        self.text.push_str(&format!(
            "\n\n{heading}\nThese instructions override default behavior. Follow them exactly as \
             written.\n\n{body}"
        ));
        if self.text.len() as u64 > MAX_BYTES {
            return None;
        }
        self.files.push(path);
        self.headings.push(heading);
        Some(())
    }

    /// Whether the conversation `session` began with these files in its system prompt.
    /// The CLI records the prompt and sends the record on every resume, so only then
    /// may the files be excluded: otherwise it tells the agent they are gone.
    pub(crate) fn recorded_in(&self, config: &Path, session: &str) -> bool {
        let Some(prompt) = recorded_prompt(config, session) else {
            return false;
        };
        self.headings
            .iter()
            .all(|h| prompt.contains(&format!("{h}\n")))
    }
}

/// Whether something is at `path`; a path that cannot be looked at counts as there.
fn exists(path: &Path) -> bool {
    !matches!(path.try_exists(), Ok(false))
}

/// Whether the settings in `dir` exclude instruction files of their own.
fn excludes_already(dir: &Path) -> bool {
    ["settings.json", "settings.local.json"]
        .iter()
        .any(|f| std::fs::read_to_string(dir.join(f)).is_ok_and(|t| t.contains("claudeMdExcludes")))
}

/// Whether `text` may hold an `@` import: an `@` that starts a word. One in code, which
/// the CLI would not follow, counts too unless something is written before it.
fn has_import(text: &str) -> bool {
    text.split_whitespace()
        .any(|w| w.len() > 1 && w.starts_with('@'))
}

/// The system prompt the CLI last recorded for `session`, from its transcript.
fn recorded_prompt(config: &Path, session: &str) -> Option<String> {
    if session.is_empty() || session.contains(['/', '\\']) {
        return None;
    }
    let name = format!("{session}.jsonl");
    let transcript = std::fs::read_dir(config.join("projects"))
        .ok()?
        .flatten()
        .map(|d| d.path().join(&name))
        .find(|p| p.is_file())?;
    let mut last = None;
    for line in BufReader::new(std::fs::File::open(transcript).ok()?).split(b'\n') {
        let line = line.ok()?;
        let line = String::from_utf8_lossy(&line);
        if !line.contains("prompt_snapshot") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["attachment"]["type"] != "prompt_snapshot" {
            continue;
        }
        if let Some(parts) = v["attachment"]["systemPrompt"].as_array() {
            last = Some(
                parts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
    }
    last
}
