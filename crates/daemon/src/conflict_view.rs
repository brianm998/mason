// SPDX-License-Identifier: GPL-3.0-or-later

//! The conflict plan of the landing queue as the owner sees it (#2826): for each waiting task the
//! conflicts predicted by a trial merge (#2822), the semantic overlaps (#2823, #2926), the
//! conflicts a batch's assembly already resolved (#2493) or that were resolved ahead (#3052), and
//! why the task is difficult; for each batch a note on how it was chosen. Pure: the daemon feeds
//! [`Inputs`] from its landing state, and the views, the CLI and the progress messages all read
//! the one [`Graph`], so they never disagree.

use mason_landing::semantic::Finding;
use std::collections::{BTreeMap, BTreeSet};

pub const PREDICTED: &str = "predicted";
pub const SEMANTIC: &str = "semantic";
pub const RESOLVED: &str = "resolved";

/// How many waiting tasks a batch's plan note names before it says "and N more".
const NOTE_NAMES: usize = 5;

/// What the daemon knows about one project's waiting tasks.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    /// Predicted conflicts between waiting tasks: `(earlier, later, files)`.
    pub pairs: Vec<(u64, u64, Vec<String>)>,
    /// Predicted conflicts of a task with the base tip.
    pub base: BTreeMap<u64, Vec<String>>,
    /// Semantic overlaps between waiting tasks.
    pub sem_pairs: Vec<(u64, u64, Vec<Finding>)>,
    /// What a task's change breaks in the base tip.
    pub sem_base: BTreeMap<u64, Vec<Finding>>,
    /// Pairs whose conflict a batch assembly resolved; they are never one batch again.
    pub resolved: Vec<(u64, u64)>,
    /// Tasks whose conflict with the base was resolved ahead, with the merge commit.
    pub ahead: BTreeMap<u64, String>,
    /// Why a task is difficult to merge.
    pub difficult: BTreeMap<u64, String>,
}

/// One conflict between a task and another task (`other`), or the base (`None`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub task: u64,
    pub other: Option<u64>,
    pub files: Vec<String>,
    /// [`PREDICTED`], [`SEMANTIC`] or [`RESOLVED`].
    pub kind: &'static str,
    pub evidence: String,
}

/// An edge as one task sees it: against whom, over which files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// `Some(task)`, or `None` for the base.
    pub with: Option<u64>,
    pub files: Vec<String>,
    pub kind: &'static str,
    pub evidence: String,
}

impl Seen {
    /// "#2751" or "base".
    pub fn with_text(&self) -> String {
        self.with.map_or("base".to_string(), |t| format!("#{t}"))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    pub edges: Vec<Edge>,
    pub difficult: BTreeMap<u64, String>,
    pub ahead: BTreeMap<u64, String>,
}

/// The path at the front of an evidence line ("src/a.rs:12 ..."), if it starts with one.
fn path_of(evidence: &str) -> Option<String> {
    let head = evidence.split(':').next()?.trim().trim_matches('`');
    (!head.is_empty() && !head.contains(char::is_whitespace) && head.contains(['.', '/']))
        .then(|| head.to_string())
}

fn finding_edge(task: u64, other: Option<u64>, fs: &[Finding]) -> Edge {
    let files: BTreeSet<String> = fs
        .iter()
        .flat_map(|f| f.evidence.iter().filter_map(|e| path_of(e)))
        .collect();
    Edge {
        task,
        other,
        files: files.into_iter().collect(),
        kind: SEMANTIC,
        evidence: fs
            .iter()
            .map(Finding::message)
            .collect::<Vec<_>>()
            .join(" | "),
    }
}

impl Graph {
    pub fn build(i: &Inputs) -> Graph {
        let mut edges = vec![];
        for (a, b, files) in &i.pairs {
            edges.push(Edge {
                task: *a,
                other: Some(*b),
                files: files.clone(),
                kind: PREDICTED,
                evidence: format!("a trial merge conflicts in {}", files.join(", ")),
            });
        }
        for (t, files) in &i.base {
            let kind = if i.ahead.contains_key(t) {
                RESOLVED
            } else {
                PREDICTED
            };
            edges.push(Edge {
                task: *t,
                other: None,
                files: files.clone(),
                kind,
                evidence: match i.ahead.get(t) {
                    Some(c) => format!("conflict with the base resolved ahead in {c}"),
                    None => format!(
                        "a trial merge with the base conflicts in {}",
                        files.join(", ")
                    ),
                },
            });
        }
        for (a, b, fs) in &i.sem_pairs {
            edges.push(finding_edge(*a, Some(*b), fs));
        }
        for (t, fs) in &i.sem_base {
            edges.push(finding_edge(*t, None, fs));
        }
        for (a, b) in &i.resolved {
            let known = edges.iter().any(|e| {
                e.other.is_some()
                    && ((e.task, e.other) == (*a, Some(*b)) || (e.task, e.other) == (*b, Some(*a)))
            });
            if !known {
                edges.push(Edge {
                    task: *a,
                    other: Some(*b),
                    files: vec![],
                    kind: RESOLVED,
                    evidence: "its conflict was resolved when a batch was assembled".into(),
                });
            }
        }
        Graph {
            edges,
            difficult: i.difficult.clone(),
            ahead: i.ahead.clone(),
        }
    }

