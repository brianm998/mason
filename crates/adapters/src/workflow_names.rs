// SPDX-License-Identifier: GPL-3.0-or-later

//! Which job and step names a train's workflow files have (task 3857), to tell a
//! `[release.steps]` entry that can never match before anything is tagged.
//!
//! There is no YAML parser here: this reads the block style GitHub workflows are written in,
//! and calls a file not understood (`None`) when it meets anything it could misread (an anchor,
//! a flow mapping where a job or step is expected, a name over two lines). Nothing is refused
//! because of a file that is not understood.

use crate::github_release::Train;
use mason_adapter_api::release_provider::NameCheck;

/// Names GitHub gives steps of its own.
const OWN_STEPS: [&str; 4] = [
    "Set up job",
    "Complete job",
    "Initialize containers",
    "Stop containers",
];
/// How deep calls of local reusable workflows are followed.
const MAX_DEPTH: usize = 4;

#[derive(Default)]
struct Job {
    id: String,
    name: Option<String>,
    /// The reusable workflow the job calls.
    uses: Option<String>,
    matrix: bool,
    steps: Vec<String>,
    /// A step with no `name:`: GitHub shows it as `Run ...`.
    unnamed: bool,
}

struct Line {
    indent: usize,
    /// Starts a list item.
    dash: bool,
    /// The column of the key or value.
    col: usize,
    key: Option<String>,
    value: String,
}

/// A one-line scalar. `None`: empty, or a form that is not read here.
fn scalar(v: &str) -> Option<String> {
    let v = v.trim();
    let first = v.chars().next()?;
    if "&*{[|>!".contains(first) {
        return None;
    }
    if first != '"' && first != '\'' {
        let plain = v.split(" #").next().unwrap_or(v).trim();
        return (!plain.is_empty() && !plain.starts_with('#')).then(|| plain.to_string());
    }
    let (text, rest) = quoted(v)?;
    let rest = rest.trim();
    (rest.is_empty() || rest.starts_with('#')).then_some(text)
}

/// The text of the quoted string `v` starts with, and what follows it.
fn quoted(v: &str) -> Option<(String, &str)> {
    let q = v.chars().next()?;
    let mut out = String::new();
    let mut it = v.char_indices().skip(1).peekable();
    while let Some((i, c)) = it.next() {
        if c == q {
            if q == '\'' && it.peek().is_some_and(|x| x.1 == '\'') {
                it.next();
                out.push('\'');
                continue;
            }
            return Some((out, &v[i + 1..]));
        }
        if c == '\\' && q == '"' {
            match it.next()?.1 {
                e @ ('"' | '\\' | '/') => out.push(e),
                _ => return None,
            }
            continue;
        }
        out.push(c);
    }
    None
}

fn key_value(content: &str) -> (Option<String>, String) {
    let ends_key = |rest: &str| rest.is_empty() || rest.starts_with(' ');
    if content.starts_with(['"', '\'']) {
        if let Some((k, rest)) = quoted(content) {
            if let Some(v) = rest.strip_prefix(':').filter(|v| ends_key(v)) {
                return (Some(k), v.trim().to_string());
            }
        }
    } else if !content.starts_with(['{', '[']) {
        let colon = content
            .match_indices(':')
            .find(|(i, _)| ends_key(&content[i + 1..]));
        if let Some((i, _)) = colon {
            let key = content[..i].trim_end();
            if !key.contains(" #") {
                return (Some(key.into()), content[i + 1..].trim().to_string());
            }
        }
    }
    (None, content.to_string())
}

