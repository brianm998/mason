// SPDX-License-Identifier: GPL-3.0-or-later

//! `.mason/landing.toml` (Part 9): the mode, the base, the window and size of a
//! batch, how many may run at once, the tiers of suites, and the red ladder.
//!
//! ```toml
//! mode     = "direct"
//! base     = "develop"
//! window   = "20m"        # collect from the oldest ready task
//! max_size = 0            # 0 means no cap
//! solo_max_size = 8       # the most tasks in a group that lands alone (0: no cap)
//! parallel = 2            # extra batches only if files and suites don't overlap
//! speculate = 4           # stack batches on running ones, window of up to 4 (0: off)
//!
//! [[tier]]  name = "batch";     suites = ["integration"]
//! [[tier]]  name = "post-land"; suites = ["smoke"]; on_red = "freeze"
//!
//! [on_red]
//! ladder = ["rerun-failed", "blame-by-impact", "bisect", "ask"]
//! ```

use std::time::Duration;
use toml_edit::{DocumentMut, Item};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Direct,
    DirectCi,
    LocalOnly,
    LocalOnlyCi,
    PrEach,
    PrBatch,
    HostQueue,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Direct => "direct",
            Mode::DirectCi => "direct-ci",
            Mode::LocalOnly => "local-only",
            Mode::LocalOnlyCi => "local-only-ci",
            Mode::PrEach => "pr-each",
            Mode::PrBatch => "pr-batch",
            Mode::HostQueue => "host-queue",
        }
    }

    pub const ALL: [Mode; 7] = [
        Mode::Direct,
        Mode::DirectCi,
        Mode::LocalOnly,
        Mode::LocalOnlyCi,
        Mode::PrEach,
        Mode::PrBatch,
        Mode::HostQueue,
    ];

    pub fn from_name(s: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.name() == s)
    }

    /// The modes whose candidate is a pull request, not a pushed fast-forward.
    pub fn uses_pr(self) -> bool {
        matches!(self, Mode::PrEach | Mode::PrBatch | Mode::HostQueue)
    }

    /// Modes that push a candidate ref for CI to run on.
    pub fn uses_candidate_ref(self) -> bool {
        matches!(self, Mode::DirectCi | Mode::LocalOnlyCi)
    }

    /// Does this mode stop at the local base branch, leaving the push to the owner?
    pub fn local_only(self) -> bool {
        matches!(self, Mode::LocalOnly | Mode::LocalOnlyCi)
    }

    /// Does this mode use CI? Only these may name `ci` in a tier.
    pub fn uses_ci(self) -> bool {
        !matches!(self, Mode::Direct | Mode::LocalOnly)
    }

    /// The same mode with CI, for the error that points to it.
    fn with_ci(self) -> &'static str {
        match self {
            Mode::LocalOnly => "local-only-ci",
            _ => "direct-ci",
        }
    }
}

/// One rung of the red ladder, in the order they are tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rung {
    RerunFailed,
    Fix,
    BlameByAuthor,
    BlameByImpact,
    Bisect,
    Ask,
}

impl Rung {
    pub const ALL: [Self; 6] = [
        Self::RerunFailed,
        Self::Fix,
        Self::BlameByAuthor,
        Self::BlameByImpact,
        Self::Bisect,
        Self::Ask,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Rung::RerunFailed => "rerun-failed",
            Rung::Fix => "fix",
            Rung::BlameByAuthor => "blame-by-author",
            Rung::BlameByImpact => "blame-by-impact",
            Rung::Bisect => "bisect",
            Rung::Ask => "ask",
        }
    }

    pub fn from_name(s: &str) -> Option<Rung> {
        Self::ALL.into_iter().find(|r| r.name() == s)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tier {
    pub name: String,
    pub suites: Vec<String>,
    /// A CI system, for the CI modes (Stage 15).
    pub ci: Option<String>,
    /// `freeze` on the post-land tier: a red stops landing but for fixes.
    pub on_red: Option<String>,
    /// `where = "local" | "remote" | "github"`: where the tier's checks run. `None`: the tier's
    /// default (the lint tier runs on this Mac, #806). `remote` and `github` are the same: the
    /// project's placement decides between GitHub and a paired node.
    pub place: Option<String>,
    /// `narrow = true` on the `batch` tier (s804): the batch runs each suite's narrowed selection
    /// over its union, not the whole suite, while the scheduled full test backs it.
    pub narrow: bool,
    /// `whole_every` on the `batch` tier (#2388): force a whole-suite batch every N landings or
    /// after `max_age`, whichever comes first.
    pub whole_every: Option<WholeEvery>,
}

/// The rule that forces a whole-suite batch (#2388).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WholeEvery {
    /// Landings since the last whole run that make one due. At least 1.
    pub landings: u32,
    /// Age of the last whole run that makes one due. At least one hour.
    pub max_age: Duration,
}

impl Default for WholeEvery {
    fn default() -> Self {
        WholeEvery {
            landings: 10,
            max_age: Duration::from_secs(24 * 3600),
        }
    }
}

