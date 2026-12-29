// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules for proposals (Part 13), as pure functions: what counts as a
//! duplicate, what counts as evidence, what a source and severity decide, which
//! caps apply, where a proposal is routed, and how text is redacted before it
//! leaves the machine. No I/O and no clock: the daemon passes everything in.

use std::collections::BTreeSet;

/// Where a proposal came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// An agent working on a task, via `file_proposal`.
    Agent,
    /// Someone who is not the owner, through the tracker.
    Outside,
    /// The owner's own "Improve the pipeline" box or command.
    Owner,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Agent => "agent",
            Source::Outside => "outside",
            Source::Owner => "owner",
        }
    }
    pub fn parse(s: &str) -> Option<Source> {
        match s {
            "agent" => Some(Source::Agent),
            "outside" => Some(Source::Outside),
            "owner" => Some(Source::Owner),
            _ => None,
        }
    }
}

/// How much it matters. An agent says `blocks_task` when its own task cannot finish
/// without the fix; everything else it files is `normal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Severity {
    Normal,
    Blocks,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Severity::Normal => "normal",
            Severity::Blocks => "blocks",
        }
    }
    pub fn parse(s: &str) -> Option<Severity> {
        match s {
            "normal" => Some(Severity::Normal),
            "blocks" => Some(Severity::Blocks),
            _ => None,
        }
    }
}

/// What the policy decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// Waits for the owner.
    Proposed,
    /// Runs.
    Queued,
}

/// The policy table: one disposition per source and severity. The defaults file
/// everything from agents and outsiders for the owner, except what blocks the
/// filing agent's own task, and run what the owner wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub agent_normal: Disposition,
    pub agent_blocks: Disposition,
    pub outside_normal: Disposition,
    pub outside_blocks: Disposition,
    /// Findings of the introspection detectors and the analyst.
    pub introspection: IntrospectionPolicy,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            agent_normal: Disposition::Proposed,
            agent_blocks: Disposition::Queued,
            outside_normal: Disposition::Proposed,
            outside_blocks: Disposition::Proposed,
            introspection: IntrospectionPolicy::default(),
        }
    }
}

impl Policy {
    pub fn decide(&self, source: Source, severity: Severity) -> Disposition {
        match (source, severity) {
            (Source::Owner, _) => Disposition::Queued,
            (Source::Agent, Severity::Normal) => self.agent_normal,
            (Source::Agent, Severity::Blocks) => self.agent_blocks,
            (Source::Outside, Severity::Normal) => self.outside_normal,
            (Source::Outside, Severity::Blocks) => self.outside_blocks,
        }
    }
}

pub fn parse_disposition(s: &str) -> Option<Disposition> {
    match s {
        "proposed" => Some(Disposition::Proposed),
        "queued" => Some(Disposition::Queued),
        _ => None,
    }
}

/// How much an introspection finding matters, as its finder estimates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Impact {
    Low,
    High,
}

impl Impact {
    pub fn name(self) -> &'static str {
        match self {
            Impact::Low => "low",
            Impact::High => "high",
        }
    }
    pub fn parse(s: &str) -> Option<Impact> {
        match s {
            "low" => Some(Impact::Low),
            "high" => Some(Impact::High),
            _ => None,
        }
    }
}

/// How much work the fix looks like, as its finder estimates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cost {
    Small,
    Large,
}

impl Cost {
    pub fn name(self) -> &'static str {
        match self {
            Cost::Small => "small",
            Cost::Large => "large",
        }
    }
    pub fn parse(s: &str) -> Option<Cost> {
        match s {
            "small" => Some(Cost::Small),
            "large" => Some(Cost::Large),
            _ => None,
        }
    }
}

/// What the owner's `[proposals.introspection]` table decides for findings, one
/// disposition per severity and cost. Every key defaults to proposed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntrospectionPolicy {
    pub low_small: Disposition,
    pub low_large: Disposition,
    pub high_small: Disposition,
    pub high_large: Disposition,
}

impl Default for IntrospectionPolicy {
    fn default() -> IntrospectionPolicy {
        IntrospectionPolicy {
            low_small: Disposition::Proposed,
            low_large: Disposition::Proposed,
            high_small: Disposition::Proposed,
            high_large: Disposition::Proposed,
        }
    }
}