/// The lines that carry structure: no blanks, comments or block scalar bodies.
fn lines(text: &str) -> Option<Vec<Line>> {
    let mut out = vec![];
    let mut block: Option<usize> = None;
    for raw in text.lines() {
        let trimmed = raw.trim_start_matches(' ');
        let indent = raw.len() - trimmed.len();
        if block.is_some_and(|b| trimmed.trim().is_empty() || indent > b) {
            continue;
        }
        block = None;
        let trimmed = trimmed.trim_end();
        if trimmed.trim_start().is_empty() || trimmed.trim_start().starts_with('#') {
            continue;
        }
        if trimmed.starts_with('\t') {
            return None;
        }
        let dash = trimmed == "-" || trimmed.starts_with("- ");
        let content = if dash {
            trimmed[1..].trim_start()
        } else {
            trimmed
        };
        let col = indent + trimmed.len() - content.len();
        let (key, mut value) = key_value(content);
        if value.starts_with('#') {
            value.clear();
        }
        if value.starts_with(['|', '>']) {
            block = Some(col);
        }
        out.push(Line {
            indent,
            dash,
            col,
            key,
            value,
        });
    }
    Some(out)
}

/// The jobs of one workflow file, or `None` when it is not understood.
fn jobs_of(text: &str) -> Option<Vec<Job>> {
    let all = lines(text)?;
    let at = all
        .iter()
        .position(|l| l.indent == 0 && !l.dash && l.key.as_deref() == Some("jobs"))?;
    if !all[at].value.is_empty() {
        return None;
    }
    let block: Vec<&Line> = all[at + 1..]
        .iter()
        .take_while(|l| l.indent > 0 || l.dash)
        .collect();
    let job_indent = block.first()?.indent;
    let mut jobs: Vec<Job> = vec![];
    // Of the current job: the column of its keys, the key being read, and of `steps` the
    // column of the dashes and of the current step's keys.
    let (mut prop, mut section) = (None, String::new());
    let (mut step_dash, mut step_col) = (None, None);
    for (i, l) in block.iter().enumerate() {
        let key = l.key.as_deref();
        // A name that goes on to the next line is not read.
        let goes_on = || block.get(i + 1).is_some_and(|n| n.indent > l.col);
        if key == Some("<<") || l.indent < job_indent {
            return None;
        }
        if l.indent == job_indent {
            if l.dash || !l.value.is_empty() {
                return None;
            }
            jobs.push(Job {
                id: key?.to_string(),
                ..Job::default()
            });
            (prop, step_dash, step_col) = (None, None, None);
            section.clear();
            continue;
        }
        let job = jobs.last_mut()?;
        let prop = *prop.get_or_insert(l.indent);
        if l.indent < prop {
            return None;
        }
        if l.indent == prop && !l.dash {
            section = key?.to_string();
            (step_dash, step_col) = (None, None);
            match section.as_str() {
                "name" if goes_on() => return None,
                "name" => job.name = Some(scalar(&l.value)?),
                "uses" => job.uses = Some(scalar(&l.value)?),
                "strategy" => job.matrix |= l.value.contains("matrix"),
                "steps" if !matches!(l.value.as_str(), "" | "[]") => return None,
                _ => {}
            }
            continue;
        }
        match section.as_str() {
            "strategy" => job.matrix |= key == Some("matrix"),
            "steps" => {
                if l.dash && *step_dash.get_or_insert(l.indent) == l.indent {
                    // A step is a mapping: a key here, or on the lines below a bare dash.
                    if key.is_none() && !l.value.is_empty() {
                        return None;
                    }
                    step_col = key.map(|_| l.col);
                    job.steps.push(String::new());
                } else if l.dash || *step_col.get_or_insert(l.col) != l.col {
                    continue;
                }
                if key == Some("name") {
                    if goes_on() {
                        return None;
                    }
                    *job.steps.last_mut()? = scalar(&l.value)?;
                }
            }
            _ => {}
        }
    }
    for j in &mut jobs {
        j.unnamed = j.steps.iter().any(String::is_empty);
        j.steps.retain(|s| !s.is_empty());
    }
    Some(jobs)
}

/// `name` is `pattern`, each `${{ ... }}` of the pattern standing for any text.
fn is(pattern: &str, name: &str) -> bool {
    let mut parts = vec![];
    let mut rest = pattern;
    while let Some((before, after)) = rest.split_once("${{") {
        let Some((_, after)) = after.split_once("}}") else {
            break;
        };
        parts.push(before);
        rest = after;
    }
    if parts.is_empty() {
        return pattern == name;
    }
    let Some(mut left) = name.strip_prefix(parts[0]) else {
        return false;
    };
    for p in &parts[1..] {
        match left.find(p) {
            Some(i) => left = &left[i + p.len()..],
            None => return false,
        }
    }
    left.ends_with(rest)
}