/// Is a whole-suite batch due (#2388)? `landings_since` batches have landed since the last whole
/// run, which started at `last_whole_ms` (`None`: none on record, so only the count decides). `now_ms`
/// is passed in; nothing here reads the clock.
pub fn whole_due(
    landings_since: u32,
    last_whole_ms: Option<u64>,
    now_ms: u64,
    rule: &WholeEvery,
) -> Option<String> {
    if landings_since >= rule.landings {
        return Some(format!(
            "{landings_since} landings since the last whole run"
        ));
    }
    // With none on record there is no age to count from; the landing count decides.
    let last = last_whole_ms?;
    let age = now_ms.saturating_sub(last);
    if age >= rule.max_age.as_millis() as u64 {
        return Some(format!("{} h since the last whole run", age / 3_600_000));
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LandingConfig {
    pub mode: Mode,
    /// Overrides the project's base branch.
    pub base: Option<String>,
    /// How long to collect from the oldest ready task. Zero: go at once.
    pub window: Duration,
    /// 0 means no cap.
    pub max_size: usize,
    /// The most tasks in one group that lands alone under `verify = "after"` (#4327). 0 means
    /// no cap.
    pub solo_max_size: usize,
    /// Batches running at once (they must not overlap in files or suites).
    pub parallel: usize,
    /// The cap of the speculative window (task 1385): the most batches in verification at once
    /// when a later one is stacked on the merge result of an earlier one. 0: off.
    pub speculate: usize,
    pub tiers: Vec<Tier>,
    pub ladder: Vec<Rung>,
    pub fix_max_lines: usize,
    pub fix_timeout: Duration,
    /// `[on_red] cause_cap` (#3555, decision 3594): how long a red batch may look for its cause,
    /// fix rounds included, from its first red. Then the batch ends and its suspects are tested in
    /// two halves; nobody is sent back (decision 4052).
    pub cause_cap: Duration,
    /// Successful repairs a batch may take (1 to 5): commits that passed the gate and were
    /// verified green. A failed attempt does not use this budget (see `fix_failures`).
    pub fix_attempts: usize,
    /// Failed attempts (refused by the gate, no change, timed out, session failed, still red)
    /// a batch may spend before the rung stops trying (1 to 5).
    pub fix_failures: usize,
    /// Run the fix rung beside the split search instead of before it (decision 3274). Off by default.
    pub fix_race: bool,
    /// The longest a race leg waits for an LLM slot before the search runs alone. Zero allowed.
    pub fix_race_slot_wait: Duration,
    /// A command that resolves a merge conflict in the integration worktree:
    /// exit 0 with the conflict resolved and the tree clean, or the task is
    /// ejected. (The resolving agent plugs in here.)
    pub resolver: Option<String>,
    /// `agent_resolver = true` (task 2099): a conflict the known resolvers leave goes to a short
    /// light-tier session, gated by the marker check and the dropped-line audit, before the task
    /// is deferred or sent back to development. A `resolver` command takes precedence.
    /// `false` (the default, task 3910): no session starts. A waiting task whose conflict with
    /// the base the known resolvers and `json_union` leave goes back to development at once
    /// (unless a `resolver` command is set, which tries at assembly).
    pub agent_resolver: bool,
    /// `append_only = [paths]` (task 2373): files that may only grow. A change must keep the
    /// base's lines first and unchanged (comments and blank lines aside), or it is sent back.
    pub append_only: Vec<String>,
    /// `json_union = [globs]` (#1550): conflicted JSON files matching one are merged key-wise
    /// before the resolver runs, when no key was changed differently on both sides.
    pub json_union: Vec<String>,
    /// `[resolve]` (#1674): files a known resolver merges (migrations, sorted lines, append
    /// lists), at the test-step fold and at landing.
    pub resolve: crate::resolve::Resolvers,
    /// `table_lists = [globs]`: TOML files that are lists with one `[<group>.<name>]` table per
    /// entry. A task and the base that changed different entries of one may still land alone.
    pub table_lists: Vec<String>,
    /// `[resolve] parallel = n` (task 2818): resolver sessions of independent conflicts that
    /// run at once while a batch forms. 1: one after another.
    pub resolve_parallel: usize,
    /// `[resolve] check` (#4422): a command that builds a merge a session resolved ahead in a
    /// `.rs` file, before it is kept.
    pub resolve_check: Option<String>,
    /// `[resolve] auto_approve_migrations` (#3351): a conflict resolution whose only protected
    /// change is an append-only merge by the `migrations` resolver needs no owner approval.
    pub auto_approve_migrations: bool,
    /// How many times the base may move under a batch before it gives up.
    pub max_fold: u32,
    /// How many times a failed base-fix task is sent back to development with the red logs
    /// before a fresh fix task is filed in its place (#2922).
    pub fix_task_rounds: u32,
    /// `[resolve] max_deferrals`: batches in a row a task may be deferred for a conflict with
    /// its mates before it is sent back to development (#2783).
    pub max_deferrals: u32,
    /// `[ci.local]`: a CI job name and the local suites that cover it. A red confined to
    /// mapped jobs is searched for locally (the culprit), not with more CI runs.
    pub ci_local: std::collections::BTreeMap<String, Vec<String>>,
    /// `floor_where = "local" | "remote" | "github"` (#816): where the build floor runs. `None`
    /// is local. `remote` and `github` are the same: GitHub or a node, as placement decides.
    pub floor_where: Option<String>,
    /// `full_test_max_age` (s804). Obsolete and ignored: narrowing no longer looks at the last
    /// full test, so its age decides nothing. Still accepted so existing files parse.
    pub full_test_max_age: Option<Duration>,
    /// `request_full_test`. Obsolete and ignored: a batch never waits for a full test, so it has
    /// none to request. Still accepted so existing files parse.
    pub request_full_test: bool,
    /// `narrow_past_red`. Obsolete and ignored: a batch narrows by the changed files and the
    /// measured coverage alone, whatever the last full test's verdict or age. The nightly full
    /// test finds reds and files tickets; it does not decide what may be skipped. Still accepted
    /// so existing files parse.
    pub narrow_past_red: bool,
    /// `llm_blame` (#2100): before a red that the ladder could not pin sends every task back, a
    /// light LLM session may name the one task (or pair) to send back. Off unless set.
    pub llm_blame: bool,
    /// `[on_red] post_land_revert` (#3027, #4321): a post-land red pinned on a landing,
    /// reproduced there and green on its parent, is reverted on the base instead of filing "Fix
    /// or revert": only the member that broke a batch, and a direct push after 30 minutes with no
    /// fix. Off unless set.
    pub post_land_revert: bool,
    /// `known_red_max` (#2387): the most distinct known-red causes (tests red at the base, counted by
    /// fix task or error signature, #3171) the project may carry. Over it landing freezes, and only fix tasks pass, until the count
    /// drops to it or below.
    pub known_red_max: usize,
    /// `ledger_rerun_grace` (#2978): how long after a known-red entry's fix landed its re-run may
    /// stay owed before the entry stops counting toward `known_red_max` (a failing re-run puts
    /// it back at once). Default 2 hours.
    pub ledger_rerun_grace: Duration,
    /// `testing_pause_hint = { tasks = 30, oldest_h = 4, batch_min = 60 }` (#2814): when the
    /// landing view offers the owner a testing pause. Any one threshold tripped offers it.
    pub testing_pause_hint: TestingPauseHint,
    /// `verify = "before" | "after"` (#1673). `Before` (the default) runs every tier before the
    /// push. `After` lands a task whose own test step ran on the current base alone, with only
    /// the lint tier and a build, and runs the other tiers on the new tip.
    pub verify: Verify,
    /// `member_passes = "selection" | "overlap"` (#4446): which of a batch member's passed tests
    /// landing runs again.
    pub member_passes: MemberPasses,
    /// `max_unproven` (#4319): under `verify = "after"`, how many landed-alone batches may have no
    /// green or red verdict before the next task is tested before it lands (0: no limit).
    pub max_unproven: usize,
    /// `[plan] predict_jobs` (#2822): the most git processes the background conflict prediction
    /// runs at once. 0: prediction is off.
    pub predict_jobs: usize,
    /// `[plan] difficult_max` (#3052): the most tasks in a batch that holds a difficult task.
    pub difficult_max: usize,
    /// `[plan] hotspots` (#3052): globs of files whose change makes a task difficult.
    pub hotspots: Vec<String>,
    /// `[combine]`: form one large batch of every waiting task that merges when the queue is
    /// backed up.
    pub combine: Combine,
    /// Keys this build does not know, skipped by [`parse_lenient`] (a newer MASON's file). Never
    /// set by [`parse`], which refuses them. Each is a sentence for the operator.
    pub ignored: Vec<String>,
}

/// `[combine]`: when a backed-up queue is landed as one batch ([`crate::backlog`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combine {
    /// Off by default: nothing changes until a project turns it on.
    pub enabled: bool,
    /// At least this many eligible tasks must wait, and a combined batch has at least this many.
    pub min_tasks: usize,
    /// The oldest eligible task must have waited at least this long.
    pub min_wait: Duration,
    /// The normal plan must need at least this many batches.
    pub min_batches: usize,
    /// The most tasks in a combined batch.
    pub max_tasks: usize,
    /// The most rounds that take a member out of a red combined batch before it is dissolved.
    pub max_removals: usize,
    /// After a dissolve no combined batch forms for this long.
    pub cooldown: Duration,
}

impl Default for Combine {
    fn default() -> Self {
        Combine {
            enabled: false,
            min_tasks: 8,
            min_wait: Duration::from_secs(2 * 3600),
            min_batches: 4,
            max_tasks: 20,
            max_removals: 3,
            cooldown: Duration::from_secs(6 * 3600),
        }
    }
}

/// When the heavy tiers run for a task that qualifies to land alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Verify {
    #[default]
    Before,
    After,
}

impl Verify {
    pub fn name(self) -> &'static str {
        match self {
            Verify::Before => "before",
            Verify::After => "after",
        }
    }
}

/// Which changed files landing picks over to say whether a test a batch member passed runs again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MemberPasses {
    /// Every file that differs between the member's tested tree and the batch's.
    #[default]
    Selection,
    /// Of those, only the files the member changed itself and those the batch wrote by resolving
    /// a conflict or fixing forward.
    Overlap,
}

impl Default for LandingConfig {
    fn default() -> Self {
        LandingConfig {
            mode: Mode::Direct,
            base: None,
            window: Duration::ZERO,
            max_size: 0,
            solo_max_size: DEFAULT_SOLO_MAX_SIZE,
            parallel: 1,
            speculate: 0,
            tiers: vec![],
            ladder: vec![
                Rung::RerunFailed,
                Rung::BlameByImpact,
                Rung::Bisect,
                Rung::Ask,
            ],
            fix_max_lines: 200,
            fix_timeout: Duration::from_secs(25 * 60),
            cause_cap: Duration::from_secs(30 * 60),
            fix_attempts: 3,
            fix_failures: 3,
            fix_race: false,
            fix_race_slot_wait: Duration::from_secs(120),
            resolver: None,
            agent_resolver: false,
            append_only: vec![],
            json_union: vec![],
            table_lists: vec![],
            resolve: Default::default(),
            resolve_parallel: 1,
            resolve_check: None,
            auto_approve_migrations: true,
            max_fold: 3,
            fix_task_rounds: DEFAULT_FIX_TASK_ROUNDS,
            max_deferrals: 2,
            ci_local: Default::default(),
            floor_where: None,
            full_test_max_age: None,
            request_full_test: true,
            narrow_past_red: false,
            llm_blame: false,
            post_land_revert: false,
            known_red_max: DEFAULT_KNOWN_RED_MAX,
            ledger_rerun_grace: Duration::from_secs(2 * 3600),
            testing_pause_hint: TestingPauseHint::default(),
            verify: Verify::Before,
            member_passes: MemberPasses::Selection,
            max_unproven: DEFAULT_MAX_UNPROVEN,
            predict_jobs: DEFAULT_PREDICT_JOBS,
            difficult_max: DEFAULT_DIFFICULT_MAX,
            hotspots: vec![],
            combine: Combine::default(),
            ignored: vec![],
        }
    }
}

/// Does a `where` / `floor_where` value send the work off this Mac? `remote` and `github` both
/// do, and mean the same: the project's placement picks GitHub or a paired node.
pub fn is_remote(place: Option<&str>) -> bool {
    matches!(place, Some("remote" | "github"))
}

impl LandingConfig {
    /// Does the build floor go to the project's remote placement (`floor_where`)?
    pub fn floor_remote(&self) -> bool {
        is_remote(self.floor_where.as_deref())
    }

    pub fn tier(&self, name: &str) -> Option<&Tier> {
        self.tiers.iter().find(|t| t.name == name)
    }

    /// Suites of the tier a batch runs over its union diff.
    pub fn batch_suites(&self) -> Option<&[String]> {
        self.tier("batch").map(|t| t.suites.as_slice())
    }

    /// Suites of the `clients` tier (#2234): run over the batch's union beside the batch tier's,
    /// each only when the impact map picks it for the union, and always whole.
    pub fn clients_suites(&self) -> Option<&[String]> {
        self.tier("clients").map(|t| t.suites.as_slice())
    }

    /// Suites of the `exit` tier (decision 2161): run over a batch's union once on the merged
    /// tree, whatever the impact map says, unless the union is docs only.
    pub fn exit_suites(&self) -> Option<&[String]> {
        self.tier("exit").map(|t| t.suites.as_slice())
    }

    /// The batch tier's `whole_every` rule (#2388), when it narrows and sets one.
    pub fn whole_every(&self) -> Option<WholeEvery> {
        self.tier("batch").and_then(|t| t.whole_every)
    }

    /// Does the batch tier narrow (s804)?
    pub fn narrows(&self) -> bool {
        self.tier("batch").is_some_and(|t| t.narrow)
    }

    /// Suites run on the base after landing.
    pub fn post_land(&self) -> Option<&Tier> {
        self.tier("post-land")
    }
}

/// `4h`, `20m`, `90s`, `1h30m`.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let (mut total, mut num, mut any) = (0u64, String::new(), false);
    for c in s.trim().chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            let n: u64 = num.parse().ok()?;
            num.clear();
            let unit: u64 = match c {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                'd' => 86400,
                _ => return None,
            };
            total = total.checked_add(n.checked_mul(unit)?)?;
            any = true;
        }
    }
    (num.is_empty() && any).then(|| Duration::from_secs(total))
}

/// Every top-level key of a `landing.toml` this build parses.
/// The default of `max_unproven`.
pub const DEFAULT_MAX_UNPROVEN: usize = 2;

