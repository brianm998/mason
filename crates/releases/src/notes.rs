// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules of a build's release notes (task 1697, decision 1860). Pure: the daemon gathers
//! what landed, asks an agent, and records what this module makes of the answer.
//!
//! - The agent answers in lines, `section | text | ids`. A line that cites no id the daemon
//!   gave it is dropped, so every kept line traces to a task or a commit ([`parse`]).
//! - The body is rendered from the kept lines in the train's style. The ids are kept in the
//!   record and printed only when asked for.
//! - When there is no agent answer the notes are the plain list of titles ([`fallback`]).
//! - A build that turns public makes the notes of newer drafts repeat what it shipped, so they
//!   are written again from the new baseline, unless the owner edited them ([`decide`]).

use crate::config::NotesStyle;

/// A task that landed in the range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskItem {
    pub id: u64,
    pub title: String,
    /// One short paragraph of the task's body.
    pub summary: String,
}

/// A commit with no task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitItem {
    /// The short sha, which is also the commit's id in a line.
    pub sha: String,
    pub subject: String,
}

/// What the notes are made from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub train: String,
    pub style: NotesStyle,
    /// The tag of the last public build the range starts at; `None` when there is none.
    pub baseline: Option<String>,
    pub tasks: Vec<TaskItem>,
    pub commits: Vec<CommitItem>,
    /// The last public release's notes, for tone only.
    pub previous_notes: String,
}

/// The id a task has in a line.
pub fn task_id(n: u64) -> String {
    format!("#{n}")
}

impl Input {
    /// Every id a line may cite.
    pub fn known_ids(&self) -> Vec<String> {
        self.tasks
            .iter()
            .map(|t| task_id(t.id))
            .chain(self.commits.iter().map(|c| c.sha.clone()))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && self.commits.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    New,
    Fixed,
    Changed,
    Internal,
}

impl Section {
    pub const ALL: [Section; 4] = [
        Section::New,
        Section::Fixed,
        Section::Changed,
        Section::Internal,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Section::New => "new",
            Section::Fixed => "fixed",
            Section::Changed => "changed",
            Section::Internal => "internal",
        }
    }

    pub fn from_name(s: &str) -> Option<Section> {
        let s = s.trim().to_ascii_lowercase();
        Section::ALL.into_iter().find(|x| x.name() == s)
    }

    fn heading(self) -> &'static str {
        match self {
            Section::New => "New",
            Section::Fixed => "Fixed",
            Section::Changed => "Changed",
            Section::Internal => "Internal",
        }
    }
}

/// One line of the notes and what it traces to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub section: Section,
    pub text: String,
    pub ids: Vec<String>,
}

/// An id as the daemon wrote it: tasks with `#`, commits as the short sha. A task number the
/// agent wrote without the `#` still matches.
fn normal(tok: &str, known: &[String]) -> Option<String> {
    let t = tok
        .trim()
        .trim_matches(|c| c == '[' || c == ']' || c == '(' || c == ')');
    if t.is_empty() {
        return None;
    }
    let with_hash = format!("#{}", t.trim_start_matches('#'));
    known.iter().find(|k| **k == t || **k == with_hash).cloned()
}

/// The lines of an agent's answer that cite at least one known id. A line is
/// `section | text | id, id`; with two fields it is `text | ids` in the changed section. Lines
/// without a known id, without text, or in no such shape are dropped, and unknown ids are
/// removed from the lines that stay.
pub fn parse(output: &str, known: &[String]) -> Vec<Line> {
    let mut out = vec![];
    for raw in output.lines() {
        let raw = raw.trim().trim_start_matches(['-', '*']).trim();
        let parts: Vec<&str> = raw.splitn(3, '|').map(str::trim).collect();
        let (section, text, ids) = match parts.as_slice() {
            [s, t, i] => match Section::from_name(s) {
                Some(sec) => (sec, *t, *i),
                None => continue,
            },
            [t, i] => (Section::Changed, *t, *i),
            _ => continue,
        };
        if text.is_empty() {
            continue;
        }
        let mut kept: Vec<String> = vec![];
        for tok in ids.split([',', ';', ' ']) {
            if let Some(id) = normal(tok, known) {
                if !kept.contains(&id) {
                    kept.push(id);
                }
            }
        }
        if kept.is_empty() {
            continue;
        }
        out.push(Line {
            section,
            text: text.to_string(),
            ids: kept,
        });
    }
    out
}