impl IntrospectionPolicy {
    /// The config key for an impact and cost, such as `low_small`.
    pub fn key(impact: Impact, cost: Cost) -> String {
        format!("{}_{}", impact.name(), cost.name())
    }

    pub fn decide(&self, impact: Impact, cost: Cost) -> Disposition {
        match (impact, cost) {
            (Impact::Low, Cost::Small) => self.low_small,
            (Impact::Low, Cost::Large) => self.low_large,
            (Impact::High, Cost::Small) => self.high_small,
            (Impact::High, Cost::Large) => self.high_large,
        }
    }

    /// Set the disposition for a config key; `false` if the key is not one of the four.
    pub fn set(&mut self, key: &str, d: Disposition) -> bool {
        match key {
            "low_small" => self.low_small = d,
            "low_large" => self.low_large = d,
            "high_small" => self.high_small = d,
            "high_large" => self.high_large = d,
            _ => return false,
        }
        true
    }
}

/// How many proposals one task, and one project in a day, may file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub per_task: u32,
    pub per_day: u32,
}

impl Default for Caps {
    fn default() -> Caps {
        Caps {
            per_task: 3,
            per_day: 20,
        }
    }
}

impl Caps {
    /// `Err(why)` if one more filing would go over a cap.
    pub fn check(&self, by_this_task: u32, in_last_day: u32) -> Result<(), String> {
        if by_this_task >= self.per_task {
            return Err(format!(
                "this task has already filed {by_this_task} proposals and the limit is {}; put the rest in your final summary",
                self.per_task
            ));
        }
        if in_last_day >= self.per_day {
            return Err(format!(
                "this project has had {in_last_day} proposals in the last 24 hours and the limit is {}; try again tomorrow",
                self.per_day
            ));
        }
        Ok(())
    }
}

/// The words of a text, lower-cased, without punctuation and without words too
/// short or too common to say anything.
fn words(s: &str) -> BTreeSet<String> {
    const STOP: [&str; 14] = [
        "the", "a", "an", "and", "or", "of", "to", "in", "is", "on", "for", "with", "it", "this",
    ];
    s.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| !w.is_empty() && !STOP.contains(&w.as_str()))
        .collect()
}

/// A title in its normal form, for the dedupe key.
pub fn normalise(title: &str) -> String {
    words(title).into_iter().collect::<Vec<_>>().join(" ")
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    a.intersection(b).count() as f64 / a.union(b).count() as f64
}

/// Two proposals are the same if their titles share at least 60% of their words.
/// Titles that differ are compared again on the first 400 characters of the body,
/// so a reworded title over the same problem is still caught, but only when the
/// title also shares a good part of its words (at least 40%).
pub fn similar(title_a: &str, body_a: &str, title_b: &str, body_b: &str) -> bool {
    let (ta, tb) = (words(title_a), words(title_b));
    let t = jaccard(&ta, &tb);
    if t >= 0.6 {
        return true;
    }
    if t < 0.4 {
        return false;
    }
    let cut = |s: &str| s.chars().take(400).collect::<String>();
    jaccard(&words(&cut(body_a)), &words(&cut(body_b))) >= 0.6
}

/// The fewest words a compiler message needs to say which error it is.
const ERROR_WORDS: usize = 4;

/// The compiler errors a text quotes, as `(file name, message)`: without folders, line, column,
/// quotes or the advice after a `;`, so that two quotes of one error compare equal. Reads
/// `file:line:col: error: message`, `error: file: message` and rustc's `error: message` with
/// `--> file` on the next line. A message of fewer than [`ERROR_WORDS`] words is left out.
pub fn compile_errors(text: &str) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        for (at, word) in line.match_indices("error") {
            let (before, after) = (&line[..at], &line[at + word.len()..]);
            let after = after
                .strip_prefix('[')
                .and_then(|r| r.split_once(']'))
                .map_or(after, |(_, r)| r);
            let Some(mut message) = after.strip_prefix(':') else {
                continue;
            };
            // Quoted in running text as inline code: the message ends where the quote does.
            if before.matches('`').count() % 2 == 1 {
                message = message.split('`').next().unwrap_or(message);
            }
            message = message.trim();
            let head = before.trim_end();
            let head = head.strip_suffix("fatal").unwrap_or(head).trim_end();
            let mut file = head
                .strip_suffix(':')
                .and_then(|h| h.split_whitespace().last())
                .and_then(source_name);
            if file.is_none() {
                if let Some((first, rest)) = message.split_once(": ") {
                    if !first.contains(char::is_whitespace) {
                        if let Some(name) = source_name(first) {
                            (file, message) = (Some(name), rest);
                        }
                    }
                }
            }
            let file = file.or_else(|| {
                let at = lines.peek()?.trim_start().strip_prefix("--> ")?;
                source_name(at.trim())
            });
            let (Some(file), Some(message)) = (file, plain_message(message)) else {
                continue;
            };
            out.insert((file, message));
        }
    }
    out
}

