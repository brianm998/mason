// SPDX-License-Identifier: GPL-3.0-or-later

//! The typed `release.toml`, `parse` and `validate`. See docs/releases.md ("Release
//! configuration") for what each field means; the names here are the names there.
//!
//! `parse` reports every problem in one pass, each with the line of the key or value
//! and the field as a dotted path (`train[1].tag`, indexes from 0).

use crate::pattern;
use std::fmt;
use std::ops::Range;
use toml_edit::{Document, Item, TableLike, Value};

/// One thing wrong with the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// 1-based; 0 when the problem is in a value that was not read from text.
    pub line: usize,
    pub field: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "release.toml: {}: {}", self.field, self.message)
        } else {
            write!(
                f,
                "release.toml:{}: {}: {}",
                self.line, self.field, self.message
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub schema: u32,
    pub trains: Vec<Train>,
}

impl Config {
    pub fn train(&self, name: &str) -> Option<&Train> {
        self.trains.iter().find(|t| t.name == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Train {
    pub name: String,
    /// Paths that count as this train's changes. `None` only with a single train.
    pub scope: Option<Scope>,
    pub tag: String,
    pub legacy_tags: Vec<String>,
    pub annotated: bool,
    pub branch_model: BranchModel,
    pub version: VersionConfig,
    pub build: Build,
    pub provider: Provider,
    pub secrets: Vec<Secret>,
    pub assets: Assets,
    pub notes: NotesStyle,
    /// `[train.notes] footer` (task 2526): a repository path whose Markdown is appended to
    /// every draft's notes.
    pub notes_footer: Option<String>,
    pub destinations: Vec<Destination>,
    /// The release-fix loop (`[train.fix]`); off unless the file turns it on.
    pub fix: FixConfig,
    /// `[train.drafts]`: how many drafts of the train MASON keeps.
    pub drafts: DraftsConfig,
    /// `[train.ci_wait]` (task 3060): how long the gate waits for pending CI.
    pub ci_wait: CiWaitConfig,
    /// `[train.runner_wait]` (task 3822): how long a build keeps asking for a GitHub runner.
    pub runner_wait: RunnerWaitConfig,
    /// `[train.schedule]` (task 2525): when the train builds by itself; none when absent.
    pub schedule: Option<ScheduleConfig>,
}

/// `[train.schedule]` (task 2525): the repository's default for when a train builds by itself.
/// A registration `[schedule.x] kind = "release"` for the train replaces it entirely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleConfig {
    /// Minutes after midnight, local time.
    pub at: Option<u32>,
    /// Build at `at` only when this many days have passed since the newest build (1 to 14).
    pub every_days: u32,
    pub when_drained: bool,
    /// How long the train must stay drained; `None` is the default.
    pub settle_ms: Option<u64>,
    /// The least time since the newest build; `None` is the default.
    pub min_gap_ms: Option<u64>,
}

impl ScheduleConfig {
    pub const MAX_EVERY_DAYS: u32 = 14;
}

/// `10m`, `6h`, `1d`: a duration of at least a minute, in milliseconds.
fn duration_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit())?);
    let n: u64 = n.parse().ok()?;
    let unit = match unit {
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    n.checked_mul(unit).filter(|ms| *ms >= 60_000)
}

/// `HH:MM` as minutes after midnight.
fn clock_min(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && s.trim().len() <= 5).then_some(h * 60 + m)
}

/// `[train.drafts]` (task 2524): the cap on a train's drafts; the oldest MASON-made ones past
/// it are deleted after a build ends `ready`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DraftsConfig {
    pub keep: u32,
}

impl DraftsConfig {
    pub const DEFAULT_KEEP: u32 = 8;
    pub const MAX_KEEP: u32 = 50;
}

impl Default for DraftsConfig {
    fn default() -> Self {
        DraftsConfig {
            keep: Self::DEFAULT_KEEP,
        }
    }
}

/// `[train.ci_wait]` (task 3060): the gate polls CI that is still running or being rerun, for at
/// most `max_minutes`, instead of failing the build at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CiWaitConfig {
    pub max_minutes: u32,
}

impl CiWaitConfig {
    pub const DEFAULT_MAX_MINUTES: u32 = 120;
    pub const MAX_MINUTES: u32 = 1440;
}

impl Default for CiWaitConfig {
    fn default() -> Self {
        CiWaitConfig {
            max_minutes: Self::DEFAULT_MAX_MINUTES,
        }
    }
}

/// `[train.runner_wait]` (task 3822): jobs that never got a GitHub runner are rerun for at most
/// `max_minutes` from the first such end; 0 reruns nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunnerWaitConfig {
    pub max_minutes: u32,
}

impl RunnerWaitConfig {
    pub const DEFAULT_MAX_MINUTES: u32 = 720;
    pub const MAX_MINUTES: u32 = 1440;
}

impl Default for RunnerWaitConfig {
    fn default() -> Self {
        RunnerWaitConfig {
            max_minutes: Self::DEFAULT_MAX_MINUTES,
        }
    }
}

/// `[train.fix]` (task 1705): whether a red build files its own fix task and builds again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixConfig {
    pub enabled: bool,
    /// How many new builds the loop may start for one failure chain.
    pub attempts: u32,
}

impl FixConfig {
    pub const DEFAULT_ATTEMPTS: u32 = 2;
    pub const MAX_ATTEMPTS: u32 = 5;
}