    /// Every edge that involves `task`, as `task` sees it.
    pub fn seen_by(&self, task: u64) -> Vec<Seen> {
        self.edges
            .iter()
            .filter_map(|e| {
                let with = if e.task == task {
                    e.other
                } else if e.other == Some(task) {
                    Some(e.task)
                } else {
                    return None;
                };
                Some(Seen {
                    with,
                    files: e.files.clone(),
                    kind: e.kind,
                    evidence: e.evidence.clone(),
                })
            })
            .collect()
    }

    /// The tasks that have an edge or are difficult, ascending.
    pub fn tasks(&self) -> Vec<u64> {
        let mut s: BTreeSet<u64> = self.difficult.keys().copied().collect();
        for e in &self.edges {
            s.insert(e.task);
            s.extend(e.other);
        }
        s.into_iter().collect()
    }

    fn files_text(files: &[String]) -> String {
        match files {
            [] => String::new(),
            [a] => format!(" in {a}"),
            [a, b] => format!(" in {a} and {b}"),
            [a, b, rest @ ..] => format!(" in {a}, {b} and {} more", rest.len()),
        }
    }

    /// One short line on what `task` conflicts with ("conflicts with #2751 in landing.rs;
    /// overlaps #2752 in meaning"), or empty.
    pub fn line(&self, task: u64) -> String {
        let mut parts: Vec<String> = self
            .seen_by(task)
            .iter()
            .map(|s| {
                let with = s.with_text();
                let at = Self::files_text(&s.files);
                match s.kind {
                    SEMANTIC => format!("overlaps {with} in meaning{at}"),
                    RESOLVED if s.with.is_none() => {
                        format!("conflict with the base resolved ahead{at}")
                    }
                    RESOLVED => format!("conflict with {with} already resolved, kept apart"),
                    _ => format!("conflicts with {with}{at}"),
                }
            })
            .collect();
        if let Some(why) = self.difficult.get(&task) {
            parts.push(format!("difficult: {why}"));
        }
        parts.join("; ")
    }

    /// Does `task` wait for a conflict that is still open (not resolved)?
    fn open_edges(&self, task: u64) -> Vec<Seen> {
        self.seen_by(task)
            .into_iter()
            .filter(|s| s.kind != RESOLVED)
            .collect()
    }