impl Job {
    fn shown(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    /// `name` is this job: its id or name, with the values GitHub appends for a matrix.
    fn is(&self, name: &str) -> bool {
        let one = |n: &str| n == self.id || is(self.shown(), n);
        one(name)
            || self.matrix
                && name.ends_with(')')
                && name.match_indices(" (").any(|(i, _)| one(&name[..i]))
    }
}

/// What a workflow can show on GitHub.
#[derive(Default)]
struct Names {
    jobs: Vec<Job>,
    /// Step names of the reusable workflows it calls.
    called_steps: Vec<String>,
    unnamed: bool,
}

impl Names {
    fn has(&self, name: &str) -> bool {
        let step = |s: &String| is(s, name) || name.strip_prefix("Post ").is_some_and(|n| is(s, n));
        self.jobs.iter().any(|j| {
            j.is(name)
                || j.steps.iter().any(step)
                || j.uses.is_some() && name.match_indices(" / ").any(|(i, _)| j.is(&name[..i]))
        }) || self.called_steps.iter().any(step)
            || OWN_STEPS.contains(&name)
            || self.unnamed
                && ["Run ", "Pre Run ", "Post Run "]
                    .iter()
                    .any(|p| name.starts_with(p))
    }
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The names of `file`, and of the local reusable workflows it calls.
fn names_of(file: &str, files: &[(String, String)], depth: usize) -> Result<Names, String> {
    let file = base(file);
    let (_, text) = files
        .iter()
        .find(|(f, _)| f == file)
        .ok_or_else(|| format!("{file} is not in the commit"))?;
    let jobs = jobs_of(text).ok_or_else(|| format!("{file} is not understood"))?;
    let mut out = Names {
        unnamed: jobs.iter().any(|j| j.unnamed),
        ..Names::default()
    };
    for uses in jobs.iter().filter_map(|j| j.uses.as_deref()) {
        let Some(local) = uses.strip_prefix("./.github/workflows/") else {
            return Err(format!("{file} calls {uses}, which is not read"));
        };
        if depth >= MAX_DEPTH {
            return Err(format!("{file} calls {uses} too deeply"));
        }
        let called = names_of(local, files, depth + 1)?;
        out.unnamed |= called.unnamed;
        out.called_steps.extend(called.called_steps);
        out.called_steps
            .extend(called.jobs.into_iter().flat_map(|j| j.steps));
    }
    out.jobs = jobs;
    Ok(out)
}

/// Look for every name of the train's `steps` in its workflows.
pub(crate) fn check(train: &Train, files: &[(String, String)]) -> NameCheck {
    let mut out = NameCheck::default();
    let (mut required, mut others) = (vec![], vec![]);
    let mut required_read = true;
    for w in &train.workflows {
        match names_of(&w.file, files, 0) {
            Ok(n) if w.required => required.push(n),
            Ok(n) => others.push(n),
            Err(why) => {
                required_read &= !w.required;
                out.unread.push(why);
            }
        }
    }
    let all_read = out.unread.is_empty();
    let in_required = |k: &str| required.iter().any(|n| n.has(k));
    let anywhere = |k: &str| in_required(k) || others.iter().any(|n| n.has(k));
    let draft = || train.steps.iter().filter(|(_, v)| v == "draft");
    if required_read && !draft().any(|(k, _)| in_required(k)) {
        out.refused.extend(draft().map(|(k, _)| k.clone()));
    }
    if all_read {
        for (name, step) in &train.steps {
            if anywhere(name) || out.refused.contains(name) {
                continue;
            }
            let dead = step.starts_with("destinations:")
                && !train.steps.iter().any(|(k, v)| v == step && anywhere(k));
            if dead {
                out.refused.push(name.clone());
            } else {
                out.missing.push(name.clone());
            }
        }
    }
    out.jobs = required
        .iter()
        .flat_map(|n| n.jobs.iter().map(|j| j.shown().to_string()))
        .collect();
    out
}