/// The default of `known_red_max`.
pub const DEFAULT_KNOWN_RED_MAX: usize = 20;

/// The thresholds of `testing_pause_hint` (#2814): the queue looks stuck when more than `tasks`
/// wait to land, or the oldest has waited more than `oldest_h` hours, or the median of the last
/// three batches took more than `batch_min` minutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TestingPauseHint {
    pub tasks: u32,
    pub oldest_h: u32,
    pub batch_min: u32,
}

impl Default for TestingPauseHint {
    fn default() -> Self {
        TestingPauseHint {
            tasks: 30,
            oldest_h: 4,
            batch_min: 60,
        }
    }
}

/// The default of `fix_task_rounds`.
pub const DEFAULT_FIX_TASK_ROUNDS: u32 = 3;

/// The default of `solo_max_size`.
pub const DEFAULT_SOLO_MAX_SIZE: usize = 8;

/// The default of `[plan] predict_jobs`.
pub const DEFAULT_PREDICT_JOBS: usize = 4;

/// The default of `[plan] difficult_max`.
pub const DEFAULT_DIFFICULT_MAX: usize = 3;

pub const TOP: &[&str] = &[
    "mode",
    "base",
    "window",
    "max_size",
    "solo_max_size",
    "parallel",
    "speculate",
    "tier",
    "on_red",
    "resolver",
    "agent_resolver",
    "append_only",
    "json_union",
    "resolve",
    "table_lists",
    "max_fold",
    "fix_task_rounds",
    "ci",
    "floor_where",
    "full_test_max_age",
    "request_full_test",
    "narrow_past_red",
    "llm_blame",
    "known_red_max",
    "ledger_rerun_grace",
    "testing_pause_hint",
    "verify",
    "member_passes",
    "max_unproven",
    "plan",
    "combine",
];

/// Read a `landing.toml`. `Err` lists every problem, each naming its key.
pub fn parse(text: &str) -> Result<LandingConfig, Vec<String>> {
    parse_with(text, false)
}

/// [`parse`] for the daemon that lands with the file. A key this build does not know (top level,
/// in a `[[tier]]` or in `[resolve]`) is skipped and listed in `ignored`, not refused: the file
/// is read from the base branch, so a newer file reaches an older daemon by design, and refusing
/// it stops all landing. Every other problem, such as a bad value for a known key, is still an
/// error. Editing and `mason init` keep using [`parse`], so typos are caught there.
pub fn parse_lenient(text: &str) -> Result<LandingConfig, Vec<String>> {
    parse_with(text, true)
}