    /// The batch's plan note and how many waiting tasks it holds out: `members` is the batch,
    /// `waiting` the project's queue behind it, both in order.
    pub fn plan_note(&self, members: &[u64], waiting: &[u64]) -> (String, u32) {
        let inside = self
            .edges
            .iter()
            .filter(|e| {
                e.kind != RESOLVED
                    && members.contains(&e.task)
                    && e.other.is_some_and(|o| members.contains(&o))
            })
            .count();
        let mut note = match (members.len(), inside) {
            (n, 0) => format!("{n} tasks with no conflict between them"),
            (n, k) => format!("{n} tasks with {k} conflicting pair(s) between them"),
        };
        let mut held = 0u32;
        let mut named = vec![];
        for t in waiting {
            // The later task of a pair is the one that waits; a base conflict waits alone.
            let mut why: Vec<String> = self
                .open_edges(*t)
                .iter()
                .filter(|s| {
                    s.with.is_none_or(|o| {
                        let at = |x: u64| waiting.iter().position(|w| *w == x);
                        at(o).is_none_or(|p| Some(p) < at(*t))
                    })
                })
                .map(|s| format!("{}{}", s.with_text(), Self::files_text(&s.files)))
                .collect();
            let hard = self.difficult.get(t);
            if why.is_empty() && hard.is_none() {
                continue;
            }
            held += 1;
            let text = if why.is_empty() {
                format!("#{t} is difficult: {}", hard.cloned().unwrap_or_default())
            } else {
                why.dedup();
                format!("#{t} conflicts with {}", why.join(" and "))
            };
            named.push(text);
        }
        if !waiting.is_empty() {
            note.push_str(&format!("; {} waiting", waiting.len()));
            if !named.is_empty() {
                let more = named.len().saturating_sub(NOTE_NAMES);
                named.truncate(NOTE_NAMES);
                note.push_str(&format!(": {}", named.join("; ")));
                if more > 0 {
                    note.push_str(&format!("; and {more} more"));
                }
            }
        }
        (note, held)
    }

    /// The whole graph for `mason landing --conflicts`: one line per pair or base edge.
    pub fn graph_lines(&self) -> Vec<String> {
        let mut edges: Vec<&Edge> = self.edges.iter().collect();
        edges.sort_by_key(|e| (e.task, e.other));
        edges
            .iter()
            .map(|e| {
                let to = e.other.map_or("base".to_string(), |o| format!("#{o}"));
                let files = if e.files.is_empty() {
                    "-".to_string()
                } else {
                    e.files.join(", ")
                };
                format!("#{} -- {to}  {}  {files}  {}", e.task, e.kind, e.evidence)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> Inputs {
        Inputs {
            pairs: vec![(2751, 2611, vec!["landing.rs".into()])],
            base: [(2700, vec!["views.rs".into()])].into(),
            ahead: [(2700, "abc1234".to_string())].into(),
            difficult: [(2611, "conflicts with 2 waiting tasks".to_string())].into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_pair_is_seen_by_both_tasks_with_its_file() {
        let g = Graph::build(&inputs());
        assert_eq!(
            g.line(2611),
            "conflicts with #2751 in landing.rs; difficult: conflicts with 2 waiting tasks"
        );
        assert_eq!(g.line(2751), "conflicts with #2611 in landing.rs");
    }

    #[test]
    fn a_base_conflict_resolved_ahead_is_resolved() {
        let g = Graph::build(&inputs());
        let s = g.seen_by(2700);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].kind, RESOLVED);
        assert!(s[0].evidence.contains("abc1234"));
    }

    #[test]
    fn the_plan_note_counts_the_batch_and_names_the_waiting() {
        let g = Graph::build(&inputs());
        let (note, held) = g.plan_note(&[1, 2, 3], &[2751, 2611]);
        assert!(
            note.starts_with("3 tasks with no conflict between them; 2 waiting: "),
            "{note}"
        );
        assert!(
            note.contains("#2611 conflicts with #2751 in landing.rs"),
            "{note}"
        );
        assert_eq!(held, 1, "{note}");
    }

    #[test]
    fn a_semantic_overlap_names_the_files_of_its_evidence() {
        let mut i = Inputs::default();
        i.sem_pairs.push((
            1,
            2,
            vec![Finding {
                kind: mason_landing::semantic::Kind::Literal,
                summary: "adds `x` to `T`".into(),
                evidence: vec!["src/new.rs:3 literal".into()],
            }],
        ));
        let g = Graph::build(&i);
        assert_eq!(g.edges[0].files, vec!["src/new.rs".to_string()]);
        assert_eq!(g.edges[0].kind, SEMANTIC);
        assert!(g
            .line(2)
            .starts_with("overlaps #1 in meaning in src/new.rs"));
    }
}