/// The file name of `path[:line[:col]]`, if it has an extension.
fn source_name(token: &str) -> Option<String> {
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    let base = base.trim_start_matches(['`', '\'', '"', '(', '[']);
    let name = base.split(':').next().unwrap_or(base);
    let name = name.trim_end_matches(['`', '\'', '"', ')', ']']);
    let (stem, ext) = name.rsplit_once('.')?;
    let ok = !stem.is_empty()
        && (1..=5).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && ext.chars().any(|c| c.is_ascii_alphabetic());
    ok.then(|| name.to_string())
}

/// A compiler message cut before the advice or the prose that follows it, without quotes.
fn plain_message(message: &str) -> Option<String> {
    let message = message.split("; ").next().unwrap_or(message);
    // A new sentence on the same line is the report's own text.
    let end = message
        .match_indices(". ")
        .find(|(i, _)| message[i + 2..].starts_with(char::is_uppercase))
        .map_or(message.len(), |(i, _)| i);
    let bare: String = message[..end]
        .chars()
        .filter(|c| !"`'\"‘’“”".contains(*c))
        .collect();
    let words: Vec<&str> = bare.split_whitespace().collect();
    let joined = words.join(" ");
    (words.len() >= ERROR_WORDS).then(|| joined.trim_end_matches(['.', ',']).to_string())
}

/// Evidence has to point at something: a path, a file with an extension, or a
/// `:<line>` reference, and be long enough to say something.
pub fn evidence_ok(text: &str) -> Result<(), String> {
    let t = text.trim();
    if t.is_empty() {
        return Err(
            "evidence is empty: say what you saw, with the file and line or the output".into(),
        );
    }
    if t.chars().count() < 20 {
        return Err(
            "evidence is too short to check: give the file and line, or the output you saw".into(),
        );
    }
    if locators(t).is_empty() {
        return Err(
            "evidence names no file: give a path, `file.ext` or `file:line` that shows the problem"
                .into(),
        );
    }
    Ok(())
}

/// The evidence a filing is kept with. When the evidence names no file but the body does,
/// the body's files are added to it; text that names no file anywhere is refused, as is an
/// empty or very short evidence.
pub fn evidence_with_body(evidence: &str, body: &str) -> Result<String, String> {
    let Err(why) = evidence_ok(evidence) else {
        return Ok(evidence.to_string());
    };
    let mut named: Vec<String> = vec![];
    for (file, line) in files_named(body) {
        let at = line.map_or(file.clone(), |l| format!("{file}:{l}"));
        if !named.contains(&at) {
            named.push(at);
        }
    }
    let t = evidence.trim();
    if t.chars().count() < 20 || !locators(t).is_empty() || named.is_empty() {
        return Err(why);
    }
    named.truncate(8);
    Ok(format!("{t}\nNamed in the body: {}", named.join(", ")))
}

/// The files a text names, each with its line when it gives one: a name with a file extension,
/// or anything with a `:<line>` suffix. Stricter than [`locators`], which also takes `and/or`
/// and `e.g.`, so that it can be used on a whole body.
fn files_named(text: &str) -> Vec<(String, Option<u32>)> {
    let mut out = vec![];
    for raw in text.split(|c: char| c.is_whitespace() || "`'\"()[],;<>".contains(c)) {
        let tok = raw.trim_matches(|c: char| ".:!?".contains(c));
        if tok.contains("://") {
            continue;
        }
        let (name, rest) = tok.split_once(':').unwrap_or((tok, ""));
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let line = digits.parse::<u32>().ok();
        let base = name.rsplit('/').next().unwrap_or(name);
        let has_ext = base.rsplit_once('.').is_some_and(|(stem, ext)| {
            stem.len() >= 2
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_alphabetic())
        });
        let numbered = line.is_some() && name.chars().any(|c| c.is_ascii_alphabetic());
        if has_ext || numbered {
            out.push((name.trim_start_matches("./").to_string(), line));
        }
    }
    out
}