fn parse_with(text: &str, lenient: bool) -> Result<LandingConfig, Vec<String>> {
    let doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| vec![format!("not valid TOML: {e}")])?;
    let mut c = LandingConfig::default();
    let mut p: Vec<String> = vec![];
    // Unknown keys: a problem when strict, a note when lenient.
    let mut unknown: Vec<String> = vec![];
    let mut ignored_on_red: Vec<String> = vec![];
    for (k, v) in doc.iter() {
        match k {
            "mode" => match v.as_str().map(|s| (s, Mode::from_name(s))) {
                Some((_, Some(m))) => c.mode = m,
                Some((s, None)) => p.push(format!(
                    "mode: unknown `{s}`; the modes are {}",
                    Mode::ALL.map(Mode::name).join(", ")
                )),
                None => p.push("mode: must be a string".into()),
            },
            "base" => match v.as_str() {
                Some(s) if crate::git::valid_branch(s) => c.base = Some(s.into()),
                Some(s) => p.push(format!("base: {s:?} is not a plain branch name")),
                None => p.push("base: must be a string".into()),
            },
            "window" => match v.as_str().and_then(parse_duration) {
                Some(d) => c.window = d,
                None => p.push("window: must be a duration like \"20m\" (or \"0s\")".into()),
            },
            "max_size" => match v.as_integer() {
                Some(n) if n >= 0 => c.max_size = n as usize,
                _ => p.push("max_size: must be a whole number (0 means no cap)".into()),
            },
            "solo_max_size" => match v.as_integer() {
                Some(n) if n >= 0 => c.solo_max_size = n as usize,
                _ => p.push("solo_max_size: must be a whole number (0 means no cap)".into()),
            },
            "parallel" => match v.as_integer() {
                Some(n) if (1..=16).contains(&n) => c.parallel = n as usize,
                _ => p.push("parallel: must be a whole number from 1 to 16".into()),
            },
            "speculate" => match v.as_integer() {
                Some(n) if (0..=16).contains(&n) => c.speculate = n as usize,
                _ => p.push("speculate: must be a whole number from 0 (off) to 16".into()),
            },
            "max_fold" => match v.as_integer() {
                Some(n) if (1..=20).contains(&n) => c.max_fold = n as u32,
                _ => p.push("max_fold: must be a whole number from 1 to 20".into()),
            },
            "fix_task_rounds" => match v.as_integer() {
                Some(n) if (1..=20).contains(&n) => c.fix_task_rounds = n as u32,
                _ => p.push("fix_task_rounds: must be a whole number from 1 to 20".into()),
            },
            "verify" => match v.as_str() {
                Some("before") => c.verify = Verify::Before,
                Some("after") => c.verify = Verify::After,
                _ => p.push("verify: must be \"before\" or \"after\"".into()),
            },
            "member_passes" => match v.as_str() {
                Some("selection") => c.member_passes = MemberPasses::Selection,
                Some("overlap") => c.member_passes = MemberPasses::Overlap,
                _ => p.push("member_passes: must be \"selection\" or \"overlap\"".into()),
            },
            "max_unproven" => match v.as_integer() {
                Some(n) if n >= 0 => c.max_unproven = n as usize,
                _ => p.push("max_unproven: must be a whole number (0 means no limit)".into()),
            },
            "floor_where" => match v.as_str() {
                Some(w @ ("local" | "remote" | "github")) => c.floor_where = Some(w.into()),
                _ => p.push("floor_where: must be \"local\", \"remote\" or \"github\"".into()),
            },
            "full_test_max_age" => match v.as_str().and_then(parse_duration) {
                Some(d) if d >= Duration::from_secs(3600) => c.full_test_max_age = Some(d),
                _ => p.push(
                    "full_test_max_age: must be a duration of at least an hour, like \"36h\""
                        .into(),
                ),
            },
            "request_full_test" => match v.as_bool() {
                Some(b) => c.request_full_test = b,
                None => p.push("request_full_test: must be true or false".into()),
            },
            "ledger_rerun_grace" => match v.as_str().and_then(parse_duration) {
                Some(d) => c.ledger_rerun_grace = d,
                None => p.push("ledger_rerun_grace: must be a duration like \"2h\"".into()),
            },
            "known_red_max" => match v.as_integer() {
                Some(n) if (1..=10_000).contains(&n) => c.known_red_max = n as usize,
                _ => p.push("known_red_max: must be a whole number from 1 to 10000".into()),
            },
            "testing_pause_hint" => match v.as_table_like() {
                Some(t) => {
                    for (hk, hv) in t.iter() {
                        let n = hv.as_integer().filter(|n| (1..=100_000).contains(n));
                        match (hk, n) {
                            ("tasks", Some(n)) => c.testing_pause_hint.tasks = n as u32,
                            ("oldest_h", Some(n)) => c.testing_pause_hint.oldest_h = n as u32,
                            ("batch_min", Some(n)) => c.testing_pause_hint.batch_min = n as u32,
                            ("tasks" | "oldest_h" | "batch_min", None) => p.push(format!(
                                "testing_pause_hint.{hk}: must be a whole number from 1 to 100000"
                            )),
                            _ => p.push(format!(
                                "testing_pause_hint.{hk}: unknown; the keys are tasks, oldest_h, batch_min"
                            )),
                        }
                    }
                }
                None => p.push(
                    "testing_pause_hint: must be a table like { tasks = 30, oldest_h = 4, batch_min = 60 }"
                        .into(),
                ),
            },
            "llm_blame" => match v.as_bool() {
                Some(b) => c.llm_blame = b,
                None => p.push("llm_blame: must be true or false".into()),
            },
            "narrow_past_red" => match v.as_bool() {
                Some(b) => c.narrow_past_red = b,
                None => p.push("narrow_past_red: must be true or false".into()),
            },
            "resolver" => match v.as_str() {
                Some(s) if !s.trim().is_empty() => c.resolver = Some(s.into()),
                _ => p.push("resolver: must be a command".into()),
            },
            "agent_resolver" => match v.as_bool() {
                Some(b) => c.agent_resolver = b,
                None => p.push("agent_resolver: must be true or false".into()),
            },
            "append_only" => match v.as_array().map(|a| {
                a.iter()
                    .map(|x| x.as_str().filter(|s| !s.trim().is_empty()))
                    .collect::<Option<Vec<_>>>()
            }) {
                Some(Some(g)) => c.append_only = g.into_iter().map(String::from).collect(),
                _ => p.push("append_only: must be a list of file paths".into()),
            },
            "json_union" => match v.as_array().map(|a| {
                a.iter()
                    .map(|x| x.as_str().filter(|s| !s.trim().is_empty()))
                    .collect::<Option<Vec<_>>>()
            }) {
                Some(Some(g)) => c.json_union = g.into_iter().map(String::from).collect(),
                _ => p.push("json_union: must be a list of glob strings".into()),
            },
            "table_lists" => match v.as_array().map(|a| {
                a.iter()
                    .map(|x| x.as_str().filter(|s| !s.trim().is_empty()))
                    .collect::<Option<Vec<_>>>()
            }) {
                Some(Some(g)) => c.table_lists = g.into_iter().map(String::from).collect(),
                _ => p.push("table_lists: must be a list of glob strings".into()),
            },
            "resolve" => match v.as_table_like() {
                Some(t) => {
                    for (rk, rv) in t.iter() {
                        if rk == "max_deferrals" {
                            match rv.as_integer() {
                                Some(n) if (1..=20).contains(&n) => c.max_deferrals = n as u32,
                                _ => p.push(
                                    "resolve.max_deferrals: must be a whole number from 1 to 20"
                                        .into(),
                                ),
                            }
                            continue;
                        }
                        if rk == "parallel" {
                            match rv.as_integer() {
                                Some(n) if (1..=16).contains(&n) => c.resolve_parallel = n as usize,
                                _ => p.push(
                                    "resolve.parallel: must be a whole number from 1 to 16".into(),
                                ),
                            }
                            continue;
                        }
                        if rk == "check" {
                            match rv.as_str() {
                                Some(s) if !s.trim().is_empty() => c.resolve_check = Some(s.into()),
                                _ => p.push("resolve.check: must be a command".into()),
                            }
                            continue;
                        }
                        if rk == "auto_approve_migrations" {
                            match rv.as_bool() {
                                Some(b) => c.auto_approve_migrations = b,
                                None => p.push(
                                    "resolve.auto_approve_migrations: must be true or false".into(),
                                ),
                            }
                            continue;
                        }
                        if rk == "generated" {
                            let list: Option<Vec<crate::resolve::Generated>> =
                                rv.as_array().and_then(|a| {
                                    a.iter()
                                        .map(|x| {
                                            let t = x.as_inline_table()?;
                                            let get = |k: &str| {
                                                t.get(k)
                                                    .and_then(|v| v.as_str())
                                                    .filter(|s| !s.trim().is_empty())
                                                    .map(String::from)
                                            };
                                            Some(crate::resolve::Generated {
                                                file: get("file")?,
                                                command: get("command")?,
                                            })
                                        })
                                        .collect()
                                });
                            match list {
                                Some(l) => c.resolve.generated = l,
                                None => p.push(
                                    "resolve.generated: must be a list of { file, command } \
                                     tables"
                                        .into(),
                                ),
                            }
                            continue;
                        }
                        let globs: Option<Vec<String>> = rv.as_array().and_then(|a| {
                            a.iter()
                                .map(|x| {
                                    x.as_str()
                                        .filter(|s| !s.trim().is_empty())
                                        .map(String::from)
                                })
                                .collect()
                        });
                        let Some(g) = globs else {
                            p.push(format!("resolve.{rk}: must be a list of glob strings"));
                            continue;
                        };
                        match rk {
                            "migrations" => c.resolve.migrations = g,
                            "sorted_lines" => c.resolve.sorted_lines = g,
                            "append_lines" => c.resolve.append_lines = g,
                            "sorted_rows" => c.resolve.sorted_rows = g,
                            "token_lines" => c.resolve.token_lines = g,
                            "generated_lists" => c.resolve.generated_lists = g,
                            "json_union" => c.json_union.extend(g),
                            other => unknown.push(format!(
                                "resolve: unknown key `{other}`; the kinds are migrations, \
                                 generated_lists (a list built from the directory), \
                                 sorted_lines, append_lines, sorted_rows, token_lines, generated, json_union, max_deferrals, \
                                 parallel, check, auto_approve_migrations"
                            )),
                        }
                    }
                }
                None => p.push("resolve: must be a table".into()),
            },
            "plan" => match v.as_table_like() {
                Some(t) => {
                    for (pk, pv) in t.iter() {
                        match pk {
                            "predict_jobs" => match pv.as_integer() {
                                Some(n) if (0..=64).contains(&n) => c.predict_jobs = n as usize,
                                _ => p.push(
                                    "plan.predict_jobs: must be a whole number from 0 to 64".into(),
                                ),
                            },
                            "difficult_max" => match pv.as_integer() {
                                Some(n) if (1..=1000).contains(&n) => {
                                    c.difficult_max = n as usize
                                }
                                _ => p.push(
                                    "plan.difficult_max: must be a whole number from 1 to 1000"
                                        .into(),
                                ),
                            },
                            "hotspots" => match pv.as_array().map(|a| {
                                a.iter()
                                    .map(|x| x.as_str().filter(|s| !s.trim().is_empty()))
                                    .collect::<Option<Vec<_>>>()
                            }) {
                                Some(Some(g)) => {
                                    c.hotspots = g.into_iter().map(String::from).collect()
                                }
                                _ => p.push("plan.hotspots: must be a list of glob strings".into()),
                            },
                            other => unknown.push(format!(
                                "plan: unknown key `{other}`; the keys are predict_jobs, \
                                 difficult_max, hotspots"
                            )),
                        }
                    }
                }
                None => p.push("plan: must be a table".into()),
            },
            "combine" => match v.as_table_like() {
                Some(t) => {
                    for (ck, cv) in t.iter() {
                        let number = |lo: i64, hi: i64| {
                            cv.as_integer()
                                .filter(|n| (lo..=hi).contains(n))
                                .map(|n| n as usize)
                        };
                        let span = || cv.as_str().and_then(parse_duration);
                        match ck {
                            "enabled" => match cv.as_bool() {
                                Some(b) => c.combine.enabled = b,
                                None => p.push("combine.enabled: must be true or false".into()),
                            },
                            "min_tasks" => match number(2, 1000) {
                                Some(n) => c.combine.min_tasks = n,
                                None => p.push(
                                    "combine.min_tasks: must be a whole number from 2 to 1000"
                                        .into(),
                                ),
                            },
                            "min_wait" => match span() {
                                Some(d) => c.combine.min_wait = d,
                                None => p.push("combine.min_wait: must be a duration (0s allowed)".into()),
                            },
                            "min_batches" => match number(1, 1000) {
                                Some(n) => c.combine.min_batches = n,
                                None => p.push(
                                    "combine.min_batches: must be a whole number from 1 to 1000"
                                        .into(),
                                ),
                            },
                            "max_tasks" => match number(2, 1000) {
                                Some(n) => c.combine.max_tasks = n,
                                None => p.push(
                                    "combine.max_tasks: must be a whole number from 2 to 1000"
                                        .into(),
                                ),
                            },
                            "max_removals" => match number(0, 20) {
                                Some(n) => c.combine.max_removals = n,
                                None => p.push(
                                    "combine.max_removals: must be a whole number from 0 to 20"
                                        .into(),
                                ),
                            },
                            "cooldown" => match span() {
                                Some(d) => c.combine.cooldown = d,
                                None => p.push("combine.cooldown: must be a duration (0s allowed)".into()),
                            },
                            other => unknown.push(format!(
                                "combine: unknown key `{other}`; the keys are enabled, min_tasks, \
                                 min_wait, min_batches, max_tasks, max_removals, cooldown"
                            )),
                        }
                    }
                }
                None => p.push("combine: must be a table".into()),
            },
            "tier" => match v.as_array_of_tables() {
                Some(tables) => {
                    for (i, t) in tables.iter().enumerate() {
                        let mut tier = Tier {
                            name: String::new(),
                            suites: vec![],
                            ci: None,
                            on_red: None,
                            place: None,
                            narrow: false,
                            whole_every: None,
                        };
                        for (tk, tv) in t.iter() {
                            match tk {
                                "name" => tier.name = tv.as_str().unwrap_or_default().to_string(),
                                "suites" => match tv.as_array() {
                                    Some(a) => {
                                        tier.suites = a
                                            .iter()
                                            .filter_map(|x| x.as_str().map(String::from))
                                            .collect()
                                    }
                                    None => p.push(format!(
                                        "tier[{i}].suites: must be a list of suite names"
                                    )),
                                },
                                "ci" => tier.ci = tv.as_str().map(String::from),
                                "on_red" => tier.on_red = tv.as_str().map(String::from),
                                "narrow" => match tv.as_bool() {
                                    Some(b) => tier.narrow = b,
                                    None => {
                                        p.push(format!("tier[{i}].narrow: must be true or false"))
                                    }
                                },
                                "whole_every" => match tv.as_table_like() {
                                    Some(wt) => {
                                        let mut w = WholeEvery::default();
                                        for (wk, wv) in wt.iter() {
                                            match wk {
                                                "landings" => match wv.as_integer() {
                                                    Some(n) if (1..=10_000).contains(&n) => {
                                                        w.landings = n as u32
                                                    }
                                                    _ => p.push(format!(
                                                        "tier[{i}].whole_every.landings: must be a whole number from 1 to 10000"
                                                    )),
                                                },
                                                "max_age" => match wv
                                                    .as_str()
                                                    .and_then(parse_duration)
                                                {
                                                    Some(d) if d >= Duration::from_secs(3600) => {
                                                        w.max_age = d
                                                    }
                                                    _ => p.push(format!(
                                                        "tier[{i}].whole_every.max_age: must be a duration of at least 1h, like \"24h\""
                                                    )),
                                                },
                                                other => p.push(format!(
                                                    "tier[{i}].whole_every: unknown key `{other}`; the keys are landings and max_age"
                                                )),
                                            }
                                        }
                                        tier.whole_every = Some(w);
                                    }
                                    None => p.push(format!(
                                        "tier[{i}].whole_every: must be a table with landings and max_age"
                                    )),
                                },
                                "where" => match tv.as_str() {
                                    Some(w @ ("local" | "remote" | "github")) => {
                                        tier.place = Some(w.into())
                                    }
                                    _ => p.push(format!(
                                        "tier[{i}].where: must be \"local\", \"remote\" or \"github\""
                                    )),
                                },
                                other => unknown.push(format!("tier[{i}]: unknown key `{other}`")),
                            }
                        }
                        if tier.name.is_empty() {
                            p.push(format!("tier[{i}].name: required"));
                        }
                        if let Some(r) = &tier.on_red {
                            if r != "freeze" {
                                p.push(format!(
                                    "tier `{}`.on_red: only \"freeze\" is known, not {r:?}",
                                    tier.name
                                ));
                            }
                        }
                        c.tiers.push(tier);
                    }
                }
                None => p.push("tier: write each as [[tier]]".into()),
            },
            "on_red" => match v.as_table_like() {
                Some(table) => {
                    for (key, item) in table.iter() {
                        match key {
                            "ladder" => match item.as_array() {
                                Some(items) => {
                                    c.ladder.clear();
                                    for x in items.iter() {
                                        match x.as_str().and_then(Rung::from_name) {
                                            Some(r) => c.ladder.push(r),
                                            None => p.push(format!(
                                                "on_red.ladder: unknown rung {x}; choose {}",
                                                Rung::ALL.map(Rung::name).join(", ")
                                            )),
                                        }
                                    }
                                }
                                None => p.push("on_red.ladder: must be a list".into()),
                            },
                            "fix_max_lines" => {
                                match item.as_integer().and_then(|n| usize::try_from(n).ok()) {
                                    Some(n) if n > 0 => c.fix_max_lines = n,
                                    _ => p.push(
                                        "on_red.fix_max_lines: must be a positive integer".into(),
                                    ),
                                }
                            }
                            "fix_timeout" => match item.as_str().and_then(parse_duration) {
                                Some(t) if !t.is_zero() => c.fix_timeout = t,
                                _ => {
                                    p.push("on_red.fix_timeout: must be a positive duration".into())
                                }
                            },
                            "cause_cap" => match item.as_str().and_then(parse_duration) {
                                Some(t) if !t.is_zero() => c.cause_cap = t,
                                _ => p.push("on_red.cause_cap: must be a positive duration".into()),
                            },
                            "fix_attempts" => match item.as_integer() {
                                Some(n @ 1..=5) => c.fix_attempts = n as usize,
                                _ => p.push("on_red.fix_attempts: must be 1 to 5".into()),
                            },
                            "fix_failures" => match item.as_integer() {
                                Some(n @ 1..=5) => c.fix_failures = n as usize,
                                _ => p.push("on_red.fix_failures: must be 1 to 5".into()),
                            },
                            "fix_race" => match item.as_bool() {
                                Some(b) => c.fix_race = b,
                                None => p.push("on_red.fix_race: must be true or false".into()),
                            },
                            "fix_race_slot_wait" => match item.as_str().and_then(parse_duration) {
                                Some(t) => c.fix_race_slot_wait = t,
                                None => p.push(
                                    "on_red.fix_race_slot_wait: must be a duration (0s allowed)".into(),
                                ),
                            },
                            "post_land_revert" => match item.as_bool() {
                                Some(b) => c.post_land_revert = b,
                                None => p.push("on_red.post_land_revert: must be true or false".into()),
                            },
                            // Another project may have keys of its own here: named, never
                            // refused, so a key in the wrong table is seen.
                            other => ignored_on_red.push(other.to_string()),
                        }
                    }
                    let mut earlier = false;
                    for rung in &c.ladder {
                        match rung {
                            Rung::Fix if earlier => {
                                p.push("on_red.ladder: fix may appear once and must precede blame-by-impact and bisect".into());
                            }
                            Rung::Fix | Rung::BlameByImpact | Rung::Bisect => earlier = true,
                            _ => {}
                        }
                    }
                    if c.fix_race {
                        let at = |r: Rung| c.ladder.iter().position(|x| *x == r);
                        let ok = match (at(Rung::RerunFailed), at(Rung::Fix), at(Rung::Bisect)) {
                            (Some(r), Some(f), Some(b)) => r < f && f < b,
                            _ => false,
                        };
                        if !ok {
                            p.push("on_red.fix_race: the ladder needs rerun-failed before fix and bisect after it".into());
                        }
                    }
                }
                None => p.push("on_red: must be a table".into()),
            },
            "ci" => match v.as_table_like() {
                Some(t) => {
                    for (ck, cv) in t.iter() {
                        if ck != "local" {
                            p.push(format!("ci: only `local` is known, not `{ck}`"));
                            continue;
                        }
                        let Some(m) = cv.as_table_like() else {
                            p.push("ci.local: write job = [\"suite\"] pairs".into());
                            continue;
                        };
                        for (job, suites) in m.iter() {
                            let list: Option<Vec<String>> = suites.as_array().and_then(|a| {
                                a.iter().map(|x| x.as_str().map(String::from)).collect()
                            });
                            match list {
                                Some(l) if !l.is_empty() => {
                                    c.ci_local.insert(job.to_string(), l);
                                }
                                _ => p.push(format!(
                                    "ci.local.{job}: must be a non-empty list of suite names"
                                )),
                            }
                        }
                    }
                }
                None => p.push("ci: write the table [ci.local]".into()),
            },
            other => {
                let close = TOP
                    .iter()
                    .find(|t| t.starts_with(&other[..other.len().min(2)]));
                unknown.push(format!(
                    "unknown key `{other}`{}",
                    close.map_or(String::new(), |c| format!("; did you mean `{c}`?"))
                ));
            }
        }
    }
    let _: Option<&Item> = None;
    if lenient {
        c.ignored = unknown
            .into_iter()
            .map(|u| format!("ignored {u} (a newer MASON?)"))
            .collect();
    } else {
        p.extend(unknown);
    }
    for key in ignored_on_red {
        let hint = if TOP.contains(&key.as_str()) {
            "it is a top-level key"
        } else {
            "a newer MASON?"
        };
        c.ignored
            .push(format!("ignored unknown key `on_red.{key}` ({hint})"));
    }
    p.extend(validate(&c));
    if p.is_empty() {
        Ok(c)
    } else {
        Err(p)
    }
}