fn ids_suffix(l: &Line, show_ids: bool) -> String {
    if show_ids {
        format!(" ({})", l.ids.join(", "))
    } else {
        String::new()
    }
}

/// Prose for an app that shows the body to users: plain bullets, no sections, no ids, and
/// nothing of the work that changes nothing for them.
pub fn render_user_facing(lines: &[Line], show_ids: bool) -> String {
    let body: Vec<String> = lines
        .iter()
        .filter(|l| l.section != Section::Internal)
        .map(|l| format!("- {}{}", l.text, ids_suffix(l, show_ids)))
        .collect();
    if body.is_empty() {
        "Improvements and fixes under the hood.".to_string()
    } else {
        body.join("\n")
    }
}

/// Grouped as new, fixed, changed and internal; a section with no line is left out.
pub fn render_changelog(lines: &[Line], show_ids: bool) -> String {
    let mut parts: Vec<String> = vec![];
    for s in Section::ALL {
        let of: Vec<String> = lines
            .iter()
            .filter(|l| l.section == s)
            .map(|l| format!("- {}{}", l.text, ids_suffix(l, show_ids)))
            .collect();
        if !of.is_empty() {
            parts.push(format!("### {}\n{}", s.heading(), of.join("\n")));
        }
    }
    parts.join("\n\n")
}

pub fn render(style: NotesStyle, lines: &[Line], show_ids: bool) -> String {
    match style {
        NotesStyle::UserFacing => render_user_facing(lines, show_ids),
        NotesStyle::Changelog => render_changelog(lines, show_ids),
    }
}

/// The notes when no agent answered: one line per task title and per commit subject, in the
/// changed section, each citing its id. The body is the plain list.
pub fn fallback(input: &Input) -> (Vec<Line>, String) {
    let mut lines: Vec<Line> = input
        .tasks
        .iter()
        .map(|t| Line {
            section: Section::Changed,
            text: t.title.trim().to_string(),
            ids: vec![task_id(t.id)],
        })
        .collect();
    lines.extend(input.commits.iter().map(|c| Line {
        section: Section::Changed,
        text: c.subject.trim().to_string(),
        ids: vec![c.sha.clone()],
    }));
    let body = lines
        .iter()
        .map(|l| format!("- {}", l.text))
        .collect::<Vec<_>>()
        .join("\n");
    (lines, body)
}

/// The footer with `{version}`, `{build}` and `{tag}` filled in (task 2526).
pub fn fill_footer(footer: &str, version: &str, build: u64, tag: &str) -> String {
    footer
        .replace("{version}", version)
        .replace("{build}", &build.to_string())
        .replace("{tag}", tag)
        .trim_end()
        .to_string()
}

/// The draft's body: the generated (or owner-edited) part, a blank line, then the filled
/// footer. The footer is never part of the recorded notes, so it is added exactly once per
/// write. With no footer the body is returned as it is.
pub fn with_footer(body: &str, footer: Option<&str>) -> String {
    match footer.map(str::trim).filter(|f| !f.is_empty()) {
        None => body.to_string(),
        Some(f) if body.trim().is_empty() => f.to_string(),
        Some(f) => format!("{}\n\n{f}", body.trim_end()),
    }
}

/// The monitor-only "new since build N" list: the text of every line that cites something that
/// landed since that build.
pub fn new_since(lines: &[Line], since_ids: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| l.ids.iter().any(|i| since_ids.contains(i)))
        .map(|l| l.text.clone())
        .collect()
}

/// What to do with a newer draft's notes when `public` turns public.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Regen {
    /// Write them again from the new baseline.
    Regenerate,
    /// The owner edited them: leave them and flag that they may repeat what `public` shipped.
    Flag,
    /// Not a newer draft.
    Keep,
}

pub fn decide(build: u64, edited: bool, public: u64) -> Regen {
    if build <= public {
        Regen::Keep
    } else if edited {
        Regen::Flag
    } else {
        Regen::Regenerate
    }
}

#[cfg(test)]
mod footer_tests {
    use super::*;

    #[test]
    fn footer_is_filled_and_appended_once() {
        let f = fill_footer("v{version} b{build} {tag}\n", "1.2.3", 7, "v1.2.3-7");
        assert_eq!(f, "v1.2.3 b7 v1.2.3-7");
        assert_eq!(with_footer("- a\n", Some(&f)), "- a\n\nv1.2.3 b7 v1.2.3-7");
        assert_eq!(with_footer("", Some(&f)), f);
        assert_eq!(with_footer("- a", None), "- a");
    }
}