/// The functions a text names: `fn name`, `name()`, or a snake_case `name(`.
fn functions_named(text: &str) -> BTreeSet<String> {
    const COMMON: [&str; 8] = [
        "clone",
        "collect",
        "default",
        "expect",
        "format",
        "main",
        "to_string",
        "unwrap",
    ];
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = BTreeSet::new();
    for (i, _) in text.match_indices('(') {
        let head = &text[..i];
        let name = &head[head.trim_end_matches(ident).len()..];
        if text[i..].starts_with("()") || name.contains('_') {
            out.insert(name.to_string());
        }
    }
    for (i, _) in text.match_indices("fn ") {
        if !text[..i].ends_with(ident) {
            out.insert(text[i + 3..].chars().take_while(|c| ident(*c)).collect());
        }
    }
    out.retain(|n: &String| n.len() >= 4 && !COMMON.contains(&n.as_str()));
    out
}

/// Two lines of one file this close are taken to be the same place.
const NEAR_LINES: u32 = 20;

/// Whether two paths name one file: equal, or one is the tail of the other (`proposals.rs`
/// and `crates/daemon/src/proposals.rs`). A bare `lib.rs`, `mod.rs` or `main.rs` names too
/// many files to be a tail.
fn same_file(a: &str, b: &str) -> bool {
    let tail = |short: &str, long: &str| {
        !matches!(short, "lib.rs" | "mod.rs" | "main.rs")
            && long
                .strip_suffix(short)
                .is_some_and(|head| head.ends_with('/'))
    };
    a == b || tail(a, b) || tail(b, a)
}

/// The names a text gives that can tie two reports to one defect: a test or item path, as
/// `module::name` with at least two underscores in the last part (the last two segments are
/// compared), and an upper-case identifier with at least two underscores.
pub fn defect_names(text: &str) -> BTreeSet<String> {
    let two = |s: &str| s.matches('_').count() >= 2;
    let mut out = BTreeSet::new();
    for tok in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':')) {
        let mut parts = tok.split("::").map(|p| p.trim_matches(':'));
        let (mut module, mut name) = ("", parts.next().unwrap_or(""));
        for next in parts {
            (module, name) = (name, next);
        }
        if !module.is_empty() && two(name) {
            out.insert(format!("{module}::{name}"));
        }
        for word in tok.split(':') {
            if two(word)
                && word.chars().any(|c| c.is_ascii_uppercase())
                && !word.chars().any(|c| c.is_ascii_lowercase())
            {
                out.insert(word.to_string());
            }
        }
    }
    out
}

/// Whether two reports point at the same place: they name the same file, and either lines
/// close to each other in it, the same function, or the same one of the [`defect_names`].
/// `common` holds the names too many reports carry to tell one defect from another.
pub fn same_place(a: &str, b: &str, common: &BTreeSet<String>) -> bool {
    let (fa, fb) = (files_named(a), files_named(b));
    let mut shared = fa.iter().flat_map(|x| {
        fb.iter()
            .filter(|y| same_file(&x.0, &y.0))
            .map(|y| (x.1, y.1))
    });
    let theirs = defect_names(b);
    let same_name = !functions_named(a).is_disjoint(&functions_named(b))
        || defect_names(a)
            .iter()
            .any(|n| theirs.contains(n) && !common.contains(n));
    shared.any(|lines| {
        same_name || matches!(lines, (Some(x), Some(y)) if x.abs_diff(y) <= NEAR_LINES)
    })
}