/// What must hold of a config: tiers that name CI need a CI mode, and the
/// two non-CI modes refuse them, pointing to the CI version of themselves.
pub fn validate(c: &LandingConfig) -> Vec<String> {
    let mut p = vec![];
    if c.combine.max_tasks < c.combine.min_tasks {
        p.push("combine.max_tasks: must not be smaller than combine.min_tasks".into());
    }
    for t in &c.tiers {
        if t.ci.is_some() && !c.mode.uses_ci() {
            p.push(format!(
                "tier `{}` names ci, which mode `{}` does not use: use `{}` to run CI on the batch",
                t.name,
                c.mode.name(),
                c.mode.with_ci()
            ));
        }
    }
    for t in c.tiers.iter().filter(|t| t.narrow && t.name != "batch") {
        p.push(format!(
            "tier `{}`.narrow: only the `batch` tier can narrow",
            t.name
        ));
    }
    for t in c
        .tiers
        .iter()
        .filter(|t| t.whole_every.is_some() && t.name != "batch")
    {
        p.push(format!(
            "tier `{}`.whole_every: only the `batch` tier can force a whole run",
            t.name
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for t in &c.tiers {
        if !seen.insert(&t.name) {
            p.push(format!("tier `{}` is defined twice", t.name));
        }
    }
    p
}

/// What a mode needs of the project's services, as problems (empty: nothing
/// missing). `host` and `ci` say whether the project configures a git host
/// with pull requests and a build system.
pub fn service_problems(c: &LandingConfig, remote: bool, host: bool, ci: bool) -> Vec<String> {
    let mut p = vec![];
    let m = c.mode;
    if (m.uses_candidate_ref() || m.uses_pr()) && !remote {
        p.push(format!(
            "mode `{}` needs a remote that the CI system or the host can see",
            m.name()
        ));
    }
    if m.uses_candidate_ref() && !ci {
        p.push(format!("mode `{}` needs a `[ci]` section in the project file: the build system that runs on the candidate ref", m.name()));
    }
    if m.uses_pr() && !host {
        p.push(format!("mode `{}` needs a `[host]` section in the project file: the git host that opens the pull requests", m.name()));
    }
    p
}

/// Tier names the landing code reads. A tier with another name is configured and never run.
pub const KNOWN_TIERS: &[&str] = &["batch", "clients", "exit", "lint", "node", "post-land"];

/// Configured tiers that no landing code runs (decision 2161), for `mason doctor`.
pub fn unrun_tier_problems(c: &LandingConfig) -> Vec<String> {
    c.tiers
        .iter()
        .filter(|t| !KNOWN_TIERS.contains(&t.name.as_str()))
        .map(|t| {
            format!(
                "tier `{}` of .mason/landing.toml is never run by landing (it reads only {})",
                t.name,
                KNOWN_TIERS.join(", ")
            )
        })
        .collect()
}

/// `narrow = true` needs a full-test schedule with at least one trigger (`at` or `when_quiet`):
/// the whole suite runs there, and nothing else would. `has_trigger` says whether the project
/// has one.
pub fn narrow_problems(c: &LandingConfig, has_trigger: bool) -> Vec<String> {
    if c.narrows() && !has_trigger {
        return vec![
            "tier `batch` says narrow = true, but the project has no full-test schedule with a trigger: add a `[schedule.<name>]` with kind = \"ci\" and `at` or `when_quiet` to the project file, or the whole suite runs only in no place"
                .into(),
        ];
    }
    vec![]
}

/// What a suite's `whole_later` claims must hold of the landing config (#676): `batch` needs a
/// tier of the project that lists the suite, `ci` needs a `[ci]` section in the project file.
/// `claims` is each such suite's name with its claim (`batch` or `ci`).
pub fn whole_later_problems(
    c: &LandingConfig,
    claims: &[(String, String)],
    ci_configured: bool,
) -> Vec<String> {
    let mut p = vec![];
    for (suite, claim) in claims {
        match claim.as_str() {
            "batch" => {
                let listed = c
                    .tiers
                    .iter()
                    .filter(|t| t.name != "post-land")
                    .any(|t| t.suites.iter().any(|s| s == suite));
                if !listed {
                    p.push(format!(
                        "suite `{suite}` says whole_later = \"batch\", but no landing tier lists it: add it to a `[[tier]]` in .mason/landing.toml, or the test step must run it whole"
                    ));
                }
            }
            "ci" if !ci_configured => p.push(format!(
                "suite `{suite}` says whole_later = \"ci\", but the project has no `[ci]` section: the base's CI is what would run it whole"
            )),
            _ => {}
        }
    }
    p
}

#[cfg(test)]
mod tests {
    #[test]
    fn post_land_revert_reads_true_or_false_and_defaults_to_false() {
        assert!(!LandingConfig::default().post_land_revert);
        assert!(!parse("mode = \"direct\"").unwrap().post_land_revert);
        assert!(
            parse("[on_red]\npost_land_revert = true")
                .unwrap()
                .post_land_revert
        );
        assert!(
            !parse("[on_red]\npost_land_revert = false")
                .unwrap()
                .post_land_revert
        );
        let err = parse("[on_red]\npost_land_revert = \"yes\"").unwrap_err();
        assert!(
            err.iter().any(|e| e.contains("post_land_revert")),
            "{err:?}"
        );
    }

    #[test]
    fn resolve_generated_entries_parse() {
        let c = super::parse("[resolve]\ncheck = \"cargo check\"\n").unwrap();
        assert_eq!(c.resolve_check.as_deref(), Some("cargo check"));
        assert!(super::parse("[resolve]\ncheck = \"\"\n").is_err());
        let text =
            "[resolve]\ngenerated = [{ file = \"docs/c.tsv\", command = \"python3 -I g.py\" }]\n";
        let c = super::parse(text).unwrap();
        assert_eq!(
            c.resolve.generated,
            vec![crate::resolve::Generated {
                file: "docs/c.tsv".into(),
                command: "python3 -I g.py".into()
            }]
        );
        assert!(super::parse("[resolve]\ngenerated = [{ file = \"x\" }]\n").is_err());
        assert!(super::parse("[resolve]\ngenerated = [\"x\"]\n").is_err());
    }

    #[test]
    fn lenient_parse_skips_keys_a_newer_mason_wrote() {
        let text = "window = \"5m\"\nfuture_key = 1\n[[tier]]\nname = \"lint\"\nnext_thing = true\n\n[resolve]\nmigrations = [\"a\"]\nfancy = [\"b\"]\n";
        let c = parse_lenient(text).unwrap();
        assert_eq!(c.window, Duration::from_secs(300));
        assert_eq!(c.tiers.len(), 1);
        assert_eq!(c.resolve.migrations, vec!["a".to_string()]);
        assert_eq!(c.ignored.len(), 3, "{:?}", c.ignored);
        assert!(c.ignored[0].contains("`future_key`") && c.ignored[0].contains("newer MASON"));
        assert!(c
            .ignored
            .iter()
            .any(|w| w.contains("tier[0]") && w.contains("`next_thing`")));
        assert!(c.ignored.iter().any(|w| w.contains("`fancy`")));
        // The strict parse, for editing and init, still refuses all of them.
        let e = parse(text).unwrap_err();
        assert_eq!(e.len(), 3, "{e:?}");
        assert!(parse("window = \"5m\"\n").unwrap().ignored.is_empty());
    }

    #[test]
    fn lenient_parse_still_refuses_bad_values_and_keeps_the_hint_strict() {
        assert!(parse_lenient("verify = \"later\"\n").is_err());
        assert!(parse_lenient("not toml [").is_err());
        let c = parse_lenient("modee = \"direct\"\n").unwrap();
        assert!(
            c.ignored[0].contains("did you mean `mode`"),
            "{:?}",
            c.ignored
        );
        assert!(parse("modee = \"direct\"\n").unwrap_err()[0].contains("did you mean"));
    }

    use super::*;

    /// s213 stage 1: its exit script runs the tests named `ci_local`.
    #[test]
    fn ci_local_reads_job_suites_and_rejects_malformed_tables() {
        let c = parse("[ci.local]\n\"unit (linux)\" = [\"alpha\", \"beta\"]\n").unwrap();
        assert_eq!(c.ci_local["unit (linux)"], ["alpha", "beta"]);
        let c = parse("[ci.local]\nlint = [\"fmt\", \"clippy\"]\n\"test (linux)\" = [\"unit\"]\n")
            .unwrap();
        assert_eq!(c.ci_local["lint"], ["fmt", "clippy"]);
        assert_eq!(c.ci_local["test (linux)"], ["unit"]);
        assert_eq!(c.ci_local.len(), 2);
        for (text, want) in [
            (
                "[ci.local]\njob = []\n",
                "ci.local.job: must be a non-empty list",
            ),
            (
                "[ci.local]\njob = \"alpha\"\n",
                "ci.local.job: must be a non-empty list",
            ),
            (
                "[ci.local]\njob = [1]\n",
                "ci.local.job: must be a non-empty list",
            ),
            ("[ci]\nlocal = 1\n", "ci.local: write job"),
            ("[ci.remote]\n", "ci: only `local` is known"),
            ("ci = 1\n", "ci: write the table [ci.local]"),
            ("ci = 3", "ci: write the table [ci.local]"),
            ("[ci]\nother = 1\n", "only `local` is known"),
            ("[ci]\nremote = {}", "only `local` is known"),
            ("[ci]\nlocal = 3\n", "write job = [\"suite\"] pairs"),
            ("[ci.local]\nlint = \"fmt\"\n", "ci.local.lint:"),
            ("[ci.local]\nlint = []\n", "ci.local.lint:"),
            ("[ci.local]\nlint = [1]\n", "ci.local.lint:"),
            ("[ci.local]\nlinux = []\n", "non-empty list of suite names"),
        ] {
            let e = parse(text).unwrap_err();
            assert!(e.iter().any(|x| x.contains(want)), "{text:?}: {e:?}");
        }
    }

    #[test]
    fn where_and_floor_where_take_local_remote_or_github_and_refuse_the_rest() {
        let tier =
            |w: &str| format!("[[tier]]\nname = \"lint\"\nsuites = [\"a\"]\nwhere = \"{w}\"\n");
        for (w, remote) in [("local", false), ("remote", true), ("github", true)] {
            let c = parse(&tier(w)).unwrap();
            assert_eq!(c.tier("lint").unwrap().place.as_deref(), Some(w));
            assert_eq!(is_remote(c.tier("lint").unwrap().place.as_deref()), remote);
            let c = parse(&format!("floor_where = \"{w}\"\n")).unwrap();
            assert_eq!(c.floor_where.as_deref(), Some(w));
            assert_eq!(c.floor_remote(), remote);
        }
        assert!(!parse("").unwrap().floor_remote());
        let want = "must be \"local\", \"remote\" or \"github\"";
        let e = parse(&tier("node")).unwrap_err();
        assert!(
            e.iter()
                .any(|x| x.contains("tier[0].where") && x.contains(want)),
            "{e:?}"
        );
        let e = parse("floor_where = \"node\"\n").unwrap_err();
        assert!(
            e.iter()
                .any(|x| x.contains("floor_where") && x.contains(want)),
            "{e:?}"
        );
        assert!(parse("floor_where = 1\n").is_err());
    }

    #[test]
    fn combine_is_off_by_default_and_its_values_are_checked() {
        let d = parse("").unwrap().combine;
        assert_eq!(d, Combine::default());
        assert!(!d.enabled);
        assert_eq!(
            (d.min_tasks, d.min_batches, d.max_tasks, d.max_removals),
            (8, 4, 20, 3)
        );
        assert_eq!((d.min_wait.as_secs(), d.cooldown.as_secs()), (7200, 21600));
        let c = parse(
            "[combine]\nenabled = true\nmin_tasks = 3\nmin_wait = \"0s\"\nmin_batches = 2\n\
             max_tasks = 5\nmax_removals = 0\ncooldown = \"1h\"\n",
        )
        .unwrap()
        .combine;
        assert!(c.enabled);
        assert_eq!(
            (c.min_tasks, c.min_batches, c.max_tasks, c.max_removals),
            (3, 2, 5, 0)
        );
        assert_eq!((c.min_wait.as_secs(), c.cooldown.as_secs()), (0, 3600));
        for (bad, key) in [
            ("enabled = 1", "combine.enabled"),
            ("min_tasks = 1", "combine.min_tasks"),
            ("min_wait = \"soon\"", "combine.min_wait"),
            ("min_batches = 0", "combine.min_batches"),
            ("max_tasks = 4", "combine.max_tasks"),
            ("max_removals = -1", "combine.max_removals"),
            ("cooldown = 6", "combine.cooldown"),
            ("size = 6", "combine"),
        ] {
            let err = parse(&format!("[combine]\n{bad}\n")).unwrap_err();
            assert!(err.iter().any(|e| e.contains(key)), "{bad}: {err:?}");
        }
    }

    #[test]
    fn max_unproven_is_read_and_a_negative_number_is_refused() {
        assert_eq!(parse("").unwrap().max_unproven, 2);
        assert_eq!(parse("max_unproven = 0\n").unwrap().max_unproven, 0);
        assert_eq!(parse("max_unproven = 5\n").unwrap().max_unproven, 5);
        let err = parse("max_unproven = -1\n").unwrap_err();
        assert!(err.iter().any(|e| e.contains("max_unproven")), "{err:?}");
        assert!(parse("max_unproven = \"two\"\n").is_err());
    }

    #[test]
    fn verify_reads_before_or_after_and_defaults_to_before() {
        assert_eq!(parse("").unwrap().verify, Verify::Before);
        assert_eq!(
            parse("verify = \"before\"\n").unwrap().verify,
            Verify::Before
        );
        assert_eq!(parse("verify = \"after\"\n").unwrap().verify, Verify::After);
        assert!(parse("verify = \"later\"\n").is_err());
        assert!(parse("verify = 1\n").is_err());
    }

    #[test]
    fn testing_pause_hint_defaults_and_reads_each_threshold() {
        let d = parse("").unwrap().testing_pause_hint;
        assert_eq!((d.tasks, d.oldest_h, d.batch_min), (30, 4, 60));
        let h = parse("testing_pause_hint = { tasks = 5, batch_min = 20 }\n")
            .unwrap()
            .testing_pause_hint;
        assert_eq!((h.tasks, h.oldest_h, h.batch_min), (5, 4, 20));
        assert!(parse("testing_pause_hint = { tasks = 0 }\n").is_err());
        assert!(parse("testing_pause_hint = { days = 1 }\n").is_err());
        assert!(parse("testing_pause_hint = 3\n").is_err());
    }

    #[test]
    fn predict_jobs_defaults_to_four_and_reads_the_plan_table() {
        assert_eq!(parse("").unwrap().predict_jobs, 4);
        assert_eq!(parse("[plan]\npredict_jobs = 0\n").unwrap().predict_jobs, 0);
        assert!(parse("[plan]\npredict_jobs = -1\n").is_err());
        assert!(parse("[plan]\nother = 1\n").is_err());
    }

    #[test]
    fn difficult_max_and_hotspots_read_the_plan_table() {
        let c = parse("").unwrap();
        assert_eq!((c.difficult_max, c.hotspots.len()), (3, 0));
        let c = parse("[plan]\ndifficult_max = 2\nhotspots = [\"a/**\", \"b.rs\"]\n").unwrap();
        assert_eq!(c.difficult_max, 2);
        assert_eq!(c.hotspots, vec!["a/**".to_string(), "b.rs".to_string()]);
        assert!(parse("[plan]\ndifficult_max = 0\n").is_err());
        assert!(parse("[plan]\nhotspots = [1]\n").is_err());
    }

    #[test]
    fn known_red_max_defaults_to_twenty_and_reads_a_count() {
        assert_eq!(parse("").unwrap().known_red_max, 20);
        assert_eq!(parse("known_red_max = 1\n").unwrap().known_red_max, 1);
        assert!(parse("known_red_max = 0\n").is_err());
        assert!(parse("known_red_max = \"ten\"\n").is_err());
    }

    #[test]
    fn request_full_test_and_narrow_past_red_read_booleans() {
        let c = parse("").unwrap();
        assert!(c.request_full_test);
        assert!(!c.narrow_past_red);
        let c = parse("request_full_test = false\nnarrow_past_red = true\n").unwrap();
        assert!(!c.request_full_test);
        assert!(c.narrow_past_red);
        assert!(parse("request_full_test = \"no\"\n").is_err());
        assert!(parse("narrow_past_red = 1\n").is_err());
    }

    #[test]
    fn an_unknown_on_red_key_is_named_as_ignored() {
        let text = "[on_red]\nllm_blame = true\nfuture_rung = 1\n";
        for c in [parse(text).unwrap(), parse_lenient(text).unwrap()] {
            assert!(!c.llm_blame);
            assert_eq!(
                c.ignored,
                vec![
                    "ignored unknown key `on_red.llm_blame` (it is a top-level key)".to_string(),
                    "ignored unknown key `on_red.future_rung` (a newer MASON?)".to_string(),
                ]
            );
        }
    }

    #[test]
    fn llm_blame_is_off_until_set() {
        assert!(!parse("").unwrap().llm_blame);
        assert!(parse("llm_blame = true\n").unwrap().llm_blame);
        assert!(parse("llm_blame = 1\n").is_err());
    }

    #[test]
    fn narrow_reads_only_on_the_batch_tier_and_needs_a_full_test_trigger() {
        let c = parse(
            "full_test_max_age = \"24h\"\n[[tier]]\nname = \"batch\"\nsuites = [\"a\"]\nnarrow = true\n",
        )
        .unwrap();
        assert!(c.narrows());
        assert_eq!(c.full_test_max_age, Some(Duration::from_secs(24 * 3600)));
        assert_eq!(narrow_problems(&c, false).len(), 1);
        assert!(narrow_problems(&c, true).is_empty());
        let e = parse("[[tier]]\nname = \"lint\"\nsuites = [\"a\"]\nnarrow = true\n").unwrap_err();
        assert!(
            e.iter().any(|x| x.contains("only the `batch` tier")),
            "{e:?}"
        );
        assert!(parse("full_test_max_age = \"5m\"\n").is_err());
        assert!(!parse("[[tier]]\nname = \"batch\"\nsuites = [\"a\"]\n")
            .unwrap()
            .narrows());
    }

    #[test]
    fn whole_later_batch_needs_a_tier_that_lists_the_suite() {
        let c = parse("[[tier]]\nname = \"batch\"\nsuites = [\"desktop\"]\n").unwrap();
        let claim = |s: &str, w: &str| vec![(s.to_string(), w.to_string())];
        assert!(whole_later_problems(&c, &claim("desktop", "batch"), false).is_empty());
        let p = whole_later_problems(&c, &claim("gui", "batch"), false);
        assert!(
            p.iter().any(|x| x.contains("no landing tier lists it")),
            "{p:?}"
        );
        assert!(whole_later_problems(&c, &claim("gui", "ci"), true).is_empty());
        assert_eq!(
            whole_later_problems(&c, &claim("gui", "ci"), false).len(),
            1
        );
    }

    const FULL: &str = r#"
mode = "direct"
base = "develop"
window = "20m"
max_size = 5
parallel = 2
speculate = 3
resolver = "true"

[[tier]]
name = "batch"
suites = ["integration"]

[[tier]]
name = "post-land"
suites = ["smoke"]
on_red = "freeze"

[on_red]
ladder = ["rerun-failed", "blame-by-impact", "bisect", "ask"]
"#;

    #[test]
    fn blame_by_author_is_a_rung_that_may_come_before_fix() {
        assert_eq!(
            Rung::from_name("blame-by-author"),
            Some(Rung::BlameByAuthor)
        );
        assert_eq!(Rung::BlameByAuthor.name(), "blame-by-author");
        assert!(!LandingConfig::default()
            .ladder
            .contains(&Rung::BlameByAuthor));
        let config = parse(
            "[on_red]\nladder = [\"rerun-failed\", \"blame-by-author\", \"fix\", \"blame-by-impact\", \"bisect\"]",
        )
        .unwrap();
        assert_eq!(config.ladder[1], Rung::BlameByAuthor);
        assert_eq!(config.ladder.len(), 5);
    }

    #[test]
    fn fix_is_opt_in_and_precedes_blame_and_bisect() {
        assert_eq!(Rung::from_name("fix"), Some(Rung::Fix));
        assert_eq!(Rung::Fix.name(), "fix");
        assert!(!LandingConfig::default().ladder.contains(&Rung::Fix));
        let config =
            parse("[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\nfix_attempts = 2")
                .unwrap();
        assert_eq!(config.fix_attempts, 2);
        assert_eq!(config.fix_max_lines, 200);
        assert_eq!(config.fix_timeout, Duration::from_secs(25 * 60));
        assert_eq!(config.cause_cap, Duration::from_secs(30 * 60));
        let capped = parse("[on_red]\ncause_cap = \"10m\"").unwrap();
        assert_eq!(capped.cause_cap, Duration::from_secs(600));
        let err = parse("[on_red]\ncause_cap = \"0s\"").unwrap_err();
        assert!(
            err.iter().any(|e| e.contains("on_red.cause_cap")),
            "{err:?}"
        );
        for earlier in ["blame-by-impact", "bisect", "fix"] {
            let err = parse(&format!("[on_red]\nladder = [\"{earlier}\", \"fix\"]")).unwrap_err();
            assert!(err.iter().any(|e| e.contains("must precede")));
        }
    }

    #[test]
    fn fix_race_defaults_off_and_parses() {
        let d = LandingConfig::default();
        assert!(!d.fix_race);
        assert_eq!(d.fix_race_slot_wait, Duration::from_secs(120));
        let c = parse("[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]").unwrap();
        assert!(!c.fix_race);
        let c = parse(
            "[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\nfix_race = true\nfix_race_slot_wait = \"30s\"",
        )
        .unwrap();
        assert!(c.fix_race);
        assert_eq!(c.fix_race_slot_wait, Duration::from_secs(30));
        let err = parse("[on_red]\nfix_race = \"yes\"").unwrap_err();
        assert!(err
            .iter()
            .any(|e| e.contains("fix_race: must be true or false")));
    }

    #[test]
    fn fix_race_requires_rerun_failed_before_fix_and_bisect_after() {
        for ladder in [
            "[\"fix\", \"bisect\"]",
            "[\"rerun-failed\", \"fix\"]",
            "[\"fix\", \"rerun-failed\", \"bisect\"]",
            "[\"rerun-failed\", \"bisect\"]",
        ] {
            let err = parse(&format!("[on_red]\nladder = {ladder}\nfix_race = true")).unwrap_err();
            assert!(
                err.iter().any(|e| e.contains("fix_race: the ladder needs")),
                "{ladder}: {err:?}"
            );
        }
        // Off, any of those ladders still parses as before.
        parse("[on_red]\nladder = [\"rerun-failed\", \"bisect\"]").unwrap();
    }

    #[test]
    fn fix_race_slot_wait_accepts_zero() {
        let c = parse(
            "[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\nfix_race = true\nfix_race_slot_wait = \"0s\"",
        )
        .unwrap();
        assert_eq!(c.fix_race_slot_wait, Duration::ZERO);
        let err = parse("[on_red]\nfix_race_slot_wait = \"soon\"").unwrap_err();
        assert!(err.iter().any(|e| e.contains("fix_race_slot_wait")));
    }

    #[test]
    fn fix_budgets_default_to_three_and_accept_one_to_five() {
        let config = parse("[on_red]\nladder = [\"fix\"]").unwrap();
        assert_eq!((config.fix_attempts, config.fix_failures), (3, 3));
        assert_eq!(LandingConfig::default().fix_attempts, 3);
        assert_eq!(LandingConfig::default().fix_failures, 3);
        for n in 1..=5 {
            let config = parse(&format!(
                "[on_red]\nladder = [\"fix\"]\nfix_attempts = {n}\nfix_failures = {}",
                6 - n
            ))
            .unwrap();
            assert_eq!((config.fix_attempts, config.fix_failures), (n, 6 - n));
        }
        for bad in [0, 6, -1] {
            for key in ["fix_attempts", "fix_failures"] {
                let err =
                    parse(&format!("[on_red]\nladder = [\"fix\"]\n{key} = {bad}")).unwrap_err();
                assert!(
                    err.iter()
                        .any(|e| e.contains(&format!("on_red.{key}: must be 1 to 5"))),
                    "{err:?}"
                );
            }
        }
        let err = parse("[on_red]\nladder = [\"fix\"]\nfix_attempts = \"3\"").unwrap_err();
        assert!(err.iter().any(|e| e.contains("must be 1 to 5")));
    }

    #[test]
    fn fix_task_rounds_defaults_to_three_and_is_checked() {
        assert_eq!(parse("mode = \"direct\"").unwrap().fix_task_rounds, 3);
        assert_eq!(parse("fix_task_rounds = 5").unwrap().fix_task_rounds, 5);
        for bad in ["0", "21", "\"3\""] {
            let err = parse(&format!("fix_task_rounds = {bad}")).unwrap_err();
            assert!(
                err.iter().any(|e| e.contains("fix_task_rounds:")),
                "{err:?}"
            );
        }
    }

    #[test]
    fn the_whole_file_reads() {
        let c = parse(FULL).unwrap();
        assert_eq!(c.mode, Mode::Direct);
        assert_eq!(c.base.as_deref(), Some("develop"));
        assert_eq!(c.window, Duration::from_secs(1200));
        assert_eq!((c.max_size, c.parallel, c.speculate), (5, 2, 3));
        assert_eq!(c.batch_suites().unwrap(), ["integration"]);
        assert_eq!(c.post_land().unwrap().on_red.as_deref(), Some("freeze"));
        assert_eq!(c.ladder.len(), 4);
        assert_eq!(c.solo_max_size, 8, "the default");
        assert_eq!(parse("solo_max_size = 3").unwrap().solo_max_size, 3);
        assert_eq!(parse("solo_max_size = 0").unwrap().solo_max_size, 0);
    }

    #[test]
    fn an_empty_file_is_the_default_direct_landing() {
        let c = parse("").unwrap();
        assert_eq!(c, LandingConfig::default());
        assert_eq!(c.window, Duration::ZERO);
    }

    #[test]
    fn the_non_ci_modes_refuse_a_tier_that_names_ci_and_point_to_the_ci_version() {
        let mk = |mode: &str| {
            format!("mode = \"{mode}\"\n[[tier]]\nname = \"batch\"\nsuites = [\"x\"]\nci = \"github-actions\"\n")
        };
        let e = parse(&mk("direct")).unwrap_err();
        assert!(
            e[0].contains("names ci") && e[0].contains("use `direct-ci`"),
            "{e:?}"
        );
        let e = parse(&mk("local-only")).unwrap_err();
        assert!(e[0].contains("use `local-only-ci`"), "{e:?}");
        // The CI modes accept it.
        assert!(parse(&mk("direct-ci")).is_ok() && parse(&mk("local-only-ci")).is_ok());
    }

    #[test]
    fn every_mode_parses_and_says_what_it_needs() {
        for m in [
            "direct",
            "direct-ci",
            "local-only",
            "local-only-ci",
            "pr-each",
            "pr-batch",
            "host-queue",
        ] {
            let c = parse(&format!("mode = \"{m}\"")).unwrap();
            assert_eq!(c.mode.name(), m);
        }
        let need = |m: &str, remote, host, ci| {
            service_problems(
                &parse(&format!("mode = \"{m}\"")).unwrap(),
                remote,
                host,
                ci,
            )
        };
        assert!(need("direct", false, false, false).is_empty());
        assert!(need("local-only", false, false, false).is_empty());
        assert!(need("direct-ci", true, false, true).is_empty());
        assert!(need("direct-ci", true, false, false)[0].contains("[ci]"));
        assert!(need("local-only-ci", false, false, true)[0].contains("remote"));
        assert!(need("pr-batch", true, true, false).is_empty());
        assert!(need("pr-each", true, false, false)[0].contains("[host]"));
        assert!(need("host-queue", false, false, false).len() == 2);
    }

    #[test]
    fn every_mistake_is_named() {
        for (text, want) in [
            ("mode = \"yolo\"", "unknown `yolo`"),
            ("mode = 3", "mode: must be a string"),
            ("window = \"soon\"", "window:"),
            ("max_size = -1", "max_size:"),
            ("solo_max_size = -1", "solo_max_size:"),
            ("parallel = 0", "parallel:"),
            ("speculate = 17", "speculate:"),
            ("speculate = -1", "speculate:"),
            ("base = \"a b\"", "base:"),
            (
                "modee = \"direct\"",
                "unknown key `modee`; did you mean `mode`?",
            ),
            ("[on_red]\nladder = [\"pray\"]", "unknown rung"),
            ("[[tier]]\nsuites = [\"a\"]", "tier[0].name: required"),
            (
                "[[tier]]\nname = \"post-land\"\non_red = \"explode\"",
                "only \"freeze\"",
            ),
            (
                "[[tier]]\nname = \"a\"\n[[tier]]\nname = \"a\"",
                "defined twice",
            ),
            ("not toml [", "not valid TOML"),
        ] {
            let e = parse(text).unwrap_err();
            assert!(
                e.iter().any(|m| m.contains(want)),
                "{text:?} wanted `{want}` in {e:?}"
            );
        }
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("20m"), Some(Duration::from_secs(1200)));
        assert_eq!(parse_duration("1h30m"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("0s"), Some(Duration::ZERO));
        assert_eq!(parse_duration("20"), None);
        assert_eq!(parse_duration("m"), None);
    }

    #[test]
    fn duration_edge_cases() {
        // Surrounding whitespace is trimmed; inner whitespace is not allowed.
        assert_eq!(parse_duration("  20m \n"), Some(Duration::from_secs(1200)));
        assert_eq!(parse_duration("1h 30m"), None);
        assert_eq!(parse_duration("1 h"), None);
        // Units are lower-case only.
        assert_eq!(parse_duration("20M"), None);
        assert_eq!(parse_duration("1H"), None);
        // Bare number, empty, whitespace only.
        assert_eq!(parse_duration("0"), None);
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("   "), None);
        // Negative and signed numbers.
        assert_eq!(parse_duration("-5m"), None);
        assert_eq!(parse_duration("+5m"), None);
        // Days, repeated units add up, trailing digits are rejected.
        assert_eq!(parse_duration("1d"), Some(Duration::from_secs(86400)));
        assert_eq!(parse_duration("1m1m"), Some(Duration::from_secs(120)));
        assert_eq!(parse_duration("1h30"), None);
        assert_eq!(parse_duration("1.5h"), None);
        // Leading zeros are fine.
        assert_eq!(parse_duration("007s"), Some(Duration::from_secs(7)));
    }

    #[test]
    fn duration_overflow_is_none_not_a_panic() {
        // Does not fit in u64 at all.
        assert_eq!(parse_duration("99999999999999999999999s"), None);
        // Fits in u64 but overflows once multiplied by the unit.
        assert_eq!(parse_duration("18446744073709551615h"), None);
        // Each part fits but the sum does not.
        assert_eq!(parse_duration("18446744073709551615s1s"), None);
        // The largest representable value still parses.
        assert_eq!(
            parse_duration("18446744073709551615s"),
            Some(Duration::from_secs(u64::MAX))
        );
    }

    #[test]
    fn whole_every_parses_with_defaults_and_rejects_short_ages() {
        let c = parse("[[tier]]\nname = \"batch\"\nsuites = [\"a\"]\nwhole_every = {}\n").unwrap();
        assert_eq!(c.whole_every(), Some(WholeEvery::default()));
        let c = parse(
            "[[tier]]\nname = \"batch\"\nsuites = [\"a\"]\nwhole_every = { landings = 2, max_age = \"6h\" }\n",
        )
        .unwrap();
        let w = c.whole_every().unwrap();
        assert_eq!(w.landings, 2);
        assert_eq!(w.max_age, Duration::from_secs(6 * 3600));
        assert!(
            parse("[[tier]]\nname = \"batch\"\nwhole_every = { max_age = \"30m\" }\n").is_err()
        );
        assert!(parse("[[tier]]\nname = \"batch\"\nwhole_every = { landings = 0 }\n").is_err());
        assert!(parse("[[tier]]\nname = \"batch\"\nwhole_every = { x = 1 }\n").is_err());
        assert_eq!(
            parse("[[tier]]\nname = \"batch\"\n").unwrap().whole_every(),
            None
        );
    }

    #[test]
    fn whole_due_by_count_by_age_or_not() {
        let r = WholeEvery {
            landings: 3,
            max_age: Duration::from_secs(3600),
        };
        let hour = 3_600_000u64;
        // (landings since, last whole, now, due?)
        let table: [(u32, Option<u64>, u64, bool); 8] = [
            (3, Some(100), 101, true),
            (9, Some(100), 101, true),
            (2, Some(100), 100 + hour, true),
            (2, Some(100), 100 + hour - 1, false),
            (0, Some(100), 100, false),
            (0, None, 100, false),
            (3, None, 100, true),
            (0, Some(500), 100, false),
        ];
        for (n, last, now, due) in table {
            assert_eq!(
                whole_due(n, last, now, &r).is_some(),
                due,
                "{n} {last:?} {now}"
            );
        }
    }
}