impl Default for FixConfig {
    fn default() -> Self {
        FixConfig {
            enabled: false,
            attempts: Self::DEFAULT_ATTEMPTS,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Scope {
    pub paths: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BranchModel {
    #[default]
    BumpCommit,
    TagOnly,
    ReleaseBranch,
}

impl BranchModel {
    pub fn name(self) -> &'static str {
        match self {
            BranchModel::BumpCommit => "bump-commit",
            BranchModel::TagOnly => "tag-only",
            BranchModel::ReleaseBranch => "release-branch",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scheme {
    #[default]
    Semver,
    Calver,
    Script,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRule {
    pub path: String,
    /// A multi-line regex with one capture group: the text that holds the number.
    pub pattern: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionConfig {
    pub scheme: Scheme,
    /// Where the version is written; empty means tag-only.
    pub files: Vec<FileRule>,
    /// A hook command that chooses the next version (required for `script`).
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildSource {
    Files(Vec<FileRule>),
    /// The name of the workflow input (or script argument) that carries the number.
    Input(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub source: BuildSource,
    /// Start above this number (projects with store history).
    pub floor: Option<u64>,
    /// A command that prints the highest build a store has seen.
    pub store_hook: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workflow {
    pub file: String,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Github {
    pub workflows: Vec<Workflow>,
    pub version_input: Option<String>,
    pub build_input: Option<String>,
    pub dry_run_input: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitMeaning {
    Success,
    Failed,
    Retry,
    Blocked,
}

impl ExitMeaning {
    pub fn name(self) -> &'static str {
        match self {
            ExitMeaning::Success => "success",
            ExitMeaning::Failed => "failed",
            ExitMeaning::Retry => "retry",
            ExitMeaning::Blocked => "blocked",
        }
    }
    fn from_name(s: &str) -> Option<ExitMeaning> {
        [
            ExitMeaning::Success,
            ExitMeaning::Failed,
            ExitMeaning::Retry,
            ExitMeaning::Blocked,
        ]
        .into_iter()
        .find(|m| m.name() == s)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Script {
    pub command: String,
    pub watch: Vec<String>,
    pub dry_run_command: Option<String>,
    /// Exit code to meaning, in file order.
    pub exit_codes: Vec<(i32, ExitMeaning)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Provider {
    Github(Github),
    Script(Script),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretScope {
    Repo,
    Var,
    Env(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secret {
    pub name: String,
    pub scope: SecretScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Assets {
    pub patterns: Vec<String>,
    pub require_signed: bool,
    /// `[train.assets] platforms`: asset name globs that override the default platform.
    pub platforms: Vec<crate::downloads::PlatformRule>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NotesStyle {
    UserFacing,
    #[default]
    Changelog,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayTrack {
    Internal,
    /// A closed testing track, by name.
    Closed(String),
}

/// A private place to upload to. There is no public one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    GithubDraft,
    Testflight,
    Firebase,
    Notarized,
    Play(PlayTrack),
}

impl Destination {
    pub fn kind(&self) -> &'static str {
        match self {
            Destination::GithubDraft => "github-draft",
            Destination::Testflight => "testflight",
            Destination::Firebase => "firebase",
            Destination::Notarized => "notarized",
            Destination::Play(_) => "play",
        }
    }
}

const KINDS: &str = "github-draft, testflight, firebase, notarized, play";

/// Words that mean a build would become public. A key or kind containing one is refused.
const PUBLIC_WORDS: [&str; 9] = [
    "publish",
    "public",
    "submit",
    "production",
    "appstore",
    "app-store",
    "app_store",
    "promote",
    "rollout",
];

pub const PUBLIC_MSG: &str =
    "would make a build public; MASON never publishes, that is the owner's step outside MASON";

pub fn is_public_word(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    PUBLIC_WORDS.iter().any(|w| l.contains(w))
}

/// A Play track: `internal` or `closed:<name>`; `production` and open tracks are public.
pub fn parse_track(s: &str) -> Result<PlayTrack, String> {
    if s == "internal" {
        return Ok(PlayTrack::Internal);
    }
    if let Some(n) = s.strip_prefix("closed:") {
        return if !n.is_empty()
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
        {
            Ok(PlayTrack::Closed(n.to_string()))
        } else {
            Err(format!(
                "play track {s:?} needs a track name after `closed:` (letters, digits, - and _)"
            ))
        };
    }
    let l = s.to_ascii_lowercase();
    if l == "production" || l == "open" || l == "beta" || l.starts_with("open:") {
        return Err(format!(
            "play track `{s}` {PUBLIC_MSG}; use `internal` or `closed:<name>`"
        ));
    }
    Err(format!(
        "play track {s:?} is not one of `internal` or `closed:<name>`"
    ))
}

// ---------------------------------------------------------------------------------------
// Parsing

const TOP_KEYS: [&str; 2] = ["schema", "train"];
const TRAIN_KEYS: [&str; 20] = [
    "name",
    "scope",
    "tag",
    "legacy_tags",
    "annotated",
    "branch_model",
    "provider",
    "secrets",
    "destinations",
    "version",
    "build",
    "github",
    "script",
    "assets",
    "notes",
    "fix",
    "drafts",
    "ci_wait",
    "runner_wait",
    "schedule",
];

type Span = Option<Range<usize>>;

struct Cx<'s> {
    src: &'s str,
    probs: Vec<Problem>,
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

/// A table-like value with its span, as found in a list.
type Row<'a> = (String, &'a dyn TableLike, Span);

impl<'s> Cx<'s> {
    fn line(&self, span: &Span) -> usize {
        match span {
            Some(r) => {
                let end = r.start.min(self.src.len());
                self.src.as_bytes()[..end]
                    .iter()
                    .filter(|b| **b == b'\n')
                    .count()
                    + 1
            }
            None => 1,
        }
    }

    fn bad(&mut self, span: Span, field: &str, msg: impl Into<String>) {
        let line = self.line(&span);
        self.probs.push(Problem {
            line,
            field: field.to_string(),
            message: msg.into(),
        });
    }

    fn val_span(t: &dyn TableLike, key: &str) -> Span {
        t.get(key).and_then(Item::span)
    }

    fn key_span(t: &dyn TableLike, key: &str) -> Span {
        t.get_key_value(key).and_then(|(k, _)| k.span())
    }

    fn unknown_keys(&mut self, t: &dyn TableLike, path: &str, allowed: &[&str]) {
        for (k, _) in t.iter() {
            if allowed.contains(&k) {
                continue;
            }
            let span = Self::key_span(t, k).or_else(|| Self::val_span(t, k));
            let msg = if is_public_word(k) {
                format!("`{k}` {PUBLIC_MSG}; there is no such option")
            } else {
                format!(
                    "unknown key `{k}`; the keys here are {}",
                    allowed.join(", ")
                )
            };
            self.bad(span, &join(path, k), msg);
        }
    }

    fn missing(&mut self, span: Span, path: &str, key: &str) {
        self.bad(span, &join(path, key), format!("`{key}` is required"));
    }

    fn string(&mut self, t: &dyn TableLike, path: &str, key: &str) -> Option<String> {
        let item = t.get(key)?;
        match item.as_str() {
            Some(s) if !s.trim().is_empty() => Some(s.to_string()),
            Some(_) => {
                self.bad(item.span(), &join(path, key), "must not be empty");
                None
            }
            None => {
                self.bad(item.span(), &join(path, key), "must be a string");
                None
            }
        }
    }

    fn boolean(&mut self, t: &dyn TableLike, path: &str, key: &str) -> Option<bool> {
        let item = t.get(key)?;
        let b = item.as_bool();
        if b.is_none() {
            self.bad(item.span(), &join(path, key), "must be true or false");
        }
        b
    }

    fn strings(&mut self, t: &dyn TableLike, path: &str, key: &str) -> Option<Vec<(String, Span)>> {
        let item = t.get(key)?;
        let f = join(path, key);
        let Some(a) = item.as_array() else {
            self.bad(item.span(), &f, "must be a list of strings");
            return None;
        };
        let mut out = vec![];
        for (i, v) in a.iter().enumerate() {
            match v.as_str() {
                Some(s) if !s.trim().is_empty() => out.push((s.to_string(), v.span())),
                _ => self.bad(v.span(), &format!("{f}[{i}]"), "must be a non-empty string"),
            }
        }
        Some(out)
    }

    fn sub<'a>(
        &mut self,
        t: &'a dyn TableLike,
        path: &str,
        key: &str,
    ) -> Option<(&'a dyn TableLike, Span)> {
        let item = t.get(key)?;
        match item.as_table_like() {
            Some(x) => Some((x, item.span())),
            None => {
                self.bad(item.span(), &join(path, key), "must be a table");
                None
            }
        }
    }

    /// A list of tables, written as `[[a]]` or as `a = [{ ... }]`.
    fn rows<'a>(&mut self, t: &'a dyn TableLike, path: &str, key: &str) -> Option<Vec<Row<'a>>> {
        let item = t.get(key)?;
        let f = join(path, key);
        let mut out: Vec<Row<'a>> = vec![];
        match item {
            Item::ArrayOfTables(a) => {
                for (i, x) in a.iter().enumerate() {
                    out.push((format!("{f}[{i}]"), x as &dyn TableLike, x.span()));
                }
            }
            Item::Value(Value::Array(a)) => {
                for (i, v) in a.iter().enumerate() {
                    match v.as_inline_table() {
                        Some(x) => out.push((format!("{f}[{i}]"), x as &dyn TableLike, v.span())),
                        None => self.bad(v.span(), &format!("{f}[{i}]"), "must be a table"),
                    }
                }
            }
            _ => {
                self.bad(item.span(), &f, "must be a list of tables");
                return None;
            }
        }
        Some(out)
    }

    fn file_rules(&mut self, t: &dyn TableLike, path: &str, key: &str) -> Option<Vec<FileRule>> {
        let rows = self.rows(t, path, key)?;
        let mut out = vec![];
        for (f, r, _) in rows {
            self.unknown_keys(r, &f, &["path", "pattern"]);
            let p = self.string(r, &f, "path");
            let pat = self.string(r, &f, "pattern");
            for (k, v, check) in [
                (
                    "path",
                    &p,
                    pattern::check_rel_path as fn(&str) -> Result<(), String>,
                ),
                ("pattern", &pat, pattern::check_file_pattern),
            ] {
                if let Some(v) = v {
                    if let Err(e) = check(v) {
                        self.bad(Self::val_span(r, k), &join(&f, k), e);
                    }
                }
            }
            for k in ["path", "pattern"] {
                if r.get(k).is_none() {
                    self.missing(None, &f, k);
                }
            }
            if let (Some(path), Some(pattern)) = (p, pat) {
                out.push(FileRule { path, pattern });
            }
        }
        Some(out)
    }

    fn train(&mut self, t: &dyn TableLike, f: &str, span: Span, single: bool) -> Train {
        self.unknown_keys(t, f, &TRAIN_KEYS);
        let name = self.string(t, f, "name").unwrap_or_default();
        if t.get("name").is_none() {
            self.missing(span.clone(), f, "name");
        } else if !name.is_empty() {
            if let Err(e) = check_name(&name) {
                self.bad(Self::val_span(t, "name"), &join(f, "name"), e);
            }
        }
        let scope = self.scope(t, f);
        if scope.is_none() && !single && t.get("scope").is_none() {
            self.bad(
                span.clone(),
                &join(f, "scope"),
                "`scope` is required when there is more than one train",
            );
        }
        let tag = self.string(t, f, "tag").unwrap_or_default();
        if t.get("tag").is_none() {
            self.missing(span.clone(), f, "tag");
        } else if !tag.is_empty() {
            if let Err(e) = pattern::check_tag(&tag) {
                self.bad(Self::val_span(t, "tag"), &join(f, "tag"), e);
            }
        }
        let mut legacy_tags = vec![];
        for (i, (s, sp)) in self
            .strings(t, f, "legacy_tags")
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            if let Err(e) = pattern::check_legacy_tag(&s) {
                self.bad(sp, &format!("{f}.legacy_tags[{i}]"), e);
            }
            legacy_tags.push(s);
        }
        let annotated = self.boolean(t, f, "annotated").unwrap_or(true);
        let branch_model = match self.string(t, f, "branch_model").as_deref() {
            None => BranchModel::default(),
            Some("bump-commit") => BranchModel::BumpCommit,
            Some("tag-only") => BranchModel::TagOnly,
            Some("release-branch") => BranchModel::ReleaseBranch,
            Some(o) => {
                self.bad(
                    Self::val_span(t, "branch_model"),
                    &join(f, "branch_model"),
                    format!("unknown branch model `{o}`; the models are bump-commit, tag-only, release-branch"),
                );
                BranchModel::default()
            }
        };
        let version = self.version(t, f);
        let build = self.build(t, f, span.clone());
        let provider = self.provider(t, f, span.clone(), &build);
        let secrets = self.secrets(t, f);
        let assets = self.assets(t, f);
        let (notes, notes_footer) = self.notes(t, f);
        let destinations = self.destinations(t, f);
        let fix = self.fix(t, f);
        let drafts = self.drafts(t, f);
        let ci_wait = self.ci_wait(t, f);
        let runner_wait = self.runner_wait(t, f);
        let schedule = self.schedule(t, f);
        Train {
            name,
            scope,
            tag,
            legacy_tags,
            annotated,
            branch_model,
            version,
            build,
            provider,
            secrets,
            assets,
            notes,
            notes_footer,
            destinations,
            fix,
            drafts,
            ci_wait,
            runner_wait,
            schedule,
        }
    }

    fn scope(&mut self, t: &dyn TableLike, f: &str) -> Option<Scope> {
        let (s, span) = self.sub(t, f, "scope")?;
        let p = join(f, "scope");
        self.unknown_keys(s, &p, &["paths", "exclude"]);
        let mut out = Scope::default();
        for (key, dst) in [("paths", &mut out.paths), ("exclude", &mut out.exclude)] {
            for (i, (g, sp)) in self
                .strings(s, &p, key)
                .unwrap_or_default()
                .into_iter()
                .enumerate()
            {
                let g2 = g.trim_start_matches('!');
                if let Err(e) = pattern::check_rel_path(g2) {
                    self.bad(sp, &format!("{p}.{key}[{i}]"), e);
                }
                dst.push(g);
            }
        }
        if s.get("paths").is_none() {
            self.missing(span, &p, "paths");
        } else if out.paths.is_empty() {
            self.bad(
                Self::val_span(s, "paths"),
                &join(&p, "paths"),
                "must list at least one path",
            );
        }
        Some(out)
    }

    fn version(&mut self, t: &dyn TableLike, f: &str) -> VersionConfig {
        let mut v = VersionConfig {
            scheme: Scheme::default(),
            files: vec![],
            next: None,
        };
        let Some((s, span)) = self.sub(t, f, "version") else {
            return v;
        };
        let p = join(f, "version");
        self.unknown_keys(s, &p, &["scheme", "files", "next"]);
        v.scheme = match self.string(s, &p, "scheme").as_deref() {
            None | Some("semver") => Scheme::Semver,
            Some("calver") => Scheme::Calver,
            Some("script") => Scheme::Script,
            Some(o) => {
                self.bad(
                    Self::val_span(s, "scheme"),
                    &join(&p, "scheme"),
                    format!("unknown scheme `{o}`; the schemes are semver, calver, script"),
                );
                Scheme::Semver
            }
        };
        v.files = self.file_rules(s, &p, "files").unwrap_or_default();
        v.next = self.string(s, &p, "next");
        if v.scheme == Scheme::Script && v.next.is_none() && s.get("next").is_none() {
            self.bad(
                span,
                &join(&p, "next"),
                "the `script` scheme needs `next`, the hook command that chooses the version",
            );
        }
        v
    }

    fn build(&mut self, t: &dyn TableLike, f: &str, span: Span) -> Build {
        let p = join(f, "build");
        let none = Build {
            source: BuildSource::Files(vec![]),
            floor: None,
            store_hook: None,
        };
        let Some((s, bspan)) = self.sub(t, f, "build") else {
            if t.get("build").is_none() {
                self.missing(span, f, "build");
            }
            return none;
        };
        self.unknown_keys(s, &p, &["files", "input", "floor", "store_hook"]);
        let files = self.file_rules(s, &p, "files");
        let input = self.string(s, &p, "input");
        let source = match (files, input) {
            (Some(_), Some(_)) => {
                self.bad(
                    Self::val_span(s, "input"),
                    &join(&p, "input"),
                    "give `files` or `input`, not both",
                );
                BuildSource::Files(vec![])
            }
            (Some(f), None) => {
                if f.is_empty() {
                    self.bad(
                        Self::val_span(s, "files"),
                        &join(&p, "files"),
                        "must list at least one file",
                    );
                }
                BuildSource::Files(f)
            }
            (None, Some(i)) => BuildSource::Input(i),
            (None, None) => {
                if s.get("files").is_none() && s.get("input").is_none() {
                    self.bad(
                        bspan,
                        &p,
                        "needs `files` (where the build number is written) or `input` (the workflow input that carries it)",
                    );
                }
                BuildSource::Files(vec![])
            }
        };
        let floor = match s.get("floor") {
            None => None,
            Some(i) => match i.as_integer() {
                Some(n) if n >= 0 => Some(n as u64),
                _ => {
                    self.bad(
                        i.span(),
                        &join(&p, "floor"),
                        "must be a whole number, 0 or more",
                    );
                    None
                }
            },
        };
        let store_hook = self.string(s, &p, "store_hook");
        Build {
            source,
            floor,
            store_hook,
        }
    }

    fn provider(&mut self, t: &dyn TableLike, f: &str, span: Span, build: &Build) -> Provider {
        let kind = self.string(t, f, "provider");
        let pf = join(f, "provider");
        let kind_ok = match kind.as_deref() {
            Some("github-actions") | Some("script") => kind.clone(),
            Some(o) => {
                self.bad(
                    Self::val_span(t, "provider"),
                    &pf,
                    format!("unknown provider `{o}`; the providers are github-actions, script"),
                );
                None
            }
            None => {
                if t.get("provider").is_none() {
                    self.missing(span.clone(), f, "provider");
                }
                None
            }
        };
        let github = self.github(
            t,
            f,
            span.clone(),
            build,
            kind_ok.as_deref() == Some("github-actions"),
        );
        let script = self.script(t, f, span, kind_ok.as_deref() == Some("script"));
        let (other, other_key) = match kind_ok.as_deref() {
            Some("script") => (github.1, "github"),
            _ => (script.1, "script"),
        };
        if let (Some(sp), Some(k)) = (other, kind_ok.as_deref()) {
            self.bad(
                sp,
                &join(f, other_key),
                format!("`{other_key}` is for the other provider; this train's provider is {k}"),
            );
        }
        match kind_ok.as_deref() {
            Some("script") => Provider::Script(script.0),
            _ => Provider::Github(github.0),
        }
    }

    /// The `[train.github]` table: its value, and its span if it is present.
    fn github(
        &mut self,
        t: &dyn TableLike,
        f: &str,
        span: Span,
        build: &Build,
        wanted: bool,
    ) -> (Github, Option<Span>) {
        let mut g = Github::default();
        let Some((s, gspan)) = self.sub(t, f, "github") else {
            if wanted && t.get("github").is_none() {
                self.missing(span, f, "github");
            }
            return (g, None);
        };
        let p = join(f, "github");
        self.unknown_keys(s, &p, &["workflows", "version", "build", "dry_run"]);
        if let Some(rows) = self.rows(s, &p, "workflows") {
            for (wf, r, _) in rows {
                self.unknown_keys(r, &wf, &["file", "required"]);
                let file = self.string(r, &wf, "file");
                if let Some(x) = &file {
                    if let Err(e) = pattern::check_rel_path(x) {
                        self.bad(Self::val_span(r, "file"), &join(&wf, "file"), e);
                    }
                } else if r.get("file").is_none() {
                    self.missing(None, &wf, "file");
                }
                let required = self.boolean(r, &wf, "required").unwrap_or(false);
                if let Some(file) = file {
                    g.workflows.push(Workflow { file, required });
                }
            }
        }
        if wanted && g.workflows.is_empty() && s.get("workflows").is_none() {
            self.missing(gspan.clone(), &p, "workflows");
        }
        g.version_input = self.string(s, &p, "version");
        g.build_input = self.string(s, &p, "build");
        g.dry_run_input = self.string(s, &p, "dry_run");
        if let (Some(a), BuildSource::Input(b)) = (&g.build_input, &build.source) {
            if a != b {
                self.bad(
                    Self::val_span(s, "build"),
                    &join(&p, "build"),
                    format!("is {a:?} but [train.build].input is {b:?}; they name the same input"),
                );
            }
        }
        (g, Some(gspan))
    }

    fn script(
        &mut self,
        t: &dyn TableLike,
        f: &str,
        span: Span,
        wanted: bool,
    ) -> (Script, Option<Span>) {
        let mut sc = Script::default();
        let Some((s, sspan)) = self.sub(t, f, "script") else {
            if wanted && t.get("script").is_none() {
                self.missing(span, f, "script");
            }
            return (sc, None);
        };
        let p = join(f, "script");
        self.unknown_keys(
            s,
            &p,
            &["command", "watch", "dry_run_command", "exit_codes"],
        );
        match self.string(s, &p, "command") {
            Some(c) => sc.command = c,
            None if s.get("command").is_none() => self.missing(sspan.clone(), &p, "command"),
            None => {}
        }
        sc.watch = self
            .strings(s, &p, "watch")
            .unwrap_or_default()
            .into_iter()
            .map(|(x, _)| x)
            .collect();
        sc.dry_run_command = self.string(s, &p, "dry_run_command");
        if let Some((codes, _)) = self.sub(s, &p, "exit_codes") {
            let cp = join(&p, "exit_codes");
            for (k, item) in codes.iter() {
                let span = Self::key_span(codes, k);
                let field = join(&cp, k);
                let Ok(n) = k.parse::<i32>() else {
                    self.bad(span, &field, "the key must be an exit code, a whole number");
                    continue;
                };
                match item.as_str().and_then(ExitMeaning::from_name) {
                    Some(m) => sc.exit_codes.push((n, m)),
                    None => self.bad(
                        item.span(),
                        &field,
                        "must be one of success, failed, retry, blocked",
                    ),
                }
            }
            if !sc.exit_codes.is_empty() && !sc.exit_codes.contains(&(0, ExitMeaning::Success)) {
                self.bad(
                    Self::val_span(s, "exit_codes"),
                    &cp,
                    "exit code 0 must mean success",
                );
            }
        }
        (sc, Some(sspan))
    }

    fn secrets(&mut self, t: &dyn TableLike, f: &str) -> Vec<Secret> {
        let mut out = vec![];
        for (sf, r, _) in self.rows(t, f, "secrets").unwrap_or_default() {
            self.unknown_keys(r, &sf, &["name", "scope"]);
            let name = self.string(r, &sf, "name");
            let scope = self.string(r, &sf, "scope");
            if let Some(n) = &name {
                let ok = n
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                    && !n.starts_with(|c: char| c.is_ascii_digit());
                if !ok {
                    self.bad(
                        Self::val_span(r, "name"),
                        &join(&sf, "name"),
                        format!("{n:?} must be an upper-case name like `APP_STORE_KEY`"),
                    );
                }
            } else if r.get("name").is_none() {
                self.missing(None, &sf, "name");
            }
            let scope = match scope.as_deref() {
                Some("repo") => Some(SecretScope::Repo),
                Some("var") => Some(SecretScope::Var),
                Some(e) if e.strip_prefix("env:").is_some_and(|n| !n.is_empty()) => {
                    Some(SecretScope::Env(e[4..].to_string()))
                }
                Some(o) => {
                    self.bad(
                        Self::val_span(r, "scope"),
                        &join(&sf, "scope"),
                        format!("unknown scope `{o}`; the scopes are repo, var, env:<name>"),
                    );
                    None
                }
                None => {
                    if r.get("scope").is_none() {
                        self.missing(None, &sf, "scope");
                    }
                    None
                }
            };
            if let (Some(name), Some(scope)) = (name, scope) {
                out.push(Secret { name, scope });
            }
        }
        out
    }

    fn assets(&mut self, t: &dyn TableLike, f: &str) -> Assets {
        let mut a = Assets::default();
        let Some((s, _)) = self.sub(t, f, "assets") else {
            return a;
        };
        let p = join(f, "assets");
        self.unknown_keys(s, &p, &["patterns", "require_signed", "platforms"]);
        for (i, (x, sp)) in self
            .strings(s, &p, "patterns")
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            if let Err(e) = pattern::check_asset(&x) {
                self.bad(sp, &format!("{p}.patterns[{i}]"), e);
            }
            a.patterns.push(x);
        }
        a.require_signed = self.boolean(s, &p, "require_signed").unwrap_or(false);
        if let Some(rows) = self.rows(s, &p, "platforms") {
            for (rf, r, _) in rows {
                self.unknown_keys(r, &rf, &["glob", "platform"]);
                let glob = self.string(r, &rf, "glob");
                let plat = self.string(r, &rf, "platform");
                if glob.is_none() && r.get("glob").is_none() {
                    self.missing(None, &rf, "glob");
                }
                if plat.is_none() && r.get("platform").is_none() {
                    self.missing(None, &rf, "platform");
                }
                if let (Some(glob), Some(name)) = (glob, plat) {
                    match crate::downloads::Platform::parse(&name) {
                        Some(platform) => a
                            .platforms
                            .push(crate::downloads::PlatformRule { glob, platform }),
                        None => self.bad(
                            Self::val_span(r, "platform"),
                            &join(&rf, "platform"),
                            format!(
                                "unknown platform `{name}`; the platforms are macos, windows, linux, other"
                            ),
                        ),
                    }
                }
            }
        }
        a
    }

    fn notes(&mut self, t: &dyn TableLike, f: &str) -> (NotesStyle, Option<String>) {
        let Some((s, _)) = self.sub(t, f, "notes") else {
            return (NotesStyle::default(), None);
        };
        let p = join(f, "notes");
        self.unknown_keys(s, &p, &["style", "footer"]);
        let style = match self.string(s, &p, "style").as_deref() {
            None => NotesStyle::default(),
            Some("user-facing") => NotesStyle::UserFacing,
            Some("changelog") => NotesStyle::Changelog,
            Some(o) => {
                self.bad(
                    Self::val_span(s, "style"),
                    &join(&p, "style"),
                    format!("unknown style `{o}`; the styles are user-facing, changelog"),
                );
                NotesStyle::default()
            }
        };
        let footer = self.string(s, &p, "footer").and_then(|v| {
            let v = v.trim().to_string();
            if v.starts_with('/') || v.split('/').any(|c| c == "..") {
                self.bad(
                    Self::val_span(s, "footer"),
                    &join(&p, "footer"),
                    "must be a path inside the repository",
                );
                None
            } else {
                Some(v)
            }
        });
        (style, footer)
    }

    fn fix(&mut self, t: &dyn TableLike, f: &str) -> FixConfig {
        let mut out = FixConfig::default();
        let Some((s, _)) = self.sub(t, f, "fix") else {
            return out;
        };
        let p = join(f, "fix");
        self.unknown_keys(s, &p, &["enabled", "attempts"]);
        if let Some(b) = self.boolean(s, &p, "enabled") {
            out.enabled = b;
        }
        if let Some(item) = s.get("attempts") {
            match item.as_integer() {
                Some(n) if n >= 1 => {
                    out.attempts = u32::try_from(n)
                        .unwrap_or(u32::MAX)
                        .min(FixConfig::MAX_ATTEMPTS);
                }
                _ => self.bad(
                    item.span(),
                    &join(&p, "attempts"),
                    "must be a whole number of at least 1 (more than 5 is cut to 5)",
                ),
            }
        }
        out
    }

    fn schedule(&mut self, t: &dyn TableLike, f: &str) -> Option<ScheduleConfig> {
        let (s, span) = self.sub(t, f, "schedule")?;
        let p = join(f, "schedule");
        self.unknown_keys(
            s,
            &p,
            &["at", "every_days", "when_drained", "settle", "min_gap"],
        );
        let mut out = ScheduleConfig {
            at: None,
            every_days: 1,
            when_drained: false,
            settle_ms: None,
            min_gap_ms: None,
        };
        if let Some(text) = self.string(s, &p, "at") {
            match clock_min(&text) {
                Some(m) => out.at = Some(m),
                None => self.bad(
                    Self::val_span(s, "at"),
                    &join(&p, "at"),
                    "must be a time of day like \"03:30\" (local time)",
                ),
            }
        }
        if let Some(item) = s.get("every_days") {
            match item.as_integer() {
                Some(n) if (1..=i64::from(ScheduleConfig::MAX_EVERY_DAYS)).contains(&n) => {
                    out.every_days = n as u32;
                }
                _ => self.bad(
                    item.span(),
                    &join(&p, "every_days"),
                    "must be a whole number from 1 to 14",
                ),
            }
        }
        if let Some(b) = self.boolean(s, &p, "when_drained") {
            out.when_drained = b;
        }
        for key in ["settle", "min_gap"] {
            let Some(text) = self.string(s, &p, key) else {
                continue;
            };
            match duration_ms(&text) {
                Some(ms) if key == "settle" => out.settle_ms = Some(ms),
                Some(ms) => out.min_gap_ms = Some(ms),
                None => self.bad(
                    Self::val_span(s, key),
                    &join(&p, key),
                    "must be a duration of at least a minute, like \"10m\" or \"6h\"",
                ),
            }
        }
        if out.at.is_none() && !out.when_drained {
            self.bad(span, &p, "needs `at = \"03:30\"` or `when_drained = true`");
        }
        Some(out)
    }

    fn drafts(&mut self, t: &dyn TableLike, f: &str) -> DraftsConfig {
        let mut out = DraftsConfig::default();
        let Some((s, _)) = self.sub(t, f, "drafts") else {
            return out;
        };
        let p = join(f, "drafts");
        self.unknown_keys(s, &p, &["keep"]);
        if let Some(item) = s.get("keep") {
            match item.as_integer() {
                Some(n) if (1..=i64::from(DraftsConfig::MAX_KEEP)).contains(&n) => {
                    out.keep = n as u32;
                }
                _ => self.bad(
                    item.span(),
                    &join(&p, "keep"),
                    "must be a whole number from 1 to 50",
                ),
            }
        }
        out
    }

    fn ci_wait(&mut self, t: &dyn TableLike, f: &str) -> CiWaitConfig {
        let mut out = CiWaitConfig::default();
        let Some((s, _)) = self.sub(t, f, "ci_wait") else {
            return out;
        };
        let p = join(f, "ci_wait");
        self.unknown_keys(s, &p, &["max_minutes"]);
        if let Some(item) = s.get("max_minutes") {
            match item.as_integer() {
                Some(n) if (0..=i64::from(CiWaitConfig::MAX_MINUTES)).contains(&n) => {
                    out.max_minutes = n as u32;
                }
                _ => self.bad(
                    item.span(),
                    &join(&p, "max_minutes"),
                    "must be a whole number from 0 to 1440",
                ),
            }
        }
        out
    }

    fn runner_wait(&mut self, t: &dyn TableLike, f: &str) -> RunnerWaitConfig {
        let mut out = RunnerWaitConfig::default();
        let Some((s, _)) = self.sub(t, f, "runner_wait") else {
            return out;
        };
        let p = join(f, "runner_wait");
        self.unknown_keys(s, &p, &["max_minutes"]);
        if let Some(item) = s.get("max_minutes") {
            match item.as_integer() {
                Some(n) if (0..=i64::from(RunnerWaitConfig::MAX_MINUTES)).contains(&n) => {
                    out.max_minutes = n as u32;
                }
                _ => self.bad(
                    item.span(),
                    &join(&p, "max_minutes"),
                    "must be a whole number from 0 to 1440",
                ),
            }
        }
        out
    }

    fn destinations(&mut self, t: &dyn TableLike, f: &str) -> Vec<Destination> {
        let Some(rows) = self.rows(t, f, "destinations") else {
            return vec![Destination::GithubDraft];
        };
        let mut out: Vec<Destination> = vec![];
        for (df, r, rspan) in rows {
            self.unknown_keys(r, &df, &["kind", "track"]);
            let Some(kind) = self.string(r, &df, "kind") else {
                if r.get("kind").is_none() {
                    self.missing(rspan, &df, "kind");
                }
                continue;
            };
            let ksp = Self::val_span(r, "kind");
            let d = match kind.as_str() {
                "github-draft" => Destination::GithubDraft,
                "testflight" => Destination::Testflight,
                "firebase" => Destination::Firebase,
                "notarized" => Destination::Notarized,
                "play" => match self.string(r, &df, "track") {
                    None => {
                        if r.get("track").is_none() {
                            Destination::Play(PlayTrack::Internal)
                        } else {
                            continue;
                        }
                    }
                    Some(tr) => match parse_track(&tr) {
                        Ok(x) => Destination::Play(x),
                        Err(e) => {
                            self.bad(Self::val_span(r, "track"), &join(&df, "track"), e);
                            continue;
                        }
                    },
                },
                o => {
                    let msg = if is_public_word(o) {
                        format!("kind `{o}` {PUBLIC_MSG}; the private kinds are {KINDS}")
                    } else {
                        format!("unknown kind `{o}`; the kinds are {KINDS}")
                    };
                    self.bad(ksp, &join(&df, "kind"), msg);
                    continue;
                }
            };
            if kind != "play" && r.get("track").is_some() {
                self.bad(
                    Self::val_span(r, "track"),
                    &join(&df, "track"),
                    "`track` is only for play",
                );
            }
            if out.iter().any(|x| x.kind() == d.kind()) {
                self.bad(ksp, &join(&df, "kind"), format!("`{kind}` is listed twice"));
            }
            out.push(d);
        }
        if !out.contains(&Destination::GithubDraft) {
            self.bad(
                Self::val_span(t, "destinations"),
                &join(f, "destinations"),
                "must include `github-draft`; every build leaves a private draft",
            );
        }
        out
    }
}

fn check_name(n: &str) -> Result<(), String> {
    let ok = n.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'));
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{n:?} must be lower-case letters, digits, - and _, starting with a letter or digit"
        ))
    }
}

/// Read a `release.toml`. `Err` lists every problem, each with its line and field.
pub fn parse(text: &str) -> Result<Config, Vec<Problem>> {
    let doc = match Document::parse(text) {
        Ok(d) => d,
        Err(e) => {
            let mut cx = Cx {
                src: text,
                probs: vec![],
            };
            cx.bad(e.span(), "toml", format!("not valid TOML: {}", e.message()));
            return Err(cx.probs);
        }
    };
    let mut cx = Cx {
        src: text,
        probs: vec![],
    };
    let root: &dyn TableLike = doc.as_table();
    cx.unknown_keys(root, "", &TOP_KEYS);
    let mut schema = 1;
    if let Some(i) = root.get("schema") {
        match i.as_integer() {
            Some(1) => {}
            _ => cx.bad(i.span(), "schema", "must be 1, the only schema there is"),
        }
        schema = 1;
    }
    let mut trains = vec![];
    match cx.rows(root, "", "train") {
        Some(rows) if !rows.is_empty() => {
            let single = rows.len() == 1;
            for (f, r, span) in rows {
                trains.push(cx.train(r, &f, span, single));
            }
        }
        Some(_) => cx.bad(None, "train", "must have at least one train"),
        None => {
            if root.get("train").is_none() {
                cx.bad(None, "train", "at least one `[[train]]` is required");
            }
        }
    }
    let mut seen: Vec<&str> = vec![];
    for (i, t) in trains.iter().enumerate() {
        if !t.name.is_empty() {
            if seen.contains(&t.name.as_str()) {
                let sp = root
                    .get("train")
                    .and_then(|x| x.as_array_of_tables())
                    .and_then(|a| a.get(i))
                    .and_then(|x| Cx::val_span(x, "name"));
                cx.bad(
                    sp,
                    &format!("train[{i}].name"),
                    format!("train `{}` is listed twice", t.name),
                );
            }
            seen.push(&t.name);
        }
    }
    if cx.probs.is_empty() {
        Ok(Config { schema, trains })
    } else {
        Err(cx.probs)
    }
}

/// Check a configuration that was built in code (the checks `parse` applies, without
/// lines). `parse` output always passes.
pub fn validate(c: &Config) -> Vec<Problem> {
    let mut out = vec![];
    let mut bad = |field: String, message: String| {
        out.push(Problem {
            line: 0,
            field,
            message,
        })
    };
    if c.trains.is_empty() {
        bad("train".into(), "must have at least one train".into());
    }
    for (i, t) in c.trains.iter().enumerate() {
        let f = format!("train[{i}]");
        if let Err(e) = check_name(&t.name) {
            bad(format!("{f}.name"), e);
        }
        if c.trains[..i].iter().any(|x| x.name == t.name) {
            bad(
                format!("{f}.name"),
                format!("train `{}` is listed twice", t.name),
            );
        }
        if t.scope.is_none() && c.trains.len() > 1 {
            bad(
                format!("{f}.scope"),
                "`scope` is required when there is more than one train".into(),
            );
        }
        if let Err(e) = pattern::check_tag(&t.tag) {
            bad(format!("{f}.tag"), e);
        }
        for (j, l) in t.legacy_tags.iter().enumerate() {
            if let Err(e) = pattern::check_legacy_tag(l) {
                bad(format!("{f}.legacy_tags[{j}]"), e);
            }
        }
        let mut rules: Vec<(String, &FileRule)> = t
            .version
            .files
            .iter()
            .enumerate()
            .map(|(j, r)| (format!("{f}.version.files[{j}]"), r))
            .collect();
        if let BuildSource::Files(fs) = &t.build.source {
            if fs.is_empty() {
                bad(format!("{f}.build"), "needs files or an input".into());
            }
            rules.extend(
                fs.iter()
                    .enumerate()
                    .map(|(j, r)| (format!("{f}.build.files[{j}]"), r)),
            );
        }
        for (rf, r) in rules {
            if let Err(e) = pattern::check_rel_path(&r.path) {
                bad(format!("{rf}.path"), e);
            }
            if let Err(e) = pattern::check_file_pattern(&r.pattern) {
                bad(format!("{rf}.pattern"), e);
            }
        }
        if t.version.scheme == Scheme::Script && t.version.next.is_none() {
            bad(
                format!("{f}.version.next"),
                "the `script` scheme needs `next`".into(),
            );
        }
        if let (Provider::Github(g), BuildSource::Input(b)) = (&t.provider, &t.build.source) {
            if g.build_input.as_ref().is_some_and(|a| a != b) {
                bad(
                    format!("{f}.github.build"),
                    "must match [train.build].input".into(),
                );
            }
        }
        for (j, a) in t.assets.patterns.iter().enumerate() {
            if let Err(e) = pattern::check_asset(a) {
                bad(format!("{f}.assets.patterns[{j}]"), e);
            }
        }
        if !t.destinations.contains(&Destination::GithubDraft) {
            bad(
                format!("{f}.destinations"),
                "must include `github-draft`".into(),
            );
        }
        for (j, d) in t.destinations.iter().enumerate() {
            if let Destination::Play(PlayTrack::Closed(n)) = d {
                if let Err(e) = parse_track(&format!("closed:{n}")) {
                    bad(format!("{f}.destinations[{j}].track"), e);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks() {
        assert_eq!(parse_track("internal"), Ok(PlayTrack::Internal));
        assert_eq!(parse_track("closed:qa"), Ok(PlayTrack::Closed("qa".into())));
        for bad in ["production", "open", "open:x", "beta", "Production"] {
            assert!(
                parse_track(bad)
                    .unwrap_err()
                    .contains("make a build public"),
                "{bad}"
            );
        }
        for bad in ["closed:", "alpha", ""] {
            assert!(parse_track(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn display_with_and_without_a_line() {
        let p = Problem {
            line: 3,
            field: "train[0].tag".into(),
            message: "m".into(),
        };
        assert_eq!(p.to_string(), "release.toml:3: train[0].tag: m");
        let p = Problem { line: 0, ..p };
        assert_eq!(p.to_string(), "release.toml: train[0].tag: m");
    }

    #[test]
    fn not_toml_is_a_problem() {
        let e = parse("train = [").unwrap_err();
        assert_eq!(e[0].field, "toml");
    }

    #[test]
    fn no_train_is_a_problem() {
        let e = parse("schema = 1\n").unwrap_err();
        assert_eq!(e[0].field, "train");
    }

    const FIX_TRAIN: &str = r#"schema = 1

[[train]]
name = "app"
tag = "v{version}-{build}"
provider = "github-actions"
destinations = [{ kind = "github-draft" }]

[train.version]
scheme = "semver"
files = [{ path = "VERSION", pattern = '^(\d+\.\d+\.\d+)$' }]

[train.build]
files = [{ path = "BUILD", pattern = '^(\d+)$' }]

[train.github]
workflows = [{ file = ".github/workflows/release.yml", required = true }]
"#;

    fn fix_of(extra: &str) -> Result<FixConfig, Vec<Problem>> {
        parse(&format!("{FIX_TRAIN}{extra}")).map(|c| c.trains[0].fix)
    }

    #[test]
    fn fix_is_off_by_default() {
        let f = fix_of("").unwrap();
        assert!(!f.enabled);
        assert_eq!(f.attempts, 2);
    }

    #[test]
    fn fix_attempts_are_capped_at_five() {
        let f = fix_of("\n[train.fix]\nenabled = true\nattempts = 9\n").unwrap();
        assert!(f.enabled);
        assert_eq!(f.attempts, 5);
        let f = fix_of("\n[train.fix]\nenabled = true\nattempts = 3\n").unwrap();
        assert_eq!(f.attempts, 3);
        assert!(fix_of("\n[train.fix]\nattempts = 0\n").is_err());
    }

    #[test]
    fn fix_refuses_unknown_keys() {
        let e = fix_of("\n[train.fix]\nenabled = true\nretries = 1\n").unwrap_err();
        assert!(e
            .iter()
            .any(|p| p.message.contains("unknown key `retries`")));
    }

    #[test]
    fn runner_wait_defaults_to_twelve_hours_and_is_bounded() {
        let k = |extra: &str| {
            parse(&format!("{FIX_TRAIN}{extra}")).map(|c| c.trains[0].runner_wait.max_minutes)
        };
        assert_eq!(k("").unwrap(), 720);
        assert_eq!(k("\n[train.runner_wait]\n").unwrap(), 720);
        assert_eq!(k("\n[train.runner_wait]\nmax_minutes = 0\n").unwrap(), 0);
        assert_eq!(
            k("\n[train.runner_wait]\nmax_minutes = 1440\n").unwrap(),
            1440
        );
        assert!(k("\n[train.runner_wait]\nmax_minutes = 1441\n").is_err());
        assert!(k("\n[train.runner_wait]\nmax_minutes = -1\n").is_err());
        assert!(k("\n[train.runner_wait]\nmax_minute = 3\n").is_err());
    }

    #[test]
    fn ci_wait_defaults_to_two_hours_and_is_bounded() {
        let k = |extra: &str| {
            parse(&format!("{FIX_TRAIN}{extra}")).map(|c| c.trains[0].ci_wait.max_minutes)
        };
        assert_eq!(k("").unwrap(), 120);
        assert_eq!(k("\n[train.ci_wait]\nmax_minutes = 30\n").unwrap(), 30);
        assert!(k("\n[train.ci_wait]\nmax_minutes = 1441\n").is_err());
        assert!(k("\n[train.ci_wait]\nmax_minute = 3\n").is_err());
    }

    #[test]
    fn drafts_keep_defaults_to_eight_and_is_bounded() {
        let k =
            |extra: &str| parse(&format!("{FIX_TRAIN}{extra}")).map(|c| c.trains[0].drafts.keep);
        assert_eq!(k("").unwrap(), 8);
        assert_eq!(k("\n[train.drafts]\nkeep = 3\n").unwrap(), 3);
        assert_eq!(k("\n[train.drafts]\nkeep = 50\n").unwrap(), 50);
        assert!(k("\n[train.drafts]\nkeep = 51\n").is_err());
    }

    #[test]
    fn a_train_schedule_is_read_and_defaults_to_every_day() {
        let c = parse(&format!(
            "{FIX_TRAIN}\n[train.schedule]\nat = \"03:30\"\nevery_days = 3\nwhen_drained = true\nsettle = \"20m\"\nmin_gap = \"1d\"\n"
        ))
        .unwrap();
        let s = c.trains[0].schedule.unwrap();
        assert_eq!(s.at, Some(3 * 60 + 30));
        assert_eq!(s.every_days, 3);
        assert!(s.when_drained);
        assert_eq!(s.settle_ms, Some(20 * 60_000));
        assert_eq!(s.min_gap_ms, Some(86_400_000));
        let c = parse(&format!("{FIX_TRAIN}\n[train.schedule]\nat = \"01:00\"\n")).unwrap();
        assert_eq!(c.trains[0].schedule.unwrap().every_days, 1);
        assert_eq!(parse(FIX_TRAIN).unwrap().trains[0].schedule, None);
    }

    #[test]
    fn a_bad_train_schedule_is_refused_with_line_and_field() {
        for (extra, field) in [
            ("at = \"03:30\"\nevery_days = 0\n", "schedule.every_days"),
            ("at = \"03:30\"\nevery_days = 15\n", "schedule.every_days"),
            ("every_days = 2\n", "schedule"),
            ("at = \"3 o'clock\"\n", "schedule.at"),
            ("at = \"03:30\"\nevry = 2\n", "schedule.evry"),
            ("when_drained = true\nsettle = \"5\"\n", "schedule.settle"),
        ] {
            let e = parse(&format!("{FIX_TRAIN}\n[train.schedule]\n{extra}")).unwrap_err();
            assert!(
                e.iter().any(|p| p.field.contains(field) && p.line > 0),
                "{extra}: {e:?}"
            );
        }
    }

    #[test]
    fn drafts_keep_zero_or_text_is_refused_with_line_and_field() {
        for bad in ["0", "\"x\""] {
            let e = parse(&format!("{FIX_TRAIN}\n[train.drafts]\nkeep = {bad}\n")).unwrap_err();
            assert!(
                e.iter()
                    .any(|p| p.field.contains("drafts.keep") && p.line > 0),
                "{e:?}"
            );
        }
        let e = parse(&format!("{FIX_TRAIN}\n[train.drafts]\nkeeps = 3\n")).unwrap_err();
        assert!(e.iter().any(|p| p.message.contains("unknown key `keeps`")));
    }
}