/// The path-like tokens in a text: they contain a `/`, or end in a short
/// extension, or carry a `:<line>` suffix.
pub fn locators(text: &str) -> Vec<String> {
    let mut out = vec![];
    for raw in text.split(|c: char| c.is_whitespace() || "`'\"()[],;<>".contains(c)) {
        let tok = raw.trim_matches(|c: char| ".:!?".contains(c));
        if tok.len() < 3 || tok.contains("://") {
            continue;
        }
        let (name, line) = match tok.rsplit_once(':') {
            Some((n, l)) if !l.is_empty() && l.chars().all(|c| c.is_ascii_digit()) => (n, true),
            _ => (tok, false),
        };
        let has_ext = name.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_alphabetic())
                && stem
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_-./".contains(c))
        });
        let has_slash = name.contains('/') && name.chars().any(|c| c.is_ascii_alphanumeric());
        if has_ext || has_slash || (line && name.chars().any(|c| c.is_ascii_alphabetic())) {
            out.push(name.trim_start_matches("./").to_string());
        }
    }
    out
}

/// Where a proposal goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dest {
    /// The project the agent was working in.
    Project,
    /// MASON's own repository (the self project).
    Pipeline,
}

impl Dest {
    pub fn name(self) -> &'static str {
        match self {
            Dest::Project => "project",
            Dest::Pipeline => "pipeline",
        }
    }
}

/// Dest by the paths the evidence cites. It goes to the pipeline only if every
/// cited path is a file of MASON's repository and none exists in the filing
/// project; one path of the project's is enough to keep it there. With nothing
/// cited, or nothing recognised, it stays in the project.
pub fn route(
    cited: &[String],
    in_pipeline_repo: impl Fn(&str) -> bool,
    in_project_repo: impl Fn(&str) -> bool,
) -> Dest {
    if cited.is_empty() {
        return Dest::Project;
    }
    if cited.iter().any(|p| in_project_repo(p)) {
        return Dest::Project;
    }
    if cited.iter().all(|p| in_pipeline_repo(p)) {
        Dest::Pipeline
    } else {
        Dest::Project
    }
}

/// Take out what must not reach a public place: each client name, each client
/// path root (and the home directory), whatever looks like a file path of a client
/// project, and anything that looks like a secret. Whole lines carrying a client's
/// code (fenced blocks) are dropped. Returns the text and how many things went.
pub fn redact(text: &str, client_names: &[String], client_roots: &[String]) -> (String, usize) {
    // Secrets first, with the shared redactor: a key block spans lines.
    let (text, mut n) = crate::redact::secrets(text);
    let mut out = String::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            if fenced {
                out.push_str("[code block removed]\n");
                n += 1;
            }
            continue;
        }
        if fenced {
            continue;
        }
        let mut l = line.to_string();
        for r in client_roots.iter().filter(|r| r.len() >= 3) {
            n += l.matches(r.as_str()).count();
            l = l.replace(r.as_str(), "[client-path]");
        }
        for name in client_names.iter().filter(|c| !c.trim().is_empty()) {
            let lower = l.to_lowercase();
            let needle = name.to_lowercase();
            let mut res = String::new();
            let mut at = 0;
            while let Some(i) = lower[at..].find(&needle) {
                res.push_str(&l[at..at + i]);
                res.push_str("[client]");
                at += i + needle.len();
                n += 1;
            }
            res.push_str(&l[at..]);
            // Lower-casing can shift byte offsets for rare characters; fall back whole.
            l = if lower.len() == l.len() {
                res
            } else {
                l.replace(name.as_str(), "[client]")
            };
        }
        let words: Vec<String> = l
            .split(' ')
            .map(|w| {
                let t = w.trim_matches(|c: char| "`'\"(),;".contains(c));
                let secret = t.len() >= 20
                    && t.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
                    && t.chars().any(|c| c.is_ascii_digit())
                    && t.chars().any(|c| c.is_ascii_alphabetic());
                if secret || t.starts_with("ghp_") || t.starts_with("sk-") {
                    n += 1;
                    "[secret]".to_string()
                } else if t.contains("[client-path]") {
                    // The rest of a client path (its file and folders) goes with the root.
                    "[client-path]".to_string()
                } else if w
                    .trim_matches(|c: char| "`'\",;".contains(c))
                    .ends_with("()")
                    && t.len() > 1
                {
                    // A call such as `chargeCard()` is client code, not prose.
                    n += 1;
                    "[code]".to_string()
                } else if t.starts_with("/Users/")
                    || t.starts_with("/home/")
                    || t.starts_with("/Volumes/")
                {
                    n += 1;
                    "[path]".to_string()
                } else {
                    w.to_string()
                }
            })
            .collect();
        out.push_str(&words.join(" "));
        out.push('\n');
    }
    (out.trim_end().to_string(), n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_title_is_a_duplicate_and_different_is_not() {
        assert!(similar(
            "Flaky test in the landing queue",
            "",
            "flaky test in landing queue!",
            ""
        ));
        assert!(!similar(
            "Flaky test in the landing queue",
            "x",
            "Document the CLI flags",
            "y"
        ));
    }

    #[test]
    fn reworded_title_with_the_same_body_is_caught() {
        let body =
            "the landing queue test fails one run in ten because it sleeps instead of waiting";
        assert!(similar(
            "Landing queue flaky timing",
            body,
            "Flaky landing queue slow test",
            body
        ));
        assert!(!similar(
            "Landing queue flaky timing",
            body,
            "Flaky landing queue slow test",
            "different words entirely here"
        ));
    }

    #[test]
    fn the_same_compile_error_is_found_in_two_texts_with_and_without_line_numbers() {
        // #3907, filed by the CI watch, and #3921, filed by an agent.
        let watch = "Failing: `error: cli/Sources/star/StarCli.swift: 'weak' must not be applied \
            to non-class-bound 'any DispatchSourceTimer'; consider adding a protocol conformance \
            that has a class bound`";
        let agent = "develop run 51509723226: `StarCli.swift:995:35: error: 'weak' must not be \
            applied to non-class-bound 'any DispatchSourceTimer'`. Same error in batch #2257.";
        let want: BTreeSet<_> = [(
            "StarCli.swift".to_string(),
            "weak must not be applied to non-class-bound any DispatchSourceTimer".to_string(),
        )]
        .into();
        assert_eq!(compile_errors(watch), want);
        assert_eq!(compile_errors(agent), want);
        // #3920 quotes it in prose, with a sentence after it; a runner's log has the full path.
        for text in [
            "StarCli.swift:995:35: error: 'weak' must not be applied to non-class-bound \
             'any DispatchSourceTimer'. CLI Build run 51509723292 Linux job also failed.",
            "2026-12-24T08:00:01Z /home/runner/work/cli/StarCli.swift:995:35: error: 'weak' \
             must not be applied to non-class-bound 'any DispatchSourceTimer'",
        ] {
            assert_eq!(compile_errors(text), want, "{text}");
        }
        let rustc = "error[E0425]: cannot find value `total` in this scope\n  \
            --> crates/core/src/sum.rs:4:9";
        assert_eq!(
            compile_errors(rustc),
            [(
                "sum.rs".to_string(),
                "cannot find value total in this scope".to_string()
            )]
            .into()
        );
    }

    #[test]
    fn a_short_generic_error_joins_nothing() {
        for text in [
            "StarCli.swift:3:1: error: expected expression",
            "`error: cli/StarCli.swift: build failed`",
            "error: could not compile `mason-core` (lib) due to 1 previous error",
            "the step ended with error: it did not say which file",
        ] {
            assert!(compile_errors(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn evidence_needs_a_locator() {
        assert!(evidence_ok("").is_err());
        assert!(evidence_ok("   \n ").is_err());
        assert!(evidence_ok("it seems to be broken somehow").is_err());
        assert!(evidence_ok("a.b").is_err(), "too short");
        assert!(evidence_ok("crates/daemon/src/jobs.rs:120 unwrap on a closed channel").is_ok());
        assert!(evidence_ok("the panic message came from main.rs when run twice").is_ok());
        assert!(evidence_ok("see https://example.com for details and more details").is_err());
        assert!(evidence_ok("the output at src:42 shows it dying at once").is_ok());

        // A file named only in the body is enough, and is added to the evidence.
        let said = "the filter matched nothing and it said green";
        let got = evidence_with_body(said, "See `crates/daemon/src/jobs.rs:120`.").unwrap();
        assert!(got.starts_with(said) && got.ends_with("crates/daemon/src/jobs.rs:120"));
        assert!(evidence_ok(&got).is_ok());
        assert!(evidence_with_body(said, "it happens and/or not, e.g. on CI").is_err());
        assert!(evidence_with_body("", "see main.rs").is_err());
        assert!(evidence_with_body("broken", "see main.rs").is_err());

        // The same place: one file, with near lines or the same function.
        let none = BTreeSet::new();
        let a = "crates/daemon/src/jobs.rs:120 unwraps";
        assert!(same_place(a, "jobs.rs:131 panics", &none));
        assert!(!same_place(a, "jobs.rs:400 panics", &none));
        assert!(!same_place(a, "queue.rs:120 panics", &none));
        assert!(same_place(
            "in jobs.rs, run_check() passes",
            "crates/daemon/src/jobs.rs: fn run_check",
            &none
        ));
        assert!(!same_place(
            "jobs.rs: run_check()",
            "queue.rs: run_check()",
            &none
        ));
        assert!(!same_place("src/lib.rs:3 here", "lib.rs:3 there", &none));
    }

    #[test]
    fn reports_that_name_one_test_or_variable_in_one_file_join() {
        // #H589, #H591 and #H593: one defect, no line number for the shared file.
        let h589 = "Config census on develop goes red on regeneration: MASON_BUNDLE_EXIT loses its \
            stated reason\n`docs/config/census.tsv` on develop gives MASON_BUNDLE_EXIT the reason \
            \"The same through the script's output.\", but `python3 -I docs/config/config-census.py` \
            now produces `none found` for it. The name is not in `census-baseline.txt`, so any \
            branch or landing batch that regenerates the census fails \
            `config_census::a_name_added_after_the_census_states_a_reason`.";
        let h591 = "Census regeneration turns MASON_BUNDLE_EXIT into `none found`, reddening the \
            next branch that regenerates it\n`python3 -I docs/config/config-census.py` on current \
            `origin/develop` changes the `stated reason` of `MASON_BUNDLE_EXIT` to `none found`. \
            The row is not in `docs/config/census-baseline.txt`, so \
            `config_census::a_name_added_after_the_census_states_a_reason` fails. The committed \
            census still carries the old text.";
        let h593 = "Regenerating the config census turns MASON_BUNDLE_EXIT's reason into \"none \
            found\", which fails its test\n`python3 -I docs/config/config-census.py` rewrites the \
            committed reason for `MASON_BUNDLE_EXIT` to `none found`. \
            `config_census::a_name_added_after_the_census_states_a_reason` would reject the \
            regenerated file.";
        let none = BTreeSet::new();
        for (a, b) in [(h589, h591), (h589, h593), (h591, h593)] {
            assert!(same_place(a, b, &none), "{a}\n{b}");
        }
        // The variable alone joins them, unless too many reports carry it.
        let a = "docs/config/census.tsv loses MASON_BUNDLE_EXIT";
        let b = "MASON_BUNDLE_EXIT has no reason in census.tsv";
        assert!(same_place(a, b, &none));
        assert!(!same_place(a, b, &defect_names(a)));
        // The test alone does too, however long its path.
        assert!(same_place(
            "census.tsv fails mason_daemon::config_census::a_name_states_a_reason",
            "config_census::a_name_states_a_reason rejects census.tsv",
            &none
        ));
        // Only the file in common, or a name with one underscore, stays apart.
        assert!(!same_place(
            "census.tsv: MASON_BUNDLE_EXIT, census::a_name_states_it",
            "census.tsv: MASON_TEST_ENGINE, census::a_row_is_stale",
            &none
        ));
        assert!(!same_place(
            "census.tsv MAX_ROWS census::is_stale",
            "census.tsv MAX_ROWS census::is_stale",
            &none
        ));
        // The name without a shared file is not a place.
        assert!(!same_place(
            "a.rs MASON_BUNDLE_EXIT",
            "b.rs MASON_BUNDLE_EXIT",
            &none
        ));
    }

    #[test]
    fn policy_defaults_and_overrides() {
        let p = Policy::default();
        assert_eq!(
            p.decide(Source::Agent, Severity::Normal),
            Disposition::Proposed
        );
        assert_eq!(
            p.decide(Source::Agent, Severity::Blocks),
            Disposition::Queued
        );
        assert_eq!(
            p.decide(Source::Outside, Severity::Blocks),
            Disposition::Proposed
        );
        assert_eq!(
            p.decide(Source::Owner, Severity::Normal),
            Disposition::Queued
        );
        let q = Policy {
            agent_normal: Disposition::Queued,
            ..p
        };
        assert_eq!(
            q.decide(Source::Agent, Severity::Normal),
            Disposition::Queued
        );
    }

    #[test]
    fn introspection_defaults_to_proposed_and_each_key_sets_one_cell() {
        let mut p = IntrospectionPolicy::default();
        for i in [Impact::Low, Impact::High] {
            for c in [Cost::Small, Cost::Large] {
                assert_eq!(p.decide(i, c), Disposition::Proposed);
            }
        }
        assert!(p.set("low_small", Disposition::Queued));
        assert_eq!(p.decide(Impact::Low, Cost::Small), Disposition::Queued);
        assert_eq!(p.decide(Impact::Low, Cost::Large), Disposition::Proposed);
        assert_eq!(p.decide(Impact::High, Cost::Small), Disposition::Proposed);
        assert!(p.set("high_large", Disposition::Queued));
        assert_eq!(p.decide(Impact::High, Cost::Large), Disposition::Queued);
        assert!(!p.set("medium_small", Disposition::Queued));
    }

    #[test]
    fn impact_cost_and_keys_parse() {
        assert_eq!(Impact::parse("low"), Some(Impact::Low));
        assert_eq!(Impact::parse("high"), Some(Impact::High));
        assert_eq!(Impact::parse("normal"), None);
        assert_eq!(Cost::parse("small"), Some(Cost::Small));
        assert_eq!(Cost::parse("large"), Some(Cost::Large));
        assert_eq!(Cost::parse("huge"), None);
        assert_eq!(
            IntrospectionPolicy::key(Impact::High, Cost::Small),
            "high_small"
        );
    }

    #[test]
    fn caps_stop_at_the_limit() {
        let c = Caps::default();
        assert!(c.check(2, 19).is_ok());
        assert!(c.check(3, 0).unwrap_err().contains("limit is 3"));
        assert!(c.check(0, 20).unwrap_err().contains("limit is 20"));
    }

    #[test]
    fn routing_follows_the_cited_paths() {
        let mason = |p: &str| p.starts_with("crates/");
        let proj = |p: &str| p.starts_with("app/");
        let c = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(route(&c(&["crates/a.rs"]), mason, proj), Dest::Pipeline);
        assert_eq!(
            route(&c(&["crates/a.rs", "app/x.swift"]), mason, proj),
            Dest::Project
        );
        assert_eq!(route(&c(&["app/x.swift"]), mason, proj), Dest::Project);
        assert_eq!(route(&c(&[]), mason, proj), Dest::Project);
        assert_eq!(route(&c(&["other/file.rs"]), mason, proj), Dest::Project);
    }

    #[test]
    fn redaction_removes_names_roots_code_and_secrets() {
        let text = "Acme Corp's checkout in /Users/me/git/acme/app/Pay.swift fails\n```\nlet secretFn = 1\n```\ntoken ghp_abcdefghijklmnopqrstuvwx1234 here";
        let (r, n) = redact(text, &["Acme Corp".into()], &["/Users/me/git/acme".into()]);
        assert!(!r.to_lowercase().contains("acme"), "{r}");
        assert!(!r.contains("secretFn") && !r.contains("ghp_"), "{r}");
        assert!(r.contains("[code block removed]"));
        assert!(n >= 4);
    }

    #[test]
    fn redaction_takes_the_whole_client_path_and_calls() {
        let (r, _) = redact(
            "see /work/acme/app/Pay.swift where chargeCard() wraps",
            &[],
            &["/work/acme".into()],
        );
        assert!(!r.contains("Pay.swift") && !r.contains("chargeCard"), "{r}");
        assert!(r.contains("[client-path]") && r.contains("[code]"), "{r}");
    }

    #[test]
    fn redaction_takes_url_credentials_and_key_blocks() {
        let cred = ["fake-tok", "en-123"].concat();
        let head = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let foot = ["-----END ", "PRIVATE KEY-----"].concat();
        let text =
            format!("clone https://u:{cred}@example.invalid/r.git\n{head}\nabcd\n{foot}\nok");
        let (r, n) = redact(&text, &[], &[]);
        assert!(
            !r.contains(&cred) && !r.contains("abcd") && r.ends_with("ok"),
            "{r}"
        );
        assert!(n >= 2);
    }
}
